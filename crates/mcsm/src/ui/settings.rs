//! Page « Paramètres » : accès distant, Claude Code, Java, emplacements.

use eframe::egui::{self, RichText};

use super::{App, Remote, theme};
use crate::claude;

/// État de la page.
#[derive(Default)]
pub struct SettingsPage {
    register: Remote<String>,
    /// Enregistrer la version complète (sans protections) plutôt que la version protégée.
    register_full: bool,
    pub remote: super::remote_ui::RemoteForms,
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
                    super::remote_ui::hosts_card(app, ui);
                    ui.add_space(10.0);
                    super::remote_ui::host_card(app, ui);
                    ui.add_space(10.0);
                    claude_card(app, ui);
                    ui.add_space(10.0);
                    java_card(app, ui);
                    ui.add_space(10.0);
                    paths_card(app, ui);
                });
        });
}

/// Enregistrement de `mcsm mcp` dans Claude Code (version protégée par défaut).
fn register_row(app: &mut App, ui: &mut egui::Ui) {
    ui.checkbox(
        &mut app.settings.register_full,
        "Version complète (sans protections) : configuration, mods, console, secrets visibles",
    )
    .on_hover_text(
        "Par défaut, MCSM s'enregistre en version protégée : une consigne glissée dans le chat d'un \
         joueur (lue dans les journaux) ne peut rien y changer d'important. La version complète convient \
         à une session où tu valides chaque action, pas à une session sans permissions.",
    );
    let flags = if app.settings.register_full {
        String::new()
    } else {
        format!(" {}", crate::mcp::Locks::SAFE.args().join(" "))
    };
    let command = format!("claude mcp add --scope user mcsm -- {} mcp{flags}", exe());
    ui.horizontal(|ui| {
        ui.label(RichText::new(&command).monospace().color(theme::ACCENT_2));
        if ui.small_button("Copier").clicked() {
            ui.ctx().copy_text(command.clone());
        }
    });
    ui.horizontal(|ui| {
        let can = app.claude_binary().is_some() && !app.settings.register.is_loading();
        if ui
            .add_enabled(can, theme::primary("Enregistrer dans Claude Code"))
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
        ui.label(RichText::new("✦ Intégration Claude Code").strong().color(theme::ACCENT));
        ui.label(
            "MCSM embarque un serveur MCP (`mcsm mcp`). Enregistre-le pour que `claude` dans ton terminal puisse lister, créer, démarrer, configurer et modder tes serveurs.",
        );
        register_row(app, ui);
        ui.add_space(6.0);
        let mut global = app.manager.global();
        let before = global.clone();
        egui::Grid::new("claude_opts").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
            ui.label("Modèle (onglet Claude)");
            ui.add(
                egui::TextEdit::singleline(&mut global.claude_model)
                    .hint_text("défaut de Claude Code (ex. opus, sonnet)")
                    .desired_width(260.0),
            );
            ui.end_row();
            ui.label("Fichiers");
            ui.checkbox(
                &mut global.claude_file_access,
                "Autoriser Claude à modifier les fichiers des serveurs (ce PC et hôtes distants, versions précédentes historisées)",
            );
            ui.end_row();
            ui.label("Console");
            ui.checkbox(
                &mut global.claude_console_access,
                "Autoriser Claude à envoyer des commandes console (say, op…) et à arrêter ou redémarrer les serveurs",
            )
            .on_hover_text(
                "Une consigne cachée dans le chat pourrait s'en servir pour faire répéter le contenu d'un fichier \
                 à tous les joueurs : coche seulement si tu en as besoin.",
            );
            ui.end_row();
            ui.label("Configuration");
            ui.checkbox(
                &mut global.claude_config_access,
                "Autoriser Claude à changer la configuration (propriétés, réglages, mods, EULA, cœurs, création…)",
            )
            .on_hover_text(
                "Une consigne cachée dans le chat pourrait par exemple faire passer online-mode=false \
                 (n'importe qui se connecte alors sous le pseudo d'un op) : coche seulement si tu en as besoin.",
            );
            ui.end_row();
        });
        if global != before {
            let r = app.manager.update_global(|g| *g = global);
            if let Err(e) = r {
                app.toast_error(e.to_string());
            }
        }
        ui.label(
            RichText::new("Les actions dans le terminal passent par cette fenêtre : garde MCSM ouvert (ou `mcsm headless`) pour démarrer/arrêter les serveurs.")
                .small()
                .color(theme::MUTED),
        );
    });
}

fn java_card(app: &App, ui: &mut egui::Ui) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new("☕ Java détecté sur ce PC").strong().color(theme::ACCENT));
            if ui.small_button("⟳").clicked() {
                app.manager.rescan();
            }
        });
        let javas = app.manager.javas();
        if javas.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Aucune JVM trouvée ({}).",
                    mcsm_core::platform::JAVA_LOCATIONS
                ))
                .color(theme::WARN),
            );
        }
        for j in &javas {
            ui.horizontal(|ui| {
                theme::badge(ui, &format!("Java {}", j.major), theme::ACCENT_2);
                ui.label(RichText::new(j.path.display().to_string()).monospace());
            });
        }
        ui.label(
            RichText::new("Minecraft 1.20.5+ → Java 21 (26.x : voir le manifeste Mojang), 1.18–1.20.4 → Java 17, ≤ 1.16 → Java 8. MCSM choisit automatiquement.")
                .small()
                .color(theme::MUTED),
        );
        let hint = if cfg!(windows) {
            "winget install EclipseAdoptium.Temurin.21.JDK (17, 8 : même commande)".to_owned()
        } else {
            "sudo pacman -S jdk21-openjdk jdk17-openjdk jdk8-openjdk".to_owned()
        };
        ui.label(RichText::new(hint).monospace().small());
    });
}

fn paths_card(app: &App, ui: &mut egui::Ui) {
    let paths = app.manager.paths().clone();
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new("📁 Emplacements")
                .strong()
                .color(theme::ACCENT),
        );
        egui::Grid::new("paths")
            .num_columns(3)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for (label, path) in [
                    ("Serveurs", &paths.servers_dir),
                    ("Sauvegardes", &paths.backups_dir),
                    ("Configuration", &paths.config_dir),
                    ("Socket de contrôle", &paths.socket),
                ] {
                    ui.label(label);
                    ui.label(RichText::new(path.display().to_string()).monospace());
                    if path.is_dir() && ui.small_button("Ouvrir").clicked() {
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
