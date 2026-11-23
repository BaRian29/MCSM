//! Page « Serveurs » : liste, console, configuration, mods/plugins, sauvegardes.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Sense, Stroke};
use mcsm_core::backup::BackupInfo;
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::logparse::{self, Level};
use mcsm_core::manager::{ServerDetail, Settings};
use mcsm_core::model::{ContentItem, Game, LogLine, Memory, ServerId, ServerSummary, Stream};
use mcsm_core::modrinth::Hit;

use super::hytale::{self, HytaleAction, HytaleForm};
use super::{App, Remote, create, theme};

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

/// Formulaire de configuration en cours d'édition.
struct ConfigForm {
    props: Vec<(String, String)>,
    filter: String,
    min_mb: u32,
    max_mb: u32,
    java: Option<PathBuf>,
    jvm_args: String,
    auto_restart: bool,
    hytale: Option<HytaleForm>,
    /// JVM de l'hôte, lues une fois avec le formulaire (pas à chaque image).
    javas: Vec<mcsm_core::java::JavaInstall>,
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
            RichText::new("Crée un serveur vanilla, Paper, Fabric, Forge ou NeoForge, importe un modpack Modrinth ou un serveur existant.")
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
        Tab::Console => console(app, ui, s),
        Tab::Config => config(app, ui, s),
        Tab::Content => content(app, ui, s),
        Tab::Backups => backups(app, ui, s),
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

fn console(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let hytale_detail = app
        .server_view
        .detail
        .as_ref()
        .filter(|_| s.flavor.game() == Game::Hytale)
        .map(|(_, d)| d.clone());
    if let Some(d) = hytale_detail {
        hytale::auth_banner(app, ui, s, &d);
    }
    let hint = match s.flavor.game() {
        Game::Minecraft => "Commande — ex. say Bonjour, op Steve, gamerule keepInventory true",
        Game::Hytale => "Commande — ex. auth status, help, op add <joueur>, stop",
    };
    let can_send = app.can("send_command");
    let view = &mut app.server_view;
    // À distance, on interroge la console 4 fois par seconde au plus.
    let due = !app.target.is_remote()
        || view
            .logs_at
            .is_none_or(|t| t.elapsed() > Duration::from_millis(250));
    if app.target.is_remote() {
        ui.ctx().request_repaint_after(Duration::from_millis(300));
    }
    if due && let Ok(lines) = app.target.logs(&s.id.0, view.last_seq, MAX_CONSOLE) {
        view.logs_at = Some(Instant::now());
        view.last_seq = lines.last().map_or(view.last_seq, |l| l.seq);
        view.console.extend(lines);
        let excess = view.console.len().saturating_sub(MAX_CONSOLE);
        view.console.drain(..excess);
    }
    let input_height = 58.0;
    let height = (ui.available_height() - input_height).max(120.0);
    egui::Frame::new()
        .fill(theme::BG_DEEP)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_height(height);
            ui.set_width(ui.available_width());
            if view.console.is_empty() {
                ui.label(
                    RichText::new("Console vide — démarre le serveur pour voir sa sortie ici.")
                        .color(theme::MUTED)
                        .monospace(),
                );
                return;
            }
            let row = ui.text_style_height(&egui::TextStyle::Monospace);
            egui::ScrollArea::both()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show_rows(ui, row, view.console.len(), |ui, range| {
                    for line in view.console.iter().skip(range.start).take(range.len()) {
                        let color = match (line.stream, logparse::level(&line.text)) {
                            (Stream::Mcsm, _) => theme::ACCENT,
                            (_, Level::Error) => theme::ERR,
                            (_, Level::Warn) => theme::WARN,
                            (Stream::Err, Level::Info) => theme::MUTED,
                            (Stream::Out, Level::Info) => theme::TEXT,
                        };
                        ui.add(
                            egui::Label::new(RichText::new(&line.text).monospace().color(color))
                                .extend(),
                        );
                    }
                });
        });
    let mut to_send = None;
    ui.horizontal(|ui| {
        let alive = s.state.is_alive() && can_send;
        let edit = ui.add_enabled(
            alive,
            egui::TextEdit::singleline(&mut view.input)
                .hint_text(hint)
                .font(egui::TextStyle::Monospace)
                .desired_width(ui.available_width() - 110.0),
        );
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let send = ui.add_enabled(alive, theme::primary("Envoyer")).clicked();
        if (enter || send) && !view.input.trim().is_empty() {
            to_send = Some(std::mem::take(&mut view.input));
            edit.request_focus();
        }
    });
    if let Some(cmd) = to_send
        && let Err(e) = app.target.send_command(&s.id.0, &cmd)
    {
        app.toast_error(e.to_string());
    }
}

fn load_form(app: &App, id: &str) -> Option<ConfigForm> {
    let detail = app.target.detail(id).ok()?;
    Some(ConfigForm {
        props: app.target.properties(id).unwrap_or_default(),
        filter: String::new(),
        min_mb: detail.config.memory.min_mb(),
        max_mb: detail.config.memory.max_mb(),
        java: detail.config.java_path.clone(),
        jvm_args: detail.config.jvm_args.join(" "),
        auto_restart: detail.config.auto_restart,
        hytale: HytaleForm::from_launch(&detail.config.launch),
        javas: app.target.javas(),
    })
}

fn config(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if app.server_view.config.is_none() && due(&mut app.server_view.config_tried, 3) {
        app.server_view.config = load_form(app, &s.id.0);
    }
    let eula = app
        .server_view
        .detail
        .as_ref()
        .is_some_and(|(_, d)| d.eula_accepted);
    let java_major = app
        .server_view
        .detail
        .as_ref()
        .and_then(|(_, d)| d.config.java_major);
    let javas = app
        .server_view
        .config
        .as_ref()
        .map(|f| f.javas.clone())
        .unwrap_or_default();
    let admin = app.can("update_settings");
    let mut actions: Vec<ConfigAction> = Vec::new();
    let mut hytale_actions: Vec<HytaleAction> = Vec::new();
    let props_title = match s.flavor.game() {
        Game::Minecraft => "server.properties",
        Game::Hytale => mcsm_core::hytale::CONFIG,
    };
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if !eula {
            theme::card().stroke(Stroke::new(1.0, theme::WARN)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("⚠ EULA Minecraft non acceptée").color(theme::WARN).strong());
                ui.horizontal(|ui| {
                    ui.label("Le serveur ne démarrera pas tant que l'EULA de Mojang n'est pas acceptée.");
                    ui.hyperlink_to("Lire l'EULA", "https://aka.ms/MinecraftEULA");
                });
                if ui
                    .add_enabled(admin, theme::primary("J'ai lu et j'accepte l'EULA"))
                    .clicked()
                {
                    actions.push(ConfigAction::AcceptEula);
                }
            });
            ui.add_space(8.0);
        }
        let Some(form) = app.server_view.config.as_mut() else {
            ui.label("Configuration illisible.");
            return;
        };
        ui.add_enabled_ui(admin, |ui| launch_card(ui, form, &javas, java_major, &mut actions));
        ui.add_space(8.0);
        if let Some(h) = form.hytale.as_mut() {
            ui.add_enabled_ui(admin, |ui| {
                hytale::config_card(ui, h, s.state.is_alive(), &mut hytale_actions);
            });
            ui.add_space(8.0);
        }
        ui.add_enabled_ui(admin, |ui| properties_card(ui, form, props_title, &mut actions));
        ui.add_space(8.0);
        theme::card().stroke(Stroke::new(1.0, theme::ERR.gamma_multiply(0.5))).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Zone dangereuse").strong().color(theme::ERR));
            if ui
                .add_enabled(
                    !s.state.is_alive() && admin,
                    theme::danger("Retirer / supprimer ce serveur…"),
                )
                .clicked()
            {
                actions.push(ConfigAction::AskDelete);
            }
        });
    });
    for a in actions {
        apply_config(app, s, a);
    }
    for a in hytale_actions {
        let form = app
            .server_view
            .config
            .as_ref()
            .and_then(|f| f.hytale.clone());
        hytale::apply(app, s, form.as_ref(), a);
    }
    delete_dialog(app, ui.ctx(), s);
}

fn launch_card(
    ui: &mut egui::Ui,
    form: &mut ConfigForm,
    javas: &[mcsm_core::java::JavaInstall],
    java_major: Option<u32>,
    actions: &mut Vec<ConfigAction>,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Lancement").strong().color(theme::ACCENT));
        egui::Grid::new("launch")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Mémoire min");
                ui.add(
                    egui::DragValue::new(&mut form.min_mb)
                        .range(256..=65_536)
                        .speed(64)
                        .suffix(" Mio"),
                );
                ui.end_row();
                ui.label("Mémoire max");
                ui.add(
                    egui::DragValue::new(&mut form.max_mb)
                        .range(512..=65_536)
                        .speed(64)
                        .suffix(" Mio"),
                );
                ui.end_row();
                ui.label("Java");
                let auto = java_major.map_or_else(
                    || "Automatique".to_owned(),
                    |m| format!("Automatique (Java {m})"),
                );
                let current = form
                    .java
                    .as_ref()
                    .map_or_else(|| auto.clone(), |p| p.display().to_string());
                egui::ComboBox::from_id_salt("java")
                    .width(360.0)
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut form.java, None, auto);
                        for j in javas {
                            ui.selectable_value(
                                &mut form.java,
                                Some(j.path.clone()),
                                format!("Java {} — {}", j.major, j.path.display()),
                            );
                        }
                    });
                ui.end_row();
                ui.label("Arguments JVM");
                ui.add(
                    egui::TextEdit::singleline(&mut form.jvm_args)
                        .hint_text("-XX:+UseG1GC -XX:MaxGCPauseMillis=200")
                        .desired_width(420.0),
                );
                ui.end_row();
                ui.label("Redémarrage auto");
                ui.checkbox(
                    &mut form.auto_restart,
                    "Relancer après un crash (3 tentatives max)",
                );
                ui.end_row();
            });
        if ui.add(theme::primary("Enregistrer le lancement")).clicked() {
            actions.push(ConfigAction::SaveSettings);
        }
    });
}

fn properties_card(
    ui: &mut egui::Ui,
    form: &mut ConfigForm,
    title: &str,
    actions: &mut Vec<ConfigAction>,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong().color(theme::ACCENT));
            ui.add(
                egui::TextEdit::singleline(&mut form.filter)
                    .hint_text("Filtrer…")
                    .desired_width(200.0),
            );
        });
        if form.props.is_empty() {
            ui.label(RichText::new("Fichier généré au premier démarrage.").color(theme::MUTED));
        }
        let filter = form.filter.to_ascii_lowercase();
        egui::Grid::new("props")
            .num_columns(2)
            .striped(true)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for (key, value) in form
                    .props
                    .iter_mut()
                    .filter(|(k, _)| filter.is_empty() || k.to_ascii_lowercase().contains(&filter))
                {
                    ui.label(RichText::new(key.as_str()).monospace());
                    if value == "true" || value == "false" {
                        let mut on = value == "true";
                        if ui.checkbox(&mut on, "").changed() {
                            *value = on.to_string();
                        }
                    } else {
                        ui.add(egui::TextEdit::singleline(value).desired_width(320.0));
                    }
                    ui.end_row();
                }
            });
        ui.horizontal(|ui| {
            if ui
                .add(theme::primary("Enregistrer les propriétés"))
                .clicked()
            {
                actions.push(ConfigAction::SaveProperties);
            }
            if ui.button("Recharger").clicked() {
                actions.push(ConfigAction::Reload);
            }
            ui.label(
                RichText::new("Appliqué au prochain redémarrage.")
                    .small()
                    .color(theme::MUTED),
            );
        });
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigAction {
    AcceptEula,
    SaveSettings,
    SaveProperties,
    Reload,
    AskDelete,
}

fn apply_config(app: &mut App, s: &ServerSummary, action: ConfigAction) {
    let id = s.id.0.as_str();
    match action {
        ConfigAction::AcceptEula => {
            let r = app.target.accept_eula(id);
            app.server_view.detail = None;
            app.report("EULA acceptée", r);
        }
        ConfigAction::SaveSettings => {
            let Some(form) = app.server_view.config.as_ref() else {
                return;
            };
            let result = Memory::new(form.min_mb, form.max_mb)
                .map_err(mcsm_core::Error::Invalid)
                .and_then(|memory| {
                    app.target.update_settings(
                        id,
                        Settings {
                            memory,
                            java_path: form.java.clone(),
                            jvm_args: form
                                .jvm_args
                                .split_whitespace()
                                .map(str::to_owned)
                                .collect(),
                            auto_restart: form.auto_restart,
                        },
                    )
                });
            app.server_view.detail = None;
            app.report("Lancement enregistré", result);
        }
        ConfigAction::SaveProperties => {
            let props = app
                .server_view
                .config
                .as_ref()
                .map(|f| f.props.clone())
                .unwrap_or_default();
            let r = app.target.set_properties(id, &props);
            app.report("Propriétés enregistrées", r);
        }
        ConfigAction::Reload => app.server_view.config = None,
        ConfigAction::AskDelete => app.server_view.confirm_delete = Some(false),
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

fn content(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let supported = app.server_view.detail.as_ref().and_then(|(_, d)| d.content);
    let Some(kind) = supported else {
        ui.label(
            RichText::new("Ce serveur est vanilla : choisis Fabric, Forge, NeoForge (mods), Paper (plugins) ou Hytale pour ajouter du contenu.")
                .color(theme::MUTED),
        );
        return;
    };
    let label = match kind {
        mcsm_core::model::ContentKind::Mods => "mods",
        mcsm_core::model::ContentKind::Plugins => "plugins",
    };
    if !fresh(app.server_view.content.as_ref(), 2) {
        app.server_view.content = Some((
            Instant::now(),
            app.target.content(&s.id.0).unwrap_or_default(),
        ));
    }
    app.server_view.results.poll();
    ui.columns(2, |cols| {
        let [left, right] = cols else { return };
        installed(app, left, s, label);
        if s.flavor.game() == Game::Hytale {
            hytale_mods_help(right);
        } else {
            search(app, right, s, label);
        }
    });
}

fn installed(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, label: &str) {
    let items = app
        .server_view
        .content
        .as_ref()
        .map(|(_, i)| i.clone())
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{} {label} installés", items.len()))
                .strong()
                .color(theme::ACCENT),
        );
        if !app.target.is_remote() && ui.small_button("Ouvrir").clicked() {
            open_path(&s.dir.join(label));
        }
        hytale::add_files_button(app, ui, s);
    });
    let can_edit = app.can("set_content_enabled");
    ui.add_enabled_ui(can_edit, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("installed")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in &items {
                    ui.horizontal(|ui| {
                        let mut on = item.enabled;
                        if ui
                            .checkbox(&mut on, "")
                            .on_hover_text("Activer / désactiver")
                            .changed()
                        {
                            let r = app.target.set_content_enabled(&s.id.0, &item.file, on);
                            app.server_view.content = None;
                            app.report(if on { "Activé" } else { "Désactivé" }, r);
                        }
                        let text = RichText::new(&item.file).monospace();
                        ui.label(if item.enabled {
                            text
                        } else {
                            text.color(theme::MUTED).strikethrough()
                        });
                        ui.label(
                            RichText::new(human_bytes(item.size_bytes))
                                .small()
                                .color(theme::MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("🗑").on_hover_text("Supprimer").clicked() {
                                let r = app.target.remove_content(&s.id.0, &item.file);
                                app.server_view.content = None;
                                app.report("Supprimé", r);
                            }
                        });
                    });
                }
                if s.state.is_alive() {
                    ui.label(
                        RichText::new("Redémarre le serveur pour appliquer les changements.")
                            .small()
                            .color(theme::WARN),
                    );
                }
            });
    });
}

fn hytale_mods_help(ui: &mut egui::Ui) {
    ui.label(RichText::new("Mods Hytale").strong().color(theme::ACCENT));
    ui.label(
        "Modrinth ne distribue pas de mods Hytale. Télécharge-les (.zip ou .jar) depuis \
CurseForge puis ajoute-les avec « Ajouter un fichier… » — ça marche aussi à distance.",
    );
    ui.hyperlink_to(
        "Mods Hytale sur CurseForge",
        "https://www.curseforge.com/hytale",
    );
}

fn search(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, label: &str) {
    let can_install = app.can("install_content");
    ui.label(
        RichText::new(format!("Ajouter des {label} depuis Modrinth"))
            .strong()
            .color(theme::ACCENT),
    );
    let mut go = false;
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut app.server_view.query)
                .hint_text("ex. lithium, sodium, chunky, luckperms…")
                .desired_width(ui.available_width() - 90.0),
        );
        go = (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button("Chercher").clicked();
    });
    if go {
        let target = app.target.clone();
        let id = s.id.0.clone();
        let query = app.server_view.query.clone();
        app.server_view.results = Remote::load(ui.ctx(), move || {
            target
                .search_content(&id, &query)
                .map_err(|e| e.to_string())
        });
    }
    egui::ScrollArea::vertical()
        .id_salt("results")
        .auto_shrink([false, false])
        .show(ui, |ui| match &app.server_view.results {
            Remote::Idle => {
                ui.label(
                    RichText::new(format!(
                        "Résultats filtrés pour {} {}.",
                        s.flavor, s.mc_version
                    ))
                    .color(theme::MUTED),
                );
            }
            Remote::Loading(_) => {
                ui.spinner();
            }
            Remote::Failed(e) => {
                ui.label(RichText::new(e).color(theme::ERR));
            }
            Remote::Ready(hits) if hits.is_empty() => {
                ui.label(RichText::new("Aucun résultat compatible.").color(theme::MUTED));
            }
            Remote::Ready(hits) => {
                let hits = hits.clone();
                for hit in &hits {
                    theme::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&hit.title).strong());
                            ui.label(
                                RichText::new(format!("par {}", hit.author))
                                    .small()
                                    .color(theme::MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add_enabled(can_install, theme::primary("Installer"))
                                        .clicked()
                                    {
                                        let id = s.id.0.clone();
                                        let project = hit.project_id.clone();
                                        app.target.spawn(Request::InstallContent {
                                            server: id,
                                            project,
                                        });
                                        app.server_view.content = None;
                                    }
                                },
                            );
                        });
                        ui.label(RichText::new(&hit.description).small());
                        ui.label(
                            RichText::new(format!(
                                "⬇ {}  ·  côté serveur : {}",
                                hit.downloads, hit.server_side
                            ))
                            .small()
                            .color(theme::MUTED),
                        );
                    });
                }
            }
        });
}

fn backups(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if !fresh(app.server_view.backups.as_ref(), 3) {
        app.server_view.backups = Some((
            Instant::now(),
            app.target.backups(&s.id.0).unwrap_or_default(),
        ));
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                app.can("backup"),
                theme::primary("💾 Sauvegarder maintenant"),
            )
            .clicked()
        {
            let id = s.id.0.clone();
            app.target.spawn(Request::Backup { server: id });
        }
        if let Some(dir) = app.target.local_backups_dir(&s.id.0)
            && ui.button("Ouvrir le dossier des sauvegardes").clicked()
        {
            let _ = std::fs::create_dir_all(&dir);
            open_path(&dir);
        }
    });
    ui.label(
        RichText::new("Le monde, la configuration et les mods sont inclus ; les bibliothèques et logs sont ignorés. Si le serveur tourne, un save-all est fait avant.")
            .small()
            .color(theme::MUTED),
    );
    ui.add_space(6.0);
    let list = app
        .server_view
        .backups
        .as_ref()
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    if list.is_empty() {
        ui.label(RichText::new("Aucune sauvegarde pour l'instant.").color(theme::MUTED));
    }
    egui::Grid::new("backups")
        .num_columns(2)
        .striped(true)
        .spacing([24.0, 6.0])
        .show(ui, |ui| {
            for b in &list {
                ui.label(
                    RichText::new(
                        b.file
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                    )
                    .monospace(),
                );
                ui.label(RichText::new(human_bytes(b.size_bytes)).color(theme::MUTED));
                ui.end_row();
            }
        });
}
