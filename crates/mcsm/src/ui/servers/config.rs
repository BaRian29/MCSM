//! Onglet Configuration.

use std::path::PathBuf;

use eframe::egui::{self, RichText, Stroke};
use mcsm_core::manager::Settings;
use mcsm_core::model::{Game, Memory, ServerSummary};

use super::{delete_dialog, due};
use crate::ui::hytale::{self, HytaleAction, HytaleForm};
use crate::ui::{App, theme};

/// Formulaire de configuration en cours d'édition.
pub(super) struct ConfigForm {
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

pub(super) fn config(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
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
