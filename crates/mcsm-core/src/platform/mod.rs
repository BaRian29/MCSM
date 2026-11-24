//! Tout ce qui dépend du système d'exploitation, derrière une même interface.
//!
//! - **Linux** : droits Unix (`0700`/`0600`), socket Unix, `taskset`, `xdg-open`, `df`,
//!   JVM dans `/usr/lib/jvm` ;
//! - **Windows** : les dossiers de `%APPDATA%` / `%LOCALAPPDATA%` sont déjà privés (ACL du
//!   profil), socket `AF_UNIX` (Windows 10 1803+), masque d'affinité Win32, Explorateur,
//!   JVM des éditeurs habituels sous `Program Files`, processus enfants sans fenêtre console.

use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(not(windows))]
mod unix;
#[cfg(not(windows))]
use unix as imp;

#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
use windows as imp;

pub use imp::{
    UnixListener, UnixStream, disk_free, java_homes, make_executable, open_in_file_manager,
    pin_after_spawn, private_file_options, repin, restrict_dir, restrict_file,
};

/// Système, pour les textes de l'interface et des assistants.
pub const SYSTEM_NAME: &str = if cfg!(windows) {
    "Windows"
} else {
    "CachyOS / Arch Linux"
};

/// Où MCSM cherche les JVM.
pub const JAVA_LOCATIONS: &str = if cfg!(windows) {
    "Program Files (Temurin, Oracle, Microsoft, Zulu, Corretto…), %USERPROFILE%\\.jdks et JAVA_HOME"
} else {
    "/usr/lib/jvm et JAVA_HOME"
};

/// Commande d'installation d'un JDK (`major`).
#[must_use]
pub fn java_install_hint(major: u32) -> String {
    if cfg!(windows) {
        format!("winget install EclipseAdoptium.Temurin.{major}.JDK")
    } else {
        format!("sudo pacman -S jdk{major}-openjdk")
    }
}

/// Nom d'un exécutable sur la plateforme (`java` → `java.exe` sous Windows).
#[must_use]
pub fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Binaire `java` d'un JDK (`bin/java`, `bin\java.exe`).
#[must_use]
pub fn java_in(home: &Path) -> PathBuf {
    home.join("bin").join(exe("java"))
}

/// Commande pour un programme en arrière-plan : sous Windows, sans fenêtre console (Java,
/// `jcmd`, installeurs, téléchargeur Hytale, Claude…), les flux restant redirigés.
#[must_use]
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    imp::hide_window(&mut cmd);
    cmd
}

/// Commande de lancement d'un serveur.
///
/// Sous Linux, épinglage CPU par `taskset` (qui exécute ensuite Java dans le même processus) ;
/// sous Windows, [`pin_after_spawn`] fixe le masque d'affinité juste après le démarrage.
#[must_use]
pub fn launcher(java: &Path, cores: Option<&[u32]>) -> Command {
    imp::launcher(java, cores)
}

/// Fichier d'arguments Forge / `NeoForge` adapté à la plateforme.
///
/// Sous Windows, le séparateur de classpath est `;`, d'où `win_args.txt` à côté de
/// `unix_args.txt` (l'installeur écrit les deux). Un serveur importé depuis Linux démarre ainsi
/// sans réinstallation.
#[must_use]
pub fn args_file(dir: &Path, configured: &Path) -> PathBuf {
    let sibling = configured.with_file_name(ARGS_FILE);
    let is_other = configured.file_name().is_some_and(|n| n == OTHER_ARGS_FILE);
    if is_other && dir.join(&sibling).is_file() {
        sibling
    } else {
        configured.to_path_buf()
    }
}

/// Fichier d'arguments Forge écrit pour cette plateforme.
#[cfg(not(windows))]
pub const ARGS_FILE: &str = "unix_args.txt";
#[cfg(not(windows))]
const OTHER_ARGS_FILE: &str = "win_args.txt";
/// Fichier d'arguments Forge écrit pour cette plateforme.
#[cfg(windows)]
pub const ARGS_FILE: &str = "win_args.txt";
#[cfg(windows)]
const OTHER_ARGS_FILE: &str = "unix_args.txt";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_suffix_matches_platform() {
        assert_eq!(exe("java"), format!("java{}", std::env::consts::EXE_SUFFIX));
        assert!(java_in(Path::new("jdk")).ends_with(exe("java")));
    }

    #[test]
    fn swaps_args_file_only_when_present() {
        let dir = std::env::temp_dir().join(format!("mcsm-args-{}", std::process::id()));
        let lib = dir.join("libraries/forge");
        std::fs::create_dir_all(&lib).expect("dossier");
        let other = Path::new("libraries/forge").join(OTHER_ARGS_FILE);
        // Seul l'autre fichier existe : on le garde.
        assert_eq!(args_file(&dir, &other), other);
        std::fs::write(lib.join(ARGS_FILE), "").expect("fichier");
        assert_eq!(
            args_file(&dir, &other),
            Path::new("libraries/forge").join(ARGS_FILE)
        );
        // Déjà le bon : inchangé.
        let own = Path::new("libraries/forge").join(ARGS_FILE);
        assert_eq!(args_file(&dir, &own), own);
        std::fs::remove_dir_all(&dir).expect("nettoyage");
    }
}
