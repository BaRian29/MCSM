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

/// Dossiers qui contiennent un JDK par sous-dossier, selon les distributions et les outils.
fn jdk_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = [
        "/usr/lib/jvm",   // Arch, Debian, Ubuntu, Fedora
        "/usr/lib64/jvm", // openSUSE
        "/opt",           // Gentoo (openjdk-bin), JDK installés à la main
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".sdkman/candidates/java")); // SDKMAN
        roots.push(home.join(".jdks")); // IntelliJ IDEA
    }
    roots
}

/// JDK rangés directement dans `/usr/lib64` ou `/usr/lib` (Gentoo : `openjdk-21`).
fn lib_openjdks() -> impl Iterator<Item = PathBuf> {
    ["/usr/lib64", "/usr/lib"]
        .into_iter()
        .flat_map(|dir| subdirs(Path::new(dir)))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("openjdk"))
        })
}

/// Dossier du JDK du `java` trouvé dans le `PATH` (NixOS : `/run/current-system/sw/bin/java`
/// → `/nix/store/…-openjdk-21…/lib/openjdk`), liens symboliques résolus.
fn path_java_home() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let bin = std::env::split_paths(&path)
        .map(|dir| dir.join("java"))
        .find(|candidate| candidate.is_file())?
        .canonicalize()
        .ok()?;
    // …/bin/java → …
    bin.parent()?.parent().map(Path::to_path_buf)
}

/// Liste les JVM du système (`/usr/lib/jvm`, `/usr/lib64/jvm`, `/opt`, SDKMAN, `$JAVA_HOME`, `PATH`…)
/// et celles installées par MCSM dans `managed` (un dossier par version, ex. `21/`), triées
/// par version.
#[must_use]
pub fn detect(managed: &Path) -> Vec<JavaInstall> {
    let java_home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
    let system = jdk_roots()
        .into_iter()
        .flat_map(|root| subdirs(&root).collect::<Vec<_>>())
        .chain(lib_openjdks())
        .chain(java_home)
        .chain(path_java_home())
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
    // Un même JDK vu par deux chemins (`/usr/lib64` lien vers `/usr/lib` sur Arch) : gardé une fois.
    let mut seen = std::collections::HashSet::new();
    let mut found: Vec<JavaInstall> = system
        .chain(mcsm)
        .filter(|j| seen.insert(j.path.canonicalize().unwrap_or_else(|_| j.path.clone())))
        .collect();
    found.sort_by(|a, b| a.major.cmp(&b.major).then_with(|| a.path.cmp(&b.path)));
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
