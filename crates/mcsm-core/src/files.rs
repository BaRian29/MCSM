//! Accès aux fichiers d'un serveur, confiné à son dossier.
//!
//! - chemins relatifs uniquement, sans `..`, et sans sortie par lien symbolique ;
//! - fichiers texte seulement (≤ 1 Mio), écriture atomique ;
//! - chaque version écrasée ou supprimée est copiée dans l'historique des sauvegardes ;
//! - `mcsm.toml` (→ `update_settings`) et `libraries/` (arguments JVM de Forge) sont protégés.

use crate::{tr, trf};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::registry::CONFIG_FILE;

/// Taille maximale d'un fichier lu ou écrit.
pub const MAX_BYTES: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 1500;
const MAX_DEPTH: usize = 6;
/// Dossiers lourds et régénérables ignorés en listage récursif.
const SKIP_RECURSIVE: [&str; 6] = [
    "libraries",
    "versions",
    "cache",
    ".fabric",
    "crash-reports",
    "logs",
];

/// Élément de listage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// Contenu texte d'un fichier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileText {
    pub path: String,
    pub size: u64,
    pub content: String,
    /// Faux : le fichier n'est pas en UTF-8 (Latin-1…) ; `content` remplace les octets
    /// invalides par « � » et ne doit pas être réécrit tel quel.
    #[serde(default = "utf8_by_default")]
    pub utf8: bool,
}

const fn utf8_by_default() -> bool {
    true
}

/// Résultat d'une écriture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub path: String,
    pub bytes: usize,
    /// Copie de l'ancienne version, si le fichier existait.
    pub previous_saved_to: Option<PathBuf>,
}

/// Vérifie la forme d'un chemin relatif (pur, sans accès disque).
///
/// # Errors
/// Chemin vide, absolu ou contenant `..`.
pub fn check_relative(rel: &str) -> Result<PathBuf> {
    let trimmed = rel.trim().trim_start_matches("./");
    let path = Path::new(trimmed);
    let ok = !trimmed.is_empty() && crate::fsutil::is_contained(path);
    if ok {
        Ok(path.to_path_buf())
    } else {
        Err(Error::UnsafePath(rel.to_owned()))
    }
}

/// Chemin protégé contre l'écriture ?
#[must_use]
pub fn is_protected(rel: &Path) -> bool {
    rel == Path::new(CONFIG_FILE)
        || rel
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == "libraries")
}

/// Fichiers d'identifiants (Hytale) : ni lus, ni modifiés, ni supprimés par les outils,
/// quel que soit le rôle — ils permettraient d'usurper le compte lié au serveur.
const SECRET_FILES: [&str; 2] = ["auth.enc", "auth.key"];

/// Fichier d'identifiants inaccessible ?
#[must_use]
pub fn is_secret(rel: &Path) -> bool {
    rel.file_name()
        .is_some_and(|n| SECRET_FILES.iter().any(|s| n == *s))
        // Horizon y range l'adresse et le jeton de son contrôle local pendant qu'il tourne.
        || crate::fsutil::normal_parts(rel)
            .first()
            .is_some_and(|first| first == ".horizon")
}

/// Résout `rel` dans `root` en refusant toute sortie, y compris par lien symbolique.
fn resolve(root: &Path, rel: &str) -> Result<(PathBuf, PathBuf)> {
    let rel_path = check_relative(rel)?;
    // Ni un temporaire, ni ce qu'il contient (dossiers d'une restauration en cours).
    if rel_path
        .ancestors()
        .any(|p| !p.as_os_str().is_empty() && crate::fsutil::is_temporary(p))
    {
        return Err(Error::UnsafePath(rel.to_owned()));
    }
    if is_secret(&rel_path) {
        return Err(Error::Invalid(trf!(
            "{rel} contient des identifiants : accès refusé",
            "{rel} contains credentials: access denied"
        )));
    }
    let root = root.canonicalize().at(root)?;
    let full = root.join(&rel_path);
    // Ancêtre existant le plus profond, canonicalisé, doit rester dans la racine.
    let existing = full
        .ancestors()
        .find(|p| p.exists())
        .unwrap_or(root.as_path())
        .canonicalize()
        .at(&full)?;
    // Un lien symbolique en bout de chemin (même cassé) pourrait faire écrire ailleurs.
    let leaf_is_link = std::fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink());
    if existing.starts_with(&root) && !leaf_is_link {
        Ok((full, rel_path))
    } else {
        Err(Error::UnsafePath(rel.to_owned()))
    }
}

fn display(rel: &Path) -> String {
    rel.to_string_lossy().into_owned()
}

/// Liste un dossier (récursif : 6 niveaux, 1500 entrées, dossiers lourds ignorés).
///
/// # Errors
/// Chemin invalide ou illisible.
pub fn list(root: &Path, rel: Option<&str>, recursive: bool) -> Result<Vec<FileEntry>> {
    let (dir, rel_dir) = match rel.map(str::trim).filter(|r| !r.is_empty() && *r != ".") {
        Some(r) => resolve(root, r)?,
        None => (root.canonicalize().at(root)?, PathBuf::new()),
    };
    let mut out = Vec::new();
    walk(&dir, &rel_dir, recursive, 0, &mut out)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn walk(
    dir: &Path,
    rel: &Path,
    recursive: bool,
    depth: usize,
    out: &mut Vec<FileEntry>,
) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).at(dir)?.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        if out.len() >= MAX_ENTRIES {
            return Ok(());
        }
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_symlink() || crate::fsutil::is_temporary(&child_rel) {
            continue;
        }
        let is_dir = meta.is_dir();
        out.push(FileEntry {
            path: display(&child_rel),
            dir: is_dir,
            size: (!is_dir).then_some(meta.len()),
        });
        let skip = SKIP_RECURSIVE.iter().any(|s| name == *s);
        if is_dir && recursive && depth < MAX_DEPTH && !skip {
            walk(
                &entry.path(),
                &child_rel,
                recursive,
                depth.saturating_add(1),
                out,
            )?;
        }
    }
    Ok(())
}

/// Lit un fichier texte.
///
/// # Errors
/// Chemin invalide, fichier absent, trop gros ou binaire.
pub fn read(root: &Path, rel: &str) -> Result<FileText> {
    let (full, rel_path) = resolve(root, rel)?;
    let bytes = read_regular(&full, rel)?;
    Ok(FileText {
        path: display(&rel_path),
        size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        utf8: std::str::from_utf8(&bytes).is_ok(),
        content: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// Lecture bornée d'un fichier déjà résolu ou de nom fixe dans un dossier serveur.
pub(crate) fn read_regular(full: &Path, rel: &str) -> Result<Vec<u8>> {
    use std::io::Read as _;
    // Taille vérifiée AVANT lecture (un code Lecture ne doit pas pouvoir faire charger
    // Assets.zip, plusieurs Gio, en mémoire), et uniquement des fichiers ordinaires (un
    // tube nommé bloquerait la lecture indéfiniment).
    let meta = full.symlink_metadata().at(full)?;
    if !meta.is_file() {
        return Err(Error::Invalid(trf!(
            "{rel} n'est pas un fichier ordinaire",
            "{rel} is not a regular file"
        )));
    }
    let limit = u64::try_from(MAX_BYTES).unwrap_or(u64::MAX);
    if meta.len() > limit {
        return Err(Error::Invalid(trf!(
            "{rel} dépasse 1 Mio : lis plutôt les logs avec read_log_file",
            "{rel} exceeds 1 MiB: read the logs with read_log_file instead"
        )));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(full)
        .and_then(|f| f.take(limit.saturating_add(1)).read_to_end(&mut bytes))
        .at(full)?;
    if bytes.len() > MAX_BYTES {
        return Err(Error::Invalid(trf!(
            "{rel} dépasse 1 Mio",
            "{rel} exceeds 1 MiB"
        )));
    }
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return Err(Error::Invalid(trf!(
            "{rel} est un fichier binaire",
            "{rel} is a binary file"
        )));
    }
    Ok(bytes)
}

/// Anciennes versions gardées pour chaque fichier d'un serveur.
const HISTORY_PER_FILE: usize = 20;

/// Copie l'ancienne version dans `history/AAAAMMJJ-HHMMSS-n__chemin__du__fichier`, puis retire
/// les plus anciennes au-delà de [`HISTORY_PER_FILE`].
fn save_previous(full: &Path, rel: &Path, history: &Path) -> Result<Option<PathBuf>> {
    if !full.is_file() {
        return Ok(None);
    }
    std::fs::create_dir_all(history).at(history)?;
    let stamp = crate::TimestampFormat::File.now().to_string();
    let flat = history_name(rel);
    let mut versions = versions_of(history, &flat);
    // Après la dernière de la même seconde : un numéro libéré plus tôt n'est pas repris.
    let n = versions
        .iter()
        .filter(|(at, _, _)| *at == stamp)
        .map(|(_, n, _)| n.saturating_add(1))
        .max()
        .unwrap_or(1);
    let dest = history.join(format!("{stamp}-{n}__{flat}"));
    std::fs::copy(full, &dest).at(&dest)?;
    // La copie qui vient d'être faite compte dans le total et n'est jamais retirée.
    versions.sort();
    let extra = versions
        .len()
        .saturating_sub(HISTORY_PER_FILE.saturating_sub(1));
    for (_, _, old) in versions.into_iter().take(extra) {
        crate::fsutil::remove_leftover(&old);
    }
    Ok(Some(dest))
}

/// Nom d'un fichier dans l'historique. Un chemin profond dépasserait la longueur permise pour
/// un nom de fichier : seule sa fin est gardée, avec une empreinte du chemin complet.
fn history_name(rel: &Path) -> String {
    const LONGEST: usize = 230;
    const TAIL: usize = 200;
    let flat = display(rel).replace(['/', '\\'], "__");
    if flat.len() <= LONGEST {
        return flat;
    }
    let mut hash = crate::http::to_hex(&<sha2::Sha256 as sha2::Digest>::digest(flat.as_bytes()));
    hash.truncate(16);
    let start = flat.ceil_char_boundary(flat.len().saturating_sub(TAIL));
    format!("{hash}__{}", flat.get(start..).unwrap_or_default())
}

/// Versions archivées d'un fichier : date, numéro dans la seconde, chemin. Tout autre fichier
/// du dossier est ignoré.
fn versions_of(history: &Path, flat: &str) -> Vec<(String, u32, PathBuf)> {
    std::fs::read_dir(history)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (version, file) = name.split_once("__")?;
            let (stamp, n) = version.rsplit_once('-')?;
            (file == flat).then_some((stamp.to_owned(), n.parse().ok()?, e.path()))
        })
        .collect()
}

fn guard_write(rel: &str, rel_path: &Path) -> Result<()> {
    if is_protected(rel_path) {
        Err(Error::Invalid(trf!(
            "{rel} est protégé (utilise update_settings pour la configuration MCSM)",
            "{rel} is protected (use update_settings for the MCSM configuration)"
        )))
    } else {
        Ok(())
    }
}

/// Écrit (ou crée) un fichier texte, de façon atomique.
///
/// # Errors
/// Chemin invalide ou protégé, contenu trop gros, erreur d'écriture.
pub fn write(root: &Path, history: &Path, rel: &str, content: &str) -> Result<Written> {
    let (full, rel_path) = resolve(root, rel)?;
    guard_write(rel, &rel_path)?;
    if content.len() > MAX_BYTES {
        return Err(Error::Invalid(
            tr!("contenu supérieur à 1 Mio", "content larger than 1 MiB").into(),
        ));
    }
    if full.is_dir() {
        return Err(Error::Invalid(trf!(
            "{rel} est un dossier",
            "{rel} is a folder"
        )));
    }
    let previous = save_previous(&full, &rel_path, history)?;
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).at(parent)?;
    }
    // Un fichier privé (0600) ou un script (0755) garde ses droits.
    crate::fsutil::write_atomic_keeping_mode(&full, content.as_bytes(), 0o644)?;
    Ok(Written {
        path: display(&rel_path),
        bytes: content.len(),
        previous_saved_to: previous,
    })
}

/// Remplace une occurrence **unique** de `old` par `new`.
///
/// # Errors
/// Texte introuvable ou ambigu, ou erreurs de [`write`].
pub fn edit(root: &Path, history: &Path, rel: &str, old: &str, new: &str) -> Result<Written> {
    if old.is_empty() {
        return Err(Error::Invalid(
            tr!("old_text est vide", "old_text is empty").into(),
        ));
    }
    let text = read(root, rel)?;
    if !text.utf8 {
        return Err(Error::Invalid(trf!(
            "{rel} n'est pas en UTF-8 : le modifier ici abîmerait ses caractères accentués",
            "{rel} isn't UTF-8: editing it here would damage its accented characters"
        )));
    }
    let current = text.content;
    match current.matches(old).count() {
        0 => Err(Error::Invalid(trf!(
            "texte introuvable dans {rel} (lis d'abord le fichier)",
            "text not found in {rel} (read the file first)"
        ))),
        1 => write(root, history, rel, &current.replacen(old, new, 1)),
        n => Err(Error::Invalid(trf!(
            "texte présent {n} fois dans {rel} : élargis old_text",
            "text found {n} times in {rel}: widen old_text"
        ))),
    }
}

/// Supprime un fichier (jamais un dossier), après copie dans l'historique.
///
/// # Errors
/// Chemin invalide ou protégé, dossier, fichier absent.
pub fn delete(root: &Path, history: &Path, rel: &str) -> Result<Option<PathBuf>> {
    let (full, rel_path) = resolve(root, rel)?;
    guard_write(rel, &rel_path)?;
    if !full.is_file() {
        return Err(Error::Invalid(trf!(
            "{rel} n'est pas un fichier existant",
            "{rel} is not an existing file"
        )));
    }
    let saved = save_previous(&full, &rel_path, history)?;
    std::fs::remove_file(&full).at(&full)?;
    Ok(saved)
}

/// Fichiers qui règlent l'accès au serveur ou ce qu'il exécute (racine du serveur).
const CONFIG_FILES: [&str; 18] = [
    // Minecraft
    "server.properties",
    "eula.txt",
    "ops.json",
    "whitelist.json",
    "banned-players.json",
    "banned-ips.json",
    // Bukkit / Spigot / Paper
    "bukkit.yml",
    "spigot.yml",
    "commands.yml",
    "permissions.yml",
    "paper.yml",
    // Hytale
    "config.json",
    "permissions.json",
    "bans.json",
    // Velocity / BungeeCord (relais)
    "velocity.toml",
    "forwarding.secret",
    // Horizon : réglages (déjà protégés) et liste des mods activés
    "server.toml",
    "horizon-mods.txt",
];

/// Dossiers dont le contenu est exécuté par le serveur (mods, plugins, scripts, datapacks).
const CODE_DIRS: [&str; 8] = [
    "mods",
    "plugins",
    "kubejs",
    "scripts",
    "global_packs",
    "earlyplugins",
    // Horizon : mods de contenu ou WebAssembly, et sources des mods natifs
    "horizon-mods",
    "horizon-native-mods",
];

/// Extensions de code, de scripts ou d'archives chargés par le serveur (`KubeJS`, `CraftTweaker`,
/// `ComputerCraft`, scripts Groovy/Python/shell…).
const CODE_EXTENSIONS: [&str; 26] = [
    "jar",
    "zip",
    "class",
    // Code source exécutable tel quel (Java 11+ : `java Fichier.java`), JVM et scripts.
    "java",
    "jsh",
    "kt",
    "kts",
    "scala",
    "clj",
    "rb",
    "pl",
    "php",
    "bash",
    "bat",
    "cmd",
    "ps1",
    "mcfunction",
    "js",
    "mjs",
    "cjs",
    "ts",
    "zs",
    "lua",
    "groovy",
    "py",
    "sh",
];

/// Données de mods de permissions (rangs, groupes) stockées en texte.
const PERMISSION_DIRS: [&str; 2] = ["luckperms", "ftbranks"];

/// Chemin dont la modification change la configuration du serveur ou y ajoute du code.
///
/// Propriétés, EULA, listes d'op / blanche / de bannis, configuration Hytale (serveur et
/// mondes), mods, plugins, scripts, datapacks. Avec « Fichiers » sans « Configuration »,
/// l'onglet Claude ne peut pas y écrire (sinon `edit_file server.properties` contournerait
/// la case « Configuration »).
#[must_use]
pub fn is_config_path(rel: &Path) -> bool {
    // Même forme que le chemin réellement écrit : `check_relative` retire les espaces autour.
    let text = rel.to_string_lossy();
    let parts: Vec<String> = crate::fsutil::normal_parts(Path::new(text.trim()))
        .into_iter()
        .map(|p| p.to_ascii_lowercase())
        .collect();
    let Some(name) = parts.last() else {
        return false;
    };
    let top_level = parts.len() == 1;
    // Copies de sauvegarde (`config.json.bak`, `ops.json.old`) : protégées comme l'original.
    let name = name
        .strip_suffix(".bak")
        .or_else(|| name.strip_suffix(".old"))
        .unwrap_or(name);
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    (top_level && CONFIG_FILES.contains(&name))
        // config/paper-global.yml, config/paper-world-defaults.yml (Paper récent)
        || (parts.first().is_some_and(|d| d == "config") && name.starts_with("paper-"))
        // Hytale : universe/worlds/<monde>/config.json
        || (parts.first().is_some_and(|d| d == "universe") && name == "config.json")
        || parts.first().is_some_and(|d| CODE_DIRS.contains(&d.as_str()))
        || parts.iter().any(|p| p == "datapacks")
        // LuckPerms (config/luckperms/), FTB Ranks (world/serverconfig/ftbranks/…)
        || parts.iter().any(|p| PERMISSION_DIRS.iter().any(|d| p.contains(d)))
        // Configs « serveur » par monde de Forge/NeoForge (world*/serverconfig/)
        || parts
            .windows(2)
            .any(|w| matches!(w, [world, dir] if world.starts_with("world") && dir == "serverconfig"))
        || CODE_EXTENSIONS.contains(&ext.as_str())
        // Fichiers d'arguments Java (`@user_jvm_args.txt`, `unix_args.txt`, `jvm.options`).
        || (ext == "txt" && name.contains("args"))
        || name == "jvm.options"
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_protected_file_named_with_spaces_around_is_still_protected() {
        let root = tempfile::tempdir().unwrap();
        let hist = tempfile::tempdir().unwrap();
        for rel in [
            " ops.json",
            "server.properties\n",
            "\teula.txt ",
            " ./mods/x.jar",
        ] {
            let written = super::write(root.path(), hist.path(), rel, "x").unwrap();
            // L'éditeur écrit le fichier sans les espaces : le verrou doit le voir pareil.
            assert!(
                super::is_config_path(std::path::Path::new(rel)),
                "{rel:?} écrit dans {} sans être protégé",
                written.path
            );
        }
    }

    #[test]
    fn read_refuses_large_special_and_secret_files() {
        let root = std::env::temp_dir().join(format!("mcsm-files-read-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("dossier");
        std::fs::write(root.join("big.txt"), vec![b'a'; MAX_BYTES + 10]).expect("gros");
        std::fs::write(root.join("auth.key"), "secret").expect("clé");
        let fifo = root.join("tube");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(read(&root, "big.txt").is_err());
        assert!(read(&root, "auth.key").is_err());
        if made.is_ok_and(|s| s.success()) {
            assert!(read(&root, "tube").is_err(), "un tube ne doit pas bloquer");
        }
        std::fs::remove_dir_all(&root).expect("nettoyage");
    }

    use super::*;

    #[test]
    fn horizon_mods_and_settings_count_as_configuration() {
        // Sans la case « Configuration », Claude ne doit pas pouvoir ajouter ou activer du
        // code sur un serveur Horizon par les outils de fichiers.
        for rel in [
            "horizon-mods.txt",
            "horizon-mods/zoom/horizon-mod.toml",
            "horizon-mods/zoom/data/zoom/function/tick.mcfunction",
            "horizon-native-mods/gamma/src/lib.rs",
            "server.toml",
        ] {
            assert!(is_config_path(Path::new(rel)), "{rel}");
        }
        assert!(!is_config_path(Path::new("world/level.dat_old")));
    }

    #[test]
    fn editing_a_file_that_is_not_utf8_never_corrupts_it() {
        let root = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        // « café » en Latin-1 : l'octet E9 n'est pas de l'UTF-8 valide.
        let original = b"motd=caf\xe9\nmax-players=10\n".to_vec();
        std::fs::write(root.path().join("server.properties"), &original).unwrap();
        let result = edit(
            root.path(),
            history.path(),
            "server.properties",
            "max-players=10",
            "max-players=20",
        );
        assert!(result.is_err(), "modification acceptée : {result:?}");
        assert_eq!(
            std::fs::read(root.path().join("server.properties")).unwrap(),
            original
        );
        // Lisible quand même, en signalant que le texte n'est pas fidèle.
        assert!(!read(root.path(), "server.properties").unwrap().utf8);
    }

    fn sandbox(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcsm-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("srv/config")).expect("dossier");
        dir
    }

    #[test]
    fn temporary_files_are_private_even_after_interrupted_saves() {
        let root = tempfile::tempdir().unwrap();
        let server = root.path();
        for path in [".tmpabc.mcsm-tmp", "upload.mcsm-part"] {
            std::fs::write(server.join(path), "private-value").unwrap();
            assert!(read(server, path).is_err());
            assert!(write(server, &server.join("history"), path, "new").is_err());
            assert!(delete(server, &server.join("history"), path).is_err());
        }
        assert_eq!(list(server, None, true).unwrap().len(), 0);
    }

    #[test]
    fn rejects_escapes() {
        assert!(check_relative("config/a.toml").is_ok());
        assert!(check_relative("../x").is_err());
        assert!(check_relative("/etc/passwd").is_err());
        assert!(check_relative("").is_err());
        assert!(is_protected(Path::new("mcsm.toml")));
        assert!(is_protected(Path::new("libraries/x/unix_args.txt")));
        assert!(!is_protected(Path::new("config/mcsm.toml")));
    }

    #[test]
    fn symlink_escape_is_refused() {
        let dir = sandbox("link");
        let root = dir.join("srv");
        std::os::unix::fs::symlink(&dir, root.join("evil")).expect("lien");
        assert!(write(&root, &dir.join("h"), "evil/pwned.txt", "x").is_err());
        assert!(read(&root, "evil/srv/config/../../x").is_err());
    }

    #[test]
    fn editing_a_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        let mode = |name: &str| {
            std::fs::metadata(root.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        for (name, perms) in [("config/bot.toml", 0o600), ("start.sh", 0o755)] {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "avant").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(perms)).unwrap();
            write(root.path(), history.path(), name, "après").unwrap();
            assert_eq!(mode(name), perms, "{name}");
        }
        write(root.path(), history.path(), "nouveau.txt", "x").unwrap();
        assert_eq!(mode("nouveau.txt"), 0o644);
    }

    #[test]
    fn write_edit_delete_keep_history() {
        let dir = sandbox("rw");
        let (root, hist) = (dir.join("srv"), dir.join("hist"));
        write(&root, &hist, "config/mod.toml", "speed = 1\nother = 1\n").expect("écriture");
        let w = edit(&root, &hist, "config/mod.toml", "speed = 1", "speed = 2").expect("édition");
        assert!(w.previous_saved_to.is_some());
        assert_eq!(
            read(&root, "config/mod.toml").expect("lecture").content,
            "speed = 2\nother = 1\n"
        );
        assert!(edit(&root, &hist, "config/mod.toml", "= ", "x").is_err());
        assert!(write(&root, &hist, "mcsm.toml", "x").is_err());
        let names: Vec<String> = list(&root, None, true)
            .expect("liste")
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(names, ["config", "config/mod.toml"]);
        delete(&root, &hist, "config/mod.toml").expect("suppression");
        assert_eq!(std::fs::read_dir(&hist).expect("historique").count(), 2);
    }

    #[test]
    fn spots_configuration_paths() {
        for rel in [
            "server.properties",
            "./ops.json",
            "Whitelist.json",
            "eula.txt",
            "config.json",
            "permissions.json",
            "universe/worlds/default/config.json",
            "world/datapacks/evil/data/x/function/tick.mcfunction",
            "world_nether/datapacks/p/pack.mcmeta",
            "mods/evil.jar",
            "plugins/Essentials/config.yml",
            "kubejs/server_scripts/a.js",
            "config/paper-global.yml",
            "config/whatever.jar",
            "config.json.bak",
            "ops.json.old",
            "config/luckperms/luckperms.conf",
            "config/luckperms/yaml-storage/users/abc.yml",
            "world/serverconfig/ftbranks/ranks.snbt",
            "defaultconfigs/ftbranks/ranks.snbt",
            "world/serverconfig/somemod-server.toml",
            "config/computercraft/startup.lua",
            "config/a.zs",
            "tools/run.sh",
            "web/app.mjs",
            // Code exécutable tel quel et arguments Java (contournement du mode protégé).
            "Evil.java",
            "scripts/x.kts",
            "x.ps1",
            "user_jvm_args.txt",
            "args.txt",
            "jvm.options",
        ] {
            assert!(is_config_path(Path::new(rel)), "{rel}");
        }
        for rel in [
            "config/sodium-options.json",
            "config/mod.toml",
            "logs/latest.log",
            "world/config.json",
            "notes.txt",
            "universe/players/x.json",
        ] {
            assert!(!is_config_path(Path::new(rel)), "{rel}");
        }
    }

    /// L'historique gardait toutes les versions, sans fin.
    #[test]
    fn only_the_latest_versions_of_each_file_are_kept() {
        let root = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        write(root.path(), history.path(), "autre.yml", "x").unwrap();
        write(root.path(), history.path(), "autre.yml", "y").unwrap();
        std::fs::write(history.path().join("notes.txt"), "à moi").unwrap();
        let mut last = None;
        for n in 0..=HISTORY_PER_FILE + 10 {
            last = write(root.path(), history.path(), "a.yml", &n.to_string())
                .unwrap()
                .previous_saved_to;
        }
        let kept: std::collections::BTreeSet<usize> = std::fs::read_dir(history.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with("__a.yml"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap().parse().unwrap())
            .collect();
        // La dernière écriture a archivé la version d'avant : les plus récentes restent.
        assert_eq!(kept, (10..HISTORY_PER_FILE + 10).collect());
        assert!(last.is_some());
        let names: Vec<String> = std::fs::read_dir(history.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|n| n.ends_with("__autre.yml")));
        assert!(names.iter().any(|n| n == "notes.txt"));
    }

    /// Le nom dans l'historique dépassait 255 octets : le fichier n'était plus modifiable.
    #[test]
    fn a_deeply_nested_file_is_edited_and_kept_in_history() {
        let root = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        let folder = "é".repeat(100);
        let paths = ["a", "b"].map(|end| format!("config/{folder}/{folder}/{end}.yml"));
        for path in &paths {
            std::fs::create_dir_all(root.path().join(path).parent().unwrap()).unwrap();
            for n in 0..=HISTORY_PER_FILE + 5 {
                write(root.path(), history.path(), path, &n.to_string()).unwrap();
            }
        }
        // Chaque fichier garde ses propres versions.
        let kept = std::fs::read_dir(history.path()).unwrap().count();
        assert_eq!(kept, 2 * HISTORY_PER_FILE);
    }
}
