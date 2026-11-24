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

/// Chemin absolu canonique et lisible.
///
/// Sous Windows, `\\?\C:\…` redevient `C:\…` : les chemins « verbatim » renvoyés par
/// `canonicalize` s'affichent mal et certains programmes, Java compris, les acceptent mal
/// comme dossier de travail.
///
/// # Errors
/// Chemin inexistant ou illisible.
pub fn canonical(path: &Path) -> Result<std::path::PathBuf> {
    let full = path.canonicalize().at(path)?;
    Ok(without_verbatim(&full))
}

/// Retire le préfixe `\\?\` d'un chemin de lecteur Windows (inchangé ailleurs).
#[must_use]
pub fn without_verbatim(path: &Path) -> std::path::PathBuf {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::VerbatimDisk(letter) => {
                let mut out = std::path::PathBuf::from(format!("{}:\\", char::from(letter)));
                out.extend(parts.filter(|c| !matches!(c, Component::RootDir)));
                out
            }
            _ => path.to_path_buf(),
        },
        _ => path.to_path_buf(),
    }
}

/// Écrit `bytes` dans `path` de façon atomique.
///
/// Fichier temporaire voisin, `fsync`, puis renommage : une coupure en cours d'écriture
/// laisse l'ancienne version intacte. `mode` fixe les droits Unix du nouveau fichier (ex. `0o600`
/// pour un fichier privé) ; sous Windows, il hérite de l'ACL (privée) du dossier.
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
    let mut out = crate::platform::private_file_options(mode)
        .write(true)
        .create_new(true)
        .open(&tmp)
        .at(&tmp)?;
    let written = out.write_all(bytes).and_then(|()| out.sync_all());
    drop(out);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).at(&tmp);
    }
    std::fs::rename(&tmp, path).at(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_atomically_with_mode() {
        let dir = std::env::temp_dir().join(format!("mcsm-fsutil-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dossier");
        let file = dir.join("a.toml");
        write_atomic(&file, b"un", 0o600).expect("écriture");
        write_atomic(&file, b"deux", 0o600).expect("réécriture");
        assert_eq!(std::fs::read_to_string(&file).expect("lecture"), "deux");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).expect("méta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(!dir.join("a.toml.mcsm-tmp").exists());
        std::fs::remove_dir_all(&dir).expect("nettoyage");
    }
}
