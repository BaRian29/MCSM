//! Une copie par mod mis à jour, hors du dossier parcouru par le chargeur.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};
use tempfile::NamedTempFile;

use crate::error::{Error, IoContext, Result};
use crate::fsutil::remove_leftover;
use crate::http::to_hex;
use crate::mod_updates::{copy_and_hash, stale};
use crate::tr;

/// Vérifie au moment du renommage qu'une autre opération n'a pas remplacé le fichier
/// pendant le téléchargement ou la copie, effectués sans verrou.
pub(super) struct Snapshot {
    pub path: PathBuf,
    stamp: Stamp,
}

/// Ce qui identifie l'état d'un fichier sans le relire. La taille et `mtime` complètent
/// `ctime` : avec une horloge grossière, une réécriture sur place peut garder le même `ctime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl Stamp {
    fn of(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }
}

impl Snapshot {
    pub fn open(dir: &Path, name: &str) -> Result<Self> {
        let (on, off) = super::Manager::content_file(dir, name)?;
        let path = match (on.try_exists().at(&on)?, off.try_exists().at(&off)?) {
            (true, false) => on,
            (false, true) => off,
            _ => return Err(stale()),
        };
        let meta = path.symlink_metadata().at(&path)?;
        if !meta.is_file() {
            return Err(Error::UnsafePath(name.to_owned()));
        }
        Ok(Self {
            path,
            stamp: Stamp::of(&meta),
        })
    }

    pub fn verify(&self) -> Result<()> {
        let now = self.path.symlink_metadata().at(&self.path)?;
        if Stamp::of(&now) != self.stamp {
            return Err(stale());
        }
        Ok(())
    }
}

/// Le nom sur disque reste borné, même si le nom du mod atteint déjà la limite du système.
fn key(file: &str) -> String {
    to_hex(&Sha256::digest(file))
}

/// La copie est liée aux deux empreintes. Une mise à jour manuelle ou une copie
/// endommagée ne doivent pas conduire à restaurer le mauvais fichier.
fn backup_name(file: &str, previous: &str, current: &str) -> String {
    let pair = Sha256::new()
        .chain_update(previous)
        .chain_update(current)
        .finalize();
    format!("{}-{}.jar", key(file), to_hex(&pair))
}

/// Un seul parcours pour afficher les retours possibles, sans relire tous les JAR.
pub(super) struct History {
    dir: PathBuf,
    paths: HashMap<String, Vec<PathBuf>>,
}

impl History {
    pub fn load(root: &Path, server: &Path) -> Self {
        // Deux dossiers de serveurs distincts peuvent recevoir le même identifiant
        // après un retrait puis un import. Ils ne partagent pas leurs copies.
        let dir = root.join(to_hex(&Sha256::digest(
            server.as_os_str().as_encoded_bytes(),
        )));
        let mut paths: HashMap<String, Vec<PathBuf>> = HashMap::new();
        if root.is_symlink() || dir.is_symlink() {
            return Self { dir, paths };
        }
        let is_hash = |s: &str| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit());
        for item in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = item.file_name();
            if let Some((id, pair)) = name
                .to_str()
                .and_then(|s| {
                    s.strip_suffix(".jar")
                        .or_else(|| s.strip_suffix(".jar.inactive"))
                })
                .and_then(|s| s.split_once('-'))
                && is_hash(id)
                && is_hash(pair)
                && item.file_type().is_ok_and(|t| t.is_file())
            {
                paths.entry(id.to_owned()).or_default().push(item.path());
            }
        }
        Self { dir, paths }
    }

    pub fn available(&self, file: &str) -> bool {
        !self.paths.is_empty()
            && self.paths.get(&key(file)).is_some_and(|paths| {
                paths
                    .iter()
                    .any(|path| path.extension().is_some_and(|ext| ext == "jar"))
            })
    }

    /// Une restauration complète peut remplacer le mod par une autre version.
    /// Vérifier seulement les JAR avec une copie, une fois à la restauration.
    /// Conserver les copies inactives pour pouvoir annuler la restauration.
    pub fn reconcile(&self, directory: &Path) -> Result<()> {
        if self.paths.is_empty() || !directory.try_exists().at(directory)? {
            return Ok(());
        }
        if !directory.symlink_metadata().at(directory)?.is_dir() {
            return Err(Error::UnsafePath(directory.display().to_string()));
        }
        for item in fs::read_dir(directory).at(directory)? {
            let item = item.at(directory)?;
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            let file = name.strip_suffix(".disabled").unwrap_or(&name);
            let Some(paths) = self.paths.get(&key(file)) else {
                continue;
            };
            let current = copy_and_hash(&item.path(), &mut std::io::sink())?;
            for path in paths {
                let old = copy_and_hash(path, &mut std::io::sink())?;
                let expected = self.dir.join(backup_name(file, &old, &current));
                let target = if path.extension().is_some_and(|ext| ext == "jar") {
                    if *path == expected {
                        continue;
                    }
                    path.with_extension("jar.inactive")
                } else if path.with_extension("") == expected {
                    expected
                } else {
                    continue;
                };
                if !target.try_exists().at(&target)? {
                    fs::rename(path, &target).at(path)?;
                }
            }
        }
        Ok(())
    }

    pub fn forget(&self, file: &str) {
        for path in self.paths.get(&key(file)).into_iter().flatten() {
            remove_leftover(path);
        }
    }

    pub fn purge(self) {
        // Seuls nos JAR sont retirés. Un dossier contenant autre chose reste en place.
        for path in self.paths.into_values().flatten() {
            remove_leftover(&path);
        }
        let _ = fs::remove_dir(&self.dir);
    }

    pub fn save(&self, current: &Path, expected: &str) -> Result<NamedTempFile> {
        if self.dir.is_symlink() || self.dir.parent().is_some_and(Path::is_symlink) {
            return Err(Error::UnsafePath(self.dir.display().to_string()));
        }
        fs::create_dir_all(&self.dir).at(&self.dir)?;
        let mut temp = NamedTempFile::new_in(&self.dir).at(&self.dir)?;
        let hash = copy_and_hash(current, temp.as_file_mut())?;
        if hash != expected {
            return Err(stale());
        }
        temp.as_file().sync_all().at(&self.dir)?;
        Ok(temp)
    }

    pub fn publish(
        &self,
        file: &str,
        old: &str,
        new: &str,
        saved: NamedTempFile,
        download: &Path,
        target: &Path,
    ) -> Result<()> {
        let copy = self.dir.join(backup_name(file, old, new));
        saved.persist(&copy).map_err(|e| e.error).at(&copy)?;
        if let Err(e) = fs::rename(download, target).at(target) {
            remove_leftover(&copy);
            return Err(e);
        }
        for path in self
            .paths
            .get(&key(file))
            .into_iter()
            .flatten()
            .filter(|p| **p != copy)
        {
            remove_leftover(path);
        }
        Ok(())
    }

    pub fn recover(&self, file: &str, source: &Path, directory: &Path) -> Result<NamedTempFile> {
        let current = copy_and_hash(source, &mut std::io::sink())?;
        for path in self.paths.get(&key(file)).into_iter().flatten() {
            let mut temp = tempfile::Builder::new()
                .suffix(".mcsm-tmp")
                .tempfile_in(directory)
                .at(directory)?;
            let old = copy_and_hash(path, temp.as_file_mut())?;
            if self.dir.join(backup_name(file, &old, &current)) == *path {
                temp.as_file().sync_all().at(directory)?;
                return Ok(temp);
            }
        }
        Err(Error::Invalid(
            tr!(
                "Copie introuvable, endommagée ou ne correspondant plus à ce fichier",
                "Previous file missing, damaged or no longer matching this file"
            )
            .into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rewrite_within_the_same_clock_tick_is_still_detected() {
        // Horloge grossière (machines de CI, certains systèmes de fichiers) : la réécriture
        // sur place garde le même `ctime`. Seul ce qui reste observable doit suffire.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.jar");
        fs::write(&path, b"one").unwrap();
        let before = Stamp::of(&path.symlink_metadata().unwrap());
        fs::write(&path, b"manual").unwrap();
        let mut after = Stamp::of(&path.symlink_metadata().unwrap());
        after.ctime = before.ctime;
        after.ctime_nsec = before.ctime_nsec;
        assert_ne!(after, before);
    }
}
