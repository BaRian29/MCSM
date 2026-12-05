//! Écritures de fichiers sûres.

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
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
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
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
    remove_leftover(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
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
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".mcsm-tmp");
    let tmp = path.with_file_name(name);
    // Un temporaire préexistant (éventuellement un lien symbolique piégé) est supprimé, puis
    // recréé en exclusif : `create_new` (O_EXCL) ne suit jamais un lien.
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).at(&tmp),
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .at(&tmp)?;
    let written = out.write_all(bytes).and_then(|()| out.sync_all());
    drop(out);
    if let Err(e) = written {
        remove_leftover(&tmp);
        return Err(e).at(&tmp);
    }
    std::fs::rename(&tmp, path).at(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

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
