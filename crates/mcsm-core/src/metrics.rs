//! Mesure des ressources **allouées** à un serveur : CPU rapporté aux cœurs autorisés
//! (détail par thread Java et par cœur), heap/GC de la JVM, E/S disque, stockage.
//!
//! Sources : `/proc/<pid>/{stat,status,io,task/*}`, `/proc/stat`, et le fichier de compteurs
//! `hsperfdata` de la JVM (lecture passive, sans surcoût). Repli sur `jcmd GC.heap_info`
//! quand les compteurs partagés sont désactivés (`-XX:+PerfDisableSharedMem`, flags d'Aikar).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::Game;
use crate::topology::parse_cpu_list;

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

// ---------------------------------------------------------------- activités

/// Rôle d'un thread Java, déduit de son nom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// Boucle de tick : « Server thread » (Minecraft) ou `WorldThread - <monde>` (Hytale,
    /// un par monde). Un seul cœur au maximum chacune.
    Tick,
    /// Génération/chargement de chunks, workers (`Worker-Main`, `C2ME`, `Moonrise`…),
    /// éclairage et carte des mondes Hytale.
    Chunks,
    /// Ramasse-miettes.
    Gc,
    /// Compilateur JIT (normal au démarrage).
    Jit,
    /// Réseau (Netty, `ServerWorkerGroup` de Hytale).
    Network,
    /// E/S disque (sauvegarde des régions, `Document Writer` de Hytale…).
    Io,
    /// Pools `ForkJoinPool` : tâches parallèles, et porteurs des threads virtuels Java
    /// (invisibles pour le système : leur charge est comptée ici).
    Parallel,
    Other,
}

/// Règles de classement, dans l'ordre : préfixes de noms de threads (en minuscules).
const RULES: &[(Activity, &[&str])] = &[
    (Activity::Tick, &["server thread", "worldthread"]),
    (
        Activity::Chunks,
        &[
            "worker-main",
            "chunklighting",
            "worldmap",
            "c2me",
            "chunk",
            "worldgen",
            "moonrise",
            "tuinity",
            "paper chunk",
            "mod loading",
        ],
    ),
    (
        Activity::Gc,
        &[
            "gc thread",
            "g1 ",
            "g1_",
            "gc ",
            "zgc",
            "z ",
            "zworker",
            "shenandoah",
            "parallel gc",
        ],
    ),
    (Activity::Jit, &["c1 compiler", "c2 compiler", "jvmci"]),
    (
        Activity::Network,
        &["netty", "epoll", "nio-", "serverworkergroup"],
    ),
    (
        Activity::Io,
        &[
            "io-worker",
            "region",
            "storage",
            "file i/o",
            "async save",
            "document writer",
        ],
    ),
    (Activity::Parallel, &["forkjoinpool"]),
];

/// Longueur maximale d'un nom de thread vu par le noyau (`TASK_COMM_LEN - 1`).
const COMM_LEN: usize = 15;

/// Nom abrégé au milieu par Java récent sous Linux (« `WorldTh..efault` » pour
/// « `WorldThread - default` ») : renvoie (début, fin).
#[must_use]
pub fn abbreviated(comm: &str) -> Option<(&str, &str)> {
    if comm.len() > COMM_LEN {
        return None;
    }
    comm.split_once("..")
        .filter(|(head, tail)| !head.is_empty() && !tail.is_empty())
}

/// `name` (vrai nom Java) peut-il être affiché par le noyau sous la forme `comm` ?
///
/// Identique, tronqué à la fin ou abrégé au milieu. Évite d'attribuer à un thread le nom
/// d'un ancien thread dont l'identifiant a été réutilisé.
#[must_use]
pub fn comm_matches(comm: &str, name: &str) -> bool {
    comm == name
        || (comm.len() == COMM_LEN && name.starts_with(comm))
        || abbreviated(comm).is_some_and(|(head, tail)| {
            name.len() > COMM_LEN && name.starts_with(head) && name.ends_with(tail)
        })
}

impl Activity {
    /// Libellé.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tick => "Boucle de tick",
            Self::Chunks => "Chunks / workers",
            Self::Gc => "Ramasse-miettes (GC)",
            Self::Jit => "Compilation JIT",
            Self::Network => "Réseau",
            Self::Io => "E/S disque",
            Self::Parallel => "Pool parallèle",
            Self::Other => "Autres",
        }
    }

    /// Classe un thread d'après son nom : vrai nom Java, ou nom noyau
    /// (`/proc/<pid>/task/<tid>/comm`, 15 caractères), tronqué à la fin (Java ≤ 25) ou
    /// abrégé au milieu (« `début..fin` », Java récent).
    #[must_use]
    pub fn of_thread(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        // Nom abrégé : seul le début est fiable, il doit commencer un des préfixes connus.
        let head = abbreviated(&n).map(|(head, _)| head);
        RULES
            .iter()
            .find(|(_, prefixes)| {
                prefixes
                    .iter()
                    .any(|p| n.starts_with(p) || head.is_some_and(|h| p.starts_with(h)))
            })
            .map_or(Self::Other, |(a, _)| *a)
    }
}

// ---------------------------------------------------------------- mondes Hytale

/// Partie d'un monde Hytale qu'un thread fait tourner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorldPart {
    Tick,
    Lighting,
    Map,
}

/// Threads propres à chaque monde Hytale : `<Préfixe> - <monde>`.
const WORLD_THREADS: [(&str, WorldPart); 3] = [
    ("worldthread", WorldPart::Tick),
    ("chunklighting", WorldPart::Lighting),
    ("worldmap", WorldPart::Map),
];

/// Charge d'un monde (Hytale : un thread de tick par monde), en % d'un cœur.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldLoad {
    /// Nom du monde ; précédé de « … » s'il n'est connu que partiellement.
    pub world: String,
    /// Boucle de tick du monde (100 % = le monde ne tient plus ses TPS).
    pub tick_pct: f64,
    /// Éclairage des chunks.
    pub lighting_pct: f64,
    /// Génération de la carte.
    pub map_pct: f64,
    /// Cœur utilisé en dernier par la boucle de tick.
    pub tick_cpu: Option<u32>,
}

/// Monde et rôle d'un thread par monde, d'après son nom (complet ou noyau).
fn world_thread(name: &str) -> Option<(WorldPart, String)> {
    let part_of = |kind: &str, exact: bool| {
        let k = kind.to_ascii_lowercase();
        WORLD_THREADS
            .iter()
            .find(|(p, _)| if exact { *p == k } else { p.starts_with(&k) })
            .map(|(_, part)| *part)
    };
    if let Some((head, tail)) = abbreviated(name) {
        // « WorldTh..efault » : la fin du nom porte (une partie de) celui du monde.
        let part = part_of(head, false)?;
        let world = tail
            .split_once("- ")
            .map_or_else(|| format!("…{tail}"), |(_, w)| w.to_owned());
        return Some((part, world));
    }
    let (kind, world) = name.split_once(" - ")?;
    let world = world.trim();
    if world.is_empty() {
        return None;
    }
    // Nom noyau tronqué à la fin (Java ≤ 25) : le nom du monde peut être coupé.
    let world = if name.len() == COMM_LEN {
        format!("{world}…")
    } else {
        world.to_owned()
    };
    Some((part_of(kind, true)?, world))
}

/// Regroupe la charge des threads par monde, mondes les plus chargés d'abord.
fn worlds(threads: &[ThreadUsage]) -> Vec<WorldLoad> {
    let by = threads
        .iter()
        .filter_map(|t| world_thread(&t.name).map(|(part, world)| (t, part, world)))
        .fold(BTreeMap::<String, WorldLoad>::new(), |mut by, (t, part, world)| {
            let w = by.entry(world.clone()).or_insert_with(|| WorldLoad {
                world,
                tick_pct: 0.0,
                lighting_pct: 0.0,
                map_pct: 0.0,
                tick_cpu: None,
            });
            match part {
                WorldPart::Tick => {
                    if t.cpu_pct >= w.tick_pct {
                        w.tick_cpu = t.cpu;
                    }
                    w.tick_pct = w.tick_pct.max(t.cpu_pct);
                }
                WorldPart::Lighting => w.lighting_pct += t.cpu_pct,
                WorldPart::Map => w.map_pct += t.cpu_pct,
            }
            by
        });
    let mut out: Vec<WorldLoad> = by.into_values().collect();
    out.sort_by(|a, b| b.tick_pct.total_cmp(&a.tick_pct));
    out
}

// ---------------------------------------------------------------- analyse /proc (pures)

/// Ticks CPU cumulés (`utime + stime`) et dernier processeur utilisé, depuis une ligne `stat`.
#[must_use]
pub fn parse_task_stat(text: &str) -> Option<(u64, Option<u32>)> {
    // Le nom (champ 2) peut contenir des espaces : on repart après la dernière parenthèse.
    let (_, rest) = text.rsplit_once(')')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    let processor = fields.get(36).and_then(|p| p.parse().ok());
    Some((utime.saturating_add(stime), processor))
}

/// Informations de `/proc/<pid>/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub rss_kb: u64,
    pub threads: u32,
    pub cpus_allowed: Vec<u32>,
}

/// Analyse `/proc/<pid>/status`.
#[must_use]
pub fn parse_status(text: &str) -> Status {
    text.lines().fold(Status::default(), |mut s, line| {
        let value = |prefix: &str| line.strip_prefix(prefix).map(str::trim);
        if let Some(v) = value("VmRSS:") {
            s.rss_kb = v
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        } else if let Some(v) = value("Threads:") {
            s.threads = v.parse().unwrap_or(0);
        } else if let Some(v) = value("Cpus_allowed_list:") {
            s.cpus_allowed = parse_cpu_list(v);
        }
        s
    })
}

/// Octets lus/écrits sur disque (`/proc/<pid>/io`).
#[must_use]
pub fn parse_io(text: &str) -> (u64, u64) {
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    };
    (get("read_bytes:"), get("write_bytes:"))
}

/// Temps d'un processeur logique (`/proc/stat`) : (occupé, total) en ticks.
#[must_use]
pub fn parse_proc_stat(text: &str) -> BTreeMap<u32, (u64, u64)> {
    text.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("cpu")?;
            let (id, values) = rest.split_once(' ')?;
            let cpu: u32 = id.parse().ok()?;
            let nums: Vec<u64> = values
                .split_whitespace()
                .filter_map(|v| v.parse().ok())
                .collect();
            let total = nums.iter().take(8).fold(0_u64, |a, b| a.saturating_add(*b));
            let idle = nums
                .get(3)
                .copied()
                .unwrap_or(0)
                .saturating_add(nums.get(4).copied().unwrap_or(0));
            Some((cpu, (total.saturating_sub(idle), total)))
        })
        .collect()
}

// ---------------------------------------------------------------- JVM : hsperfdata

/// Valeur d'un compteur hsperf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Counter {
    Long(i64),
    Text(String),
}

fn read_i32(bytes: &[u8], at: usize, little: bool) -> Option<i32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if little {
        i32::from_le_bytes(raw)
    } else {
        i32::from_be_bytes(raw)
    })
}

fn read_i64(bytes: &[u8], at: usize, little: bool) -> Option<i64> {
    let raw: [u8; 8] = bytes.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(if little {
        i64::from_le_bytes(raw)
    } else {
        i64::from_be_bytes(raw)
    })
}

fn idx(v: i32) -> Option<usize> {
    usize::try_from(v).ok()
}

/// Analyse un fichier `hsperfdata` (format `PerfData` v2 de `HotSpot`).
#[must_use]
pub fn parse_hsperf(bytes: &[u8]) -> BTreeMap<String, Counter> {
    let mut out = BTreeMap::new();
    if bytes.get(..4) != Some(&[0xca, 0xfe, 0xc0, 0xc0]) {
        return out;
    }
    let little = bytes.get(4) == Some(&1);
    let (Some(mut at), Some(count)) = (
        read_i32(bytes, 24, little).and_then(idx),
        read_i32(bytes, 28, little).and_then(idx),
    ) else {
        return out;
    };
    for _ in 0..count {
        let entry = || -> Option<(usize, String, Counter)> {
            let len = read_i32(bytes, at, little).and_then(idx)?;
            let name_off = read_i32(bytes, at.checked_add(4)?, little).and_then(idx)?;
            let vector_len = read_i32(bytes, at.checked_add(8)?, little)?;
            let data_type = *bytes.get(at.checked_add(12)?)?;
            let data_off = read_i32(bytes, at.checked_add(16)?, little).and_then(idx)?;
            let name_start = at.checked_add(name_off)?;
            let name_end = bytes
                .get(name_start..)?
                .iter()
                .position(|b| *b == 0)?
                .checked_add(name_start)?;
            let name = String::from_utf8_lossy(bytes.get(name_start..name_end)?).into_owned();
            let data_at = at.checked_add(data_off)?;
            let value = match (data_type, vector_len) {
                (b'J', 0) => Counter::Long(read_i64(bytes, data_at, little)?),
                (b'B', n) if n > 0 => {
                    let raw = bytes.get(data_at..data_at.checked_add(idx(n)?)?)?;
                    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
                    Counter::Text(String::from_utf8_lossy(raw.get(..end)?).into_owned())
                }
                _ => Counter::Text(String::new()),
            };
            Some((len, name, value))
        };
        let Some((len, name, value)) = entry() else {
            break;
        };
        if len == 0 {
            break;
        }
        out.insert(name, value);
        let Some(next) = at.checked_add(len) else {
            break;
        };
        at = next;
    }
    out
}

/// État du heap Java.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heap {
    pub used_mb: u64,
    pub committed_mb: u64,
    pub max_mb: Option<u64>,
    /// `hsperf` ou `jcmd`.
    pub source: String,
}

fn long(map: &BTreeMap<String, Counter>, key: &str) -> Option<i64> {
    match map.get(key) {
        Some(Counter::Long(v)) => Some(*v),
        _ => None,
    }
}

fn sum_matching(map: &BTreeMap<String, Counter>, pred: impl Fn(&str) -> bool) -> Option<i64> {
    let values: Vec<i64> = map
        .iter()
        .filter(|(k, _)| pred(k))
        .filter_map(|(_, v)| match v {
            Counter::Long(n) => Some(*n),
            Counter::Text(_) => None,
        })
        .collect();
    (!values.is_empty()).then(|| values.iter().fold(0_i64, |a, b| a.saturating_add(*b)))
}

fn max_matching(map: &BTreeMap<String, Counter>, pred: impl Fn(&str) -> bool) -> Option<i64> {
    map.iter()
        .filter(|(k, _)| pred(k))
        .filter_map(|(_, v)| match v {
            Counter::Long(n) => Some(*n),
            Counter::Text(_) => None,
        })
        .max()
}

fn mb(bytes: i64) -> u64 {
    u64::try_from(bytes).unwrap_or(0) / (1024 * 1024)
}

/// Heap depuis les compteurs hsperf (G1, Parallel, Serial).
#[must_use]
pub fn heap_from_hsperf(map: &BTreeMap<String, Counter>) -> Option<Heap> {
    let is_gen = |k: &str| k.starts_with("sun.gc.generation.");
    let used = sum_matching(map, |k| {
        is_gen(k) && k.contains(".space.") && k.rsplit('.').next() == Some("used")
    })?;
    let committed = sum_matching(map, |k| {
        is_gen(k) && !k.contains(".space.") && k.rsplit('.').next() == Some("capacity")
    });
    // G1 annonce le maximum du heap entier pour chaque génération : on ne l'additionne pas.
    let g1 = matches!(map.get("sun.gc.policy.name"), Some(Counter::Text(t)) if t.contains("Garbage") || t.contains("G1"));
    let gens_max = |k: &str| {
        is_gen(k) && !k.contains(".space.") && k.rsplit('.').next() == Some("maxCapacity")
    };
    let max = if g1 {
        max_matching(map, gens_max)
    } else {
        sum_matching(map, gens_max)
    };
    Some(Heap {
        used_mb: mb(used),
        committed_mb: committed.map_or(0, mb),
        max_mb: max.map(mb).filter(|m| *m > 0),
        source: "hsperf".into(),
    })
}

/// Temps GC cumulé en secondes (tous collecteurs).
#[must_use]
pub fn gc_seconds(map: &BTreeMap<String, Counter>) -> Option<f64> {
    let freq = long(map, "sun.os.hrt.frequency").filter(|f| *f > 0)?;
    let ticks = sum_matching(map, |k| {
        k.starts_with("sun.gc.collector.") && k.rsplit('.').next() == Some("time")
    })?;
    Some(i64_to_f64(ticks) / i64_to_f64(freq))
}

/// Lit `/tmp/hsperfdata_*/<pid>`.
fn read_hsperf(pid: u32) -> Option<BTreeMap<String, Counter>> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;
    /// Un fichier hsperfdata fait quelques dizaines de Kio.
    const MAX_HSPERF: u64 = 1024 * 1024;
    // /tmp est partagé : seul le fichier appartenant au propriétaire du processus est lu
    // (un autre compte pourrait y déposer de fausses mesures ou un fichier énorme).
    let owner = std::fs::metadata(proc_path(pid, "")).ok()?.uid();
    let name = pid.to_string();
    std::fs::read_dir(std::env::temp_dir())
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("hsperfdata_"))
        .map(|e| e.path().join(&name))
        .find(|path| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|m| m.is_file() && m.uid() == owner && m.len() <= MAX_HSPERF)
        })
        .and_then(|path| {
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|f| f.take(MAX_HSPERF).read_to_end(&mut bytes))
                .ok()
                .map(|_| bytes)
        })
        .map(|bytes| parse_hsperf(&bytes))
        .filter(|m| !m.is_empty())
}

/// Analyse la sortie de `jcmd <pid> GC.heap_info` (G1 : `total 4194304K, used 1234567K`,
/// ZGC : `used 512M, capacity 1024M, max capacity 4096M`).
#[must_use]
pub fn parse_jcmd_heap(text: &str) -> Option<Heap> {
    let to_mb = |token: &str| -> Option<u64> {
        let t = token.trim().trim_end_matches(',');
        let (num, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit())?);
        let n: u64 = num.parse().ok()?;
        match unit {
            "K" => Some(n / 1024),
            "M" => Some(n),
            "G" => n.checked_mul(1024),
            _ => None,
        }
    };
    let after = |line: &str, key: &str| {
        line.split(key)
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(to_mb)
    };
    let line = text
        .lines()
        .find(|l| l.contains("heap") || l.contains("ZHeap"))?;
    let used = after(line, "used ")?;
    let committed = after(line, "total ")
        .or_else(|| after(line, "capacity "))
        .unwrap_or(used);
    Some(Heap {
        used_mb: used,
        committed_mb: committed,
        max_mb: after(line, "max capacity "),
        source: "jcmd".into(),
    })
}

/// Vrais noms des threads Java d'après `jcmd <pid> Thread.print` : identifiant système
/// (`[12345]` depuis Java 19, sinon `nid=0x3039` ou `nid=12345`) → nom.
#[must_use]
pub fn parse_thread_dump(text: &str) -> HashMap<u32, String> {
    let bracket = |meta: &str| -> Option<u32> {
        let (_, rest) = meta.split_once('[')?;
        rest.split_once(']')?.0.parse().ok()
    };
    let nid = |meta: &str| -> Option<u32> {
        let v = meta.split_whitespace().find_map(|w| w.strip_prefix("nid="))?;
        v.strip_prefix("0x")
            .map_or_else(|| v.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok())
    };
    text.lines()
        .filter_map(|line| {
            let (name, meta) = line.strip_prefix('"')?.rsplit_once('"')?;
            let tid = bracket(meta).or_else(|| nid(meta))?;
            Some((tid, name.to_owned()))
        })
        .collect()
}

/// Délai maximal d'une commande `jcmd` (JVM figée, attachement bloqué…).
const JCMD_TIMEOUT: Duration = Duration::from_secs(5);
/// Sortie `jcmd` maximale lue (un vidage de threads fait rarement plus de quelques Mo).
const JCMD_MAX_OUTPUT: u64 = 16 * 1024 * 1024;

/// Lance `jcmd <pid> <commande>` (celui du JDK du serveur si présent) avec délai maximal.
fn run_jcmd(java: &Path, pid: u32, command: &str) -> Option<String> {
    use std::io::Read as _;
    let local = java.with_file_name("jcmd");
    let mut child = Command::new(if local.is_file() {
        local
    } else {
        PathBuf::from("jcmd")
    })
    .arg(pid.to_string())
    .arg(command)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .ok()?;
    let stdout = child.stdout.take()?;
    // Lecture dans un thread : un tube plein bloquerait `jcmd` avant sa fin.
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        stdout
            .take(JCMD_MAX_OUTPUT)
            .read_to_end(&mut buf)
            .ok()
            .map(|_| buf)
    });
    let deadline = Instant::now().checked_add(JCMD_TIMEOUT)?;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let bytes = reader.join().ok()??;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn heap_from_jcmd(java: &Path, pid: u32) -> Option<Heap> {
    parse_jcmd_heap(&run_jcmd(java, pid, "GC.heap_info")?)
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

// ---------------------------------------------------------------- stockage

/// Occupation disque d'un serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Storage {
    pub total_bytes: u64,
    /// Mondes (Minecraft : dossiers contenant `level.dat` ; Hytale : `universe/worlds/*`).
    pub worlds: Vec<(String, u64)>,
    pub mods_bytes: u64,
    pub logs_bytes: u64,
    /// Bibliothèques et jars du serveur (régénérables).
    pub runtime_bytes: u64,
    pub other_bytes: u64,
    pub backups_bytes: u64,
    /// Espace libre sur la partition.
    pub disk_free_bytes: Option<u64>,
    pub computed_at: u64,
}

fn dir_size(path: &Path) -> u64 {
    std::fs::symlink_metadata(path).map_or(0, |m| {
        if m.is_dir() {
            std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .fold(0_u64, |acc, e| acc.saturating_add(dir_size(&e.path())))
        } else if m.is_file() {
            m.len()
        } else {
            0
        }
    })
}

/// Espace libre (octets) sur le système de fichiers de `path`.
#[must_use]
pub fn disk_free(path: &Path) -> Option<u64> {
    let out = Command::new("df")
        .args(["-B1", "--output=avail"])
        .arg(path)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .nth(1)?
        .trim()
        .parse()
        .ok()
}

/// Mesure l'occupation disque (parcours complet : à appeler hors du thread d'interface).
#[must_use]
pub fn storage(dir: &Path, backups: &Path) -> Storage {
    let mut s = Storage {
        total_bytes: 0,
        worlds: Vec::new(),
        mods_bytes: 0,
        logs_bytes: 0,
        runtime_bytes: 0,
        other_bytes: 0,
        backups_bytes: dir_size(backups),
        disk_free_bytes: disk_free(dir),
        computed_at: now_unix(),
    };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let size = dir_size(&path);
        s.total_bytes = s.total_bytes.saturating_add(size);
        let lower = name.to_ascii_lowercase();
        let hytale_worlds = path.join("worlds");
        let slot = if path.join("level.dat").is_file() {
            s.worlds.push((name, size));
            continue;
        } else if lower == "universe" && hytale_worlds.is_dir() {
            let worlds: Vec<(String, u64)> = std::fs::read_dir(&hytale_worlds)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|w| w.path().is_dir())
                .map(|w| (w.file_name().to_string_lossy().into_owned(), dir_size(&w.path())))
                .collect();
            let in_worlds = worlds.iter().fold(0_u64, |acc, (_, b)| acc.saturating_add(*b));
            s.worlds.extend(worlds);
            s.other_bytes = s.other_bytes.saturating_add(size.saturating_sub(in_worlds));
            continue;
        } else if lower == "hytale-backups" {
            &mut s.backups_bytes
        } else if matches!(
            lower.as_str(),
            "mods" | "plugins" | "config" | "kubejs" | "defaultconfigs"
        ) {
            &mut s.mods_bytes
        } else if matches!(lower.as_str(), "logs" | "crash-reports" | "debug") {
            &mut s.logs_bytes
        } else if matches!(
            lower.as_str(),
            "libraries" | "versions" | ".fabric" | "cache" | ".cache" | "assets.zip" | "hytaleserver.aot"
        ) || Path::new(&lower).extension().is_some_and(|x| x == "jar")
        {
            &mut s.runtime_bytes
        } else {
            &mut s.other_bytes
        };
        *slot = slot.saturating_add(size);
    }
    s.worlds.sort_by_key(|w| std::cmp::Reverse(w.1));
    s
}

// ---------------------------------------------------------------- diagnostic

/// Gravité d'un constat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Ok,
    Info,
    Warn,
    Critical,
}

/// Un constat du diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub severity: Severity,
    pub title: String,
    pub detail: String,
}

fn finding(severity: Severity, title: impl Into<String>, detail: impl Into<String>) -> Finding {
    Finding {
        severity,
        title: title.into(),
        detail: detail.into(),
    }
}

fn activity_load(live: &Live, a: Activity) -> f64 {
    live.activities
        .iter()
        .find(|(x, _)| *x == a)
        .map_or(0.0, |(_, v)| *v)
}

/// Seuils et conseils propres à chaque jeu.
struct Advice {
    tps: u32,
    tick_fix: &'static str,
    gc_fix: &'static str,
    chunks: &'static str,
    network: &'static str,
    disk: &'static str,
    jit: &'static str,
}

const fn advice(game: Game) -> Advice {
    match game {
        Game::Minecraft => Advice {
            tps: 20,
            tick_fix: "Lag côté serveur (entités, fermes, redstone, chunks chargés). Ajouter des cœurs n'aide pas : \
                       réduire simulation-distance / entités, mods d'optimisation (Lithium, FerriteCore), profiler \
                       avec spark, et placer le serveur sur les cœurs les plus rapides.",
            gc_fix: "Pression mémoire : provoque des micro-freezes. Augmente la mémoire max ou réduis la charge \
                     (view-distance, mods).",
            chunks: "Un joueur explore ou une prégénération tourne. Prégénérer le monde (Chunky) évite ce coût en jeu.",
            network: "Beaucoup de paquets : nombreux joueurs, view-distance élevée ou bot/attaque.",
            disk: "Sauvegarde des régions en cours ; sur un disque lent, cela peut créer des pics de lag.",
            jit: "Normal pendant les premières minutes : la JVM optimise le code.",
        },
        Game::Hytale => Advice {
            tps: 30,
            tick_fix: "Trop de PNJ/entités, de joueurs ou de zone chargée dans ce monde. Chaque monde a sa propre \
                       boucle de tick sur un seul cœur : ajouter des cœurs n'aide pas ce monde-là, mais répartir \
                       les joueurs sur plusieurs mondes oui. Réduis MaxViewRadius (config.json) et place le \
                       serveur sur les cœurs les plus rapides.",
            gc_fix: "Pression mémoire : provoque des micro-freezes. Augmente la mémoire max (au moins 4 Go, \
                     davantage avec plusieurs mondes ou un MaxViewRadius élevé).",
            chunks: "Un joueur explore : génération, éclairage et carte du monde sont coûteux. Un MaxViewRadius \
                     plus faible (config.json) réduit ce coût.",
            network: "Beaucoup de paquets : nombreux joueurs, MaxViewRadius élevé ou bot/attaque.",
            disk: "Sauvegarde des mondes (universe/) ou sauvegarde automatique en cours ; sur un disque lent, \
                   cela peut créer des pics de lag.",
            jit: "Normal pendant les premières minutes. Le cache AOT (HytaleServer.aot), utilisé automatiquement \
                  s'il est présent, raccourcit cette phase.",
        },
    }
}

fn cpu_findings(live: &Live, game: Game, out: &mut Vec<Finding>) {
    let tips = advice(game);
    let tick = live.current.tick_pct;
    // Hytale : nommer le monde le plus chargé (un thread de tick par monde).
    let busiest = live
        .worlds
        .first()
        .filter(|_| game == Game::Hytale)
        .map(|w| w.world.as_str());
    let subject = busiest.map_or_else(
        || "Thread principal".to_owned(),
        |w| format!("Monde « {w} »"),
    );
    if tick >= 90.0 {
        out.push(finding(
            Severity::Critical,
            format!("{subject} saturé ({tick:.0} % d'un cœur)"),
            format!("Le tick ne tient plus {} TPS. {}", tips.tps, tips.tick_fix),
        ));
    } else if tick >= 70.0 {
        out.push(finding(
            Severity::Warn,
            format!("{subject} chargé ({tick:.0} % d'un cœur)"),
            "Proche de la limite : surveille les pics (fermes, joueurs qui explorent).",
        ));
    }
    if live.current.cpu_pct >= 90.0 {
        out.push(finding(
            Severity::Critical,
            format!("Tous les cœurs alloués sont saturés ({:.0} %)", live.current.cpu_pct),
            format!(
                "{:.1} cœur(s) utilisés sur {} alloué(s) : les workers (chunks, GC) attendent. Alloue plus de cœurs.",
                live.cores_used,
                live.allowed_cpus.len()
            ),
        ));
    }
    let tick_cpu = live
        .threads
        .iter()
        .find(|t| t.activity == Activity::Tick)
        .and_then(|t| t.cpu);
    if let Some(core) = tick_cpu.and_then(|c| live.cores.iter().find(|x| x.cpu == c)) {
        let others = (core.total_pct - core.server_pct).max(0.0);
        if others >= 30.0 {
            out.push(finding(
                Severity::Warn,
                format!("Cœur {} partagé avec d'autres programmes ({others:.0} %)", core.cpu),
                "Le thread de tick tourne sur un cœur aussi utilisé ailleurs (jeu, navigateur, autre serveur). \
                 Épingle le serveur sur des cœurs dédiés (Configuration → Cœurs CPU).",
            ));
        }
    }
}

fn memory_findings(live: &Live, game: Game, max_mb: u32, out: &mut Vec<Finding>) {
    let gc = live.current.gc_pct.unwrap_or(0.0);
    let heap_ratio = live.heap.as_ref().and_then(|h| {
        let max = h.max_mb.unwrap_or_else(|| u64::from(max_mb));
        (max > 0).then(|| to_f64(h.used_mb) / to_f64(max) * 100.0)
    });
    if gc >= 10.0 || activity_load(live, Activity::Gc) >= 80.0 {
        out.push(finding(
            Severity::Critical,
            format!("Ramasse-miettes très actif ({gc:.0} % du temps)"),
            advice(game).gc_fix,
        ));
    } else if let Some(r) = heap_ratio.filter(|r| *r >= 90.0) {
        out.push(finding(
            Severity::Warn,
            format!("Heap presque plein ({r:.0} %)"),
            "Normal par moments avec G1, inquiétant si ça dure : le GC va devoir travailler davantage.",
        ));
    }
}

fn other_findings(live: &Live, game: Game, warming: bool, out: &mut Vec<Finding>) {
    let tips = advice(game);
    let chunks = activity_load(live, Activity::Chunks);
    if chunks >= 150.0 {
        out.push(finding(
            Severity::Info,
            format!("Génération/chargement de chunks intense ({chunks:.0} % d'un cœur)"),
            tips.chunks,
        ));
    }
    let parallel = activity_load(live, Activity::Parallel);
    if parallel >= 150.0 {
        out.push(finding(
            Severity::Info,
            format!("Pool parallèle chargé ({parallel:.0} % d'un cœur)"),
            "Tâches parallèles du serveur (ForkJoinPool). Les threads virtuels Java s'exécutent sur ces \
             workers : leur charge est comptée ici, sans détail possible par tâche.",
        ));
    }
    let net = activity_load(live, Activity::Network);
    if net >= 50.0 {
        out.push(finding(
            Severity::Warn,
            format!("Réseau chargé ({net:.0} % d'un cœur)"),
            tips.network,
        ));
    }
    if live.current.disk_write_kbps >= 50.0 * 1024.0 {
        out.push(finding(
            Severity::Info,
            format!("Écritures disque importantes ({:.0} Mo/s)", live.current.disk_write_kbps / 1024.0),
            tips.disk,
        ));
    }
    if warming && activity_load(live, Activity::Jit) >= 50.0 {
        out.push(finding(Severity::Info, "Compilation JIT (démarrage)", tips.jit));
    }
}

/// Analyse un instantané pour indiquer d'où peut venir le lag, avec les seuils et conseils
/// du jeu (Minecraft : 20 TPS, Hytale : 30 TPS et un tick par monde).
#[must_use]
pub fn diagnose(live: &Live, game: Game, max_mb: u32, uptime_secs: Option<u64>) -> Vec<Finding> {
    let mut out = Vec::new();
    cpu_findings(live, game, &mut out);
    memory_findings(live, game, max_mb, &mut out);
    other_findings(live, game, uptime_secs.is_some_and(|u| u < 120), &mut out);
    if out.is_empty() {
        let tick = if game == Game::Hytale && live.worlds.len() > 1 {
            "Tick du monde le plus chargé"
        } else {
            "Tick"
        };
        out.push(finding(
            Severity::Ok,
            "Rien d'anormal",
            format!(
                "{tick} {:.0} % d'un cœur, {:.0} % des cœurs alloués, GC {:.1} %.",
                live.current.tick_pct,
                live.current.cpu_pct,
                live.current.gc_pct.unwrap_or(0.0)
            ),
        ));
    }
    out.sort_by_key(|f| std::cmp::Reverse(f.severity));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_threads() {
        assert_eq!(Activity::of_thread("Server thread"), Activity::Tick);
        assert_eq!(Activity::of_thread("WorldThread - d"), Activity::Tick);
        assert_eq!(Activity::of_thread("ChunkLighting -"), Activity::Chunks);
        assert_eq!(Activity::of_thread("Worker-Main-12"), Activity::Chunks);
        assert_eq!(Activity::of_thread("G1 Conc#0"), Activity::Gc);
        assert_eq!(Activity::of_thread("GC Thread#3"), Activity::Gc);
        assert_eq!(Activity::of_thread("C2 CompilerThre"), Activity::Jit);
        assert_eq!(Activity::of_thread("Netty Epoll Ser"), Activity::Network);
        assert_eq!(Activity::of_thread("IO-Worker-5"), Activity::Io);
        assert_eq!(Activity::of_thread("Signal Dispatch"), Activity::Other);
        // Vrais noms Java (via jcmd) des threads Hytale.
        assert_eq!(Activity::of_thread("WorldThread - default"), Activity::Tick);
        assert_eq!(Activity::of_thread("ServerWorkerGroup - 3"), Activity::Network);
        assert_eq!(Activity::of_thread("Document Writer - 1"), Activity::Io);
        assert_eq!(
            Activity::of_thread("ForkJoinPool.commonPool-worker-4"),
            Activity::Parallel
        );
        assert_eq!(Activity::of_thread("ForkJoinPool-2-worker-7"), Activity::Parallel);
        assert_eq!(Activity::of_thread("HytaleLogger"), Activity::Other);
    }

    #[test]
    fn classifies_abbreviated_names() {
        // Java récent sous Linux : « début..fin » (7 + 2 + 6 caractères).
        assert_eq!(Activity::of_thread("WorldTh..efault"), Activity::Tick);
        assert_eq!(Activity::of_thread("C2 Comp..hread0"), Activity::Jit);
        assert_eq!(Activity::of_thread("C1 Comp..hread1"), Activity::Jit);
        assert_eq!(Activity::of_thread("WorldMa..efault"), Activity::Chunks);
        assert_eq!(Activity::of_thread("ChunkLi..efault"), Activity::Chunks);
        assert_eq!(Activity::of_thread("ServerW..up - 3"), Activity::Network);
        assert_eq!(Activity::of_thread("Documen..er - 1"), Activity::Io);
        assert_eq!(Activity::of_thread("ForkJoi..rker-4"), Activity::Parallel);
        assert_eq!(Activity::of_thread("EntityH..Thread"), Activity::Other);
        assert_eq!(abbreviated("a..b"), Some(("a", "b")));
        assert_eq!(abbreviated("..b"), None);
        assert_eq!(abbreviated("WorldThread - default"), None);
    }

    #[test]
    fn matches_kernel_names() {
        assert!(comm_matches("WorldTh..efault", "WorldThread - default"));
        assert!(comm_matches("WorldThread - d", "WorldThread - default"));
        assert!(comm_matches("main", "main"));
        assert!(!comm_matches("WorldTh..efault", "WorldThread - other"));
        assert!(!comm_matches("main", "Server thread"));
        // Identifiant réutilisé par un thread au nom court : nom mémorisé rejeté.
        assert!(!comm_matches("pool-1", "WorldThread - default"));
    }

    #[test]
    fn parses_thread_dump() {
        let dump = r#"2026-11-23 10:00:00
Full thread dump OpenJDK 64-Bit Server VM (27+5 mixed mode, sharing):

"WorldThread - default" #45 [12345] prio=5 os_prio=0 cpu=8123.45ms elapsed=600.12s tid=0x00007f0000001000 nid=12345 runnable  [0x00007f00deadb000]
   java.lang.Thread.State: RUNNABLE
	at com.hypixel.hytale.server.core.universe.world.World.tick(World.java:1)

"C2 CompilerThread0" #8 [12300] daemon prio=9 os_prio=0 cpu=4000.00ms elapsed=600.00s tid=0x00007f0000002000 nid=12300 waiting on condition  [0x0000000000000000]

"GC Thread#0" os_prio=0 cpu=100.00ms elapsed=600.00s tid=0x00007f0000003000 nid=12290 runnable

"Old "quoted" thread" #12 daemon prio=5 os_prio=0 tid=0x00007f0000004000 nid=0x303a waiting on condition [0x00007f00deadc000]
"#;
        let names = parse_thread_dump(dump);
        assert_eq!(names.get(&12345).map(String::as_str), Some("WorldThread - default"));
        assert_eq!(names.get(&12300).map(String::as_str), Some("C2 CompilerThread0"));
        assert_eq!(names.get(&12290).map(String::as_str), Some("GC Thread#0"));
        assert_eq!(names.get(&0x303a).map(String::as_str), Some("Old \"quoted\" thread"));
        assert_eq!(names.len(), 4);
    }

    fn thread(name: &str, cpu_pct: f64, cpu: u32) -> ThreadUsage {
        ThreadUsage {
            tid: cpu,
            name: name.into(),
            activity: Activity::of_thread(name),
            cpu_pct,
            cpu: Some(cpu),
        }
    }

    #[test]
    fn groups_worlds() {
        let threads = [
            thread("WorldThread - default", 40.0, 1),
            thread("WorldMap - default", 12.0, 2),
            thread("ChunkLighting - default", 5.0, 3),
            thread("WorldThread - arena", 85.0, 4),
            thread("WorldTh..istant", 10.0, 5),
            thread("WorldTh..d - ab", 3.0, 6),
            thread("WorldThread - d", 1.0, 7),
            thread("Server thread", 99.0, 8),
            thread("ForkJoinPool-1-worker-2", 50.0, 9),
        ];
        let w = worlds(&threads);
        let names: Vec<&str> = w.iter().map(|w| w.world.as_str()).collect();
        assert_eq!(names, ["arena", "default", "…istant", "ab", "d…"]);
        let default = w.iter().find(|w| w.world == "default");
        assert_eq!(
            default.map(|w| (w.tick_pct, w.map_pct, w.lighting_pct, w.tick_cpu)),
            Some((40.0, 12.0, 5.0, Some(1)))
        );
        assert_eq!(w.first().and_then(|w| w.tick_cpu), Some(4));
    }

    #[test]
    fn parses_proc_files() {
        let stat = "1234 (Server thread) S 1 2 3 4 5 6 7 8 9 10 250 50 0 0 20 0 45 0 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7 0";
        assert_eq!(parse_task_stat(stat), Some((300, Some(7))));
        let status = "Name:\tjava\nThreads:\t45\nVmRSS:\t 2048000 kB\nCpus_allowed_list:\t2-5,8\n";
        let s = parse_status(status);
        assert_eq!((s.rss_kb, s.threads), (2_048_000, 45));
        assert_eq!(s.cpus_allowed, [2, 3, 4, 5, 8]);
        assert_eq!(
            parse_io("rchar: 1\nread_bytes: 4096\nwrite_bytes: 8192\n"),
            (4096, 8192)
        );
        let ps = parse_proc_stat("cpu  10 0 10 80 0 0 0 0\ncpu0 5 0 5 40 10 0 0 0 0 0\n");
        assert_eq!(ps.get(&0), Some(&(10, 60)));
        assert!(!ps.contains_key(&u32::MAX));
    }

    #[test]
    fn parses_jcmd() {
        let g1 = " garbage-first heap   total 4194304K, used 1048576K [0x0000000700000000, 0x0000000800000000)\n";
        assert_eq!(
            parse_jcmd_heap(g1).map(|h| (h.used_mb, h.committed_mb)),
            Some((1024, 4096))
        );
        let z = " ZHeap           used 512M, capacity 1024M, max capacity 4096M\n";
        assert_eq!(
            parse_jcmd_heap(z).map(|h| (h.used_mb, h.max_mb)),
            Some((512, Some(4096)))
        );
    }

    #[test]
    fn parses_hsperf_bytes() {
        // En-tête minimal little-endian + une entrée longue « sun.os.hrt.frequency » = 1e9.
        let mut b = vec![0xca, 0xfe, 0xc0, 0xc0, 1, 2, 0, 1];
        b.extend_from_slice(&[0; 16]);
        b.extend_from_slice(&32_i32.to_le_bytes()); // entry_offset
        b.extend_from_slice(&1_i32.to_le_bytes()); // num_entries
        let name = b"sun.os.hrt.frequency\0";
        let name_off = 20_i32;
        let data_off = name_off + i32::try_from(name.len()).expect("taille") + 3; // aligné sur 8
        let len = data_off + 8;
        b.extend_from_slice(&len.to_le_bytes());
        b.extend_from_slice(&name_off.to_le_bytes());
        b.extend_from_slice(&0_i32.to_le_bytes());
        b.extend_from_slice(&[b'J', 0, 0, 0]);
        b.extend_from_slice(&data_off.to_le_bytes());
        b.extend_from_slice(name);
        b.extend_from_slice(&[0, 0, 0]);
        b.extend_from_slice(&1_000_000_000_i64.to_le_bytes());
        let map = parse_hsperf(&b);
        assert_eq!(
            map.get("sun.os.hrt.frequency"),
            Some(&Counter::Long(1_000_000_000))
        );
    }

    fn live(tick: f64, cpu_pct: f64, gc: f64, others_on_tick_core: f64) -> Live {
        Live {
            pid: 1,
            allowed_cpus: vec![0, 1],
            cores_used: cpu_pct / 50.0,
            threads_total: 40,
            heap: None,
            current: Sample {
                at: 0,
                cpu_pct,
                tick_pct: tick,
                rss_mb: 1000,
                heap_used_mb: None,
                gc_pct: Some(gc),
                disk_read_kbps: 0.0,
                disk_write_kbps: 0.0,
            },
            activities: vec![(Activity::Tick, tick)],
            worlds: vec![],
            cores: vec![CoreUsage {
                cpu: 1,
                allowed: true,
                total_pct: tick + others_on_tick_core,
                server_pct: tick,
                threads: vec![],
            }],
            threads: vec![ThreadUsage {
                tid: 2,
                name: "Server thread".into(),
                activity: Activity::Tick,
                cpu_pct: tick,
                cpu: Some(1),
            }],
            history: vec![],
        }
    }

    #[test]
    fn diagnoses_lag_sources() {
        let mc = Game::Minecraft;
        let ok = diagnose(&live(30.0, 20.0, 0.5, 5.0), mc, 4096, Some(600));
        assert_eq!(ok.first().map(|f| f.severity), Some(Severity::Ok));
        let tick = diagnose(&live(97.0, 60.0, 0.5, 2.0), mc, 4096, Some(600));
        assert!(tick.first().is_some_and(|f| f.severity == Severity::Critical
            && f.title.contains("principal")
            && f.detail.contains("20 TPS")
            && f.detail.contains("Lithium")));
        let shared = diagnose(&live(50.0, 40.0, 0.5, 45.0), mc, 4096, Some(600));
        assert!(shared.iter().any(|f| f.title.contains("partagé")));
        let gc = diagnose(&live(40.0, 40.0, 15.0, 0.0), mc, 4096, Some(600));
        assert!(gc.iter().any(|f| f.title.contains("miettes")));
    }

    #[test]
    fn measures_hytale_storage() {
        let dir = std::env::temp_dir().join(format!("mcsm-storage-{}", std::process::id()));
        let world = |w: &str| dir.join("universe").join("worlds").join(w);
        for (path, size) in [
            (world("arena").join("chunks.bin"), 3000),
            (world("default").join("chunks.bin"), 1000),
            (dir.join("universe").join("players.json"), 50),
            (dir.join("Assets.zip"), 700),
            (dir.join("hytale-backups").join("b.zip"), 400),
            (dir.join("mods").join("m.zip"), 20),
        ] {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("dossier");
            }
            std::fs::write(&path, vec![0_u8; size]).expect("écriture");
        }
        let st = storage(&dir, &dir.join("absent"));
        std::fs::remove_dir_all(&dir).expect("nettoyage");
        assert_eq!(st.worlds, [("arena".to_owned(), 3000), ("default".to_owned(), 1000)]);
        assert_eq!(
            (st.other_bytes, st.runtime_bytes, st.backups_bytes, st.mods_bytes),
            (50, 700, 400, 20)
        );
        assert_eq!(st.total_bytes, 5170);
    }

    #[test]
    fn diagnoses_hytale() {
        let mut l = live(95.0, 50.0, 0.5, 40.0);
        l.threads = vec![thread("WorldThread - arena", 95.0, 1)];
        l.worlds = worlds(&l.threads);
        let found = diagnose(&l, Game::Hytale, 8192, Some(600));
        let first = found.first();
        assert!(first.is_some_and(|f| f.severity == Severity::Critical
            && f.title.contains("Monde « arena » saturé")
            && f.detail.contains("30 TPS")
            && f.detail.contains("MaxViewRadius")));
        assert!(found.iter().any(|f| f.title.contains("partagé")));
        assert!(
            found
                .iter()
                .all(|f| !f.detail.contains("Lithium") && !f.detail.contains("spark"))
        );
        l.activities.push((Activity::Parallel, 200.0));
        let parallel = diagnose(&l, Game::Hytale, 8192, Some(600));
        assert!(parallel.iter().any(|f| f.detail.contains("threads virtuels")));
    }
}
