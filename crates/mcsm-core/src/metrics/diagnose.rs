//! Diagnostic « d'où vient le lag ? », avec les seuils et conseils de chaque jeu.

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
            format!(
                "Écritures disque importantes ({:.0} Mo/s)",
                live.current.disk_write_kbps / 1024.0
            ),
            tips.disk,
        ));
    }
    if warming && activity_load(live, Activity::Jit) >= 50.0 {
        out.push(finding(
            Severity::Info,
            "Compilation JIT (démarrage)",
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
