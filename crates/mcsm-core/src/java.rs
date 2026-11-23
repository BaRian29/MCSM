//! Détection des JVM installées (Arch : `/usr/lib/jvm/*`).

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

/// Liste les JVM de `/usr/lib/jvm` (et `$JAVA_HOME`), triées par version.
#[must_use]
pub fn detect() -> Vec<JavaInstall> {
    let roots = std::fs::read_dir("/usr/lib/jvm")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    let java_home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
    let mut found: Vec<JavaInstall> = roots
        .chain(java_home)
        .filter(|home| !home.is_symlink())
        .filter_map(|home| {
            let bin = home.join("bin/java");
            let major = major_from_release(&home).or_else(|| major_from_dir_name(&home))?;
            bin.is_file().then(|| JavaInstall {
                major,
                label: home.file_name().map_or_else(
                    || format!("Java {major}"),
                    |n| n.to_string_lossy().into_owned(),
                ),
                path: bin,
            })
        })
        .collect();
    found.sort_by(|a, b| a.major.cmp(&b.major).then_with(|| a.path.cmp(&b.path)));
    found.dedup_by(|a, b| a.path == b.path);
    found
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
