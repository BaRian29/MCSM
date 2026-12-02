//! Détection des JVM installées : celles du système (`/usr/lib/jvm/*`, `$JAVA_HOME`) et celles
//! que MCSM a téléchargées chez Adoptium ([`crate::adoptium`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Une installation Java trouvée sur la machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaInstall {
    pub major: u32,
    pub path: PathBuf,
    pub label: String,
}

/// Extrait la version majeure d'une chaîne du type `"21.0.2"`, `"1.8.0_412"` ou `"17"`.
#[must_use]
pub fn parse_major(version: &str) -> Option<u32> {
    let mut parts = version.trim().trim_matches('"').split(['.', '_', '+', '-']);
    match parts.next()?.parse::<u32>().ok()? {
        1 => parts.next()?.parse().ok(),
        major => Some(major),
    }
}

/// Lit `JAVA_VERSION="…"` dans le fichier `release` d'un JDK.
fn major_from_release(home: &Path) -> Option<u32> {
    std::fs::read_to_string(home.join("release"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="))
        .and_then(parse_major)
}

/// Devine la version depuis un nom de dossier `java-21-openjdk`.
fn major_from_dir_name(home: &Path) -> Option<u32> {
    home.file_name()?
        .to_str()?
        .split('-')
        .find_map(|part| part.parse().ok())
}

/// Version majeure du JDK installé dans `home` (fichier `release`, sinon nom du dossier).
#[must_use]
pub fn home_major(home: &Path) -> Option<u32> {
    major_from_release(home).or_else(|| major_from_dir_name(home))
}

fn subdirs(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
}

/// Liste les JVM du système (`/usr/lib/jvm`, `$JAVA_HOME`) et celles installées par MCSM dans
/// `managed` (un dossier par version, ex. `21/`), triées par version.
#[must_use]
pub fn detect(managed: &Path) -> Vec<JavaInstall> {
    let java_home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
    let system = subdirs(Path::new("/usr/lib/jvm"))
        .chain(java_home)
        .filter(|home| !home.is_symlink())
        .filter_map(|home| {
            let bin = home.join("bin/java");
            let major = home_major(&home)?;
            bin.is_file().then(|| JavaInstall {
                major,
                label: home.file_name().map_or_else(
                    || format!("Java {major}"),
                    |n| n.to_string_lossy().into_owned(),
                ),
                path: bin,
            })
        });
    // Dossiers temporaires d'une installation en cours (`.21.tmp`) ignorés.
    let mcsm = subdirs(managed)
        .filter(|home| !home.is_symlink())
        .filter(|home| {
            home.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !n.starts_with('.'))
        })
        .filter_map(|home| {
            let bin = home.join("bin/java");
            let major = major_from_release(&home)?;
            bin.is_file().then(|| JavaInstall {
                major,
                label: crate::adoptium::label_for(major),
                path: bin,
            })
        });
    let mut found: Vec<JavaInstall> = system.chain(mcsm).collect();
    found.sort_by(|a, b| a.major.cmp(&b.major).then_with(|| a.path.cmp(&b.path)));
    found.dedup_by(|a, b| a.path == b.path);
    found
}

/// La JVM de la version exacte, s'il y en a une.
#[must_use]
pub fn pick_exact(installs: &[JavaInstall], required: u32) -> Option<&JavaInstall> {
    installs.iter().find(|j| j.major == required)
}

/// Choisit la meilleure JVM : la version exacte, sinon la plus petite version supérieure.
#[must_use]
pub fn pick(installs: &[JavaInstall], required: u32) -> Option<&JavaInstall> {
    installs.iter().find(|j| j.major == required).or_else(|| {
        installs
            .iter()
            .filter(|j| j.major > required)
            .min_by_key(|j| j.major)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_java_versions() {
        assert_eq!(parse_major("21.0.2"), Some(21));
        assert_eq!(parse_major("\"1.8.0_412\""), Some(8));
        assert_eq!(parse_major("17"), Some(17));
        assert_eq!(parse_major("25-ea"), Some(25));
        assert_eq!(parse_major("abc"), None);
    }

    #[test]
    fn picks_exact_then_next() {
        let mk = |major| JavaInstall {
            major,
            path: PathBuf::from(format!("/j{major}")),
            label: String::new(),
        };
        let list = [mk(8), mk(17), mk(25)];
        assert_eq!(pick(&list, 17).map(|j| j.major), Some(17));
        assert_eq!(pick(&list, 21).map(|j| j.major), Some(25));
        assert_eq!(pick(&list, 26).map(|j| j.major), None);
    }
}
