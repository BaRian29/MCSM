//! Mesure des ressources **allouées** à un serveur : CPU rapporté aux cœurs autorisés
//! (détail par thread Java et par cœur), heap/GC de la JVM, E/S disque, stockage.
//!
//! Sources : `/proc/<pid>/{stat,status,io,task/*}`, `/proc/stat`, et le fichier de compteurs
//! `hsperfdata` de la JVM (lecture passive, sans surcoût). Repli sur `jcmd GC.heap_info`
//! quand les compteurs partagés sont désactivés (`-XX:+PerfDisableSharedMem`, flags d'Aikar).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

mod diagnose;
mod jvm;
mod procfs;
mod storage;
mod threads;

pub use diagnose::{Finding, Severity, diagnose};
pub use jvm::{Counter, Heap, gc_seconds, heap_from_hsperf, parse_hsperf, parse_jcmd_heap};
pub use procfs::{Status, parse_io, parse_proc_stat, parse_status, parse_task_stat};
pub(crate) use storage::dir_size;
pub use storage::{Storage, disk_free, storage};
pub use threads::{Activity, WorldLoad, abbreviated, comm_matches, parse_thread_dump};

use jvm::{heap_from_jcmd, read_hsperf, run_jcmd};
use threads::{COMM_LEN, worlds};

/// Période d'échantillonnage.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
/// Historique conservé (6 minutes).
const HISTORY: usize = 180;
/// `USER_HZ` exposé par `/proc` sur Linux.
const USER_HZ: f64 = 100.0;
const TOP_THREADS: usize = 40;
const JCMD_EVERY: Duration = Duration::from_secs(10);
/// Intervalle minimal entre deux vidages de threads (`jcmd Thread.print` marque une courte
/// pause de la JVM) : uniquement quand de nouveaux threads ont un nom noyau tronqué.
const NAMES_EVERY: Duration = Duration::from_secs(60);
/// Nouvel essai après un vidage échoué (JVM encore en démarrage, jcmd absent…).
const NAMES_RETRY: Duration = Duration::from_secs(15);

/// Conversion `u64` → `f64` sans `as` (précision suffisante pour des compteurs).
#[must_use]
pub fn to_f64(v: u64) -> f64 {
    u32::try_from(v).map_or_else(
        |_| {
            let hi = u32::try_from(v.checked_shr(32).unwrap_or(0)).unwrap_or(u32::MAX);
            let lo = u32::try_from(v & 0xFFFF_FFFF).unwrap_or(u32::MAX);
            f64::from(hi).mul_add(4_294_967_296.0, f64::from(lo))
        },
        f64::from,
    )
}

fn i64_to_f64(v: i64) -> f64 {
    to_f64(u64::try_from(v).unwrap_or(0))
}

// ---------------------------------------------------------------- mesures exposées

/// Usage d'un thread pendant la dernière période.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadUsage {
    pub tid: u32,
    pub name: String,
    pub activity: Activity,
    /// En % d'un cœur (100 = un cœur entier).
    pub cpu_pct: f64,
    /// Dernier processeur logique utilisé.
    pub cpu: Option<u32>,
}

/// Charge d'un processeur logique.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreUsage {
    pub cpu: u32,
    /// Le serveur a-t-il le droit d'utiliser ce cœur ?
    pub allowed: bool,
    /// Charge totale du cœur (tous programmes), en %.
    pub total_pct: f64,
    /// Part attribuable au serveur (threads vus sur ce cœur), en %.
    pub server_pct: f64,
    /// Threads du serveur les plus actifs sur ce cœur.
    pub threads: Vec<String>,
}

/// Un point d'historique.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Horodatage Unix (s).
    pub at: u64,
    /// Charge par rapport aux cœurs alloués (100 = tous saturés).
    pub cpu_pct: f64,
    /// Charge du thread de tick, en % d'un cœur.
    pub tick_pct: f64,
    pub rss_mb: u64,
    pub heap_used_mb: Option<u64>,
    /// Part du temps passée en GC sur la période, en %.
    pub gc_pct: Option<f64>,
    pub disk_read_kbps: f64,
    pub disk_write_kbps: f64,
}

/// Instantané complet d'un serveur en marche.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Live {
    pub pid: u32,
    pub allowed_cpus: Vec<u32>,
    /// Cœurs effectivement utilisés (1.5 = un cœur et demi).
    pub cores_used: f64,
    pub threads_total: u32,
    pub heap: Option<Heap>,
    pub current: Sample,
    /// Charge par activité, en % d'un cœur.
    pub activities: Vec<(Activity, f64)>,
    /// Charge par monde (Hytale ; vide pour Minecraft).
    #[serde(default)]
    pub worlds: Vec<WorldLoad>,
    pub cores: Vec<CoreUsage>,
    pub threads: Vec<ThreadUsage>,
    pub history: Vec<Sample>,
}

/// Suivi d'un processus entre deux échantillons.
#[derive(Debug)]
pub struct Tracker {
    pid: u32,
    java: Option<PathBuf>,
    last: Option<(Instant, u64)>,
    threads: HashMap<u32, u64>,
    io: Option<(u64, u64)>,
    cores: BTreeMap<u32, (u64, u64)>,
    gc: Option<f64>,
    jcmd: Option<(Instant, Option<Heap>)>,
    /// Vrais noms Java des threads dont le nom noyau est tronqué ou abrégé.
    names: HashMap<u32, String>,
    /// Vidage de threads en cours ou dernier terminé.
    names_job: Option<NamesJob>,
    history: VecDeque<Sample>,
}

/// Vidage de threads (`jcmd Thread.print`) exécuté en arrière-plan.
#[derive(Debug)]
enum NamesJob {
    /// En cours ; `requested` : threads présents à la demande.
    Running {
        reply: mpsc::Receiver<HashMap<u32, String>>,
        requested: HashSet<u32>,
    },
    /// Terminé (réussi ou non) à `at`.
    Done { at: Instant, ok: bool },
}

impl NamesJob {
    /// Un nouveau vidage peut-il être lancé ?
    fn due(&self) -> bool {
        match self {
            Self::Running { .. } => false,
            Self::Done { at, ok } => at.elapsed() >= if *ok { NAMES_EVERY } else { NAMES_RETRY },
        }
    }
}

/// Le nom noyau peut-il cacher un nom plus long ?
fn ambiguous(comm: &str) -> bool {
    comm.len() == COMM_LEN || abbreviated(comm).is_some()
}

fn proc_path(pid: u32, rel: &str) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}/{rel}"))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn pct(delta_ticks: u64, secs: f64) -> f64 {
    if secs <= 0.0 {
        0.0
    } else {
        to_f64(delta_ticks) / USER_HZ / secs * 100.0
    }
}

impl Tracker {
    /// Commence le suivi d'un processus.
    #[must_use]
    pub fn new(pid: u32, java: Option<PathBuf>) -> Self {
        Self {
            pid,
            java,
            last: None,
            threads: HashMap::new(),
            io: None,
            cores: BTreeMap::new(),
            gc: None,
            jcmd: None,
            names: HashMap::new(),
            names_job: None,
            history: VecDeque::with_capacity(HISTORY),
        }
    }

    /// PID suivi.
    #[must_use]
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    fn heap(&mut self, perf: Option<&BTreeMap<String, Counter>>) -> Option<Heap> {
        if let Some(h) = perf.and_then(heap_from_hsperf) {
            return Some(h);
        }
        let due = self
            .jcmd
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() >= JCMD_EVERY);
        if due {
            let heap = self
                .java
                .as_deref()
                .and_then(|j| heap_from_jcmd(j, self.pid));
            self.jcmd = Some((Instant::now(), heap));
        }
        self.jcmd.as_ref().and_then(|(_, h)| h.clone())
    }

    /// Met à jour les vrais noms des threads (vidage `jcmd` en arrière-plan, sans bloquer
    /// l'échantillonnage) ; `comms` : threads présents et leur nom noyau.
    fn refresh_names(&mut self, comms: &[(u32, String)]) {
        self.names_job = match self.names_job.take() {
            Some(NamesJob::Running { reply, requested }) => match reply.try_recv() {
                Err(mpsc::TryRecvError::Empty) => Some(NamesJob::Running { reply, requested }),
                result => {
                    // Échec (JVM pas prête, jcmd absent) : nouvel essai plus tard.
                    let ok = result.is_ok();
                    if let Ok(found) = result {
                        // Résolus : vrai nom. Présents à la demande mais absents du vidage :
                        // nom noyau, pour ne pas redemander. Apparus depuis : redemandés plus tard.
                        self.names.extend(comms.iter().filter_map(|(tid, comm)| {
                            found
                                .get(tid)
                                .filter(|n| comm_matches(comm, n))
                                .or_else(|| requested.contains(tid).then_some(comm))
                                .map(|n| (*tid, n.clone()))
                        }));
                    }
                    Some(NamesJob::Done {
                        at: Instant::now(),
                        ok,
                    })
                }
            },
            other => other,
        };
        let present: HashMap<u32, &str> = comms.iter().map(|(t, c)| (*t, c.as_str())).collect();
        self.names
            .retain(|tid, name| present.get(tid).is_some_and(|c| comm_matches(c, name)));
        let unresolved = comms
            .iter()
            .any(|(tid, comm)| ambiguous(comm) && !self.names.contains_key(tid));
        let due = self.names_job.as_ref().is_none_or(NamesJob::due);
        if let Some(java) = self.java.clone().filter(|_| unresolved && due) {
            let (tx, reply) = mpsc::channel();
            let pid = self.pid;
            let spawned = std::thread::Builder::new()
                .name("mcsm-jcmd".into())
                .spawn(move || {
                    if let Some(dump) = run_jcmd(&java, pid, "Thread.print") {
                        // Ignoré volontairement : le suivi a pu disparaître (serveur arrêté).
                        let _ = tx.send(parse_thread_dump(&dump));
                    }
                });
            self.names_job = Some(if spawned.is_ok() {
                NamesJob::Running {
                    reply,
                    requested: present.keys().copied().collect(),
                }
            } else {
                NamesJob::Done {
                    at: Instant::now(),
                    ok: false,
                }
            });
        }
    }

    fn sample_threads(&mut self, secs: f64) -> Option<Vec<ThreadUsage>> {
        let raw: Vec<(u32, u64, Option<u32>, String)> =
            std::fs::read_dir(proc_path(self.pid, "task"))
                .ok()?
                .flatten()
                .filter_map(|e| {
                    let tid: u32 = e.file_name().to_string_lossy().parse().ok()?;
                    let (ticks, cpu) =
                        parse_task_stat(&std::fs::read_to_string(e.path().join("stat")).ok()?)?;
                    let comm = std::fs::read_to_string(e.path().join("comm"))
                        .unwrap_or_default()
                        .trim()
                        .to_owned();
                    Some((tid, ticks, cpu, comm))
                })
                .collect();
        let comms: Vec<(u32, String)> = raw.iter().map(|(t, _, _, c)| (*t, c.clone())).collect();
        self.refresh_names(&comms);
        let mut threads: Vec<ThreadUsage> = raw
            .iter()
            .map(|(tid, ticks, cpu, comm)| {
                let before = self.threads.get(tid).copied().unwrap_or(*ticks);
                let name = self.names.get(tid).unwrap_or(comm).clone();
                ThreadUsage {
                    tid: *tid,
                    activity: Activity::of_thread(&name),
                    name,
                    cpu_pct: pct(ticks.saturating_sub(before), secs),
                    cpu: *cpu,
                }
            })
            .collect();
        self.threads = raw.iter().map(|(t, ticks, _, _)| (*t, *ticks)).collect();
        threads.sort_by(|a, b| b.cpu_pct.total_cmp(&a.cpu_pct));
        Some(threads)
    }

    fn sample_cores(&mut self, threads: &[ThreadUsage], allowed: &[u32]) -> Vec<CoreUsage> {
        let now = std::fs::read_to_string("/proc/stat")
            .map(|t| parse_proc_stat(&t))
            .unwrap_or_default();
        let cores = now
            .iter()
            .map(|(cpu, (busy, total))| {
                let (pb, pt) = self.cores.get(cpu).copied().unwrap_or((*busy, *total));
                let dt = total.saturating_sub(pt);
                let total_pct = if dt == 0 {
                    0.0
                } else {
                    to_f64(busy.saturating_sub(pb)) / to_f64(dt) * 100.0
                };
                let on_core: Vec<&ThreadUsage> = threads
                    .iter()
                    .filter(|t| t.cpu == Some(*cpu) && t.cpu_pct > 0.5)
                    .collect();
                CoreUsage {
                    cpu: *cpu,
                    allowed: allowed.is_empty() || allowed.contains(cpu),
                    total_pct,
                    // Attribution approximative (dernier cœur vu par thread) : bornée par la charge mesurée.
                    // `+ 0.0` normalise un éventuel -0.0 (somme vide).
                    server_pct: on_core
                        .iter()
                        .map(|t| t.cpu_pct)
                        .sum::<f64>()
                        .clamp(0.0, total_pct.max(0.0))
                        + 0.0,
                    threads: on_core.iter().take(3).map(|t| t.name.clone()).collect(),
                }
            })
            .collect();
        self.cores = now;
        cores
    }

    fn sample_io(&mut self, secs: f64) -> (f64, f64) {
        let now = std::fs::read_to_string(proc_path(self.pid, "io"))
            .map(|t| parse_io(&t))
            .ok();
        let rates = match (self.io, now) {
            (Some((r0, w0)), Some((r1, w1))) if secs > 0.0 => (
                to_f64(r1.saturating_sub(r0)) / 1024.0 / secs,
                to_f64(w1.saturating_sub(w0)) / 1024.0 / secs,
            ),
            _ => (0.0, 0.0),
        };
        self.io = now;
        rates
    }

    fn sample_jvm(&mut self, secs: f64) -> (Option<Heap>, Option<f64>) {
        let perf = read_hsperf(self.pid);
        let gc_now = perf.as_ref().and_then(gc_seconds);
        let gc_pct = match (self.gc, gc_now) {
            (Some(g0), Some(g1)) if secs > 0.0 => {
                Some(((g1 - g0) / secs * 100.0).clamp(0.0, 100.0))
            }
            _ => None,
        };
        self.gc = gc_now;
        (self.heap(perf.as_ref()), gc_pct)
    }

    /// Prend un échantillon. `None` si le processus a disparu.
    pub fn sample(&mut self) -> Option<Live> {
        let now = Instant::now();
        let (proc_ticks, _) =
            parse_task_stat(&std::fs::read_to_string(proc_path(self.pid, "stat")).ok()?)?;
        let status = parse_status(&std::fs::read_to_string(proc_path(self.pid, "status")).ok()?);
        let secs = self
            .last
            .map_or(0.0, |(t, _)| now.duration_since(t).as_secs_f64());
        let mut threads = self.sample_threads(secs)?;
        let cores = self.sample_cores(&threads, &status.cpus_allowed);
        let activities = activities(&threads);
        let worlds = worlds(&threads);
        let proc_pct = self.last.map_or(0.0, |(_, before)| {
            pct(proc_ticks.saturating_sub(before), secs)
        });
        let n_allowed = to_f64(u64::try_from(status.cpus_allowed.len().max(1)).unwrap_or(1));
        self.last = Some((now, proc_ticks));
        let (disk_read_kbps, disk_write_kbps) = self.sample_io(secs);
        let (heap, gc_pct) = self.sample_jvm(secs);
        let current = Sample {
            at: now_unix(),
            cpu_pct: (proc_pct / n_allowed).clamp(0.0, 100.0),
            // Boucle de tick la plus chargée (Hytale en a une par monde).
            tick_pct: threads
                .iter()
                .filter(|t| t.activity == Activity::Tick)
                .map(|t| t.cpu_pct)
                .fold(0.0, f64::max),
            rss_mb: status.rss_kb / 1024,
            heap_used_mb: heap.as_ref().map(|h| h.used_mb),
            gc_pct,
            disk_read_kbps,
            disk_write_kbps,
        };
        if secs > 0.0 {
            if self.history.len() >= HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(current.clone());
        }
        threads.truncate(TOP_THREADS);
        Some(Live {
            pid: self.pid,
            allowed_cpus: status.cpus_allowed,
            cores_used: proc_pct / 100.0,
            threads_total: status.threads,
            heap,
            current,
            activities,
            worlds,
            cores,
            threads,
            history: self.history.iter().cloned().collect(),
        })
    }
}

/// Charge cumulée par activité, triée décroissante (en % d'un cœur).
fn activities(threads: &[ThreadUsage]) -> Vec<(Activity, f64)> {
    let mut by: BTreeMap<Activity, f64> = BTreeMap::new();
    for t in threads {
        *by.entry(t.activity).or_insert(0.0) += t.cpu_pct;
    }
    let mut out: Vec<(Activity, f64)> = by.into_iter().collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}
