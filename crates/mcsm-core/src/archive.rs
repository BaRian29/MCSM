//! Extraction sûre d'une archive zip (restauration de sauvegarde, puis migration).
//!
//! L'archive entière est refusée dès qu'une entrée est dangereuse, plutôt que d'en ignorer une
//! partie en silence : une restauration à moitié faite serait pire qu'un refus.

use std::io::Read as _;
use std::path::Path;

use crate::error::{Error, IoContext, Result};
use crate::{tr, trf};

/// Plafonds d'une extraction (la taille réelle est mesurée pendant la copie : l'en-tête d'un
/// zip peut mentir).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_files: usize,
}

/// Bilan d'une extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Extracted {
    pub files: usize,
    pub bytes: u64,
}

/// Chemin relatif d'une entrée, refusé s'il est vide ou contient autre chose que des noms
/// ordinaires : ni absolu, ni `..`, ni `.` (`./mcsm.toml` contournerait une comparaison sur le
/// premier composant).
///
/// # Errors
/// Chemin dangereux.
pub fn entry_path(name: &str) -> Result<&Path> {
    let path = Path::new(name);
    let plain = path
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if name.is_empty() || name.contains('\0') || !plain {
        return Err(Error::UnsafePath(name.to_owned()));
    }
    Ok(path)
}

/// Taille annoncée (non vérifiée) des entrées retenues par `keep`, pour refuser d'avance une
/// extraction qui ne tiendrait pas sur le disque.
///
/// # Errors
/// Archive illisible ou entrée dangereuse.
pub fn announced_size(
    archive: &mut zip::ZipArchive<std::fs::File>,
    keep: &dyn Fn(&Path) -> bool,
) -> Result<u64> {
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        let name = entry.name()?.into_owned();
        if keep(entry_path(&name)?) {
            total = total.saturating_add(entry.size());
        }
    }
    Ok(total)
}

/// Extrait dans `dest` (dossier existant, vide de préférence) les entrées retenues par `keep`.
///
/// Refusé en entier si une entrée a un chemin dangereux ou est un lien symbolique, ou si les
/// plafonds sont dépassés. En cas d'erreur, `dest` peut contenir une partie des fichiers :
/// l'appelant l'extrait dans un dossier temporaire qu'il supprime.
///
/// # Errors
/// Archive illisible, entrée dangereuse, plafond dépassé ou erreur d'écriture.
pub fn extract(
    archive: &mut zip::ZipArchive<std::fs::File>,
    dest: &Path,
    limits: Limits,
    keep: &dyn Fn(&Path) -> bool,
) -> Result<Extracted> {
    let too_big = || {
        Error::Invalid(trf!(
            "archive trop volumineuse (plus de {} Mio ou {} fichiers)",
            "archive too large (more than {} MiB or {} files)",
            limits.max_bytes / 1024 / 1024,
            limits.max_files
        ))
    };
    let mut done = Extracted::default();
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        let rel = entry_path(&name)?;
        if entry.is_symlink() {
            return Err(Error::UnsafePath(trf!(
                "{name} (lien symbolique refusé)",
                "{name} (symbolic link refused)"
            )));
        }
        if !keep(rel) {
            continue;
        }
        let target = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).at(&target)?;
            continue;
        }
        done.files = done.files.saturating_add(1);
        if done.files > limits.max_files {
            return Err(too_big());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).at(parent)?;
        }
        let left = limits.max_bytes.saturating_sub(done.bytes);
        // Droits notés dans l'archive (sauvegarde, migration) : jamais d'écriture pour les
        // autres, ni setuid, et toujours lisible par le serveur. Sans droits notés : comme
        // un fichier ordinaire.
        let mode = entry.unix_mode().map_or(0o666, |m| (m & 0o755) | 0o600);
        let mut out = crate::fsutil::create_fresh_with(&target, mode).at(&target)?;
        let copied =
            std::io::copy(&mut entry.take(left.saturating_add(1)), &mut out).at(&target)?;
        if copied > left {
            return Err(too_big());
        }
        done.bytes = done.bytes.saturating_add(copied);
    }
    Ok(done)
}

/// Ouvre une archive zip.
///
/// # Errors
/// Fichier absent ou zip illisible.
pub fn open(path: &Path) -> Result<zip::ZipArchive<std::fs::File>> {
    let file = std::fs::File::open(path).at(path)?;
    zip::ZipArchive::new(file).map_err(|e| {
        Error::Invalid(trf!(
            "{} n'est pas une archive zip lisible ({e})",
            "{} is not a readable zip archive ({e})",
            path.display()
        ))
    })
}

/// Message d'erreur d'une archive sans aucune entrée retenue.
#[must_use]
pub fn nothing_to_extract() -> Error {
    Error::Invalid(
        tr!(
            "l'archive ne contient rien à restaurer",
            "the archive contains nothing to restore"
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;

    fn zip_with(dir: &Path, entries: &[(&str, &[u8])]) -> std::path::PathBuf {
        let path = dir.join("test.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, data) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    const ROOMY: Limits = Limits {
        max_bytes: 1 << 20,
        max_files: 100,
    };

    #[test]
    fn extracts_selected_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = zip_with(
            tmp.path(),
            &[
                ("world/level.dat", b"monde"),
                ("mods/a.jar", b"jar"),
                ("eula.txt", b"eula=true"),
            ],
        );
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let keep = |p: &Path| p.starts_with("world") || p == Path::new("eula.txt");
        let done = extract(&mut open(&zip).unwrap(), &dest, ROOMY, &keep).unwrap();
        assert_eq!(
            done,
            Extracted {
                files: 2,
                bytes: 14
            }
        );
        assert_eq!(
            std::fs::read(dest.join("world/level.dat")).unwrap(),
            b"monde"
        );
        assert!(!dest.join("mods").exists());
        assert_eq!(announced_size(&mut open(&zip).unwrap(), &keep).unwrap(), 14);
    }

    #[test]
    fn refuses_unsafe_paths() {
        for bad in [
            "../escape.txt",
            "/etc/passwd",
            "world/../../escape.txt",
            "./mcsm.toml",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let zip = zip_with(tmp.path(), &[("ok.txt", b"ok"), (bad, b"pirate")]);
            let dest = tmp.path().join("out");
            std::fs::create_dir(&dest).unwrap();
            let err = extract(&mut open(&zip).unwrap(), &dest, ROOMY, &|_| true);
            assert!(matches!(err, Err(Error::UnsafePath(_))), "{bad} : {err:?}");
            assert!(!tmp.path().join("escape.txt").exists());
            assert!(announced_size(&mut open(&zip).unwrap(), &|_| true).is_err());
        }
    }

    #[test]
    fn refuses_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("link.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.add_symlink("world", "/etc", SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let err = extract(&mut open(&path).unwrap(), &dest, ROOMY, &|_| true);
        assert!(matches!(err, Err(Error::UnsafePath(_))), "{err:?}");
        assert!(!dest.join("world").exists());
    }

    #[test]
    fn enforces_real_size_and_file_count() {
        let tmp = tempfile::tempdir().unwrap();
        let big = vec![0_u8; 4096];
        let zip = zip_with(tmp.path(), &[("a", &big), ("b", &big)]);
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let small = Limits {
            max_bytes: 6000,
            max_files: 100,
        };
        assert!(extract(&mut open(&zip).unwrap(), &dest, small, &|_| true).is_err());
        let few = Limits {
            max_bytes: 1 << 20,
            max_files: 1,
        };
        assert!(extract(&mut open(&zip).unwrap(), &dest, few, &|_| true).is_err());
    }

    #[test]
    fn rejects_non_zip_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("faux.zip");
        std::fs::write(&path, b"pas un zip").unwrap();
        assert!(matches!(open(&path), Err(Error::Invalid(_))));
    }
}
