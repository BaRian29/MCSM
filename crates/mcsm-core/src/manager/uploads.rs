//! Envoi d'un gros fichier vers l'hôte par morceaux (monde à importer) : reprise possible après
//! une coupure, taille annoncée vérifiée contre l'espace libre, envois abandonnés effacés.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use super::Manager;
use crate::error::{Error, IoContext, Result};
use crate::transfer::CHUNK_SIZE;
use crate::{tr, trf};

/// Envoi oublié au-delà de cette durée sans nouveau morceau.
const ABANDONED: Duration = Duration::from_hours(24);

/// Ce que l'hôte retient d'un envoi.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Meta {
    size: u64,
}

/// État d'un envoi après un morceau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Received {
    pub received: u64,
    pub size: u64,
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

impl Manager {
    fn uploads_dir(&self) -> Result<PathBuf> {
        let dir = self.paths.data_dir.join("uploads");
        match dir.symlink_metadata() {
            Ok(m) if m.is_dir() => Ok(dir),
            Ok(_) => Err(Error::UnsafePath("uploads".into())),
            Err(_) => {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&dir)
                    .at(&dir)?;
                Ok(dir)
            }
        }
    }

    fn upload_files(&self, id: &str) -> Result<(PathBuf, PathBuf)> {
        if !valid_id(id) {
            return Err(Error::Invalid(
                tr!("envoi inconnu", "unknown upload").into(),
            ));
        }
        let dir = self.uploads_dir()?;
        Ok((
            dir.join(format!("{id}.part")),
            dir.join(format!("{id}.json")),
        ))
    }

    /// Ouvre un envoi de `size` octets et renvoie son identifiant.
    ///
    /// # Errors
    /// Taille nulle, ou place insuffisante (il doit rester 2 Gio libres).
    pub fn upload_begin(&self, size: u64) -> Result<String> {
        let dir = self.uploads_dir()?;
        self.forget_abandoned_uploads(&dir);
        if size == 0 {
            return Err(Error::Invalid(tr!("fichier vide", "empty file").into()));
        }
        // Les envois ouverts n'ont pas encore écrit ce qu'ils vont recevoir : cette place
        // est déjà promise.
        let free = crate::metrics::disk_free(&dir)
            .unwrap_or(0)
            .saturating_sub(self.promised_to_uploads(&dir));
        if free.saturating_sub(size) < super::MIN_FREE_FOR_BACKUP {
            return Err(Error::Invalid(trf!(
                "place insuffisante sur l'hôte pour recevoir {} (il doit rester 2 Gio libres)",
                "not enough space on the host to receive {} (2 GiB must stay free)",
                crate::http::human_bytes(size)
            )));
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| Error::Invalid(format!("getrandom: {e}")))?;
        let id = crate::http::to_hex(&bytes);
        let (part, meta) = self.upload_files(&id)?;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)
            .at(&part)?;
        let text = serde_json::to_string(&Meta { size }).map_err(|source| Error::Json {
            context: "upload".into(),
            source,
        })?;
        crate::fsutil::write_atomic(&meta, text.as_bytes(), 0o600)?;
        Ok(id)
    }

    /// Ajoute un morceau à `offset`. Un morceau déjà reçu (reprise) est ignoré.
    ///
    /// # Errors
    /// Envoi inconnu, position au-delà de ce qui est reçu, morceau trop gros ou qui dépasse la
    /// taille annoncée.
    pub fn upload_chunk(&self, id: &str, offset: u64, data_b64: &str) -> Result<Received> {
        let (part, meta) = self.upload_files(id)?;
        let size = self.upload_size(&meta)?;
        if data_b64.len() > CHUNK_SIZE.div_ceil(3).saturating_mul(4) {
            return Err(Error::Invalid(
                tr!("morceau trop gros", "chunk too large").into(),
            ));
        }
        let data = STANDARD
            .decode(data_b64)
            .map_err(|_| Error::Invalid(tr!("morceau illisible", "unreadable chunk").into()))?;
        if !part.symlink_metadata().at(&part)?.is_file() {
            return Err(Error::UnsafePath(part.display().to_string()));
        }
        // Un morceau renvoyé (délai dépassé côté client) peut arriver pendant que le premier
        // s'écrit encore : la position est relue sous verrou, juste avant l'écriture.
        let mut file = fs::OpenOptions::new().append(true).open(&part).at(&part)?;
        file.lock().at(&part)?;
        let received = file.metadata().at(&part)?.len();
        let length = u64::try_from(data.len()).unwrap_or(u64::MAX);
        let end = offset.saturating_add(length);
        if end <= received {
            return Ok(Received { received, size });
        }
        if offset != received {
            return Err(Error::Invalid(trf!(
                "morceau hors d'ordre : l'hôte attend la position {received}",
                "out-of-order chunk: the host expects offset {received}"
            )));
        }
        if end > size {
            return Err(Error::Invalid(
                tr!(
                    "plus de données que la taille annoncée",
                    "more data than announced"
                )
                .into(),
            ));
        }
        file.write_all(&data).at(&part)?;
        Ok(Received {
            received: end,
            size,
        })
    }

    fn upload_size(&self, meta: &std::path::Path) -> Result<u64> {
        let _ = self;
        let text = crate::files::read_regular(meta, "upload")
            .map_err(|_| Error::Invalid(tr!("envoi inconnu", "unknown upload").into()))?;
        serde_json::from_slice::<Meta>(&text)
            .map(|m| m.size)
            .map_err(|_| Error::Invalid(tr!("envoi inconnu", "unknown upload").into()))
    }

    /// Fichier d'un envoi terminé.
    ///
    /// # Errors
    /// Envoi inconnu ou incomplet.
    pub(super) fn finished_upload(&self, id: &str) -> Result<PathBuf> {
        let (part, meta) = self.upload_files(id)?;
        let size = self.upload_size(&meta)?;
        let received = fs::metadata(&part).at(&part)?.len();
        if received != size {
            return Err(Error::Invalid(trf!(
                "envoi incomplet : {received} octets sur {size}",
                "incomplete upload: {received} bytes of {size}"
            )));
        }
        Ok(part)
    }

    /// Efface un envoi (terminé ou abandonné).
    pub(super) fn forget_upload(&self, id: &str) {
        if let Ok((part, meta)) = self.upload_files(id) {
            crate::fsutil::remove_leftover(&part);
            crate::fsutil::remove_leftover(&meta);
        }
    }

    /// Octets encore attendus par les envois ouverts.
    fn promised_to_uploads(&self, dir: &std::path::Path) -> u64 {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|item| {
                let name = item.file_name().to_string_lossy().into_owned();
                let id = name.strip_suffix(".json")?.to_owned();
                let size = self.upload_size(&item.path()).ok()?;
                let received = fs::metadata(dir.join(format!("{id}.part"))).map_or(0, |m| m.len());
                Some(size.saturating_sub(received))
            })
            .fold(0u64, u64::saturating_add)
    }

    fn forget_abandoned_uploads(&self, dir: &std::path::Path) {
        let _ = self;
        for item in fs::read_dir(dir).into_iter().flatten().flatten() {
            // La description (`.json`) n'est écrite qu'au début : l'âge d'un envoi est celui de
            // son dernier morceau reçu.
            let old = fs::metadata(item.path().with_extension("part"))
                .or_else(|_| item.metadata())
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > ABANDONED);
            if old {
                crate::fsutil::remove_leftover(&item.path());
            }
        }
    }

    /// Importe le monde d'un envoi terminé, puis efface l'envoi. Un refus qui ne tient pas au
    /// fichier (nom invalide, serveur occupé) garde l'envoi : il suffit de redemander l'import.
    ///
    /// # Errors
    /// Celles de l'envoi et de l'import.
    pub fn import_world_upload(
        &self,
        key: &str,
        id: &str,
        name: Option<&str>,
        step: &dyn Fn(&str),
    ) -> Result<super::worlds::WorldInfo> {
        let zip = self.finished_upload(id)?;
        if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
            super::worlds::checked_name(name)?;
        }
        let (server, _) = self.entry(key)?;
        self.ensure_not_restoring(&server)?;
        drop(super::storage::ServerGuard::take(
            &self.content_writes,
            &server,
        )?);
        let result = self.import_world_zip(key, &zip, name, None, step);
        self.forget_upload(id);
        result
    }
}
