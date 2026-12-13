//! Mods Horizon (`.hmod`) du registre officiel, relu par l'équipe d'Horizon
//! (<https://github.com/horizon-rust/horizon-mods>).
//!
//! Un serveur Horizon charge les mods de son dossier `horizon-mods/` qui sont activés dans
//! `horizon-mods.txt` (`mod.<id>:true`). MCSM n'installe que des mods de contenu ou
//! WebAssembly (bac à sable d'Horizon) faits pour le serveur, jamais un mod « client ».
//!
//! Chaque fichier est vérifié comme le fait le lanceur d'Horizon : empreinte SHA-256 de
//! l'index, signature minisign de l'auteur s'il a publié une clé, liste des mods retirés, et
//! contenu du paquet (`horizon-mod.toml` du bon projet).

use std::io::Read as _;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::Deserialize;
use sha2::Digest as _;

use crate::error::{Error, IoContext, Result};
use crate::{http, trf};

/// Index du registre (publié sur GitHub Pages par le dépôt du registre).
const INDEX_URL: &str = "https://horizon-rust.github.io/horizon-mods/index.json";
/// Seule origine des fichiers : les publications du dépôt du registre.
const FILES_PREFIX: &str = "https://github.com/horizon-rust/horizon-mods/releases/download/";
/// Taille maximale de l'index.
const MAX_INDEX: u64 = 32 * 1024 * 1024;
/// Taille maximale d'un fichier (limite du registre lui-même).
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// Taille maximale du `horizon-mod.toml` d'un paquet.
const MAX_MANIFEST: u64 = 64 * 1024;
/// Index gardé en mémoire.
const INDEX_CACHE: Duration = Duration::from_secs(3600);
/// Dossier des mods dans un serveur Horizon.
pub const DIR: &str = "horizon-mods";
/// Mods activés (`mod.<id>:true`), à côté du dossier.
pub const LIST: &str = "horizon-mods.txt";

#[derive(Debug, Deserialize)]
pub struct Index {
    pub projects: Vec<Project>,
    #[serde(default)]
    pub revoked: Vec<Revoked>,
}

#[derive(Debug, Deserialize)]
pub struct Project {
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub downloads: u64,
    /// Clé publique minisign de l'auteur : chaque version doit alors être signée.
    #[serde(default)]
    pub key: Option<String>,
    pub versions: Vec<Version>,
}

#[derive(Debug, Deserialize)]
pub struct Version {
    pub version: String,
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub game: String,
    pub file: FileRef,
}

#[derive(Debug, Deserialize)]
pub struct FileRef {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub signature: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Revoked {
    pub id: String,
    /// Absent : tout le projet est retiré.
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub reason: String,
}

/// `horizon-mod.toml` d'un paquet.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub side: Option<String>,
}

fn invalid(fr: &str, en: &str) -> Error {
    Error::Invalid(crate::i18n::pick(fr, en).to_owned())
}

/// Fichier `.hmod` (sans tenir compte de la casse de l'extension).
#[must_use]
pub fn is_package(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("hmod"))
}

/// Identifiant de mod : il finit dans `horizon-mods.txt` et des noms de fichiers.
#[must_use]
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

// ------------------------------------------------------------------ index

/// Dernier index lu et sa date.
static INDEX: Mutex<Option<(Instant, Arc<Index>)>> = Mutex::new(None);

/// Index du registre, gardé une heure en mémoire.
///
/// # Errors
/// Réseau ou index illisible.
pub fn index() -> Result<Arc<Index>> {
    let cache = || INDEX.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, index)) = cache().as_ref()
        && at.elapsed() < INDEX_CACHE
    {
        return Ok(Arc::clone(index));
    }
    let bytes = http::get_capped(INDEX_URL, MAX_INDEX)?;
    let index: Arc<Index> =
        Arc::new(
            serde_json::from_slice(&bytes).map_err(|source| Error::Json {
                context: INDEX_URL.into(),
                source,
            })?,
        );
    *cache() = Some((Instant::now(), Arc::clone(&index)));
    Ok(index)
}

/// Index déjà chargé (sans réseau), s'il date de moins d'une heure.
#[must_use]
pub fn cached_index() -> Option<Arc<Index>> {
    INDEX
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .filter(|(at, _)| at.elapsed() < INDEX_CACHE)
        .map(|(_, index)| Arc::clone(index))
}

#[cfg(test)]
thread_local! {
    /// Tests : ce que « le réseau » renvoie au démarrage d'un serveur, sans l'index en mémoire.
    pub static START_FETCH: std::cell::RefCell<Option<Arc<Index>>> = const { std::cell::RefCell::new(None) };
}

/// Index pour vérifier les mods au démarrage d'un serveur : celui en mémoire, sinon le
/// registre, attendu au plus `wait` (sans réseau, `None` : le démarrage continue).
#[must_use]
pub fn index_for_start(wait: Duration) -> Option<Arc<Index>> {
    #[cfg(test)]
    if let Some(index) = START_FETCH.with(|f| f.borrow().clone()) {
        return Some(index);
    }
    if let Some(index) = cached_index() {
        return Some(index);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    // Un registre lent ne bloque pas le démarrage : la lecture finit en arrière-plan et sert
    // au démarrage suivant.
    std::thread::spawn(move || {
        let _ = tx.send(index());
    });
    rx.recv_timeout(wait).ok().and_then(Result::ok)
}

/// Remplace l'index en mémoire (tests, sans réseau).
#[cfg(test)]
pub fn set_cached_index(index: Index) {
    *INDEX.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), Arc::new(index)));
}

impl Index {
    /// Raison du retrait d'un projet, ou d'un fichier précis de ce projet.
    #[must_use]
    pub fn revoked(&self, id: &str, sha256: &str) -> Option<&str> {
        self.revoked
            .iter()
            .find(|r| {
                r.id == id
                    && r.sha256
                        .as_deref()
                        .is_none_or(|s| s.eq_ignore_ascii_case(sha256))
            })
            .map(|r| r.reason.as_str())
    }

    #[must_use]
    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// Mods qu'un serveur peut charger : contenu ou WebAssembly, pour le serveur ou les deux.
    fn for_servers(&self) -> impl Iterator<Item = (&Project, &Version)> {
        self.projects.iter().filter_map(|p| {
            let v = p.latest()?;
            (p.kind == "mod"
                && v.side.as_deref() != Some("client")
                && self.revoked(&p.id, &v.file.sha256).is_none())
            .then_some((p, v))
        })
    }

    /// Recherche (nom, résumé, identifiant, étiquettes), les plus téléchargés d'abord.
    #[must_use]
    pub fn search(&self, query: &str) -> Vec<crate::modrinth::Hit> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut hits: Vec<(&Project, &Version)> = self
            .for_servers()
            .filter(|(p, _)| {
                let text = format!("{} {} {} {}", p.id, p.name, p.summary, p.tags.join(" "))
                    .to_lowercase();
                words.iter().all(|w| text.contains(w.as_str()))
            })
            .collect();
        hits.sort_by(|a, b| b.0.downloads.cmp(&a.0.downloads).then(a.0.id.cmp(&b.0.id)));
        hits.into_iter()
            .take(30)
            .map(|(p, v)| crate::modrinth::Hit {
                project_id: p.id.clone(),
                slug: p.id.clone(),
                title: p.name.clone(),
                description: p.summary.clone(),
                downloads: p.downloads,
                author: p.authors.join(", "),
                server_side: v.side.clone().unwrap_or_default(),
                categories: p.categories.clone(),
            })
            .collect()
    }
}

impl Project {
    /// Version la plus récente pour Minecraft 26.3 (le registre liste la plus récente d'abord).
    #[must_use]
    pub fn latest(&self) -> Option<&Version> {
        self.versions
            .iter()
            .find(|v| v.game == crate::horizon::GAME_VERSION)
    }
}

// ------------------------------------------------------------------ vérifications

/// Vérifie une signature minisign (Ed25519 ; `ED` : sur l'empreinte BLAKE2b-512 du fichier).
///
/// # Errors
/// Clé ou signature mal formée, clé différente, signature invalide.
pub fn verify_minisign(public_key: &str, signature: &str, data: &[u8]) -> Result<()> {
    let bad = || {
        invalid(
            "signature de l'auteur invalide : fichier refusé",
            "invalid author signature: file refused",
        )
    };
    let b64 = |s: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .map_err(|_| bad())
    };
    let key = b64(public_key)?;
    let (Some(b"Ed"), Some(key_id), Some(key)) = (key.get(..2), key.get(2..10), key.get(10..42))
    else {
        return Err(bad());
    };
    let mut lines = signature.lines().map(|l| l.trim_end_matches('\r'));
    let _untrusted = lines.next().ok_or_else(bad)?;
    let sig = b64(lines.next().ok_or_else(bad)?)?;
    let trusted = lines
        .next()
        .and_then(|l| l.strip_prefix("trusted comment: "))
        .ok_or_else(bad)?;
    let global = b64(lines.next().ok_or_else(bad)?)?;
    let (Some(alg), Some(sig_key_id), Some(sig_bytes)) =
        (sig.get(..2), sig.get(2..10), sig.get(10..74))
    else {
        return Err(bad());
    };
    if sig_key_id != key_id || sig.len() != 74 {
        return Err(bad());
    }
    let message: Vec<u8> = match alg {
        b"ED" => blake2::Blake2b512::digest(data).to_vec(),
        b"Ed" => data.to_vec(),
        _ => return Err(bad()),
    };
    let ed25519 = ed25519()?;
    ed25519
        .verify_signature(key, &message, sig_bytes)
        .map_err(|_| bad())?;
    // Le commentaire de confiance est signé avec la signature.
    let mut signed_comment = sig_bytes.to_vec();
    signed_comment.extend_from_slice(trusted.as_bytes());
    ed25519
        .verify_signature(key, &signed_comment, &global)
        .map_err(|_| bad())
}

fn ed25519() -> Result<&'static dyn rustls::pki_types::SignatureVerificationAlgorithm> {
    use rustls::pki_types::alg_id;
    static PROVIDER: std::sync::OnceLock<rustls::crypto::CryptoProvider> =
        std::sync::OnceLock::new();
    PROVIDER
        .get_or_init(rustls::crypto::aws_lc_rs::default_provider)
        .signature_verification_algorithms
        .all
        .iter()
        .copied()
        .find(|alg| alg.public_key_alg_id() == alg_id::ED25519)
        .ok_or_else(|| invalid("Ed25519 indisponible", "Ed25519 unavailable"))
}

/// Lit `horizon-mod.toml` d'un paquet `.hmod` (archive zip).
///
/// # Errors
/// Pas une archive, manifeste absent, trop gros ou invalide.
pub fn manifest(bytes: &[u8]) -> Result<Manifest> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut text = String::new();
    archive
        .by_name("horizon-mod.toml")?
        .take(MAX_MANIFEST)
        .read_to_string(&mut text)
        .map_err(|_| invalid("horizon-mod.toml illisible", "unreadable horizon-mod.toml"))?;
    let manifest: Manifest = toml::from_str(&text).map_err(|e| {
        Error::Invalid(trf!(
            "horizon-mod.toml invalide : {e}",
            "invalid horizon-mod.toml: {e}"
        ))
    })?;
    if !is_valid_id(&manifest.id) {
        return Err(invalid(
            "identifiant de mod Horizon invalide",
            "invalid Horizon mod id",
        ));
    }
    Ok(manifest)
}

/// Télécharge la dernière version d'un projet et la vérifie entièrement.
/// Renvoie le nom de fichier à utiliser, les octets et la version.
///
/// # Errors
/// Projet inconnu, retiré ou pour le client seul, fichier refusé.
pub fn fetch(index: &Index, project: &str, step: &dyn Fn(&str)) -> Result<Fetched> {
    let p = index.project(project).ok_or_else(|| {
        Error::Invalid(trf!(
            "mod Horizon inconnu : {project}",
            "unknown Horizon mod: {project}"
        ))
    })?;
    let v = p.latest().ok_or_else(|| {
        Error::Invalid(trf!(
            "{} n'a pas de version pour Minecraft {}",
            "{} has no version for Minecraft {}",
            p.name,
            crate::horizon::GAME_VERSION
        ))
    })?;
    step(&trf!(
        "Téléchargement de {} {}",
        "Downloading {} {}",
        p.name,
        v.version
    ));
    let bytes = fetch_version(index, p, v)?;
    Ok(Fetched {
        file: file_name(&p.id, &v.version),
        bytes,
        version: v.version.clone(),
    })
}

/// Version téléchargée et vérifiée.
pub struct Fetched {
    pub file: String,
    pub bytes: Vec<u8>,
    pub version: String,
}

/// Nom local d'un mod : `<id>-<version>.hmod`, sans caractère hors liste.
#[must_use]
pub fn file_name(id: &str, version: &str) -> String {
    let version: String = version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._+-".contains(*c))
        .take(40)
        .collect();
    if version.is_empty() {
        format!("{id}.hmod")
    } else {
        format!("{id}-{version}.hmod")
    }
}

/// Toutes les vérifications d'une version du registre.
///
/// # Errors
/// Voir [`fetch`].
pub fn fetch_version(index: &Index, p: &Project, v: &Version) -> Result<Vec<u8>> {
    if p.kind != "mod" {
        return Err(Error::Invalid(trf!(
            "{} est un mod {} : seuls les mods de contenu et WebAssembly s'installent ici",
            "{} is a {} mod: only content and WebAssembly mods install here",
            p.name,
            p.kind
        )));
    }
    if v.side.as_deref() == Some("client") {
        return Err(Error::Invalid(trf!(
            "{} ne sert qu'aux joueurs (mod client) : rien à installer sur le serveur",
            "{} is only for players (client mod): nothing to install on the server",
            p.name
        )));
    }
    if let Some(reason) = index.revoked(&p.id, &v.file.sha256) {
        return Err(Error::Invalid(trf!(
            "{} a été retiré du registre : {reason}",
            "{} was taken down from the registry: {reason}",
            p.name
        )));
    }
    if !v.file.url.starts_with(FILES_PREFIX) || v.file.size > MAX_FILE || v.file.sha256.len() != 64
    {
        return Err(invalid(
            "fichier du registre refusé (adresse, taille ou empreinte)",
            "registry file refused (address, size or hash)",
        ));
    }
    let bytes = http::get_capped(&v.file.url, MAX_FILE)?;
    let sha = http::to_hex(&sha2::Sha256::digest(&bytes));
    if !sha.eq_ignore_ascii_case(&v.file.sha256) {
        return Err(Error::Checksum(v.file.url.clone()));
    }
    if let Some(key) = &p.key {
        let signature = v.file.signature.as_deref().ok_or_else(|| {
            invalid(
                "version non signée alors que l'auteur signe ses mods : refusée",
                "unsigned version although the author signs their mods: refused",
            )
        })?;
        verify_minisign(key, signature, &bytes)?;
    }
    let manifest = manifest(&bytes)?;
    if manifest.id != p.id || manifest.side.as_deref() == Some("client") {
        return Err(invalid(
            "le paquet ne correspond pas au projet du registre",
            "the package doesn't match the registry project",
        ));
    }
    Ok(bytes)
}

// ------------------------------------------------------------------ activation

/// Active dans `horizon-mods.txt` les mods présents et actifs du dossier.
///
/// Les autres lignes restent telles quelles. Un mod désactivé par MCSM porte le suffixe
/// `.disabled` : le jeu ne le lit pas, quelle que soit sa ligne.
///
/// # Errors
/// Lecture ou écriture impossible.
pub fn sync_list(server: &Path) -> Result<()> {
    let dir = server.join(DIR);
    let mut ids: Vec<String> = Vec::new();
    if dir.is_dir() {
        for entry in std::fs::read_dir(&dir).at(&dir)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_package(&name) || !entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let bytes = std::fs::read(entry.path()).at(&entry.path())?;
            if let Ok(m) = manifest(&bytes) {
                ids.push(m.id);
            }
        }
    }
    let text = crate::manager::read_config_file(server, LIST)?;
    let updated = with_enabled(&text, &ids);
    if updated != text {
        crate::manager::write_config_file(server, LIST, &updated)?;
    }
    Ok(())
}

/// `horizon-mods.txt` avec `mod.<id>:true` pour chaque identifiant.
#[must_use]
pub fn with_enabled(text: &str, ids: &[String]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    for id in ids.iter().filter(|id| is_valid_id(id)) {
        let key = format!("mod.{id}:");
        let line = format!("mod.{id}:true");
        match lines.iter_mut().find(|l| l.trim_start().starts_with(&key)) {
            Some(existing) => *existing = line,
            None => lines.push(line),
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests;
