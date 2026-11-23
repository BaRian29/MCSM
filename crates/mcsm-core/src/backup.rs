//! Sauvegardes zip des serveurs (mondes + configuration, sans les bibliothèques).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;

use crate::error::{IoContext, Result};

/// Dossiers régénérables ignorés.
const SKIP: [&str; 8] = [
    "libraries",
    "versions",
    "cache",
    "logs",
    "crash-reports",
    ".fabric",
    "debug",
    ".mixin.out",
];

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
            let skip = path
                .strip_prefix(root)
                .ok()
                .and_then(|rel| rel.components().next())
                .is_some_and(|first| SKIP.iter().any(|s| first.as_os_str() == *s));
            if skip || path.is_symlink() {
                Ok(())
            } else if path.is_dir() {
                walk(&path, root, out)
            } else {
                out.push(path);
                Ok(())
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
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    files.iter().try_for_each(|path| -> Result<()> {
        let rel = path.strip_prefix(server_dir).unwrap_or(path);
        zip.start_file(rel.to_string_lossy(), options)?;
        // Un fichier verrouillé (session.lock) ne doit pas faire échouer la sauvegarde.
        if let Ok(mut src) = std::fs::File::open(path) {
            std::io::copy(&mut src, &mut zip).at(path)?;
        }
        Ok(())
    })?;
    zip.finish()?.flush().at(&dest)?;
    Ok(dest)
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
