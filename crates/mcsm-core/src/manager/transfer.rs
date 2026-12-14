//! Instantanés privés et persistants des transferts entre hôtes.

use std::fs::{self, File};
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest as _, Sha256};

use super::{Manager, lock};
use crate::error::{Error, IoContext, Result};
use crate::model::ServerId;
use crate::transfer::{CHUNK_SIZE, Manifest, file_sha256, valid_sha256};
use crate::{fsutil, http, tr};

fn snapshot(dir: &Path, sha256: &str) -> Result<PathBuf> {
    if !valid_sha256(sha256) {
        return Err(Error::Invalid(
            tr!("empreinte de transfert invalide", "invalid transfer digest").into(),
        ));
    }
    Ok(dir.join(format!("{sha256}.zip")))
}

impl Manager {
    /// La clé fournie par le client n'entre jamais dans un chemin. Deux serveurs
    /// de même nom sur des disques différents ne partagent pas leurs instantanés.
    fn transfer_cache(&self, key: &str) -> Result<(ServerId, PathBuf)> {
        self.snapshot_cache(key, "migration")
    }

    /// Cache privé des instantanés d'un serveur (`<prefix>-<empreinte du dossier>`).
    pub(super) fn snapshot_cache(&self, key: &str, prefix: &str) -> Result<(ServerId, PathBuf)> {
        // Ne pas recopier la configuration et le planning à chaque morceau.
        let (id, source) = lock(&self.registry)
            .resolve(key)
            .map(|(id, entry)| (id.clone(), entry.dir.clone()))?;
        let path = source.canonicalize().at(&source)?;
        let hash = http::to_hex(&Sha256::digest(path.as_os_str().as_encoded_bytes()));
        let dir = self.paths.cache_dir.join(format!("{prefix}-{hash}"));
        match dir.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                fs::DirBuilder::new().mode(0o700).create(&dir).at(&dir)?;
            }
            metadata => {
                if !metadata.at(&dir)?.is_dir() {
                    return Err(Error::UnsafePath(dir.display().to_string()));
                }
            }
        }
        Ok((id, dir))
    }

    pub(crate) fn prepare_migration(&self, key: &str, step: &dyn Fn(&str)) -> Result<Manifest> {
        let (id, dir) = self.transfer_cache(key)?;
        // Exclusion entre préparations, même si deux hôtes utilisent le même cache.
        // Le fichier précédent reste lisible tant que le nouveau n'est pas publié.
        let turn = File::open(&dir).at(&dir)?;
        fsutil::lock_soon(&turn, std::time::Duration::from_secs(5)).at(&dir)?;
        for item in dir.read_dir().at(&dir)? {
            let path = item.at(&dir)?.path();
            if fsutil::is_temporary(&path) {
                fsutil::remove_leftover(&path);
            }
        }
        let tmp = tempfile::TempPath::try_from_path(dir.join("server.mcsm-tmp")).at(&dir)?;
        self.export_server(&id.0, &tmp, step)?;
        step(tr!(
            "Calcul de l'empreinte du serveur",
            "Hashing the server snapshot"
        ));
        publish_snapshot(&dir, tmp)
    }

    pub(crate) fn read_migration(&self, key: &str, sha256: &str, offset: u64) -> Result<String> {
        let (_, dir) = self.transfer_cache(key)?;
        read_snapshot(&dir, sha256, offset)
    }

    pub(crate) fn release_migration(&self, key: &str, sha256: &str) -> Result<()> {
        let (_, dir) = self.transfer_cache(key)?;
        release_snapshot(&dir, sha256)
    }
}

/// Publie l'archive terminée sous son empreinte. Une seule copie par serveur, y compris si
/// un client n'a pas pu libérer la précédente.
pub(super) fn publish_snapshot(dir: &Path, tmp: tempfile::TempPath) -> Result<Manifest> {
    let manifest = Manifest {
        size: tmp.metadata().at(&tmp)?.len(),
        sha256: file_sha256(&tmp)?,
    };
    let dest = snapshot(dir, &manifest.sha256)?;
    tmp.persist(&dest).map_err(|e| e.error).at(&dest)?;
    for item in dir.read_dir().at(dir)? {
        let path = item.at(dir)?.path();
        if path != dest && path.extension().is_some_and(|ext| ext == "zip") {
            fsutil::remove_leftover(&path);
        }
    }
    Ok(manifest)
}

/// Morceau d'un instantané, encodé en base64.
pub(super) fn read_snapshot(dir: &Path, sha256: &str, offset: u64) -> Result<String> {
    let path = snapshot(dir, sha256)?;
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(Error::Invalid(
            tr!(
                "instantané absent sur l'hôte, relance le transfert",
                "snapshot missing on the host, start a new transfer"
            )
            .into(),
        ));
    }
    let mut file = File::open(&path).at(&path)?;
    let remaining = file.metadata().at(&path)?.len().saturating_sub(offset);
    if remaining == 0 {
        return Err(Error::Invalid(
            tr!("position hors de l'archive", "offset outside the archive").into(),
        ));
    }
    let length = usize::try_from(remaining)
        .unwrap_or(CHUNK_SIZE)
        .min(CHUNK_SIZE);
    let mut bytes = vec![0; length];
    file.seek(SeekFrom::Start(offset)).at(&path)?;
    file.read_exact(&mut bytes).at(&path)?;
    Ok(STANDARD.encode(bytes))
}

pub(super) fn release_snapshot(dir: &Path, sha256: &str) -> Result<()> {
    let path = snapshot(dir, sha256)?;
    match fs::remove_file(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result.at(&path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{control, manager::tests::test_server};

    fn prepare(m: &Manager) -> Manifest {
        let mut reply = control::respond_value(m, r#"{"op":"prepare_migration","server":"test"}"#);
        assert_eq!(reply["ok"], true, "{reply}");
        serde_json::from_value(reply["data"].take()).unwrap()
    }

    #[test]
    fn migration_resumes_immutable_chunks_after_restart() {
        let (_root, m, dir) = test_server();
        // Données incompressibles pour dépasser de peu la taille d'un morceau.
        let mut bytes = vec![0; CHUNK_SIZE + 128];
        getrandom::fill(&mut bytes).unwrap();
        fs::write(dir.join("server.jar"), bytes).unwrap();
        let Manifest { sha256, size } = prepare(&m);
        let chunk = |m: &Manager, offset| {
            STANDARD
                .decode(m.read_migration("test", &sha256, offset).unwrap())
                .unwrap()
        };
        let mut copy = chunk(&m, 0);
        assert_eq!(copy.len(), CHUNK_SIZE);
        let paths = m.paths().clone();
        drop(m);
        fs::write(dir.join("server.jar"), b"modifie").unwrap();
        let m = Manager::load(paths).unwrap();
        let offset = u64::try_from(copy.len()).unwrap();
        copy.extend(chunk(&m, offset));
        assert_eq!(size, u64::try_from(copy.len()).unwrap());
        assert_eq!(sha256, http::to_hex(&Sha256::digest(&copy)));
        // Coupure au milieu d'un morceau, y compris au dernier octet.
        assert_eq!(chunk(&m, size.checked_sub(1).unwrap()).first(), copy.last());
        assert!(m.read_migration("test", &sha256, size).is_err());
        assert!(m.read_migration("test", &sha256, u64::MAX).is_err());
    }

    #[test]
    fn migration_replaces_only_a_complete_snapshot_and_release_is_idempotent() {
        let (_root, m, dir) = test_server();
        let first = prepare(&m).sha256;
        let jar = dir.join("server.jar");
        fs::remove_file(&jar).unwrap();
        assert!(m.prepare_migration("test", &|_| {}).is_err());
        assert!(m.read_migration("test", &first, 0).is_ok());
        fs::write(&jar, b"modifie").unwrap();
        let current = prepare(&m).sha256;
        assert_ne!(first, current);
        assert!(m.read_migration("test", &first, 0).is_err());
        m.release_migration("test", &first).unwrap();
        assert!(m.read_migration("test", &current, 0).is_ok());
        m.release_migration("test", &current).unwrap();
        m.release_migration("test", &current).unwrap();
        assert!(m.read_migration("test", &current, 0).is_err());
    }

    #[test]
    fn a_lock_held_for_a_moment_elsewhere_does_not_fail_the_preparation() {
        // Un serveur lancé par un autre fil hérite un instant des descripteurs ouverts (entre
        // `fork` et `exec`) : le verrou de préparation peut rester tenu quelques millisecondes.
        let (_root, m, _dir) = test_server();
        let (_, cache) = m.transfer_cache("test").unwrap();
        let other = File::open(&cache).unwrap();
        other.lock().unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(other);
        });
        let prepared = m.prepare_migration("test", &|_| {});
        holder.join().unwrap();
        assert!(prepared.is_ok(), "{prepared:?}");
    }

    #[test]
    fn migration_never_serves_or_releases_another_servers_files() {
        let (root, m, _) = test_server();
        let hash = prepare(&m).sha256;
        let other = root.path().join("autre");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("server.jar"), []).unwrap();
        m.import_existing(&other, None).unwrap();
        assert!(m.read_migration("autre", &hash, 0).is_err());
        m.release_migration("autre", &hash).unwrap();
        assert!(m.read_migration("test", &hash, 0).is_ok());
        let (_, cache) = m.transfer_cache("test").unwrap();
        let external = m.paths().cache_dir.join("secret.zip");
        fs::write(&external, b"secret").unwrap();
        assert!(m.read_migration("test", "../secret", 0).is_err());
        assert!(m.release_migration("test", "../secret").is_err());
        let link = "a".repeat(64);
        std::os::unix::fs::symlink(&external, snapshot(&cache, &link).unwrap()).unwrap();
        assert!(m.read_migration("test", &link, 0).is_err());
        m.release_migration("test", &link).unwrap();
        assert_eq!(fs::read(external).unwrap(), b"secret");
    }
}
