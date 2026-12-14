//! Écritures de fichiers sûres.

use std::io::Write as _;
use std::path::{Component, Path};

use crate::error::{IoContext, Result};

/// Le chemin relatif reste-t-il dans son dossier ? Ni absolu, ni `..` (`.` est toléré).
#[must_use]
pub fn is_contained(rel: &Path) -> bool {
    rel.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Composants ordinaires d'un chemin, dans l'ordre (`.`, `..` et racine ignorés).
#[must_use]
pub fn normal_parts(rel: &Path) -> Vec<String> {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// Temporaires de MCSM : le nom aléatoire ne révèle pas si le contenu est secret.
pub(crate) fn is_temporary(path: &Path) -> bool {
    path.extension()
        .is_some_and(|x| x == "mcsm-part" || x == "mcsm-tmp")
}

/// Verrou exclusif pris dès qu'il se libère, `wait` au plus. Un processus lancé par un autre
/// fil hérite un instant des descripteurs ouverts (entre `fork` et `exec`) : un `try_lock`
/// unique échouerait alors sans que personne ne tienne vraiment le verrou.
///
/// # Errors
/// Verrou toujours tenu après `wait`, ou erreur du système.
pub(crate) fn lock_soon(file: &std::fs::File, wait: std::time::Duration) -> std::io::Result<()> {
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < wait => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Supprime un fichier temporaire ou partiel (archive téléchargée, `.part`, envoi décodé…).
///
/// Nettoyage au mieux : l'opération principale a déjà réussi ou échoué, et un reste dans le
/// cache n'en change pas l'issue. Seul le cas utile est distingué : rien à supprimer.
pub fn remove_leftover(path: &Path) {
    // Ignoré volontairement : voir ci-dessus (l'erreur éventuelle n'est pas actionnable).
    let _ = std::fs::remove_file(path);
}

/// Met de côté un fichier illisible (`config.toml` → `config.toml.broken-20261202-181500`) pour
/// repartir des valeurs par défaut sans perdre son contenu. Renvoie le nouveau chemin.
#[must_use]
pub fn quarantine(path: &Path) -> Option<std::path::PathBuf> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let stamp = crate::TimestampFormat::File.now();
    let target = path.with_file_name(format!("{name}.broken-{stamp}"));
    std::fs::rename(path, &target).ok().map(|()| target)
}

/// Supprime un dossier créé par une installation qui a échoué (voir [`remove_leftover`]).
pub fn remove_leftover_dir(path: &Path) {
    // Ignoré volontairement : l'erreur d'installation, elle, est remontée à l'appelant.
    let _ = std::fs::remove_dir_all(path);
}

/// Crée `path` comme un nouveau fichier ordinaire, sans jamais suivre un lien : un fichier ou
/// un lien symbolique déjà présent à cet endroit est d'abord supprimé (le lien, pas sa cible).
///
/// # Errors
/// Création impossible.
pub fn create_fresh(path: &Path) -> std::io::Result<std::fs::File> {
    create_fresh_with(path, 0o666)
}

/// Comme [`create_fresh`], avec les droits `mode` (réduits par le masque du processus) dès la
/// création : un fichier privé n'est jamais lisible, même un instant.
///
/// # Errors
/// Fichier impossible à créer.
pub fn create_fresh_with(path: &Path, mode: u32) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    remove_leftover(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
}

/// Écrit `bytes` dans `path` de façon atomique.
///
/// Fichier temporaire voisin, `fsync`, puis renommage : une coupure en cours d'écriture
/// laisse l'ancienne version intacte. `mode` fixe les droits du nouveau fichier (ex. `0o600` pour un fichier privé).
///
/// # Errors
/// Erreur d'écriture ou de renommage.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    // Chaque écriture possède son propre temporaire, même si deux instances enregistrent
    // le même fichier en parallèle. Il est supprimé à la sortie en cas d'erreur.
    let mut tmp = tempfile::Builder::new()
        .suffix(".mcsm-tmp")
        .permissions(std::fs::Permissions::from_mode(mode))
        .tempfile_in(path.parent().unwrap_or_else(|| Path::new(".")))
        .at(path)?;
    tmp.write_all(bytes).at(path)?;
    tmp.as_file().sync_all().at(path)?;
    tmp.persist(path).map_err(|e| e.error).at(path)?;
    Ok(())
}

/// Comme [`write_atomic`], en gardant les droits d'un fichier existant.
///
/// Un fichier rendu privé (mot de passe RCON, jeton) le reste, un script reste exécutable ;
/// jamais setuid/setgid. `new_mode` ne sert qu'à un nouveau fichier.
///
/// # Errors
/// Celles de [`write_atomic`].
pub fn write_atomic_keeping_mode(path: &Path, bytes: &[u8], new_mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = path
        .symlink_metadata()
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map_or(new_mode, |m| m.permissions().mode() & 0o777);
    write_atomic(path, bytes, mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn concurrent_writers_publish_only_complete_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for byte in 1..=4 {
                let (file, barrier) = (&file, &barrier);
                scope.spawn(move || {
                    let bytes = vec![byte; 65536];
                    barrier.wait();
                    write_atomic(file, &bytes, 0o600).unwrap();
                });
            }
        });
        let saved = std::fs::read(&file).unwrap();
        assert_eq!(saved.len(), 65536);
        assert!(saved.iter().all(|b| *b == saved[0]));
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn writes_atomically_with_mode() {
        let dir = std::env::temp_dir().join(format!("mcsm-fsutil-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dossier");
        let file = dir.join("a.toml");
        write_atomic(&file, b"un", 0o600).expect("écriture");
        write_atomic(&file, b"deux", 0o600).expect("réécriture");
        assert_eq!(std::fs::read_to_string(&file).expect("lecture"), "deux");
        let mode = std::fs::metadata(&file).expect("méta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!dir.join("a.toml.mcsm-tmp").exists());
        std::fs::remove_dir_all(&dir).expect("nettoyage");
    }
}
