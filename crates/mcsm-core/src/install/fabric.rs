//! Fabric via meta.fabricmc.net (lanceur serveur autonome).

use crate::{tr, trf};
use std::path::Path;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::http;

const META: &str = "https://meta.fabricmc.net/v2/versions";

#[derive(Debug, Deserialize)]
struct GameVersion {
    version: String,
    stable: bool,
}

#[derive(Debug, Deserialize)]
struct LoaderEntry {
    loader: Versioned,
}

#[derive(Debug, Deserialize)]
struct Versioned {
    version: String,
    stable: bool,
}

/// Versions de Minecraft supportées par Fabric.
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn game_versions(include_unstable: bool) -> Result<Vec<String>> {
    let list: Vec<GameVersion> = http::get_json(&format!("{META}/game"))?;
    Ok(list
        .into_iter()
        .filter(|v| include_unstable || v.stable)
        .map(|v| v.version)
        .collect())
}

/// Versions du chargeur Fabric pour une version de Minecraft (récentes d'abord).
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn loader_versions(mc: &str) -> Result<Vec<String>> {
    let list: Vec<LoaderEntry> = http::get_json(&format!("{META}/loader/{mc}"))?;
    Ok(list.into_iter().map(|e| e.loader.version).collect())
}

/// Télécharge le lanceur serveur Fabric. Renvoie la version du chargeur utilisée.
///
/// # Errors
/// Version introuvable, erreur réseau.
pub fn download_launcher(
    mc: &str,
    loader: Option<&str>,
    dest: &Path,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<String> {
    let loader = if let Some(l) = loader {
        l.to_owned()
    } else {
        let list: Vec<LoaderEntry> = http::get_json(&format!("{META}/loader/{mc}"))?;
        list.iter()
            .find(|e| e.loader.stable)
            .or_else(|| list.first())
            .map(|e| e.loader.version.clone())
            .ok_or_else(|| {
                Error::NoVersion(trf!(
                    "Fabric ne supporte pas {mc}",
                    "Fabric does not support {mc}"
                ))
            })?
    };
    let installers: Vec<Versioned> = http::get_json(&format!("{META}/installer"))?;
    let installer = installers
        .iter()
        .find(|i| i.stable)
        .or_else(|| installers.first())
        .ok_or_else(|| {
            Error::NoVersion(tr!("aucun installeur Fabric", "no Fabric installer").into())
        })?;
    let url = format!(
        "{META}/loader/{mc}/{loader}/{}/server/jar",
        installer.version
    );
    http::download(&url, dest, None, progress)?;
    Ok(loader)
}
