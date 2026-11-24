//! Linux (et Unix) : droits POSIX, socket Unix, `taskset`, `xdg-open`, `df`.

use std::fs::{OpenOptions, Permissions};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub use std::os::unix::net::{UnixListener, UnixStream};

use crate::topology;

/// Dossier privé (`0700`).
///
/// # Errors
/// Erreur d'E/S.
pub fn restrict_dir(path: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o700))
}

/// Fichier privé (`0600`).
///
/// # Errors
/// Erreur d'E/S.
pub fn restrict_file(path: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o600))
}

/// Options de création d'un fichier neuf avec les droits `mode`.
#[must_use]
pub fn private_file_options(mode: u32) -> OpenOptions {
    let mut options = OpenOptions::new();
    options.mode(mode);
    options
}

/// Rend un binaire téléchargé exécutable (`0755`).
///
/// # Errors
/// Erreur d'E/S.
pub fn make_executable(path: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o755))
}

/// Ouvre un dossier dans le gestionnaire de fichiers.
///
/// # Errors
/// `xdg-open` introuvable.
pub fn open_in_file_manager(path: &Path) -> std::io::Result<Child> {
    Command::new("xdg-open").arg(path).spawn()
}

pub(super) const fn hide_window(_cmd: &mut Command) {}

pub(super) fn launcher(java: &Path, cores: Option<&[u32]>) -> Command {
    cores.map_or_else(
        || Command::new(java),
        |cores| {
            let mut c = Command::new("taskset");
            c.arg("-c").arg(topology::format_cpu_list(cores)).arg(java);
            c
        },
    )
}

/// Rien à faire : `taskset` a déjà épinglé le processus au lancement.
///
/// # Errors
/// Jamais.
pub const fn pin_after_spawn(_pid: u32, _cores: Option<&[u32]>) -> Result<(), String> {
    Ok(())
}

/// Change les cœurs d'un processus en marche (tous ses threads).
///
/// # Errors
/// `taskset` absent ou refusé.
pub fn repin(pid: u32, cpus: &[u32]) -> Result<(), String> {
    let list = topology::format_cpu_list(cpus);
    let out = Command::new("taskset")
        .args(["-a", "-p", "-c", &list, &pid.to_string()])
        .output()
        .map_err(|e| format!("taskset : {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "taskset : {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Espace libre (octets) sur le système de fichiers de `path`.
#[must_use]
pub fn disk_free(path: &Path) -> Option<u64> {
    let out = Command::new("df")
        .args(["-B1", "--output=avail"])
        .arg(path)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .nth(1)?
        .trim()
        .parse()
        .ok()
}

/// Dossiers candidats contenant un JDK (`/usr/lib/jvm/*`).
#[must_use]
pub fn java_homes() -> Vec<PathBuf> {
    std::fs::read_dir("/usr/lib/jvm")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect()
}
