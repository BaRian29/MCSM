//! Onglet « Ressources » : CPU, thread principal, mémoire et disque rapportés à ce qui est
//! alloué au serveur, diagnostic du lag, stockage, et choix des cœurs (Admin).
//!
//! Même source que l'onglet du PC (`get_metrics`, `cpu_topology`, `set_cpu_cores`), mise en
//! page sur une colonne : cartes 2 × 2, sections repliables pour les cœurs et les threads.

use mcsm_core::{tr, trf};
use std::collections::BTreeSet;

use egui::{Color32, RichText, Sense, Stroke};
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::manager::ServerMetrics;
use mcsm_core::metrics::{Activity, Live, Sample, Severity, WorldLoad, to_f64};
use mcsm_core::model::Game;
use mcsm_core::topology::{CpuInfo, format_cpu_list};

use crate::host::{Ops, Refresh};
use crate::theme;

/// Hauteur des courbes d'historique.
const SPARK: f32 = 34.0;
/// Threads affichés.
const TOP_THREADS: usize = 12;

/// egui travaille en `f32` ; Rust stable n'offre aucune conversion `f64 → f32` sans `as`.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "conversion d'affichage f64 → f32, perte de précision sans effet visible"
)]
const fn f32_of(v: f64) -> f32 {
    v as f32
}

fn usize_f64(n: usize) -> f64 {
    to_f64(u64::try_from(n).unwrap_or(u64::MAX))
}

fn load_color(pct: f64) -> Color32 {
    if pct >= 90.0 {
        theme::ERR
    } else if pct >= 70.0 {
        theme::WARN
    } else {
        theme::OK
    }
}

const fn activity_color(a: Activity) -> Color32 {
    match a {
        Activity::Tick => theme::WARN,
        Activity::Chunks => theme::ACCENT,
        Activity::Gc => theme::ERR,
        Activity::Jit => Color32::from_rgb(0xa7, 0x8b, 0xfa),
        Activity::Network => theme::ACCENT_2,
        Activity::Io => Color32::from_rgb(0xe0, 0x8a, 0x4a),
        Activity::Parallel => Color32::from_rgb(0x5e, 0xc4, 0xb6),
        Activity::Other => theme::MUTED,
    }
}

const fn severity_style(s: Severity) -> (&'static str, Color32) {
    match s {
        Severity::Critical => ("✖", theme::ERR),
        Severity::Warn => ("⚠", theme::WARN),
        Severity::Info => ("ℹ", theme::ACCENT_2),
        Severity::Ok => ("✔", theme::OK),
    }
}

fn gib(mb: u64) -> String {
    trf!("{:.1} Go", "{:.1} GB", to_f64(mb) / 1024.0)
}

/// Barre `frac` ∈ [0, 1] sur toute la largeur restante moins `reserve`.
fn bar(ui: &mut egui::Ui, frac: f64, color: Color32, reserve: f32) {
    let width = (ui.available_width() - reserve).max(40.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 10.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, theme::BG_DEEP);
    let fill = egui::Rect::from_min_size(
        rect.min,
        egui::vec2(width * f32_of(frac.clamp(0.0, 1.0)), rect.height()),
    );
    painter.rect_filled(fill, 3.0, color);
}

/// Barre double : charge totale du cœur (gris) et part du serveur (sarcelle).
fn split_bar(ui: &mut egui::Ui, total: f64, part: f64, reserve: f32) {
    let width = (ui.available_width() - reserve).max(40.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 10.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, theme::BG_DEEP);
    let w = |p: f64| width * f32_of((p / 100.0).clamp(0.0, 1.0));
    for (pct, color) in [
        (total, theme::MUTED.gamma_multiply(0.6)),
        (part, theme::ACCENT),
    ] {
        painter.rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(w(pct), rect.height())),
            3.0,
            color,
        );
    }
}

/// Courbe d'historique sur [0, max].
fn sparkline(ui: &mut egui::Ui, values: &[f64], max: f64, color: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, SPARK), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, theme::BG_DEEP);
    let last = usize_f64(values.len().saturating_sub(1));
    if last < 1.0 || max <= 0.0 {
        return;
    }
    let step = rect.width() / f32_of(last);
    let points: Vec<egui::Pos2> = values
        .iter()
        .zip(0_u32..)
        .map(|(v, i)| {
            let x = step.mul_add(f32_of(f64::from(i)), rect.left());
            let y = rect
                .height()
                .mul_add(-f32_of((v / max).clamp(0.0, 1.0)), rect.bottom());
            egui::pos2(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.6, color)));
}

fn series(history: &[Sample], f: impl Fn(&Sample) -> f64) -> Vec<f64> {
    history.iter().map(f).collect()
}

/// Une petite carte chiffrée.
struct Stat {
    title: String,
    big: String,
    color: Color32,
    sub: String,
    curve: Vec<f64>,
    max: f64,
    curve_color: Color32,
}

fn stat_card(ui: &mut egui::Ui, s: &Stat) {
    theme::card()
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(theme::muted(&s.title).strong());
            ui.label(RichText::new(&s.big).size(21.0).strong().color(s.color));
            ui.label(theme::muted(&s.sub));
            sparkline(ui, &s.curve, s.max, s.curve_color);
        });
}

/// Cadence cible du jeu.
const fn tps(game: Game) -> u32 {
    match game {
        Game::Minecraft | Game::Horizon => 20,
        Game::Hytale => 30,
    }
}

/// Titre et sous-titre de la carte « tick » : un thread principal (Minecraft) ou une boucle
/// de tick par monde (Hytale, on montre le monde le plus chargé).
fn tick_labels(live: &Live, game: Game) -> (String, String) {
    match game {
        Game::Hytale => (
            live.worlds.first().map_or_else(
                || tr!("TICK DES MONDES", "WORLD TICK").to_owned(),
                |w| trf!("TICK « {} »", "TICK “{}”", w.world.to_uppercase()),
            ),
            trf!(
                "monde le plus chargé · 100 % = < {} TPS",
                "busiest world · 100 % = < {} TPS",
                tps(game)
            ),
        ),
        Game::Minecraft | Game::Horizon => (
            tr!("TICK PRINCIPAL", "MAIN TICK").to_owned(),
            trf!(
                "d'un cœur · 100 % = < {} TPS",
                "of one core · 100 % = < {} TPS",
                tps(game)
            ),
        ),
    }
}

fn stats(live: &Live, m: &ServerMetrics, game: Game) -> [Stat; 4] {
    let (tick_title, tick_sub) = tick_labels(live, game);
    let cur = &live.current;
    let h = &live.history;
    let xmx = u64::from(m.memory.max_mb());
    let max = live
        .heap
        .as_ref()
        .and_then(|x| x.max_mb)
        .map_or(xmx, |x| x.min(xmx));
    let heap_pct = cur
        .heap_used_mb
        .map_or(0.0, |u| to_f64(u) / to_f64(max.max(1)) * 100.0);
    let (mem_big, mem_sub) = live.heap.as_ref().map_or_else(
        || {
            (
                gib(cur.rss_mb),
                trf!("processus · Xmx {}", "process · Xmx {}", gib(max)),
            )
        },
        |heap| {
            let gc = cur
                .gc_pct
                .map_or_else(|| "—".to_owned(), |g| format!("{g:.1} %"));
            (
                format!("{} / {}", gib(heap.used_mb), gib(max)),
                trf!("heap Java · GC {gc}", "Java heap · GC {gc}"),
            )
        },
    );
    let disk_peak = h.iter().map(|s| s.disk_write_kbps).fold(1024.0, f64::max);
    [
        Stat {
            title: tr!("CPU ALLOUÉ", "ALLOCATED CPU").to_owned(),
            big: format!("{:.0} %", cur.cpu_pct),
            color: load_color(cur.cpu_pct),
            sub: trf!(
                "{:.1} cœur sur {} ({})",
                "{:.1} core out of {} ({})",
                live.cores_used,
                live.allowed_cpus.len(),
                format_cpu_list(&live.allowed_cpus)
            ),
            curve: series(h, |s| s.cpu_pct),
            max: 100.0,
            curve_color: theme::ACCENT,
        },
        Stat {
            title: tick_title,
            big: format!("{:.0} %", cur.tick_pct),
            color: load_color(cur.tick_pct),
            sub: tick_sub,
            curve: series(h, |s| s.tick_pct),
            max: 100.0,
            curve_color: theme::WARN,
        },
        Stat {
            title: tr!("MÉMOIRE", "MEMORY").to_owned(),
            big: mem_big,
            color: load_color(heap_pct),
            sub: mem_sub,
            curve: series(h, |s| s.heap_used_mb.map_or(0.0, to_f64)),
            max: to_f64(max),
            curve_color: theme::ACCENT_2,
        },
        Stat {
            title: tr!("DISQUE", "DISK").to_owned(),
            big: trf!("{:.1} Mo/s", "{:.1} MB/s", cur.disk_write_kbps / 1024.0),
            color: theme::TEXT,
            sub: trf!(
                "écriture · lecture {:.1} Mo/s",
                "write · read {:.1} MB/s",
                cur.disk_read_kbps / 1024.0
            ),
            curve: series(h, |s| s.disk_write_kbps),
            max: disk_peak,
            curve_color: theme::MUTED,
        },
    ]
}

/// Mesures, topologie et sélection de cœurs en cours d'édition.
pub struct Resources<'a> {
    pub metrics: Option<&'a ServerMetrics>,
    pub error: Option<&'a str>,
    pub topology: &'a [CpuInfo],
    /// Jeu du serveur : seuils (20 ou 30 TPS) et libellés.
    pub game: Game,
    /// `None` : pas modifiée (on affiche l'allocation actuelle).
    pub selection: &'a mut Option<BTreeSet<u32>>,
}

/// Affiche l'onglet.
pub fn show(ui: &mut egui::Ui, ops: &mut Ops<'_>, server: &str, r: Resources<'_>) {
    let Resources {
        metrics,
        error,
        topology,
        game,
        selection,
    } = r;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some(e) = error {
                theme::error_card(ui, tr!("Mesures indisponibles", "Metrics unavailable"), e);
            }
            let Some(m) = metrics else {
                if error.is_none() {
                    ui.spinner();
                }
                return;
            };
            match &m.live {
                Some(live) => {
                    let [cpu, tick, mem, disk] = stats(live, m, game);
                    for (a, b) in [(cpu, tick), (mem, disk)] {
                        ui.columns(2, |cols| {
                            if let [left, right] = cols {
                                stat_card(left, &a);
                                stat_card(right, &b);
                            }
                        });
                    }
                    diagnosis(ui, m);
                    if !live.worlds.is_empty() {
                        worlds(ui, &live.worlds, game);
                    }
                    activities(ui, live, game);
                    cores(ui, live, topology);
                    threads(ui, live);
                }
                None => {
                    theme::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(theme::muted(tr!(
                            "Serveur arrêté : démarre-le pour voir le CPU, la mémoire et le \
                             diagnostic en direct.",
                            "Server stopped: start it to see CPU, memory and the \
                             diagnosis live."
                        )));
                    });
                }
            }
            storage(ui, m);
            allocation(ui, ops, server, m, topology, game, selection);
        });
}

/// Listes de mesures : lignes serrées (ce ne sont pas des cibles tactiles).
fn dense(ui: &mut egui::Ui) {
    ui.spacing_mut().interact_size.y = 18.0;
    ui.spacing_mut().item_spacing.y = 4.0;
}

fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().color(theme::ACCENT));
        add(ui);
    });
}

fn diagnosis(ui: &mut egui::Ui, m: &ServerMetrics) {
    section(
        ui,
        tr!("D'où vient le lag ?", "Where does the lag come from?"),
        |ui| {
            for f in &m.findings {
                let (icon, color) = severity_style(f.severity);
                ui.label(
                    RichText::new(format!("{icon} {}", f.title))
                        .strong()
                        .color(color),
                );
                ui.label(RichText::new(&f.detail).small());
            }
        },
    );
}

/// Charge par monde (Hytale : une boucle de tick par monde, chacune sur un seul cœur).
fn worlds(ui: &mut egui::Ui, worlds: &[WorldLoad], game: Game) {
    section(ui, tr!("Charge par monde", "Load per world"), |ui| {
        dense(ui);
        ui.label(theme::muted(trf!(
            "tick de chaque monde, en % d'un cœur (100 % = le monde ne tient plus {} TPS)",
            "tick of each world, as % of one core (100 % = the world can no longer hold {} TPS)",
            tps(game)
        )));
        for w in worlds {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&w.world).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{:.0} %", w.tick_pct)).monospace());
                });
            });
            bar(ui, w.tick_pct / 100.0, load_color(w.tick_pct), 0.0);
            let core = w.tick_cpu.map_or_else(|| "—".to_owned(), |c| c.to_string());
            ui.label(theme::muted(trf!(
                "éclairage {:.0} % · carte {:.0} % · cœur {core}",
                "lighting {:.0} % · map {:.0} % · core {core}",
                w.lighting_pct,
                w.map_pct
            )));
        }
        if worlds.iter().any(|w| w.world.contains('…')) {
            ui.label(theme::muted(tr!(
                "« … » : nom incomplet (nom de thread tronqué par le système, jcmd indisponible).",
                "“…”: incomplete name (thread name truncated by the system, jcmd unavailable)."
            )));
        }
    });
}

fn activities(ui: &mut egui::Ui, live: &Live, game: Game) {
    section(
        ui,
        tr!("Répartition par activité", "Breakdown by activity"),
        |ui| {
            dense(ui);
            ui.label(theme::muted(tr!(
                "en % d'un cœur (200 % = deux cœurs pleins)",
                "as % of one core (200 % = two full cores)"
            )));
            let scale = live
                .activities
                .iter()
                .map(|(_, v)| *v)
                .fold(100.0, f64::max);
            for (a, v) in &live.activities {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(a.label()).small().color(activity_color(*a)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{v:.0} %")).monospace());
                    });
                });
                bar(ui, v / scale, activity_color(*a), 0.0);
            }
            let parallel = live
                .activities
                .iter()
                .any(|(a, _)| *a == Activity::Parallel);
            if game == Game::Hytale || parallel {
                ui.label(theme::muted(
                tr!("Threads virtuels Java : invisibles pour le système, ils tournent sur les workers \
                 ForkJoinPool. Leur charge est comptée dans « Pool parallèle », sans détail par tâche.", "Java virtual threads: invisible to the system, they run on the ForkJoinPool \
                 workers. Their load is counted under “Parallel pool”, without per-task detail."),
            ));
            }
        },
    );
}

fn cores(ui: &mut egui::Ui, live: &Live, topo: &[CpuInfo]) {
    let busy = live.cores.iter().filter(|c| c.allowed).count();
    let title = trf!(
        "Cœurs ({busy} alloués sur {})",
        "Cores ({busy} allocated out of {})",
        live.cores.len()
    );
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::CollapsingHeader::new(RichText::new(title).strong().color(theme::ACCENT))
            .id_salt("cores")
            .show(ui, |ui| {
                dense(ui);
                ui.label(theme::muted(tr!(
                    "sarcelle : serveur · gris : autres programmes",
                    "teal: server · grey: other programs"
                )));
                for c in &live.cores {
                    let kind = topo
                        .iter()
                        .find(|t| t.cpu == c.cpu)
                        .map_or("", |t| t.kind.label());
                    let color = if c.allowed {
                        theme::TEXT
                    } else {
                        theme::MUTED.gamma_multiply(0.6)
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{:>2} {kind:<2}", c.cpu))
                                .monospace()
                                .color(color),
                        );
                        split_bar(ui, c.total_pct, c.server_pct, 86.0);
                        ui.label(
                            RichText::new(format!("{:.0}/{:.0} %", c.server_pct, c.total_pct))
                                .monospace()
                                .small()
                                .color(color),
                        );
                    });
                }
            });
    });
}

fn threads(ui: &mut egui::Ui, live: &Live) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::CollapsingHeader::new(
            RichText::new(tr!("Threads les plus actifs", "Most active threads"))
                .strong()
                .color(theme::ACCENT),
        )
        .id_salt("threads")
        .show(ui, |ui| {
            dense(ui);
            for t in live
                .threads
                .iter()
                .filter(|t| t.cpu_pct >= 0.5)
                .take(TOP_THREADS)
            {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&t.name).monospace().small());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let core = t.cpu.map_or_else(|| "—".to_owned(), |c| c.to_string());
                        ui.label(theme::muted(trf!("cœur {core}", "core {core}")));
                        ui.label(RichText::new(format!("{:.0} %", t.cpu_pct)).monospace());
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t.activity.label())
                            .small()
                            .color(activity_color(t.activity)),
                    );
                    bar(ui, t.cpu_pct / 100.0, load_color(t.cpu_pct), 0.0);
                });
            }
        });
    });
}

fn storage(ui: &mut egui::Ui, m: &ServerMetrics) {
    let Some(st) = &m.storage else {
        section(ui, tr!("Stockage", "Storage"), |ui| {
            ui.label(theme::muted(tr!("Calcul en cours…", "Computing…")));
        });
        return;
    };
    section(
        ui,
        &trf!("Stockage — {}", "Storage — {}", human_bytes(st.total_bytes)),
        |ui| {
            dense(ui);
            if let Some(free) = st.disk_free_bytes {
                let low = free < 5 * 1024 * 1024 * 1024;
                let text = RichText::new(trf!(
                    "{} libres sur la partition",
                    "{} free on the partition",
                    human_bytes(free)
                ))
                .small()
                .color(if low { theme::WARN } else { theme::MUTED });
                ui.label(text);
            }
            let rows: Vec<(String, u64)> = st
                .worlds
                .iter()
                .map(|(n, b)| (trf!("Monde « {n} »", "World “{n}”"), *b))
                .chain([
                    ("Mods, plugins, configs".to_owned(), st.mods_bytes),
                    (
                        tr!("Logs, crash-reports", "Logs, crash reports").to_owned(),
                        st.logs_bytes,
                    ),
                    (
                        tr!("Runtime (bibliothèques, jars)", "Runtime (libraries, jars)")
                            .to_owned(),
                        st.runtime_bytes,
                    ),
                    (tr!("Autres", "Other").to_owned(), st.other_bytes),
                    (tr!("Sauvegardes", "Backups").to_owned(), st.backups_bytes),
                ])
                .filter(|(_, b)| *b > 0)
                .collect();
            let scale = rows.iter().map(|(_, b)| *b).max().unwrap_or(1).max(1);
            for (name, bytes) in &rows {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).small());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(human_bytes(*bytes)).monospace().small());
                    });
                });
                bar(ui, to_f64(*bytes) / to_f64(scale), theme::ACCENT_2, 0.0);
            }
        },
    );
}

/// Étiquette d'un processeur logique : numéro, type (P, E, 3D) et SMT.
fn cpu_label(c: &CpuInfo) -> String {
    let ht = c.siblings.len() > 1 && c.siblings.first() != Some(&c.cpu);
    [
        Some(c.cpu.to_string()),
        Some(c.kind.label())
            .filter(|k| !k.is_empty())
            .map(str::to_owned),
        ht.then(|| "HT".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// Groupes de cache L3 (CCD / cluster), dans l'ordre de la topologie.
fn l3_groups(topo: &[CpuInfo]) -> Vec<(Option<u32>, Vec<&CpuInfo>)> {
    let mut keys: Vec<Option<u32>> = topo.iter().map(|c| c.l3_group).collect();
    keys.dedup();
    keys.into_iter()
        .map(|g| (g, topo.iter().filter(|c| c.l3_group == g).collect()))
        .collect()
}

fn allocation(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    server: &str,
    m: &ServerMetrics,
    topo: &[CpuInfo],
    game: Game,
    selection: &mut Option<BTreeSet<u32>>,
) {
    let admin = ops.can("set_cpu_cores");
    let current: BTreeSet<u32> = m.cpu.cores().map_or_else(
        || m.online_cpus.iter().copied().collect(),
        |c| c.iter().copied().collect(),
    );
    let now = m
        .cpu
        .cores()
        .map_or_else(|| tr!("tous", "all").to_owned(), format_cpu_list);
    section(
        ui,
        &trf!("Cœurs alloués — {now}", "Allocated cores — {now}"),
        |ui| {
            if !admin {
                ui.label(theme::muted(tr!(
                    "Réservé aux codes Admin.",
                    "Admin codes only."
                )));
                return;
            }
            let tick = match game {
                Game::Minecraft | Game::Horizon => tr!(
                    "Le tick n'utilise qu'un cœur",
                    "The tick only uses one core"
                ),
                Game::Hytale => tr!(
                    "Chaque monde a sa boucle de tick sur un seul cœur",
                    "Each world has its tick loop on a single core"
                ),
            };
            ui.label(theme::muted(trf!(
                "{tick} : donne des cœurs rapides et dédiés (même CCD, 3D V-Cache, pas de \
             cœurs E), et 2 à 4 cœurs pour les chunks et le GC. Appliqué immédiatement.",
                "{tick}: give fast, dedicated cores (same CCD, 3D V-Cache, no \
             E cores), and 2 to 4 cores for chunks and GC. Applied immediately."
            )));
            // Sans modification en cours, on affiche toujours l'allocation renvoyée par l'hôte :
            // aucune copie à resynchroniser après « Appliquer ».
            let mut chosen = selection.clone().unwrap_or_else(|| current.clone());
            let mut edited = false;
            for (group, members) in l3_groups(topo) {
                let l3 = members
                    .first()
                    .and_then(|c| c.l3_kb)
                    .map_or_else(String::new, |kb| {
                        trf!(" · L3 {} Mo", " · L3 {} MB", kb / 1024)
                    });
                let name = group.map_or_else(|| "?".to_owned(), |g| g.to_string());
                ui.label(theme::muted(trf!("Groupe {name}{l3}", "Group {name}{l3}")));
                ui.horizontal_wrapped(|ui| {
                    for c in members {
                        let mut on = chosen.contains(&c.cpu);
                        if ui.toggle_value(&mut on, cpu_label(c)).changed() {
                            edited = true;
                            if on {
                                chosen.insert(c.cpu);
                            } else {
                                chosen.remove(&c.cpu);
                            }
                        }
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::button(tr!("Tous", "All"))).clicked() {
                    edited = true;
                    chosen = m.online_cpus.iter().copied().collect();
                }
                let changed = chosen != current;
                if ui
                    .add_enabled(
                        changed && !chosen.is_empty(),
                        theme::primary(tr!("Appliquer", "Apply")),
                    )
                    .clicked()
                {
                    let all = chosen.len() == m.online_cpus.len();
                    let cores = if all {
                        Vec::new()
                    } else {
                        chosen.iter().copied().collect()
                    };
                    ops.send(
                        Request::SetCpuCores {
                            server: server.to_owned(),
                            cores,
                        },
                        tr!("Cœurs alloués mis à jour", "Allocated cores updated"),
                        Refresh::Resources,
                    );
                }
                if changed && ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                    *selection = None;
                    edited = false;
                }
            });
            if edited {
                *selection = (chosen != current).then_some(chosen);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcsm_core::topology::CoreKind;

    fn cpu(n: u32, siblings: Vec<u32>, l3: u32, kind: CoreKind) -> CpuInfo {
        CpuInfo {
            cpu: n,
            core_id: n,
            package: 0,
            siblings,
            l3_group: Some(l3),
            l3_kb: Some(32_768),
            max_mhz: None,
            kind,
        }
    }

    #[test]
    fn labels() {
        assert_eq!(
            cpu_label(&cpu(0, vec![0, 8], 0, CoreKind::VCache)),
            "0 · 3D"
        );
        assert_eq!(
            cpu_label(&cpu(8, vec![0, 8], 0, CoreKind::VCache)),
            "8 · 3D · HT"
        );
        assert_eq!(cpu_label(&cpu(3, vec![3], 0, CoreKind::Standard)), "3");
    }

    #[test]
    fn groups_keep_order() {
        let topo = [
            cpu(0, vec![0], 0, CoreKind::Standard),
            cpu(1, vec![1], 0, CoreKind::Standard),
            cpu(2, vec![2], 2, CoreKind::Efficiency),
        ];
        let groups: Vec<(Option<u32>, Vec<u32>)> = l3_groups(&topo)
            .into_iter()
            .map(|(g, m)| (g, m.iter().map(|c| c.cpu).collect()))
            .collect();
        assert_eq!(groups, vec![(Some(0), vec![0, 1]), (Some(2), vec![2])]);
    }
}
