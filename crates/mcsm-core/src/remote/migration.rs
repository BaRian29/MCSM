//! Réception par morceaux sur le PC de destination.

use crate::sync::lock;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Seek as _, SeekFrom, Write as _};
use std::net::{Shutdown, TcpStream};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use super::{Client, Profile};
use crate::control::Request;
use crate::error::IoContext;
use crate::transfer::{self, CHUNK_SIZE, Manifest};
use crate::{Error, Manager, Result, model::ServerSummary};
use crate::{fsutil, tr, trf};

const IO_TIMEOUT: Duration = Duration::from_secs(30);
// La compression et le calcul de l'empreinte précèdent la première réponse.
const PREPARE_TIMEOUT: Duration = Duration::from_hours(2);
const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

/// Interruption de la connexion dédiée, sans agir sur l'écouteur de l'hôte
/// ni sur les autres requêtes. Les morceaux déjà reçus restent sur le disque.
#[derive(Default)]
pub struct Pause(Mutex<Option<TcpStream>>);

impl Pause {
    #[must_use]
    pub fn available(&self) -> bool {
        lock(&self.0).is_some()
    }

    pub fn pause(&self) {
        let socket = lock(&self.0).take();
        if let Some(socket) = socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    fn finish(&self) {
        lock(&self.0).take();
    }
}

pub struct Incoming<'a> {
    manager: &'a Manager,
    profile: &'a Profile,
    server: &'a str,
    base: PathBuf,
    pause: Option<&'a Pause>,
}

impl<'a> Incoming<'a> {
    #[must_use]
    pub fn new(manager: &'a Manager, profile: &'a Profile, server: &'a str) -> Self {
        use sha2::{Digest as _, Sha256};
        let key = Sha256::new()
            .chain_update(&profile.fingerprint)
            .chain_update([0])
            .chain_update(server)
            .finalize();
        let base = manager
            .paths()
            .cache_dir
            .join(format!("incoming-{}", crate::http::to_hex(&key)));
        Self {
            manager,
            profile,
            server,
            base,
            pause: None,
        }
    }

    /// Associe un bouton d'interruption à ce seul transfert.
    #[must_use]
    pub const fn with_pause(mut self, pause: &'a Pause) -> Self {
        self.pause = Some(pause);
        self
    }

    #[must_use]
    pub fn pending(&self) -> bool {
        self.base.with_extension("json").is_file()
    }

    /// « Déplacer » : après une copie importée avec succès, retire le serveur d'origine de
    /// la source, avec ou sans ses fichiers. La source refuse si le serveur tourne.
    ///
    /// # Errors
    /// Hôte injoignable, code non Admin ou serveur d'origine en marche.
    pub fn remove_source(&self, delete_files: bool) -> Result<()> {
        let mut client = Client::connect(self.profile, Some(IO_TIMEOUT))?;
        client
            .call(&Request::DeleteServer {
                server: self.server.to_owned(),
                delete_files,
            })
            .map(drop)
    }

    /// Lance ou reprend le transfert sur une connexion TLS dédiée.
    ///
    /// # Errors
    /// Coupure, refus de l'hôte, contrôle d'intégrité ou import local impossible.
    /// Les données déjà reçues sont conservées pour une nouvelle tentative.
    pub fn copy(&self, name: &str, restart: bool, step: &dyn Fn(&str)) -> Result<ServerSummary> {
        // Après un échec d'import local, la copie complète se réutilise hors ligne.
        let mut connection = None;
        let result = self.receive(name, restart, step, |req| {
            let client = if let Some(client) = &mut connection {
                client
            } else {
                let client = Client::connect(self.profile, Some(IO_TIMEOUT))?;
                if let Some(pause) = self.pause {
                    *lock(&pause.0) = Some(client.interrupt_handle()?);
                }
                connection.insert(client)
            };
            let timeout = match req {
                Request::PrepareMigration { .. } => PREPARE_TIMEOUT,
                Request::ReleaseMigration { .. } => RELEASE_TIMEOUT,
                _ => IO_TIMEOUT,
            };
            let reply = client.call_with_timeout(req, timeout);
            if !matches!(req, Request::ReleaseMigration { .. })
                && self.pause.is_some_and(|p| !p.available())
            {
                return Err(Error::Remote(
                    tr!(
                        "Transfert interrompu. Les données reçues sont conservées.",
                        "Transfer paused. Received data has been kept."
                    )
                    .into(),
                ));
            }
            reply
        });
        if let Some(pause) = self.pause {
            pause.finish();
        }
        result
    }

    fn receive(
        &self,
        name: &str,
        restart: bool,
        step: &dyn Fn(&str),
        mut call: impl FnMut(&Request) -> Result<Value>,
    ) -> Result<ServerSummary> {
        let path = self.base.with_extension("part");
        match path.symlink_metadata() {
            Ok(meta) if !meta.is_file() || meta.nlink() != 1 => {
                return Err(Error::UnsafePath(path.display().to_string()));
            }
            Err(source) if source.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::Io { path, source });
            }
            _ => {}
        }
        let mut part = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&path)
            .at(&path)?;
        // Un seul écrivain, même si deux fenêtres ont sélectionné le même hôte.
        // Attendre un instant : un serveur lancé par un autre fil peut hériter du descripteur
        // entre `fork` et `exec`, sans qu'aucun transfert ne soit en cours.
        fsutil::lock_soon(&part, std::time::Duration::from_secs(2)).map_err(|_| {
            Error::Invalid(tr!("transfert déjà en cours", "transfer already in progress").into())
        })?;
        let meta = self.base.with_extension("json");
        let resume = !restart && self.pending();
        let snapshot: Manifest = if resume {
            let bytes = crate::files::read_regular(&meta, tr!("transfert", "transfer"))?;
            serde_json::from_slice(&bytes).map_err(|_| invalid())?
        } else {
            step(tr!(
                "Préparation de la copie sur l’hôte…",
                "Preparing the copy on the host…"
            ));
            let reply = call(&Request::PrepareMigration {
                server: self.server.to_owned(),
            })?;
            serde_json::from_value(reply).map_err(|_| invalid())?
        };
        if !transfer::valid_sha256(&snapshot.sha256) || snapshot.size == 0 {
            return Err(invalid());
        }
        if !resume {
            // Si le processus s'arrête pendant la publication, aucun ancien octet ne
            // doit pouvoir servir de début à la nouvelle archive.
            part.set_len(0).at(&path)?;
            let bytes = serde_json::to_vec(&snapshot).map_err(|_| invalid())?;
            fsutil::write_atomic(&meta, &bytes, 0o600)?;
        }
        let downloaded = self.download(&mut part, &snapshot, step, &mut call)?;
        if let Some(pause) = self.pause {
            pause.finish();
        }
        step(tr!("Vérification de la copie…", "Verifying the copy…"));
        if transfer::file_sha256(&path)? != snapshot.sha256 {
            part.set_len(0).at(&path)?;
            return Err(Error::Checksum(self.server.to_owned()));
        }
        // L'archive locale est complète, y compris si l'import doit être retenté.
        // Une réponse perdue ici ne doit pas provoquer une seconde importation.
        if downloaded {
            let _ = call(&Request::ReleaseMigration {
                server: self.server.to_owned(),
                sha256: snapshot.sha256,
            });
        }
        let result = self.manager.import_server_archive(&path, name, step)?;
        fsutil::remove_leftover(&meta);
        fsutil::remove_leftover(&path);
        Ok(result)
    }

    fn download(
        &self,
        part: &mut File,
        snapshot: &Manifest,
        step: &dyn Fn(&str),
        call: &mut impl FnMut(&Request) -> Result<Value>,
    ) -> Result<bool> {
        let path = self.base.with_extension("part");
        let mut offset = part.seek(SeekFrom::End(0)).at(&path)?;
        let remaining = snapshot.size.checked_sub(offset).ok_or_else(invalid)?;
        if remaining == 0 {
            return Ok(false);
        }
        let free = crate::metrics::disk_free(&self.manager.paths().cache_dir).unwrap_or_default();
        if remaining > free.saturating_sub(crate::manager::MIN_FREE_FOR_BACKUP) {
            return Err(Error::Invalid(
                tr!(
                    "espace disque insuffisant pour la copie",
                    "insufficient disk space for the copy"
                )
                .into(),
            ));
        }
        let mut bytes = Vec::with_capacity(CHUNK_SIZE);
        let mut pace = Window::new();
        let started = Instant::now();
        let first = offset;
        while offset < snapshot.size {
            pace.wait();
            let reply = call(&Request::ReadMigration {
                server: self.server.to_owned(),
                sha256: snapshot.sha256.clone(),
                offset,
            })?;
            let text = reply.as_str().ok_or_else(invalid)?;
            let expected = usize::try_from(snapshot.size.saturating_sub(offset))
                .unwrap_or(CHUNK_SIZE)
                .min(CHUNK_SIZE);
            if Some(text.len()) != base64::encoded_len(expected, true) {
                return Err(invalid());
            }
            bytes.clear();
            STANDARD
                .decode_vec(text, &mut bytes)
                .map_err(|_| invalid())?;
            if bytes.len() != expected {
                return Err(invalid());
            }
            part.write_all(&bytes).at(&path)?;
            offset = offset.saturating_add(u64::try_from(bytes.len()).map_err(|_| invalid())?);
            step(&progress_line(
                offset,
                snapshot.size,
                offset.saturating_sub(first),
                started.elapsed(),
            ));
        }
        part.sync_data().at(&path)?;
        Ok(true)
    }
}

/// « Réception — 42 % · 12,3 Mo/s · reste 1 min 20 s », débit mesuré sur cette session
/// (une reprise ne compte pas les octets reçus avant).
fn progress_line(done: u64, total: u64, received: u64, elapsed: Duration) -> String {
    let percent = done.saturating_mul(100).checked_div(total).unwrap_or(0);
    let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    if millis < 500 || received == 0 {
        return trf!("Réception — {percent} %", "Receiving — {percent}%");
    }
    // Octets par seconde, puis dixièmes de Mo/s, sans calcul en virgule flottante.
    let rate = received
        .saturating_mul(1000)
        .checked_div(millis)
        .unwrap_or(0);
    let tenths = rate
        .saturating_mul(10)
        .checked_div(1024 * 1024)
        .unwrap_or(0);
    let speed = trf!("{},{} Mo/s", "{}.{} MB/s", tenths / 10, tenths % 10);
    let left = total
        .saturating_sub(done)
        .checked_div(rate.max(1))
        .unwrap_or(0);
    let eta = if left >= 3600 {
        trf!(
            "{} h {:02} min",
            "{} h {:02} min",
            left / 3600,
            left / 60 % 60
        )
    } else if left >= 60 {
        trf!("{} min {:02} s", "{} min {:02} s", left / 60, left % 60)
    } else {
        trf!("{left} s", "{left} s")
    };
    trf!(
        "Réception — {percent} % · {speed} · reste {eta}",
        "Receiving — {percent}% · {speed} · {eta} left"
    )
}

fn invalid() -> Error {
    Error::Invalid(
        tr!(
            "copie invalide, recommence le transfert",
            "invalid copy, restart the transfer"
        )
        .into(),
    )
}

/// L'hôte autorise 200 requêtes en dix secondes par connexion. Sa fenêtre commence
/// avant la préparation : borner toute période glissante, même si le débit change.
struct Window {
    sent: VecDeque<Instant>,
}

impl Window {
    const LIMIT: usize = 190;
    const INTERVAL: Duration = Duration::from_millis(10_100);

    fn new() -> Self {
        Self {
            sent: VecDeque::with_capacity(Self::LIMIT),
        }
    }

    fn wait(&mut self) {
        while let Some(delay) = self.reserve(Instant::now()) {
            std::thread::sleep(delay);
        }
    }

    /// Réserve une requête ou renvoie le délai avant de réessayer.
    fn reserve(&mut self, now: Instant) -> Option<Duration> {
        if self.sent.len() == Self::LIMIT {
            let oldest = self.sent.front()?;
            let delay = Self::INTERVAL.saturating_sub(now.saturating_duration_since(*oldest));
            if !delay.is_zero() {
                return Some(delay);
            }
            self.sent.pop_front();
        }
        self.sent.push_back(now);
        None
    }
}

#[cfg(test)]
mod tests;
