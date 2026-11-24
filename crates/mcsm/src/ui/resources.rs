//! Onglet « Ressources » : CPU (cœurs alloués, threads, cœurs), mémoire, disque, diagnostic,
//! et choix des cœurs alloués.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Sense, Stroke};
use mcsm_core::http::human_bytes;
use mcsm_core::manager::ServerMetrics;
use mcsm_core::metrics::{Activity, Live, Sample, Severity, to_f64};
use mcsm_core::model::{Game, ServerSummary};
use mcsm_core::topology::{CpuInfo, format_cpu_list};

use super::{App, theme};

/// État de l'onglet.
#[derive(Default)]
pub struct ResourcesView {
    metrics: Option<(Instant, ServerMetrics)>,
    metrics_tried: Option<Instant>,
    topology: Option<Vec<CpuInfo>>,
    /// Sélection en cours d'édition (`None` = pas modifiée).
    selection: Option<BTreeSet<u32>>,
}

/// egui travaille en `f32` ; Rust stable n'offre aucune conversion `f64 → f32` sans `as`.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "conversion d'affichage f64 → f32, perte de précision sans effet visible"
)]
const fn f32_of(v: f64) -> f32 {
    v as f32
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

/// Barre horizontale `frac` ∈ [0, 1].
fn bar(ui: &mut egui::Ui, frac: f64, color: Color32, width: f32, height: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, theme::BG_DEEP);
    let fill = egui::Rect::from_min_size(
        rect.min,
        egui::vec2(width * f32_of(frac.clamp(0.0, 1.0)), height),
    );
    painter.rect_filled(fill, 3.0, color);
    resp
}

/// Barre double : charge totale (gris) et part du serveur (couleur).
fn split_bar(ui: &mut egui::Ui, total: f64, part: f64, width: f32, height: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, theme::BG_DEEP);
    let w = |p: f64| width * f32_of((p / 100.0).clamp(0.0, 1.0));
    painter.rect_filled(
        egui::Rect::from_min_size(rect.min, egui::vec2(w(total), height)),
        3.0,
        theme::MUTED.gamma_multiply(0.6),
    );
    painter.rect_filled(
        egui::Rect::from_min_size(rect.min, egui::vec2(w(part), height)),
        3.0,
        theme::ACCENT,
    );
    resp
}

/// Courbe d'historique sur [0, max].
fn sparkline(ui: &mut egui::Ui, values: &[f64], max: f64, color: Color32, height: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, theme::BG_DEEP);
    let n = values.len();
    if n < 2 || max <= 0.0 {
        return;
    }
    let step = rect.width() / f32_of(to_f64(u64::try_from(n.saturating_sub(1)).unwrap_or(1)));
    let points: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = step.mul_add(f32_of(to_f64(u64::try_from(i).unwrap_or(0))), rect.left());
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

fn gib(mb: u64) -> String {
    format!("{:.1} Go", to_f64(mb) / 1024.0)
}

fn stat_card(
    ui: &mut egui::Ui,
    title: &str,
    big: &str,
    color: Color32,
    sub: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).small().strong().color(theme::MUTED));
        ui.label(RichText::new(big).size(24.0).strong().color(color));
        ui.label(RichText::new(sub).small().color(theme::MUTED));
        add(ui);
    });
}

/// Affiche l'onglet.
pub fn show(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if super::servers::due(&mut app.server_view.resources.metrics_tried, 2)
        && let Ok(m) = app.target.metrics(&s.id.0)
    {
        app.server_view.resources.metrics = Some((Instant::now(), m));
    }
    if app.server_view.resources.topology.is_none() {
        app.server_view.resources.topology = Some(app.target.topology());
    }
    ui.ctx().request_repaint_after(Duration::from_secs(2));
    let Some((_, m)) = app.server_view.resources.metrics.clone() else {
        ui.spinner();
        return;
    };
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let game = s.flavor.game();
        match &m.live {
            Some(live) => {
                headline(ui, live, &m, game);
                ui.add_space(8.0);
                diagnosis(ui, &m);
                ui.add_space(8.0);
                if !live.worlds.is_empty() {
                    worlds(ui, live, game);
                    ui.add_space(8.0);
                }
                ui.columns(2, |cols| {
                    if let [left, right] = cols {
                        activities(left, live, game);
                        cores(right, live, app.server_view.resources.topology.as_deref().unwrap_or(&[]));
                    }
                });
                ui.add_space(8.0);
                threads(ui, live);
            }
            None => {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("Serveur arrêté — démarre-le pour voir le CPU, la mémoire et le diagnostic en direct.").color(theme::MUTED));
                });
            }
        }
        ui.add_space(8.0);
        storage(ui, &m);
        ui.add_space(8.0);
        allocation(app, ui, s, &m);
    });
}

/// Cadence cible du jeu.
const fn tps(game: Game) -> u32 {
    match game {
        Game::Minecraft => 20,
        Game::Hytale => 30,
    }
}

/// Titre et sous-titre de la carte « tick ».
fn tick_labels(live: &Live, game: Game) -> (String, String) {
    match game {
        Game::Hytale => (
            live.worlds.first().map_or_else(
                || "TICK DES MONDES".to_owned(),
                |w| format!("TICK — MONDE « {} »", w.world.to_uppercase()),
            ),
            format!(
                "le plus chargé, d'un cœur — 100 % = le monde ne tient plus {} TPS",
                tps(game)
            ),
        ),
        Game::Minecraft => (
            "THREAD PRINCIPAL (TICK)".to_owned(),
            format!(
                "d'un cœur — 100 % = le serveur ne tient plus {} TPS",
                tps(game)
            ),
        ),
    }
}

fn headline(ui: &mut egui::Ui, live: &Live, m: &ServerMetrics, game: Game) {
    let cur = &live.current;
    let h = &live.history;
    ui.columns(4, |cols| {
        let [c1, c2, c3, c4] = cols else { return };
        stat_card(
            c1,
            "CPU — CŒURS ALLOUÉS",
            &format!("{:.0} %", cur.cpu_pct),
            load_color(cur.cpu_pct),
            &format!(
                "{:.2} cœur(s) utilisés sur {} ({})",
                live.cores_used,
                live.allowed_cpus.len(),
                format_cpu_list(&live.allowed_cpus)
            ),
            |ui| sparkline(ui, &series(h, |s| s.cpu_pct), 100.0, theme::ACCENT, 46.0),
        );
        let (title, sub) = tick_labels(live, game);
        stat_card(
            c2,
            &title,
            &format!("{:.0} %", cur.tick_pct),
            load_color(cur.tick_pct),
            &sub,
            |ui| sparkline(ui, &series(h, |s| s.tick_pct), 100.0, theme::WARN, 46.0),
        );
        let xmx = u64::from(m.memory.max_mb());
        let max = live
            .heap
            .as_ref()
            .and_then(|x| x.max_mb)
            .map_or(xmx, |h| h.min(xmx));
        let (big, sub) = live.heap.as_ref().map_or_else(
            || {
                (
                    gib(cur.rss_mb),
                    format!("mémoire du processus (heap inconnu) / {} alloués", gib(max)),
                )
            },
            |heap| {
                (
                    format!("{} / {}", gib(heap.used_mb), gib(max)),
                    format!(
                        "heap Java · processus {} · GC {}",
                        gib(cur.rss_mb),
                        cur.gc_pct
                            .map_or_else(|| "—".to_owned(), |g| format!("{g:.1} %"))
                    ),
                )
            },
        );
        let heap_pct = cur
            .heap_used_mb
            .map_or(0.0, |u| to_f64(u) / to_f64(max.max(1)) * 100.0);
        stat_card(
            c3,
            "MÉMOIRE — XMX ALLOUÉ",
            &big,
            load_color(heap_pct),
            &sub,
            |ui| {
                sparkline(
                    ui,
                    &series(h, |s| s.heap_used_mb.map_or(0.0, to_f64)),
                    to_f64(max),
                    theme::ACCENT_2,
                    46.0,
                );
            },
        );
        stat_card(
            c4,
            "DISQUE (E/S)",
            &format!("{:.1} Mo/s", cur.disk_write_kbps / 1024.0),
            theme::TEXT,
            &format!(
                "écriture · lecture {:.1} Mo/s · {} threads",
                cur.disk_read_kbps / 1024.0,
                live.threads_total
            ),
            |ui| {
                let peak = h.iter().map(|s| s.disk_write_kbps).fold(1024.0, f64::max);
                sparkline(
                    ui,
                    &series(h, |s| s.disk_write_kbps),
                    peak,
                    theme::MUTED,
                    46.0,
                );
            },
        );
    });
}

fn diagnosis(ui: &mut egui::Ui, m: &ServerMetrics) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new("Diagnostic — d'où vient le lag ?")
                .strong()
                .color(theme::ACCENT),
        );
        for f in &m.findings {
            let (icon, color) = match f.severity {
                Severity::Critical => ("✖", theme::ERR),
                Severity::Warn => ("⚠", theme::WARN),
                Severity::Info => ("ℹ", theme::ACCENT_2),
                Severity::Ok => ("✔", theme::OK),
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icon).color(color));
                ui.label(RichText::new(&f.title).strong().color(color));
            });
            ui.label(RichText::new(&f.detail).small());
        }
    });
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

/// Charge par monde (Hytale : une boucle de tick par monde).
fn worlds(ui: &mut egui::Ui, live: &Live, game: Game) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Charge par monde").strong().color(theme::ACCENT));
        ui.label(
            RichText::new(format!(
                "en % d'un cœur — chaque monde a sa boucle de tick (100 % = le monde ne tient plus {} TPS)",
                tps(game)
            ))
            .small()
            .color(theme::MUTED),
        );
        egui::Grid::new("worlds")
            .num_columns(5)
            .striped(true)
            .spacing([16.0, 5.0])
            .show(ui, |ui| {
                for h in ["Monde", "Tick", "Éclairage", "Carte", "Cœur"] {
                    ui.label(RichText::new(h).small().color(theme::MUTED));
                }
                ui.end_row();
                for w in &live.worlds {
                    ui.label(RichText::new(&w.world).strong()).on_hover_text(
                        "« … » : nom du monde incomplet (nom de thread tronqué par le système et jcmd indisponible)",
                    );
                    ui.horizontal(|ui| {
                        bar(ui, w.tick_pct / 100.0, load_color(w.tick_pct), 120.0, 12.0);
                        ui.label(RichText::new(format!("{:.0} %", w.tick_pct)).monospace());
                    });
                    for v in [w.lighting_pct, w.map_pct] {
                        ui.label(RichText::new(format!("{v:.0} %")).monospace());
                    }
                    ui.label(
                        RichText::new(w.tick_cpu.map_or_else(|| "—".to_owned(), |c| c.to_string()))
                            .monospace(),
                    );
                    ui.end_row();
                }
            });
    });
}

fn activities(ui: &mut egui::Ui, live: &Live, game: Game) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new("Répartition par activité")
                .strong()
                .color(theme::ACCENT),
        );
        ui.label(
            RichText::new("en % d'un cœur (200 % = deux cœurs pleins)")
                .small()
                .color(theme::MUTED),
        );
        let scale = live
            .activities
            .iter()
            .map(|(_, v)| *v)
            .fold(100.0, f64::max);
        egui::Grid::new("activities")
            .num_columns(3)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                for (a, v) in &live.activities {
                    ui.label(a.label());
                    bar(ui, v / scale, activity_color(*a), 160.0, 12.0);
                    ui.label(RichText::new(format!("{v:.0} %")).monospace());
                    ui.end_row();
                }
            });
        if game == Game::Hytale || live.activities.iter().any(|(a, _)| *a == Activity::Parallel) {
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Threads virtuels Java : invisibles pour le système, ils s'exécutent sur les workers \
                     ForkJoinPool — leur charge est comptée dans « Pool parallèle », sans détail par tâche.",
                )
                .small()
                .color(theme::MUTED),
            );
        }
    });
}

fn cores(ui: &mut egui::Ui, live: &Live, topo: &[CpuInfo]) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Cœurs").strong().color(theme::ACCENT));
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("■ part du serveur")
                    .small()
                    .color(theme::ACCENT),
            );
            ui.label(
                RichText::new("■ autres programmes")
                    .small()
                    .color(theme::MUTED),
            );
            ui.label(
                RichText::new("grisé = non alloué")
                    .small()
                    .color(theme::MUTED),
            );
        });
        // Windows n'expose pas le dernier cœur de chaque thread : charge totale seulement.
        let per_thread = live.threads.iter().any(|t| t.cpu.is_some());
        egui::Grid::new("cores")
            .num_columns(3)
            .spacing([10.0, 5.0])
            .show(ui, |ui| {
                for c in &live.cores {
                    let kind = topo
                        .iter()
                        .find(|t| t.cpu == c.cpu)
                        .map_or("", |t| t.kind.label());
                    let label = RichText::new(format!("CPU {:>2} {kind}", c.cpu)).monospace();
                    ui.label(if c.allowed {
                        label
                    } else {
                        label.color(theme::MUTED.gamma_multiply(0.6))
                    });
                    let resp = split_bar(ui, c.total_pct, c.server_pct, 150.0, 12.0);
                    let tip = if !per_thread {
                        "charge totale du cœur (le système n'indique pas où tournent les threads du serveur)"
                            .to_owned()
                    } else if c.threads.is_empty() {
                        "aucun thread du serveur actif ici".to_owned()
                    } else {
                        format!(
                            "{} (attribution d'après le dernier cœur utilisé par chaque thread)",
                            c.threads.join(", ")
                        )
                    };
                    resp.on_hover_text(tip);
                    let text = if per_thread {
                        format!("{:.0} % · srv {:.0} %", c.total_pct, c.server_pct)
                    } else {
                        format!("{:.0} %", c.total_pct)
                    };
                    ui.label(
                        RichText::new(text)
                            .small()
                            .color(if c.allowed { theme::TEXT } else { theme::MUTED }),
                    );
                    ui.end_row();
                }
            });
    });
}

fn threads(ui: &mut egui::Ui, live: &Live) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new("Threads les plus actifs")
                .strong()
                .color(theme::ACCENT),
        );
        egui::Grid::new("threads")
            .num_columns(4)
            .striped(true)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                for h in ["Thread", "Activité", "% d'un cœur", "Cœur"] {
                    ui.label(RichText::new(h).small().color(theme::MUTED));
                }
                ui.end_row();
                for t in live.threads.iter().filter(|t| t.cpu_pct >= 0.5).take(20) {
                    ui.label(RichText::new(&t.name).monospace());
                    ui.label(RichText::new(t.activity.label()).color(activity_color(t.activity)));
                    ui.horizontal(|ui| {
                        bar(ui, t.cpu_pct / 100.0, load_color(t.cpu_pct), 90.0, 10.0);
                        ui.label(RichText::new(format!("{:.0} %", t.cpu_pct)).monospace());
                    });
                    ui.label(
                        RichText::new(t.cpu.map_or_else(|| "—".to_owned(), |c| c.to_string()))
                            .monospace(),
                    );
                    ui.end_row();
                }
            });
    });
}

fn storage(ui: &mut egui::Ui, m: &ServerMetrics) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        let Some(st) = &m.storage else {
            ui.label(RichText::new("Stockage : calcul en cours…").color(theme::MUTED));
            return;
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Stockage — {}", human_bytes(st.total_bytes)))
                    .strong()
                    .color(theme::ACCENT),
            );
            if let Some(free) = st.disk_free_bytes {
                let color = if free < 5 * 1024 * 1024 * 1024 {
                    theme::WARN
                } else {
                    theme::MUTED
                };
                ui.label(
                    RichText::new(format!("· {} libres sur la partition", human_bytes(free)))
                        .small()
                        .color(color),
                );
            }
        });
        let mut rows: Vec<(String, u64)> = st
            .worlds
            .iter()
            .map(|(n, b)| (format!("Monde « {n} »"), *b))
            .collect();
        rows.extend([
            ("Mods, plugins, configs".to_owned(), st.mods_bytes),
            ("Logs, crash-reports".to_owned(), st.logs_bytes),
            ("Runtime (bibliothèques, jars)".to_owned(), st.runtime_bytes),
            ("Autres".to_owned(), st.other_bytes),
            ("Sauvegardes".to_owned(), st.backups_bytes),
        ]);
        let scale = rows.iter().map(|(_, b)| *b).max().unwrap_or(1).max(1);
        egui::Grid::new("storage")
            .num_columns(3)
            .spacing([12.0, 5.0])
            .show(ui, |ui| {
                for (name, bytes) in rows.iter().filter(|(_, b)| *b > 0) {
                    ui.label(name);
                    bar(
                        ui,
                        to_f64(*bytes) / to_f64(scale),
                        theme::ACCENT_2,
                        200.0,
                        10.0,
                    );
                    ui.label(RichText::new(human_bytes(*bytes)).monospace());
                    ui.end_row();
                }
            });
    });
}

fn allocation(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, m: &ServerMetrics) {
    let game = s.flavor.game();
    let admin = app.can("set_cpu_cores");
    let topo = app
        .server_view
        .resources
        .topology
        .clone()
        .unwrap_or_default();
    let current: BTreeSet<u32> = m.cpu.cores().map_or_else(
        || m.online_cpus.iter().copied().collect(),
        |c| c.iter().copied().collect(),
    );
    let view = &mut app.server_view.resources;
    let mut apply: Option<Vec<u32>> = None;
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Cœurs alloués").strong().color(theme::ACCENT));
        let tick = match game {
            Game::Minecraft => "Le thread de tick n'utilise qu'un cœur",
            Game::Hytale => "Chaque monde a sa boucle de tick sur un seul cœur (plusieurs mondes actifs = plusieurs cœurs chargés)",
        };
        ui.label(
            RichText::new(format!(
                "{tick} : donne au serveur des cœurs rapides et dédiés (même CCD, 3D V-Cache si disponible, pas de cœurs E). \
                 Garde au moins 2 à 4 cœurs pour les chunks et le GC. Appliqué immédiatement, même serveur lancé."
            ))
            .small()
            .color(theme::MUTED),
        );
        let selection = view.selection.get_or_insert_with(|| current.clone());
        ui.add_enabled_ui(admin, |ui| {
            // Regroupement par cache L3 (CCD / cluster).
            let mut groups: Vec<Option<u32>> = topo.iter().map(|c| c.l3_group).collect();
            groups.dedup();
            for g in groups {
                ui.horizontal_wrapped(|ui| {
                    let members: Vec<&CpuInfo> = topo.iter().filter(|c| c.l3_group == g).collect();
                    let l3 = members.first().and_then(|c| c.l3_kb).map_or_else(String::new, |kb| format!(" · L3 {} Mo", kb / 1024));
                    ui.label(RichText::new(format!("Groupe {}{l3}", g.map_or_else(|| "?".to_owned(), |x| x.to_string()))).small().color(theme::MUTED));
                    for c in members {
                        let mut on = selection.contains(&c.cpu);
                        let ht = c.siblings.len() > 1 && c.siblings.first() != Some(&c.cpu);
                        let kind = c.kind.label();
                        let label = format!(
                            "{}{}{}",
                            c.cpu,
                            if kind.is_empty() { String::new() } else { format!(" · {kind}") },
                            if ht { " · HT" } else { "" }
                        );
                        let tip = format!("cœur physique {} · SMT {}", c.core_id, format_cpu_list(&c.siblings));
                        if ui.checkbox(&mut on, label).on_hover_text(tip).changed() {
                            if on {
                                selection.insert(c.cpu);
                            } else {
                                selection.remove(&c.cpu);
                            }
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                if ui.button("Tous les cœurs").clicked() {
                    *selection = m.online_cpus.iter().copied().collect();
                }
                let changed = *selection != current;
                if ui.add_enabled(changed && !selection.is_empty(), theme::primary("Appliquer")).clicked() {
                    let all = selection.len() == m.online_cpus.len();
                    apply = Some(if all { Vec::new() } else { selection.iter().copied().collect() });
                }
                ui.label(
                    RichText::new(format!(
                        "actuel : {}",
                        m.cpu.cores().map_or_else(|| "tous".to_owned(), format_cpu_list)
                    ))
                    .small()
                    .color(theme::MUTED),
                );
            });
        });
        if !admin {
            ui.label(RichText::new("Réservé aux codes Admin.").small().color(theme::MUTED));
        }
    });
    if let Some(cores) = apply {
        let r = app.target.set_cpu(&s.id.0, cores);
        app.server_view.resources.selection = None;
        app.server_view.resources.metrics = None;
        app.server_view.resources.metrics_tried = None;
        app.report("Cœurs alloués mis à jour", r);
    }
}
