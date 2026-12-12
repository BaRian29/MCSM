//! Client Modrinth : recherche et installation de mods/plugins (avec dépendances) et de modpacks.

use crate::trf;
use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::http::{self, Checksum, urlencode};
use crate::mod_updates::already_installed;

pub(crate) const API: &str = "https://api.modrinth.com/v2";

/// Résultat de recherche.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub downloads: u64,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub server_side: String,
    #[serde(default)]
    pub categories: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    hits: Vec<Hit>,
}

/// Une version publiée d'un projet.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Version {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub version_number: String,
    #[serde(default)]
    pub date_published: String,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub version_type: String,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
    pub files: Vec<VersionFile>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

/// Fichier d'une version.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VersionFile {
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub size: Option<u64>,
    pub hashes: Hashes,
}

/// Empreintes d'un fichier.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Hashes {
    pub sha1: String,
    #[serde(default)]
    pub sha512: Option<String>,
}

impl Hashes {
    /// Empreinte la plus forte disponible (SHA-512 si fournie).
    #[must_use]
    pub fn best(&self) -> Checksum {
        self.sha512
            .clone()
            .map_or_else(|| Checksum::Sha1(self.sha1.clone()), Checksum::Sha512)
    }
}

/// Domaines autorisés pour les fichiers d'un modpack (liste de la spécification Modrinth).
const PACK_HOSTS: [&str; 4] = [
    "cdn.modrinth.com",
    "github.com",
    "raw.githubusercontent.com",
    "gitlab.com",
];

/// URL de téléchargement acceptable : `https://` vers un domaine autorisé.
///
/// Un modpack (fichier envoyé, ou projet tiers) ne doit pas pouvoir faire télécharger
/// l'hôte depuis n'importe où, par exemple une adresse de son réseau local.
#[must_use]
pub fn allowed_download(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .is_some_and(|host| PACK_HOSTS.contains(&host.to_ascii_lowercase().as_str()))
}

/// Dépendance d'une version.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Dependency {
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub dependency_type: String,
}

impl Version {
    /// Fichier principal (ou le premier).
    #[must_use]
    pub fn primary_file(&self) -> Option<&VersionFile> {
        self.files
            .iter()
            .find(|f| f.primary)
            .or_else(|| self.files.first())
    }
}

fn json_list(items: &[&str]) -> String {
    let quoted: Vec<String> = items.iter().map(|i| format!("\"{i}\"")).collect();
    format!("[{}]", quoted.join(","))
}

/// Recherche des projets côté serveur.
/// `project_type` : `mod`, `plugin` ou `modpack`. `loaders` vide = pas de filtre.
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn search(
    query: &str,
    project_type: &str,
    loaders: &[&str],
    mc: Option<&str>,
    limit: u8,
) -> Result<Vec<Hit>> {
    let mut facets = vec![
        format!("[\"project_type:{project_type}\"]"),
        "[\"server_side:required\",\"server_side:optional\"]".to_owned(),
    ];
    if !loaders.is_empty() {
        let cats: Vec<String> = loaders.iter().map(|l| format!("categories:{l}")).collect();
        facets.push(json_list(
            &cats.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
    }
    if let Some(mc) = mc {
        facets.push(format!("[\"versions:{mc}\"]"));
    }
    let facets = format!("[{}]", facets.join(","));
    let url = format!(
        "{API}/search?query={}&limit={limit}&index=relevance&facets={}",
        urlencode(query),
        urlencode(&facets)
    );
    Ok(http::get_json::<SearchResponse>(&url)?.hits)
}

/// Versions d'un projet compatibles avec ces chargeurs / cette version de jeu (récentes d'abord).
///
/// # Errors
/// Erreur réseau ou JSON.
pub fn versions(project: &str, loaders: &[&str], mc: Option<&str>) -> Result<Vec<Version>> {
    let loaders =
        (!loaders.is_empty()).then(|| format!("loaders={}", urlencode(&json_list(loaders))));
    let games = mc.map(|mc| format!("game_versions={}", urlencode(&json_list(&[mc]))));
    let query: Vec<String> = loaders.into_iter().chain(games).collect();
    http::get_json(&format!(
        "{API}/project/{}/version?{}",
        urlencode(project),
        query.join("&")
    ))
}

/// Meilleure version : release d'abord, sinon la plus récente.
///
/// # Errors
/// Aucune version compatible.
pub fn best_version(project: &str, loaders: &[&str], mc: Option<&str>) -> Result<Version> {
    let list = versions(project, loaders, mc)?;
    list.iter()
        .find(|v| v.version_type == "release")
        .or_else(|| list.first())
        .cloned()
        .ok_or_else(|| {
            Error::NoVersion(trf!(
                "« {project} » n'a pas de version pour {} / {}",
                "“{project}” has no version for {} / {}",
                loaders.join(","),
                mc.unwrap_or("?")
            ))
        })
}

/// Installe un projet et ses dépendances obligatoires dans `target_dir`.
/// Renvoie les fichiers téléchargés.
///
/// # Errors
/// Projet introuvable, erreur réseau ou checksum.
pub fn install(
    target_dir: &Path,
    project: &str,
    loaders: &[&str],
    mc: &str,
    step: &dyn Fn(&str),
) -> Result<Vec<String>> {
    let mut installer = Installer {
        dir: target_dir,
        resolve: |project: &str, version_id: Option<&str>| {
            version_id.map_or_else(
                || best_version(project, loaders, Some(mc)),
                |id| http::get_json::<Version>(&format!("{API}/version/{}", urlencode(id))),
            )
        },
        step,
        seen: BTreeSet::new(),
        installed: Vec::new(),
    };
    installer.install(project, None)?;
    Ok(installer.installed)
}

/// Nombre maximal de projets installés en une fois (le projet et ses dépendances).
const MAX_PROJECTS: usize = 200;

/// Installation récursive (projet + dépendances obligatoires), sans doublons.
struct Installer<'a, F> {
    dir: &'a Path,
    resolve: F,
    step: &'a dyn Fn(&str),
    seen: BTreeSet<String>,
    installed: Vec<String>,
}

impl<F: Fn(&str, Option<&str>) -> Result<Version>> Installer<'_, F> {
    fn install(&mut self, project: &str, version_id: Option<&str>) -> Result<()> {
        let version = (self.resolve)(project, version_id)?;
        if !self.seen.insert(version.project_id.clone()) {
            return Ok(());
        }
        // Chaîne de dépendances démesurée (projets publiés exprès) : arrêtée.
        if self.seen.len() > MAX_PROJECTS {
            return Err(Error::Invalid(trf!(
                "plus de {MAX_PROJECTS} dépendances : installation arrêtée",
                "more than {MAX_PROJECTS} dependencies: installation stopped"
            )));
        }
        let file = version.primary_file().ok_or_else(|| {
            Error::NoVersion(trf!("{} : aucun fichier", "{}: no file", version.name))
        })?;
        // Nom venu du réseau : jamais de chemin.
        if file.filename.contains(['/', '\\']) || file.filename.starts_with('.') {
            return Err(Error::UnsafePath(file.filename.clone()));
        }
        // Comme pour les modpacks : jamais de téléchargement hors des hôtes connus.
        if !allowed_download(&file.url) {
            return Err(Error::Invalid(trf!(
                "{} : adresse de téléchargement non autorisée ({})",
                "{}: download address not allowed ({})",
                file.filename,
                file.url
            )));
        }
        // Ne pas activer un mod si l'une de ses dépendances est désactivée.
        let present = already_installed(self.dir, file)?;
        let before = self.installed.len();
        version
            .dependencies
            .iter()
            .filter(|d| d.dependency_type == "required")
            .try_for_each(|dep| match (&dep.project_id, &dep.version_id) {
                (_, Some(vid)) => self.install("", Some(vid)),
                (Some(pid), None) if !self.seen.contains(pid) => self.install(pid, None),
                _ => Ok(()),
            })?;
        // Une dépendance peut avoir installé le même fichier entre-temps.
        if present || (before != self.installed.len() && already_installed(self.dir, file)?) {
            return Ok(());
        }
        let dest = self.dir.join(&file.filename);
        (self.step)(&trf!(
            "Téléchargement de {}",
            "Downloading {}",
            file.filename
        ));
        http::download(&file.url, &dest, Some(&file.hashes.best()), &|_, _| {})?;
        self.installed.push(file.filename.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disabled_dependency_blocks_the_parent_before_any_download() {
        use serde_json::json;
        use sha2::{Digest as _, Sha512};
        let root = tempfile::tempdir().unwrap();
        let disabled = root.path().join("lib-1.jar.disabled");
        std::fs::write(&disabled, b"lib").unwrap();
        let mut installer = Installer {
            dir: root.path(),
            resolve: |id: &str, _: Option<&str>| {
                let mut version: Version = serde_json::from_value(json!({
                    "id": id, "project_id": id, "name": id, "version_number": "2",
                    "files": [{
                        "filename": format!("{id}-2.jar"), "url": "https://cdn.modrinth.com/test.jar",
                        "hashes":{"sha512":http::to_hex(&Sha512::digest(id.as_bytes())), "sha1":"unused"}
                    }]
                })).unwrap();
                if id == "parent" {
                    version.dependencies.push(Dependency {
                        dependency_type: "required".into(),
                        project_id: Some("lib".into()),
                        version_id: None,
                    });
                }
                Ok(version)
            },
            step: &|step| panic!("Unexpected download: {step}"),
            seen: BTreeSet::new(),
            installed: Vec::new(),
        };
        assert!(matches!(
            installer.install("parent", None),
            Err(Error::Invalid(_))
        ));
        assert_eq!(std::fs::read(disabled).unwrap(), b"lib");
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn installing_a_dependency_recognizes_an_updated_jar_under_its_old_name() {
        use sha2::{Digest as _, Sha512};
        let root = tempfile::tempdir().unwrap();
        let file: VersionFile = serde_json::from_value(serde_json::json!({
            "filename": "lib-2.jar", "size": 3, "url": "https://cdn.modrinth.com/lib-2.jar",
            "hashes":{"sha512":http::to_hex(&Sha512::digest(b"new")), "sha1":"unused"}
        }))
        .unwrap();
        let path = root.path().join("lib-1.jar");
        std::fs::write(&path, b"old").unwrap();
        assert!(!already_installed(root.path(), &file).unwrap());
        std::fs::write(&path, b"new").unwrap();
        assert!(already_installed(root.path(), &file).unwrap());
        std::fs::rename(&path, root.path().join("lib-1.jar.disabled")).unwrap();
        assert!(already_installed(root.path(), &file).is_err());
        let mut legacy = file;
        legacy.filename = "lib-1.jar".into();
        legacy.hashes.sha512 = None;
        assert!(already_installed(root.path(), &legacy).is_err());
    }

    #[test]
    fn modpack_downloads_are_restricted() {
        assert!(allowed_download("https://cdn.modrinth.com/data/x/y.jar"));
        assert!(allowed_download(
            "https://github.com/a/b/releases/download/x.jar"
        ));
        assert!(!allowed_download("http://cdn.modrinth.com/data/x.jar"));
        assert!(!allowed_download("https://192.168.1.1/admin"));
        assert!(!allowed_download(
            "https://cdn.modrinth.com.evil.example/x.jar"
        ));
        assert!(!allowed_download(
            "https://cdn.modrinth.com@evil.example/x.jar"
        ));
    }
}
