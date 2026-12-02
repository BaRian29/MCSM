//! `PaperMC` via l'API Fill v3.

use crate::trf;
use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::http::{self, Checksum};

const API: &str = "https://fill.papermc.io/v3/projects/paper";

#[derive(Debug, Deserialize)]
struct Project {
    versions: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct Build {
    id: u32,
    channel: String,
    downloads: BTreeMap<String, Download>,
}

#[derive(Debug, Deserialize)]
struct Download {
    url: String,
    checksums: Checksums,
}

#[derive(Debug, Deserialize)]
struct Checksums {
    sha256: String,
}

/// Versions de Minecraft supportées par Paper (récentes d'abord, au mieux).
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn versions() -> Result<Vec<String>> {
    let project: Project = http::get_json(API)?;
    let mut all: Vec<String> = project.versions.into_values().flatten().collect();
    all.sort_by(|a, b| crate::install::compare_versions(b, a));
    Ok(all)
}

/// Télécharge le dernier build stable (sinon le plus récent) et renvoie son numéro.
///
/// # Errors
/// Aucun build, erreur réseau ou checksum.
pub fn download_latest(mc: &str, dest: &Path, progress: &dyn Fn(u64, Option<u64>)) -> Result<u32> {
    let builds: Vec<Build> = http::get_json(&format!("{API}/versions/{mc}/builds"))?;
    let build = builds
        .iter()
        .find(|b| b.channel.eq_ignore_ascii_case("stable"))
        .or_else(|| builds.first())
        .ok_or_else(|| {
            Error::NoVersion(trf!(
                "aucun build Paper pour {mc}",
                "no Paper build for {mc}"
            ))
        })?;
    let dl = build.downloads.get("server:default").ok_or_else(|| {
        Error::NoVersion(trf!(
            "build Paper {} sans jar serveur",
            "Paper build {} without a server jar",
            build.id
        ))
    })?;
    http::download(
        &dl.url,
        dest,
        Some(&Checksum::Sha256(dl.checksums.sha256.clone())),
        progress,
    )?;
    Ok(build.id)
}
