//! Le gestionnaire : registre + processus en cours + tâches de fond.

use crate::tr;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::adoptium;
use crate::error::{Error, Result};
use crate::hytale;
use crate::java::{self, JavaInstall};
use crate::logparse;
use crate::metrics;
use crate::model::{
    ContentKind, CpuAllocation, FlavorKind, Game, Memory, RunState, ServerConfig, ServerId,
    ServerSummary,
};
use crate::paths::Paths;
use crate::properties::Properties;
use crate::registry::{Entry, GlobalConfig, Registry};

mod catalog;
mod config;
mod content;
mod hytale_ops;
mod jobs;
mod ports;
mod process;
mod runtime;
mod sampler;
mod storage;

pub use process::is_forbidden_in_command;

use runtime::Runtime;

const LOG_CAPACITY: usize = 5000;
const STOP_GRACE: Duration = Duration::from_secs(60);
const MAX_AUTO_RESTARTS: u32 = 3;

pub(crate) use crate::sync::lock;
pub use ports::MINECRAFT_DEFAULT_PORT;

/// Statut d'une tâche de fond.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum JobStatus {
    Running { step: String },
    Done { message: String },
    Failed { error: String },
}

/// Tâche longue (installation, sauvegarde…), visible dans la GUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobInfo {
    pub id: u64,
    pub title: String,
    pub status: JobStatus,
}

/// Réglages modifiables d'un serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub memory: Memory,
    pub java_path: Option<PathBuf>,
    pub jvm_args: Vec<String>,
    pub auto_restart: bool,
}

/// Vue détaillée d'un serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerDetail {
    #[serde(flatten)]
    pub summary: ServerSummary,
    pub config: ServerConfig,
    pub eula_accepted: bool,
    pub rss_mb: Option<u64>,
    pub uptime_secs: Option<u64>,
    pub java: Option<PathBuf>,
    pub content: Option<ContentKind>,
    /// Hytale : URL à ouvrir pour autoriser le serveur, tant qu'elle est en attente.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    /// Hytale : état de l'authentification (`None` pour Minecraft).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_status: Option<hytale::AuthStatus>,
}

type Notify = Box<dyn Fn() + Send + Sync>;

/// Vue instantanée de l'exécution d'un serveur.
#[derive(Debug, Default)]
struct Snapshot {
    state: RunState,
    players: Vec<String>,
    pid: Option<u32>,
    started_at: Option<Instant>,
}

/// Point d'entrée unique pour toutes les opérations.
pub struct Manager {
    paths: Paths,
    /// Configuration globale et date de modification du fichier lu.
    global: Mutex<(GlobalConfig, Option<SystemTime>)>,
    registry: Mutex<Registry>,
    runtimes: Mutex<HashMap<ServerId, Arc<Mutex<Runtime>>>>,
    jobs: Mutex<Vec<JobInfo>>,
    next_job: AtomicU64,
    javas: Mutex<Vec<JavaInstall>>,
    warnings: Mutex<Vec<String>>,
    notify: Mutex<Option<Notify>>,
    trackers: Mutex<HashMap<ServerId, metrics::Tracker>>,
    live: Mutex<HashMap<ServerId, metrics::Live>>,
    storage: Mutex<HashMap<ServerId, metrics::Storage>>,
    /// Serveurs dont une sauvegarde est en cours.
    backups_running: Mutex<std::collections::HashSet<ServerId>>,
    /// Une seule installation de Java à la fois (dossier temporaire partagé, gros téléchargement).
    java_install: Mutex<()>,
    /// Anti-abus de l'accès distant, conservé d'une écoute à la suivante.
    remote_limits: Arc<crate::remote::Limits>,
    me: Weak<Self>,
}

/// Ressources d'un serveur (onglet Ressources, outil `get_metrics`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerMetrics {
    /// Mesures en direct (`None` si le serveur est arrêté).
    pub live: Option<metrics::Live>,
    pub storage: Option<metrics::Storage>,
    pub findings: Vec<metrics::Finding>,
    pub memory: Memory,
    pub cpu: CpuAllocation,
    /// Processeurs logiques de la machine.
    pub online_cpus: Vec<u32>,
}

impl std::fmt::Debug for Manager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Manager")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

impl Manager {
    /// Charge la configuration et scanne les serveurs.
    ///
    /// # Errors
    /// Répertoires impossibles à créer ou configuration invalide.
    pub fn open(paths: Paths) -> Result<Arc<Self>> {
        paths.ensure()?;
        let (global, recovered) = GlobalConfig::load_or_recover(&paths);
        let stamp = config_mtime(&paths);
        let (registry, mut warnings) = Registry::scan(&paths, &global);
        warnings.extend(recovered);
        let javas = java::detect(&adoptium::managed_dir(&paths.data_dir));
        Ok(Arc::new_cyclic(|me| Self {
            paths,
            global: Mutex::new((global, stamp)),
            registry: Mutex::new(registry),
            runtimes: Mutex::new(HashMap::new()),
            jobs: Mutex::new(Vec::new()),
            next_job: AtomicU64::new(1),
            javas: Mutex::new(javas),
            warnings: Mutex::new(warnings),
            notify: Mutex::new(None),
            trackers: Mutex::new(HashMap::new()),
            live: Mutex::new(HashMap::new()),
            storage: Mutex::new(HashMap::new()),
            backups_running: Mutex::new(std::collections::HashSet::new()),
            java_install: Mutex::new(()),
            remote_limits: Arc::default(),
            me: Weak::clone(me),
        }))
        .inspect(|m| m.spawn_sampler())
    }

    /// État anti-abus partagé par les écoutes distantes successives.
    #[must_use]
    pub fn remote_limits(&self) -> Arc<crate::remote::Limits> {
        Arc::clone(&self.remote_limits)
    }

    /// Chemins utilisés.
    #[must_use]
    pub const fn paths(&self) -> &Paths {
        &self.paths
    }

    /// Callback appelé à chaque changement (nouvelle ligne de log, état…).
    pub fn set_notify(&self, f: impl Fn() + Send + Sync + 'static) {
        *lock(&self.notify) = Some(Box::new(f));
    }

    fn notify(&self) {
        if let Some(f) = lock(&self.notify).as_ref() {
            f();
        }
    }

    /// Avertissements de chargement (fichiers invalides…), vidés à la lecture.
    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.warnings))
    }

    /// Configuration globale.
    #[must_use]
    pub fn global(&self) -> GlobalConfig {
        let mut global = lock(&self.global);
        self.reload_global(&mut global);
        global.0.clone()
    }

    /// Relit `config.toml` s'il a changé sur le disque (une autre instance, `mcsm host code`…).
    fn reload_global(&self, global: &mut (GlobalConfig, Option<SystemTime>)) {
        let stamp = config_mtime(&self.paths);
        if stamp != global.1
            && let Ok(fresh) = GlobalConfig::load(&self.paths)
        {
            *global = (fresh, stamp);
        }
    }

    /// Modifie et sauvegarde la configuration globale.
    ///
    /// # Errors
    /// Erreur d'écriture.
    pub fn update_global(&self, f: impl FnOnce(&mut GlobalConfig)) -> Result<()> {
        let mut global = lock(&self.global);
        self.reload_global(&mut global);
        // Ne publier les nouveaux réglages en mémoire qu'une fois l'écriture réussie.
        let mut next = global.0.clone();
        f(&mut next);
        next.save(&self.paths)?;
        *global = (next, config_mtime(&self.paths));
        drop(global);
        Ok(())
    }

    /// Télécharge (ou met à jour) le JDK `major` depuis Adoptium, puis relit les JVM.
    ///
    /// # Errors
    /// Voir [`adoptium::install`].
    pub fn install_java(&self, major: u32, step: &dyn Fn(&str)) -> Result<JavaInstall> {
        let _turn = self.java_turn(step);
        self.install_java_locked(major, step)
    }

    /// Attend la fin d'une autre installation de Java en cours.
    fn java_turn(&self, step: &dyn Fn(&str)) -> std::sync::MutexGuard<'_, ()> {
        match self.java_install.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                step(tr!(
                    "En attente d'une autre installation de Java",
                    "Waiting for another Java installation"
                ));
                lock(&self.java_install)
            }
        }
    }

    fn install_java_locked(&self, major: u32, step: &dyn Fn(&str)) -> Result<JavaInstall> {
        let installed = adoptium::install(
            &adoptium::managed_dir(&self.paths.data_dir),
            &self.paths.cache_dir,
            major,
            step,
        )?;
        self.rescan_javas();
        Ok(installed)
    }

    /// Installe Java `major` s'il n'y a pas exactement cette version (création de serveur).
    ///
    /// # Errors
    /// Voir [`adoptium::install`].
    pub fn ensure_java(&self, major: u32, step: &dyn Fn(&str)) -> Result<()> {
        // Vérifié après l'attente : une création parallèle l'a peut-être déjà installé.
        let _turn = self.java_turn(step);
        if java::pick_exact(&self.javas(), major).is_none() {
            self.install_java_locked(major, step)?;
        }
        Ok(())
    }

    /// JVM détectées.
    #[must_use]
    pub fn javas(&self) -> Vec<JavaInstall> {
        lock(&self.javas).clone()
    }

    /// Relance la détection Java.
    fn rescan_javas(&self) {
        *lock(&self.javas) = java::detect(&adoptium::managed_dir(&self.paths.data_dir));
    }

    /// Relance la détection Java et le scan des serveurs.
    pub fn rescan(&self) {
        self.rescan_javas();
        let global = self.global();
        let (fresh, warnings) = Registry::scan(&self.paths, &global);
        let gone: Vec<ServerId> = lock(&self.registry)
            .iter()
            .filter(|(_, e)| !e.dir.is_dir())
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone.iter().filter(|id| !self.state(id).is_alive()) {
            self.forget(id);
        }
        let mut registry = lock(&self.registry);
        for (_, e) in fresh.iter() {
            registry.insert(e.dir.clone(), e.config.clone());
        }
        drop(registry);
        lock(&self.warnings).extend(warnings);
        self.notify();
    }

    /// Oublie un serveur (registre, console, mesures).
    fn forget(&self, id: &ServerId) {
        lock(&self.registry).remove(id);
        lock(&self.runtimes).remove(id);
        lock(&self.trackers).remove(id);
        lock(&self.live).remove(id);
        lock(&self.storage).remove(id);
    }

    fn entry(&self, key: &str) -> Result<(ServerId, Entry)> {
        let registry = lock(&self.registry);
        registry.resolve(key).map(|(id, e)| (id.clone(), e.clone()))
    }

    fn runtime(&self, id: &ServerId) -> Arc<Mutex<Runtime>> {
        Arc::clone(lock(&self.runtimes).entry(id.clone()).or_default())
    }

    fn snapshot(&self, id: &ServerId) -> Snapshot {
        let runtime = lock(&self.runtimes).get(id).map(Arc::clone);
        runtime.map_or_else(Snapshot::default, |rt| {
            let rt = lock(&rt);
            Snapshot {
                state: rt.state,
                players: rt.players.iter().cloned().collect(),
                pid: rt.child.as_ref().map(Child::id),
                started_at: rt.started_at,
            }
        })
    }

    fn state(&self, id: &ServerId) -> RunState {
        self.snapshot(id).state
    }

    fn summarize(&self, id: &ServerId, entry: &Entry) -> ServerSummary {
        let Snapshot { state, players, .. } = self.snapshot(id);
        let port = entry.config.launch.port().or_else(|| {
            std::fs::read_to_string(entry.dir.join("server.properties"))
                .ok()
                .and_then(|t| Properties::parse(&t).port())
        });
        ServerSummary {
            id: id.clone(),
            name: entry.config.name.clone(),
            mc_version: entry.config.mc_version.clone(),
            flavor: entry.config.flavor.kind(),
            loader_version: entry.config.flavor.loader_version(),
            state,
            players,
            port,
            dir: entry.dir.clone(),
        }
    }

    /// Tous les serveurs.
    #[must_use]
    pub fn list(&self) -> Vec<ServerSummary> {
        let entries: Vec<(ServerId, Entry)> = lock(&self.registry)
            .iter()
            .map(|(id, e)| (id.clone(), e.clone()))
            .collect();
        entries
            .iter()
            .map(|(id, e)| self.summarize(id, e))
            .collect()
    }

    /// Détails d'un serveur.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn detail(&self, key: &str) -> Result<ServerDetail> {
        let (id, entry) = self.entry(key)?;
        let Snapshot {
            pid, started_at, ..
        } = self.snapshot(&id);
        // Verrou relâché avant de construire le détail (summarize le reprend).
        let (auth_url, observed) = {
            let rt = self.runtime(&id);
            let guard = lock(&rt);
            (guard.auth_url.clone(), guard.auth_status)
        };
        let auth_status = is_hytale(&entry).then(|| match observed {
            // Rien vu depuis le démarrage : on se fie au fichier d'identifiants.
            hytale::AuthStatus::Unknown if entry.dir.join(hytale::AUTH_FILE).is_file() => {
                hytale::AuthStatus::Saved
            }
            other => other,
        });
        Ok(ServerDetail {
            summary: self.summarize(&id, &entry),
            eula_accepted: is_hytale(&entry) || eula_accepted(&entry.dir),
            auth_url,
            auth_status,
            rss_mb: pid.and_then(logparse::rss_mb),
            uptime_secs: started_at.map(|s| s.elapsed().as_secs()),
            java: self.java_for(&entry.config).ok(),
            content: content_kind(&entry),
            config: entry.config,
        })
    }

    fn java_for(&self, config: &ServerConfig) -> Result<PathBuf> {
        config.java_path.clone().map_or_else(
            || {
                let javas = self.javas();
                config.java_major.map_or_else(
                    || {
                        javas
                            .last()
                            .map(|j| j.path.clone())
                            .ok_or(Error::JavaMissing(21))
                    },
                    |major| {
                        java::pick(&javas, major)
                            .map(|j| j.path.clone())
                            .ok_or(Error::JavaMissing(major))
                    },
                )
            },
            Ok,
        )
    }
}

fn config_mtime(paths: &Paths) -> Option<SystemTime> {
    std::fs::metadata(paths.config_file())
        .and_then(|m| m.modified())
        .ok()
}

fn is_hytale(entry: &Entry) -> bool {
    entry.config.flavor.kind().game() == Game::Hytale
}

fn eula_accepted(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("eula.txt")).is_ok_and(|t| {
        t.lines()
            .any(|l| l.trim().eq_ignore_ascii_case("eula=true"))
    })
}

fn content_kind(entry: &Entry) -> Option<ContentKind> {
    match entry.config.flavor.kind() {
        FlavorKind::Custom if entry.dir.join("mods").is_dir() => Some(ContentKind::Mods),
        FlavorKind::Custom if entry.dir.join("plugins").is_dir() => Some(ContentKind::Plugins),
        kind => kind.content(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_save_keeps_previous_settings() {
        let dir = tempfile::tempdir().unwrap();
        let m = Manager::open(Paths::rooted(dir.path())).unwrap();
        let before = m.global();
        std::fs::create_dir(m.paths().config_file()).unwrap();
        assert!(m.update_global(|g| g.remote.enabled = true).is_err());
        assert_eq!(m.global(), before);
    }
}
