//! Page « Serveurs » : liste, console, configuration, mods/plugins, sauvegardes.

use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Sense, Stroke};
use mcsm_core::backup::BackupInfo;
use mcsm_core::control::Request;
use mcsm_core::manager::ServerDetail;
use mcsm_core::model::{ContentItem, Game, LogLine, ServerId, ServerSummary};
use mcsm_core::modrinth::Hit;

use super::{App, Remote, create, theme};

mod backups;
mod config;
mod console;
mod content;

use config::ConfigForm;

const MAX_CONSOLE: usize = 5000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Console,
    Config,
    Content,
    Backups,
    Resources,
}

/// État de la vue d'un serveur ; réinitialisé quand la sélection change.
#[derive(Default)]
pub struct ServerView {
    tab: Tab,
    for_server: Option<ServerId>,
    console: Vec<LogLine>,
    last_seq: u64,
    input: String,
    detail: Option<(Instant, ServerDetail)>,
    /// Dernière tentative de chargement du détail / du formulaire (même en cas d'échec,
    /// pour ne pas réessayer à chaque image, surtout à distance).
    detail_tried: Option<Instant>,
    config_tried: Option<Instant>,
    config: Option<ConfigForm>,
    content: Option<(Instant, Vec<ContentItem>)>,
    query: String,
    results: Remote<Vec<Hit>>,
    backups: Option<(Instant, Vec<BackupInfo>)>,
    logs_at: Option<Instant>,
    pub resources: super::resources::ResourcesView,
    confirm_delete: Option<bool>,
}

impl ServerView {
    /// Oublie les données en cache pour les recharger à la prochaine image.
    pub fn invalidate(&mut self) {
        self.detail = None;
        self.detail_tried = None;
        self.content = None;
        self.config = None;
        self.config_tried = None;
    }
}

/// `true` (et note l'instant) si la dernière tentative date de plus de `secs` secondes.
pub fn due(tried: &mut Option<Instant>, secs: u64) -> bool {
    let stale = tried.is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
    if stale {
        *tried = Some(Instant::now());
    }
    stale
}

fn fresh<T>(slot: Option<&(Instant, T)>, secs: u64) -> bool {
    slot.is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(secs))
}

fn open_path(path: &std::path::Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

/// Affiche la page.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    egui::Panel::left("server_list")
        .resizable(true)
        .default_size(280.0)
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .inner_margin(egui::Margin::same(12)),
        )
        .show(ui, |ui| sidebar(app, ui));
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(18)),
        )
        .show(ui, |ui| {
            if let Some(e) = app.target_error.clone() {
                theme::card()
                    .stroke(Stroke::new(1.0, theme::ERR))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(format!("⚠ {} injoignable", app.target.label()))
                                .strong()
                                .color(theme::ERR),
                        );
                        ui.label(RichText::new(e).small());
                    });
                ui.add_space(8.0);
            }
            let selected = app.selected_summary().cloned();
            match selected {
                Some(summary) => server_page(app, ui, &summary),
                None => welcome(app, ui),
            }
        });
}

fn sidebar(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                app.can("create_server"),
                theme::primary("+  Nouveau serveur"),
            )
            .clicked()
        {
            app.create = Some(create::CreateDialog::new());
        }
        if ui
            .button("⟳")
            .on_hover_text("Rescanner les serveurs et Java")
            .clicked()
        {
            app.target.rescan();
            app.refresh(true);
        }
    });
    ui.add_space(8.0);
    ui.label(
        RichText::new("SERVEURS")
            .small()
            .strong()
            .color(theme::MUTED),
    );
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let servers = app.servers.clone();
            for s in &servers {
                let selected = app.selected.as_ref() == Some(&s.id);
                let resp = egui::Frame::new()
                    .fill(if selected {
                        theme::SURFACE_HI
                    } else {
                        theme::SURFACE
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if selected {
                            theme::ACCENT
                        } else {
                            theme::BORDER
                        },
                    ))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("●").color(theme::state_color(s.state)));
                            ui.label(RichText::new(&s.name).strong());
                        });
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(s.flavor.label())
                                    .small()
                                    .color(theme::flavor_color(s.flavor)),
                            );
                            ui.label(RichText::new(&s.mc_version).small().color(theme::MUTED));
                            if s.state.is_alive() {
                                ui.label(
                                    RichText::new(format!("· {} joueur(s)", s.players.len()))
                                        .small()
                                        .color(theme::MUTED),
                                );
                            }
                        });
                    })
                    .response;
                let click = ui.interact(resp.rect, ui.scope_id().with(&s.id.0), Sense::click());
                if click.clicked() {
                    app.selected = Some(s.id.clone());
                }
                ui.add_space(4.0);
            }
        });
}

fn welcome(app: &mut App, ui: &mut egui::Ui) {
    ui.vertical_centered(|ui| {
        ui.add_space(80.0);
        ui.label(RichText::new("◆").size(56.0).color(theme::ACCENT));
        ui.heading("Bienvenue dans MCSM");
        ui.label(
            RichText::new("Crée un serveur Minecraft (vanilla, Paper, Fabric, Forge, NeoForge, modpack Modrinth) ou Hytale, ou importe un serveur existant.")
                .color(theme::MUTED),
        );
        ui.add_space(12.0);
        if ui.add(theme::primary("+  Créer mon premier serveur")).clicked() {
            app.create = Some(create::CreateDialog::new());
        }
    });
}

fn reset_if_changed(view: &mut ServerView, id: &ServerId) {
    if view.for_server.as_ref() != Some(id) {
        let tab = view.tab;
        *view = ServerView {
            tab,
            for_server: Some(id.clone()),
            ..ServerView::default()
        };
    }
}

fn server_page(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    reset_if_changed(&mut app.server_view, &s.id);
    if due(&mut app.server_view.detail_tried, 2) {
        match app.target.detail(&s.id.0) {
            Ok(d) => app.server_view.detail = Some((Instant::now(), d)),
            // Garder le dernier détail connu : l'erreur s'affiche déjà en tête de page.
            Err(_) if app.server_view.detail.is_some() => {}
            Err(_) => app.server_view.detail = None,
        }
    }
    header(app, ui, s);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        for (tab, label) in [
            (Tab::Console, "Console"),
            (Tab::Config, "Configuration"),
            (Tab::Content, "Mods / Plugins"),
            (Tab::Resources, "Ressources"),
            (Tab::Backups, "Sauvegardes"),
        ] {
            let on = app.server_view.tab == tab;
            let text = RichText::new(label).color(if on { theme::ACCENT } else { theme::TEXT });
            if ui.selectable_label(on, text).clicked() {
                app.server_view.tab = tab;
            }
        }
    });
    ui.separator();
    match app.server_view.tab {
        Tab::Console => console::console(app, ui, s),
        Tab::Config => config::config(app, ui, s),
        Tab::Content => content::content(app, ui, s),
        Tab::Backups => backups::backups(app, ui, s),
        Tab::Resources => super::resources::show(app, ui, s),
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    ui.horizontal(|ui| {
        ui.heading(&s.name);
        theme::badge(ui, s.flavor.label(), theme::flavor_color(s.flavor));
        theme::badge(ui, &s.mc_version, theme::ACCENT_2);
        if let Some(loader) = &s.loader_version {
            theme::badge(ui, loader, theme::MUTED);
        }
        theme::badge(ui, s.state.label(), theme::state_color(s.state));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !app.target.is_remote()
                && ui
                    .button("Dossier")
                    .on_hover_text("Ouvrir le dossier du serveur")
                    .clicked()
            {
                open_path(&s.dir);
            }
            let id = s.id.0.clone();
            if !app.can("start_server") {
                theme::badge(ui, "lecture seule", theme::MUTED)
                    .on_hover_text("Ton code ne permet pas de démarrer/arrêter : demande un code Opérateur à l'hôte");
            } else if s.state.is_alive() {
                if ui
                    .add(theme::danger("✖ Tuer"))
                    .on_hover_text("Arrêt brutal")
                    .clicked()
                {
                    let r = app.target.kill(&id);
                    app.report("Processus tué", r);
                }
                if ui.button("↻ Redémarrer").clicked() {
                    app.target.spawn(Request::RestartServer { server: id });
                } else if ui.button("■ Arrêter").clicked() {
                    let r = app.target.stop(&s.id.0);
                    app.report("Arrêt demandé", r);
                }
            } else if ui.add(theme::primary("▶ Démarrer")).clicked() {
                let r = app.target.start(&id);
                app.report("Démarrage…", r);
                app.server_view.tab = Tab::Console;
            }
        });
    });
    if let Some((_, d)) = &app.server_view.detail {
        ui.horizontal_wrapped(|ui| {
            let muted = |t: String| RichText::new(t).small().color(theme::MUTED);
            let (proto, default_port) = match s.flavor.game() {
                Game::Minecraft => ("TCP", 25565),
                Game::Hytale => ("UDP", mcsm_core::model::HYTALE_DEFAULT_PORT),
            };
            ui.label(muted(format!(
                "Port {proto} {}",
                s.port.unwrap_or(default_port)
            )));
            ui.label(muted(format!(
                "· RAM {} / {} Mio",
                d.rss_mb.map_or_else(|| "—".to_owned(), |r| r.to_string()),
                d.config.memory.max_mb()
            )));
            if let Some(up) = d.uptime_secs {
                ui.label(muted(format!(
                    "· en ligne depuis {}h{:02}",
                    up / 3600,
                    (up % 3600) / 60
                )));
            }
            ui.label(muted(d.java.as_ref().map_or_else(
                || "· ⚠ aucun Java compatible".to_owned(),
                |j| format!("· {}", j.display()),
            )));
            if !s.players.is_empty() {
                ui.label(muted(format!("· joueurs : {}", s.players.join(", "))));
            }
        });
    }
}

fn delete_dialog(app: &mut App, ctx: &egui::Context, s: &ServerSummary) {
    let Some(mut delete_files) = app.server_view.confirm_delete else {
        return;
    };
    let mut open = true;
    let mut decision = None;
    egui::Window::new(format!("Retirer « {} » ?", s.name))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label("Le serveur sera retiré de MCSM.");
            ui.checkbox(&mut delete_files, "Supprimer aussi ses fichiers (mondes compris) — irréversible");
            ui.label(
                RichText::new("Les serveurs importés depuis un autre dossier ne sont jamais supprimés du disque.")
                    .small()
                    .color(theme::MUTED),
            );
            ui.horizontal(|ui| {
                if ui.add(theme::danger("Confirmer")).clicked() {
                    decision = Some(true);
                }
                if ui.button("Annuler").clicked() {
                    decision = Some(false);
                }
            });
        });
    app.server_view.confirm_delete = Some(delete_files);
    match decision {
        Some(true) => {
            let r = app.target.delete(&s.id.0, delete_files);
            app.server_view.confirm_delete = None;
            app.report("Serveur retiré", r);
            app.refresh(true);
        }
        Some(false) => app.server_view.confirm_delete = None,
        None if !open => app.server_view.confirm_delete = None,
        None => {}
    }
}
