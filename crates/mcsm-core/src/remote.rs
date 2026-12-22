//! Accès distant : un PC « hôte » expose son gestionnaire en TLS, un autre PC s'y connecte
//! avec un code de connexion.
//!
//! Sécurité :
//! - le code (80 bits, alphabet Crockford) n'est **jamais stocké** : l'hôte n'en garde que
//!   `SHA-256(Argon2id(code, sel))`, le client que `Argon2id(code, sel)` (le jeton) ;
//! - tout passe en TLS 1.2/1.3 ; le certificat auto-signé de l'hôte est épinglé par son
//!   empreinte SHA-256 dès l'appairage (modèle « TOFU » comme SSH) ;
//! - les échecs d'authentification sont ralentis puis bloqués par adresse IP ;
//! - chaque PC a son propre code et son rôle (Lecture, Opérateur, Admin), vérifiés à chaque
//!   requête ; révoquer un code coupe immédiatement ce client, y compris sa session ouverte.

use crate::{tr, trf};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, Version};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::control::Request;
use crate::error::{Error, IoContext, Result};
use crate::http::to_hex;
use crate::paths::Paths;

mod client;
mod host;
pub mod migration;
pub mod redact;

pub use client::{Client, Link, Profile, Profiles, with_default_port};
pub use host::{Limits, Listener, journal_path, journal_tail, serve};

/// Port TCP par défaut de l'accès distant.
pub const DEFAULT_PORT: u16 = 47820;
/// Nom présenté dans le certificat (non vérifié : on épingle l'empreinte).
const TLS_NAME: &str = "mcsm";
/// Alphabet Crockford base32 (sans I, L, O, U) : 32 symboles → 5 bits par caractère.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LEN: usize = 16;
const MAX_FAILURES: u32 = 8;
const FAILURE_WINDOW: Duration = Duration::from_mins(15);

/// Premier message de l'hôte.
#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    mcsm: String,
    salt: String,
    host: String,
}

/// Authentification du client.
#[derive(Debug, Serialize, Deserialize)]
struct Auth {
    token: String,
}

/// Adresse du réseau local, de la machine elle-même ou d'un VPN : privée (RFC 1918), CGNAT
/// `100.64.0.0/10` (Tailscale), lien local, IPv6 locale unique `fc00::/7` (Tailscale, `WireGuard`).
#[must_use]
pub fn is_local_network(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_local_network(IpAddr::V4(v4));
            }
            let first = v6.segments().first().copied().unwrap_or(0);
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// Taille maximale d'une requête Admin (fichiers de mods envoyés en base64).
const MAX_REQUEST_LINE: u64 = 160 * 1024 * 1024;

/// Champ `reason` d'un refus passager : le code est bon, mais pas d'ici ou pas maintenant. Un
/// refus sans ce champ (code invalide, ou hôte plus ancien) est définitif.
pub(crate) const REFUSED_FOR_NOW: &str = "for_now";

/// Réglages côté hôte, stockés dans `config.toml` (section `[remote]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Ces options indépendantes sont des clés du fichier config.toml."
)]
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
    /// Une copie complète contient aussi des données privées de plugins.
    /// Un hôte existant doit pouvoir choisir de l'autoriser après la mise à jour.
    #[serde(default)]
    pub allow_migration: bool,
    /// Codes Admin acceptés depuis Internet (désactivé : seulement depuis le réseau local ou un
    /// VPN). Un code Admin donne le contrôle complet de l'hôte : divulgué, il ne doit pas
    /// suffire depuis n'importe où.
    #[serde(default)]
    pub admin_from_internet: bool,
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
            allow_migration: false,
            admin_from_internet: false,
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
const VIEW_OPS: [&str; 24] = [
    "list_servers",
    "server_info",
    "get_logs",
    "read_log_file",
    "get_properties",
    "player_history",
    "player_overview",
    "content_updates",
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
    "list_schedule",
    // Mesures et diagnostic du lag (lecture seule) ; choisir les cœurs reste Admin.
    "get_metrics",
    "cpu_topology",
    // Explication d'un plantage, chemins de l'hôte masqués ; le rapport brut reste Admin.
    "crash_diagnosis",
    // Mondes d'un serveur (les modifier, importer ou exporter : Admin).
    "list_worlds",
];

/// Opérations d'exploitation (en plus de la consultation).
const OPERATE_OPS: [&str; 10] = [
    "start_server",
    "stop_server",
    "restart_server",
    "kill_server",
    "send_command",
    "player_action",
    "backup",
    "clear_jobs",
    "rescan",
    // Lancer une tâche planifiée existante (créer ou modifier une tâche : Admin).
    "run_task",
];

impl Role {
    /// Tous les rôles, du plus faible au plus fort.
    pub const ALL: [Self; 3] = [Self::Viewer, Self::Operator, Self::Admin];

    /// Libellé.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Viewer => tr!("Lecture", "Viewer"),
            Self::Operator => tr!("Opérateur", "Operator"),
            Self::Admin => "Admin",
        }
    }

    /// Description courte.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Viewer => tr!(
                "voir les serveurs, la console, la config et les fichiers",
                "see servers, console, config and files"
            ),
            Self::Operator => tr!(
                "+ démarrer/arrêter, commandes console, sauvegardes",
                "+ start/stop, console commands, backups"
            ),
            Self::Admin => tr!(
                "tout : création, configuration, mods, fichiers, JVM",
                "everything: creation, configuration, mods, files, JVM"
            ),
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
        // Les envois de fichiers Admin peuvent peser 160 Mio. Inutile de les recopier
        // dans une valeur JSON pour en extraire le nom d'une opération toujours permise.
        self == Self::Admin || op_name(req).is_some_and(|op| self.allows_op(&op))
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

/// Fonctions annoncées par l'hôte dans la réponse à `who_am_i` : un client récent masque
/// celles qu'un hôte plus ancien ne connaît pas, au lieu d'échouer sans explication.
pub const FEATURES: [&str; 10] = [
    "players",
    "mod_updates",
    // Restaurer et supprimer une sauvegarde, rotation et sauvegarde à l'arrêt (1.1).
    "backup_restore",
    // Tâches planifiées (1.1).
    "schedule",
    // Transfert par morceaux d'un serveur arrêté entre deux PC (1.4).
    "migration",
    // Serveurs Horizon (Minecraft 26.3 en Rust) : création, réglages, mises à jour.
    "horizon",
    // Journal des actions : qui a fait quoi, d'où et quand (1.6).
    "action_log",
    // Copie d'un serveur sur le même PC (1.6).
    "duplicate",
    // Explication des plantages (1.7).
    "crash_diagnosis",
    // Gestion des mondes (1.7).
    "worlds",
];

/// Réponse de `who_am_i` : droits accordés et fonctions de l'hôte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(flatten)]
    pub grant: Grant,
    /// Vide pour un hôte antérieur à cette annonce.
    #[serde(default)]
    pub features: Vec<String>,
}

impl Session {
    /// L'hôte propose-t-il cette fonction ?
    #[must_use]
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    /// Session de l'hôte local : tous les droits, toutes les fonctions.
    #[must_use]
    pub fn local() -> Self {
        Self {
            grant: Grant {
                id: "local".into(),
                label: tr!("ce PC", "this PC").into(),
                role: Role::Admin,
            },
            features: FEATURES.iter().map(|f| (*f).to_owned()).collect(),
        }
    }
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
            label: tr!("Code initial", "Initial code").to_owned(),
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
                tr!(
                    "donne un nom au code (ex. « PC de Léo »)",
                    "give the code a name (e.g. “Leo's PC”)"
                )
                .into(),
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
            created: crate::TimestampFormat::AccessCode.now().to_string(),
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
                    label: tr!("Code initial", "Initial code").to_owned(),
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
    getrandom::fill(&mut buf)
        .map_err(|e| Error::Remote(trf!("générateur aléatoire : {e}", "random generator: {e}")))?;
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
        return Err(Error::Invalid(trf!(
            "le code doit contenir {CODE_LEN} caractères (format XXXX-XXXX-XXXX-XXXX)",
            "the code must contain {CODE_LEN} characters (format XXXX-XXXX-XXXX-XXXX)"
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
        return Err(Error::Invalid(
            tr!(
                "hexadécimal de longueur impaire",
                "hexadecimal of odd length"
            )
            .into(),
        ));
    }
    bytes
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
                .ok_or_else(|| {
                    Error::Invalid(tr!("hexadécimal invalide", "invalid hexadecimal").into())
                })
        })
        .collect()
}

/// Comparaison en temps constant.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------- identité TLS de l'hôte

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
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
        std::fs::create_dir_all(&dir).at(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).at(&dir)?;
        // L'écoute, l'interface (empreinte affichée) et `mcsm headless` peuvent arriver ici en
        // même temps au premier lancement : une seule identité est créée, et la clé n'est
        // jamais lue sans son certificat.
        let lock_path = dir.join(".identity.lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .at(&lock_path)?;
        lock.lock().at(&lock_path)?;
        if let (Ok(cert), Ok(key)) = (std::fs::read(&cert_path), std::fs::read(&key_path)) {
            // Installations antérieures : resserrer les droits si besoin.
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))
                .at(&key_path)?;
            drop(lock);
            return Ok(Self { cert, key });
        }
        let generated = rcgen::generate_simple_self_signed(vec![TLS_NAME.to_owned()])
            .map_err(|e| Error::Remote(trf!("certificat : {e}", "certificate: {e}")))?;
        let identity = Self {
            cert: generated.cert.der().to_vec(),
            key: generated.signing_key.serialize_der(),
        };
        write_private(&key_path, &identity.key)?;
        write_private(&cert_path, &identity.cert)?;
        drop(lock);
        Ok(identity)
    }

    /// Empreinte à comparer côté client.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.cert)
    }

    fn server_config(&self) -> Result<Arc<rustls::ServerConfig>> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        // TLS 1.3 seulement : moins d'algorithmes négociables, pas de renégociation (tous les
        // clients MCSM, PC comme Android, le parlent).
        let config = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| tls_err(&e))?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(self.cert.clone())], key)
            .map_err(|e| tls_err(&e))?;
        Ok(Arc::new(config))
    }
}

/// Écrit un fichier privé (0600) dès sa création : pas d'instant où il serait lisible par
/// d'autres comptes.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::fsutil::write_atomic(path, bytes, 0o600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_created_at_the_same_time_from_two_processes_all_work() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(dir.path());
        // L'interface et `mcsm host code` : deux gestionnaires sur la même configuration.
        let gui = crate::Manager::open(paths.clone()).unwrap();
        let cli = crate::Manager::open(paths.clone()).unwrap();
        let start = std::sync::Barrier::new(2);
        let codes: Vec<String> = std::thread::scope(|scope| {
            [(&gui, "PC"), (&cli, "téléphone")]
                .map(|(m, label)| {
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        m.add_access_code(label, Role::Operator, true).unwrap()
                    })
                })
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect()
        });
        let settings = crate::Manager::open(paths).unwrap().global().remote;
        assert_eq!(settings.active_codes().len(), 2, "un code a été écrasé");
        let salt = from_hex(&settings.salt).unwrap();
        for code in codes {
            let token = derive_token(&code, &salt).unwrap();
            assert!(
                settings.grant_for(&token).is_some(),
                "code affiché inutilisable"
            );
        }
    }

    #[test]
    fn a_first_identity_created_from_several_places_at_once_is_the_same_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(dir.path());
        let start = std::sync::Barrier::new(6);
        let prints: Vec<String> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..6)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        Identity::load_or_create(&paths).unwrap().fingerprint()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let stored = Identity::load_or_create(&paths).unwrap();
        assert!(
            prints.iter().all(|p| *p == stored.fingerprint()),
            "empreintes différentes : {prints:?}"
        );
        // La clé enregistrée va bien avec le certificat enregistré.
        stored.server_config().unwrap();
    }

    #[test]
    fn codes_have_expected_shape() {
        let code = generate_code().expect("code");
        assert_eq!(code.len(), 19);
        assert_eq!(normalize_code(&code).len(), CODE_LEN);
        assert_eq!(normalize_code("abcd-oil0 xyz"), "ABCD0110XYZ");
    }

    #[test]
    fn token_and_verifier_match_existing_pairings() {
        // Valeurs enregistrées avec argon2 0.5.3, avant la migration vers 0.6.
        let token = derive_token("0123-4567-89ab-cdef", b"0123456789abcdef").expect("jeton");
        assert_eq!(
            to_hex(&token),
            "16636e1e6edb61445d7213209e0c2b303bd4dd0463bdeb3c297cdc1c73b06be4"
        );
        assert_eq!(
            verifier_of(&token),
            "5540d101446e6c685dac01a57f4e1c445e04cfb60b5f44f721505ce832d3bc31"
        );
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
        // Journal des actions : adresses IP et noms des codes, Admin seulement.
        assert!(!Role::Operator.allows_op("action_log") && Role::Admin.allows_op("action_log"));
        // Copier un serveur crée un serveur et prend de la place : Admin seulement.
        assert!(!Role::Operator.allows_op("duplicate_server"));
        // Diagnostic d'un plantage pour tous ; rapport brut (chemins de l'hôte) : Admin.
        assert!(
            Role::Viewer.allows_op("crash_diagnosis") && !Role::Operator.allows_op("crash_report")
        );
        // Mondes : lister pour tous ; créer, changer, importer, exporter, supprimer : Admin.
        assert!(Role::Viewer.allows_op("list_worlds"));
        for op in [
            "create_world",
            "switch_world",
            "delete_world",
            "import_world",
            "export_world",
            "upload_chunk",
        ] {
            assert!(!Role::Operator.allows_op(op), "{op}");
        }
        // Ressources et diagnostic du lag pour tous ; choisir les cœurs : Admin seulement.
        assert!(Role::Viewer.allows_op("get_metrics") && Role::Viewer.allows_op("cpu_topology"));
        assert!(!Role::Operator.allows_op("set_cpu_cores"));
        // Sauvegardes : créer et lister pour l'Opérateur ; restaurer, supprimer et régler la
        // rotation écrasent ou effacent des données : Admin seulement.
        assert!(Role::Operator.allows_op("backup") && Role::Viewer.allows_op("list_backups"));
        for op in [
            "restore_backup",
            "delete_backup",
            "pin_backup",
            "set_backup_policy",
        ] {
            assert!(
                !Role::Operator.allows_op(op) && !Role::Viewer.allows_op(op),
                "{op}"
            );
            assert!(Role::Admin.allows_op(op), "{op}");
        }
        let restore = Request::RestoreBackup {
            server: "a".into(),
            file: "a.zip".into(),
            scope: crate::model::RestoreScope::World,
        };
        assert!(!Role::Operator.allows(&restore) && Role::Admin.allows(&restore));
        // Planning : lecture pour tous, lancer une tâche pour l'Opérateur, la modifier : Admin.
        assert!(Role::Viewer.allows_op("list_schedule") && !Role::Viewer.allows_op("run_task"));
        assert!(Role::Operator.allows_op("run_task") && !Role::Operator.allows_op("set_schedule"));
        assert!(Role::Admin.allows_op("set_schedule"));
        assert!(Role::Viewer.allows_op("player_overview"));
    }

    #[test]
    fn player_and_mod_permissions_follow_existing_roles() {
        for op in ["player_history", "content_updates"] {
            assert!(Role::Viewer.allows_op(op), "{op}");
        }
        assert!(!Role::Viewer.allows_op("player_action"));
        assert!(Role::Operator.allows_op("player_action"));
        for op in ["update_content", "rollback_content"] {
            assert!(!Role::Operator.allows_op(op), "{op}");
            assert!(Role::Admin.allows_op(op), "{op}");
        }
        for feature in ["players", "mod_updates"] {
            assert!(Session::local().supports(feature), "{feature}");
        }
    }

    #[test]
    fn session_announces_features_and_tolerates_old_hosts() {
        let old: Session =
            serde_json::from_str(r#"{"id":"c1","label":"PC","role":"operator"}"#).unwrap();
        assert_eq!(old.grant.role, Role::Operator);
        assert!(!old.supports("backup_restore"));
        assert!(Session::local().supports("backup_restore"));
        let wire = serde_json::to_value(Session::local()).unwrap();
        assert_eq!(wire["role"], "admin");
        let grant: Grant = serde_json::from_value(wire).unwrap();
        assert_eq!(grant.role, Role::Admin);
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
