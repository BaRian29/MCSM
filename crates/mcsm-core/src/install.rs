//! Création de serveurs (vanilla et moddés).

pub mod fabric;
pub mod forge;
pub mod mojang;
pub mod paper;

use crate::{tr, trf};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::http::human_bytes;
use crate::hytale::{self, HytaleSpec};
use crate::java::{self, JavaInstall};
use crate::model::{Flavor, FlavorKind, Launch, Memory, Patchline, ServerConfig};
use crate::properties::Properties;
use crate::registry;

/// Saveur demandée à la création ; `None` = version recommandée/la plus récente.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FlavorRequest {
    Vanilla,
    Paper,
    Fabric {
        #[serde(default)]
        loader: Option<String>,
    },
    Forge {
        #[serde(default)]
        version: Option<String>,
    },
    #[serde(rename = "neoforge")]
    NeoForge {
        #[serde(default)]
        version: Option<String>,
    },
    /// Serveur Hytale : `mc_version` est ignoré, la dernière version du canal est installée.
    Hytale {
        #[serde(default)]
        patchline: Patchline,
    },
    /// Serveur Horizon : `mc_version` est ignoré, la dernière Nightly signée est installée.
    Horizon {
        /// Vérifier les comptes Minecraft des joueurs (désactivé : n'importe quel pseudo).
        #[serde(default = "online_by_default")]
        online_mode: bool,
    },
}

const fn online_by_default() -> bool {
    true
}

/// Vérifie une version saisie (Minecraft, chargeur) : elle finit dans des URL et des noms
/// de fichiers, donc seuls `[A-Za-z0-9._+-]` sont acceptés.
///
/// # Errors
/// Version vide, trop longue ou contenant d'autres caractères.
pub fn check_version(v: &str) -> Result<()> {
    let ok = !v.is_empty()
        && v.len() <= 64
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(trf!(
            "version invalide : {v:?}",
            "invalid version: {v:?}"
        )))
    }
}

impl FlavorRequest {
    /// Version de chargeur demandée, le cas échéant.
    #[must_use]
    pub fn loader(&self) -> Option<&str> {
        match self {
            Self::Fabric { loader } => loader.as_deref(),
            Self::Forge { version } | Self::NeoForge { version } => version.as_deref(),
            Self::Vanilla | Self::Paper | Self::Hytale { .. } | Self::Horizon { .. } => None,
        }
    }

    /// Famille correspondante.
    #[must_use]
    pub const fn kind(&self) -> FlavorKind {
        match self {
            Self::Vanilla => FlavorKind::Vanilla,
            Self::Paper => FlavorKind::Paper,
            Self::Fabric { .. } => FlavorKind::Fabric,
            Self::Forge { .. } => FlavorKind::Forge,
            Self::NeoForge { .. } => FlavorKind::NeoForge,
            Self::Hytale { .. } => FlavorKind::Hytale,
            Self::Horizon { .. } => FlavorKind::Horizon,
        }
    }

    /// Construit une requête à partir d'une famille et d'une version de chargeur optionnelle.
    #[must_use]
    pub fn from_kind(kind: FlavorKind, loader: Option<String>) -> Option<Self> {
        match kind {
            FlavorKind::Vanilla => Some(Self::Vanilla),
            FlavorKind::Paper => Some(Self::Paper),
            FlavorKind::Fabric => Some(Self::Fabric { loader }),
            FlavorKind::Forge => Some(Self::Forge { version: loader }),
            FlavorKind::NeoForge => Some(Self::NeoForge { version: loader }),
            FlavorKind::Hytale => Some(Self::Hytale {
                patchline: if loader.as_deref() == Some(Patchline::PreRelease.as_arg()) {
                    Patchline::PreRelease
                } else {
                    Patchline::Release
                },
            }),
            FlavorKind::Horizon => Some(Self::Horizon { online_mode: true }),
            FlavorKind::Custom => None,
        }
    }
}

/// Paramètres de création d'un serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSpec {
    pub name: String,
    pub mc_version: String,
    pub flavor: FlavorRequest,
    #[serde(default)]
    pub memory_mb: Option<u32>,
    #[serde(default)]
    pub port: Option<u16>,
    /// Acceptation de l'EULA Minecraft (<https://aka.ms/MinecraftEULA>).
    #[serde(default)]
    pub accept_eula: bool,
    /// Télécharger depuis Adoptium la version de Java requise si elle n'est pas installée.
    #[serde(default)]
    pub install_java: bool,
}

/// Compare deux versions « naturellement » (`1.21.10` > `1.21.9`, `26.1` > `1.21.11`). Une
/// préversion passe avant la version finale du même numéro (`1.21.11-rc3` < `1.21.11`).
#[must_use]
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let key = |s: &str| -> Vec<u64> {
        s.split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse().ok())
            .collect()
    };
    // (numéro, version finale ?, préversion)
    let parts = |s: &str| {
        let pre = ["-pre", "-rc", "-snapshot", "-beta", "-alpha"]
            .iter()
            .filter_map(|tag| s.find(tag))
            .min();
        let (core, rest) = s.split_at(pre.unwrap_or(s.len()));
        let stage = rest
            .trim_start_matches('-')
            .split(|c: char| !c.is_ascii_alphabetic())
            .next()
            .unwrap_or_default()
            .to_owned();
        (key(core), pre.is_none(), stage, key(rest))
    };
    parts(a).cmp(&parts(b)).then_with(|| b.len().cmp(&a.len()))
}

/// Transforme un nom en identifiant de dossier.
#[must_use]
pub fn slugify(name: &str) -> String {
    let slug = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "serveur".to_owned()
    } else {
        slug
    }
}

/// Réserve le premier dossier libre `base`, `base-2`, `base-3`… par création exclusive : deux
/// créations simultanées (interface, `mcsm call`, client distant) n'ont jamais le même dossier,
/// sinon l'échec de l'une effacerait l'autre. Un nom dont les sauvegardes survivent à un
/// serveur supprimé (`backups/`, voisin de `servers/`) est sauté : le nouveau serveur les
/// afficherait comme les siennes et sa rotation les effacerait.
fn reserve_dir(root: &Path, slug: &str) -> Result<PathBuf> {
    let backups = root.with_file_name("backups");
    std::fs::create_dir_all(root).at(root)?;
    for n in 1_u32..10_000 {
        let id = if n == 1 {
            slug.to_owned()
        } else {
            format!("{slug}-{n}")
        };
        if backups.join(&id).symlink_metadata().is_ok() {
            continue;
        }
        let dir = root.join(&id);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(source) => return Err(Error::Io { path: dir, source }),
        }
    }
    Err(Error::Invalid(
        tr!("aucun nom de dossier libre", "no free folder name").into(),
    ))
}

/// Liste les versions de Minecraft disponibles pour une famille.
///
/// # Errors
/// Erreur réseau.
pub fn game_versions(kind: FlavorKind, include_snapshots: bool) -> Result<Vec<String>> {
    match kind {
        FlavorKind::Vanilla | FlavorKind::Custom => mojang::versions(include_snapshots),
        FlavorKind::Paper => paper::versions(),
        FlavorKind::Fabric => fabric::game_versions(include_snapshots),
        FlavorKind::Forge => forge::game_versions(forge::Kind::Forge),
        FlavorKind::NeoForge => forge::game_versions(forge::Kind::NeoForge),
        // Hytale : pas de choix de version, seulement un canal.
        FlavorKind::Hytale => Ok(Patchline::ALL
            .iter()
            .map(|p| p.as_arg().to_owned())
            .collect()),
        // Horizon : une seule version de Minecraft, la dernière Nightly signée.
        FlavorKind::Horizon => Ok(vec![crate::horizon::GAME_VERSION.to_owned()]),
    }
}

/// Liste les versions du chargeur pour une famille et une version de Minecraft.
///
/// # Errors
/// Erreur réseau.
pub fn loader_versions(kind: FlavorKind, mc: &str) -> Result<Vec<String>> {
    check_version(mc)?;
    match kind {
        FlavorKind::Fabric => fabric::loader_versions(mc),
        FlavorKind::Forge => forge::loader_versions(forge::Kind::Forge, mc),
        FlavorKind::NeoForge => forge::loader_versions(forge::Kind::NeoForge, mc),
        FlavorKind::Vanilla
        | FlavorKind::Paper
        | FlavorKind::Hytale
        | FlavorKind::Horizon
        | FlavorKind::Custom => Ok(Vec::new()),
    }
}

/// Affiche la progression d'un téléchargement via `step`.
pub(crate) fn download_progress(step: &dyn Fn(&str)) -> impl Fn(u64, Option<u64>) + '_ {
    move |got, total| {
        let text = total.map_or_else(
            || trf!("Téléchargement… {}", "Downloading… {}", human_bytes(got)),
            |t| {
                trf!(
                    "Téléchargement… {} / {}",
                    "Downloading… {} / {}",
                    human_bytes(got),
                    human_bytes(t)
                )
            },
        );
        step(&text);
    }
}

/// Installation d'un serveur dans le dossier réservé.
type Installer<'a> = dyn FnOnce(&Path) -> Result<ServerConfig> + 'a;

/// Hytale et Horizon s'installent avec leurs outils officiels (`None` pour Minecraft Java).
fn create_with_official_tool(
    servers_dir: &Path,
    cache_dir: &Path,
    name: &str,
    spec: &CreateSpec,
    step: &dyn Fn(&str),
) -> Option<Result<(PathBuf, ServerConfig)>> {
    let install: Box<Installer<'_>> = match spec.flavor {
        FlavorRequest::Hytale { patchline } => Box::new(move |dir: &Path| {
            let hspec = HytaleSpec {
                name: name.to_owned(),
                patchline,
                memory_mb: spec.memory_mb,
                port: spec.port,
            };
            hytale::create(cache_dir, dir, &hspec, step)
        }),
        FlavorRequest::Horizon { online_mode } => Box::new(move |dir: &Path| {
            // Outils Horizon dans le dossier de données de MCSM (parent de `servers/`).
            let toolkit = crate::horizon::Toolkit::new(servers_dir.parent().unwrap_or(servers_dir));
            let hspec = crate::horizon::HorizonSpec {
                name: name.to_owned(),
                port: spec.port,
                online_mode,
                accept_eula: spec.accept_eula,
            };
            crate::horizon::create(&toolkit, dir, &hspec, step)
        }),
        FlavorRequest::Vanilla
        | FlavorRequest::Paper
        | FlavorRequest::Fabric { .. }
        | FlavorRequest::Forge { .. }
        | FlavorRequest::NeoForge { .. } => return None,
    };
    let dir = match reserve_dir(servers_dir, &slugify(name)) {
        Ok(dir) => dir,
        Err(e) => return Some(Err(e)),
    };
    Some(
        install(&dir)
            .map(|config| (dir.clone(), config))
            .inspect_err(|_| crate::fsutil::remove_leftover_dir(&dir)),
    )
}

/// EULA acceptée, nom et port : écrits avant d'enregistrer le serveur.
fn write_first_files(dir: &Path, name: &str, spec: &CreateSpec) -> Result<()> {
    if spec.accept_eula {
        let eula = dir.join("eula.txt");
        std::fs::write(
            &eula,
            "# Acceptée via MCSM — https://aka.ms/MinecraftEULA\neula=true\n",
        )
        .at(&eula)?;
    }
    let mut props = Properties::default();
    props.set("motd", name);
    if let Some(port) = spec.port {
        props.set("server-port", &port.to_string());
    }
    let props_path = dir.join("server.properties");
    std::fs::write(&props_path, props.render()).at(&props_path)
}

/// Crée un serveur complet dans `servers_dir`. Renvoie son dossier et sa configuration.
///
/// # Errors
/// Nom invalide, version introuvable, Java manquant (Forge/NeoForge), erreur réseau.
pub fn create(
    servers_dir: &Path,
    cache_dir: &Path,
    javas: &[JavaInstall],
    spec: &CreateSpec,
    step: &dyn Fn(&str),
) -> Result<(PathBuf, ServerConfig)> {
    let name = spec.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid(
            tr!("le nom du serveur est vide", "the server name is empty").into(),
        ));
    }
    if name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            tr!(
                "nom de serveur invalide (64 caractères au plus, sans caractère de contrôle)",
                "invalid server name (64 characters max, no control characters)"
            )
            .into(),
        ));
    }
    if let Some(loader) = spec.flavor.loader() {
        check_version(loader)?;
    }
    if let Some(created) = create_with_official_tool(servers_dir, cache_dir, name, spec, step) {
        return created;
    }
    check_version(&spec.mc_version)?;
    let memory = spec
        .memory_mb
        .map_or_else(
            || Ok(Memory::default()),
            |max| Memory::new(max.min(2048), max),
        )
        .map_err(Error::Invalid)?;
    step(tr!(
        "Lecture du manifeste Mojang",
        "Reading the Mojang manifest"
    ));
    let mc = mojang::version(&spec.mc_version)?;
    let dir = reserve_dir(servers_dir, &slugify(name))?;
    let result = populate(&dir, &mc, javas, spec, step)
        .and_then(|ok| write_first_files(&dir, name, spec).map(|()| ok));
    let (flavor, launch) = match result {
        Ok(ok) => ok,
        Err(e) => {
            crate::fsutil::remove_leftover_dir(&dir);
            return Err(e);
        }
    };
    let config = ServerConfig {
        name: name.to_owned(),
        mc_version: mc.id.clone(),
        flavor,
        launch,
        java_major: Some(mc.java_major),
        java_path: None,
        memory,
        jvm_args: Vec::new(),
        auto_restart: false,
        cpu: crate::model::CpuAllocation::All,
        backup: crate::model::BackupPolicy::default(),
        schedule: Vec::new(),
    };
    registry::save_config(&dir, &config)?;
    step(tr!("Serveur prêt", "Server ready"));
    Ok((dir, config))
}

fn populate(
    dir: &Path,
    mc: &mojang::McVersion,
    javas: &[JavaInstall],
    spec: &CreateSpec,
    step: &dyn Fn(&str),
) -> Result<(Flavor, Launch)> {
    let progress = download_progress(step);
    match &spec.flavor {
        // Créés plus haut, par leurs outils officiels.
        FlavorRequest::Hytale { .. } | FlavorRequest::Horizon { .. } => Err(Error::Invalid(
            tr!("type de serveur inattendu", "unexpected server type").into(),
        )),
        FlavorRequest::Vanilla => {
            step(tr!(
                "Téléchargement du serveur vanilla",
                "Downloading the vanilla server"
            ));
            mojang::download_server(mc, &dir.join("server.jar"), &progress)?;
            Ok((
                Flavor::Vanilla,
                Launch::Jar {
                    jar: "server.jar".into(),
                },
            ))
        }
        FlavorRequest::Paper => {
            step(tr!("Téléchargement de Paper", "Downloading Paper"));
            let build = paper::download_latest(&mc.id, &dir.join("paper.jar"), &progress)?;
            Ok((
                Flavor::Paper { build },
                Launch::Jar {
                    jar: "paper.jar".into(),
                },
            ))
        }
        FlavorRequest::Fabric { loader } => {
            step(tr!(
                "Téléchargement du lanceur Fabric",
                "Downloading the Fabric launcher"
            ));
            let jar = "fabric-server-launch.jar";
            let loader =
                fabric::download_launcher(&mc.id, loader.as_deref(), &dir.join(jar), &progress)?;
            Ok((Flavor::Fabric { loader }, Launch::Jar { jar: jar.into() }))
        }
        FlavorRequest::Forge { version } | FlavorRequest::NeoForge { version } => {
            let kind = if matches!(spec.flavor, FlavorRequest::Forge { .. }) {
                forge::Kind::Forge
            } else {
                forge::Kind::NeoForge
            };
            let java = java::pick(javas, mc.java_major).ok_or(Error::JavaMissing(mc.java_major))?;
            let (version, launch) = forge::install(
                kind,
                &mc.id,
                version.as_deref(),
                &java.path,
                dir,
                step,
                &progress,
            )?;
            let flavor = match kind {
                forge::Kind::Forge => Flavor::Forge { forge: version },
                forge::Kind::NeoForge => Flavor::NeoForge { neoforge: version },
            };
            Ok((flavor, launch))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_versions_naturally() {
        let mut v = vec!["1.21.9", "26.1", "1.21.10", "1.20.1", "1.21"];
        v.sort_by(|a, b| compare_versions(b, a));
        assert_eq!(v, ["26.1", "1.21.10", "1.21.9", "1.21", "1.20.1"]);
    }

    #[test]
    fn a_new_server_does_not_take_the_name_of_a_deleted_one_whose_backups_remain() {
        let root = tempfile::tempdir().unwrap();
        let servers = root.path().join("servers");
        std::fs::create_dir_all(&servers).unwrap();
        // « survie » a été supprimé ; ses sauvegardes sont gardées.
        std::fs::create_dir_all(root.path().join("backups/survie")).unwrap();
        let dir = reserve_dir(&servers, "survie").unwrap();
        assert_eq!(dir, servers.join("survie-2"));
    }

    #[test]
    fn servers_created_at_the_same_time_with_the_same_name_get_their_own_folder() {
        let root = tempfile::tempdir().unwrap();
        let servers = root.path().join("servers");
        std::fs::create_dir_all(&servers).unwrap();
        let start = std::sync::Barrier::new(8);
        let mut dirs: Vec<PathBuf> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        reserve_dir(&servers, "survie").unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        dirs.sort();
        dirs.dedup();
        assert_eq!(dirs.len(), 8, "deux créations partagent un dossier");
    }

    #[test]
    fn slugifies_names() {
        assert_eq!(slugify("  Mon Serveur Créatif! "), "mon-serveur-cr-atif");
        assert_eq!(slugify("***"), "serveur");
    }

    #[test]
    fn flavor_request_json() {
        let spec: CreateSpec = serde_json::from_str(
            r#"{"name":"a","mc_version":"1.21.1","flavor":{"type":"fabric"},"accept_eula":true}"#,
        )
        .expect("spec valide");
        assert_eq!(spec.flavor, FlavorRequest::Fabric { loader: None });
    }

    #[test]
    fn a_release_candidate_sorts_below_its_release() {
        let mut v = vec![
            "1.21.11-rc3",
            "1.21.10",
            "1.21.11",
            "1.21.11-pre1",
            "1.21.11-rc1",
            "26.1-snapshot-2",
            "21.1.0-beta",
            "21.1.0",
        ];
        v.sort_by(|a, b| compare_versions(b, a));
        assert_eq!(
            v,
            [
                "26.1-snapshot-2",
                "21.1.0",
                "21.1.0-beta",
                "1.21.11",
                "1.21.11-rc3",
                "1.21.11-rc1",
                "1.21.11-pre1",
                "1.21.10",
            ]
        );
    }
}
