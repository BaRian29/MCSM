//! Diagnostic « d'où vient le lag ? », avec les seuils et conseils de chaque jeu.

use crate::{tr, trf};
use serde::{Deserialize, Serialize};

use super::{Activity, Live, to_f64};
use crate::model::Game;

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

fn advice(game: Game) -> Advice {
    match game {
        // Horizon sert Minecraft 26.3 : mêmes 20 TPS et mêmes causes de lag (sans JVM).
        Game::Minecraft | Game::Horizon => Advice {
            tps: 20,
            tick_fix: tr!(
                "Lag côté serveur (entités, fermes, redstone, chunks chargés). Ajouter des cœurs n'aide pas : \
                       réduire simulation-distance / entités, mods d'optimisation (Lithium, FerriteCore), profiler \
                       avec spark, et placer le serveur sur les cœurs les plus rapides.",
                "Server-side lag (entities, farms, redstone, loaded chunks). Adding cores does not help: \
                       reduce simulation-distance / entities, optimization mods (Lithium, FerriteCore), profile \
                       with spark, and put the server on the fastest cores."
            ),
            gc_fix: tr!(
                "Pression mémoire : provoque des micro-freezes. Augmente la mémoire max ou réduis la charge \
                     (view-distance, mods).",
                "Memory pressure: causes micro-freezes. Raise the max memory or reduce the load \
                     (view-distance, mods)."
            ),
            chunks: tr!(
                "Un joueur explore ou une prégénération tourne. Prégénérer le monde (Chunky) évite ce coût en jeu.",
                "A player is exploring or a pregeneration is running. Pregenerating the world (Chunky) avoids this cost in game."
            ),
            network: tr!(
                "Beaucoup de paquets : nombreux joueurs, view-distance élevée ou bot/attaque.",
                "Lots of packets: many players, high view-distance or a bot/attack."
            ),
            disk: tr!(
                "Sauvegarde des régions en cours ; sur un disque lent, cela peut créer des pics de lag.",
                "Regions are being saved; on a slow disk this can cause lag spikes."
            ),
            jit: tr!(
                "Normal pendant les premières minutes : la JVM optimise le code.",
                "Normal during the first minutes: the JVM is optimizing the code."
            ),
        },
        Game::Hytale => Advice {
            tps: 30,
            tick_fix: tr!(
                "Trop de PNJ/entités, de joueurs ou de zone chargée dans ce monde. Chaque monde a sa propre \
                       boucle de tick sur un seul cœur : ajouter des cœurs n'aide pas ce monde-là, mais répartir \
                       les joueurs sur plusieurs mondes oui. Réduis MaxViewRadius (config.json) et place le \
                       serveur sur les cœurs les plus rapides.",
                "Too many NPCs/entities, players or loaded area in this world. Each world has its own \
                       tick loop on a single core: adding cores does not help that world, but spreading \
                       players across several worlds does. Lower MaxViewRadius (config.json) and put the \
                       server on the fastest cores."
            ),
            gc_fix: tr!(
                "Pression mémoire : provoque des micro-freezes. Augmente la mémoire max (au moins 4 Go, \
                     davantage avec plusieurs mondes ou un MaxViewRadius élevé).",
                "Memory pressure: causes micro-freezes. Raise the max memory (at least 4 GB, \
                     more with several worlds or a high MaxViewRadius)."
            ),
            chunks: tr!(
                "Un joueur explore : génération, éclairage et carte du monde sont coûteux. Un MaxViewRadius \
                     plus faible (config.json) réduit ce coût.",
                "A player is exploring: generation, lighting and the world map are expensive. A lower \
                     MaxViewRadius (config.json) reduces this cost."
            ),
            network: tr!(
                "Beaucoup de paquets : nombreux joueurs, MaxViewRadius élevé ou bot/attaque.",
                "Lots of packets: many players, high MaxViewRadius or a bot/attack."
            ),
            disk: tr!(
                "Sauvegarde des mondes (universe/) ou sauvegarde automatique en cours ; sur un disque lent, \
                   cela peut créer des pics de lag.",
                "Worlds (universe/) or an automatic backup are being saved; on a slow disk \
                   this can cause lag spikes."
            ),
            jit: tr!(
                "Normal pendant les premières minutes. Le cache AOT (HytaleServer.aot), utilisé automatiquement \
                  s'il est présent, raccourcit cette phase.",
                "Normal during the first minutes. The AOT cache (HytaleServer.aot), used automatically \
                  when present, shortens this phase."
            ),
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
        || tr!("Thread principal", "Main thread").to_owned(),
        |w| trf!("Monde « {w} »", "World “{w}”"),
    );
    if tick >= 90.0 {
        out.push(finding(
            Severity::Critical,
            trf!(
                "{subject} saturé ({tick:.0} % d'un cœur)",
                "{subject} saturated ({tick:.0} % of one core)"
            ),
            trf!(
                "Le tick ne tient plus {} TPS. {}",
                "The tick can no longer hold {} TPS. {}",
                tips.tps,
                tips.tick_fix
            ),
        ));
    } else if tick >= 70.0 {
        out.push(finding(
            Severity::Warn,
            trf!(
                "{subject} chargé ({tick:.0} % d'un cœur)",
                "{subject} busy ({tick:.0} % of one core)"
            ),
            tr!(
                "Proche de la limite : surveille les pics (fermes, joueurs qui explorent).",
                "Close to the limit: watch for spikes (farms, exploring players)."
            ),
        ));
    }
    if live.current.cpu_pct >= 90.0 {
        out.push(finding(
            Severity::Critical,
            trf!("Tous les cœurs alloués sont saturés ({:.0} %)", "All allocated cores are saturated ({:.0} %)", live.current.cpu_pct),
            trf!(
                "{:.1} cœur(s) utilisés sur {} alloué(s) : les workers (chunks, GC) attendent. Alloue plus de cœurs.", "{:.1} core(s) used out of {} allocated: workers (chunks, GC) are waiting. Allocate more cores.",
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
                trf!("Cœur {} partagé avec d'autres programmes ({others:.0} %)", "Core {} shared with other programs ({others:.0} %)", core.cpu),
                tr!("Le thread de tick tourne sur un cœur aussi utilisé ailleurs (jeu, navigateur, autre serveur). \
                 Épingle le serveur sur des cœurs dédiés (Ressources → Cœurs alloués).", "The tick thread runs on a core also used elsewhere (game, browser, another server). \
                 Pin the server to dedicated cores (Resources → Allocated cores)."),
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
            trf!(
                "Ramasse-miettes très actif ({gc:.0} % du temps)",
                "Garbage collector very busy ({gc:.0} % of the time)"
            ),
            advice(game).gc_fix,
        ));
    } else if let Some(r) = heap_ratio.filter(|r| *r >= 90.0) {
        out.push(finding(
            Severity::Warn,
            trf!("Heap presque plein ({r:.0} %)", "Heap almost full ({r:.0} %)"),
            tr!("Normal par moments avec G1, inquiétant si ça dure : le GC va devoir travailler davantage.", "Normal at times with G1, worrying if it lasts: the GC will have to work harder."),
        ));
    }
}

fn other_findings(live: &Live, game: Game, warming: bool, out: &mut Vec<Finding>) {
    let tips = advice(game);
    let chunks = activity_load(live, Activity::Chunks);
    if chunks >= 150.0 {
        out.push(finding(
            Severity::Info,
            trf!(
                "Génération/chargement de chunks intense ({chunks:.0} % d'un cœur)",
                "Heavy chunk generation/loading ({chunks:.0} % of one core)"
            ),
            tips.chunks,
        ));
    }
    let parallel = activity_load(live, Activity::Parallel);
    if parallel >= 150.0 {
        out.push(finding(
            Severity::Info,
            trf!("Pool parallèle chargé ({parallel:.0} % d'un cœur)", "Busy parallel pool ({parallel:.0} % of one core)"),
            tr!("Tâches parallèles du serveur (ForkJoinPool). Les threads virtuels Java s'exécutent sur ces \
             workers : leur charge est comptée ici, sans détail possible par tâche.", "The server's parallel tasks (ForkJoinPool). Java virtual threads run on these \
             workers: their load is counted here, with no per-task detail possible."),
        ));
    }
    let net = activity_load(live, Activity::Network);
    if net >= 50.0 {
        out.push(finding(
            Severity::Warn,
            trf!(
                "Réseau chargé ({net:.0} % d'un cœur)",
                "Busy network ({net:.0} % of one core)"
            ),
            tips.network,
        ));
    }
    if live.current.disk_write_kbps >= 50.0 * 1024.0 {
        out.push(finding(
            Severity::Info,
            trf!(
                "Écritures disque importantes ({:.0} Mo/s)",
                "Heavy disk writes ({:.0} MB/s)",
                live.current.disk_write_kbps / 1024.0
            ),
            tips.disk,
        ));
    }
    if warming && activity_load(live, Activity::Jit) >= 50.0 {
        out.push(finding(
            Severity::Info,
            tr!("Compilation JIT (démarrage)", "JIT compilation (startup)"),
            tips.jit,
        ));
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
            tr!("Tick du monde le plus chargé", "Busiest world tick")
        } else {
            "Tick"
        };
        out.push(finding(
            Severity::Ok,
            tr!("Rien d'anormal", "Nothing abnormal"),
            trf!(
                "{tick} {:.0} % d'un cœur, {:.0} % des cœurs alloués, GC {:.1} %.",
                "{tick} {:.0} % of one core, {:.0} % of allocated cores, GC {:.1} %.",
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
    use crate::metrics::threads::tests::thread;
    use crate::metrics::{CoreUsage, Sample, ThreadUsage, worlds};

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
        assert!(
            tick.first()
                .is_some_and(|f| f.severity == Severity::Critical
                    && f.title.contains("principal")
                    && f.detail.contains("20 TPS")
                    && f.detail.contains("Lithium"))
        );
        let shared = diagnose(&live(50.0, 40.0, 0.5, 45.0), mc, 4096, Some(600));
        assert!(shared.iter().any(|f| f.title.contains("partagé")));
        let gc = diagnose(&live(40.0, 40.0, 15.0, 0.0), mc, 4096, Some(600));
        assert!(gc.iter().any(|f| f.title.contains("miettes")));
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
        assert!(
            parallel
                .iter()
                .any(|f| f.detail.contains("threads virtuels"))
        );
    }
}
