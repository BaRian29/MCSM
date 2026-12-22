//! Client Modrinth : recherche et installation de mods/plugins (avec dépendances) et de modpacks.

use crate::trf;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::http::{self, Checksum, urlencode};
use crate::mod_updates::{Present, already_installed, installed_on_modrinth};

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
    let installer = Installer {
        dir: target_dir,
        resolve: |project: &str, version_id: Option<&str>| {
            version_id.map_or_else(
                || best_version(project, loaders, Some(mc)),
                |id| http::get_json::<Version>(&format!("{API}/version/{}", urlencode(id))),
            )
        },
        download: &|file, dest| {
            step(&trf!(
                "Téléchargement de {}",
                "Downloading {}",
                file.filename
            ));
            http::download(&file.url, dest, Some(&file.hashes.best()), &|_, _| {})
        },
        seen: BTreeSet::new(),
        pending: Vec::new(),
        present: installed_on_modrinth(target_dir)?,
    };
    installer.install(project)
}

/// Installe les dépendances obligatoires absentes d'une mise à jour (projets Modrinth),
/// et leurs propres dépendances. `owner` est le projet mis à jour : jamais réinstallé.
///
/// # Errors
/// Dépendance introuvable ou désactivée, nom en conflit, erreur réseau ou checksum.
pub(crate) fn install_dependencies(
    target_dir: &Path,
    owner: &str,
    projects: &[String],
    loaders: &[&str],
    mc: &str,
    step: &dyn Fn(&str),
) -> Result<Vec<String>> {
    Installer {
        dir: target_dir,
        resolve: |project: &str, version_id: Option<&str>| {
            version_id.map_or_else(
                || best_version(project, loaders, Some(mc)),
                |id| http::get_json::<Version>(&format!("{API}/version/{}", urlencode(id))),
            )
        },
        download: &|file, dest| {
            step(&trf!(
                "Téléchargement de la dépendance {}",
                "Downloading dependency {}",
                file.filename
            ));
            http::download(&file.url, dest, Some(&file.hashes.best()), &|_, _| {})
        },
        seen: BTreeSet::from([owner.to_owned()]),
        pending: Vec::new(),
        present: installed_on_modrinth(target_dir)?,
    }
    .install_all(projects)
}

/// Nombre maximal de projets installés en une fois (le projet et ses dépendances).
const MAX_PROJECTS: usize = 200;

/// Installation récursive (projet + dépendances obligatoires), sans doublons.
struct Installer<'a, F> {
    dir: &'a Path,
    resolve: F,
    download: &'a dyn Fn(&VersionFile, &Path) -> Result<()>,
    seen: BTreeSet<String>,
    pending: Vec<VersionFile>,
    /// Projets déjà dans le dossier, dans n'importe quelle version.
    present: BTreeMap<String, Present>,
}

impl<F: Fn(&str, Option<&str>) -> Result<Version>> Installer<'_, F> {
    fn install(mut self, project: &str) -> Result<Vec<String>> {
        // Résoudre toute la chaîne avant d'entamer les téléchargements.
        self.plan(project, None, true)?;
        self.commit()
    }

    fn install_all(mut self, projects: &[String]) -> Result<Vec<String>> {
        for project in projects {
            if !self.seen.contains(project) {
                self.plan(project, None, false)?;
            }
        }
        self.commit()
    }

    fn commit(self) -> Result<Vec<String>> {
        if self.pending.is_empty() {
            return Ok(Vec::new());
        }
        let staging = tempfile::Builder::new()
            .suffix(".mcsm-tmp")
            .tempdir_in(self.dir)
            .at(self.dir)?;
        let mut ready = Vec::new();
        for file in self.pending {
            let path = tempfile::TempPath::try_from_path(staging.path().join(&file.filename))
                .at(staging.path())?;
            (self.download)(&file, &path)?;
            ready.push((file.filename, path));
        }

        // Toutes les sommes de contrôle sont vérifiées. Ne jamais écraser un
        // fichier apparu entre-temps. En cas d'échec, retirer nos seuls ajouts.
        let mut installed = Vec::new();
        for (name, path) in ready {
            let dest = self.dir.join(&name);
            if let Err(error) = path.persist_noclobber(&dest).map_err(|e| e.error).at(&dest) {
                for added in &installed {
                    crate::fsutil::remove_leftover(&self.dir.join(added));
                }
                return Err(error);
            }
            installed.push(name);
        }
        Ok(installed)
    }

    fn plan(&mut self, project: &str, version_id: Option<&str>, requested: bool) -> Result<()> {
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
        let present = match (
            self.present.get(&version.project_id),
            already_installed(self.dir, file),
        ) {
            (Some(other), _) if !other.enabled => {
                return Err(Error::Invalid(trf!(
                    "Active d'abord « {} »",
                    "Enable “{}” first",
                    other.name
                )));
            }
            // Une autre version est là : jamais deux JAR du même mod (Forge et NeoForge
            // refusent alors de démarrer).
            (Some(other), Ok(false) | Err(_)) => {
                if requested {
                    return Err(Error::Invalid(trf!(
                        "déjà installé dans une autre version (« {} ») : mets-le à jour depuis la liste",
                        "already installed in another version (“{}”): update it from the list",
                        other.name
                    )));
                }
                return Ok(());
            }
            (_, result) => result?,
        };
        version
            .dependencies
            .iter()
            .filter(|d| d.dependency_type == "required")
            .try_for_each(|dep| match (&dep.project_id, &dep.version_id) {
                (_, Some(vid)) => self.plan("", Some(vid), false),
                (Some(pid), None) if !self.seen.contains(pid) => self.plan(pid, None, false),
                _ => Ok(()),
            })?;
        if !present {
            self.queue(file)?;
        }
        Ok(())
    }

    // Comparer les empreintes annoncées sans relire tous les JAR déjà téléchargés.
    // Chaque téléchargement sera vérifié avant de publier le premier fichier.
    fn queue(&mut self, file: &VersionFile) -> Result<()> {
        for other in &self.pending {
            let identical = match (&file.hashes.sha512, &other.hashes.sha512) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => file.hashes.sha1.eq_ignore_ascii_case(&other.hashes.sha1),
            };
            if identical {
                return Ok(());
            }
            if file.filename == other.filename {
                return Err(Error::Invalid(trf!(
                    "Deux dépendances différentes portent le nom « {} »",
                    "Two different dependencies share the name “{}”",
                    file.filename
                )));
            }
        }
        self.pending.push(file.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install_fixture(
        dir: &Path,
        download: &dyn Fn(&VersionFile, &Path) -> Result<()>,
    ) -> Result<Vec<String>> {
        install_fixture_with_names(dir, |id| format!("{id}-2.jar"), download)
    }

    fn install_fixture_with_names(
        dir: &Path,
        filename: impl Fn(&str) -> String,
        download: &dyn Fn(&VersionFile, &Path) -> Result<()>,
    ) -> Result<Vec<String>> {
        use serde_json::json;
        use sha2::{Digest as _, Sha512};
        Installer {
            dir,
            resolve: |id: &str, _: Option<&str>| {
                let mut version: Version = serde_json::from_value(json!({
                    "id": id, "project_id": id, "name": id, "version_number": "2",
                    "files": [{
                        "filename": filename(id), "url": "https://cdn.modrinth.com/test.jar",
                        "hashes":{"sha512":http::to_hex(&Sha512::digest(id.as_bytes())), "sha1":"unused"}
                    }]
                })).unwrap();
                if id == "parent" {
                    for dependency in ["existing", "missing", "lib"] {
                        version.dependencies.push(Dependency {
                            dependency_type: "required".into(),
                            project_id: Some(dependency.into()),
                            version_id: None,
                        });
                    }
                }
                Ok(version)
            },
            download,
            seen: BTreeSet::new(),
            pending: Vec::new(),
            present: BTreeMap::new(),
        }
        .install("parent")
    }

    #[test]
    fn update_dependencies_skip_the_updated_project_and_present_files() {
        use sha2::{Digest as _, Sha512};
        let root = tempfile::tempdir().unwrap();
        // « lib » est déjà là (même empreinte) ; « api » manque ; « owner » est le mod mis à jour.
        std::fs::write(root.path().join("lib-2.jar"), b"lib").unwrap();
        let downloaded = std::cell::RefCell::new(Vec::new());
        let installer = Installer {
            dir: root.path(),
            resolve: |id: &str, _: Option<&str>| {
                let mut version: Version = serde_json::from_value(serde_json::json!({
                    "id": id, "project_id": id, "name": id, "version_number": "2",
                    "files": [{
                        "filename": format!("{id}-2.jar"), "url": "https://cdn.modrinth.com/test.jar",
                        "hashes":{"sha512":http::to_hex(&Sha512::digest(id.as_bytes())), "sha1":"unused"}
                    }]
                }))
                .unwrap();
                if id == "api" {
                    for dependency in ["lib", "owner"] {
                        version.dependencies.push(Dependency {
                            dependency_type: "required".into(),
                            project_id: Some(dependency.into()),
                            version_id: None,
                        });
                    }
                }
                Ok(version)
            },
            download: &|file: &VersionFile, dest: &Path| {
                downloaded.borrow_mut().push(file.filename.clone());
                std::fs::write(dest, file.filename.trim_end_matches("-2.jar")).at(dest)
            },
            seen: BTreeSet::from(["owner".to_owned()]),
            pending: Vec::new(),
            present: BTreeMap::new(),
        };
        let added = installer
            .install_all(&["api".to_owned(), "owner".to_owned()])
            .unwrap();
        assert_eq!(added, ["api-2.jar"]);
        assert_eq!(*downloaded.borrow(), ["api-2.jar"]);
        assert_eq!(
            std::fs::read(root.path().join("api-2.jar")).unwrap(),
            b"api"
        );
        assert!(!root.path().join("owner-2.jar").exists());
    }

    #[test]
    fn a_late_disabled_dependency_blocks_the_entire_install_before_any_download() {
        let root = tempfile::tempdir().unwrap();
        let disabled = root.path().join("lib-1.jar.disabled");
        std::fs::write(&disabled, b"lib").unwrap();
        let existing = root.path().join("existing.jar");
        std::fs::write(&existing, b"existing").unwrap();
        assert!(matches!(
            install_fixture(root.path(), &|file, _| panic!(
                "Unexpected download: {}",
                file.filename
            )),
            Err(Error::Invalid(_))
        ));
        assert_eq!(std::fs::read(disabled).unwrap(), b"lib");
        assert_eq!(std::fs::read(existing).unwrap(), b"existing");
        assert_eq!(root.path().read_dir().unwrap().count(), 2);
    }

    #[test]
    fn conflicting_dependency_files_are_rejected_before_downloading() {
        let root = tempfile::tempdir().unwrap();
        let result = install_fixture_with_names(root.path(), |_| "shared.jar".into(), &|_, _| {
            panic!("conflicting dependencies should fail during planning")
        });
        assert!(matches!(result, Err(Error::Invalid(_))));
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn failed_parent_download_leaves_only_preexisting_mods() {
        let root = tempfile::tempdir().unwrap();
        let existing = root.path().join("existing.jar");
        std::fs::write(&existing, b"existing").unwrap();
        let result = install_fixture(root.path(), &|file, dest| {
            if file.filename == "parent-2.jar" {
                return Err(Error::Checksum(file.url.clone()));
            }
            std::fs::write(dest, file.filename.trim_end_matches("-2.jar")).unwrap();
            Ok(())
        });
        assert!(matches!(result, Err(Error::Checksum(_))));
        assert_eq!(std::fs::read(existing).unwrap(), b"existing");
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn a_publish_conflict_preserves_the_newcomer_and_removes_only_our_files() {
        let root = tempfile::tempdir().unwrap();
        let newcomer = root.path().join("parent-2.jar");
        let result = install_fixture(root.path(), &|file, dest| {
            if file.filename == "parent-2.jar" {
                std::fs::write(&newcomer, b"manual").unwrap();
            }
            std::fs::write(dest, file.filename.trim_end_matches("-2.jar")).unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(newcomer).unwrap(), b"manual");
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn successful_install_publishes_only_missing_jars_in_dependency_order() {
        let root = tempfile::tempdir().unwrap();
        let existing = root.path().join("existing.jar");
        std::fs::write(&existing, b"existing").unwrap();
        let installed = install_fixture(root.path(), &|file, dest| {
            assert!(!root.path().join("missing-2.jar").exists());
            std::fs::write(dest, file.filename.trim_end_matches("-2.jar")).unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(installed, ["missing-2.jar", "lib-2.jar", "parent-2.jar"]);
        assert_eq!(std::fs::read(existing).unwrap(), b"existing");
        for file in installed {
            assert_eq!(
                std::fs::read_to_string(root.path().join(&file)).unwrap(),
                file.trim_end_matches("-2.jar")
            );
        }
        assert_eq!(root.path().read_dir().unwrap().count(), 4);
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

    #[test]
    fn a_mod_present_in_another_version_is_never_doubled() {
        use sha2::{Digest as _, Sha512};
        let version = |id: &str, tag: &str, deps: &[&str]| -> Version {
            let deps: Vec<_> = deps
                .iter()
                .map(|d| serde_json::json!({"dependency_type": "required", "project_id": d}))
                .collect();
            serde_json::from_value(serde_json::json!({
                "id": format!("{id}{tag}"), "project_id": id, "name": id, "version_number": tag,
                "dependencies": deps,
                "files": [{
                    "filename": format!("{id}-{tag}.jar"),
                    "url": "https://cdn.modrinth.com/test.jar",
                    "hashes": {
                        "sha512": http::to_hex(&Sha512::digest(format!("{id}-{tag}"))),
                        "sha1": "unused"
                    }
                }]
            }))
            .unwrap()
        };
        let root = tempfile::tempdir().unwrap();
        // « lib » est là en version 1 ; Modrinth propose la 2.
        std::fs::write(root.path().join("lib-1.jar"), "lib-1").unwrap();
        let install = |project: &str| {
            let present = crate::mod_updates::installed_projects(root.path(), |query| {
                let hash = http::to_hex(&Sha512::digest("lib-1"));
                assert_eq!(query["hashes"], serde_json::json!([hash]));
                Ok([(hash, version("lib", "1", &[]))].into())
            })
            .unwrap();
            Installer {
                dir: root.path(),
                resolve: |id: &str, _: Option<&str>| {
                    Ok(version(
                        id,
                        "2",
                        if id == "parent" { &["lib"] } else { &[] },
                    ))
                },
                download: &|file: &VersionFile, dest: &Path| {
                    std::fs::write(dest, file.filename.trim_end_matches(".jar")).at(dest)
                },
                seen: BTreeSet::new(),
                pending: Vec::new(),
                present,
            }
            .install(project)
        };
        let refused = install("lib").unwrap_err().to_string();
        assert!(refused.contains("lib-1.jar"), "{refused}");
        assert!(!root.path().join("lib-2.jar").exists());
        assert_eq!(install("parent").unwrap(), ["parent-2.jar"]);
        // Désactivée, la dépendance doit d'abord être réactivée.
        std::fs::remove_file(root.path().join("parent-2.jar")).unwrap();
        std::fs::rename(
            root.path().join("lib-1.jar"),
            root.path().join("lib-1.jar.disabled"),
        )
        .unwrap();
        assert!(install("parent").is_err());
    }
}
