//! Manifeste officiel Mojang (versions, jar serveur vanilla, Java requis).

use crate::trf;
use std::path::Path;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::http::{self, Checksum};

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Debug, Deserialize)]
struct Manifest {
    versions: Vec<ManifestEntry>,
}

#[derive(Debug, Deserialize)]
struct ManifestEntry {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    url: String,
}

#[derive(Debug, Deserialize)]
struct VersionDetail {
    downloads: Downloads,
    #[serde(rename = "javaVersion")]
    java_version: Option<JavaVersion>,
}

#[derive(Debug, Deserialize)]
struct Downloads {
    server: Option<Artifact>,
}

#[derive(Debug, Deserialize)]
struct Artifact {
    url: String,
    sha1: String,
}

#[derive(Debug, Deserialize)]
struct JavaVersion {
    #[serde(rename = "majorVersion")]
    major_version: u32,
}

/// Informations utiles pour une version de Minecraft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McVersion {
    pub id: String,
    pub java_major: u32,
    server: Option<(String, String)>,
}

/// Versions publiées, de la plus récente à la plus ancienne.
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn versions(include_snapshots: bool) -> Result<Vec<String>> {
    let manifest: Manifest = http::get_json(MANIFEST)?;
    Ok(manifest
        .versions
        .into_iter()
        .filter(|v| include_snapshots || v.kind == "release")
        .map(|v| v.id)
        .collect())
}

/// Détails d'une version (Java requis, jar serveur).
///
/// # Errors
/// Version inconnue, erreur réseau ou JSON.
pub fn version(id: &str) -> Result<McVersion> {
    let manifest: Manifest = http::get_json(MANIFEST)?;
    let entry = manifest
        .versions
        .into_iter()
        .find(|v| v.id == id)
        .ok_or_else(|| {
            Error::NoVersion(trf!(
                "Minecraft {id} n'existe pas",
                "Minecraft {id} does not exist"
            ))
        })?;
    let detail: VersionDetail = http::get_json(&entry.url)?;
    Ok(McVersion {
        id: entry.id,
        // Les très vieilles versions n'indiquent rien : Java 8.
        java_major: detail.java_version.map_or(8, |j| j.major_version),
        server: detail.downloads.server.map(|a| (a.url, a.sha1)),
    })
}

/// Télécharge le `server.jar` vanilla.
///
/// # Errors
/// Pas de jar serveur pour cette version, erreur réseau ou checksum.
pub fn download_server(
    version: &McVersion,
    dest: &Path,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<()> {
    let (url, sha1) = version.server.as_ref().ok_or_else(|| {
        Error::NoVersion(trf!(
            "pas de jar serveur pour {}",
            "no server jar for {}",
            version.id
        ))
    })?;
    http::download(url, dest, Some(&Checksum::Sha1(sha1.clone())), progress)
}
