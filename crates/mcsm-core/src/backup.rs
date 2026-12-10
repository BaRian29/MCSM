//! Sauvegardes zip des serveurs (mondes + configuration, sans les bibliothèques).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;

use crate::error::{IoContext, Result};

/// Dossiers et fichiers régénérables ignorés (premier élément du chemin relatif).
const SKIP: [&str; 13] = [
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
];

/// Le chemin relatif est-il ignoré ?
fn skipped(rel: &Path) -> bool {
    let first = rel.components().next();
    first.is_some_and(|c| SKIP.iter().any(|s| c.as_os_str() == *s))
        || rel
            .extension()
            .is_some_and(|x| x == "mcsm-part" || x == "mcsm-tmp")
}

/// Les archives (`.jar`, `.zip`) sont déjà compressées : les recompresser coûte du temps
/// sans rien gagner.
fn compression_for(path: &Path) -> zip::CompressionMethod {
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

/// Une sauvegarde existante.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    pub file: PathBuf,
    pub size_bytes: u64,
}

/// Parcourt et compresse au fil de l'eau, sans garder la liste de tous les chemins.
fn append_dir(
    zip: &mut zip::ZipWriter<std::io::BufWriter<&mut std::fs::File>>,
    root: &Path,
    dir: &Path,
    dest_dir: &Path,
) -> Result<()> {
    for entry in std::fs::read_dir(dir).at(dir)? {
        let entry = entry.at(dir)?;
        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(&path);
        if skipped(rel) || path == dest_dir {
            continue;
        }
        // Ne pas suivre les liens ni ouvrir les tubes nommés.
        let kind = entry.file_type().at(&path)?;
        if kind.is_dir() {
            append_dir(zip, root, &path, dest_dir)?;
        } else if kind.is_file() {
            // Le verrou du monde peut être inaccessible. Pour les données en revanche,
            // ne jamais annoncer une sauvegarde réussie avec des fichiers vides.
            let mut src = match std::fs::File::open(&path) {
                Err(_) if entry.file_name() == "session.lock" => continue,
                result => result.at(&path)?,
            };
            let options = SimpleFileOptions::default()
                .large_file(true)
                .compression_method(compression_for(&path));
            zip.start_file(rel.to_string_lossy(), options)?;
            std::io::copy(&mut src, zip).at(&path)?;
        }
    }
    Ok(())
}

/// Crée `<dest_dir>/<id>-AAAAMMJJ-HHMMSS.zip`.
///
/// # Errors
/// Erreur d'E/S, d'écriture zip ou sauvegarde du même nom déjà présente.
pub fn create(server_dir: &Path, dest_dir: &Path, id: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dest_dir).at(dest_dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dest = dest_dir.join(format!("{id}-{stamp}.zip"));
    create_archive(server_dir, dest_dir, &dest)?;
    Ok(dest)
}

fn create_archive(server_dir: &Path, dest_dir: &Path, dest: &Path) -> Result<()> {
    // Une archive en cours ou interrompue ne doit jamais être listée comme sauvegarde.
    let mut tmp = tempfile::Builder::new()
        .suffix(".mcsm-part")
        .tempfile_in(dest_dir)
        .at(dest_dir)?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(tmp.as_file_mut()));
    append_dir(&mut zip, server_dir, server_dir, dest_dir)?;
    zip.finish()?.flush().at(dest)?;
    tmp.persist_noclobber(dest).map_err(|e| e.error).at(dest)?;
    Ok(())
}

/// Liste les sauvegardes d'un serveur, les plus récentes d'abord.
#[must_use]
pub fn list(dest_dir: &Path) -> Vec<BackupInfo> {
    let mut all: Vec<BackupInfo> = std::fs::read_dir(dest_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "zip"))
        .map(|e| BackupInfo {
            size_bytes: e.metadata().map_or(0, |m| m.len()),
            file: e.path(),
        })
        .collect();
    all.sort_by(|a, b| b.file.cmp(&a.file));
    all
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
}
