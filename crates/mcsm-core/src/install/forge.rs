//! Forge et `NeoForge` : téléchargement et exécution de l'installeur officiel.

use crate::{tr, trf};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::error::{Error, IoContext, Result};
use crate::http;
use crate::model::Launch;

const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
const FORGE_PROMOS: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const NEO_MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
const NEO_VERSIONS: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";

/// Les deux chargeurs gérés ici.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Forge,
    NeoForge,
}

#[derive(Debug, Deserialize)]
struct Promotions {
    promos: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct NeoVersions {
    versions: Vec<String>,
}

/// Version de Minecraft ciblée par une version `NeoForge`.
/// `21.1.77` → `1.21.1`, `21.0.3` → `1.21`, `26.1.0.4` → `26.1`, `26.1.2.0` → `26.1.2`.
#[must_use]
pub fn neoforge_mc(version: &str) -> Option<String> {
    let mut parts = version.split(['.', '-']);
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    if major < 25 {
        Some(if minor == 0 {
            format!("1.{major}")
        } else {
            format!("1.{major}.{minor}")
        })
    } else {
        let patch: u32 = parts.next()?.parse().ok()?;
        Some(if patch == 0 {
            format!("{major}.{minor}")
        } else {
            format!("{major}.{minor}.{patch}")
        })
    }
}

/// Extrait les `<version>` d'un `maven-metadata.xml`.
fn maven_versions(xml: &str) -> Vec<String> {
    xml.split("<version>")
        .skip(1)
        .filter_map(|chunk| {
            chunk
                .split_once("</version>")
                .map(|(v, _)| v.trim().to_owned())
        })
        .collect()
}

/// Versions du chargeur pour une version de Minecraft (récentes d'abord).
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn loader_versions(kind: Kind, mc: &str) -> Result<Vec<String>> {
    match kind {
        Kind::Forge => {
            let xml = http::get_text(&format!("{FORGE_MAVEN}/maven-metadata.xml"))?;
            let prefix = format!("{mc}-");
            Ok(maven_versions(&xml)
                .into_iter()
                .rev()
                .filter_map(|v| v.strip_prefix(&prefix).map(str::to_owned))
                .collect())
        }
        Kind::NeoForge => {
            let list: NeoVersions = http::get_json(NEO_VERSIONS)?;
            Ok(list
                .versions
                .into_iter()
                .rev()
                .filter(|v| neoforge_mc(v).as_deref() == Some(mc))
                .collect())
        }
    }
}

/// Versions de Minecraft supportées (récentes d'abord).
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn game_versions(kind: Kind) -> Result<Vec<String>> {
    let mut list: Vec<String> = match kind {
        Kind::Forge => {
            let promos: Promotions = http::get_json(FORGE_PROMOS)?;
            promos
                .promos
                .keys()
                .filter_map(|k| k.rsplit_once('-').map(|(mc, _)| mc.to_owned()))
                .collect()
        }
        Kind::NeoForge => {
            let list: NeoVersions = http::get_json(NEO_VERSIONS)?;
            list.versions
                .iter()
                .filter_map(|v| neoforge_mc(v))
                .collect()
        }
    };
    list.sort_by(|a, b| crate::install::compare_versions(b, a));
    list.dedup();
    Ok(list)
}

/// Version publiée sur Maven pour une version recommandée : les vieux Forge y ajoutent celle
/// de Minecraft (`10.13.4.1614` est publié sous `10.13.4.1614-1.7.10`).
fn published_version(promo: &str, published: &[String]) -> String {
    published
        .iter()
        .find(|v| *v == promo)
        .or_else(|| {
            published.iter().find(|v| {
                v.strip_prefix(promo)
                    .is_some_and(|rest| rest.starts_with('-'))
            })
        })
        .map_or_else(|| promo.to_owned(), Clone::clone)
}

/// Version recommandée (Forge) ou la plus récente stable (`NeoForge`).
fn default_version(kind: Kind, mc: &str) -> Result<String> {
    match kind {
        Kind::Forge => {
            let promos: Promotions = http::get_json(FORGE_PROMOS)?;
            let promo = promos
                .promos
                .get(&format!("{mc}-recommended"))
                .or_else(|| promos.promos.get(&format!("{mc}-latest")))
                .cloned()
                .ok_or_else(|| {
                    Error::NoVersion(trf!(
                        "Forge ne supporte pas {mc}",
                        "Forge does not support {mc}"
                    ))
                })?;
            Ok(published_version(&promo, &loader_versions(kind, mc)?))
        }
        Kind::NeoForge => {
            let list = loader_versions(kind, mc)?;
            list.iter()
                .find(|v| !v.contains("beta") && !v.contains("alpha"))
                .or_else(|| list.first())
                .cloned()
                .ok_or_else(|| {
                    Error::NoVersion(trf!(
                        "NeoForge ne supporte pas {mc}",
                        "NeoForge does not support {mc}"
                    ))
                })
        }
    }
}

/// Télécharge et lance l'installeur dans `dir`. Renvoie (version du chargeur, lancement).
///
/// # Errors
/// Version introuvable, erreur réseau, échec de l'installeur.
pub fn install(
    kind: Kind,
    mc: &str,
    version: Option<&str>,
    java: &Path,
    dir: &Path,
    step: &dyn Fn(&str),
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<(String, Launch)> {
    let version = match version {
        Some(v) => v.to_owned(),
        None => default_version(kind, mc)?,
    };
    let url = match kind {
        Kind::Forge => format!("{FORGE_MAVEN}/{mc}-{version}/forge-{mc}-{version}-installer.jar"),
        Kind::NeoForge => format!("{NEO_MAVEN}/{version}/neoforge-{version}-installer.jar"),
    };
    let installer = dir.join("installer.jar");
    step(tr!(
        "Téléchargement de l'installeur",
        "Downloading the installer"
    ));
    http::download(&url, &installer, None, progress)?;
    step(tr!(
        "Exécution de l'installeur (peut prendre quelques minutes)",
        "Running the installer (may take a few minutes)"
    ));
    let output = Command::new(java)
        .arg("-jar")
        .arg(&installer)
        .arg("--installServer")
        .current_dir(dir)
        .output()
        .at(java)?;
    crate::fsutil::remove_leftover(&installer);
    crate::fsutil::remove_leftover(&dir.join("installer.jar.log"));
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = text.lines().collect();
        let skip = lines.len().saturating_sub(15);
        return Err(Error::Installer {
            code: output.status.code(),
            tail: lines.into_iter().skip(skip).collect::<Vec<_>>().join("\n"),
        });
    }
    let launch = find_launch(dir)?;
    Ok((version, launch))
}

/// Trouve `unix_args.txt` (Forge ≥ 1.17) ou à défaut le jar Forge à la racine.
///
/// # Errors
/// Rien de lançable trouvé.
pub fn find_launch(dir: &Path) -> Result<Launch> {
    if let Some(args) = find_file(&dir.join("libraries"), "unix_args.txt", 8) {
        let rel = args
            .strip_prefix(dir)
            .map_or_else(|_| args.clone(), Path::to_path_buf);
        return Ok(Launch::ArgsFile { args_file: rel });
    }
    std::fs::read_dir(dir)
        .at(dir)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|name| {
            let lower = name.to_ascii_lowercase();
            (lower.starts_with("forge-") || lower.starts_with("neoforge-"))
                && Path::new(&lower).extension().is_some_and(|x| x == "jar")
                && !lower.contains("installer")
        })
        .map(|jar| Launch::Jar {
            jar: PathBuf::from(jar),
        })
        .ok_or_else(|| {
            Error::Invalid(
                tr!(
                    "installation terminée mais aucun lanceur trouvé",
                    "installation finished but no launcher found"
                )
                .into(),
            )
        })
}

fn find_file(dir: &Path, name: &str, depth: u8) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries
        .iter()
        .find(|p| p.is_file() && p.file_name().is_some_and(|n| n == name))
        .cloned()
        .or_else(|| {
            let next = depth.checked_sub(1)?;
            entries
                .iter()
                .filter(|p| p.is_dir())
                .find_map(|p| find_file(p, name, next))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_neoforge_versions() {
        assert_eq!(neoforge_mc("21.1.77").as_deref(), Some("1.21.1"));
        assert_eq!(neoforge_mc("21.0.3-beta").as_deref(), Some("1.21"));
        assert_eq!(neoforge_mc("20.4.237").as_deref(), Some("1.20.4"));
        assert_eq!(neoforge_mc("26.1.0.4").as_deref(), Some("26.1"));
        assert_eq!(neoforge_mc("26.1.2.0-beta").as_deref(), Some("26.1.2"));
        assert_eq!(neoforge_mc("garbage"), None);
    }

    #[test]
    fn reads_maven_metadata() {
        let xml =
            "<versions><version>1.20.1-47.3.0</version><version>1.21.1-52.0.1</version></versions>";
        assert_eq!(maven_versions(xml), ["1.20.1-47.3.0", "1.21.1-52.0.1"]);
    }

    #[test]
    fn an_old_recommended_forge_uses_its_published_name() {
        let list = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let old = list(&["10.13.4.1614-1.7.10", "10.13.4.1558-1.7.10"]);
        assert_eq!(
            published_version("10.13.4.1614", &old),
            "10.13.4.1614-1.7.10"
        );
        let recent = list(&["47.4.10", "47.4.1"]);
        assert_eq!(published_version("47.4.1", &recent), "47.4.1");
        assert_eq!(published_version("47.4.2", &recent), "47.4.2");
    }
}
