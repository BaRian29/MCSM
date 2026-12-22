//! Sauvegardes zip des serveurs (mondes + configuration, sans les bibliothèques).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;

use crate::archive::{self, Extracted, Limits};
use crate::error::{Error, IoContext, Result};
use crate::{tr, trf};

mod pack;

/// Suffixe des copies faites automatiquement juste avant une restauration.
const PRE_RESTORE: &str = "-pre-restore";
/// Copies « avant restauration » gardées, en plus de la rotation ordinaire.
pub const PRE_RESTORE_KEEP: usize = 3;
/// Rotation maximale réglable (au-delà, autant tout garder : 0).
pub const MAX_KEEP: u32 = 1000;
/// Fichiers jamais remplacés par une restauration complète : la configuration de MCSM
/// (lancement, Java, mémoire, rotation) doit rester cohérente avec les bibliothèques actuelles,
/// qui ne sont pas dans la sauvegarde, et les identifiants Hytale actuels restent valables.
const PRESERVED: [&str; 3] = ["mcsm.toml", "auth.enc", "auth.key"];
/// Liste des sauvegardes épinglées (un nom par ligne), dans le dossier des sauvegardes.
const PINNED_FILE: &str = "pinned.txt";
/// Nombre maximal de fichiers restaurés.
pub(crate) const MAX_RESTORE_FILES: usize = 2_000_000;

/// Dossiers et fichiers régénérables ignorés (premier élément du chemin relatif).
const SKIP: [&str; 16] = [
    // Minecraft
    "libraries",
    "versions",
    "cache",
    "logs",
    "crash-reports",
    ".fabric",
    "debug",
    ".mixin.out",
    // Hytale : assets et binaires retéléchargeables (plusieurs Gio), sauvegardes intégrées.
    "Assets.zip",
    "HytaleServer.jar",
    "HytaleServer.aot",
    "hytale-backups",
    ".cache",
    // Horizon : état du processus en cours (adresse et jeton de son contrôle), cache
    // régénéré au démarrage, rapports de performance.
    ".horizon",
    ".horizon-cache",
    "reports",
];

/// Le chemin relatif est-il ignoré ?
fn skipped(rel: &Path) -> bool {
    let first = rel.components().next();
    first.is_some_and(|c| SKIP.iter().any(|s| c.as_os_str() == *s))
        || crate::fsutil::is_temporary(rel)
}

/// Dossier gardé par les sauvegardes comme par les copies (duplication, migration) ? Un monde
/// ne doit jamais porter un nom que l'une d'elles ignore.
pub(crate) fn always_kept(rel: &Path) -> bool {
    !skipped(rel) && migratable(rel)
}

/// Une migration conserve aussi les binaires et dépendances. Même filtre à la réception :
/// ne jamais importer une identité, un verrou ou les restes d'une opération interrompue.
pub(crate) fn migratable(rel: &Path) -> bool {
    // Un fichier .log peut être le journal de transactions d'une base du monde (LevelDB).
    // Ne retirer que les diagnostics du serveur, à la racine ou dans Server/ pour Hytale.
    let rel = rel.strip_prefix(".").unwrap_or(rel);
    let server = rel.strip_prefix("Server").unwrap_or(rel);
    if server.starts_with("logs")
        || server.starts_with("crash-reports")
        || matches!(
            server.to_str(),
            Some("server.log" | "latest.log" | "debug.log")
        )
    {
        return false;
    }
    // Dans universe/worlds/, ce composant est le nom d'un monde Hytale.
    // Les exclusions s'appliquent toujours à son contenu.
    let rel = server
        .strip_prefix("universe/worlds/backups")
        .or_else(|_| server.strip_prefix("universe/worlds/hytale-backups"))
        .unwrap_or(rel);
    !rel.components().any(|part| {
        let path = Path::new(part.as_os_str());
        let Some(name) = path.to_str() else {
            return false;
        };
        crate::files::is_secret(path)
            || crate::fsutil::is_temporary(path)
            || matches!(
                name,
                "cert.der"
                    | "key.der"
                    | ".hytale-downloader-credentials.json"
                    | "backups"
                    | "hytale-backups"
                    | "session.lock"
                    | ".git"
                    | ".ssh"
                    | ".env"
                    | ".horizon"
                    | ".horizon-cache"
            )
            || name.starts_with(".attach_pid")
            || name.starts_with("auth.enc.")
            || name.starts_with("auth.key.")
    })
}

/// La configuration provient du registre figé au début de la copie, sans chemin de Java
/// local. Elle remplace le fichier sur disque uniquement dans l'archive.
pub(crate) struct Migration<'a> {
    pub config: &'a str,
    pub remaining: Limits,
}

impl Migration<'_> {
    fn reserve(&mut self, bytes: u64) -> Result<()> {
        if self.remaining.max_files == 0 || bytes > self.remaining.max_bytes {
            return Err(Error::Invalid(tr!(
                "serveur trop volumineux pour le transfert : espace libre insuffisant ou trop de fichiers",
                "server too large to transfer: insufficient disk space or too many files"
            ).into()));
        }
        self.remaining.max_files = self.remaining.max_files.saturating_sub(1);
        self.remaining.max_bytes = self.remaining.max_bytes.saturating_sub(bytes);
        Ok(())
    }
}

/// Les archives (`.jar`, `.zip`) sont déjà compressées : les recompresser coûte du temps
/// sans rien gagner.
pub(crate) fn compression_for(path: &Path) -> zip::CompressionMethod {
    let packed = path.extension().and_then(|x| x.to_str()).is_some_and(|x| {
        ["jar", "zip", "gz", "png", "ogg"]
            .iter()
            .any(|p| x.eq_ignore_ascii_case(p))
    });
    if packed {
        zip::CompressionMethod::Stored
    } else {
        zip::CompressionMethod::Deflated
    }
}

/// Fichiers de région (`.mca`, `.mcr`, `.mcc`) : leurs chunks sont déjà compressés, seul le
/// remplissage entre eux se réduit. Le niveau le plus rapide y suffit.
fn level_for(path: &Path) -> Option<i64> {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| ["mca", "mcr", "mcc"].contains(&x))
        .then_some(1)
}

/// Une sauvegarde existante.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    pub file: PathBuf,
    pub size_bytes: u64,
    /// Nom du fichier : identifie la sauvegarde dans les requêtes (restaurer, supprimer).
    #[serde(default)]
    pub name: String,
    /// Copie faite automatiquement juste avant une restauration.
    #[serde(default)]
    pub pre_restore: bool,
    /// Épinglée : jamais supprimée par la rotation, et hors du compte des sauvegardes gardées.
    #[serde(default)]
    pub pinned: bool,
}

/// Ce qu'une sauvegarde va copier.
#[derive(Debug, Default)]
pub(crate) struct Survey {
    /// Taille des fichiers.
    pub bytes: u64,
    /// Liens symboliques (chemins relatifs) : jamais suivis, donc absents de la sauvegarde.
    pub links: Vec<PathBuf>,
}

/// Mesure ce que [`create`] copierait de `server_dir` vers `dest_dir`.
pub(crate) fn survey(server_dir: &Path, dest_dir: &Path) -> Result<Survey> {
    fn visit(root: &Path, dir: &Path, dest_dir: &Path, found: &mut Survey) -> Result<()> {
        let Some(items) = unless_vanished(std::fs::read_dir(dir), dir == root).at(dir)? else {
            return Ok(());
        };
        for item in items {
            let item = item.at(dir)?;
            let path = item.path();
            let rel = path.strip_prefix(root).unwrap_or(&path);
            if skipped(rel) || path == dest_dir {
                continue;
            }
            let Some(meta) = unless_vanished(item.metadata(), false).at(&path)? else {
                continue;
            };
            if meta.is_dir() {
                visit(root, &path, dest_dir, found)?;
            } else if meta.is_file() {
                found.bytes = found.bytes.saturating_add(meta.len());
            } else if meta.is_symlink() {
                found.links.push(rel.to_path_buf());
            }
        }
        Ok(())
    }
    let mut found = Survey::default();
    visit(server_dir, server_dir, dest_dir, &mut found)?;
    Ok(found)
}

/// `None` si l'élément a disparu depuis la lecture du dossier : un serveur en marche supprime
/// des fichiers temporaires pendant la copie. `strict` : son absence reste une erreur.
pub(crate) fn unless_vanished<T>(
    result: std::io::Result<T>,
    strict: bool,
) -> std::io::Result<Option<T>> {
    match result {
        Err(e) if !strict && e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

/// Parcourt et ajoute au fil de l'eau, sans garder la liste de tous les chemins.
fn append_dir(
    zip: &mut pack::Packer<'_>,
    root: &Path,
    dir: &Path,
    dest_dir: &Path,
    mut migration: Option<&mut Migration<'_>>,
) -> Result<()> {
    // Un transfert copie un serveur figé : rien ne doit y disparaître.
    let strict = migration.is_some();
    let Some(entries) = unless_vanished(std::fs::read_dir(dir), strict || dir == root).at(dir)?
    else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry.at(dir)?;
        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(&path);
        let skip = if migration.is_some() {
            rel == Path::new(crate::registry::CONFIG_FILE) || !migratable(rel)
        } else {
            skipped(rel)
        };
        if skip || path == dest_dir {
            continue;
        }
        // Ne pas suivre les liens ni ouvrir les tubes nommés.
        let Some(kind) = unless_vanished(entry.file_type(), strict).at(&path)? else {
            continue;
        };
        if let Some(transfer) = migration.as_deref_mut() {
            // Ne pas produire une copie incomplète (ex. monde sur un lien symbolique).
            let name = rel
                .to_str()
                .filter(|_| kind.is_dir() || kind.is_file())
                .ok_or_else(|| Error::UnsafePath(rel.display().to_string()))?;
            if kind.is_dir() {
                transfer.reserve(0)?;
                zip.add_directory(name)?;
            }
        }
        if kind.is_dir() {
            append_dir(zip, root, &path, dest_dir, migration.as_deref_mut())?;
        } else if kind.is_file() {
            // Le verrou du monde peut être inaccessible. Pour les données en revanche,
            // ne jamais annoncer une sauvegarde réussie avec des fichiers vides.
            let src = match std::fs::File::open(&path) {
                Err(_) if entry.file_name() == "session.lock" => continue,
                result => match unless_vanished(result, strict).at(&path)? {
                    Some(src) => src,
                    None => continue,
                },
            };
            append_file(zip, rel, &path, src, migration.as_deref_mut())?;
        }
    }
    Ok(())
}

fn append_file(
    zip: &mut pack::Packer<'_>,
    rel: &Path,
    path: &Path,
    src: std::fs::File,
    migration: Option<&mut Migration<'_>>,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = src.metadata().at(path)?;
    let size = meta.len();
    // Droits notés : un fichier privé le reste et un script reste exécutable à la
    // restauration.
    let options = SimpleFileOptions::default()
        .large_file(true)
        .compression_method(compression_for(path))
        .compression_level(level_for(path))
        .unix_permissions(meta.permissions().mode() & 0o777);
    let name = rel.to_string_lossy();
    let Some(transfer) = migration else {
        zip.add_file(&name, options, path, src, (size, u64::MAX))?;
        return Ok(());
    };
    transfer.reserve(size)?;
    let limit = size.saturating_add(1);
    if zip.add_file(&name, options, path, src, (size, limit))? != size {
        return Err(Error::Invalid(trf!(
            "fichier modifié pendant le transfert : {}",
            "file changed during transfer: {}",
            rel.display()
        )));
    }
    Ok(())
}

/// Crée `<dest_dir>/<id>-AAAAMMJJ-HHMMSS.zip`.
///
/// # Errors
/// Erreur d'E/S, d'écriture zip ou sauvegarde du même nom déjà présente.
pub fn create(server_dir: &Path, dest_dir: &Path, id: &str) -> Result<PathBuf> {
    create_tagged(server_dir, dest_dir, id, false)
}

/// Comme [`create`] ; `pre_restore` nomme la copie `<id>-AAAAMMJJ-HHMMSS-pre-restore.zip`.
///
/// # Errors
/// Voir [`create`].
pub fn create_tagged(
    server_dir: &Path,
    dest_dir: &Path,
    id: &str,
    pre_restore: bool,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dest_dir).at(dest_dir)?;
    let tag = if pre_restore { PRE_RESTORE } else { "" };
    let name = || format!("{id}-{}{tag}.zip", crate::TimestampFormat::File.now());
    // Nom à la seconde : deux sauvegardes rapprochées (annuler aussitôt une restauration)
    // attendent la seconde suivante plutôt que d'échouer.
    let mut dest = dest_dir.join(name());
    if dest.symlink_metadata().is_ok() {
        std::thread::sleep(std::time::Duration::from_millis(1050));
        dest = dest_dir.join(name());
    }
    create_archive(server_dir, dest_dir, &dest)?;
    Ok(dest)
}

fn create_archive(server_dir: &Path, dest_dir: &Path, dest: &Path) -> Result<()> {
    write_archive(server_dir, dest_dir, dest, None)
}

pub(crate) fn write_archive(
    server_dir: &Path,
    dest_dir: &Path,
    dest: &Path,
    mut migration: Option<Migration<'_>>,
) -> Result<()> {
    // Une archive en cours ou interrompue ne doit jamais être listée comme sauvegarde.
    let mut tmp = tempfile::Builder::new()
        .suffix(".mcsm-part")
        .tempfile_in(dest_dir)
        .at(dest_dir)?;
    pack::write(tmp.as_file_mut(), dest, |zip| {
        if let Some(transfer) = &mut migration {
            transfer.reserve(u64::try_from(transfer.config.len()).unwrap_or(u64::MAX))?;
            zip.add_bytes(crate::registry::CONFIG_FILE, transfer.config.as_bytes())?;
        }
        append_dir(zip, server_dir, server_dir, dest_dir, migration.as_mut())
    })?;
    tmp.persist_noclobber(dest).map_err(|e| e.error).at(dest)?;
    Ok(())
}

/// Liste les sauvegardes d'un serveur, les plus récentes d'abord.
#[must_use]
pub fn list(dest_dir: &Path) -> Vec<BackupInfo> {
    let pinned = pinned_names(dest_dir);
    let mut all: Vec<BackupInfo> = std::fs::read_dir(dest_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "zip"))
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            BackupInfo {
                size_bytes: e.metadata().map_or(0, |m| m.len()),
                file: e.path(),
                pre_restore: stamp_of(&name).is_some_and(|(_, pre)| pre),
                pinned: pinned.contains(&name),
                name,
            }
        })
        .collect();
    all.sort_by(|a, b| b.file.cmp(&a.file));
    all
}

/// `AAAAMMJJ-HHMMSS` ?
fn is_stamp(text: &str) -> bool {
    text.len() == 15
        && text.bytes().enumerate().all(|(i, c)| {
            if i == 8 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// Horodatage d'un nom de sauvegarde de MCSM (`…-AAAAMMJJ-HHMMSS[-pre-restore].zip`) et
/// s'il s'agit d'une copie d'avant restauration.
fn stamp_of(name: &str) -> Option<(&str, bool)> {
    let stem = name.strip_suffix(".zip")?;
    let (stem, pre) = stem
        .strip_suffix(PRE_RESTORE)
        .map_or((stem, false), |s| (s, true));
    let stamp = stem.get(stem.len().checked_sub(15)?..)?;
    is_stamp(stamp).then_some((stamp, pre))
}

/// Sauvegarde créée par MCSM pour ce serveur : `<id>-AAAAMMJJ-HHMMSS[-pre-restore].zip`.
/// Les autres zips du dossier (déposés à la main) ne sont jamais supprimés par la rotation.
fn made_by_mcsm(name: &str, id: &str) -> Option<bool> {
    let (stamp, pre) = stamp_of(name)?;
    let prefix = name.strip_suffix(".zip")?;
    let prefix = prefix.strip_suffix(if pre { PRE_RESTORE } else { "" })?;
    (prefix.strip_suffix(stamp)? == format!("{id}-")).then_some(pre)
}

/// Rotation : garde les `keep` sauvegardes ordinaires les plus récentes (0 = toutes) et les
/// [`PRE_RESTORE_KEEP`] dernières copies d'avant restauration. Renvoie les fichiers supprimés.
#[must_use = "le nombre de sauvegardes supprimées est à signaler"]
pub fn prune(dest_dir: &Path, id: &str, keep: u32) -> Vec<PathBuf> {
    prune_except(dest_dir, id, keep, None)
}

/// En cas d'échec de restauration, conserver la source pour pouvoir réessayer.
pub(crate) fn prune_except(
    dest_dir: &Path,
    id: &str,
    keep: u32,
    protected: Option<&Path>,
) -> Vec<PathBuf> {
    let keep = usize::try_from(keep).unwrap_or(usize::MAX);
    let mut regular: usize = 0;
    let mut pre: usize = 0;
    let mut removed = Vec::new();
    for backup in list(dest_dir).into_iter().filter(|b| !b.pinned) {
        let excess = match made_by_mcsm(&backup.name, id) {
            Some(false) => {
                regular = regular.saturating_add(1);
                keep != 0 && regular > keep
            }
            Some(true) => {
                pre = pre.saturating_add(1);
                pre > PRE_RESTORE_KEEP
            }
            None => false,
        };
        if excess
            && protected != Some(backup.file.as_path())
            && std::fs::remove_file(&backup.file).is_ok()
        {
            removed.push(backup.file);
        }
    }
    removed
}

/// Chemin d'une sauvegarde désignée par son nom de fichier (jamais un chemin : `../x.zip` ou
/// `/etc/x.zip` sont refusés), fichier ordinaire présent dans `dest_dir`.
///
/// # Errors
/// Nom invalide ou sauvegarde absente.
pub fn find(dest_dir: &Path, name: &str) -> Result<PathBuf> {
    let plain = Path::new(name).file_name().is_some_and(|f| f == name);
    let path = dest_dir.join(name);
    if !plain
        || !Path::new(name)
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("zip"))
        || !path.symlink_metadata().is_ok_and(|m| m.is_file())
    {
        return Err(Error::Invalid(trf!(
            "sauvegarde introuvable : {name}",
            "backup not found: {name}"
        )));
    }
    Ok(path)
}

/// Supprime une sauvegarde.
///
/// # Errors
/// Voir [`find`], ou suppression impossible.
pub fn delete(dest_dir: &Path, name: &str) -> Result<()> {
    let path = find(dest_dir, name)?;
    std::fs::remove_file(&path).at(&path)?;
    if pinned_names(dest_dir).contains(name) {
        set_pinned_names(dest_dir, |names| {
            names.remove(name);
        })?;
    }
    Ok(())
}

/// Noms épinglés (lignes du fichier qui désignent bien un fichier simple). Un fichier absent ou
/// illisible vaut « aucune » : au pire, la rotation s'applique comme avant l'épinglage.
fn pinned_names(dest_dir: &Path) -> std::collections::BTreeSet<String> {
    let path = dest_dir.join(PINNED_FILE);
    let readable = path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() < 1024 * 1024);
    if !readable {
        return std::collections::BTreeSet::new();
    }
    std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|n| Path::new(n).file_name().is_some_and(|f| f == *n))
        .map(str::to_owned)
        .collect()
}

fn set_pinned_names(
    dest_dir: &Path,
    change: impl FnOnce(&mut std::collections::BTreeSet<String>),
) -> Result<()> {
    let mut names = pinned_names(dest_dir);
    change(&mut names);
    // Les noms de sauvegardes disparues ne s'accumulent pas.
    names.retain(|n| {
        dest_dir
            .join(n)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
    });
    let mut text = String::new();
    for name in &names {
        text.push_str(name);
        text.push('\n');
    }
    crate::fsutil::write_atomic(&dest_dir.join(PINNED_FILE), text.as_bytes(), 0o600)
}

/// Épingle (ou désépingle) une sauvegarde : la rotation ne la supprime jamais.
///
/// # Errors
/// Sauvegarde introuvable ou écriture impossible.
pub fn set_pinned(dest_dir: &Path, name: &str, pinned: bool) -> Result<()> {
    find(dest_dir, name)?;
    set_pinned_names(dest_dir, |names| {
        if pinned {
            names.insert(name.to_owned());
        } else {
            names.remove(name);
        }
    })
}

/// Fichier ou dossier que la restauration complète laisse en place : ce que la sauvegarde
/// n'emporte pas (bibliothèques, journaux…), la configuration de MCSM et les identifiants.
fn kept_on_restore(rel: &Path) -> bool {
    skipped(rel)
        || rel
            .components()
            .next()
            .is_some_and(|c| PRESERVED.iter().any(|p| c.as_os_str() == *p))
}

/// Restaure `zip` dans `server_dir` (serveur arrêté : à vérifier par l'appelant).
///
/// - `worlds = None` : tout le serveur, sauf ce que la sauvegarde n'emporte pas, `mcsm.toml`
///   et les identifiants Hytale ; un fichier apparu depuis la sauvegarde disparaît.
/// - `worlds = Some(dossiers)` : seulement ces dossiers de monde, remplacés en entier (un
///   dossier absent de la sauvegarde, comme un Nether pas encore généré, est retiré).
///
/// L'archive est d'abord extraite à part ; le serveur n'est touché qu'ensuite, par des
/// renommages annulés en cas d'erreur. `max_bytes` borne la taille extraite (espace libre).
///
/// # Errors
/// Archive illisible ou dangereuse, rien à restaurer, place insuffisante ou erreur d'E/S.
pub fn restore(
    server_dir: &Path,
    zip: &Path,
    worlds: Option<&[PathBuf]>,
    max_bytes: u64,
) -> Result<Extracted> {
    let mut archive = archive::open(zip)?;
    // Jamais `mcsm.toml`, les identifiants ni les bibliothèques, même si `level-name` les
    // désigne : la restauration du monde seul ne doit pas devenir un moyen de les remettre.
    let keep = |rel: &Path| {
        !kept_on_restore(rel) && worlds.is_none_or(|dirs| dirs.iter().any(|w| rel.starts_with(w)))
    };
    let announced = archive::announced_size(&mut archive, &keep)?;
    if announced > max_bytes {
        return Err(Error::Invalid(trf!(
            "pas assez d'espace disque : {} Mio à extraire, {} Mio disponibles en gardant 2 Gio libres",
            "not enough disk space: {} MiB to extract, {} MiB available while keeping 2 GiB free",
            announced / 1024 / 1024,
            max_bytes / 1024 / 1024
        )));
    }
    let temp = |prefix: &str| {
        tempfile::Builder::new()
            .prefix(prefix)
            .suffix(".mcsm-tmp")
            .tempdir_in(server_dir)
            .at(server_dir)
    };
    let staging = temp(".restore-")?;
    let limits = Limits {
        max_bytes,
        max_files: MAX_RESTORE_FILES,
    };
    let done = archive::extract(&mut archive, staging.path(), limits, &keep)?;
    if done.files == 0 {
        return Err(archive::nothing_to_extract());
    }
    let targets: Vec<PathBuf> = if let Some(dirs) = worlds {
        dirs.iter()
            .filter(|d| !kept_on_restore(d))
            .cloned()
            .collect()
    } else {
        let mut names = std::collections::BTreeSet::new();
        for dir in [server_dir, staging.path()] {
            for entry in std::fs::read_dir(dir).at(dir)? {
                let name = PathBuf::from(entry.at(dir)?.file_name());
                if !kept_on_restore(&name) && !crate::fsutil::is_temporary(&name) {
                    names.insert(name);
                }
            }
        }
        names.into_iter().collect()
    };
    keep_links(server_dir, zip, staging.path(), &targets)?;
    let replaced = temp(".replaced-")?;
    if let Err(e) = swap(server_dir, staging.path(), replaced.path(), &targets) {
        // Retour en arrière incomplet : ne jamais effacer ce qui n'a pas pu être remis.
        let leftover = std::fs::read_dir(replaced.path()).is_ok_and(|mut d| d.next().is_some());
        if leftover {
            let kept = replaced.keep();
            return Err(Error::Invalid(trf!(
                "{e} (anciens fichiers conservés dans {})",
                "{e} (old files kept in {})",
                kept.display()
            )));
        }
        return Err(e);
    }
    Ok(done)
}

/// Reporte dans `staging` les liens symboliques actuels de `targets` que la sauvegarde ne
/// remplace pas : elle ne les contient jamais, et sans eux un monde rangé sur un autre disque
/// semblerait avoir disparu.
fn keep_links(server_dir: &Path, zip: &Path, staging: &Path, targets: &[PathBuf]) -> Result<()> {
    let backups = zip.parent().unwrap_or(zip);
    for link in survey(server_dir, backups)?.links {
        let copy = staging.join(&link);
        if !targets.iter().any(|t| link.starts_with(t)) || copy.symlink_metadata().is_ok() {
            continue;
        }
        // Son dossier est un simple fichier dans la sauvegarde : elle l'emporte.
        if copy
            .parent()
            .is_some_and(|p| std::fs::create_dir_all(p).is_err())
        {
            continue;
        }
        let from = server_dir.join(&link);
        let target = std::fs::read_link(&from).at(&from)?;
        std::os::unix::fs::symlink(target, &copy).at(&copy)?;
    }
    Ok(())
}

/// Remplace chaque cible de `dir` par celle de `staging`, l'ancienne allant dans `old`. En cas
/// d'erreur, les renommages déjà faits sont défaits.
fn swap(dir: &Path, staging: &Path, old: &Path, targets: &[PathBuf]) -> Result<()> {
    fn rename(from: &Path, to: &Path) -> Result<()> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).at(parent)?;
        }
        std::fs::rename(from, to).at(from)
    }
    let exists = |p: &Path| p.symlink_metadata().is_ok();
    let mut moved_out: Vec<&PathBuf> = Vec::new();
    let mut moved_in: Vec<&PathBuf> = Vec::new();
    let mut result = Ok(());
    for target in targets {
        if exists(&dir.join(target)) {
            result = rename(&dir.join(target), &old.join(target));
            if result.is_err() {
                break;
            }
            moved_out.push(target);
        }
    }
    if result.is_ok() {
        for target in targets {
            if exists(&staging.join(target)) {
                result = rename(&staging.join(target), &dir.join(target));
                if result.is_err() {
                    break;
                }
                moved_in.push(target);
            }
        }
    }
    if let Err(e) = result {
        // Retour à l'état d'origine, au mieux : chaque échec est signalé.
        let mut stuck = Vec::new();
        for target in moved_in.into_iter().rev() {
            if rename(&dir.join(target), &staging.join(target)).is_err() {
                stuck.push(target.display().to_string());
            }
        }
        for target in moved_out.into_iter().rev() {
            if rename(&old.join(target), &dir.join(target)).is_err() {
                stuck.push(target.display().to_string());
            }
        }
        if !stuck.is_empty() {
            return Err(Error::Invalid(trf!(
                "{e} ; retour en arrière incomplet pour : {}",
                "{e}; rollback incomplete for: {}",
                stuck.join(", ")
            )));
        }
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_only_complete_archives_and_never_overwrites() {
        use std::io::Read as _;
        let root = tempfile::tempdir().unwrap();
        let server = root.path();
        let dest_dir = server.join("backups");
        std::fs::create_dir_all(&dest_dir).unwrap();
        let dest = dest_dir.join("test.zip");
        assert!(create_archive(&server.join("missing"), &dest_dir, &dest).is_err());
        assert_eq!(dest_dir.read_dir().unwrap().count(), 0);

        std::fs::create_dir(server.join("world")).unwrap();
        let data = server.join("world/level.dat");
        std::fs::write(&data, b"world data").unwrap();
        std::os::unix::fs::symlink(&data, server.join("link")).unwrap();
        create_archive(server, &dest_dir, &dest).unwrap();
        std::fs::write(&data, b"modified").unwrap();
        assert!(create_archive(server, &dest_dir, &dest).is_err());
        assert_eq!(dest_dir.read_dir().unwrap().count(), 1);
        let mut archive = zip::ZipArchive::new(std::fs::File::open(dest).unwrap()).unwrap();
        assert_eq!(archive.len(), 1);
        let mut saved = String::new();
        archive
            .by_name("world/level.dat")
            .unwrap()
            .read_to_string(&mut saved)
            .unwrap();
        assert_eq!(saved, "world data");
    }

    fn touch(dir: &Path, names: &[String]) {
        for name in names {
            std::fs::write(dir.join(name), b"zip").unwrap();
        }
    }

    #[test]
    fn rotation_only_deletes_mcsm_backups_of_this_server() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let regular: Vec<String> = (10..22)
            .map(|s| format!("srv-20261210-1000{s}.zip"))
            .collect();
        let pre: Vec<String> = (10..15)
            .map(|s| format!("srv-20261210-1100{s}-pre-restore.zip"))
            .collect();
        let foreign = vec![
            "manual.zip".to_owned(),
            "srv2-20261210-100000.zip".to_owned(),
            "srv-2026121-100000.zip".to_owned(),
        ];
        touch(dir, &regular);
        touch(dir, &pre);
        touch(dir, &foreign);
        assert!(
            prune(dir, "srv", 0).len() == 2,
            "0 = toutes : seules les copies d'avant restauration en trop"
        );
        let removed = prune(dir, "srv", 10);
        assert_eq!(removed.len(), 2);
        let left: Vec<String> = list(dir).into_iter().map(|b| b.name).collect();
        for name in regular
            .iter()
            .skip(2)
            .chain(pre.iter().skip(2))
            .chain(&foreign)
        {
            assert!(left.contains(name), "{name} doit rester");
        }
        assert_eq!(left.len(), 10 + PRE_RESTORE_KEEP + foreign.len());
        let info = list(dir);
        assert!(info.iter().find(|b| b.name == pre[4]).unwrap().pre_restore);
        assert!(
            !info
                .iter()
                .find(|b| b.name == regular[11])
                .unwrap()
                .pre_restore
        );
    }

    #[test]
    fn pinned_backups_survive_rotation_and_do_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let names: Vec<String> = (10..20)
            .map(|s| format!("srv-20261210-1000{s}.zip"))
            .collect();
        touch(dir, &names);
        set_pinned(dir, &names[0], true).unwrap();
        set_pinned(dir, &names[1], true).unwrap();
        assert!(set_pinned(dir, "absente.zip", true).is_err());
        assert!(set_pinned(dir, "../pinned.txt", true).is_err());
        // Garder 3 : les 3 plus récentes non épinglées, plus les 2 épinglées (les plus vieilles).
        let removed = prune(dir, "srv", 3);
        assert_eq!(removed.len(), 5);
        let left: Vec<String> = list(dir).into_iter().map(|b| b.name).collect();
        assert_eq!(left.len(), 5);
        for name in [&names[0], &names[1], &names[7], &names[8], &names[9]] {
            assert!(left.contains(name), "{name}");
        }
        assert!(
            list(dir)
                .iter()
                .find(|b| b.name == names[0])
                .unwrap()
                .pinned
        );
        // Désépinglée : elle redevient une sauvegarde ordinaire, supprimée à la rotation suivante.
        set_pinned(dir, &names[1], false).unwrap();
        assert_eq!(prune(dir, "srv", 3).len(), 1);
        // Supprimée : son nom quitte la liste des épinglées.
        delete(dir, &names[0]).unwrap();
        assert_eq!(pinned_names(dir).len(), 0);
    }

    #[test]
    fn find_accepts_only_plain_backup_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("backups");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.zip"), b"zip").unwrap();
        std::fs::write(tmp.path().join("b.zip"), b"zip").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("b.zip"), dir.join("lien.zip")).unwrap();
        assert!(find(&dir, "a.zip").is_ok());
        for bad in [
            "../b.zip",
            "lien.zip",
            ".",
            "..",
            "",
            "a",
            "/tmp/a.zip",
            "./a.zip",
        ] {
            assert!(find(&dir, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn failed_swap_puts_everything_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, staging, old) = (
            tmp.path().join("srv"),
            tmp.path().join("new"),
            tmp.path().join("old"),
        );
        for (base, text) in [(&dir, "actuel"), (&staging, "restauré")] {
            for name in ["a", "b"] {
                std::fs::create_dir_all(base.join(name)).unwrap();
                std::fs::write(base.join(name).join("f"), text).unwrap();
            }
        }
        // `old/b` existe déjà et n'est pas vide : le second renommage échoue.
        std::fs::create_dir_all(old.join("b")).unwrap();
        std::fs::write(old.join("b/occupé"), "x").unwrap();
        let targets = [PathBuf::from("a"), PathBuf::from("b")];
        assert!(swap(&dir, &staging, &old, &targets).is_err());
        for name in ["a", "b"] {
            assert_eq!(
                std::fs::read_to_string(dir.join(name).join("f")).unwrap(),
                "actuel"
            );
            assert_eq!(
                std::fs::read_to_string(staging.join(name).join("f")).unwrap(),
                "restauré"
            );
        }
    }

    #[test]
    fn skips_regenerable_files() {
        assert!(skipped(Path::new("Assets.zip")));
        assert!(skipped(Path::new("libraries/x.jar")));
        assert!(skipped(Path::new("mods/a.mcsm-part")));
        assert!(!skipped(Path::new("universe/worlds/default/config.json")));
        assert!(!skipped(Path::new("world/level.dat")));
        assert_eq!(
            compression_for(Path::new("mods/a.jar")),
            zip::CompressionMethod::Stored
        );
        assert_eq!(
            compression_for(Path::new("level.dat")),
            zip::CompressionMethod::Deflated
        );
    }

    #[test]
    fn files_that_vanish_during_the_copy_do_not_fail_the_backup() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        let server = root.path().join("server");
        let dest = root.path().join("backups");
        std::fs::create_dir_all(server.join("world")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(server.join("world/level.dat"), "data").unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let dir = server.join("world/tmp");
                    std::fs::create_dir_all(&dir).unwrap();
                    for i in 0..50 {
                        std::fs::write(dir.join(format!("{i}.tmp")), "x").unwrap();
                    }
                    std::fs::remove_dir_all(&dir).unwrap();
                }
            });
            let results: Vec<_> = (0..100)
                .map(|i| create_archive(&server, &dest, &dest.join(format!("{i}.zip"))))
                .collect();
            stop.store(true, Ordering::Relaxed);
            for result in results {
                result.unwrap();
            }
        });
    }
}
