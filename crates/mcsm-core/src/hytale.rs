//! Serveurs dédiés Hytale : installation via le `hytale-downloader` officiel,
//! configuration `config.json` et authentification « device ».
//!
//! Disposition d'un serveur géré par MCSM (aplatie par rapport à l'archive officielle) :
//!
//! ```text
//! <serveur>/
//! ├── HytaleServer.jar   (+ HytaleServer.aot)
//! ├── Assets.zip
//! ├── config.json, permissions.json, whitelist.json, bans.json   (créés au 1er démarrage)
//! ├── mods/              (.zip / .jar)
//! └── universe/worlds/<monde>/config.json
//! ```

use crate::{tr, trf};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, IoContext, Result};
use crate::http;
use crate::model::{
    CpuAllocation, Flavor, HYTALE_DEFAULT_PORT, HYTALE_JAVA, HytaleAuth, Launch, Memory, Patchline,
    ServerConfig,
};
use crate::mrpack::safe_join;
use crate::registry;

/// Archive officielle du téléchargeur (Linux & Windows).
pub const DOWNLOADER_URL: &str = "https://downloader.hytale.com/hytale-downloader.zip";
/// Jar du serveur.
pub const SERVER_JAR: &str = "HytaleServer.jar";
/// Cache AOT livré à côté du jar (démarrage plus rapide).
pub const AOT_CACHE: &str = "HytaleServer.aot";
/// Archive des assets du jeu.
pub const ASSETS: &str = "Assets.zip";
/// Configuration principale du serveur.
pub const CONFIG: &str = "config.json";

/// Paramètres de création d'un serveur Hytale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HytaleSpec {
    pub name: String,
    pub patchline: Patchline,
    pub memory_mb: Option<u32>,
    pub port: Option<u16>,
}

// ------------------------------------------------------------------ analyse de texte

/// URL d'autorisation « device » (contenant `user_code=`) présente dans une ligne.
///
/// Seules les adresses `https://` d'un domaine `hytale.com` sont retenues : un joueur qui
/// colle un lien dans le chat (repris dans les logs) ne doit pas pouvoir l'afficher comme
/// lien d'autorisation officiel.
#[must_use]
pub fn device_url(line: &str) -> Option<&str> {
    line.split_whitespace()
        // L'URL s'arrête au premier caractère qui ne peut pas en faire partie (code de
        // couleur `ESC [ m` collé à la fin, guillemet…), puis la ponctuation finale est retirée.
        .filter_map(|t| {
            t.split(|c: char| !c.is_ascii_graphic() || "\"'<>`".contains(c))
                .next()
        })
        .map(|t| t.trim_end_matches(['.', ',', ')', ']']))
        .find(|t| user_code(t).is_some() && is_hytale_https(t))
}

/// `https://` vers `hytale.com` ou l'un de ses sous-domaines (sans identifiants ni port).
fn is_hytale_https(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .is_some_and(|host| {
            let host = host.to_ascii_lowercase();
            !host.contains(['@', ':']) && (host == "hytale.com" || host.ends_with(".hytale.com"))
        })
}

/// Code « device » contenu dans une URL d'autorisation (`…?user_code=ABCD-1234`).
#[must_use]
pub fn user_code(url: &str) -> Option<&str> {
    url.split_once('?')
        .map(|(_, query)| query)?
        .split('&')
        .find_map(|pair| pair.strip_prefix("user_code="))
        // Le code ne contient que lettres, chiffres et tirets : on coupe au premier autre caractère.
        .and_then(|code| {
            code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .next()
        })
        .filter(|code| !code.is_empty())
}

/// Où en est l'authentification d'un serveur Hytale, d'après ses logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthStatus {
    /// Rien d'observé depuis le démarrage.
    #[default]
    Unknown,
    /// « No server tokens configured » : le serveur n'est pas authentifié.
    NeedsLogin,
    /// Autorisation « device » en cours (URL affichée).
    Pending,
    /// Authentifié, mais identifiants en mémoire seulement (perdus au redémarrage).
    MemoryOnly,
    /// Identifiants enregistrés chiffrés (`auth.enc`).
    Saved,
    /// Hytale n'a pas pu chiffrer les identifiants (identifiant matériel introuvable).
    SaveFailed,
}

/// Signal d'authentification repéré dans une ligne de log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthSignal<'a> {
    DeviceUrl(&'a str),
    Success,
    MemoryOnly,
    Saved,
    SaveFailed,
    NeedsLogin,
}

/// Message d'une ligne de log, sans ses préfixes entre crochets (`[2026/11/23 12:52:06 INFO]`,
/// `[HytaleServer]`…), et ces préfixes.
fn log_message(line: &str) -> (Vec<&str>, &str) {
    let mut tags = Vec::new();
    let mut rest = line.trim_start();
    while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        tags.push(tag);
        rest = after.trim_start();
    }
    (tags, rest)
}

/// Libellés acceptés devant le lien d'autorisation affiché par le serveur lui-même.
const DEVICE_LABELS: [&str; 7] = [
    "",
    "visit:",
    "or visit:",
    "url:",
    "open:",
    "go to:",
    "or go to:",
];

/// Ligne écrite par un joueur (préfixe `[Chat]`, `[PlayerChatEvent]`…).
fn is_chat(line: &str) -> bool {
    log_message(line)
        .0
        .iter()
        .any(|t| t.to_ascii_lowercase().contains("chat"))
}

/// Lien d'autorisation **affiché par le serveur** (`Or visit: https://…?user_code=…`).
///
/// Une ligne de chat (`[Chat] Bob: Or visit: https://…`) porte le nom du joueur devant le
/// lien : elle est ignorée, pour qu'un joueur ne puisse pas glisser son propre code juste
/// après une demande de connexion.
#[must_use]
pub fn server_device_url(line: &str) -> Option<&str> {
    let (_, message) = log_message(line);
    // Ligne de chat (`[Chat] Visit: https://…` d'un joueur nommé « Visit ») : jamais retenue.
    if is_chat(line) {
        return None;
    }
    let url = device_url(message)?;
    let (label, _) = message.split_once(url)?;
    let label = label.trim().to_ascii_lowercase();
    DEVICE_LABELS.contains(&label.as_str()).then_some(url)
}

/// Classe une ligne de log du serveur selon ce qu'elle dit de l'authentification.
#[must_use]
pub fn auth_signal(line: &str) -> Option<AuthSignal<'_>> {
    // Un joueur qui tape « Authentication successful » ne doit rien changer.
    if is_chat(line) {
        return None;
    }
    if let Some(url) = server_device_url(line) {
        return Some(AuthSignal::DeviceUrl(url));
    }
    let l = line.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| l.contains(n));
    if has(&[
        "cannot derive encryption key",
        "cannot save credentials",
        "failed to get hardware uuid",
    ]) {
        Some(AuthSignal::SaveFailed)
    } else if has(&[
        "credentials saved using: encrypted",
        "loaded encrypted credentials",
        "credential storage changed to: encrypted",
    ]) {
        Some(AuthSignal::Saved)
    } else if has(&["stored in memory only", "will be lost on restart"]) {
        Some(AuthSignal::MemoryOnly)
    } else if is_auth_success(line) {
        Some(AuthSignal::Success)
    } else if has(&[
        "no server tokens configured",
        "server session token not available",
    ]) {
        Some(AuthSignal::NeedsLogin)
    } else {
        None
    }
}

/// Commande qui rend les identifiants persistants (à envoyer **après** l'authentification).
pub const PERSIST_COMMAND: &str = "auth persistence Encrypted";

/// Fichier où Hytale range les identifiants chiffrés.
pub const AUTH_FILE: &str = "auth.enc";

/// La ligne annonce-t-elle une authentification réussie ?
#[must_use]
pub fn is_auth_success(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    l.contains("authentication successful") || l.contains("successfully authenticated")
}

/// Ligne annonçant la fin du démarrage (`Hytale Server Booted!`).
#[must_use]
pub fn is_boot_line(line: &str) -> bool {
    line.contains("Hytale Server Booted")
}

/// Nom du binaire du téléchargeur pour une architecture Rust (`std::env::consts::ARCH`).
#[must_use]
pub fn downloader_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

/// L'entrée d'archive est-elle le binaire Linux du téléchargeur pour `arch` ?
fn is_downloader_binary(entry: &str, arch: &str) -> bool {
    let file = entry.rsplit('/').next().unwrap_or(entry);
    file == format!("hytale-downloader-linux-{arch}")
        || (file == "hytale-downloader" && entry.contains("linux"))
}

/// Version déduite du nom de l'archive téléchargée (`2026.01.17-4b0f30090.zip`).
#[must_use]
pub fn version_from_archive(file_name: &str) -> Option<&str> {
    file_name
        .strip_suffix(".zip")
        .filter(|stem| stem.starts_with(|c: char| c.is_ascii_digit()))
}

/// Où extraire une entrée de l'archive du jeu, relativement au dossier du serveur
/// (`Server/x` → `x`, `Assets.zip` → `Assets.zip`, le reste est ignoré).
#[must_use]
pub fn flatten_entry(entry: &str) -> Option<&str> {
    entry
        .strip_prefix("Server/")
        .or_else(|| (entry == ASSETS).then_some(entry))
        .filter(|rel| !rel.is_empty())
}

// ------------------------------------------------------------------ config.json ↔ propriétés

fn render_scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(_) | Value::Number(_) | Value::Null => Some(v.to_string()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn flatten_into(prefix: &str, map: &Map<String, Value>, out: &mut Vec<(String, String)>) {
    for (k, v) in map {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            Value::Object(inner) => flatten_into(&key, inner, out),
            other => {
                if let Some(text) = render_scalar(other) {
                    out.push((key, text));
                }
            }
        }
    }
}

/// Valeurs scalaires d'un `config.json`, à plat (`Update.Enabled`…).
///
/// # Errors
/// JSON invalide ou racine qui n'est pas un objet.
pub fn json_properties(text: &str) -> Result<Vec<(String, String)>> {
    let root: Value = serde_json::from_str(text).map_err(|source| Error::Json {
        context: CONFIG.into(),
        source,
    })?;
    let map = root.as_object().ok_or_else(|| {
        Error::Invalid(trf!(
            "{CONFIG} : la racine doit être un objet",
            "{CONFIG}: the root must be an object"
        ))
    })?;
    let mut out = Vec::new();
    flatten_into("", map, &mut out);
    Ok(out)
}

/// Convertit `raw` en suivant le type de la valeur existante (ou en le devinant).
fn typed_value(existing: Option<&Value>, key: &str, raw: &str) -> Result<Value> {
    // Message explicite à la place de l'erreur brute de conversion (déjà résumée par `what`).
    let bad = |what: &str| {
        Error::Invalid(trf!(
            "{key} : « {raw} » n'est pas {what}",
            "{key}: “{raw}” is not {what}"
        ))
    };
    match existing {
        Some(Value::Bool(_)) => raw
            .trim()
            .parse::<bool>()
            .map(Value::Bool)
            .map_err(|_| bad(tr!("un booléen", "a boolean"))),
        Some(Value::Number(_)) => serde_json::from_str::<serde_json::Number>(raw.trim())
            .map(Value::Number)
            .map_err(|_| bad(tr!("un nombre", "a number"))),
        Some(Value::String(_)) => Ok(Value::String(raw.to_owned())),
        Some(Value::Array(_) | Value::Object(_)) => Err(Error::Invalid(trf!(
            "{key} est une liste ou un objet : modifie {CONFIG} directement",
            "{key} is a list or an object: edit {CONFIG} directly"
        ))),
        Some(Value::Null) | None => Ok(serde_json::from_str::<Value>(raw.trim())
            .ok()
            .filter(|v| v.is_boolean() || v.is_number() || v.is_null())
            .unwrap_or_else(|| Value::String(raw.to_owned()))),
    }
}

fn set_path(map: &mut Map<String, Value>, key: &str, raw: &str) -> Result<()> {
    match key.split_once('.') {
        None => {
            let value = typed_value(map.get(key), key, raw)?;
            map.insert(key.to_owned(), value);
            Ok(())
        }
        Some((head, rest)) => {
            let child = map
                .entry(head.to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            let inner = child.as_object_mut().ok_or_else(|| {
                Error::Invalid(trf!(
                    "{head} n'est pas un objet dans {CONFIG}",
                    "{head} is not an object in {CONFIG}"
                ))
            })?;
            set_path(inner, rest, raw)
        }
    }
}

/// Applique des modifications `clé à plat = valeur` à un `config.json` en gardant les types.
///
/// # Errors
/// JSON invalide, clé vide ou valeur incompatible avec le type existant.
pub fn apply_json_properties(text: &str, changes: &[(String, String)]) -> Result<String> {
    let mut root: Value = if text.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(text).map_err(|source| Error::Json {
            context: CONFIG.into(),
            source,
        })?
    };
    let map = root.as_object_mut().ok_or_else(|| {
        Error::Invalid(trf!(
            "{CONFIG} : la racine doit être un objet",
            "{CONFIG}: the root must be an object"
        ))
    })?;
    changes.iter().try_for_each(|(k, v)| {
        if k.is_empty() || k.split('.').any(str::is_empty) {
            Err(Error::Invalid(trf!(
                "clé invalide : {k:?}",
                "invalid key: {k:?}"
            )))
        } else {
            set_path(map, k, v)
        }
    })?;
    serde_json::to_string_pretty(&root)
        .map(|s| s + "\n")
        .map_err(|source| Error::Json {
            context: CONFIG.into(),
            source,
        })
}

// ------------------------------------------------------------------ téléchargeur

/// Dossier persistant du téléchargeur (binaire + jetons OAuth réutilisés entre installations).
#[must_use]
pub fn downloader_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("hytale")
}

/// Garantit la présence du binaire `hytale-downloader` et renvoie son chemin.
///
/// # Errors
/// Architecture non prise en charge, erreur réseau ou archive inattendue.
pub fn ensure_downloader(cache_dir: &Path, step: &dyn Fn(&str)) -> Result<PathBuf> {
    let arch = downloader_arch(std::env::consts::ARCH).ok_or_else(|| {
        Error::Invalid(trf!(
            "architecture {} non prise en charge par hytale-downloader",
            "architecture {} not supported by hytale-downloader",
            std::env::consts::ARCH
        ))
    })?;
    let dir = downloader_dir(cache_dir);
    let binary = dir.join(format!("hytale-downloader-linux-{arch}"));
    if binary.is_file() {
        return Ok(binary);
    }
    std::fs::create_dir_all(&dir).at(&dir)?;
    // Les jetons OAuth du téléchargeur sont rangés ici : dossier privé.
    restrict_dir(&dir)?;
    step(tr!(
        "Téléchargement de hytale-downloader",
        "Downloading hytale-downloader"
    ));
    let archive_path = dir.join("hytale-downloader.zip");
    http::download(DOWNLOADER_URL, &archive_path, None, &|_, _| {})?;
    let file = std::fs::File::open(&archive_path).at(&archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let index = (0..archive.len())
        .find(|&i| {
            archive
                .name_for_index(i)
                .and_then(std::result::Result::ok)
                .is_some_and(|n| is_downloader_binary(&n, arch))
        })
        .ok_or_else(|| {
            Error::Invalid(trf!(
                "binaire hytale-downloader-linux-{arch} absent de l'archive officielle",
                "hytale-downloader-linux-{arch} binary missing from the official archive"
            ))
        })?;
    let mut entry = archive.by_index(index)?;
    install_executable(&mut entry, &binary)?;
    crate::fsutil::remove_leftover(&archive_path);
    Ok(binary)
}

/// Écrit un exécutable sous un nom temporaire puis le renomme : une copie interrompue
/// (disque plein, archive abîmée) ne laisse pas un binaire tronqué, réutilisé ensuite tel quel.
fn install_executable(source: &mut dyn Read, binary: &Path) -> Result<()> {
    let part = binary.with_extension("part");
    let written = (|| {
        let mut out = std::fs::File::create(&part).at(&part)?;
        std::io::copy(source, &mut out).at(&part)?;
        out.sync_all().at(&part)?;
        drop(out);
        make_executable(&part)?;
        std::fs::rename(&part, binary).at(binary)
    })();
    if written.is_err() {
        crate::fsutil::remove_leftover(&part);
    }
    written
}

#[cfg(unix)]
fn restrict_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).at(path)
}

#[cfg(not(unix))]
fn restrict_dir(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).at(path)
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

/// Relaie chaque ligne d'un flux dans `tx`.
fn pump(pipe: impl Read + Send + 'static, tx: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        BufReader::new(pipe)
            .lines()
            .map_while(std::result::Result::ok)
            .try_for_each(|l| tx.send(crate::ansi::strip(&l).into_owned()))
    });
}

/// Lance le téléchargeur et renvoie l'archive du jeu obtenue.
///
/// L'URL d'autorisation (premier lancement ou jetons expirés) reste affichée dans la tâche
/// tant que le téléchargement n'a pas commencé.
fn run_downloader(binary: &Path, patchline: Patchline, step: &dyn Fn(&str)) -> Result<PathBuf> {
    let dir = binary.parent().ok_or_else(|| {
        Error::Invalid(
            tr!(
                "dossier du téléchargeur introuvable",
                "downloader folder not found"
            )
            .into(),
        )
    })?;
    restrict_dir(dir)?;
    let mut child = Command::new(binary)
        .arg("-patchline")
        .arg(patchline.as_arg())
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .at(binary)?;
    let (tx, rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        pump(out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, tx);
    }
    let mut auth: Option<String> = None;
    let mut tail: VecDeque<String> = VecDeque::new();
    for line in rx {
        let line = line.trim().to_owned();
        if line.is_empty() {
            continue;
        }
        if let Some(url) = device_url(&line) {
            auth = Some(url.to_owned());
        } else if is_auth_success(&line) || line.contains('%') {
            auth = None;
        }
        step(&auth.as_ref().map_or_else(
            || line.clone(),
            |url| {
                trf!(
                    "🔑 Autorise le téléchargement sur {url} — {line}",
                    "🔑 Authorize the download at {url} — {line}"
                )
            },
        ));
        tail.push_back(line);
        if tail.len() > 12 {
            tail.pop_front();
        }
    }
    let status = child.wait().at(binary)?;
    if !status.success() {
        return Err(Error::Installer {
            code: status.code(),
            tail: Vec::from(tail).join("\n"),
        });
    }
    game_archives(dir)
        .into_iter()
        .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        .ok_or_else(|| Error::Installer {
            code: status.code(),
            tail: trf!(
                "aucune archive de jeu produite\n{}",
                "no game archive produced\n{}",
                Vec::from(tail).join("\n")
            ),
        })
}

/// Archives de jeu (`<version>.zip`) présentes dans `dir`.
fn game_archives(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .and_then(version_from_archive)
                        .is_some()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Début du nom du dossier d'extraction, à côté des fichiers du serveur.
const STAGING: &str = ".hytale-";

/// Extrait l'archive du jeu dans `dir` (aplatie). Avec `keep_configs`, les `.json` existants
/// (configuration, permissions…) ne sont pas écrasés.
///
/// Tout est d'abord extrait à côté, puis mis en place par renommage, le serveur et ses données
/// en dernier : disque plein ou archive abîmée laissent la version installée intacte.
///
/// # Errors
/// Archive invalide, chemin dangereux, place insuffisante ou erreur d'écriture.
pub fn extract_game(archive_path: &Path, dir: &Path, keep_configs: bool) -> Result<usize> {
    let file = std::fs::File::open(archive_path).at(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    // Extraction interrompue par une coupure : plusieurs Gio à rendre avant de mesurer la place.
    for item in std::fs::read_dir(dir).at(dir)?.flatten() {
        let name = item.file_name();
        if name.to_string_lossy().starts_with(STAGING) && crate::fsutil::is_temporary(&item.path())
        {
            crate::fsutil::remove_leftover_dir(&item.path());
        }
    }
    check_room(&mut archive, dir)?;
    let staging = tempfile::Builder::new()
        .prefix(STAGING)
        .suffix(".mcsm-tmp")
        .tempdir_in(dir)
        .at(dir)?;
    let mut files: Vec<PathBuf> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        let Some(rel) = flatten_entry(&name) else {
            continue;
        };
        let dest = safe_join(dir, rel)?;
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).at(&dest)?;
            continue;
        }
        let is_json = Path::new(rel).extension().is_some_and(|x| x == "json");
        if keep_configs && is_json && dest.exists() {
            continue;
        }
        let staged = safe_join(staging.path(), rel)?;
        if let Some(parent) = staged.parent() {
            std::fs::create_dir_all(parent).at(parent)?;
        }
        let mut out = std::fs::File::create(&staged).at(&staged)?;
        std::io::copy(&mut entry, &mut out).at(&staged)?;
        files.push(PathBuf::from(rel));
    }
    let core = |rel: &Path| rel == Path::new(SERVER_JAR) || rel == Path::new(ASSETS);
    if !(staging.path().join(SERVER_JAR).is_file() && staging.path().join(ASSETS).is_file()) {
        return Err(Error::Invalid(trf!(
            "archive Hytale inattendue : {SERVER_JAR} ou {ASSETS} manquant",
            "unexpected Hytale archive: {SERVER_JAR} or {ASSETS} missing"
        )));
    }
    files.sort_by_key(|rel| core(rel));
    files.dedup();
    for rel in &files {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).at(parent)?;
        }
        std::fs::rename(staging.path().join(rel), &dest).at(&dest)?;
    }
    Ok(files.len())
}

/// L'ancienne version reste en place pendant l'extraction : la nouvelle doit tenir à côté.
fn check_room(archive: &mut zip::ZipArchive<std::fs::File>, dir: &Path) -> Result<()> {
    let mut needed: u64 = 0;
    for i in 0..archive.len() {
        needed = needed.saturating_add(archive.by_index_raw(i)?.size());
    }
    if crate::metrics::disk_free(dir).is_some_and(|free| free < needed) {
        return Err(Error::Invalid(trf!(
            "place insuffisante : Hytale demande {} de libre",
            "not enough space: Hytale needs {} free",
            http::human_bytes(needed)
        )));
    }
    Ok(())
}

/// Télécharge la dernière version du canal et l'extrait dans `dir`. Renvoie la version.
fn fetch_into(
    cache_dir: &Path,
    dir: &Path,
    patchline: Patchline,
    keep_configs: bool,
    step: &dyn Fn(&str),
) -> Result<String> {
    // Le téléchargeur, ses jetons et l'archive produite partagent un dossier : deux
    // installations ensemble prendraient l'archive l'une de l'autre.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = TURN.try_lock().unwrap_or_else(|_| {
        step(tr!(
            "En attente d'un autre téléchargement de Hytale",
            "Waiting for another Hytale download"
        ));
        crate::sync::lock(&TURN)
    });
    let binary = ensure_downloader(cache_dir, step)?;
    step(tr!(
        "Lancement de hytale-downloader (une autorisation peut être demandée)",
        "Running hytale-downloader (an authorization may be requested)"
    ));
    let archive = run_downloader(&binary, patchline, step)?;
    let version = archive
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(version_from_archive)
        .unwrap_or("?")
        .to_owned();
    step(&trf!(
        "Extraction de Hytale {version}",
        "Extracting Hytale {version}"
    ));
    let result = extract_game(&archive, dir, keep_configs);
    crate::fsutil::remove_leftover(&archive);
    result.map(|_| version)
}

/// Configuration initiale d'un serveur Hytale.
#[must_use]
pub fn initial_config(
    name: &str,
    version: &str,
    spec: &HytaleSpec,
    memory: Memory,
) -> ServerConfig {
    ServerConfig {
        name: name.to_owned(),
        mc_version: version.to_owned(),
        flavor: Flavor::Hytale {
            patchline: spec.patchline,
        },
        launch: Launch::Hytale {
            jar: SERVER_JAR.into(),
            assets: ASSETS.into(),
            port: spec.port.unwrap_or(HYTALE_DEFAULT_PORT),
            auth: HytaleAuth::Authenticated,
            backup_minutes: None,
        },
        java_major: Some(HYTALE_JAVA),
        java_path: None,
        memory,
        jvm_args: Vec::new(),
        auto_restart: false,
        cpu: CpuAllocation::All,
        backup: crate::model::BackupPolicy::default(),
        schedule: Vec::new(),
    }
}

/// Crée un serveur Hytale dans `dir` (dossier déjà réservé et vide).
///
/// # Errors
/// Nom invalide, téléchargeur en échec (autorisation refusée / expirée), erreur d'E/S.
pub fn create(
    cache_dir: &Path,
    dir: &Path,
    spec: &HytaleSpec,
    step: &dyn Fn(&str),
) -> Result<ServerConfig> {
    let name = spec.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid(
            tr!("le nom du serveur est vide", "the server name is empty").into(),
        ));
    }
    // Hytale demande au moins 4 Gio.
    let memory =
        Memory::new(4096, spec.memory_mb.unwrap_or(4096).max(4096)).map_err(Error::Invalid)?;
    std::fs::create_dir_all(dir).at(dir)?;
    let version = fetch_into(cache_dir, dir, spec.patchline, false, step)?;
    std::fs::create_dir_all(dir.join("mods")).at(dir)?;
    let config = initial_config(name, &version, spec, memory);
    registry::save_config(dir, &config)?;
    step(tr!(
        "Serveur Hytale prêt — démarre-le puis lance l'authentification",
        "Hytale server ready — start it then run the authentication"
    ));
    Ok(config)
}

/// Met à jour un serveur Hytale arrêté vers la dernière version de son canal.
///
/// # Errors
/// Pas un serveur Hytale, téléchargeur en échec, erreur d'E/S.
pub fn update(
    cache_dir: &Path,
    dir: &Path,
    config: &mut ServerConfig,
    step: &dyn Fn(&str),
) -> Result<String> {
    let Flavor::Hytale { patchline } = config.flavor else {
        return Err(Error::Invalid(trf!(
            "« {} » n'est pas un serveur Hytale",
            "“{}” is not a Hytale server",
            config.name
        )));
    };
    let version = fetch_into(cache_dir, dir, patchline, true, step)?;
    let previous = std::mem::replace(&mut config.mc_version, version.clone());
    registry::save_config(dir, config)?;
    Ok(if previous == version {
        trf!(
            "Hytale {version} réinstallé (déjà à jour)",
            "Hytale {version} reinstalled (already up to date)"
        )
    } else {
        format!("Hytale {previous} → {version}")
    })
}

/// Arguments placés après les options JVM.
#[must_use]
pub fn launch_args(
    dir: &Path,
    jar: &Path,
    assets: &Path,
    port: u16,
    auth: HytaleAuth,
    backup_minutes: Option<u32>,
) -> Vec<String> {
    let aot = dir.join(AOT_CACHE);
    let mut args: Vec<String> = aot
        .is_file()
        .then(|| format!("-XX:AOTCache={AOT_CACHE}"))
        .into_iter()
        .collect();
    args.extend([
        "-jar".to_owned(),
        jar.display().to_string(),
        "--assets".to_owned(),
        assets.display().to_string(),
        "--bind".to_owned(),
        format!("0.0.0.0:{port}"),
        "--auth-mode".to_owned(),
        auth.as_arg().to_owned(),
    ]);
    if let Some(minutes) = backup_minutes.filter(|m| *m > 0) {
        args.extend([
            "--backup".to_owned(),
            "--backup-dir".to_owned(),
            "hytale-backups".to_owned(),
            "--backup-frequency".to_owned(),
            minutes.to_string(),
        ]);
    }
    args
}

/// Le serveur ressemble-t-il à une installation Hytale (jar + assets) ?
#[must_use]
pub fn looks_like_hytale(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let jar = [SERVER_JAR, "Server/HytaleServer.jar"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| dir.join(p).is_file())?;
    let assets = [ASSETS, "../Assets.zip"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| dir.join(p).is_file())?;
    Some((jar, assets))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_downloader_copy_leaves_no_binary() {
        struct Broken(usize);
        impl Read for Broken {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0 == 0 {
                    return Err(std::io::Error::other("archive abîmée"));
                }
                self.0 -= 1;
                buf[0] = b'x';
                Ok(1)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("hytale-downloader-linux-amd64");
        assert!(install_executable(&mut Broken(10), &binary).is_err());
        assert!(
            !binary.exists(),
            "un binaire tronqué serait réutilisé à chaque création"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        install_executable(&mut &b"#!/bin/sh\n"[..], &binary).unwrap();
        assert_eq!(std::fs::read(&binary).unwrap(), b"#!/bin/sh\n");
    }

    #[test]
    fn finds_device_url() {
        assert_eq!(
            device_url("Or visit: https://accounts.hytale.com/device?user_code=ABCD-1234"),
            Some("https://accounts.hytale.com/device?user_code=ABCD-1234")
        );
        for fake in [
            "https://evil.example/device?user_code=X",
            "https://accounts.hytale.com@evil.example/?user_code=X",
            "https://hytale.com.evil.example/?user_code=X",
            "http://accounts.hytale.com/device?user_code=X",
        ] {
            assert_eq!(device_url(fake), None, "{fake}");
        }
        assert_eq!(
            device_url("Visit: https://accounts.hytale.com/device"),
            None
        );
        // Code de couleur collé à la fin (console Hytale) ou caractère parasite.
        let colored = "Or visit: https://oauth.accounts.hytale.com/oauth2/device/verify?user_code=UXVjwuHD\u{1b}[m";
        let url = device_url(colored);
        assert_eq!(
            url,
            Some("https://oauth.accounts.hytale.com/oauth2/device/verify?user_code=UXVjwuHD")
        );
        assert_eq!(url.and_then(user_code), Some("UXVjwuHD"));
        assert_eq!(
            device_url("(https://accounts.hytale.com/device?user_code=AB-12).").and_then(user_code),
            None,
            "parenthèse ouvrante : pas une URL https"
        );
        assert_eq!(
            device_url("lien: https://accounts.hytale.com/device?user_code=AB-12)."),
            Some("https://accounts.hytale.com/device?user_code=AB-12")
        );
        assert_eq!(user_code("https://x/?user_code=AB%1Bxx"), Some("AB"));
        // Lien affiché par le serveur (avec ou sans préfixes de log) : retenu.
        for line in [
            "Or visit: https://accounts.hytale.com/device?user_code=AB-12",
            "[2026/11/23 12:52:06   INFO]    [AuthCommand] Or visit: https://accounts.hytale.com/device?user_code=AB-12",
            "https://accounts.hytale.com/device?user_code=AB-12",
        ] {
            assert_eq!(
                server_device_url(line),
                Some("https://accounts.hytale.com/device?user_code=AB-12"),
                "{line}"
            );
        }
        // Lien recopié dans le chat par un joueur : ignoré.
        for chat in [
            "[2026/11/23 12:52:07   INFO]    [Chat] Bob: Or visit: https://accounts.hytale.com/device?user_code=EVIL",
            "[Chat] <Bob> https://accounts.hytale.com/device?user_code=EVIL",
            "Bob: https://accounts.hytale.com/device?user_code=EVIL",
            // Joueur nommé comme un libellé accepté.
            "[2026/11/23 12:52:07   INFO]    [Chat] Visit: https://accounts.hytale.com/device?user_code=EVIL",
            "[chat] Url: https://accounts.hytale.com/device?user_code=EVIL",
            "[PlayerChatEvent] Open: https://accounts.hytale.com/device?user_code=EVIL",
        ] {
            assert_eq!(server_device_url(chat), None, "{chat}");
            assert_eq!(auth_signal(chat), None, "{chat}");
        }
        // Un joueur qui tape ce que le serveur écrirait ne change pas l'état de connexion.
        for chat in [
            "[2026/11/23 12:52:07   INFO]    [Chat] Bob: Authentication successful!",
            "[Chat] Bob: Credentials saved using: Encrypted",
            "[Chat] Bob: credentials stored in memory only",
            "[PlayerChatEvent] Bob: No server tokens configured",
        ] {
            assert_eq!(auth_signal(chat), None, "{chat}");
        }
        assert_eq!(user_code("https://x/?user_code=\u{1b}[m"), None);
        assert!(is_auth_success("[HytaleServer] Authentication successful!"));
        assert_eq!(
            auth_signal(
                "WARNING: Credentials stored in memory only - they will be lost on restart!"
            ),
            Some(AuthSignal::MemoryOnly)
        );
        assert_eq!(
            auth_signal(
                "[EncryptedAuthCredentialStore] Cannot save credentials - no encryption key available"
            ),
            Some(AuthSignal::SaveFailed)
        );
        assert_eq!(
            auth_signal("[ServerAuthManager] Credentials saved using: Encrypted"),
            Some(AuthSignal::Saved)
        );
        assert_eq!(
            auth_signal(
                "[HytaleServer] No server tokens configured. Use /auth login to authenticate."
            ),
            Some(AuthSignal::NeedsLogin)
        );
        assert_eq!(
            auth_signal("Authentication successful! Mode: OAUTH_DEVICE"),
            Some(AuthSignal::Success)
        );
        assert!(is_boot_line(
            "[2026/01/17 12:00:00   INFO] [HytaleServer] Hytale Server Booted!"
        ));
    }

    #[test]
    fn archive_names() {
        assert_eq!(
            version_from_archive("2026.01.17-4b0f30090.zip"),
            Some("2026.01.17-4b0f30090")
        );
        assert_eq!(version_from_archive("hytale-downloader.zip"), None);
        assert_eq!(
            flatten_entry("Server/HytaleServer.jar"),
            Some("HytaleServer.jar")
        );
        assert_eq!(flatten_entry("Assets.zip"), Some("Assets.zip"));
        assert_eq!(flatten_entry("start.sh"), None);
        assert!(is_downloader_binary(
            "hytale-downloader-linux-amd64",
            "amd64"
        ));
        assert!(!is_downloader_binary(
            "hytale-downloader-windows-amd64.exe",
            "amd64"
        ));
        assert_eq!(downloader_arch("x86_64"), Some("amd64"));
    }

    #[test]
    fn json_roundtrip_keeps_types() {
        let text =
            r#"{"ServerName":"Ma base","MaxPlayers":20,"Update":{"Enabled":true},"Mods":[]}"#;
        let props = json_properties(text).expect("json");
        assert!(props.contains(&("Update.Enabled".into(), "true".into())));
        assert!(!props.iter().any(|(k, _)| k == "Mods"));
        let out = apply_json_properties(
            text,
            &[
                ("MaxPlayers".into(), "32".into()),
                ("Update.Enabled".into(), "false".into()),
                ("MOTD".into(), "Salut".into()),
            ],
        )
        .expect("apply");
        let v: Value = serde_json::from_str(&out).expect("json");
        assert_eq!(v["MaxPlayers"], 32);
        assert_eq!(v["Update"]["Enabled"], false);
        assert_eq!(v["MOTD"], "Salut");
        assert!(apply_json_properties(text, &[("MaxPlayers".into(), "beaucoup".into())]).is_err());
        assert!(apply_json_properties(text, &[("Mods".into(), "x".into())]).is_err());
    }

    #[test]
    fn launch_arguments() {
        let args = launch_args(
            Path::new("/nonexistent"),
            Path::new(SERVER_JAR),
            Path::new(ASSETS),
            5521,
            HytaleAuth::Offline,
            Some(30),
        );
        assert_eq!(
            args,
            [
                "-jar",
                SERVER_JAR,
                "--assets",
                ASSETS,
                "--bind",
                "0.0.0.0:5521",
                "--auth-mode",
                "offline",
                "--backup",
                "--backup-dir",
                "hytale-backups",
                "--backup-frequency",
                "30"
            ]
        );
    }

    #[test]
    fn two_downloads_never_share_the_downloader_folder_at_the_same_time() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let dir = downloader_dir(&cache);
        std::fs::create_dir_all(&dir).unwrap();
        let arch = downloader_arch(std::env::consts::ARCH).unwrap();
        let binary = dir.join(format!("hytale-downloader-linux-{arch}"));
        // Deux téléchargeurs ensemble : le second note « overlap ».
        std::fs::write(
            &binary,
            "#!/bin/sh\nmkdir busy || echo x > overlap\nsleep 0.4\nrmdir busy\nexit 1\n",
        )
        .unwrap();
        make_executable(&binary).unwrap();
        std::thread::scope(|scope| {
            for name in ["a", "b"] {
                let (cache, dest) = (&cache, root.path().join(name));
                scope.spawn(move || {
                    assert!(fetch_into(cache, &dest, Patchline::Release, false, &|_| {}).is_err());
                });
            }
        });
        assert!(!dir.join("overlap").exists());
    }

    /// Une mise à jour ratée laissait le nouveau serveur avec les anciennes données.
    #[test]
    fn a_failed_update_leaves_the_installed_version_untouched() {
        use std::io::Write as _;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("srv");
        std::fs::create_dir_all(&dir).unwrap();
        for file in [SERVER_JAR, ASSETS] {
            std::fs::write(dir.join(file), "ancien").unwrap();
        }
        let archive = root.path().join("jeu.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (file, data) in [
            ("Server/HytaleServer.jar", "nouveau"),
            ("Assets.zip", "DONNEES"),
        ] {
            zip.start_file(file, options).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        // Données abîmées : leur somme de contrôle ne correspond plus.
        let good = std::fs::read(&archive).unwrap();
        let mut bad = good.clone();
        let at = bad.windows(7).position(|w| w == b"DONNEES").unwrap();
        bad[at] = b'X';
        std::fs::write(&archive, bad).unwrap();
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
        // Reste d'une extraction coupée par une panne de courant.
        std::fs::create_dir(dir.join(".hytale-abc.mcsm-tmp")).unwrap();
        assert!(extract_game(&archive, &dir, true).is_err());
        assert_eq!(
            (read(SERVER_JAR), read(ASSETS)),
            ("ancien".into(), "ancien".into())
        );
        std::fs::write(&archive, good).unwrap();
        assert_eq!(extract_game(&archive, &dir, true).unwrap(), 2);
        assert_eq!(
            (read(SERVER_JAR), read(ASSETS)),
            ("nouveau".into(), "DONNEES".into())
        );
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            2,
            "reste de l'extraction"
        );
    }
}
