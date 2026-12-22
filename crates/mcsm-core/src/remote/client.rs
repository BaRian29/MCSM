//! Côté client : hôtes mémorisés, appairage et connexion épinglée.

use crate::{tr, trf};
use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Auth, DEFAULT_PORT, Grant, Hello, Role, TLS_NAME, derive_token, fingerprint, from_hex,
    provider, tls_err, write_private,
};
use crate::control::{self, Request};
use crate::error::{Error, IoContext, Result};
use crate::http::to_hex;
use crate::paths::Paths;
use crate::sync::lock;

/// Hôte distant mémorisé. Aucun code en clair : seulement le jeton Argon2id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub address: String,
    /// Empreinte TLS épinglée à l'appairage.
    pub fingerprint: String,
    /// `Argon2id(code, sel)` en hex.
    pub token: String,
    /// Rôle connu au moment de l'appairage (indicatif ; l'hôte fait foi).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
}

/// Liste des hôtes (`~/.config/mcsm/remotes.toml`, droits 600).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profiles {
    /// Lecture seule pour l'affichage : passer par [`Profiles::upsert`] et
    /// [`Profiles::remove`], seuls retenus à l'enregistrement.
    #[serde(default)]
    pub hosts: Vec<Profile>,
    /// Changements faits sur cette copie, rejoués sur le fichier à l'enregistrement.
    #[serde(skip)]
    pending: Vec<Change>,
}

/// Changement d'une copie de la liste des hôtes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    Upsert(Profile),
    Remove(String),
}

impl Profiles {
    fn file(paths: &Paths) -> std::path::PathBuf {
        paths.config_dir.join("remotes.toml")
    }

    /// Charge les profils (vide si absent).
    ///
    /// # Errors
    /// Fichier illisible ou invalide.
    pub fn load(paths: &Paths) -> Result<Self> {
        let file = Self::file(paths);
        if !file.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&file).at(&file)?;
        toml::from_str(&text).map_err(|source| Error::TomlDe { path: file, source })
    }

    /// Enregistre les profils avec des droits restreints.
    ///
    /// # Errors
    /// Erreur d'écriture.
    ///
    /// L'interface garde sa copie ouverte longtemps, pendant que `mcsm remote pair` peut
    /// enregistrer de son côté : sous verrou, le fichier est relu et seuls les changements de
    /// cette copie y sont rejoués. La copie reprend ensuite le contenu enregistré.
    pub fn save(&mut self, paths: &Paths) -> Result<()> {
        std::fs::create_dir_all(&paths.config_dir).at(&paths.config_dir)?;
        let lock_path = paths.config_dir.join("remotes.toml.lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .at(&lock_path)?;
        lock.lock().at(&lock_path)?;
        let file = Self::file(paths);
        let mut merged = std::fs::read_to_string(&file).map_or_else(
            |_| Self::default(),
            |text| {
                toml::from_str::<Self>(&text).unwrap_or_else(|_| {
                    // Fichier illisible (chargé comme vide par l'interface) : gardé avant
                    // d'être remplacé par cette copie. Au mieux : l'écriture qui suit
                    // signale un échec.
                    let _kept = crate::fsutil::quarantine(&file);
                    Self {
                        hosts: self.hosts.clone(),
                        pending: Vec::new(),
                    }
                })
            },
        );
        for change in std::mem::take(&mut self.pending) {
            match change {
                Change::Upsert(profile) => {
                    merged.put(profile);
                }
                Change::Remove(name) => merged.hosts.retain(|p| p.name != name),
            }
        }
        write_private(&file, toml::to_string_pretty(&merged)?.as_bytes())?;
        self.hosts = merged.hosts;
        drop(lock);
        Ok(())
    }

    fn put(&mut self, mut profile: Profile) -> String {
        // Le même hôte (empreinte ou adresse connue) est remplacé, un autre du même nom gardé.
        let base = profile.name.clone();
        let mut n: u32 = 1;
        while self.hosts.iter().any(|p| {
            p.name == profile.name
                && p.fingerprint != profile.fingerprint
                && p.address != profile.address
        }) {
            n = n.saturating_add(1);
            profile.name = format!("{base} ({n})");
        }
        let name = profile.name.clone();
        self.hosts.retain(|p| p.name != name);
        self.hosts.push(profile);
        name
    }

    /// Ajoute un profil, ou remplace celui du même hôte. Si un autre hôte porte déjà ce nom,
    /// « (2) » est ajouté. Renvoie le nom retenu.
    pub fn upsert(&mut self, mut profile: Profile) -> String {
        profile.name = self.put(profile.clone());
        let name = profile.name.clone();
        self.pending.push(Change::Upsert(profile));
        name
    }

    /// Oublie un profil ; vrai s'il existait dans cette copie.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.hosts.len();
        self.hosts.retain(|p| p.name != name);
        self.pending.push(Change::Remove(name.to_owned()));
        self.hosts.len() < before
    }

    /// Recherche par nom.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.hosts.iter().find(|p| p.name == name)
    }
}

/// Vérifie la signature TLS normalement mais remplace la chaîne de confiance par une empreinte.
#[derive(Debug)]
struct Pinned {
    expected: Option<String>,
    seen: Mutex<Option<String>>,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity);
        *lock(&self.seen) = Some(fp.clone());
        match &self.expected {
            Some(expected) if expected != &fp => Err(rustls::Error::General(trf!(
                "empreinte de l'hôte inattendue ({fp}) — possible usurpation, ou l'hôte a été réinstallé",
                "unexpected host fingerprint ({fp}) — possible impersonation, or the host was reinstalled"
            ))),
            Some(_) | None => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

type TlsClient = StreamOwned<ClientConnection, TcpStream>;

/// Taille maximale d'une réponse de l'hôte.
const MAX_RESPONSE_LINE: u64 = 64 * 1024 * 1024;

/// Connexion authentifiée à un hôte.
#[derive(Debug)]
pub struct Client {
    stream: BufReader<TlsClient>,
}

/// Ajoute le port par défaut si absent.
#[must_use]
pub fn with_default_port(address: &str) -> String {
    let a = address.trim();
    let has_port = a.rsplit_once(':').is_some_and(|(host, port)| {
        port.parse::<u16>().is_ok() && (!host.contains(':') || host.ends_with(']'))
    });
    if has_port {
        a.to_owned()
    } else {
        format!("{a}:{DEFAULT_PORT}")
    }
}

/// L'hôte couperait la connexion au milieu d'un envoi trop gros, sans dire pourquoi.
fn ensure_sendable(value: &impl Serialize) -> Result<()> {
    let mut size = ByteCount(0);
    let measured = serde_json::to_writer(&mut size, value);
    if measured.is_ok() && size.0 >= super::MAX_REQUEST_LINE {
        return Err(Error::Remote(
            tr!(
                "envoi trop gros pour un hôte distant (120 Mio au plus) : copie le fichier sur l'hôte",
                "too big to send to a remote host (120 MiB at most): copy the file on the host"
            )
            .into(),
        ));
    }
    Ok(())
}

/// Compte les octets écrits, sans les garder.
struct ByteCount(u64);

impl std::io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Un nom peut donner plusieurs adresses (IPv6 et IPv4) alors que l'hôte n'écoute que sur une :
/// chacune est essayée, et la dernière erreur est gardée.
fn connect_any(address: &str, candidates: &[SocketAddr]) -> Result<TcpStream> {
    let mut last = Error::Remote(trf!(
        "{address} : adresse introuvable",
        "{address}: address not found"
    ));
    for candidate in candidates {
        match TcpStream::connect_timeout(candidate, Duration::from_secs(8)) {
            Ok(tcp) => return Ok(tcp),
            Err(e) => {
                last = Error::Remote(trf!(
                    "connexion à {address} impossible : {e}",
                    "cannot connect to {address}: {e}"
                ));
            }
        }
    }
    Err(last)
}

impl Client {
    fn open(
        address: &str,
        expected: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<(Self, Hello, String)> {
        let address = with_default_port(address);
        let candidates: Vec<SocketAddr> = address
            .to_socket_addrs()
            .map_err(|e| Error::Remote(trf!("{address} : {e}", "{address}: {e}")))?
            .collect();
        let tcp = connect_any(&address, &candidates)?;
        tcp.set_read_timeout(timeout)
            .and_then(|()| tcp.set_write_timeout(timeout))
            .map_err(|e| Error::Remote(e.to_string()))?;
        let provider = provider();
        let verifier = Arc::new(Pinned {
            expected: expected.map(str::to_owned),
            seen: Mutex::new(None),
            algorithms: provider.signature_verification_algorithms,
        });
        let as_dyn: Arc<dyn ServerCertVerifier> = Arc::<Pinned>::clone(&verifier);
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| tls_err(&e))?
            .dangerous()
            .with_custom_certificate_verifier(as_dyn)
            .with_no_client_auth();
        let name = ServerName::try_from(TLS_NAME).map_err(|e| Error::Remote(e.to_string()))?;
        let conn = ClientConnection::new(Arc::new(config), name).map_err(|e| tls_err(&e))?;
        let mut client = Self {
            stream: BufReader::new(StreamOwned::new(conn, tcp)),
        };
        let hello: Hello = serde_json::from_str(&client.read()?).map_err(|e| {
            Error::Remote(trf!(
                "ce n'est pas un hôte MCSM : {e}",
                "this is not an MCSM host: {e}"
            ))
        })?;
        let fp = lock(&verifier.seen).clone().unwrap_or_default();
        Ok((client, hello, fp))
    }

    fn read(&mut self) -> Result<String> {
        use std::io::Read as _;
        let mut line = String::new();
        // Un hôte malveillant ne doit pas pouvoir épuiser la mémoire du client.
        match self
            .stream
            .by_ref()
            .take(MAX_RESPONSE_LINE)
            .read_line(&mut line)
        {
            Ok(n) if n > 0 && line.ends_with('\n') => Ok(line),
            Ok(n) if n > 0 => Err(Error::Remote(
                tr!("réponse de l'hôte trop longue", "host response too long").into(),
            )),
            Ok(_) => Err(Error::Remote(
                tr!(
                    "connexion fermée par l'hôte",
                    "connection closed by the host"
                )
                .into(),
            )),
            Err(e) => Err(Error::Remote(trf!(
                "connexion interrompue : {e}",
                "connection interrupted: {e}"
            ))),
        }
    }

    fn write(&mut self, value: &impl Serialize) -> Result<()> {
        ensure_sendable(value)?;
        control::write_json_line(self.stream.get_mut(), value)
            .map_err(|e| Error::Remote(trf!("envoi impossible : {e}", "cannot send: {e}")))
    }

    /// Authentifie la connexion ; renvoie le rôle accordé et le nom de l'hôte, que les hôtes
    /// récents ne communiquent qu'à ce moment-là.
    fn authenticate(&mut self, token_hex: &str) -> Result<(Grant, Option<String>)> {
        self.write(&Auth {
            token: token_hex.to_owned(),
        })?;
        let raw = self.read()?;
        let host = serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v.get("host")?.as_str().map(clean_host_name))
            .filter(|h| !h.is_empty());
        let data = control::parse_wire(&raw).map_err(|e| {
            let for_now = serde_json::from_str::<Value>(&raw)
                .is_ok_and(|v| v.get("reason").is_some_and(|r| r == super::REFUSED_FOR_NOW));
            if for_now {
                Error::AuthDeferred(e.to_string())
            } else {
                Error::AuthRejected(e.to_string())
            }
        })?;
        let grant = serde_json::from_value(data).map_err(|e| {
            Error::Remote(trf!(
                "réponse d'authentification : {e}",
                "authentication response: {e}"
            ))
        })?;
        Ok((grant, host))
    }

    /// Contacte un hôte sans s'authentifier : renvoie (nom de l'hôte, empreinte TLS)
    /// pour que l'utilisateur la compare avec celle affichée sur l'hôte.
    ///
    /// # Errors
    /// Hôte injoignable ou qui n'est pas un MCSM.
    pub fn probe(address: &str) -> Result<(String, String)> {
        let (_, hello, fp) = Self::open(address, None, Some(Duration::from_secs(10)))?;
        Ok((host_label(&hello, address), fp))
    }

    /// Appairage : dérive le jeton depuis le code et épingle l'empreinte
    /// (`expected` = empreinte validée par l'utilisateur après [`Self::probe`]).
    /// Renvoie le profil à mémoriser (sans le code).
    ///
    /// # Errors
    /// Hôte injoignable, empreinte différente, code invalide.
    pub fn pair(name: &str, address: &str, code: &str, expected: Option<&str>) -> Result<Profile> {
        let (mut client, hello, fp) = Self::open(address, expected, Some(Duration::from_secs(20)))?;
        let token = to_hex(&derive_token(code, &from_hex(&hello.salt)?)?);
        let (grant, host) = client.authenticate(&token).map_err(|e| match e {
            Error::AuthRejected(msg) | Error::AuthDeferred(msg) => Error::Invalid(msg),
            other => other,
        })?;
        let name = name.trim();
        Ok(Profile {
            name: if name.is_empty() {
                host.unwrap_or_else(|| host_label(&hello, address))
            } else {
                name.to_owned()
            },
            address: with_default_port(address),
            fingerprint: fp,
            token,
            role: Some(grant.role),
        })
    }

    /// Connexion à un hôte mémorisé (empreinte vérifiée).
    ///
    /// # Errors
    /// Hôte injoignable, empreinte différente, code révoqué.
    pub fn connect(profile: &Profile, timeout: Option<Duration>) -> Result<Self> {
        let (mut client, _, _) = Self::open(&profile.address, Some(&profile.fingerprint), timeout)?;
        // Seule la réussite compte ici : le rôle et le nom sont relus à la connexion.
        client.authenticate(&profile.token)?;
        Ok(client)
    }

    /// Exécute une requête sur l'hôte.
    ///
    /// # Errors
    /// Erreur de transport ou renvoyée par l'hôte.
    pub fn call(&mut self, req: &Request) -> Result<Value> {
        self.write(req)?;
        control::parse_wire(&self.read()?)
    }

    /// Le dialogue de transfert peut réveiller une lecture bloquée sur sa propre connexion.
    pub(super) fn interrupt_handle(&self) -> Result<TcpStream> {
        self.stream
            .get_ref()
            .sock
            .try_clone()
            .map_err(|e| Error::Remote(e.to_string()))
    }

    /// Connexion dédiée : adapter le délai d'inactivité à chaque phase du transfert.
    pub(super) fn call_with_timeout(&mut self, req: &Request, timeout: Duration) -> Result<Value> {
        let socket = &self.stream.get_ref().sock;
        socket
            .set_read_timeout(Some(timeout))
            .and_then(|()| socket.set_write_timeout(Some(timeout)))
            .map_err(|e| Error::Remote(e.to_string()))?;
        self.call(req)
    }
}

/// Attente après un refus passager : assez pour ne pas remplir le journal de l'hôte, assez peu
/// pour reprendre dès le retour sur le réseau local.
const DEFERRED_RETRY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// Lien réutilisable vers un hôte : connexion rapide partagée + connexions dédiées aux tâches longues.
#[derive(Debug)]
pub struct Link {
    pub profile: Profile,
    shared: Mutex<Option<Client>>,
    /// Refus d'authentification mémorisé : on ne réessaie plus (évite de déclencher
    /// le blocage anti-force-brute de l'hôte avec un jeton révoqué).
    rejected: Mutex<Option<String>>,
    /// Refus passager et son heure : nouvel essai après [`DEFERRED_RETRY`].
    deferred: Mutex<Option<(String, std::time::Instant)>>,
}

impl Link {
    /// Lien vers un hôte appairé ; la connexion est ouverte à la première requête.
    #[must_use]
    pub const fn new(profile: Profile) -> Self {
        Self {
            profile,
            shared: Mutex::new(None),
            rejected: Mutex::new(None),
            deferred: Mutex::new(None),
        }
    }

    /// Requête sur la connexion partagée, ou sur une connexion dédiée si elle peut durer.
    /// Seules les lectures sont réessayées une fois en cas de coupure.
    ///
    /// # Errors
    /// Hôte injoignable ou erreur renvoyée.
    pub fn call(&self, req: &Request) -> Result<Value> {
        if req.is_long() {
            self.on_own_connection(req)
        } else {
            self.on_shared_connection(req)
        }
    }

    fn on_shared_connection(&self, req: &Request) -> Result<Value> {
        self.check_rejected()?;
        let mut guard = lock(&self.shared);
        let result = Self::call_on(&mut guard, &self.profile, req);
        drop(guard);
        self.remember(result)
    }

    /// Exécute une requête courte et décode les données renvoyées par l'hôte.
    ///
    /// # Errors
    /// Erreur de [`Self::call`] ou réponse incompatible avec le type attendu.
    pub fn call_typed<T: DeserializeOwned>(&self, req: &Request) -> Result<T> {
        serde_json::from_value(self.call(req)?).map_err(|source| Error::Json {
            context: tr!("réponse distante", "remote response").into(),
            source,
        })
    }

    fn check_rejected(&self) -> Result<()> {
        let rejected = lock(&self.rejected).clone();
        if let Some(msg) = rejected {
            return Err(Error::AuthRejected(msg));
        }
        match &*lock(&self.deferred) {
            Some((msg, at)) if at.elapsed() < DEFERRED_RETRY => {
                Err(Error::AuthDeferred(msg.clone()))
            }
            _ => Ok(()),
        }
    }

    fn remember(&self, result: Result<Value>) -> Result<Value> {
        match &result {
            Err(Error::AuthRejected(msg)) => *lock(&self.rejected) = Some(msg.clone()),
            Err(Error::AuthDeferred(msg)) => {
                *lock(&self.deferred) = Some((msg.clone(), std::time::Instant::now()));
            }
            _ => {}
        }
        result
    }

    fn call_on(slot: &mut Option<Client>, profile: &Profile, req: &Request) -> Result<Value> {
        let connect = || Client::connect(profile, Some(Duration::from_secs(20)));
        let mut client = match slot.take() {
            Some(client) => client,
            None => connect()?,
        };
        let mut result = client.call(req);
        // Une réponse perdue ne dit pas si la commande a été exécutée.
        if matches!(result, Err(Error::Remote(_))) && safe_to_retry(req) {
            client = connect()?;
            result = client.call(req);
        }
        // Ne pas réutiliser un flux interrompu, même après le dernier essai.
        if !matches!(result, Err(Error::Remote(_) | Error::Json { .. })) {
            *slot = Some(client);
        }
        result
    }

    /// Droits accordés par l'hôte à ce client.
    ///
    /// # Errors
    /// Hôte injoignable ou accès refusé.
    pub fn grant(&self) -> Result<Grant> {
        serde_json::from_value(self.call(&Request::WhoAmI)?)
            .map_err(|e| Error::Remote(trf!("rôle illisible : {e}", "unreadable role: {e}")))
    }

    /// Droits accordés et fonctions proposées par l'hôte.
    ///
    /// # Errors
    /// Hôte injoignable ou accès refusé.
    pub fn session(&self) -> Result<crate::remote::Session> {
        serde_json::from_value(self.call(&Request::WhoAmI)?)
            .map_err(|e| Error::Remote(trf!("rôle illisible : {e}", "unreadable role: {e}")))
    }

    /// Requête qui ne doit pas bloquer les lectures de l'interface : connexion dédiée, sauf pour
    /// les lectures rapides.
    ///
    /// # Errors
    /// Hôte injoignable ou erreur renvoyée.
    pub fn call_dedicated(&self, req: &Request) -> Result<Value> {
        // Lectures rapides et morceaux d'un transfert : courts et nombreux. Une connexion à
        // chaque fois dépasserait vite la limite de l'hôte (20 nouvelles connexions par minute).
        if safe_to_retry(req) && !req.is_long() && !asks_online_service(req) {
            return self.on_shared_connection(req);
        }
        self.on_own_connection(req)
    }

    fn on_own_connection(&self, req: &Request) -> Result<Value> {
        // Même délai de connexion que pour les lectures courtes. L'installation
        // peut ensuite attendre une autorisation ou télécharger plusieurs Gio.
        self.dedicated(req, Duration::from_secs(20), Duration::from_hours(2))
    }

    fn dedicated(&self, req: &Request, handshake: Duration, job: Duration) -> Result<Value> {
        self.check_rejected()?;
        let result = Client::connect(&self.profile, Some(handshake))
            .and_then(|mut client| client.call_with_timeout(req, job));
        self.remember(result)
    }
}

/// Liste positive, indépendante du rôle : une nouvelle opération ne sera jamais
/// rejouée implicitement après une interruption.
const fn safe_to_retry(req: &Request) -> bool {
    matches!(
        req,
        Request::ListServers
            | Request::ServerInfo { .. }
            | Request::WaitUntilReady { .. }
            | Request::GetLogs { .. }
            | Request::ReadLogFile { .. }
            | Request::GetProperties { .. }
            | Request::PlayerHistory { .. }
            | Request::PlayerOverview { .. }
            | Request::ListContent { .. }
            | Request::SearchContent { .. }
            | Request::ListBackups { .. }
            | Request::ListVersions { .. }
            | Request::SearchModpacks { .. }
            | Request::ListJava
            | Request::ListJobs
            | Request::ListWorlds { .. }
            | Request::ListSchedule { .. }
            | Request::ActionLog { .. }
            | Request::CrashDiagnosis { .. }
            | Request::CrashReport { .. }
            | Request::ListFiles { .. }
            | Request::ReadFile { .. }
            | Request::ReadMigration { .. }
            // Lecture d'un morceau, et envoi d'un morceau : renvoyé, il n'est écrit qu'une fois.
            | Request::ReadWorldExport { .. }
            | Request::UploadChunk { .. }
            | Request::GetMetrics { .. }
            | Request::CpuTopology
            | Request::WhoAmI
    )
}

/// Lecture que l'hôte va chercher sur Internet : elle peut dépasser le délai des requêtes courtes.
const fn asks_online_service(req: &Request) -> bool {
    matches!(
        req,
        Request::SearchContent { .. }
            | Request::ListVersions { .. }
            | Request::SearchModpacks { .. }
    )
}

/// Nom d'hôte reçu, nettoyé (caractères de contrôle retirés, 64 caractères au plus).
fn clean_host_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Nom à afficher pour un hôte avant authentification : celui qu'il annonce (anciennes
/// versions), sinon son adresse (les hôtes récents annoncent seulement « mcsm »).
fn host_label(hello: &Hello, address: &str) -> String {
    if hello.host.is_empty() || hello.host == "mcsm" {
        address
            .rsplit_once(':')
            .filter(|(_, port)| port.parse::<u16>().is_ok())
            .map_or(address, |(host, _)| host)
            .trim_matches(['[', ']'])
            .to_owned()
    } else {
        clean_host_name(&hello.host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str) -> Profile {
        Profile {
            name: name.into(),
            address: format!("{name}.lan:47820"),
            fingerprint: "ab".repeat(32),
            token: "01".repeat(32),
            role: None,
        }
    }

    #[test]
    fn a_host_paired_from_the_command_line_survives_a_save_from_the_open_window() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(dir.path());
        // L'interface a chargé la liste au démarrage…
        let mut window = Profiles::load(&paths).unwrap();
        // … puis `mcsm remote pair` ajoute un hôte pendant qu'elle est ouverte.
        let mut cli = Profiles::load(&paths).unwrap();
        cli.upsert(profile("salon"));
        cli.save(&paths).unwrap();
        window.upsert(profile("bureau"));
        window.save(&paths).unwrap();
        let saved = Profiles::load(&paths).unwrap();
        assert!(
            saved.get("salon").is_some(),
            "hôte appairé en ligne de commande perdu"
        );
        assert!(saved.get("bureau").is_some());
    }

    #[test]
    fn forgetting_a_host_is_kept_and_does_not_undo_other_changes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(dir.path());
        let mut first = Profiles::default();
        first.upsert(profile("salon"));
        first.upsert(profile("bureau"));
        first.save(&paths).unwrap();
        let mut window = Profiles::load(&paths).unwrap();
        let mut cli = Profiles::load(&paths).unwrap();
        assert!(cli.remove("salon"));
        cli.save(&paths).unwrap();
        // La fenêtre, qui voit encore « salon », ajoute un hôte : l'oubli reste fait.
        window.upsert(profile("cuisine"));
        window.save(&paths).unwrap();
        let saved = Profiles::load(&paths).unwrap();
        let mut names: Vec<&str> = saved.hosts.iter().map(|p| p.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["bureau", "cuisine"]);
        assert_eq!(
            window.hosts.len(),
            2,
            "la fenêtre reprend le contenu enregistré"
        );
    }
    use crate::remote::Identity;
    use serde_json::json;
    use std::io::Write as _;
    use std::net::TcpListener;

    fn host_dropping_first_reply() -> (Link, std::thread::JoinHandle<Vec<Request>>) {
        let root = tempfile::tempdir().unwrap();
        let identity = Identity::load_or_create(&Paths::rooted(root.path())).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let link = Link::new(Profile {
            name: "test".into(),
            address: listener.local_addr().unwrap().to_string(),
            fingerprint: identity.fingerprint(),
            token: "00".into(),
            role: None,
        });
        // Le premier envoi est bien reçu, mais la connexion tombe avant sa réponse.
        let host = std::thread::spawn(move || {
            let config = identity.server_config().unwrap();
            let mut received = Vec::new();
            for attempt in 0..2 {
                let (tcp, _) = listener.accept().unwrap();
                tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let tls = rustls::ServerConnection::new(Arc::clone(&config)).unwrap();
                let mut stream = BufReader::new(StreamOwned::new(tls, tcp));
                let hello = json!({"mcsm":"","salt":"","host":"mcsm"});
                writeln!(stream.get_mut(), "{hello}").unwrap();
                let mut buffer = String::new();
                stream.read_line(&mut buffer).unwrap();
                let welcome = json!({"ok":true,"data":{"id":"a","label":"test","role":"operator"}});
                writeln!(stream.get_mut(), "{welcome}").unwrap();
                buffer.clear();
                stream.read_line(&mut buffer).unwrap();
                received.push(serde_json::from_str::<Request>(&buffer).unwrap());
                if attempt == 1 {
                    writeln!(stream.get_mut(), "{}", json!({"ok":true,"data":[]})).unwrap();
                }
            }
            received
        });
        (link, host)
    }

    #[test]
    fn player_history_can_retry_but_actions_and_updates_never_replay() {
        for (request, retry) in [
            (json!({"op":"player_history", "server":"demo"}), true),
            (
                json!({"op":"player_action", "server":"demo", "action":"ban", "name":"Alex"}),
                false,
            ),
            (
                json!({"op":"update_content", "server":"demo", "update":{
                    "file":"x.jar", "version":"1.0", "version_id":"123", "current_sha512":"abc"
                }, "backup": true}),
                false,
            ),
            (
                json!({"op":"update_all_content", "server":"demo", "updates":[{
                    "file":"x.jar", "version":"1.0", "version_id":"123", "current_sha512":"abc"
                }], "backup": false}),
                false,
            ),
            (
                json!({"op":"rollback_content", "server":"demo", "file":"x.jar"}),
                false,
            ),
        ] {
            let req: Request = serde_json::from_value(request.clone()).unwrap();
            assert_eq!(safe_to_retry(&req), retry, "{request}");
            assert_eq!(serde_json::to_value(req).unwrap(), request);
        }
        // Client plus ancien, sans le champ `backup` : accepté, sans sauvegarde.
        let old: Request = serde_json::from_value(json!({"op":"update_content", "server":"demo",
            "update":{"file":"x.jar", "version":"1.0", "version_id":"123", "current_sha512":"abc"}}))
        .unwrap();
        assert!(matches!(old, Request::UpdateContent { backup: false, .. }));
    }

    #[test]
    fn migration_retries_only_chunk_reads() {
        let server = "test".to_owned();
        let sha256 = "01".repeat(32);
        let prepare = Request::PrepareMigration {
            server: server.clone(),
        };
        let read = Request::ReadMigration {
            server: server.clone(),
            sha256: sha256.clone(),
            offset: 0,
        };
        let release = Request::ReleaseMigration { server, sha256 };
        for req in [&prepare, &read, &release] {
            assert!(req.needs_host() && req.is_file_op());
        }
        assert!(safe_to_retry(&read));
        assert!(!safe_to_retry(&prepare) && !safe_to_retry(&release));
    }

    #[test]
    fn dedicated_handshake_times_out_while_host_stays_silent() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let link = Link::new(Profile {
            name: "test".into(),
            address: listener.local_addr().unwrap().to_string(),
            fingerprint: String::new(),
            token: "00".into(),
            role: None,
        });
        let (done, waiter) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let _ = done.send(link.dedicated(
                &Request::ListServers,
                Duration::from_millis(200),
                Duration::from_hours(2),
            ));
        });
        let (silent, _) = listener.accept().unwrap();
        let first = waiter.recv_timeout(Duration::from_secs(5));
        drop(silent);
        client.join().unwrap();
        assert!(matches!(first, Ok(Err(Error::Remote(_)))), "{first:?}");
    }

    #[test]
    fn lost_reply_retries_a_read_once() {
        let (link, host) = host_dropping_first_reply();
        let servers: Vec<crate::model::ServerSummary> =
            link.call_typed(&Request::ListServers).unwrap();
        assert_eq!(servers.len(), 0);
        assert_eq!(
            host.join().unwrap(),
            [Request::ListServers, Request::ListServers]
        );
    }

    #[test]
    fn typed_call_reports_an_incompatible_host_response() {
        let (link, host) = host_dropping_first_reply();
        let result = link.call_typed::<Grant>(&Request::WhoAmI);
        assert!(matches!(
            result,
            Err(Error::Json { context, source })
                if context == tr!("réponse distante", "remote response") && source.is_data()
        ));
        assert_eq!(host.join().unwrap(), [Request::WhoAmI, Request::WhoAmI]);
    }

    #[test]
    fn lost_reply_never_replays_a_command_and_the_next_query_reconnects() {
        let (link, host) = host_dropping_first_reply();
        let send = Request::SendCommand {
            server: "test".into(),
            command: "say Hello".into(),
            no_wait: true,
        };
        let result = link.call(&send);
        assert!(matches!(result, Err(Error::Remote(_))));
        assert_eq!(link.call(&Request::ListServers).unwrap(), json!([]));
        assert_eq!(host.join().unwrap(), [send, Request::ListServers]);
    }

    #[test]
    fn two_hosts_with_the_same_name_are_both_kept() {
        let mut profiles = Profiles::default();
        profiles.upsert(profile("salon"));
        let other = Profile {
            address: "192.168.1.20:47820".into(),
            fingerprint: "cd".repeat(32),
            ..profile("salon")
        };
        profiles.upsert(other.clone());
        assert_eq!(profiles.hosts.len(), 2, "le premier hôte a été remplacé");
        // Appairé de nouveau (nouveau code) : remplacé, pas ajouté.
        let token = "02".repeat(32);
        profiles.upsert(Profile {
            token: token.clone(),
            ..profile("salon")
        });
        profiles.upsert(Profile { token, ..other });
        let names: Vec<&str> = profiles.hosts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["salon", "salon (2)"]);
    }

    #[test]
    fn every_address_of_a_name_is_tried() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let open = TcpListener::bind("127.0.0.1:0").unwrap();
        let candidates = [closed.local_addr().unwrap(), open.local_addr().unwrap()];
        drop(closed);
        assert!(connect_any("hôte", &candidates).is_ok());
        assert!(connect_any("hôte", &[]).is_err());
    }

    /// Un refus passager (code Admin en 4G, trop de tentatives) bloquait l'hôte pour de bon.
    #[test]
    fn a_temporary_refusal_does_not_condemn_the_code() {
        let root = tempfile::tempdir().unwrap();
        let identity = Identity::load_or_create(&Paths::rooted(root.path())).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let link = Link::new(Profile {
            address: listener.local_addr().unwrap().to_string(),
            fingerprint: identity.fingerprint(),
            ..profile("test")
        });
        let host = std::thread::spawn(move || {
            let welcome = json!({"ok":true,"data":{"id":"a","label":"test","role":"admin"}});
            for answer in [
                json!({"ok":false, "error":"pas d'ici", "reason":"for_now"}),
                welcome,
                json!({"ok":false, "error":"code révoqué"}),
            ] {
                let (tcp, _) = listener.accept().unwrap();
                let tls = rustls::ServerConnection::new(identity.server_config().unwrap()).unwrap();
                let mut stream = BufReader::new(StreamOwned::new(tls, tcp));
                let hello = json!({"mcsm":"", "salt":"", "host":"mcsm"});
                writeln!(stream.get_mut(), "{hello}").unwrap();
                let mut request = String::new();
                stream.read_line(&mut request).unwrap();
                writeln!(stream.get_mut(), "{answer}").unwrap();
                request.clear();
                if answer["ok"] == true && stream.read_line(&mut request).unwrap_or(0) > 0 {
                    writeln!(stream.get_mut(), "{}", json!({"ok":true,"data":[]})).unwrap();
                }
            }
        });
        let list = || link.call_dedicated(&Request::Backup { server: "x".into() });
        for _ in 0..2 {
            // La deuxième fois, sans déranger l'hôte.
            let refused = list().unwrap_err();
            assert!(refused.to_string().contains("pas d'ici"), "{refused}");
        }
        std::thread::sleep(Duration::from_millis(1100));
        list().unwrap();
        for _ in 0..2 {
            let revoked = list().unwrap_err();
            assert!(matches!(revoked, Error::AuthRejected(_)), "{revoked}");
        }
        host.join().unwrap();
    }

    /// Un gros fichier coupait la connexion : « Broken pipe », sans explication.
    #[test]
    fn a_file_too_big_for_the_host_is_refused_with_a_reason() {
        let request = |size: usize| Request::AddContentFile {
            server: "srv".into(),
            file: "gros.jar".into(),
            data_b64: "A".repeat(size),
        };
        assert!(ensure_sendable(&request(1024)).is_ok());
        let refused = ensure_sendable(&request(160 * 1024 * 1024)).unwrap_err();
        assert!(refused.to_string().contains("120 Mi"), "{refused}");
    }
}
