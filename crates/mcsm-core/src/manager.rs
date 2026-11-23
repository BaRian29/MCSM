//! Le gestionnaire : registre + processus en cours + tâches de fond.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::backup::{self, BackupInfo};
use crate::error::{Error, IoContext, Result};
use crate::files;
use crate::hytale;
use crate::install::{self, CreateSpec};
use crate::java::{self, JavaInstall};
use crate::logparse::{self, Event};
use crate::metrics;
use crate::model::{
    ContentItem, ContentKind, CpuAllocation, FlavorKind, Game, HytaleAuth, Launch, LogLine, Memory,
    RunState, ServerConfig, ServerId, ServerSummary, Stream,
};
use crate::modrinth;
use crate::mrpack;
use crate::paths::Paths;
use crate::properties::Properties;
use crate::registry::{self, Entry, GlobalConfig, Registry};
use crate::topology;

const LOG_CAPACITY: usize = 5000;
const STOP_GRACE: Duration = Duration::from_secs(60);
const MAX_AUTO_RESTARTS: u32 = 3;

/// Verrouille un mutex en ignorant l'empoisonnement (l'état reste cohérent ligne à ligne).
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// État d'exécution d'un serveur.
#[derive(Debug)]
struct Runtime {
    state: RunState,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    log: VecDeque<LogLine>,
    next_seq: u64,
    players: BTreeSet<String>,
    stop_requested: bool,
    stop_deadline: Option<Instant>,
    started_at: Option<Instant>,
    restarts: u32,
    /// URL d'autorisation Hytale en attente (`/auth login device`).
    auth_url: Option<String>,
    /// État de l'authentification Hytale observé depuis le démarrage.
    auth_status: hytale::AuthStatus,
    /// `auth persistence Encrypted` déjà envoyé pour ce démarrage.
    persist_sent: bool,
    /// Hytale : fichier d'identifiants chiffrés du serveur démarré.
    auth_file: Option<PathBuf>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            state: RunState::Stopped,
            child: None,
            stdin: None,
            log: VecDeque::with_capacity(LOG_CAPACITY),
            next_seq: 1,
            players: BTreeSet::new(),
            stop_requested: false,
            stop_deadline: None,
            started_at: None,
            restarts: 0,
            auth_url: None,
            auth_status: hytale::AuthStatus::Unknown,
            persist_sent: false,
            auth_file: None,
        }
    }
}

impl Runtime {
    fn push(&mut self, stream: Stream, text: String) {
        if self.log.len() >= LOG_CAPACITY {
            self.log.pop_front();
        }
        self.log.push_back(LogLine {
            seq: self.next_seq,
            stream,
            text,
        });
        self.next_seq = self.next_seq.saturating_add(1);
    }

    /// Suit l'authentification Hytale ; rend les identifiants persistants dès qu'elle réussit
    /// (Hytale ne garde sinon les jetons qu'en mémoire).
    fn track_auth(&mut self, line: &str) {
        use hytale::{AuthSignal, AuthStatus};
        let Some(signal) = hytale::auth_signal(line) else {
            return;
        };
        self.auth_status = match signal {
            AuthSignal::DeviceUrl(url) => {
                self.auth_url = Some(url.to_owned());
                self.persist_sent = false;
                AuthStatus::Pending
            }
            // Connexion rechargée depuis auth.enc : déjà enregistrée.
            AuthSignal::Success if self.auth_status == AuthStatus::Saved => AuthStatus::Saved,
            AuthSignal::Success | AuthSignal::MemoryOnly => {
                self.auth_url = None;
                self.persist("enregistrement des identifiants");
                AuthStatus::MemoryOnly
            }
            AuthSignal::Saved => AuthStatus::Saved,
            AuthSignal::SaveFailed => AuthStatus::SaveFailed,
            AuthSignal::NeedsLogin => {
                // Identifiants déjà enregistrés : passer en stockage chiffré les recharge.
                if self.auth_file.as_ref().is_some_and(|f| f.is_file()) {
                    self.persist("rechargement des identifiants enregistrés");
                }
                AuthStatus::NeedsLogin
            }
        };
    }

    /// Envoie `auth persistence Encrypted` une fois par démarrage.
    fn persist(&mut self, why: &str) {
        if self.persist_sent {
            return;
        }
        self.persist_sent = true;
        if self.write_line(hytale::PERSIST_COMMAND).is_ok() {
            self.push(
                Stream::Mcsm,
                format!("> {} ({why})", hytale::PERSIST_COMMAND),
            );
        }
    }

    fn apply(&mut self, line: &str) {
        self.track_auth(line);
        match logparse::parse(line) {
            Some(Event::Ready) if self.state == RunState::Starting => {
                self.state = RunState::Running;
                self.restarts = 0;
            }
            Some(Event::Joined(name)) => {
                self.players.insert(name);
            }
            Some(Event::Left(name)) => {
                self.players.remove(&name);
            }
            Some(Event::Ready) | None => {}
        }
    }

    fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| std::io::Error::other("stdin fermé"))?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }
}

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
    global: Mutex<GlobalConfig>,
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
        let global = GlobalConfig::load(&paths)?;
        let (registry, warnings) = Registry::scan(&paths, &global);
        Ok(Arc::new_cyclic(|me| Self {
            paths,
            global: Mutex::new(global),
            registry: Mutex::new(registry),
            runtimes: Mutex::new(HashMap::new()),
            jobs: Mutex::new(Vec::new()),
            next_job: AtomicU64::new(1),
            javas: Mutex::new(java::detect()),
            warnings: Mutex::new(warnings),
            notify: Mutex::new(None),
            trackers: Mutex::new(HashMap::new()),
            live: Mutex::new(HashMap::new()),
            storage: Mutex::new(HashMap::new()),
            me: Weak::clone(me),
        }))
        .inspect(|m| m.spawn_sampler())
    }

    /// Thread d'échantillonnage des ressources (toutes les 2 s ; stockage toutes les 2 min).
    fn spawn_sampler(&self) {
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let mut storage_at: HashMap<ServerId, Instant> = HashMap::new();
            loop {
                let Some(m) = me.upgrade() else { return };
                m.sample_all();
                let due = lock(&m.registry)
                    .iter()
                    .find(|(id, _)| {
                        storage_at
                            .get(*id)
                            .is_none_or(|t| t.elapsed() > Duration::from_secs(120))
                    })
                    .map(|(id, e)| (id.clone(), e.dir.clone()));
                if let Some((id, dir)) = due {
                    let usage = metrics::storage(&dir, &m.backup_dir(&id));
                    lock(&m.storage).insert(id.clone(), usage);
                    storage_at.insert(id, Instant::now());
                }
                drop(m);
                std::thread::sleep(metrics::SAMPLE_INTERVAL);
            }
        });
    }

    fn sample_all(&self) {
        let running: Vec<(ServerId, u32, Option<PathBuf>)> = {
            lock(&self.registry)
                .iter()
                .filter_map(|(id, e)| {
                    let (_, _, pid, _) = self.snapshot(id);
                    pid.map(|p| (id.clone(), p, self.java_for(&e.config).ok()))
                })
                .collect()
        };
        let mut trackers = lock(&self.trackers);
        trackers.retain(|id, t| {
            running
                .iter()
                .any(|(rid, pid, _)| rid == id && *pid == t.pid())
        });
        let fresh: Vec<(ServerId, Option<metrics::Live>)> = running
            .into_iter()
            .map(|(id, pid, java)| {
                let tracker = trackers
                    .entry(id.clone())
                    .or_insert_with(|| metrics::Tracker::new(pid, java));
                (id, tracker.sample())
            })
            .collect();
        drop(trackers);
        let mut live = lock(&self.live);
        live.clear();
        live.extend(fresh.into_iter().filter_map(|(id, l)| l.map(|l| (id, l))));
        drop(live);
        self.notify();
    }

    /// Ressources allouées et consommées par un serveur.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn metrics(&self, key: &str) -> Result<ServerMetrics> {
        let (id, entry) = self.entry(key)?;
        let live = lock(&self.live).get(&id).cloned();
        let (_, _, _, started) = self.snapshot(&id);
        let findings = live.as_ref().map_or_else(Vec::new, |l| {
            metrics::diagnose(
                l,
                entry.config.memory.max_mb(),
                started.map(|s| s.elapsed().as_secs()),
            )
        });
        Ok(ServerMetrics {
            live,
            storage: lock(&self.storage).get(&id).cloned(),
            findings,
            memory: entry.config.memory,
            cpu: entry.config.cpu,
            online_cpus: topology::online(),
        })
    }

    /// Change les cœurs alloués ; appliqué immédiatement si le serveur tourne.
    ///
    /// # Errors
    /// Cœur inexistant, serveur inconnu ou échec de `taskset`.
    pub fn set_cpu(&self, key: &str, cpu: CpuAllocation) -> Result<()> {
        let online = topology::online();
        if let Some(bad) = cpu
            .cores()
            .and_then(|c| c.iter().find(|x| !online.contains(x)))
        {
            return Err(Error::Invalid(format!(
                "le processeur {bad} n'existe pas (disponibles : {})",
                topology::format_cpu_list(&online)
            )));
        }
        let (id, mut entry) = self.entry(key)?;
        entry.config.cpu = cpu;
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config.cpu = entry.config.cpu.clone();
        }
        if let (_, _, Some(pid), _) = self.snapshot(&id) {
            let list = topology::format_cpu_list(entry.config.cpu.cores().unwrap_or(&online));
            let out = Command::new("taskset")
                .args(["-a", "-p", "-c", &list, &pid.to_string()])
                .output()
                .map_err(|e| Error::Invalid(format!("taskset : {e}")))?;
            if !out.status.success() {
                return Err(Error::Invalid(format!(
                    "taskset : {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            self.runtime(&id)
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Stream::Mcsm, format!("⚙ Cœurs alloués : {list}"));
        }
        self.notify();
        Ok(())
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
        if let Ok(fresh) = GlobalConfig::load(&self.paths) {
            *global = fresh;
        }
        global.clone()
    }

    /// Modifie et sauvegarde la configuration globale.
    ///
    /// # Errors
    /// Erreur d'écriture.
    pub fn update_global(&self, f: impl FnOnce(&mut GlobalConfig)) -> Result<()> {
        let mut global = lock(&self.global);
        // Relire le disque : une autre instance (`mcsm host code`…) a pu modifier le fichier.
        if let Ok(fresh) = GlobalConfig::load(&self.paths) {
            *global = fresh;
        }
        f(&mut global);
        global.save(&self.paths)
    }

    /// JVM détectées.
    #[must_use]
    pub fn javas(&self) -> Vec<JavaInstall> {
        lock(&self.javas).clone()
    }

    /// Relance la détection Java et le scan des serveurs.
    pub fn rescan(&self) {
        *lock(&self.javas) = java::detect();
        let global = self.global();
        let (fresh, warnings) = Registry::scan(&self.paths, &global);
        let mut registry = lock(&self.registry);
        for (_, e) in fresh.iter() {
            registry.insert(e.dir.clone(), e.config.clone());
        }
        drop(registry);
        lock(&self.warnings).extend(warnings);
    }

    fn entry(&self, key: &str) -> Result<(ServerId, Entry)> {
        let registry = lock(&self.registry);
        registry.resolve(key).map(|(id, e)| (id.clone(), e.clone()))
    }

    fn runtime(&self, id: &ServerId) -> Arc<Mutex<Runtime>> {
        Arc::clone(lock(&self.runtimes).entry(id.clone()).or_default())
    }

    fn snapshot(&self, id: &ServerId) -> (RunState, Vec<String>, Option<u32>, Option<Instant>) {
        lock(&self.runtimes)
            .get(id)
            .map_or((RunState::Stopped, Vec::new(), None, None), |rt| {
                let rt = lock(rt);
                (
                    rt.state,
                    rt.players.iter().cloned().collect(),
                    rt.child.as_ref().map(Child::id),
                    rt.started_at,
                )
            })
    }

    fn summarize(&self, id: &ServerId, entry: &Entry) -> ServerSummary {
        let (state, players, _, _) = self.snapshot(id);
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
        let (_, _, pid, started) = self.snapshot(&id);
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
            uptime_secs: started.map(|s| s.elapsed().as_secs()),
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

    // ---------------------------------------------------------------- processus

    /// Démarre un serveur.
    ///
    /// # Errors
    /// Déjà démarré, EULA non acceptée, Java absent, échec du lancement.
    pub fn start(&self, key: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        if !is_hytale(&entry) && !eula_accepted(&entry.dir) {
            return Err(Error::Invalid(format!(
                "l'EULA Minecraft n'est pas acceptée pour « {} » (https://aka.ms/MinecraftEULA) — accepte-la dans Configuration",
                entry.config.name
            )));
        }
        let java = self.java_for(&entry.config)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if guard.state.is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        // Épinglage CPU : `taskset` exécute ensuite Java dans le même processus (même PID).
        let mut cmd = entry.config.cpu.cores().map_or_else(
            || Command::new(&java),
            |cores| {
                let mut c = Command::new("taskset");
                c.arg("-c").arg(topology::format_cpu_list(cores)).arg(&java);
                c
            },
        );
        cmd.arg(format!("-Xms{}M", entry.config.memory.min_mb()))
            .arg(format!("-Xmx{}M", entry.config.memory.max_mb()))
            .args(&entry.config.jvm_args);
        match &entry.config.launch {
            Launch::Jar { jar } => cmd.arg("-jar").arg(jar).arg("nogui"),
            Launch::ArgsFile { args_file } => {
                cmd.arg(format!("@{}", args_file.display())).arg("nogui")
            }
            Launch::Hytale {
                jar,
                assets,
                port,
                auth,
                backup_minutes,
            } => cmd.args(hytale::launch_args(
                &entry.dir,
                jar,
                assets,
                *port,
                *auth,
                *backup_minutes,
            )),
        };
        cmd.current_dir(&entry.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().at(&java)?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        guard.stdin = child.stdin.take();
        guard.push(
            Stream::Mcsm,
            format!(
                "▶ Démarrage avec {} ({} Mio max)",
                java.display(),
                entry.config.memory.max_mb()
            ),
        );
        guard.child = Some(child);
        guard.state = RunState::Starting;
        guard.stop_requested = false;
        guard.stop_deadline = None;
        guard.started_at = Some(Instant::now());
        guard.players.clear();
        guard.auth_url = None;
        guard.auth_status = hytale::AuthStatus::Unknown;
        guard.persist_sent = false;
        guard.auth_file = is_hytale(&entry).then(|| entry.dir.join(hytale::AUTH_FILE));
        drop(guard);
        if let Some(out) = stdout {
            self.spawn_reader(Arc::clone(&rt), out, Stream::Out);
        }
        if let Some(err) = stderr {
            self.spawn_reader(Arc::clone(&rt), err, Stream::Err);
        }
        self.spawn_supervisor(id, rt);
        self.notify();
        Ok(())
    }

    fn spawn_reader(
        &self,
        rt: Arc<Mutex<Runtime>>,
        pipe: impl Read + Send + 'static,
        stream: Stream,
    ) {
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            let mut buf = Vec::new();
            while reader.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
                buf.clear();
                {
                    let mut guard = lock(&rt);
                    guard.apply(&line);
                    guard.push(stream, line);
                }
                if let Some(m) = me.upgrade() {
                    m.notify();
                }
            }
        });
    }

    fn spawn_supervisor(&self, id: ServerId, rt: Arc<Mutex<Runtime>>) {
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let restart = loop {
                std::thread::sleep(Duration::from_millis(300));
                if let Some(restart) = poll_exit(&rt) {
                    break restart;
                }
            };
            let Some(manager) = me.upgrade() else { return };
            manager.notify();
            let auto = manager
                .entry(&id.0)
                .is_ok_and(|(_, e)| e.config.auto_restart);
            if restart && auto {
                std::thread::sleep(Duration::from_secs(5));
                lock(&rt).push(Stream::Mcsm, "↻ Redémarrage automatique".into());
                if let Err(e) = manager.start(&id.0) {
                    lock(&rt).push(Stream::Mcsm, format!("✖ Redémarrage impossible : {e}"));
                }
            }
        });
    }

    /// Demande un arrêt propre (`stop`), tué après 60 s.
    ///
    /// # Errors
    /// Serveur inconnu ou non démarré.
    pub fn stop(&self, key: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if !guard.state.is_alive() {
            return Err(Error::NotRunning(entry.config.name));
        }
        guard.stop_requested = true;
        guard.state = RunState::Stopping;
        guard.stop_deadline = Instant::now().checked_add(STOP_GRACE);
        if guard.write_line("stop").is_err()
            && let Some(child) = guard.child.as_mut()
        {
            let _ = child.kill();
        }
        drop(guard);
        self.notify();
        Ok(())
    }

    /// Tue le processus immédiatement.
    ///
    /// # Errors
    /// Serveur inconnu ou non démarré.
    pub fn kill(&self, key: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        guard.stop_requested = true;
        let child = guard
            .child
            .as_mut()
            .ok_or(Error::NotRunning(entry.config.name))?;
        let _ = child.kill();
        drop(guard);
        Ok(())
    }

    /// Attend que le serveur atteigne `Running` (ou s'arrête). Renvoie l'état final.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn wait_ready(&self, key: &str, timeout: Duration) -> Result<RunState> {
        let (id, _) = self.entry(key)?;
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let (state, ..) = self.snapshot(&id);
            let timed_out = deadline.is_none_or(|d| Instant::now() >= d);
            if matches!(state, RunState::Running) || !state.is_alive() || timed_out {
                return Ok(state);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn wait_stopped(&self, id: &ServerId, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let (state, ..) = self.snapshot(id);
            if !state.is_alive() {
                return true;
            }
            if deadline.is_none_or(|d| Instant::now() >= d) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Arrête puis redémarre (bloquant).
    ///
    /// # Errors
    /// Voir [`Self::stop`] et [`Self::start`].
    pub fn restart(&self, key: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        if self.snapshot(&id).0.is_alive() {
            self.stop(key)?;
            if !self.wait_stopped(&id, STOP_GRACE.saturating_add(Duration::from_secs(5))) {
                return Err(Error::Invalid(format!(
                    "« {} » ne s'arrête pas",
                    entry.config.name
                )));
            }
        }
        self.start(key)
    }

    /// Envoie une commande à la console.
    ///
    /// # Errors
    /// Serveur inconnu ou non démarré.
    pub fn send_command(&self, key: &str, command: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let command = command.trim().trim_start_matches('/');
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if !guard.state.is_alive() {
            return Err(Error::NotRunning(entry.config.name));
        }
        guard.push(Stream::Mcsm, format!("> {command}"));
        guard.write_line(command).at(&entry.dir)?;
        drop(guard);
        self.notify();
        Ok(())
    }

    /// Lignes de console après `since` (exclu), au plus `max` dernières.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn logs(&self, key: &str, since: u64, max: usize) -> Result<Vec<LogLine>> {
        let (id, _) = self.entry(key)?;
        let rt = self.runtime(&id);
        let guard = lock(&rt);
        let fresh: Vec<LogLine> = guard
            .log
            .iter()
            .filter(|l| l.seq > since)
            .cloned()
            .collect();
        drop(guard);
        let skip = fresh.len().saturating_sub(max);
        Ok(fresh.into_iter().skip(skip).collect())
    }

    /// Lit `logs/latest.log` (utile quand le serveur a été lancé hors de MCSM).
    ///
    /// # Errors
    /// Serveur inconnu ou fichier absent.
    pub fn latest_log_file(&self, key: &str, max_lines: usize) -> Result<Vec<String>> {
        let (_, entry) = self.entry(key)?;
        let file = entry.dir.join("logs/latest.log");
        let text = std::fs::read_to_string(&file).at(&file)?;
        let lines: Vec<&str> = text.lines().collect();
        let skip = lines.len().saturating_sub(max_lines);
        Ok(lines.into_iter().skip(skip).map(str::to_owned).collect())
    }

    /// Arrête proprement tous les serveurs (fermeture de l'application).
    pub fn shutdown_all(&self, timeout: Duration) {
        let alive: Vec<ServerId> = lock(&self.registry)
            .iter()
            .map(|(id, _)| id.clone())
            .filter(|id| self.snapshot(id).0.is_alive())
            .collect();
        for id in &alive {
            let _ = self.stop(&id.0);
        }
        for id in &alive {
            if !self.wait_stopped(id, timeout) {
                let _ = self.kill(&id.0);
            }
        }
    }

    /// Nombre de serveurs en cours d'exécution.
    #[must_use]
    pub fn running_count(&self) -> usize {
        lock(&self.runtimes)
            .values()
            .filter(|rt| lock(rt).state.is_alive())
            .count()
    }

    // ---------------------------------------------------------------- création

    fn register(&self, dir: PathBuf, config: ServerConfig) -> ServerSummary {
        let id = lock(&self.registry).insert(dir.clone(), config.clone());
        self.notify();
        self.summarize(&id, &Entry { dir, config })
    }

    /// Crée un serveur (bloquant, peut durer plusieurs minutes).
    ///
    /// # Errors
    /// Voir [`install::create`].
    pub fn create(&self, spec: &CreateSpec, step: &dyn Fn(&str)) -> Result<ServerSummary> {
        let (dir, config) = install::create(
            &self.paths.servers_dir,
            &self.paths.cache_dir,
            &self.javas(),
            spec,
            step,
        )?;
        Ok(self.register(dir, config))
    }

    /// Importe un `.mrpack` local.
    ///
    /// # Errors
    /// Voir [`mrpack::import`].
    pub fn import_mrpack(
        &self,
        pack: &Path,
        name: Option<&str>,
        memory_mb: Option<u32>,
        accept_eula: bool,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        let (dir, config) = mrpack::import(
            &self.paths,
            &self.javas(),
            pack,
            name,
            memory_mb,
            accept_eula,
            step,
        )?;
        Ok(self.register(dir, config))
    }

    /// Télécharge un modpack depuis Modrinth et l'importe.
    ///
    /// # Errors
    /// Voir [`mrpack::download_from_modrinth`] et [`Self::import_mrpack`].
    pub fn import_modrinth_pack(
        &self,
        project: &str,
        mc: Option<&str>,
        name: Option<&str>,
        memory_mb: Option<u32>,
        accept_eula: bool,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        let pack = mrpack::download_from_modrinth(project, mc, &self.paths.cache_dir, step)?;
        let result = self.import_mrpack(&pack, name, memory_mb, accept_eula, step);
        let _ = std::fs::remove_file(&pack);
        result
    }

    /// Enregistre un serveur existant (dossier quelconque).
    ///
    /// # Errors
    /// Dossier invalide ou rien de lançable.
    pub fn import_existing(&self, dir: &Path, name: Option<&str>) -> Result<ServerSummary> {
        let dir = dir.canonicalize().at(dir)?;
        let fallback = dir.file_name().map_or_else(
            || "Serveur importé".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let config = registry::guess_existing(&dir, name.unwrap_or(&fallback))?;
        if !dir.starts_with(&self.paths.servers_dir) {
            self.update_global(|g| {
                if !g.imported.contains(&dir) {
                    g.imported.push(dir.clone());
                }
            })?;
        }
        Ok(self.register(dir, config))
    }

    /// Retire un serveur ; supprime ses fichiers seulement s'il est géré par MCSM.
    ///
    /// # Errors
    /// Serveur en marche, inconnu, ou erreur de suppression.
    pub fn delete(&self, key: &str, delete_files: bool) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        if self.snapshot(&id).0.is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        lock(&self.registry).remove(&id);
        lock(&self.runtimes).remove(&id);
        self.update_global(|g| g.imported.retain(|d| d != &entry.dir))?;
        if delete_files && entry.dir.starts_with(&self.paths.servers_dir) {
            std::fs::remove_dir_all(&entry.dir).at(&entry.dir)?;
        }
        self.notify();
        Ok(())
    }

    // ---------------------------------------------------------------- Hytale

    fn hytale_entry(&self, key: &str) -> Result<(ServerId, Entry)> {
        let (id, entry) = self.entry(key)?;
        if is_hytale(&entry) {
            Ok((id, entry))
        } else {
            Err(Error::Invalid(format!(
                "« {} » n'est pas un serveur Hytale",
                entry.config.name
            )))
        }
    }

    /// Lance l'authentification « device » d'un serveur Hytale démarré. Une fois l'autorisation
    /// accordée, MCSM envoie `auth persistence Encrypted` pour que les identifiants survivent
    /// aux redémarrages (l'envoyer avant la connexion ne sauvegarde rien).
    ///
    /// # Errors
    /// Pas un serveur Hytale, ou serveur arrêté.
    pub fn hytale_login(&self, key: &str) -> Result<()> {
        let (id, entry) = self.hytale_entry(key)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if !guard.state.is_alive() {
            return Err(Error::NotRunning(entry.config.name));
        }
        guard.push(
            Stream::Mcsm,
            "🔑 Authentification Hytale demandée — les identifiants seront enregistrés chiffrés dès l'autorisation".into(),
        );
        guard.push(Stream::Mcsm, "> auth login device".into());
        guard.persist_sent = false;
        guard
            .write_line("auth login device")
            .map_err(|e| Error::Io {
                path: entry.dir.clone(),
                source: e,
            })?;
        drop(guard);
        self.notify();
        Ok(())
    }

    /// Modifie les options de lancement Hytale (port UDP, authentification, sauvegardes).
    ///
    /// # Errors
    /// Pas un serveur Hytale ou erreur d'écriture.
    pub fn configure_hytale(
        &self,
        key: &str,
        new_port: Option<u16>,
        new_auth: Option<HytaleAuth>,
        new_backup: Option<u32>,
    ) -> Result<ServerConfig> {
        let (id, mut entry) = self.hytale_entry(key)?;
        if let Launch::Hytale {
            port,
            auth,
            backup_minutes,
            ..
        } = &mut entry.config.launch
        {
            if let Some(p) = new_port {
                if p == 0 {
                    return Err(Error::Invalid("port 0 invalide".into()));
                }
                *port = p;
            }
            if let Some(a) = new_auth {
                *auth = a;
            }
            if let Some(minutes) = new_backup {
                *backup_minutes = Some(minutes).filter(|m| *m > 0);
            }
        }
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config.clone();
        }
        self.notify();
        Ok(entry.config)
    }

    /// Met à jour un serveur Hytale arrêté (téléchargeur officiel, configs conservées).
    ///
    /// # Errors
    /// Serveur démarré, pas Hytale, ou échec du téléchargeur.
    pub fn update_hytale(&self, key: &str, step: &dyn Fn(&str)) -> Result<String> {
        let (id, mut entry) = self.hytale_entry(key)?;
        if self.snapshot(&id).0.is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        let message = hytale::update(&self.paths.cache_dir, &entry.dir, &mut entry.config, step)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config;
        }
        self.notify();
        Ok(message)
    }

    // ---------------------------------------------------------------- configuration

    /// Accepte l'EULA Minecraft pour ce serveur.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur d'écriture.
    pub fn accept_eula(&self, key: &str) -> Result<()> {
        let (_, entry) = self.entry(key)?;
        let file = entry.dir.join("eula.txt");
        std::fs::write(
            &file,
            "# Acceptée via MCSM — https://aka.ms/MinecraftEULA\neula=true\n",
        )
        .at(&file)
    }

    /// Contenu de `server.properties`.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn properties(&self, key: &str) -> Result<Vec<(String, String)>> {
        let (_, entry) = self.entry(key)?;
        if is_hytale(&entry) {
            return std::fs::read_to_string(entry.dir.join(hytale::CONFIG))
                .map_or_else(|_| Ok(Vec::new()), |t| hytale::json_properties(&t));
        }
        let text = std::fs::read_to_string(entry.dir.join("server.properties")).unwrap_or_default();
        Ok(Properties::parse(&text)
            .entries()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect())
    }

    /// Modifie des clés de `server.properties` (pris en compte au prochain démarrage).
    ///
    /// # Errors
    /// Serveur inconnu, clé invalide ou erreur d'écriture.
    pub fn set_properties(&self, key: &str, changes: &[(String, String)]) -> Result<()> {
        let (_, entry) = self.entry(key)?;
        if let Some((bad, _)) = changes
            .iter()
            .find(|(k, v)| k.is_empty() || k.contains(['=', '\n']) || v.contains('\n'))
        {
            return Err(Error::Invalid(format!("propriété invalide : {bad:?}")));
        }
        if is_hytale(&entry) {
            let file = entry.dir.join(hytale::CONFIG);
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let out = hytale::apply_json_properties(&text, changes)?;
            std::fs::write(&file, out).at(&file)?;
            self.notify();
            return Ok(());
        }
        let file = entry.dir.join("server.properties");
        let mut props = Properties::parse(&std::fs::read_to_string(&file).unwrap_or_default());
        for (k, v) in changes {
            props.set(k, v);
        }
        std::fs::write(&file, props.render()).at(&file)?;
        self.notify();
        Ok(())
    }

    /// Met à jour mémoire / Java / arguments / redémarrage auto.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur d'écriture.
    pub fn update_settings(&self, key: &str, settings: Settings) -> Result<()> {
        let (id, mut entry) = self.entry(key)?;
        entry.config.memory = settings.memory;
        entry.config.java_path = settings.java_path.filter(|p| !p.as_os_str().is_empty());
        entry.config.jvm_args = settings.jvm_args;
        entry.config.auto_restart = settings.auto_restart;
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config;
        }
        self.notify();
        Ok(())
    }

    // ---------------------------------------------------------------- mods / plugins

    fn content_dir(&self, key: &str) -> Result<(Entry, ContentKind, PathBuf)> {
        let (_, entry) = self.entry(key)?;
        let kind = content_kind(&entry).ok_or_else(|| {
            Error::Invalid(format!(
                "« {} » est un serveur {} : pas de mods ni de plugins",
                entry.config.name,
                entry.config.flavor.kind()
            ))
        })?;
        let dir = entry.dir.join(kind.dir());
        std::fs::create_dir_all(&dir).at(&dir)?;
        Ok((entry, kind, dir))
    }

    /// Mods ou plugins installés.
    ///
    /// # Errors
    /// Serveur inconnu ou sans support de contenu.
    pub fn content(&self, key: &str) -> Result<Vec<ContentItem>> {
        let (_, _, dir) = self.content_dir(key)?;
        let mut items: Vec<ContentItem> = std::fs::read_dir(&dir)
            .at(&dir)?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let size = e.metadata().map_or(0, |m| m.len());
                name.strip_suffix(".disabled")
                    .filter(|base| is_content_file(base))
                    .map(|base| (base.to_owned(), false))
                    .or_else(|| is_content_file(&name).then(|| (name.clone(), true)))
                    .map(|(file, enabled)| ContentItem {
                        file,
                        enabled,
                        size_bytes: size,
                    })
            })
            .collect();
        items.sort_by_key(|i| i.file.to_ascii_lowercase());
        Ok(items)
    }

    fn content_file(dir: &Path, file: &str) -> Result<(PathBuf, PathBuf)> {
        if file.contains(['/', '\\']) || !is_content_file(file) {
            return Err(Error::UnsafePath(file.to_owned()));
        }
        Ok((dir.join(file), dir.join(format!("{file}.disabled"))))
    }

    /// Active / désactive un mod (renommage `.jar.disabled`).
    ///
    /// # Errors
    /// Fichier invalide ou introuvable.
    pub fn set_content_enabled(&self, key: &str, file: &str, enabled: bool) -> Result<()> {
        let (_, _, dir) = self.content_dir(key)?;
        let (on, off) = Self::content_file(&dir, file)?;
        let (from, to) = if enabled { (off, on) } else { (on, off) };
        if from.exists() {
            std::fs::rename(&from, &to).at(&from)?;
        }
        self.notify();
        Ok(())
    }

    /// Ajoute un fichier de mod / plugin fourni tel quel (ex. un `.zip` `CurseForge` pour Hytale).
    ///
    /// # Errors
    /// Nom de fichier invalide ou erreur d'écriture.
    pub fn add_content_file(&self, key: &str, file: &str, bytes: &[u8]) -> Result<String> {
        let (_, _, dir) = self.content_dir(key)?;
        let (dest, disabled) = Self::content_file(&dir, file)?;
        let part = dest.with_extension("mcsm-part");
        std::fs::write(&part, bytes).at(&part)?;
        std::fs::rename(&part, &dest).at(&dest)?;
        if disabled.exists() {
            std::fs::remove_file(&disabled).at(&disabled)?;
        }
        self.notify();
        Ok(file.to_owned())
    }

    /// Supprime un mod / plugin.
    ///
    /// # Errors
    /// Fichier invalide ou erreur de suppression.
    pub fn remove_content(&self, key: &str, file: &str) -> Result<()> {
        let (_, _, dir) = self.content_dir(key)?;
        let paths: [PathBuf; 2] = Self::content_file(&dir, file)?.into();
        for path in paths.iter().filter(|p| p.exists()) {
            std::fs::remove_file(path).at(path)?;
        }
        self.notify();
        Ok(())
    }

    /// Recherche sur Modrinth des mods/plugins compatibles avec ce serveur.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur réseau.
    pub fn search_content(&self, key: &str, query: &str) -> Result<Vec<modrinth::Hit>> {
        let (entry, kind, _) = self.content_dir(key)?;
        no_modrinth_for_hytale(&entry)?;
        let flavor = entry.config.flavor.kind();
        let mc = (entry.config.mc_version != "?").then_some(entry.config.mc_version.as_str());
        modrinth::search(
            query,
            kind.modrinth_type(),
            flavor.modrinth_loaders(),
            mc,
            20,
        )
    }

    /// Installe un projet Modrinth (et ses dépendances obligatoires).
    ///
    /// # Errors
    /// Projet incompatible, erreur réseau.
    pub fn install_content(
        &self,
        key: &str,
        project: &str,
        step: &dyn Fn(&str),
    ) -> Result<Vec<String>> {
        let (entry, _, dir) = self.content_dir(key)?;
        no_modrinth_for_hytale(&entry)?;
        let loaders = entry.config.flavor.kind().modrinth_loaders();
        let installed = modrinth::install(&dir, project, loaders, &entry.config.mc_version, step)?;
        self.notify();
        Ok(installed)
    }

    // ---------------------------------------------------------------- fichiers

    fn file_roots(&self, key: &str) -> Result<(PathBuf, PathBuf)> {
        let (id, entry) = self.entry(key)?;
        Ok((entry.dir, self.backup_dir(&id).join("history")))
    }

    /// Liste les fichiers d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::list`].
    pub fn list_files(
        &self,
        key: &str,
        path: Option<&str>,
        recursive: bool,
    ) -> Result<Vec<files::FileEntry>> {
        let (root, _) = self.file_roots(key)?;
        files::list(&root, path, recursive)
    }

    /// Lit un fichier texte d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::read`].
    pub fn read_file(&self, key: &str, path: &str) -> Result<files::FileText> {
        let (root, _) = self.file_roots(key)?;
        files::read(&root, path)
    }

    /// Écrit un fichier texte d'un serveur (ancienne version historisée).
    ///
    /// # Errors
    /// Voir [`files::write`].
    pub fn write_file(&self, key: &str, path: &str, content: &str) -> Result<files::Written> {
        let (root, history) = self.file_roots(key)?;
        let written = files::write(&root, &history, path, content)?;
        self.notify();
        Ok(written)
    }

    /// Remplace une occurrence unique dans un fichier d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::edit`].
    pub fn edit_file(&self, key: &str, path: &str, old: &str, new: &str) -> Result<files::Written> {
        let (root, history) = self.file_roots(key)?;
        let written = files::edit(&root, &history, path, old, new)?;
        self.notify();
        Ok(written)
    }

    /// Supprime un fichier d'un serveur (copie dans l'historique).
    ///
    /// # Errors
    /// Voir [`files::delete`].
    pub fn delete_file(&self, key: &str, path: &str) -> Result<Option<PathBuf>> {
        let (root, history) = self.file_roots(key)?;
        let saved = files::delete(&root, &history, path)?;
        self.notify();
        Ok(saved)
    }

    // ---------------------------------------------------------------- sauvegardes

    fn backup_dir(&self, id: &ServerId) -> PathBuf {
        self.paths.backups_dir.join(&id.0)
    }

    /// Sauvegarde zip (flush du monde si le serveur tourne).
    ///
    /// # Errors
    /// Erreur d'E/S.
    pub fn backup(&self, key: &str, step: &dyn Fn(&str)) -> Result<PathBuf> {
        let (id, entry) = self.entry(key)?;
        let live = self.snapshot(&id).0 == RunState::Running;
        if live {
            step("Sauvegarde du monde en cours (save-all)");
            let _ = self.send_command(key, "save-off");
            let _ = self.send_command(key, "save-all flush");
            std::thread::sleep(Duration::from_secs(5));
        }
        step("Compression");
        let result = backup::create(&entry.dir, &self.backup_dir(&id), &id.0);
        if live {
            let _ = self.send_command(key, "save-on");
        }
        result
    }

    /// Sauvegardes existantes.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn backups(&self, key: &str) -> Result<Vec<BackupInfo>> {
        let (id, _) = self.entry(key)?;
        Ok(backup::list(&self.backup_dir(&id)))
    }

    // ---------------------------------------------------------------- tâches

    fn set_job(&self, id: u64, status: JobStatus) {
        if let Some(job) = lock(&self.jobs).iter_mut().find(|j| j.id == id) {
            job.status = status;
        }
        self.notify();
    }

    fn new_job(&self, title: String) -> u64 {
        let id = self.next_job.fetch_add(1, Ordering::Relaxed);
        lock(&self.jobs).push(JobInfo {
            id,
            title,
            status: JobStatus::Running {
                step: "En attente".into(),
            },
        });
        self.notify();
        id
    }

    /// Exécute `f` dans un thread en publiant sa progression comme tâche.
    pub fn spawn_job<F>(&self, title: impl Into<String>, f: F) -> u64
    where
        F: FnOnce(&Self, &dyn Fn(&str)) -> Result<String> + Send + 'static,
    {
        let id = self.new_job(title.into());
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let Some(manager) = me.upgrade() else { return };
            let step = |s: &str| manager.set_job(id, JobStatus::Running { step: s.to_owned() });
            let status = match f(&manager, &step) {
                Ok(message) => JobStatus::Done { message },
                Err(e) => JobStatus::Failed {
                    error: e.to_string(),
                },
            };
            manager.set_job(id, status);
        });
        id
    }

    /// Exécute `f` dans le thread courant en la publiant comme tâche (appels de Claude).
    ///
    /// # Errors
    /// Celles de `f`.
    pub fn tracked<T>(
        &self,
        title: impl Into<String>,
        f: impl FnOnce(&dyn Fn(&str)) -> Result<T>,
    ) -> Result<T> {
        let id = self.new_job(title.into());
        let step = |s: &str| self.set_job(id, JobStatus::Running { step: s.to_owned() });
        let result = f(&step);
        self.set_job(
            id,
            match &result {
                Ok(_) => JobStatus::Done {
                    message: "Terminé".into(),
                },
                Err(e) => JobStatus::Failed {
                    error: e.to_string(),
                },
            },
        );
        result
    }

    /// Tâches connues.
    #[must_use]
    pub fn jobs(&self) -> Vec<JobInfo> {
        lock(&self.jobs).clone()
    }

    /// Oublie les tâches terminées.
    pub fn clear_finished_jobs(&self) {
        lock(&self.jobs).retain(|j| matches!(j.status, JobStatus::Running { .. }));
    }
}

/// Vérifie la fin du processus ; `Some(redémarrer ?)` s'il s'est terminé.
fn poll_exit(rt: &Mutex<Runtime>) -> Option<bool> {
    let mut guard = lock(rt);
    if guard.stop_deadline.is_some_and(|d| Instant::now() >= d) {
        guard.push(Stream::Mcsm, "⚠ Arrêt trop long, processus tué".into());
        if let Some(child) = guard.child.as_mut() {
            let _ = child.kill();
        }
        guard.stop_deadline = None;
    }
    let exited = guard.child.as_mut().map_or(Ok(Some(None)), |c| {
        c.try_wait().map(|s| s.map(|st| st.code()))
    });
    let Ok(Some(code)) = exited else {
        return None;
    };
    guard.child = None;
    guard.stdin = None;
    guard.players.clear();
    guard.started_at = None;
    let clean = guard.stop_requested || code == Some(0);
    guard.state = if clean {
        RunState::Stopped
    } else {
        RunState::Crashed { code }
    };
    guard.push(
        Stream::Mcsm,
        if clean {
            "■ Serveur arrêté".into()
        } else {
            format!("✖ Le serveur s'est arrêté brutalement (code {code:?})")
        },
    );
    let restarts = guard.restarts;
    if !clean {
        guard.restarts = restarts.saturating_add(1);
    }
    drop(guard);
    Some(!clean && restarts < MAX_AUTO_RESTARTS)
}

/// Fichier de mod / plugin reconnu (`.jar`, ou `.zip` pour Hytale).
fn is_content_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("jar") || x.eq_ignore_ascii_case("zip"))
}

fn no_modrinth_for_hytale(entry: &Entry) -> Result<()> {
    if is_hytale(entry) {
        Err(Error::Invalid(
            "Modrinth ne distribue pas de mods Hytale : ajoute les .zip/.jar (ex. CurseForge) avec add_content_file ou dans mods/".into(),
        ))
    } else {
        Ok(())
    }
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
