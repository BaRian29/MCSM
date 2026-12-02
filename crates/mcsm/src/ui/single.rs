//! Une seule fenêtre MCSM à la fois.
//!
//! La première interface ouvre un petit socket privé (`mcsm-gui.sock`, à côté du socket de
//! contrôle). Un deuxième lancement s'y connecte : la première instance réaffiche alors sa
//! fenêtre (même rangée dans la zone de notification), et le deuxième lancement s'arrête.

use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// Résultat de la tentative de devenir l'instance principale.
pub enum Claim {
    /// Première instance : écoute les demandes d'affichage.
    First(UnixListener),
    /// Une instance tourne déjà ; elle a été prévenue.
    AlreadyRunning,
    /// Socket impossible (chemin trop long, dossier en lecture seule…) : MCSM s'ouvre quand même.
    Unavailable,
}

/// Socket de présence, dérivé du socket de contrôle (`mcsm.sock` → `mcsm-gui.sock`).
pub fn presence_path(control: &Path) -> PathBuf {
    let stem = control
        .file_stem()
        .map_or_else(|| "mcsm".into(), |s| s.to_string_lossy().into_owned());
    control.with_file_name(format!("{stem}-gui.sock"))
}

/// Devient l'instance principale, ou réveille celle qui tourne déjà.
pub fn claim(path: &Path) -> Claim {
    if UnixStream::connect(path).is_ok() {
        // La connexion suffit : l'instance principale réaffiche sa fenêtre à chaque connexion.
        return Claim::AlreadyRunning;
    }
    // Socket orphelin d'une instance arrêtée brutalement (personne n'a répondu ci-dessus).
    mcsm_core::fsutil::remove_leftover(path);
    let Ok(listener) = UnixListener::bind(path) else {
        return Claim::Unavailable;
    };
    if std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).is_err() {
        return Claim::Unavailable;
    }
    Claim::First(listener)
}

/// Appelle `show` à chaque nouveau lancement de MCSM, dans un fil dédié.
pub fn listen(listener: UnixListener, show: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        listener.incoming().flatten().for_each(|_stream| show());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_launch_wakes_the_first() {
        let dir = std::env::temp_dir().join(format!("mcsm-single-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = presence_path(&dir.join("mcsm.sock"));
        assert!(path.ends_with("mcsm-gui.sock"));
        let Claim::First(listener) = claim(&path) else {
            panic!("première instance attendue");
        };
        let (tx, rx) = std::sync::mpsc::channel();
        listen(listener, move || tx.send(()).unwrap());
        assert!(matches!(claim(&path), Claim::AlreadyRunning));
        assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok());
        drop(std::fs::remove_dir_all(dir));
    }
}
