//! Page « Serveurs » : liste, console, configuration, mods/plugins, sauvegardes.

use mcsm_core::{tr, trf};
use std::time::Duration;

use eframe::egui::{self, RichText, Sense, Stroke};
use mcsm_core::backup::BackupInfo;
use mcsm_core::console::ConsoleBuffer;
use mcsm_core::control::Request;
use mcsm_core::manager::ServerDetail;
use mcsm_core::model::{
    BackupPolicy, ContentItem, Game, LogLine, RestoreScope, ServerId, ServerSummary,
};
use mcsm_core::modrinth::Hit;

use super::{App, Remote, create, poller::Refresh, theme};
use crate::target::Target;

mod backups;
mod config;
mod console;
mod content;
mod duplicate;
mod players;
mod schedule;
mod worlds;

use config::ConfigForm;

const MAX_CONSOLE: usize = 5000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Console,
    Players,
    Config,
    Content,
    Backups,
    Schedule,
    Resources,
    Worlds,
    Files,
}

/// État de la vue d'un serveur ; réinitialisé quand la sélection change.
#[derive(Default)]
pub struct ServerView {
    tab: Tab,
    for_server: Option<ServerId>,
    console: ConsoleBuffer<MAX_CONSOLE>,
    input: String,
    pub(super) detail: Refresh<ServerDetail>,
    config: Refresh<ConfigForm>,
    content: Refresh<Vec<ContentItem>>,
    updates: mcsm_widgets::Updates,
    players: players::State,
    query: String,
    results: Remote<Vec<Hit>>,
    backups: Refresh<Vec<BackupInfo>>,
    logs: Refresh<Vec<LogLine>>,
    pub resources: super::resources::ResourcesView,
    confirm_delete: Option<bool>,
    /// Restauration à confirmer : sauvegarde et étendue choisie.
    confirm_restore: Option<(String, RestoreScope)>,
    /// Sauvegarde à supprimer, à confirmer.
    confirm_delete_backup: Option<String>,
    /// Réglages de sauvegarde en cours d'édition (`None` : ceux du serveur).
    backup_policy: Option<BackupPolicy>,
    schedule: Refresh<mcsm_core::manager::ScheduleView>,
    task_form: schedule::TaskForm,
    files: mcsm_widgets::Files,
    /// Fenêtre « Dupliquer » ouverte.
    duplicate: Option<duplicate::Form>,
    worlds: worlds::State,
    /// Explication du dernier plantage.
    crash: mcsm_widgets::CrashPanel,
    /// Explication demandée alors que le serveur n'est pas marqué « planté ».
    crash_open: bool,
}

impl ServerView {
    /// Oublie les données en cache pour les recharger à la prochaine image.
    pub fn invalidate(&mut self) {
        self.invalidate_data();
        self.config = Refresh::default();
    }

    /// Comme [`Self::invalidate`], sans toucher au formulaire en cours d'édition.
    pub fn invalidate_data(&mut self) {
        self.detail = Refresh::default();
        self.content = Refresh::default();
    }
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
                            RichText::new(trf!(
                                "⚠ {} injoignable",
                                "⚠ {} unreachable",
                                app.target.label()
                            ))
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
                theme::primary(tr!("+  Nouveau serveur", "+  New server")),
            )
            .clicked()
        {
            app.create = Some(create::CreateDialog::new());
        }
        if ui
            .button("⟳")
            .on_hover_text(tr!(
                "Rescanner les serveurs et Java",
                "Rescan servers and Java"
            ))
            .clicked()
        {
            app.act("", Target::rescan, |app, _| app.refresh(true));
        }
    });
    ui.add_space(8.0);
    ui.label(
        RichText::new(tr!("SERVEURS", "SERVERS"))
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
                                    RichText::new(trf!(
                                        "· {} joueur(s)",
                                        "· {} player(s)",
                                        s.players.len()
                                    ))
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
        ui.heading(tr!("Bienvenue dans MCSM", "Welcome to MCSM"));
        ui.label(
            RichText::new(tr!("Crée un serveur Minecraft (vanilla, Paper, Fabric, Forge, NeoForge, modpack Modrinth) ou Hytale, ou importe un serveur existant.", "Create a Minecraft server (vanilla, Paper, Fabric, Forge, NeoForge, Modrinth modpack) or a Hytale server, or import an existing one."))
                .color(theme::MUTED),
        );
        ui.add_space(12.0);
        if ui.add(theme::primary(tr!("+  Créer mon premier serveur", "+  Create my first server"))).clicked() {
            app.create = Some(create::CreateDialog::new());
        }
    });
}

fn reset_if_changed(view: &mut ServerView, id: &ServerId) {
    if view.for_server.as_ref() != Some(id) {
        let tab = view.tab;
        // Un import ou un export continue : son résultat reste à annoncer.
        let worlds = view.worlds.keep_transfer();
        *view = ServerView {
            tab,
            for_server: Some(id.clone()),
            worlds,
            ..ServerView::default()
        };
    }
}

fn server_page(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    reset_if_changed(&mut app.server_view, &s.id);
    let (view, source) = app.server_reads(&s.id);
    view.detail
        .update(&source, Duration::from_secs(2), Target::detail);
    header(app, ui, s);
    ui.add_space(6.0);
    let has_worlds = worlds::available(app, s);
    ui.horizontal_wrapped(|ui| {
        for (tab, label) in [
            (Tab::Console, "Console"),
            (Tab::Players, tr!("Joueurs", "Players")),
            (Tab::Config, "Configuration"),
            (Tab::Content, tr!("Mods / Plugins", "Mods / Plugins")),
            (Tab::Resources, tr!("Ressources", "Resources")),
            (Tab::Backups, tr!("Sauvegardes", "Backups")),
            (Tab::Schedule, tr!("Planning", "Schedule")),
            (Tab::Worlds, tr!("Mondes", "Worlds")),
            (Tab::Files, tr!("Fichiers", "Files")),
        ] {
            if tab == Tab::Worlds && !has_worlds {
                continue;
            }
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
        Tab::Players => players::show(app, ui, s),
        Tab::Config => config::config(app, ui, s),
        Tab::Content => content::content(app, ui, s),
        Tab::Backups => backups::backups(app, ui, s),
        Tab::Schedule => schedule::schedule(app, ui, s),
        Tab::Resources => super::resources::show(app, ui, s),
        Tab::Worlds => worlds::worlds(app, ui, s),
        Tab::Files => {
            let can_write = app.can("write_file");
            let target = app.target.clone();
            app.server_view
                .files
                .show(ui, &s.id.0, can_write, move |req| target.call(req));
        }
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
            super::migration::button(app, ui, s);
            if !app.target.is_remote()
                && ui
                    .button(tr!("Dossier", "Folder"))
                    .on_hover_text(tr!("Ouvrir le dossier du serveur", "Open the server folder"))
                    .clicked()
            {
                super::open_folder(&s.dir);
            }
            let id = s.id.0.clone();
            if !app.can("start_server") {
                theme::badge(ui, tr!("lecture seule", "read-only"), theme::MUTED)
                    .on_hover_text(tr!("Ton code ne permet pas de démarrer/arrêter : demande un code Opérateur à l'hôte", "Your code does not allow starting/stopping: ask the host for an Operator code"));
            } else if s.state.is_alive() {
                if ui
                    .add(theme::danger(tr!("✖ Tuer", "✖ Kill")))
                    .on_hover_text(tr!("Arrêt brutal", "Hard stop"))
                    .clicked()
                {
                    let id = id.clone();
                    app.act(
                        tr!("Processus tué", "Process killed"),
                        move |t| t.kill(&id),
                        |app, _| app.refresh(true),
                    );
                }
                if ui.button(tr!("↻ Redémarrer", "↻ Restart")).clicked() {
                    app.spawn_job(Request::RestartServer { server: id });
                } else if ui.button(tr!("■ Arrêter", "■ Stop")).clicked() {
                    app.act(
                        tr!("Arrêt demandé", "Stop requested"),
                        move |t| t.stop(&id),
                        |app, _| app.refresh(true),
                    );
                }
            } else if ui.add(theme::primary(tr!("▶ Démarrer", "▶ Start"))).clicked() {
                app.act(
                    tr!("Démarrage…", "Starting…"),
                    move |t| t.start(&id),
                    |app, _| app.refresh(true),
                );
                app.server_view.tab = Tab::Console;
            }
        });
    });
    if let Some(d) = &app.server_view.detail.value {
        ui.horizontal_wrapped(|ui| {
            let muted = |t: String| RichText::new(t).small().color(theme::MUTED);
            let (proto, default_port) = match s.flavor.game() {
                Game::Minecraft | Game::Horizon => ("TCP", 25565),
                Game::Hytale => ("UDP", mcsm_core::model::HYTALE_DEFAULT_PORT),
            };
            ui.label(muted(trf!(
                "Port {proto} {}",
                "Port {proto} {}",
                s.port.unwrap_or(default_port)
            )));
            let ram = d.rss_mb.map_or_else(|| "—".to_owned(), |r| r.to_string());
            // Horizon n'est pas une JVM : pas de mémoire maximale ni de Java.
            let horizon = s.flavor.game() == Game::Horizon;
            ui.label(muted(if horizon {
                trf!("· RAM {ram} Mio", "· RAM {ram} MiB")
            } else {
                trf!(
                    "· RAM {ram} / {} Mio",
                    "· RAM {ram} / {} MiB",
                    d.config.memory.max_mb()
                )
            }));
            if let Some(up) = d.uptime_secs {
                ui.label(muted(trf!(
                    "· en ligne depuis {}h{:02}",
                    "· online for {}h{:02}",
                    up / 3600,
                    (up % 3600) / 60
                )));
            }
            if !horizon {
                ui.label(muted(d.java.as_ref().map_or_else(
                    || tr!("· ⚠ aucun Java compatible", "· ⚠ no compatible Java").to_owned(),
                    |j| format!("· {}", j.display()),
                )));
            }
            if !s.players.is_empty() {
                ui.label(muted(trf!(
                    "· {} joueur(s)",
                    "· {} player(s)",
                    s.players.len()
                )));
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
    egui::Window::new(trf!("Retirer « {} » ?", "Remove “{}”?", s.name))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(tr!("Le serveur sera retiré de MCSM.", "The server will be removed from MCSM."));
            ui.checkbox(&mut delete_files, tr!("Supprimer aussi ses fichiers (mondes compris) — irréversible", "Also delete its files (worlds included) — irreversible"));
            ui.label(
                RichText::new(tr!("Les serveurs importés depuis un autre dossier ne sont jamais supprimés du disque.", "Servers imported from another folder are never deleted from disk."))
                    .small()
                    .color(theme::MUTED),
            );
            ui.horizontal(|ui| {
                if ui.add(theme::danger(tr!("Confirmer", "Confirm"))).clicked() {
                    decision = Some(true);
                }
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
        });
    app.server_view.confirm_delete = Some(delete_files);
    match decision {
        Some(true) => {
            app.server_view.confirm_delete = None;
            let id = s.id.0.clone();
            app.toast(tr!("Suppression en cours…", "Removing…"));
            app.act_long(
                tr!("Serveur retiré", "Server removed"),
                move |t| t.delete(&id, delete_files),
                |app, _| app.refresh(true),
            );
        }
        Some(false) => app.server_view.confirm_delete = None,
        None if !open => app.server_view.confirm_delete = None,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcsm_core::model::{LogLine, Stream};

    #[test]
    fn desktop_console_limits_text_across_polls() {
        let mut view = ServerView::default();
        for range in [1..=100, 101..=200, 201..=300] {
            view.console.extend(range.map(|seq| LogLine {
                seq,
                stream: Stream::Out,
                text: "x".repeat(32 * 1024),
            }));
        }
        let bytes: usize = view
            .console
            .lines()
            .iter()
            .map(|line| line.text.capacity())
            .sum();
        assert!(bytes <= 8 * 1024 * 1024, "{bytes}");
        assert_eq!(view.console.last_seq(), 300);
    }

    /// Ouvrir un autre serveur pendant un import de monde faisait disparaître sa progression
    /// et son résultat, même en cas d'échec.
    #[test]
    fn a_world_transfer_survives_a_server_change() {
        let mut view = ServerView::default();
        reset_if_changed(&mut view, &ServerId("a".into()));
        view.worlds = worlds::State::with_transfer(&egui::Context::default());
        reset_if_changed(&mut view, &ServerId("b".into()));
        assert!(view.worlds.transferring());
    }
}
