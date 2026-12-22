//! Page « Paramètres » : accès distant, Claude Code, Java, emplacements.

use eframe::egui::{self, RichText};

use super::{App, Remote, theme};
use crate::claude;
use std::sync::Arc;

use mcsm_core::control::Request;
use mcsm_core::{Lang, i18n, tr, trf};

use crate::target::Target;

/// État de la page.
pub struct SettingsPage {
    register: Remote<String>,
    /// Enregistrer la version complète (sans protections) plutôt que la version protégée.
    register_full: bool,
    /// Version de Java à télécharger depuis Adoptium.
    java_major: u32,
    /// Modèle de Claude en cours de saisie, enregistré à la sortie du champ.
    pub claude_model: Option<String>,
    pub remote: super::remote_ui::RemoteForms,
}

impl Default for SettingsPage {
    fn default() -> Self {
        Self {
            register: Remote::Idle,
            register_full: false,
            java_major: 21,
            claude_model: None,
            remote: super::remote_ui::RemoteForms::default(),
        }
    }
}

fn exe() -> String {
    std::env::current_exe().map_or_else(|_| "mcsm".to_owned(), |p| p.display().to_string())
}

/// Affiche la page.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    app.settings.register.poll();
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(18)),
        )
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    language_card(app, ui);
                    ui.add_space(10.0);
                    super::remote_ui::hosts_card(app, ui);
                    ui.add_space(10.0);
                    super::remote_ui::host_card(app, ui);
                    ui.add_space(10.0);
                    claude_card(app, ui);
                    ui.add_space(10.0);
                    java_card(app, ui);
                    ui.add_space(10.0);
                    paths_card(app, ui);
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(trf!(
                            "MCSM {} — © 2026 BaRian29 — licence MIT",
                            "MCSM {} — © 2026 BaRian29 — MIT License",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .small()
                        .color(theme::MUTED),
                    );
                });
        });
}

/// Applique et enregistre une langue.
fn set_language(app: &mut App, lang: Lang) {
    i18n::set(lang);
    if let Err(e) = app.manager.update_global(|g| g.language = Some(lang)) {
        app.toast_error(e.to_string());
    }
    if let Some(shell) = &app.shell {
        shell.refresh_menu();
    }
}

/// Premier lancement : choix de la langue avant tout le reste. Les deux langues sont
/// affichées, puisque l'utilisateur n'a encore rien choisi.
pub fn first_launch(app: &mut App, ui: &mut egui::Ui) {
    let suggested = Lang::from_env();
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(theme::BG))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 2.0 - 140.0).max(20.0));
                ui.label(RichText::new("MCSM").size(36.0).strong().color(theme::ACCENT));
                ui.add_space(8.0);
                ui.label(RichText::new("Choose your language").size(20.0));
                ui.label(RichText::new("Choisis ta langue").size(20.0).color(theme::MUTED));
                ui.add_space(24.0);
                for lang in Lang::ALL {
                    let mut text = RichText::new(lang.native_name()).size(18.0);
                    if lang == suggested {
                        text = text.strong();
                    }
                    let button = egui::Button::new(text).min_size(egui::vec2(240.0, 44.0));
                    if ui.add(button).clicked() {
                        set_language(app, lang);
                        app.choose_language = false;
                    }
                    ui.add_space(8.0);
                }
                ui.add_space(12.0);
                ui.label(
                    RichText::new(
                        "You can change it later in Settings · Modifiable ensuite dans les Paramètres",
                    )
                    .small()
                    .color(theme::MUTED),
                );
            });
        });
}

fn language_card(app: &mut App, ui: &mut egui::Ui) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr!("🌐 Langue", "🌐 Language"))
                .strong()
                .color(theme::ACCENT),
        );
        let current = i18n::current();
        ui.horizontal(|ui| {
            for lang in Lang::ALL {
                if ui
                    .selectable_label(current == lang, lang.native_name())
                    .clicked()
                    && current != lang
                {
                    set_language(app, lang);
                }
            }
        });
        ui.label(
            RichText::new(tr!(
                "Les messages venant d'un hôte distant restent dans la langue de cet hôte.",
                "Messages coming from a remote host stay in that host's language."
            ))
            .small()
            .color(theme::MUTED),
        );
    });
}

/// Enregistrement de `mcsm mcp` dans Claude Code (version protégée par défaut).
fn register_row(app: &mut App, ui: &mut egui::Ui) {
    ui.checkbox(
        &mut app.settings.register_full,
        tr!("Version complète (sans protections) : configuration, mods, console, secrets visibles", "Full version (no protections): configuration, mods, console, visible secrets"),
    )
    .on_hover_text(
        tr!("Par défaut, MCSM s'enregistre en version protégée : une consigne glissée dans le chat d'un \
         joueur (lue dans les journaux) ne peut rien y changer d'important. La version complète convient \
         à une session où tu valides chaque action, pas à une session sans permissions.", "By default, MCSM registers the protected version: an instruction slipped into a player's \
         chat (read in the logs) cannot change anything important. The full version suits \
         a session where you approve each action, not a session without permissions."),
    );
    let flags = if app.settings.register_full {
        String::new()
    } else {
        format!(" {}", crate::mcp::Locks::SAFE.args().join(" "))
    };
    let command = format!("claude mcp add --scope user mcsm -- {} mcp{flags}", exe());
    ui.horizontal(|ui| {
        ui.label(RichText::new(&command).monospace().color(theme::ACCENT_2));
        if ui.small_button(tr!("Copier", "Copy")).clicked() {
            ui.ctx().copy_text(command.clone());
        }
    });
    ui.horizontal(|ui| {
        let can = app.claude_binary().is_some() && !app.settings.register.is_loading();
        if ui
            .add_enabled(
                can,
                theme::primary(tr!(
                    "Enregistrer dans Claude Code",
                    "Register in Claude Code"
                )),
            )
            .clicked()
            && let Some(binary) = app.claude_binary()
        {
            let exe = std::env::current_exe().unwrap_or_else(|_| "mcsm".into());
            let safe = !app.settings.register_full;
            app.settings.register = Remote::load(ui.ctx(), move || {
                claude::register_mcp(&binary, &exe, None, safe).map_err(|e| e.to_string())
            });
        }
        match &app.settings.register {
            Remote::Ready(t) => {
                ui.label(RichText::new(t).color(theme::OK));
            }
            Remote::Failed(e) => {
                ui.label(RichText::new(e).color(theme::ERR));
            }
            Remote::Loading(_) => {
                ui.spinner();
            }
            Remote::Idle => {}
        }
    });
}

fn claude_card(app: &mut App, ui: &mut egui::Ui) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr!("✦ Intégration Claude Code", "✦ Claude Code integration")).strong().color(theme::ACCENT));
        ui.label(
            tr!("MCSM embarque un serveur MCP (`mcsm mcp`). Enregistre-le pour que `claude` dans ton terminal puisse lister, créer, démarrer, configurer et modder tes serveurs.", "MCSM ships an MCP server (`mcsm mcp`). Register it so that `claude` in your terminal can list, create, start, configure and mod your servers."),
        );
        register_row(app, ui);
        ui.add_space(6.0);
        let mut global = app.manager.global();
        let before = global.clone();
        egui::Grid::new("claude_opts").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label(tr!("Modèle (onglet Claude)", "Model (Claude tab)"));
            let mut model = app
                .settings
                .claude_model
                .take()
                .unwrap_or_else(|| global.claude_model.clone());
            let field = ui.add(
                egui::TextEdit::singleline(&mut model)
                    .hint_text(tr!("défaut de Claude Code (ex. opus, sonnet)", "Claude Code default (e.g. opus, sonnet)"))
                    .desired_width(260.0),
            );
            if field.has_focus() {
                app.settings.claude_model = Some(model);
            } else {
                global.claude_model = model;
            }
            ui.end_row();
            ui.label(tr!("Fichiers", "Files"));
            ui.checkbox(
                &mut global.claude_file_access,
                tr!("Autoriser Claude à modifier les fichiers des serveurs (ce PC et hôtes distants, versions précédentes historisées)", "Allow Claude to modify server files (this PC and remote hosts, previous versions kept)"),
            );
            ui.end_row();
            ui.label("Console");
            ui.checkbox(
                &mut global.claude_console_access,
                tr!("Autoriser Claude à envoyer des commandes console (say, op…) et à arrêter ou redémarrer les serveurs", "Allow Claude to send console commands (say, op…) and to stop or restart servers"),
            )
            .on_hover_text(
                tr!("Une consigne cachée dans le chat pourrait s'en servir pour faire répéter le contenu d'un fichier \
                 à tous les joueurs : coche seulement si tu en as besoin.", "An instruction hidden in the chat could use it to make a file's content repeated \
                 to all players: only tick it if you need it."),
            );
            ui.end_row();
            ui.label("Configuration");
            ui.checkbox(
                &mut global.claude_config_access,
                tr!("Autoriser Claude à changer la configuration (propriétés, réglages, mods, EULA, cœurs, création…)", "Allow Claude to change the configuration (properties, settings, mods, EULA, cores, creation…)"),
            )
            .on_hover_text(
                tr!("Une consigne cachée dans le chat pourrait par exemple faire passer online-mode=false \
                 (n'importe qui se connecte alors sous le pseudo d'un op) : coche seulement si tu en as besoin.", "An instruction hidden in the chat could for example set online-mode=false \
                 (anyone could then join under an op's name): only tick it if you need it."),
            );
            ui.end_row();
        });
        save_claude_options(app, &before, &global);
        ui.label(
            RichText::new(tr!("Les actions dans le terminal passent par cette fenêtre : garde MCSM ouvert (ou `mcsm headless`) pour démarrer/arrêter les serveurs.", "Terminal actions go through this window: keep MCSM open (or `mcsm headless`) to start/stop servers."))
                .small()
                .color(theme::MUTED),
        );
    });
}

/// Le modèle encore en cours de saisie est enregistré aussi si l'on change de page sans
/// sortir du champ.
pub fn save_claude_model(app: &mut App) {
    if let Some(model) = app.settings.claude_model.take() {
        let before = app.manager.global();
        let mut after = before.clone();
        after.claude_model = model;
        save_claude_options(app, &before, &after);
    }
}

fn save_claude_options(
    app: &mut App,
    before: &mcsm_core::registry::GlobalConfig,
    global: &mcsm_core::registry::GlobalConfig,
) {
    if global == before {
        return;
    }
    let changed = mcsm_core::audit::changed_keys(before, global);
    // Un champ à la fois : un code d'accès créé ailleurs au même moment n'est pas effacé.
    let r = app.manager.update_global(|g| {
        if global.claude_model != before.claude_model {
            g.claude_model.clone_from(&global.claude_model);
        }
        if global.claude_file_access != before.claude_file_access {
            g.claude_file_access = global.claude_file_access;
        }
        if global.claude_console_access != before.claude_console_access {
            g.claude_console_access = global.claude_console_access;
        }
        if global.claude_config_access != before.claude_config_access {
            g.claude_config_access = global.claude_config_access;
        }
    });
    let entry = mcsm_core::audit::Entry::now(
        mcsm_core::audit::Origin::Local,
        "global_settings",
        None,
        &changed,
    )
    .result(&r);
    mcsm_core::audit::record(app.manager.paths(), &entry);
    if let Err(e) = r {
        app.toast_error(e.to_string());
    }
}

fn java_card(app: &mut App, ui: &mut egui::Ui) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr!("☕ Java sur ce PC", "☕ Java on this PC"))
                    .strong()
                    .color(theme::ACCENT),
            );
            if ui.small_button("⟳").clicked() {
                app.manager.rescan();
            }
        });
        let javas = app.manager.javas();
        if javas.is_empty() {
            ui.label(
                RichText::new(tr!(
                    "Aucune JVM trouvée : télécharges-en une ci-dessous.",
                    "No JVM found: download one below."
                ))
                .color(theme::WARN),
            );
        }
        let managed = mcsm_core::adoptium::managed_dir(&app.manager.paths().data_dir);
        let mut update = None;
        for j in &javas {
            ui.horizontal(|ui| {
                theme::badge(ui, &format!("Java {}", j.major), theme::ACCENT_2);
                ui.label(RichText::new(j.path.display().to_string()).monospace());
                if j.path.starts_with(&managed) {
                    theme::badge(ui, "Temurin · MCSM", theme::ACCENT);
                    if ui
                        .small_button(tr!("Mettre à jour", "Update"))
                        .on_hover_text(tr!(
                            "Retélécharge la dernière version publiée par Adoptium",
                            "Downloads the latest version published by Adoptium again"
                        ))
                        .clicked()
                    {
                        update = Some(j.major);
                    }
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(tr!("Télécharger", "Download"));
            egui::ComboBox::from_id_salt("java_download")
                .width(110.0)
                .selected_text(format!("Java {}", app.settings.java_major))
                .show_ui(ui, |ui| {
                    for major in mcsm_core::adoptium::OFFERED {
                        ui.selectable_value(
                            &mut app.settings.java_major,
                            major,
                            format!("Java {major}"),
                        );
                    }
                });
            if ui
                .button(tr!("⬇ Depuis Adoptium", "⬇ From Adoptium"))
                .on_hover_text(tr!(
                    "JDK Eclipse Temurin, vérifié (SHA-256) et installé dans le dossier de MCSM, sans mot de passe.",
                    "Eclipse Temurin JDK, verified (SHA-256) and installed in MCSM's folder, without a password."
                ))
                .clicked()
            {
                update = Some(app.settings.java_major);
            }
        });
        if let Some(major) = update {
            let target = Target::Local(Arc::clone(&app.manager));
            std::thread::spawn(move || {
                // Résultat affiché par la tâche correspondante.
                let _ = target.run_job(Request::InstallJava { major });
            });
            app.toast(trf!(
                "Téléchargement de Java {major} lancé — progression en bas de la fenêtre",
                "Java {major} download started — progress at the bottom of the window"
            ));
        }
        ui.label(
            RichText::new(tr!(
                "Minecraft 1.20.5+ → Java 21 (26.x : voir le manifeste Mojang), 1.18–1.20.4 → Java 17, ≤ 1.16 → Java 8, Hytale → Java 25. MCSM choisit automatiquement, et peut télécharger la version manquante à la création d'un serveur.",
                "Minecraft 1.20.5+ → Java 21 (26.x: see the Mojang manifest), 1.18–1.20.4 → Java 17, ≤ 1.16 → Java 8, Hytale → Java 25. MCSM picks automatically, and can download the missing version when creating a server."
            ))
            .small()
            .color(theme::MUTED),
        );
    });
}

fn paths_card(app: &App, ui: &mut egui::Ui) {
    let paths = app.manager.paths().clone();
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr!("📁 Emplacements", "📁 Locations"))
                .strong()
                .color(theme::ACCENT),
        );
        egui::Grid::new("paths")
            .num_columns(3)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for (label, path) in [
                    (tr!("Serveurs", "Servers"), &paths.servers_dir),
                    (tr!("Sauvegardes", "Backups"), &paths.backups_dir),
                    ("Configuration", &paths.config_dir),
                    (tr!("Socket de contrôle", "Control socket"), &paths.socket),
                ] {
                    ui.label(label);
                    ui.label(RichText::new(path.display().to_string()).monospace());
                    if path.is_dir() && ui.small_button(tr!("Ouvrir", "Open")).clicked() {
                        super::open_folder(path);
                    }
                    ui.end_row();
                }
            });
    });
}

impl App {
    fn claude_binary(&self) -> Option<std::path::PathBuf> {
        self.claude.binary.clone()
    }
}
