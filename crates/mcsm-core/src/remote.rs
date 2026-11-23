//! Accès distant : un PC « hôte » expose son gestionnaire en TLS, un autre PC s'y connecte
//! avec un code de connexion.
//!
//! Sécurité :
//! - le code (80 bits, alphabet Crockford) n'est **jamais stocké** : l'hôte n'en garde que
//!   `SHA-256(Argon2id(code, sel))`, le client que `Argon2id(code, sel)` (le jeton) ;
//! - tout passe en TLS 1.2/1.3 ; le certificat auto-signé de l'hôte est épinglé par son
//!   empreinte SHA-256 dès l'appairage (modèle « TOFU » comme SSH) ;
//! - les échecs d'authentification sont ralentis puis bloqués par adresse IP ;
//! - régénérer le code révoque immédiatement tous les clients, y compris les sessions ouvertes.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, Version};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    ClientConnection, DigitallySignedStruct, ServerConnection, SignatureScheme, StreamOwned,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest as _;

use crate::control::{self, Request};
use crate::error::{Error, IoContext, Result};
use crate::http::to_hex;
use crate::manager::Manager;
use crate::paths::Paths;

/// Port TCP par défaut de l'accès distant.
pub const DEFAULT_PORT: u16 = 47820;
/// Nom présenté dans le certificat (non vérifié : on épingle l'empreinte).
const TLS_NAME: &str = "mcsm";
/// Alphabet Crockford base32 (sans I, L, O, U) : 32 symboles → 5 bits par caractère.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LEN: usize = 16;
const MAX_FAILURES: u32 = 8;
const FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Réglages côté hôte, stockés dans `config.toml` (section `[remote]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bind")]
    pub bind: String,
    /// Sel Argon2id (hex), public, commun à tous les codes de l'hôte.
    #[serde(default)]
    pub salt: String,
    /// Ancien code unique (v0.2/0.3) : traité comme un code Admin « Code initial ».
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verifier: String,
    /// Codes d'accès, chacun avec son rôle.
    #[serde(default)]
    pub codes: Vec<AccessCode>,
    /// Les clients distants (et leur Claude) peuvent-ils lire/modifier les fichiers des serveurs ?
    #[serde(default = "yes")]
    pub allow_files: bool,
}

const fn yes() -> bool {
    true
}

fn default_bind() -> String {
    format!("0.0.0.0:{DEFAULT_PORT}")
}

impl Default for HostSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: default_bind(),
            salt: String::new(),
            verifier: String::new(),
            codes: Vec::new(),
            allow_files: true,
        }
    }
}

/// Niveau d'accès d'un code.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Consulter : liste, état, console, propriétés, fichiers (lecture seule).
    Viewer,
    /// Exploiter : + démarrer/arrêter/redémarrer, commandes console, sauvegardes.
    #[default]
    Operator,
    /// Administrer : tout (création, configuration, mods, fichiers, JVM…).
    Admin,
}

/// Opérations de consultation.
const VIEW_OPS: [&str; 16] = [
    "list_servers",
    "server_info",
    "get_logs",
    "read_log_file",
    "get_properties",
    "list_content",
    "search_content",
    "list_backups",
    "list_versions",
    "search_modpacks",
    "list_java",
    "list_jobs",
    "list_files",
    "read_file",
    "wait_until_ready",
    "who_am_i",
];

/// Opérations d'exploitation (en plus de la consultation).
const OPERATE_OPS: [&str; 8] = [
    "start_server",
    "stop_server",
    "restart_server",
    "kill_server",
    "send_command",
    "backup",
    "clear_jobs",
    "rescan",
];

impl Role {
    /// Tous les rôles, du plus faible au plus fort.
    pub const ALL: [Self; 3] = [Self::Viewer, Self::Operator, Self::Admin];

    /// Libellé.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Viewer => "Lecture",
            Self::Operator => "Opérateur",
            Self::Admin => "Admin",
        }
    }

    /// Description courte.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Viewer => "voir les serveurs, la console, la config et les fichiers",
            Self::Operator => "+ démarrer/arrêter, commandes console, sauvegardes",
            Self::Admin => "tout : création, configuration, mods, fichiers, JVM",
        }
    }

    /// Le rôle autorise-t-il l'opération `op` (nom d'outil / de requête) ?
    #[must_use]
    pub fn allows_op(self, op: &str) -> bool {
        match self {
            Self::Admin => true,
            Self::Operator => VIEW_OPS.contains(&op) || OPERATE_OPS.contains(&op),
            Self::Viewer => VIEW_OPS.contains(&op),
        }
    }

    /// Le rôle autorise-t-il cette requête ?
    #[must_use]
    pub fn allows(self, req: &Request) -> bool {
        op_name(req).is_some_and(|op| self.allows_op(&op))
    }
}

/// Nom d'opération d'une requête (`"start_server"`…).
#[must_use]
pub fn op_name(req: &Request) -> Option<String> {
    serde_json::to_value(req)
        .ok()?
        .get("op")?
        .as_str()
        .map(str::to_owned)
}

/// Un code d'accès : seul son vérificateur est stocké.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessCode {
    pub id: String,
    pub label: String,
    pub role: Role,
    /// `SHA-256(Argon2id(code, sel))` en hex.
    pub verifier: String,
    #[serde(default)]
    pub created: String,
}

/// Identité d'une session authentifiée.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub id: String,
    pub label: String,
    pub role: Role,
}

const LEGACY_ID: &str = "initial";

impl HostSettings {
    /// Au moins un code actif ?
    #[must_use]
    pub const fn has_code(&self) -> bool {
        !self.verifier.is_empty() || !self.codes.is_empty()
    }

    /// Codes actifs (l'ancien code unique apparaît comme Admin « Code initial »).
    #[must_use]
    pub fn active_codes(&self) -> Vec<AccessCode> {
        let legacy = (!self.verifier.is_empty()).then(|| AccessCode {
            id: LEGACY_ID.to_owned(),
            label: "Code initial".to_owned(),
            role: Role::Admin,
            verifier: self.verifier.clone(),
            created: String::new(),
        });
        legacy
            .into_iter()
            .chain(self.codes.iter().cloned())
            .collect()
    }

    /// Crée un code ; renvoie le code en clair (à afficher une seule fois).
    ///
    /// # Errors
    /// Générateur aléatoire indisponible ou libellé vide.
    pub fn add_code(&mut self, label: &str, role: Role) -> Result<String> {
        let label = label.trim();
        if label.is_empty() {
            return Err(Error::Invalid(
                "donne un nom au code (ex. « PC de Léo »)".into(),
            ));
        }
        if self.salt.is_empty() {
            self.salt = to_hex(&random_bytes::<16>()?);
        }
        let code = generate_code()?;
        let token = derive_token(&code, &from_hex(&self.salt)?)?;
        self.codes.push(AccessCode {
            id: to_hex(&random_bytes::<4>()?),
            label: label.to_owned(),
            role,
            verifier: verifier_of(&token),
            created: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        });
        Ok(code)
    }

    /// Révoque un code par identifiant. Renvoie `true` s'il existait.
    pub fn revoke(&mut self, id: &str) -> bool {
        if id == LEGACY_ID && !self.verifier.is_empty() {
            self.verifier.clear();
            return true;
        }
        let before = self.codes.len();
        self.codes.retain(|c| c.id != id);
        self.codes.len() < before
    }

    /// Révoque tous les codes.
    pub fn revoke_all(&mut self) {
        self.verifier.clear();
        self.codes.clear();
    }

    /// Change le rôle d'un code (pris en compte immédiatement par les sessions ouvertes).
    pub fn set_role(&mut self, id: &str, role: Role) {
        // L'ancien code unique devient un code ordinaire dès qu'on change son rôle.
        if id == LEGACY_ID && !self.verifier.is_empty() {
            self.codes.insert(
                0,
                AccessCode {
                    id: LEGACY_ID.to_owned(),
                    label: "Code initial".to_owned(),
                    role,
                    verifier: std::mem::take(&mut self.verifier),
                    created: String::new(),
                },
            );
            return;
        }
        if let Some(c) = self.codes.iter_mut().find(|c| c.id == id) {
            c.role = role;
        }
    }

    /// Code correspondant à un jeton (comparaisons en temps constant).
    #[must_use]
    pub fn grant_for(&self, token: &[u8]) -> Option<Grant> {
        let presented = from_hex(&verifier_of(token)).ok()?;
        self.active_codes()
            .into_iter()
            .filter(|c| from_hex(&c.verifier).is_ok_and(|v| ct_eq(&v, &presented)))
            .map(|c| Grant {
                id: c.id,
                label: c.label,
                role: c.role,
            })
            .next()
    }

    /// Droits actuels d'une session (`None` = code révoqué).
    #[must_use]
    pub fn current_grant(&self, id: &str) -> Option<Grant> {
        self.active_codes()
            .into_iter()
            .find(|c| c.id == id)
            .map(|c| Grant {
                id: c.id,
                label: c.label,
                role: c.role,
            })
    }
}

// ---------------------------------------------------------------- codes et hachage

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0_u8; N];
    getrandom::fill(&mut buf).map_err(|e| Error::Remote(format!("générateur aléatoire : {e}")))?;
    Ok(buf)
}

/// Génère un code `XXXX-XXXX-XXXX-XXXX` (80 bits d'entropie).
///
/// # Errors
/// Générateur aléatoire indisponible.
pub fn generate_code() -> Result<String> {
    let raw = random_bytes::<CODE_LEN>()?;
    let chars: Vec<char> = raw
        .iter()
        .filter_map(|b| ALPHABET.get(usize::from(b & 31)).map(|c| char::from(*c)))
        .collect();
    Ok(chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-"))
}

/// Normalise une saisie : majuscules, sans séparateurs, confusions courantes corrigées.
#[must_use]
pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect()
}

/// Jeton = Argon2id(code normalisé, sel), 32 octets (64 Mio, 3 passes).
///
/// # Errors
/// Code mal formé ou paramètres invalides.
pub fn derive_token(code: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let normalized = normalize_code(code);
    if normalized.len() != CODE_LEN {
        return Err(Error::Invalid(format!(
            "le code doit contenir {CODE_LEN} caractères (format XXXX-XXXX-XXXX-XXXX)"
        )));
    }
    let params =
        Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| Error::Remote(e.to_string()))?;
    let mut out = [0_u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(normalized.as_bytes(), salt, &mut out)
        .map_err(|e| Error::Remote(e.to_string()))?;
    Ok(out)
}

/// Vérificateur stocké par l'hôte.
#[must_use]
pub fn verifier_of(token: &[u8]) -> String {
    to_hex(&sha2::Sha256::digest(token))
}

/// Décode de l'hexadécimal.
///
/// # Errors
/// Caractère non hexadécimal ou longueur impaire.
pub fn from_hex(text: &str) -> Result<Vec<u8>> {
    let bytes = text.trim().as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(Error::Invalid("hexadécimal de longueur impaire".into()));
    }
    bytes
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
                .ok_or_else(|| Error::Invalid("hexadécimal invalide".into()))
        })
        .collect()
}

/// Comparaison en temps constant.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------- identité TLS de l'hôte

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn tls_err(e: &rustls::Error) -> Error {
    Error::Remote(format!("TLS : {e}"))
}

/// Empreinte SHA-256 d'un certificat, groupée par 4 (`AB12 CD34 …`).
#[must_use]
pub fn fingerprint(cert_der: &[u8]) -> String {
    let hex = to_hex(&sha2::Sha256::digest(cert_der)).to_ascii_uppercase();
    hex.as_bytes()
        .chunks(4)
        .filter_map(|c| std::str::from_utf8(c).ok())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Certificat + clé de l'hôte.
#[derive(Debug, Clone)]
pub struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    /// Charge ou crée l'identité dans `~/.config/mcsm/remote/`.
    ///
    /// # Errors
    /// Erreur d'E/S ou de génération du certificat.
    pub fn load_or_create(paths: &Paths) -> Result<Self> {
        let dir = paths.config_dir.join("remote");
        let (cert_path, key_path) = (dir.join("cert.der"), dir.join("key.der"));
        if let (Ok(cert), Ok(key)) = (std::fs::read(&cert_path), std::fs::read(&key_path)) {
            return Ok(Self { cert, key });
        }
        std::fs::create_dir_all(&dir).at(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).at(&dir)?;
        let generated = rcgen::generate_simple_self_signed(vec![TLS_NAME.to_owned()])
            .map_err(|e| Error::Remote(format!("certificat : {e}")))?;
        let identity = Self {
            cert: generated.cert.der().to_vec(),
            key: generated.signing_key.serialize_der(),
        };
        write_private(&key_path, &identity.key)?;
        write_private(&cert_path, &identity.cert)?;
        Ok(identity)
    }

    /// Empreinte à comparer côté client.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.cert)
    }

    fn server_config(&self) -> Result<Arc<rustls::ServerConfig>> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        let config = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| tls_err(&e))?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(self.cert.clone())], key)
            .map_err(|e| tls_err(&e))?;
        Ok(Arc::new(config))
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).at(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).at(path)
}

// ---------------------------------------------------------------- serveur (hôte)

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    mcsm: String,
    salt: String,
    host: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Auth {
    token: String,
}

fn failures() -> &'static Mutex<HashMap<IpAddr, (u32, Instant)>> {
    static FAILURES: OnceLock<Mutex<HashMap<IpAddr, (u32, Instant)>>> = OnceLock::new();
    FAILURES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn locked_out(ip: IpAddr) -> bool {
    let mut map = failures().lock().unwrap_or_else(PoisonError::into_inner);
    map.retain(|_, (_, since)| since.elapsed() < FAILURE_WINDOW);
    map.get(&ip).is_some_and(|(n, _)| *n >= MAX_FAILURES)
}

fn record_failure(ip: IpAddr) {
    let mut map = failures().lock().unwrap_or_else(PoisonError::into_inner);
    let entry = map.entry(ip).or_insert_with(|| (0, Instant::now()));
    entry.0 = entry.0.saturating_add(1);
    drop(map);
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|h| h.trim().to_owned())
        .ok()
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "mcsm".to_owned())
}

/// Réglages relus sur disque : un code régénéré par une autre instance (`mcsm host code`)
/// révoque aussitôt les sessions de l'hôte en cours d'exécution.
fn current_settings(m: &Manager) -> HostSettings {
    crate::registry::GlobalConfig::load(m.paths()).map_or_else(|_| m.global().remote, |g| g.remote)
}

/// Motif de refus d'une requête distante, le cas échéant.
fn refused_remotely(m: &Manager, settings: &HostSettings, req: &Request) -> Option<&'static str> {
    match req {
        Request::ImportExisting { .. } => Some("opération réservée à l'hôte"),
        r if r.is_file_op() && !settings.allow_files => Some(
            "l'hôte n'autorise pas l'accès aux fichiers à distance (Paramètres → Ce PC comme hôte)",
        ),
        // Un chemin Java arbitraire permettrait d'exécuter n'importe quel programme sur l'hôte.
        Request::UpdateSettings {
            java_path: Some(p), ..
        } if !p.as_os_str().is_empty() && !m.javas().iter().any(|j| &j.path == p) => {
            Some("à distance, java_path doit être une JVM détectée sur l'hôte (voir list_java)")
        }
        _ => None,
    }
}

type TlsServer = StreamOwned<ServerConnection, TcpStream>;

fn send_line(stream: &mut BufReader<TlsServer>, value: &Value) -> std::io::Result<()> {
    let w = stream.get_mut();
    writeln!(w, "{value}")?;
    w.flush()
}

/// Taille maximale de la ligne d'authentification (avant authentification).
const MAX_AUTH_LINE: u64 = 4 * 1024;
/// Taille maximale d'une requête authentifiée (fichiers de mods envoyés en base64).
const MAX_REQUEST_LINE: u64 = 160 * 1024 * 1024;
/// Connexions simultanées au plus (protège des connexions laissées ouvertes).
const MAX_SESSIONS: usize = 64;

static SESSIONS: AtomicUsize = AtomicUsize::new(0);

/// Compte une session ouverte tant qu'il existe.
struct SessionSlot;

impl SessionSlot {
    fn acquire() -> Option<Self> {
        SESSIONS
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < MAX_SESSIONS).then(|| n.saturating_add(1))
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for SessionSlot {
    fn drop(&mut self) {
        let _ = SESSIONS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
    }
}

/// Lit une ligne complète d'au plus `limit` octets ; `None` si la connexion se ferme ou si
/// la ligne est trop longue (la session est alors abandonnée).
fn read_line(stream: &mut BufReader<TlsServer>, limit: u64) -> Option<String> {
    let mut line = String::new();
    match stream.by_ref().take(limit).read_line(&mut line) {
        Ok(n) if n > 0 && line.ends_with('\n') => Some(line),
        _ => None,
    }
}

fn session(
    manager: &Weak<Manager>,
    tcp: TcpStream,
    peer: SocketAddr,
    config: Arc<rustls::ServerConfig>,
) {
    let ip = peer.ip();
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(20)));
    let Ok(conn) = ServerConnection::new(config) else {
        return;
    };
    let mut stream = BufReader::new(StreamOwned::new(conn, tcp));
    let Some(m) = manager.upgrade() else { return };
    let settings = current_settings(&m);
    drop(m);
    let hello =
        json!({"mcsm": env!("CARGO_PKG_VERSION"), "salt": settings.salt, "host": hostname()});
    if send_line(&mut stream, &hello).is_err() {
        return;
    }
    // Pas de ligne d'authentification (simple vérification d'empreinte) : pas un échec.
    let Some(auth_line) = read_line(&mut stream, MAX_AUTH_LINE) else {
        return;
    };
    if locked_out(ip) {
        let _ = send_line(
            &mut stream,
            &json!({"ok": false, "error": "trop de tentatives depuis cette adresse — réessaie dans 15 minutes"}),
        );
        return;
    }
    let token = serde_json::from_str::<Auth>(&auth_line)
        .ok()
        .and_then(|a| from_hex(&a.token).ok());
    let grant = token.and_then(|t| settings.grant_for(&t));
    let valid = grant.is_some();
    if !valid {
        record_failure(ip);
        std::thread::sleep(Duration::from_secs(1));
        let _ = send_line(
            &mut stream,
            &json!({"ok": false, "error": "code de connexion invalide ou révoqué"}),
        );
        return;
    }
    let Some(grant) = grant else { return };
    if send_line(&mut stream, &json!({"ok": true, "data": grant})).is_err() {
        return;
    }
    // Session authentifiée : délai d'inactivité plus long.
    let _ = stream
        .get_ref()
        .sock
        .set_read_timeout(Some(Duration::from_secs(30 * 60)));
    while let Some(line) = read_line(&mut stream, MAX_REQUEST_LINE) {
        let Some(m) = manager.upgrade() else { return };
        // Code révoqué ou accès coupé : la session tombe. Le rôle est relu à chaque requête.
        let current = current_settings(&m);
        let Some(grant) = current.current_grant(&grant.id).filter(|_| current.enabled) else {
            let _ = send_line(
                &mut stream,
                &json!({"ok": false, "error": "accès révoqué par l'hôte"}),
            );
            return;
        };
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(Request::WhoAmI) => json!({"ok": true, "data": grant}),
            Ok(req) if !grant.role.allows(&req) => json!({
                "ok": false,
                "error": format!(
                    "ton code « {} » ({}) ne permet pas « {} » — demande un code {} à l'hôte",
                    grant.label,
                    grant.role.label(),
                    op_name(&req).unwrap_or_default(),
                    if Role::Operator.allows(&req) { "Opérateur" } else { "Admin" }
                )
            }),
            Ok(req) => refused_remotely(&m, &current, &req).map_or_else(
                || control::respond_value(&m, &line),
                |why| json!({"ok": false, "error": why}),
            ),
            Err(_) => control::respond_value(&m, &line),
        };
        drop(m);
        if send_line(&mut stream, &response).is_err() {
            return;
        }
    }
}

/// Écouteur distant en cours ; s'arrête avec [`Listener::stop`] ou à sa destruction.
#[derive(Debug)]
pub struct Listener {
    pub addr: SocketAddr,
    pub fingerprint: String,
    stop: Arc<AtomicBool>,
}

impl Listener {
    /// Arrête d'accepter de nouvelles connexions.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Démarre l'écoute TLS selon les réglages de l'hôte.
///
/// # Errors
/// Pas de code généré, adresse invalide, port occupé, erreur TLS.
pub fn serve(manager: &Arc<Manager>) -> Result<Listener> {
    let settings = manager.global().remote;
    if !settings.has_code() {
        return Err(Error::Invalid("génère d'abord un code de connexion".into()));
    }
    let identity = Identity::load_or_create(manager.paths())?;
    let config = identity.server_config()?;
    // L'écouteur précédent peut mettre jusqu'à 200 ms à libérer le port.
    let listener = (0..10)
        .map(|attempt| {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(150));
            }
            TcpListener::bind(&settings.bind)
        })
        .find_map(std::result::Result::ok)
        .ok_or_else(|| Error::Remote(format!("{} : port déjà utilisé", settings.bind)))?;
    let addr = listener
        .local_addr()
        .map_err(|e| Error::Remote(e.to_string()))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| Error::Remote(e.to_string()))?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let weak = Arc::downgrade(manager);
    std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((tcp, peer)) => {
                    // Trop de connexions ouvertes : on refuse simplement (fermeture).
                    let Some(slot) = SessionSlot::acquire() else {
                        continue;
                    };
                    let _ = tcp.set_nonblocking(false);
                    let (weak, config) = (Weak::clone(&weak), Arc::clone(&config));
                    std::thread::spawn(move || {
                        session(&weak, tcp, peer, config);
                        drop(slot);
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    });
    Ok(Listener {
        addr,
        fingerprint: identity.fingerprint(),
        stop,
    })
}

// ---------------------------------------------------------------- client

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
    #[serde(default)]
    pub hosts: Vec<Profile>,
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
    pub fn save(&self, paths: &Paths) -> Result<()> {
        std::fs::create_dir_all(&paths.config_dir).at(&paths.config_dir)?;
        write_private(&Self::file(paths), toml::to_string_pretty(self)?.as_bytes())
    }

    /// Ajoute ou remplace un profil (par nom).
    pub fn upsert(&mut self, profile: Profile) {
        self.hosts.retain(|p| p.name != profile.name);
        self.hosts.push(profile);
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
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(fp.clone());
        match &self.expected {
            Some(expected) if expected != &fp => Err(rustls::Error::General(format!(
                "empreinte de l'hôte inattendue ({fp}) — possible usurpation, ou l'hôte a été réinstallé"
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

impl Client {
    fn open(
        address: &str,
        expected: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<(Self, Hello, String)> {
        let address = with_default_port(address);
        let sock = address
            .to_socket_addrs()
            .map_err(|e| Error::Remote(format!("{address} : {e}")))?
            .next()
            .ok_or_else(|| Error::Remote(format!("{address} : adresse introuvable")))?;
        let tcp = TcpStream::connect_timeout(&sock, Duration::from_secs(8))
            .map_err(|e| Error::Remote(format!("connexion à {address} impossible : {e}")))?;
        tcp.set_read_timeout(timeout)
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
        let hello: Hello = serde_json::from_str(&client.read()?)
            .map_err(|e| Error::Remote(format!("ce n'est pas un hôte MCSM : {e}")))?;
        let fp = verifier
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        Ok((client, hello, fp))
    }

    fn read(&mut self) -> Result<String> {
        let mut line = String::new();
        match self.stream.read_line(&mut line) {
            Ok(n) if n > 0 => Ok(line),
            Ok(_) => Err(Error::Remote("connexion fermée par l'hôte".into())),
            Err(e) => Err(Error::Remote(format!("connexion interrompue : {e}"))),
        }
    }

    fn write(&mut self, value: &impl Serialize) -> Result<()> {
        let text = serde_json::to_string(value).map_err(|source| Error::Json {
            context: "envoi distant".into(),
            source,
        })?;
        let w = self.stream.get_mut();
        writeln!(w, "{text}")
            .and_then(|()| w.flush())
            .map_err(|e| Error::Remote(format!("envoi impossible : {e}")))
    }

    fn authenticate(&mut self, token_hex: &str) -> Result<Grant> {
        self.write(&Auth {
            token: token_hex.to_owned(),
        })?;
        let data =
            control::parse_wire(&self.read()?).map_err(|e| Error::AuthRejected(e.to_string()))?;
        serde_json::from_value(data)
            .map_err(|e| Error::Remote(format!("réponse d'authentification : {e}")))
    }

    /// Contacte un hôte sans s'authentifier : renvoie (nom de l'hôte, empreinte TLS)
    /// pour que l'utilisateur la compare avec celle affichée sur l'hôte.
    ///
    /// # Errors
    /// Hôte injoignable ou qui n'est pas un MCSM.
    pub fn probe(address: &str) -> Result<(String, String)> {
        let (_, hello, fp) = Self::open(address, None, Some(Duration::from_secs(10)))?;
        Ok((hello.host, fp))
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
        let grant = client.authenticate(&token).map_err(|e| match e {
            Error::AuthRejected(msg) => Error::Invalid(msg),
            other => other,
        })?;
        let name = name.trim();
        Ok(Profile {
            name: if name.is_empty() {
                hello.host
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
        let _grant = client.authenticate(&profile.token)?;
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
}

/// Lien réutilisable vers un hôte : connexion rapide partagée + connexions dédiées aux tâches longues.
#[derive(Debug)]
pub struct Link {
    pub profile: Profile,
    shared: Mutex<Option<Client>>,
    /// Refus d'authentification mémorisé : on ne réessaie plus (évite de déclencher
    /// le blocage anti-force-brute de l'hôte avec un jeton révoqué).
    rejected: Mutex<Option<String>>,
}

impl Link {
    #[must_use]
    pub const fn new(profile: Profile) -> Self {
        Self {
            profile,
            shared: Mutex::new(None),
            rejected: Mutex::new(None),
        }
    }

    /// Requête courte (reconnexion automatique une fois).
    ///
    /// # Errors
    /// Hôte injoignable ou erreur renvoyée.
    pub fn call(&self, req: &Request) -> Result<Value> {
        self.check_rejected()?;
        let mut guard = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let result = Self::call_on(&mut guard, &self.profile, req);
        drop(guard);
        self.remember(result)
    }

    fn check_rejected(&self) -> Result<()> {
        self.rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .map_or(Ok(()), |msg| Err(Error::AuthRejected(msg)))
    }

    fn remember(&self, result: Result<Value>) -> Result<Value> {
        if let Err(Error::AuthRejected(msg)) = &result {
            *self.rejected.lock().unwrap_or_else(PoisonError::into_inner) = Some(msg.clone());
        }
        result
    }

    fn call_on(slot: &mut Option<Client>, profile: &Profile, req: &Request) -> Result<Value> {
        for attempt in 0..2_u8 {
            if slot.is_none() {
                *slot = Some(Client::connect(profile, Some(Duration::from_secs(20)))?);
            }
            let Some(client) = slot.as_mut() else {
                continue;
            };
            match client.call(req) {
                Err(Error::Remote(msg)) if attempt == 0 && !msg.contains("révoqué") => {
                    *slot = None;
                }
                other => return other,
            }
        }
        Err(Error::Remote("hôte injoignable".into()))
    }

    /// Droits accordés par l'hôte à ce client.
    ///
    /// # Errors
    /// Hôte injoignable ou accès refusé.
    pub fn grant(&self) -> Result<Grant> {
        serde_json::from_value(self.call(&Request::WhoAmI)?)
            .map_err(|e| Error::Remote(format!("rôle illisible : {e}")))
    }

    /// Requête longue sur une connexion dédiée (création, installation…).
    ///
    /// # Errors
    /// Hôte injoignable ou erreur renvoyée.
    pub fn call_dedicated(&self, req: &Request) -> Result<Value> {
        self.check_rejected()?;
        let result = Client::connect(&self.profile, None).and_then(|mut c| c.call(req));
        self.remember(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_have_expected_shape() {
        let code = generate_code().expect("code");
        assert_eq!(code.len(), 19);
        assert_eq!(normalize_code(&code).len(), CODE_LEN);
        assert_eq!(normalize_code("abcd-oil0 xyz"), "ABCD0110XYZ");
    }

    #[test]
    fn codes_roles_and_revocation() {
        let mut host = HostSettings::default();
        let admin = host.add_code("Moi", Role::Admin).expect("code admin");
        let viewer = host.add_code("Léo", Role::Viewer).expect("code lecture");
        assert!(host.add_code("  ", Role::Viewer).is_err());
        let salt = from_hex(&host.salt).expect("sel");
        let token = |code: &str| derive_token(code, &salt).expect("jeton");
        let g = host
            .grant_for(&token(&viewer.to_lowercase()))
            .expect("accès");
        assert_eq!((g.label.as_str(), g.role), ("Léo", Role::Viewer));
        assert_eq!(
            host.grant_for(&token(&admin)).map(|g| g.role),
            Some(Role::Admin)
        );
        assert!(host.grant_for(&token("AAAA-AAAA-AAAA-AAAA")).is_none());
        host.set_role(&g.id, Role::Operator);
        assert_eq!(
            host.current_grant(&g.id).map(|g| g.role),
            Some(Role::Operator)
        );
        assert!(host.revoke(&g.id));
        assert!(host.grant_for(&token(&viewer)).is_none());
        assert!(host.grant_for(&token(&admin)).is_some());
    }

    #[test]
    fn role_permissions() {
        let start = Request::StartServer { server: "a".into() };
        let read = Request::ReadFile {
            server: "a".into(),
            path: "x".into(),
        };
        let write = Request::WriteFile {
            server: "a".into(),
            path: "x".into(),
            content: String::new(),
        };
        assert!(Role::Viewer.allows(&read) && !Role::Viewer.allows(&start));
        assert!(Role::Operator.allows(&start) && !Role::Operator.allows(&write));
        assert!(Role::Admin.allows(&write));
        assert!(Role::Viewer.allows(&Request::WhoAmI));
    }

    #[test]
    fn legacy_code_is_admin() {
        let host = HostSettings {
            verifier: "ab".into(),
            ..HostSettings::default()
        };
        assert_eq!(
            host.active_codes().first().map(|c| c.role),
            Some(Role::Admin)
        );
    }

    #[test]
    fn helpers() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert_eq!(from_hex("0aff").expect("hex"), [10, 255]);
        assert_eq!(with_default_port("192.168.1.5"), "192.168.1.5:47820");
        assert_eq!(with_default_port("pc.local:1234"), "pc.local:1234");
        assert_eq!(with_default_port("[::1]:9000"), "[::1]:9000");
    }
}
