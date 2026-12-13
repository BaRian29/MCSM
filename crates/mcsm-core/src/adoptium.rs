//! Installation de Java (JDK Eclipse Temurin) depuis Adoptium, sans droits administrateur.
//!
//! Le JDK est rangé dans `<data>/java/<version>/` (ex. `~/.local/share/mcsm/java/21/`) et
//! détecté ensuite comme les JVM du système. L'archive est vérifiée avec la somme SHA-256
//! publiée par l'API d'Adoptium (lue en HTTPS) avant d'être extraite.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::error::{Error, IoContext, Result};
use crate::http::{self, Checksum};
use crate::java::{self, JavaInstall};
use crate::{tr, trf};

/// API des dernières versions publiées.
const API: &str = "https://api.adoptium.net/v3/assets/latest";

/// Les archives sont publiées sur les dépôts GitHub d'Adoptium.
const DOWNLOAD_PREFIX: &str = "https://github.com/adoptium/";

/// Versions de Java proposées (celles dont ont besoin Minecraft et Hytale).
pub const OFFERED: [u32; 4] = [8, 17, 21, 25];

/// Espace libre exigé avant d'installer : archive (~200 Mo), JDK extrait (~350 Mo) et
/// ancienne version gardée le temps du remplacement.
const MIN_FREE: u64 = 1024 * 1024 * 1024;

/// Bornes acceptées pour une demande d'installation.
const MIN_MAJOR: u32 = 8;
const MAX_MAJOR: u32 = 99;

#[derive(Debug, Deserialize)]
struct Asset {
    binary: Binary,
    release_name: String,
}

#[derive(Debug, Deserialize)]
struct Binary {
    package: Package,
}

#[derive(Debug, Deserialize)]
struct Package {
    link: String,
    checksum: String,
    name: String,
}

/// Dossier des JDK installés par MCSM.
#[must_use]
pub fn managed_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("java")
}

/// Architecture au sens d'Adoptium.
fn architecture() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x64"),
        "aarch64" => Ok("aarch64"),
        other => Err(Error::Invalid(trf!(
            "architecture {other} non prise en charge par Adoptium",
            "architecture {other} not supported by Adoptium"
        ))),
    }
}

/// Vérifie qu'une version demandée est plausible.
///
/// # Errors
/// Version hors de 8–99.
pub fn check_major(major: u32) -> Result<()> {
    if (MIN_MAJOR..=MAX_MAJOR).contains(&major) {
        Ok(())
    } else {
        Err(Error::Invalid(trf!(
            "version de Java invalide : {major}",
            "invalid Java version: {major}"
        )))
    }
}

/// Télécharge et installe (ou remplace) le JDK `major` dans `managed`.
///
/// `cache` reçoit l'archive le temps de l'installation.
///
/// # Errors
/// Version inconnue d'Adoptium, erreur réseau, somme de contrôle différente, extraction
/// impossible (`tar` absent) ou archive inattendue.
pub fn install(
    managed: &Path,
    cache: &Path,
    major: u32,
    step: &dyn Fn(&str),
) -> Result<JavaInstall> {
    check_major(major)?;
    std::fs::create_dir_all(managed).at(managed)?;
    if crate::metrics::disk_free(managed).is_some_and(|free| free < MIN_FREE) {
        return Err(Error::Invalid(
            tr!(
                "moins de 1 Gio libre : installation de Java refusée",
                "less than 1 GiB free: Java installation refused"
            )
            .into(),
        ));
    }
    step(&trf!(
        "Recherche de Java {major} chez Adoptium",
        "Looking up Java {major} on Adoptium"
    ));
    let url = format!(
        "{API}/{major}/hotspot?architecture={}&image_type=jdk&os=linux&vendor=eclipse",
        architecture()?
    );
    let assets: Vec<Asset> = http::get_json(&url)?;
    let asset = assets.into_iter().next().ok_or_else(|| {
        Error::NoVersion(trf!(
            "Adoptium ne publie pas Java {major} pour cette machine",
            "Adoptium does not publish Java {major} for this machine"
        ))
    })?;
    let package = asset.binary.package;
    if !package.link.starts_with(DOWNLOAD_PREFIX)
        || package.name.contains('/')
        || !package.name.ends_with(".tar.gz")
    {
        return Err(Error::Invalid(trf!(
            "lien de téléchargement inattendu : {}",
            "unexpected download link: {}",
            package.link
        )));
    }
    let archive = cache
        .join("java")
        .join(format!("{}-{}", std::process::id(), package.name));
    let label = asset.release_name;
    let progress = |got: u64, total: Option<u64>| {
        let done = http::human_bytes(got);
        step(&total.map_or_else(
            || {
                trf!(
                    "Téléchargement de {label}… {done}",
                    "Downloading {label}… {done}"
                )
            },
            |t| {
                let t = http::human_bytes(t);
                trf!(
                    "Téléchargement de {label}… {done} / {t}",
                    "Downloading {label}… {done} / {t}"
                )
            },
        ));
    };
    http::download(
        &package.link,
        &archive,
        Some(&Checksum::Sha256(package.checksum)),
        &progress,
    )?;
    step(&trf!("Extraction de {label}", "Extracting {label}"));
    let result = unpack(managed, &archive, major);
    crate::fsutil::remove_leftover(&archive);
    let installed = result?;
    step(&trf!("{label} installé", "{label} installed"));
    Ok(installed)
}

/// Extrait l'archive dans un dossier temporaire, vérifie le JDK, puis le met en place.
fn unpack(managed: &Path, archive: &Path, major: u32) -> Result<JavaInstall> {
    std::fs::create_dir_all(managed).at(managed)?;
    // Propres au processus : l'interface et `mcsm call` peuvent installer en même temps.
    let pid = std::process::id();
    let staging = managed.join(format!(".{major}.{pid}.tmp"));
    crate::fsutil::remove_leftover_dir(&staging);
    std::fs::create_dir_all(&staging).at(&staging)?;
    let checked = extract_tar_gz(archive, &staging).and_then(|()| jdk_home(&staging, major));
    let home = match checked {
        Ok(home) => home,
        Err(e) => {
            crate::fsutil::remove_leftover_dir(&staging);
            return Err(e);
        }
    };
    // Remplacement : l'ancienne version n'est retirée qu'une fois la nouvelle en place.
    let target = managed.join(major.to_string());
    let previous = managed.join(format!(".{major}.{pid}.old"));
    crate::fsutil::remove_leftover_dir(&previous);
    if target.exists() {
        std::fs::rename(&target, &previous).at(&target)?;
    }
    std::fs::rename(&home, &target).at(&target)?;
    crate::fsutil::remove_leftover_dir(&previous);
    crate::fsutil::remove_leftover_dir(&staging);
    let bin = target.join("bin/java");
    Ok(JavaInstall {
        major,
        label: label_for(major),
        path: bin,
    })
}

/// `tar` du système (GNU tar refuse déjà les chemins absolus et les `..`).
/// Extrait une archive `.tar.gz` avec le `tar` du système.
///
/// # Errors
/// `tar` absent ou archive refusée.
pub fn extract_tar_gz(archive: &Path, into: &Path) -> Result<()> {
    let output = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .arg("--no-same-owner")
        .output()
        .map_err(|e| {
            Error::Invalid(trf!(
                "extraction impossible (commande tar) : {e}",
                "cannot extract (tar command): {e}"
            ))
        })?;
    if output.status.success() {
        Ok(())
    } else {
        let tail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(Error::Invalid(trf!(
            "extraction de Java échouée : {tail}",
            "Java extraction failed: {tail}"
        )))
    }
}

/// Le dossier unique de l'archive (`jdk-21.0.5+11/`), qui doit contenir le bon Java.
fn jdk_home(staging: &Path, major: u32) -> Result<PathBuf> {
    let bad = || {
        Error::Invalid(
            tr!(
                "archive Java inattendue (bin/java ou version introuvable)",
                "unexpected Java archive (bin/java or version not found)"
            )
            .into(),
        )
    };
    let mut entries = std::fs::read_dir(staging)
        .at(staging)?
        .flatten()
        .map(|e| e.path());
    let home = entries.next().ok_or_else(bad)?;
    if entries.next().is_some() || home.is_symlink() || !home.join("bin/java").is_file() {
        return Err(bad());
    }
    match java::home_major(&home) {
        Some(found) if found == major => Ok(home),
        Some(_) | None => Err(bad()),
    }
}

/// Libellé d'un JDK installé par MCSM.
#[must_use]
pub fn label_for(major: u32) -> String {
    format!("Temurin {major} (MCSM)")
}
