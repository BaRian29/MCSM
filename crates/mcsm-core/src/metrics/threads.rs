//! Threads Java : rôle d'après le nom (y compris les noms abrégés par le noyau), vrais noms
//! via `jcmd Thread.print`, et charge par monde Hytale.

use crate::tr;
use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::ThreadUsage;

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
pub(super) const COMM_LEN: usize = 15;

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
    pub fn label(self) -> &'static str {
        match self {
            Self::Tick => tr!("Boucle de tick", "Tick loop"),
            Self::Chunks => "Chunks / workers",
            Self::Gc => tr!("Ramasse-miettes (GC)", "Garbage collector (GC)"),
            Self::Jit => tr!("Compilation JIT", "JIT compilation"),
            Self::Network => tr!("Réseau", "Network"),
            Self::Io => tr!("E/S disque", "Disk I/O"),
            Self::Parallel => tr!("Pool parallèle", "Parallel pool"),
            Self::Other => tr!("Autres", "Other"),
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

// ---- mondes Hytale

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
pub(super) fn worlds(threads: &[ThreadUsage]) -> Vec<WorldLoad> {
    let by = threads
        .iter()
        .filter_map(|t| world_thread(&t.name).map(|(part, world)| (t, part, world)))
        .fold(
            BTreeMap::<String, WorldLoad>::new(),
            |mut by, (t, part, world)| {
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
            },
        );
    let mut out: Vec<WorldLoad> = by.into_values().collect();
    out.sort_by(|a, b| b.tick_pct.total_cmp(&a.tick_pct));
    out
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
        let v = meta
            .split_whitespace()
            .find_map(|w| w.strip_prefix("nid="))?;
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

#[cfg(test)]
pub(super) mod tests {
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
        assert_eq!(
            Activity::of_thread("ServerWorkerGroup - 3"),
            Activity::Network
        );
        assert_eq!(Activity::of_thread("Document Writer - 1"), Activity::Io);
        assert_eq!(
            Activity::of_thread("ForkJoinPool.commonPool-worker-4"),
            Activity::Parallel
        );
        assert_eq!(
            Activity::of_thread("ForkJoinPool-2-worker-7"),
            Activity::Parallel
        );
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
        assert_eq!(
            names.get(&12345).map(String::as_str),
            Some("WorldThread - default")
        );
        assert_eq!(
            names.get(&12300).map(String::as_str),
            Some("C2 CompilerThread0")
        );
        assert_eq!(names.get(&12290).map(String::as_str), Some("GC Thread#0"));
        assert_eq!(
            names.get(&0x303a).map(String::as_str),
            Some("Old \"quoted\" thread")
        );
        assert_eq!(names.len(), 4);
    }

    pub(in crate::metrics) fn thread(name: &str, cpu_pct: f64, cpu: u32) -> ThreadUsage {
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
}
