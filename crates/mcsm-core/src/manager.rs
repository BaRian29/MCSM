//! Le gestionnaire : registre + processus en cours + tâches de fond.

use crate::tr;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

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
use crate::registry::{Entry, GlobalConfig, Registry};

mod catalog;
mod config;
mod content;
mod crash_ops;
mod duplicate;
mod horizon_ops;
mod hytale_ops;
mod jobs;
mod migration;
mod player_lists;
mod players;
mod ports;
mod process;
mod runtime;
mod sampler;
mod scheduler;
mod storage;
mod transfer;
mod uploads;
mod worlds;

pub use process::{console_command, is_forbidden_in_command};
pub use scheduler::{Entry as ScheduleEntry, Outcome as ScheduleOutcome, ScheduleView, TaskView};

use runtime::Runtime;

const STOP_GRACE: Duration = Duration::from_mins(1);
const MAX_AUTO_RESTARTS: u32 = 3;

pub(crate) use crate::sync::lock;
pub use content::BatchUpdate;
pub use ports::MINECRAFT_DEFAULT_PORT;
pub(crate) use storage::MIN_FREE_FOR_BACKUP;
pub use uploads::Received as UploadReceived;
pub(crate) use worlds::zip_world;
pub use worlds::{LevelType, NewWorld, WorldInfo, checked_name as checked_world_name};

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
    storage: Mutex<HashMap<ServerId, sampler::StorageSample>>,
    /// Serveurs dont une sauvegarde est en cours.
    backups_running: Mutex<std::collections::HashSet<ServerId>>,
    /// Écritures de mods ou plugins en cours, indépendantes du démarrage et des sauvegardes.
    content_writes: Mutex<std::collections::HashSet<ServerId>>,
    /// Les fichiers d'une sélection multiple arrivent par des requêtes parallèles.
    content_edits: Mutex<()>,
    /// Serveurs en cours de restauration : leurs fichiers ne doivent pas être modifiés.
    restoring: Mutex<std::collections::HashSet<ServerId>>,
    /// Sérialise les modifications de `mcsm.toml` (lire, changer, écrire).
    config_writes: Mutex<()>,
    /// Sérialise l'épinglage et la rotation (liste des sauvegardes épinglées).
    pins: Mutex<()>,
    scheduler: Mutex<scheduler::Scheduler>,
    /// Dernière recherche de mises à jour par serveur : clé du dossier, instant, résultat.
    update_cache:
        Mutex<HashMap<ServerId, (String, std::time::Instant, crate::mod_updates::UpdateReport)>>,
    /// Une seule installation de Java à la fois (dossier temporaire partagé, gros téléchargement).
    java_install: Mutex<()>,
    /// MCSM se ferme : plus aucun démarrage.
    closing: std::sync::atomic::AtomicBool,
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
        Self::load(paths).inspect(|m| m.spawn_sampler())
    }

    fn load(paths: Paths) -> Result<Arc<Self>> {
        paths.ensure()?;
        forget_stale_uploads(&paths.cache_dir);
        forget_interrupted_backups(&paths.backups_dir);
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
            content_writes: Mutex::default(),
            content_edits: Mutex::new(()),
            restoring: Mutex::new(std::collections::HashSet::new()),
            config_writes: Mutex::new(()),
            pins: Mutex::new(()),
            scheduler: Mutex::default(),
            update_cache: Mutex::default(),
            java_install: Mutex::new(()),
            closing: std::sync::atomic::AtomicBool::new(false),
            remote_limits: Arc::default(),
            me: Weak::clone(me),
        }))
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
        // Les autres processus MCSM (interface, `mcsm headless`, `mcsm remote …`) enregistrent
        // le même fichier : relire, modifier et écrire se font sous un verrou commun.
        let _shared = self.lock_global_file()?;
        // Une autre instance a pu changer les droits. Ne jamais écraser une configuration
        // illisible avec une ancienne copie en cache, même si sa date semble inchangée.
        let mut next = GlobalConfig::load(&self.paths)?;
        f(&mut next);
        next.save(&self.paths)?;
        *global = (next, config_mtime(&self.paths));
        drop(global);
        Ok(())
    }

    /// Crée un code d'accès distant (et active l'accès si `enable`) ; renvoie le code, affiché
    /// une seule fois.
    ///
    /// # Errors
    /// Nom vide, ou configuration illisible ou impossible à écrire.
    pub fn add_access_code(
        &self,
        label: &str,
        role: crate::remote::Role,
        enable: bool,
    ) -> Result<String> {
        // Sous le verrou de `config.toml`, sur la configuration relue : un code créé ou
        // révoqué ailleurs pendant le calcul (Argon2, près d'une seconde) n'est pas écrasé,
        // et deux codes créés ensemble partagent le même sel.
        let mut code = None;
        self.update_global(|g| {
            code = Some(
                g.remote
                    .add_code(label, role)
                    .inspect(|_| g.remote.enabled |= enable),
            );
        })?;
        code.unwrap_or_else(|| Err(Error::Invalid("code".into())))
    }

    /// Verrou exclusif entre processus sur `config.toml` (fichier `config.toml.lock`),
    /// relâché à la fermeture du fichier renvoyé.
    fn lock_global_file(&self) -> Result<std::fs::File> {
        use crate::error::IoContext as _;
        use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
        // Dossier privé (0700) : personne d'autre ne peut y placer un lien.
        let dir = &self.paths.config_dir;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .at(dir)?;
        let path = dir.join("config.toml.lock");
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&path)
            .at(&path)?;
        file.lock().at(&path)?;
        Ok(file)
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
        // Un réglage enregistré entre la lecture et la mise à jour du registre serait annulé.
        let turn = lock(&self.config_writes);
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
        drop(turn);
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

    /// Identifiant d'un serveur désigné par son identifiant ou son nom.
    pub(crate) fn server_id(&self, key: &str) -> Option<String> {
        self.entry(key).ok().map(|(id, _)| id.0)
    }

    fn runtime(&self, id: &ServerId) -> Arc<Mutex<Runtime>> {
        Arc::clone(lock(&self.runtimes).entry(id.clone()).or_default())
    }

    /// Consultation sans créer de console pour un serveur jamais démarré.
    /// Ne pas garder le verrou de la table pendant la lecture d'un serveur.
    fn read_runtime<T: Default>(&self, id: &ServerId, read: impl FnOnce(&Runtime) -> T) -> T {
        let runtime = lock(&self.runtimes).get(id).map(Arc::clone);
        runtime.map_or_else(T::default, |rt| read(&lock(&rt)))
    }

    fn state(&self, id: &ServerId) -> RunState {
        self.read_runtime(id, |rt| rt.state)
    }

    fn summarize(&self, id: &ServerId, entry: &Entry) -> ServerSummary {
        let (state, players) = self.read_runtime(id, |rt| {
            (rt.state, rt.players.online.iter().cloned().collect())
        });
        ServerSummary {
            id: id.clone(),
            name: entry.config.name.clone(),
            mc_version: entry.config.mc_version.clone(),
            flavor: entry.config.flavor.kind(),
            loader_version: entry.config.flavor.loader_version(),
            state,
            players,
            port: ports::configured_port(entry).ok().flatten(),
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
        let (pid, started_at, auth_url, observed) = self.read_runtime(&id, |rt| {
            (rt.pid(), rt.started_at, rt.auth_url.clone(), rt.auth_status)
        });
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
            rss_mb: pid
                .map(|pid| sampler::measured_pid(&entry.config, pid))
                .and_then(logparse::rss_mb),
            uptime_secs: started_at.map(|s| s.elapsed().as_secs()),
            java: self.java_for(&entry.config).ok(),
            content: content_kind(&entry),
            config: entry.config,
        })
    }

    fn java_for(&self, config: &ServerConfig) -> Result<PathBuf> {
        config.java_path.clone().map_or_else(
            || {
                let javas = lock(&self.javas);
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

/// Lit un petit fichier de configuration d'un serveur (vide s'il est absent).
pub(crate) fn read_config_file(dir: &Path, name: &str) -> Result<String> {
    config::read_config(dir, name)
}

/// Écrit un petit fichier de configuration d'un serveur (atomique, sans suivre de lien).
pub(crate) fn write_config_file(dir: &Path, name: &str, text: &str) -> Result<()> {
    config::write_config(dir, name, text)
}

fn is_hytale(entry: &Entry) -> bool {
    entry.config.flavor.kind().game() == Game::Hytale
}

fn eula_accepted(dir: &Path) -> bool {
    config::read_config(dir, "eula.txt").is_ok_and(|t| {
        t.lines()
            .any(|l| l.trim().eq_ignore_ascii_case("eula=true"))
    })
}

/// Modpacks envoyés (`upload-…`) restés dans le cache après un arrêt brutal pendant l'import,
/// et mondes exportés (`world-export-…/`) dont le téléchargement n'a jamais été terminé.
/// Au-delà d'un jour, plus rien ne s'en sert.
fn forget_stale_uploads(cache: &Path) {
    const STALE: Duration = Duration::from_hours(24);
    let files = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    let named = |item: &std::fs::DirEntry, prefix: &str| {
        item.file_name().to_string_lossy().starts_with(prefix)
    };
    let exports = files(cache)
        .filter(|d| named(d, "world-export-") && d.file_type().is_ok_and(|t| t.is_dir()))
        .flat_map(|d| files(&d.path()));
    for item in files(cache).filter(|f| named(f, "upload-")).chain(exports) {
        let stale = item.file_type().is_ok_and(|t| t.is_file())
            && item
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > STALE);
        if stale {
            crate::fsutil::remove_leftover(&item.path());
        }
    }
}

/// Archives inachevées (`.mcsm-part`) laissées par un arrêt brutal pendant une sauvegarde. Une
/// autre instance de MCSM peut en écrire une en ce moment : celle-là vient d'être modifiée.
fn forget_interrupted_backups(backups: &Path) {
    const STALE: Duration = Duration::from_hours(1);
    let folders = std::fs::read_dir(backups).into_iter().flatten().flatten();
    for item in folders
        .filter(|d| d.file_type().is_ok_and(|t| t.is_dir()))
        .flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten())
    {
        let stale = item.path().extension().is_some_and(|x| x == "mcsm-part")
            && item
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > STALE);
        if stale {
            crate::fsutil::remove_leftover(&item.path());
        }
    }
}

fn content_kind(entry: &Entry) -> Option<ContentKind> {
    match entry.config.flavor.kind() {
        FlavorKind::Custom if entry.dir.join("mods").is_dir() => Some(ContentKind::Mods),
        FlavorKind::Custom if entry.dir.join("plugins").is_dir() => Some(ContentKind::Plugins),
        kind => kind.content(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn test_server() -> (tempfile::TempDir, Arc<Manager>, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(root.path());
        let dir = paths.servers_dir.join("test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.jar"), []).unwrap();
        let manager = Manager::load(paths).unwrap();
        manager.import_existing(&dir, None).unwrap();
        (root, manager, dir)
    }

    #[test]
    fn interrupted_backups_are_removed_at_the_next_launch() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(root.path());
        let dir = paths.backups_dir.join("srv");
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join(".tmpA.mcsm-part");
        let current = dir.join(".tmpB.mcsm-part");
        let zip = dir.join("srv-20200101-000000.zip");
        for file in [&old, &current, &zip] {
            let f = std::fs::File::create(file).unwrap();
            if file != &current {
                f.set_modified(SystemTime::now() - Duration::from_hours(2))
                    .unwrap();
            }
        }
        let _m = Manager::load(paths).unwrap();
        assert!(!old.exists());
        assert!(current.exists(), "sauvegarde en cours d'une autre instance");
        assert!(zip.exists());
    }

    #[test]
    fn server_ids_survive_the_removal_of_a_same_named_server() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(root.path());
        let folder = |parent: &str| {
            let dir = root.path().join(parent).join("server");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("server.jar"), []).unwrap();
            dir
        };
        let (a, b) = (folder("a"), folder("b"));
        let m = Manager::load(paths.clone()).unwrap();
        assert_eq!(m.import_existing(&a, Some("A")).unwrap().id.0, "server");
        assert_eq!(m.import_existing(&b, Some("B")).unwrap().id.0, "server-2");
        std::fs::create_dir_all(paths.backups_dir.join("server")).unwrap();
        std::fs::create_dir_all(paths.backups_dir.join("server-2")).unwrap();
        m.delete("server", false).unwrap();
        drop(m);
        // Avant : B devenait « server » au redémarrage et voyait (restaurait, effaçait par
        // rotation) les sauvegardes de A.
        let m = Manager::load(paths.clone()).unwrap();
        assert_eq!(m.detail("B").unwrap().summary.id.0, "server-2");
        // Un nouveau serveur du même nom ne reprend pas non plus l'identifiant de A, dont
        // les sauvegardes sont toujours là.
        let c = folder("c");
        let fresh = m.import_existing(&c, Some("C")).unwrap().id;
        assert!(
            !["server", "server-2"].contains(&fresh.0.as_str()),
            "{fresh:?}"
        );
        drop(m);
        let m = Manager::load(paths).unwrap();
        assert_eq!(m.detail("B").unwrap().summary.id.0, "server-2");
        assert_eq!(m.detail("C").unwrap().summary.id, fresh);
    }

    #[test]
    fn upgraded_servers_keep_their_id_and_settings_keep_it_noted() {
        let (root, m, dir) = test_server();
        drop(m);
        // `mcsm.toml` d'une version précédente : pas d'identifiant noté.
        let file = dir.join(crate::registry::CONFIG_FILE);
        let old = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with("id"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&file, old).unwrap();
        let m = Manager::load(Paths::rooted(root.path())).unwrap();
        assert_eq!(m.detail("test").unwrap().summary.id.0, "test");
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("id = \"test\"")
        );
        // Un réglage réécrit `mcsm.toml` sans perdre l'identifiant.
        let config = m.detail("test").unwrap().config;
        m.update_settings(
            "test",
            Settings {
                memory: config.memory,
                java_path: None,
                jvm_args: Vec::new(),
                auto_restart: true,
            },
        )
        .unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("id = \"test\"") && text.contains("auto_restart = true"),
            "{text}"
        );
    }

    #[test]
    fn a_copied_mcsm_toml_does_not_bring_its_id() {
        let (root, m, dir) = test_server();
        let copy = root.path().join("ailleurs/test");
        std::fs::create_dir_all(&copy).unwrap();
        for file in ["server.jar", crate::registry::CONFIG_FILE] {
            std::fs::copy(dir.join(file), copy.join(file)).unwrap();
        }
        assert_ne!(
            m.import_existing(&copy, Some("Copie")).unwrap().id.0,
            "test"
        );
        assert_eq!(m.detail("test").unwrap().summary.id.0, "test");
    }

    #[test]
    fn changing_properties_keeps_a_private_server_properties_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_root, m, dir) = test_server();
        let file = dir.join("server.properties");
        std::fs::write(&file, "rcon.password=secret\nmotd=a\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        m.set_properties("test", &[("motd".into(), "b".into())])
            .unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "server.properties (mot de passe RCON) rendu lisible par tous"
        );
    }

    #[test]
    fn modpack_uploads_left_by_a_crash_are_cleared_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(dir.path());
        paths.ensure().unwrap();
        let old = paths.cache_dir.join("upload-120000000000000-pack.mrpack");
        let fresh = paths.cache_dir.join("upload-120000000000001-autre.mrpack");
        let unrelated = paths.cache_dir.join("index.json");
        for f in [&old, &fresh, &unrelated] {
            std::fs::write(f, b"x").unwrap();
        }
        let two_days = std::time::SystemTime::now() - Duration::from_hours(48);
        for f in [&old, &unrelated] {
            std::fs::File::options()
                .write(true)
                .open(f)
                .unwrap()
                .set_modified(two_days)
                .unwrap();
        }
        let _m = Manager::load(paths).unwrap();
        assert!(!old.exists(), "reste d'un envoi interrompu");
        assert!(fresh.exists(), "envoi peut-être encore en cours");
        assert!(unrelated.exists());
    }

    #[test]
    fn unrelated_save_cannot_restore_stale_access_settings() {
        let dir = tempfile::tempdir().unwrap();
        let m = Manager::open(Paths::rooted(dir.path())).unwrap();
        m.update_global(|g| g.remote.enabled = true).unwrap();
        let path = m.paths().config_file();
        std::fs::write(&path, "[remote").unwrap();
        assert!(m.update_global(|g| g.claude_model = "test".into()).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "[remote");
    }

    #[test]
    fn two_processes_never_lose_each_others_settings() {
        // L'interface, `mcsm headless` et `mcsm remote …` sont des processus distincts qui
        // enregistrent le même config.toml : relire, modifier puis écrire sans verrou commun
        // perd des changements (un code révoqué pourrait ainsi revenir).
        let dir = tempfile::tempdir().unwrap();
        let a = Manager::open(Paths::rooted(dir.path())).unwrap();
        let b = Manager::open(Paths::rooted(dir.path())).unwrap();
        let add = |m: Arc<Manager>, tag: &'static str| {
            std::thread::spawn(move || {
                for i in 0..150 {
                    m.update_global(|g| g.imported.push(format!("/{tag}{i}").into()))
                        .unwrap();
                }
            })
        };
        let (ta, tb) = (add(a, "a"), add(b, "b"));
        ta.join().unwrap();
        tb.join().unwrap();
        let saved = GlobalConfig::load(&Paths::rooted(dir.path())).unwrap();
        assert_eq!(saved.imported.len(), 300);
    }

    #[test]
    fn failed_save_keeps_previous_settings() {
        use std::os::unix::ffi::OsStringExt as _;
        let dir = tempfile::tempdir().unwrap();
        let m = Manager::open(Paths::rooted(dir.path())).unwrap();
        let before = m.global();
        // Un chemin non UTF-8 ne peut pas être enregistré en TOML.
        let bad = std::ffi::OsString::from_vec(vec![0xff]);
        assert!(m.update_global(|g| g.imported.push(bad.into())).is_err());
        assert_eq!(m.global(), before);
    }

    /// Un monde exporté puis jamais téléchargé en entier restait dans le cache pour toujours.
    #[test]
    fn an_abandoned_world_export_is_forgotten_after_a_day() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("world-export-abc");
        std::fs::create_dir(&dir).unwrap();
        let (old, recent) = (dir.join("vieux.zip"), dir.join("recent.zip"));
        std::fs::write(&recent, b"zip").unwrap();
        let file = std::fs::File::create(&old).unwrap();
        let past = std::time::SystemTime::now()
            .checked_sub(Duration::from_hours(48))
            .unwrap();
        file.set_modified(past).unwrap();
        forget_stale_uploads(root.path());
        assert!(!old.exists(), "export abandonné gardé");
        assert!(recent.exists(), "export en cours supprimé");
    }
}
