//! Serveurs Horizon : Minecraft Java 26.3 réécrit en Rust (<https://playhorizon.dev>).
//!
//! MCSM ne réimplémente rien d'Horizon : il pilote ses outils officiels.
//!
//! - `horizon-launcher` (en ligne de commande) installe les versions, connecte un compte
//!   Microsoft par code (« device code ») et prépare les fichiers du jeu à partir de Mojang :
//!   Horizon ne distribue aucun fichier de Minecraft.
//! - `horizon-server` crée le dossier du serveur, lit et modifie `server.toml`, et fait tourner
//!   le jeu (`run`), console sur l'entrée standard.
//!
//! Le lanceur vient de la liste des versions **signée** d'Horizon (Ed25519, clé épinglée
//! ci-dessous, comme le script d'installation officiel), puis est vérifié par SHA-256 et
//! taille. Tout ce qui le concerne (binaire, jetons Microsoft, versions installées) vit dans
//! un dossier privé de MCSM, isolé par `HOME` et `XDG_*` : rien n'est écrit chez l'utilisateur.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::error::{Error, IoContext, Result};
use crate::http;
use crate::model::{CpuAllocation, Flavor, Launch, Memory, ServerConfig};
use crate::{registry, tr, trf};

/// Réglages d'un serveur Horizon (le serveur réécrit `server.properties` à partir d'eux).
pub const SETTINGS_FILE: &str = "server.toml";
/// Version de Minecraft que sert Horizon.
pub const GAME_VERSION: &str = "26.3";
/// Port par défaut (celui de Minecraft).
pub const DEFAULT_PORT: u16 = 25565;
/// Liste des versions signée (copie de `horizon_addresses::DIST_BASES[0]`).
const RELEASES_URL: &str = "https://dl.playhorizon.dev/dist/releases.json";
/// Seule origine acceptée pour les téléchargements annoncés par la liste.
const DIST_PREFIX: &str = "https://dl.playhorizon.dev/";
/// Clés Ed25519 (base64, 32 octets) qui signent la liste : copie de
/// `packaging/server/releases-list-keys.txt` d'Horizon.
const RELEASE_KEYS: [&str; 1] = ["m++JJAsVOqwwVfOArWR4yvwctB7mxJbeapvFs2ZcUfw="];
/// Préfixe signé avec le contenu de la liste (`horizon-release-sign`).
const SIGNED_PREFIX: &[u8] = b"horizon dist v2 releases\n";
/// Archive du lanceur pour Linux x86-64.
const LAUNCHER_ASSET: &str = "horizon-launcher-linux-x86_64.tar.gz";
/// Taille maximale de la liste signée (comme `install.sh`).
const MAX_LIST: u64 = 4 * 1024 * 1024;
/// Taille maximale annoncée pour l'archive du lanceur.
const MAX_LAUNCHER: u64 = 512 * 1024 * 1024;
/// Adresse affichée par le lanceur pour la connexion Microsoft.
pub const SIGN_IN_URL: &str = "https://www.microsoft.com/link";

// ------------------------------------------------------------------ liste signée

#[derive(Deserialize)]
struct SignedList {
    payload: String,
    signatures: Vec<String>,
}

/// Contenu vérifié de la liste.
#[derive(Debug, Deserialize)]
pub struct Payload {
    format: u32,
    role: String,
    bases: Vec<String>,
    tags: Vec<Tag>,
}

#[derive(Debug, Deserialize)]
pub struct Tag {
    pub tag: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub files: Vec<ListedFile>,
}

#[derive(Debug, Deserialize)]
pub struct ListedFile {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

fn invalid(fr: &str, en: &str) -> Error {
    Error::Invalid(crate::i18n::pick(fr, en).to_owned())
}

/// Signature Ed25519 valide pour l'une des clés épinglées ?
fn signed_by_release_key(message: &[u8], signatures: &[String]) -> bool {
    use rustls::pki_types::alg_id;
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let Some(ed25519) = provider
        .signature_verification_algorithms
        .all
        .iter()
        .find(|alg| alg.public_key_alg_id() == alg_id::ED25519)
    else {
        return false;
    };
    let decode = |s: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .ok()
    };
    RELEASE_KEYS.iter().filter_map(|k| decode(k)).any(|key| {
        signatures
            .iter()
            .filter_map(|s| decode(s))
            .any(|sig| ed25519.verify_signature(&key, message, &sig).is_ok())
    })
}

/// Vérifie la liste signée et renvoie son contenu.
///
/// # Errors
/// Format inattendu, ou aucune signature valide d'une clé de publication d'Horizon.
pub fn verify_list(raw: &str) -> Result<Payload> {
    let list: SignedList = serde_json::from_str(raw).map_err(|source| Error::Json {
        context: RELEASES_URL.into(),
        source,
    })?;
    let payload = base64::engine::general_purpose::STANDARD
        .decode(list.payload.trim())
        .map_err(|_| {
            invalid(
                "liste des versions Horizon illisible",
                "unreadable Horizon releases list",
            )
        })?;
    let mut message = SIGNED_PREFIX.to_vec();
    message.extend_from_slice(&payload);
    if !signed_by_release_key(&message, &list.signatures) {
        return Err(invalid(
            "la liste des versions Horizon n'est pas signée par une clé d'Horizon : rien n'est installé",
            "Horizon's releases list isn't signed by a Horizon release key: nothing installed",
        ));
    }
    let payload: Payload = serde_json::from_slice(&payload).map_err(|source| Error::Json {
        context: RELEASES_URL.into(),
        source,
    })?;
    if payload.format != 2 || payload.role != "releases" {
        return Err(invalid(
            "liste des versions Horizon d'un format inconnu",
            "Horizon releases list in an unknown format",
        ));
    }
    Ok(payload)
}

/// Numéro d'un lanceur (`launcher@0.2.109` → `[0, 2, 109]`).
fn launcher_version(tag: &str) -> Option<Vec<u64>> {
    tag.strip_prefix("launcher@")?
        .split('.')
        .map(|n| n.parse().ok())
        .collect()
}

impl Payload {
    /// Lanceur le plus récent pour Linux x86-64 : étiquette, fichier et adresse.
    fn launcher(&self) -> Option<(&Tag, &ListedFile, String)> {
        let (tag, file) = self
            .tags
            .iter()
            .filter_map(|t| {
                let version = launcher_version(&t.tag)?;
                let file = t.files.iter().find(|f| f.name == LAUNCHER_ASSET)?;
                Some((version, t, file))
            })
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, t, f)| (t, f))?;
        let url = self
            .bases
            .iter()
            .map(|b| {
                // Gabarit de la liste signée : `{tag}` et `{file}`, pas un format Rust.
                b.replacen(concat!("{", "tag}"), &tag.tag, 1).replacen(
                    concat!("{", "file}"),
                    &file.name,
                    1,
                )
            })
            .find(|u| u.starts_with(DIST_PREFIX))?;
        Some((tag, file, url))
    }
}

// ------------------------------------------------------------------ connexion Microsoft

/// Lien et code de connexion dans une ligne (`… open https://www.microsoft.com/link … code ABCD1234`).
///
/// Seul le lien officiel de Microsoft est retenu, avec un code de lettres et de chiffres.
#[must_use]
pub fn sign_in_prompt(line: &str) -> Option<(&'static str, &str)> {
    if !line.contains(SIGN_IN_URL) {
        return None;
    }
    let (_, after) = line.rsplit_once("code")?;
    let code = after
        .trim()
        .trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let valid = (6..=16).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    valid.then_some((SIGN_IN_URL, code))
}

/// Texte d'une étape de tâche qui demande la connexion (relu par les interfaces).
#[must_use]
pub fn sign_in_step(code: &str) -> String {
    trf!(
        "🔑 Connecte-toi à Microsoft : ouvre {SIGN_IN_URL} et entre le code {code}",
        "🔑 Sign in to Microsoft: open {SIGN_IN_URL} and enter the code {code}"
    )
}

// ------------------------------------------------------------------ outils

/// Étiquette de version sûre (elle finit dans des chemins et des arguments).
fn check_tag(tag: &str) -> Result<()> {
    let ok = !tag.is_empty()
        && tag.len() <= 80
        && !tag.starts_with(['.', '-'])
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.@".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(trf!(
            "version Horizon invalide : {tag}",
            "invalid Horizon version: {tag}"
        )))
    }
}

/// Dossier privé de MCSM pour Horizon.
#[derive(Debug, Clone)]
pub struct Toolkit {
    root: PathBuf,
}

impl Toolkit {
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("horizon"),
        }
    }

    fn launcher(&self) -> PathBuf {
        self.root.join("bin").join("horizon-launcher")
    }

    fn launcher_tag_file(&self) -> PathBuf {
        self.root.join("bin").join("launcher.tag")
    }

    /// Dossier d'une version installée par le lanceur.
    #[must_use]
    pub fn version_dir(&self, tag: &str) -> PathBuf {
        self.root
            .join("data")
            .join("horizon-launcher")
            .join("versions")
            .join(tag)
    }

    /// Versions installées ici (avec leur `horizon-server`), la plus récente d'abord.
    #[must_use]
    pub fn installed_tags(&self) -> Vec<String> {
        let dir = self
            .root
            .join("data")
            .join("horizon-launcher")
            .join("versions");
        let mut tags: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|t| {
                check_tag(t).is_ok() && self.version_dir(t).join("horizon-server").is_file()
            })
            .collect();
        // `nightly-AAAA-MM-JJ-…` : l'ordre des noms suit les dates.
        tags.sort_unstable_by(|a, b| b.cmp(a));
        tags
    }

    /// `horizon-server` d'une version installée.
    ///
    /// # Errors
    /// Étiquette invalide.
    pub fn server_program(&self, tag: &str) -> Result<PathBuf> {
        check_tag(tag)?;
        Ok(self.version_dir(tag).join("horizon-server"))
    }

    /// Commande isolée : `HOME` et `XDG_*` pointent dans le dossier privé.
    #[must_use]
    pub fn command(&self, program: &Path) -> Command {
        let mut cmd = Command::new(program);
        cmd.env("HOME", &self.root)
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env_remove("XDG_RUNTIME_DIR")
            .stdin(Stdio::null());
        cmd
    }

    /// `horizon-server run` pour MCSM, éventuellement épinglé sur des cœurs (`taskset`).
    #[must_use]
    pub fn run_command(&self, program: &Path, cores: Option<&[u32]>) -> Command {
        let mut cmd = cores.map_or_else(
            || self.command(program),
            |cores| {
                let mut c = self.command(Path::new("taskset"));
                c.arg("-c")
                    .arg(crate::topology::format_cpu_list(cores))
                    .arg(program);
                c
            },
        );
        cmd.args(["run", "--dir", "."]);
        cmd
    }

    fn prepare_root(&self) -> Result<()> {
        std::fs::create_dir_all(self.root.join("bin")).at(&self.root)?;
        // Les jetons du compte Microsoft sont rangés ici.
        restrict_dir(&self.root)
    }

    /// Installe (ou met à jour) le lanceur officiel, vérifié par la liste signée.
    ///
    /// # Errors
    /// Réseau, signature, empreinte ou extraction.
    pub fn ensure_launcher(&self, step: &dyn Fn(&str)) -> Result<PathBuf> {
        self.prepare_root()?;
        step(tr!(
            "Lecture de la liste signée des versions Horizon",
            "Reading Horizon's signed releases list"
        ));
        let raw = http::get_capped(RELEASES_URL, MAX_LIST)?;
        let raw = String::from_utf8(raw)
            .map_err(|_| invalid("liste des versions illisible", "unreadable releases list"))?;
        let payload = verify_list(&raw)?;
        let (tag, file, url) = payload.launcher().ok_or_else(|| {
            invalid(
                "la liste signée ne propose aucun lanceur Horizon pour Linux x86-64",
                "the signed list offers no Horizon launcher for Linux x86-64",
            )
        })?;
        let binary = self.launcher();
        let current = std::fs::read_to_string(self.launcher_tag_file()).unwrap_or_default();
        if binary.is_file() && current.trim() == tag.tag {
            return Ok(binary);
        }
        if file.size > MAX_LAUNCHER || file.sha256.len() != 64 {
            return Err(invalid(
                "lanceur Horizon annoncé sans empreinte valide",
                "Horizon launcher listed without a valid hash",
            ));
        }
        step(&trf!(
            "Téléchargement du lanceur Horizon ({})",
            "Downloading the Horizon launcher ({})",
            tag.tag
        ));
        let work = tempfile::Builder::new()
            .prefix(".launcher-")
            .tempdir_in(&self.root)
            .at(&self.root)?;
        let archive = work.path().join(LAUNCHER_ASSET);
        http::download(
            &url,
            &archive,
            Some(&http::Checksum::Sha256(file.sha256.to_ascii_lowercase())),
            &|_, _| {},
        )?;
        let size = std::fs::metadata(&archive).at(&archive)?.len();
        if size != file.size {
            return Err(Error::Checksum(url));
        }
        let unpacked = work.path().join("unpacked");
        std::fs::create_dir(&unpacked).at(&unpacked)?;
        crate::adoptium::extract_tar_gz(&archive, &unpacked)?;
        let program = unpacked.join("horizon-launcher");
        let meta = program.symlink_metadata().at(&program)?;
        if !meta.is_file() {
            return Err(invalid(
                "archive du lanceur Horizon inattendue",
                "unexpected Horizon launcher archive",
            ));
        }
        make_executable(&program)?;
        std::fs::rename(&program, &binary).at(&binary)?;
        std::fs::write(self.launcher_tag_file(), &tag.tag).at(&self.root)?;
        Ok(binary)
    }

    /// Lance le lanceur et renvoie sa sortie standard (JSON avec `--json`).
    fn run(&self, args: &[&str], step: &dyn Fn(&str)) -> Result<String> {
        let launcher = self.launcher();
        let mut child = self
            .command(&launcher)
            .current_dir(&self.root)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .at(&launcher)?;
        let (tx, rx) = mpsc::channel();
        let stdout = child.stdout.take().map(|out| {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(out);
                let mut text = String::new();
                let _ = (&mut reader).take(MAX_LIST).read_to_string(&mut text);
                // Le surplus est lu sans être gardé : un tube plein bloquerait le lanceur.
                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                text
            })
        });
        if let Some(err) = child.stderr.take() {
            pump(err, tx);
        }
        let mut tail: VecDeque<String> = VecDeque::new();
        for line in rx {
            let line = line.trim().to_owned();
            if line.is_empty() {
                continue;
            }
            let line = short_line(&line);
            if let Some((_, code)) = sign_in_prompt(&line) {
                step(&sign_in_step(code));
            } else {
                step(&line);
            }
            tail.push_back(line);
            if tail.len() > 12 {
                tail.pop_front();
            }
        }
        let status = child.wait().at(&launcher)?;
        let out = stdout.and_then(|h| h.join().ok()).unwrap_or_default();
        if !status.success() {
            let mut lines: Vec<String> = tail.into();
            lines.extend(out.lines().take(12).map(short_line));
            return Err(Error::Installer {
                code: status.code(),
                tail: lines.join("\n"),
            });
        }
        Ok(out)
    }

    /// Un compte Microsoft qui possède Minecraft est-il connecté ?
    fn has_owner(&self) -> Result<bool> {
        let out = self.run(&["--json", "account", "list"], &|_| {})?;
        let value: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
        Ok(value.get("owner").and_then(Value::as_bool).unwrap_or(false))
    }

    /// Connecte un compte Microsoft si besoin : le lien et le code s'affichent dans la tâche.
    ///
    /// # Errors
    /// Connexion abandonnée ou refusée, ou compte sans Minecraft: Java Edition.
    pub fn ensure_signed_in(&self, step: &dyn Fn(&str)) -> Result<()> {
        if self.has_owner()? {
            return Ok(());
        }
        // `sign-in` écrit le lien et le code sur sa sortie d'erreur, puis attend la connexion.
        self.run(&["account", "sign-in"], step).map_err(|e| match &e {
            Error::Installer { tail, .. } if tail.contains("expired") => invalid(
                "le code de connexion Microsoft a expiré (environ 15 minutes) : relance l'opération et entre le nouveau code",
                "the Microsoft sign-in code expired (about 15 minutes): start the operation again and enter the new code",
            ),
            _ => e,
        })?;
        if self.has_owner()? {
            Ok(())
        } else {
            Err(invalid(
                "ce compte Microsoft ne possède pas Minecraft: Java Edition, nécessaire à Horizon",
                "this Microsoft account doesn't own Minecraft: Java Edition, which Horizon needs",
            ))
        }
    }

    /// Installe la dernière Nightly signée et renvoie son étiquette.
    ///
    /// # Errors
    /// Réseau, signature, ou réponse inattendue du lanceur.
    pub fn install_latest(&self, step: &dyn Fn(&str)) -> Result<String> {
        step(tr!(
            "Installation de la dernière version d'Horizon",
            "Installing the latest Horizon release"
        ));
        // Par défaut, le lanceur supprime après une installation les versions qu'aucune de
        // ses instances n'utilise : il ne connaît pas les serveurs de MCSM, dont certains
        // tournent encore sur une version plus ancienne (ou y reviennent avec « Revenir à »).
        self.run(&["settings", "prune-old-versions", "off"], step)?;
        let out = self.run(&["--json", "install", "latest"], step)?;
        let tag = serde_json::from_str::<Value>(&out)
            .ok()
            .and_then(|v| v.get("installed")?.as_str().map(str::to_owned))
            .ok_or_else(|| {
                invalid(
                    "réponse du lanceur Horizon inattendue",
                    "unexpected Horizon launcher output",
                )
            })?;
        check_tag(&tag)?;
        Ok(tag)
    }

    /// Prépare les fichiers du jeu de cette version à partir de Mojang (compte connecté).
    ///
    /// # Errors
    /// Compte absent, réseau, Java ou préparation en échec.
    pub fn prepare(&self, tag: &str, step: &dyn Fn(&str)) -> Result<()> {
        check_tag(tag)?;
        step(&trf!(
            "Préparation des fichiers de Minecraft {GAME_VERSION} (téléchargés chez Mojang)",
            "Preparing the Minecraft {GAME_VERSION} files (downloaded from Mojang)"
        ));
        self.run(&["--json", "prepare", "--download", "--version", tag], step)
            .map(drop)
    }

    /// Tout ce qu'il faut pour servir : lanceur, version, compte, fichiers du jeu.
    ///
    /// # Errors
    /// Voir les étapes.
    pub fn ready_latest(&self, step: &dyn Fn(&str)) -> Result<String> {
        self.ensure_launcher(step)?;
        let tag = self.install_latest(step)?;
        self.ensure_signed_in(step)?;
        self.prepare(&tag, step)?;
        Ok(tag)
    }

    /// `horizon-server …` dans le dossier d'un serveur, sortie standard renvoyée.
    ///
    /// # Errors
    /// Programme absent ou commande en échec (message d'Horizon).
    pub fn server(&self, tag: &str, dir: &Path, args: &[&str]) -> Result<String> {
        let program = self.server_program(tag)?;
        let output = self
            .command(&program)
            .arg("--dir")
            .arg(dir)
            .args(args)
            .current_dir(dir)
            .output()
            .at(&program)?;
        let text = |b: &[u8]| crate::ansi::strip(&String::from_utf8_lossy(b)).into_owned();
        if output.status.success() {
            Ok(text(&output.stdout))
        } else {
            let mut message = text(&output.stderr);
            if message.trim().is_empty() {
                message = text(&output.stdout);
            }
            Err(Error::Installer {
                code: output.status.code(),
                tail: message
                    .trim()
                    .lines()
                    .rev()
                    .take(12)
                    .map(short_line)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
        }
    }

    /// Réglages de `server.toml` (`horizon-server config --json`).
    ///
    /// # Errors
    /// Programme absent, fichier invalide.
    pub fn config(&self, tag: &str, dir: &Path) -> Result<Map<String, Value>> {
        let out = self.server(tag, dir, &["config", "--json"])?;
        match serde_json::from_str(&out) {
            Ok(Value::Object(map)) => Ok(map),
            _ => Err(invalid("server.toml illisible", "unreadable server.toml")),
        }
    }

    /// Modifie des réglages, vérifiés par Horizon (`horizon-server config set k=v …`).
    ///
    /// # Errors
    /// Clé inconnue ou valeur refusée par Horizon.
    pub fn set_config(&self, tag: &str, dir: &Path, changes: &[(String, String)]) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let mut args: Vec<String> = vec!["config".into(), "set".into()];
        for (key, value) in changes {
            check_key(key)?;
            if value.contains(['\n', '\r', '\0']) {
                return Err(Error::Invalid(trf!(
                    "valeur sur plusieurs lignes refusée pour {key}",
                    "multi-line value refused for {key}"
                )));
            }
            args.push(format!("{key}={value}"));
        }
        args.push("--json".into());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.server(tag, dir, &refs).map(drop)
    }
}

/// Ligne d'un outil d'Horizon, raccourcie : elle finit dans une tâche (affichée par les
/// interfaces, envoyée aux clients distants) ou dans un message d'erreur.
fn short_line(line: &str) -> String {
    const MAX: usize = 400;
    match line.char_indices().nth(MAX) {
        Some((cut, _)) => format!("{}…", line.get(..cut).unwrap_or_default()),
        None => line.to_owned(),
    }
}

/// Clé de `server.toml` (`section.nom`) : rien d'autre ne passe à la ligne de commande.
fn check_key(key: &str) -> Result<()> {
    let ok = !key.is_empty()
        && key.len() <= 80
        && !key.starts_with(['.', '-'])
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(trf!(
            "clé invalide : {key}",
            "invalid key: {key}"
        )))
    }
}

/// Réglages que MCSM impose dans `server.toml` (il fait lui-même la surveillance, les
/// sauvegardes et l'interface ; le panneau web d'Horizon écouterait sinon le même port pour
/// chaque serveur ; `engine.path` désigne le programme lancé). Écrits directement dans le
/// fichier : il peut venir d'ailleurs (copie d'un autre PC, sauvegarde) et Horizon n'est pas
/// forcément installé pour le relire.
const MANAGED_TOML: [(&str, &str, &str); 6] = [
    ("panel", "bind", "\"\""),
    ("backups", "every", "\"0\""),
    ("engine", "restart_on_crash", "false"),
    ("engine", "path", "\"\""),
    ("api", "bind", "\"\""),
    ("api", "token", "\"\""),
];

/// `server.toml` avec les réglages gérés par MCSM, quoi qu'il contienne.
///
/// Les lignes sont d'abord modifiées sur place (commentaires gardés), puis le résultat est
/// relu : le TOML permet d'écrire la même clé autrement (`["engine"]`, `engine.path`, texte sur
/// plusieurs lignes qui imite une section). Si une valeur imposée n'y est pas, le fichier est
/// réécrit en entier à partir de ses valeurs.
///
/// # Errors
/// `server.toml` illisible.
pub fn with_managed_settings(text: &str) -> Result<String> {
    let edited = MANAGED_TOML
        .iter()
        .fold(text.to_owned(), |t, (section, key, value)| {
            set_toml_value(&t, section, key, value)
        });
    let managed = managed_values()?;
    let applied = toml::from_str::<toml::Table>(&edited).is_ok_and(|table| {
        managed.iter().all(|(section, keys)| {
            keys.as_table()
                .into_iter()
                .flatten()
                .all(|(key, value)| table.get(section).and_then(|s| s.get(key)) == Some(value))
        })
    });
    if applied {
        return Ok(edited);
    }
    let mut table: toml::Table = toml::from_str(text).map_err(|e| {
        Error::Invalid(trf!(
            "server.toml illisible : {e}",
            "unreadable server.toml: {e}"
        ))
    })?;
    for (section, keys) in managed {
        match (table.get_mut(&section), keys) {
            (Some(toml::Value::Table(current)), toml::Value::Table(keys)) => current.extend(keys),
            (_, keys) => {
                table.insert(section, keys);
            }
        }
    }
    Ok(toml::to_string_pretty(&table)?)
}

/// [`MANAGED_TOML`] sous forme de table : section, clé, valeur.
fn managed_values() -> Result<toml::Table> {
    let text = MANAGED_TOML
        .iter()
        .fold(String::new(), |t, (section, key, value)| {
            set_toml_value(&t, section, key, value)
        });
    toml::from_str(&text).map_err(|e| Error::Invalid(e.to_string()))
}

/// Applique les réglages gérés par MCSM au `server.toml` d'un dossier.
///
/// # Errors
/// Lecture ou écriture impossible.
pub fn apply_managed_settings(dir: &Path) -> Result<()> {
    let text = crate::manager::read_config_file(dir, SETTINGS_FILE)?;
    crate::manager::write_config_file(dir, SETTINGS_FILE, &with_managed_settings(&text)?)
}

/// Remplace `key = …` dans `[section]` (la ligne entière), ou l'ajoute.
fn set_toml_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let header = format!("[{section}]");
    let line = format!("{key} = {value}");
    let is_key = |l: &str| {
        l.trim_start()
            .strip_prefix(key)
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    };
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let finish = |lines: Vec<String>| {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    };
    let Some(start) = lines.iter().position(|l| l.trim() == header) else {
        lines.push(String::new());
        lines.push(header);
        lines.push(line);
        return finish(lines);
    };
    let body = start.saturating_add(1);
    let end = lines
        .iter()
        .skip(body)
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| body.saturating_add(i));
    let Some(found) = lines
        .get(body..end)
        .and_then(|rows| rows.iter().position(|l| is_key(l)))
        .map(|i| body.saturating_add(i))
    else {
        lines.insert(body, line);
        return finish(lines);
    };
    if let Some(l) = lines.get_mut(found) {
        *l = line;
    }
    // Une clé répétée rendrait le fichier invalide : les suivantes partent.
    let mut k = found.saturating_add(1);
    let mut end = end;
    while k < end.min(lines.len()) {
        if lines.get(k).is_some_and(|l| is_key(l)) {
            lines.remove(k);
            end = end.saturating_sub(1);
        } else {
            k = k.saturating_add(1);
        }
    }
    finish(lines)
}

/// `server.toml` avec un autre port dans `[server]`, commentaires et alignement gardés
/// (Horizon n'est pas forcément installé sur le PC qui reçoit une copie).
#[must_use]
pub fn with_port(text: &str, port: u16) -> Option<String> {
    let mut in_server = false;
    let mut done = false;
    let lines: Vec<String> = text
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with('[') {
                in_server = trimmed.trim_end() == "[server]";
            } else if !done
                && in_server
                && let Some(value) = trimmed
                    .strip_prefix("port")
                    .map(str::trim_start)
                    .and_then(|after| after.strip_prefix('='))
                    .map(str::trim_start)
            {
                let digits = value.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 {
                    done = true;
                    let indent = line.strip_suffix(trimmed).unwrap_or_default();
                    let comment = value.get(digits..).unwrap_or_default();
                    return format!("{indent}port = {port}{comment}");
                }
            }
            line.to_owned()
        })
        .collect();
    done.then(|| {
        let mut out = lines.join("\n");
        if text.ends_with('\n') {
            out.push('\n');
        }
        out
    })
}

/// Sections de `server.toml` que seul MCSM règle : `engine.path` désigne le programme lancé,
/// `api` et `panel` ouvriraient un accès de contrôle, `backups` et `updates` doubleraient
/// les sauvegardes et les mises à jour de MCSM.
const RESERVED_SECTIONS: [&str; 5] = ["engine", "api", "panel", "backups", "updates"];

/// Réglage modifiable depuis l'onglet Configuration ?
#[must_use]
pub fn is_editable_key(key: &str) -> bool {
    check_key(key).is_ok()
        && key
            .split_once('.')
            .is_some_and(|(section, _)| !RESERVED_SECTIONS.contains(&section))
}

/// Réglages de `server.toml` lus sans Horizon (version pas encore installée sur ce PC).
///
/// # Errors
/// Fichier TOML invalide.
pub fn read_settings_file(text: &str) -> Result<Map<String, Value>> {
    let table: toml::Table = toml::from_str(text).map_err(|e| {
        Error::Invalid(trf!(
            "server.toml illisible : {e}",
            "unreadable server.toml: {e}"
        ))
    })?;
    match serde_json::to_value(table) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(invalid("server.toml illisible", "unreadable server.toml")),
    }
}

/// Aplatit `config --json` en paires `section.clé = valeur`, comme les propriétés, sans
/// les sections réservées à MCSM.
#[must_use]
pub fn flatten_config(map: &Map<String, Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (section, value) in map {
        if RESERVED_SECTIONS.contains(&section.as_str()) {
            continue;
        }
        match value {
            Value::Object(inner) => {
                for (key, v) in inner {
                    out.push((format!("{section}.{key}"), scalar(v)));
                }
            }
            other => out.push((section.clone(), scalar(other))),
        }
    }
    out
}

fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Dossier d'un serveur Horizon déjà créé (`server.toml` avec ses sections `server` et
/// `engine`) ? Renvoie son port.
#[must_use]
pub fn looks_like_horizon(dir: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(dir.join(SETTINGS_FILE)).ok()?;
    let settings = read_settings_file(&text).ok()?;
    settings.get("engine")?;
    let port = settings.get("server")?.get("port")?.as_u64()?;
    u16::try_from(port).ok()
}

/// Importe un serveur Horizon existant : il tournera avec la version d'Horizon la plus
/// récente installée ici, et MCSM règle ce qu'il gère lui-même.
///
/// # Errors
/// Aucune version d'Horizon installée, ou réglages refusés.
pub fn import(toolkit: &Toolkit, dir: &Path, name: &str, port: u16) -> Result<ServerConfig> {
    let tag = toolkit.installed_tags().into_iter().next().ok_or_else(|| {
        invalid(
            "Horizon n'est pas encore installé sur ce PC : crée d'abord un serveur Horizon depuis MCSM (il installe Horizon et prépare les fichiers du jeu)",
            "Horizon isn't installed on this PC yet: first create a Horizon server from MCSM (it installs Horizon and prepares the game files)",
        )
    })?;
    apply_managed_settings(dir)?;
    let config = initial_config(name, &tag, port);
    registry::save_config(dir, &config)?;
    Ok(config)
}

/// Paramètres de création d'un serveur Horizon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HorizonSpec {
    pub name: String,
    pub port: Option<u16>,
    /// Vérifier les comptes Minecraft des joueurs (défaut d'Horizon et de Minecraft).
    pub online_mode: bool,
    pub accept_eula: bool,
}

/// Configuration MCSM d'un serveur Horizon.
#[must_use]
pub fn initial_config(name: &str, tag: &str, port: u16) -> ServerConfig {
    ServerConfig {
        name: name.to_owned(),
        mc_version: GAME_VERSION.to_owned(),
        flavor: Flavor::Horizon {
            tag: tag.to_owned(),
            previous: None,
        },
        launch: Launch::Horizon { port },
        java_major: None,
        java_path: None,
        memory: Memory::default(),
        jvm_args: Vec::new(),
        auto_restart: false,
        cpu: CpuAllocation::All,
        backup: crate::model::BackupPolicy::default(),
        schedule: Vec::new(),
    }
}

/// Crée un serveur Horizon dans `dir` (dossier réservé, encore absent).
///
/// # Errors
/// EULA refusée, outils Horizon, connexion Microsoft ou préparation en échec.
pub fn create(
    toolkit: &Toolkit,
    dir: &Path,
    spec: &HorizonSpec,
    step: &dyn Fn(&str),
) -> Result<ServerConfig> {
    let name = spec.name.trim();
    if name.is_empty() {
        return Err(invalid(
            "le nom du serveur est vide",
            "the server name is empty",
        ));
    }
    if !spec.accept_eula {
        return Err(invalid(
            "accepte l'EULA Minecraft (https://aka.ms/MinecraftEULA) pour créer un serveur Horizon",
            "accept the Minecraft EULA (https://aka.ms/MinecraftEULA) to create a Horizon server",
        ));
    }
    let tag = toolkit.ready_latest(step)?;
    let port = spec.port.unwrap_or(DEFAULT_PORT);
    std::fs::create_dir_all(dir).at(dir)?;
    step(tr!(
        "Création du serveur Horizon",
        "Creating the Horizon server"
    ));
    let port_arg = port.to_string();
    let mut args = vec![
        "init",
        "--eula",
        "--world",
        "world",
        "--port",
        &port_arg,
        "--no-whitelist",
        "--yes",
    ];
    if !spec.online_mode {
        args.push("--offline");
    }
    toolkit.server(&tag, dir, &args)?;
    toolkit.set_config(&tag, dir, &[("server.motd".into(), name.to_owned())])?;
    apply_managed_settings(dir)?;
    let config = initial_config(name, &tag, port);
    registry::save_config(dir, &config)?;
    step(tr!("Serveur Horizon prêt", "Horizon server ready"));
    Ok(config)
}

/// Met à jour un serveur Horizon arrêté vers la dernière Nightly ; l'ancienne reste pour
/// revenir en arrière.
///
/// # Errors
/// Pas un serveur Horizon, outils ou préparation en échec.
pub fn update(
    toolkit: &Toolkit,
    dir: &Path,
    config: &mut ServerConfig,
    step: &dyn Fn(&str),
) -> Result<String> {
    let Flavor::Horizon { tag, .. } = &config.flavor else {
        return Err(Error::Invalid(trf!(
            "« {} » n'est pas un serveur Horizon",
            "“{}” is not a Horizon server",
            config.name
        )));
    };
    let current = tag.clone();
    let latest = toolkit.ready_latest(step)?;
    // Les réglages gérés par MCSM survivent à une nouvelle version.
    apply_managed_settings(dir)?;
    if latest == current {
        return Ok(trf!(
            "Horizon {current} : déjà à jour",
            "Horizon {current}: already up to date"
        ));
    }
    config.flavor = Flavor::Horizon {
        tag: latest.clone(),
        previous: Some(current.clone()),
    };
    registry::save_config(dir, config)?;
    Ok(format!("Horizon {current} → {latest}"))
}

/// Revient à la version utilisée avant la dernière mise à jour.
///
/// # Errors
/// Aucune version précédente, ou elle n'est plus installée.
pub fn rollback(toolkit: &Toolkit, dir: &Path, config: &mut ServerConfig) -> Result<String> {
    let Flavor::Horizon {
        tag,
        previous: Some(previous),
    } = &config.flavor
    else {
        return Err(invalid(
            "aucune version précédente d'Horizon à retrouver",
            "no previous Horizon version to go back to",
        ));
    };
    if !toolkit.server_program(previous)?.is_file() {
        return Err(Error::Invalid(trf!(
            "Horizon {previous} n'est plus installé",
            "Horizon {previous} is no longer installed"
        )));
    }
    let message = format!("Horizon {tag} → {previous}");
    config.flavor = Flavor::Horizon {
        tag: previous.clone(),
        previous: Some(tag.clone()),
    };
    registry::save_config(dir, config)?;
    Ok(message)
}

// ------------------------------------------------------------------ utilitaires

/// Relaie chaque ligne d'un flux dans `tx`.
fn pump(pipe: impl Read + Send + 'static, tx: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        BufReader::new(pipe)
            .lines()
            .map_while(std::result::Result::ok)
            .try_for_each(|l| tx.send(crate::ansi::strip(&l).into_owned()))
    });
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

#[cfg(test)]
mod tests;
