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

fn walk(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    std::fs::read_dir(dir)
        .at(dir)?
        .flatten()
        .try_for_each(|entry| {
            let path = entry.path();
            let skip = path.strip_prefix(root).is_ok_and(skipped);
            // Type de l'entrée elle-même (liens non suivis). Seuls les fichiers ordinaires sont
            // copiés : ouvrir un tube nommé bloquerait la sauvegarde indéfiniment, et un lien
            // pourrait faire archiver tout le disque.
            match entry.file_type() {
                Ok(t) if !skip && t.is_dir() => walk(&path, root, out),
                Ok(t) if !skip && t.is_file() => {
                    out.push(path);
                    Ok(())
                }
                Ok(_) | Err(_) => Ok(()),
            }
        })
}

/// Crée `<dest_dir>/<id>-AAAAMMJJ-HHMMSS.zip`.
///
/// # Errors
/// Erreur d'E/S ou d'écriture zip.
pub fn create(server_dir: &Path, dest_dir: &Path, id: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dest_dir).at(dest_dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dest = dest_dir.join(format!("{id}-{stamp}.zip"));
    let mut files = Vec::new();
    walk(server_dir, server_dir, &mut files)?;
    let file = std::fs::File::create(&dest).at(&dest)?;
    let written = write_zip(file, server_dir, &files, &dest);
    if written.is_err() {
        // Archive inachevée : inutilisable, elle ne doit pas passer pour une sauvegarde.
        crate::fsutil::remove_leftover(&dest);
    }
    written.map(|()| dest)
}

fn write_zip(file: std::fs::File, server_dir: &Path, files: &[PathBuf], dest: &Path) -> Result<()> {
    // Tampon : l'archive s'écrit en nombreux petits morceaux (en-têtes, blocs compressés).
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let options = SimpleFileOptions::default().large_file(true);
    files.iter().try_for_each(|path| -> Result<()> {
        let rel = path.strip_prefix(server_dir).unwrap_or(path);
        zip.start_file(
            rel.to_string_lossy(),
            options.compression_method(compression_for(path)),
        )?;
        // Un fichier verrouillé (session.lock) ne doit pas faire échouer la sauvegarde.
        if let Ok(mut src) = std::fs::File::open(path) {
            std::io::copy(&mut src, &mut zip).at(path)?;
        }
        Ok(())
    })?;
    zip.finish()?.flush().at(dest)?;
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
