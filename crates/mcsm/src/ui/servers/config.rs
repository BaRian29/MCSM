//! Onglet Configuration.

use mcsm_core::{tr, trf};
use std::path::PathBuf;

use eframe::egui::{self, RichText, Stroke};
use mcsm_core::manager::Settings;
use mcsm_core::model::{Game, Memory, ServerSummary};

use super::{Refresh, delete_dialog};
use crate::target::Target;
use crate::ui::hytale::{self, HytaleAction, HytaleForm};
use crate::ui::{App, theme};
use std::time::Duration;

/// Formulaire de configuration en cours d'édition.
pub(super) struct ConfigForm {
    props: Vec<(String, String)>,
    /// Propriétés et réglages lus sur l'hôte : seules les différences sont enregistrées.
    loaded_props: Vec<(String, String)>,
    /// Lecture des propriétés refusée ou impossible : à dire, plutôt qu'un fichier absent.
    props_error: Option<String>,
    loaded_settings: Settings,
    filter: String,
    min_mb: u32,
    max_mb: u32,
    java: Option<PathBuf>,
    jvm_args: String,
    auto_restart: bool,
    hytale: Option<HytaleForm>,
    /// Horizon : version utilisée et version d'avant la dernière mise à jour.
    horizon: Option<(String, Option<String>)>,
    /// JVM de l'hôte, lues une fois avec le formulaire (pas à chaque image).
    javas: Vec<mcsm_core::java::JavaInstall>,
}

impl ConfigForm {
    /// Propriétés modifiées ici. Renvoyer les autres annulerait un changement fait ailleurs
    /// (téléphone, Claude, monde actif) depuis l'ouverture de l'onglet.
    fn changed_props(&self) -> Vec<(String, String)> {
        self.props
            .iter()
            .filter(|p| !self.loaded_props.contains(p))
            .cloned()
            .collect()
    }

    fn settings(&self) -> mcsm_core::Result<Settings> {
        let memory = Memory::new(self.min_mb, self.max_mb).map_err(mcsm_core::Error::Invalid)?;
        Ok(Settings {
            memory,
            java_path: self.java.clone(),
            jvm_args: self
                .jvm_args
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            auto_restart: self.auto_restart,
        })
    }
}

fn load_form(target: &Target, id: &str) -> mcsm_core::Result<ConfigForm> {
    let detail = target.detail(id)?;
    let (props, props_error) = match target.properties(id) {
        Ok(props) => (props, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    Ok(ConfigForm {
        loaded_props: props.clone(),
        props,
        props_error,
        loaded_settings: Settings {
            memory: detail.config.memory,
            java_path: detail.config.java_path.clone(),
            jvm_args: detail.config.jvm_args.clone(),
            auto_restart: detail.config.auto_restart,
        },
        filter: String::new(),
        min_mb: detail.config.memory.min_mb(),
        max_mb: detail.config.memory.max_mb(),
        java: detail.config.java_path.clone(),
        jvm_args: detail.config.jvm_args.join(" "),
        auto_restart: detail.config.auto_restart,
        hytale: HytaleForm::from_launch(&detail.config.launch),
        horizon: match &detail.config.flavor {
            mcsm_core::model::Flavor::Horizon { tag, previous } => {
                Some((tag.clone(), previous.clone()))
            }
            _ => None,
        },
        javas: target.javas(),
    })
}

fn config_placeholder(ui: &mut egui::Ui, loading: bool) {
    if loading {
        ui.spinner();
    } else {
        ui.label(tr!("Configuration illisible.", "Unreadable configuration."));
    }
}

pub(super) fn config(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let (view, source) = app.server_reads(&s.id);
    if view.config.value.is_none() {
        view.config
            .update(&source, Duration::from_secs(3), load_form);
    }
    let eula = app
        .server_view
        .detail
        .value
        .as_ref()
        .is_none_or(|d| d.eula_accepted);
    let java_major = app
        .server_view
        .detail
        .value
        .as_ref()
        .and_then(|d| d.config.java_major);
    let javas = app
        .server_view
        .config
        .value
        .as_ref()
        .map(|f| f.javas.clone())
        .unwrap_or_default();
    let admin = app.can("update_settings");
    // Carte affichée si l'hôte sait copier ; bouton actif pour un code Admin.
    let duplicate = app
        .supports(super::duplicate::FEATURE)
        .then(|| app.can("duplicate_server"));
    let mut actions: Vec<ConfigAction> = Vec::new();
    let mut hytale_actions: Vec<HytaleAction> = Vec::new();
    let props_title = match s.flavor.game() {
        Game::Minecraft => "server.properties",
        Game::Hytale => mcsm_core::hytale::CONFIG,
        Game::Horizon => mcsm_core::horizon::SETTINGS_FILE,
    };
    let running = s.state.is_alive();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if !eula {
            theme::card().stroke(Stroke::new(1.0, theme::WARN)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(tr!("⚠ EULA Minecraft non acceptée", "⚠ Minecraft EULA not accepted")).color(theme::WARN).strong());
                ui.horizontal(|ui| {
                    ui.label(tr!("Le serveur ne démarrera pas tant que l'EULA de Mojang n'est pas acceptée.", "The server will not start until Mojang's EULA is accepted."));
                    ui.hyperlink_to(tr!("Lire l'EULA", "Read the EULA"), "https://aka.ms/MinecraftEULA");
                });
                if ui
                    .add_enabled(admin, theme::primary(tr!("J'ai lu et j'accepte l'EULA", "I have read and accept the EULA")))
                    .clicked()
                {
                    actions.push(ConfigAction::AcceptEula);
                }
            });
            ui.add_space(8.0);
        }
        let Some(form) = app.server_view.config.value.as_mut() else {
            config_placeholder(ui, app.server_view.config.is_loading());
            return;
        };
        if form.horizon.is_some() {
            ui.add_enabled_ui(admin, |ui| horizon_card(ui, form, running, &mut actions));
        } else {
            ui.add_enabled_ui(admin, |ui| launch_card(ui, form, &javas, java_major, &mut actions));
        }
        ui.add_space(8.0);
        if let Some(h) = form.hytale.as_mut() {
            ui.add_enabled_ui(admin, |ui| {
                hytale::config_card(ui, h, s.state.is_alive(), &mut hytale_actions);
            });
            ui.add_space(8.0);
        }
        ui.add_enabled_ui(admin, |ui| properties_card(ui, form, props_title, &mut actions));
        ui.add_space(8.0);
        last_cards(ui, duplicate, !s.state.is_alive() && admin, &mut actions);
    });
    for a in actions {
        apply_config(app, s, a);
    }
    for a in hytale_actions {
        let form = app
            .server_view
            .config
            .value
            .as_ref()
            .and_then(|f| f.hytale.clone());
        hytale::apply(app, s, form.as_ref(), a);
    }
    delete_dialog(app, ui.ctx(), s);
    super::duplicate::dialog(app, ui.ctx(), s);
}

/// Copie (si l'hôte la propose) et zone dangereuse, en bas de l'onglet.
fn last_cards(
    ui: &mut egui::Ui,
    duplicate: Option<bool>,
    can_delete: bool,
    actions: &mut Vec<ConfigAction>,
) {
    if let Some(enabled) = duplicate
        && super::duplicate::card(ui, enabled)
    {
        actions.push(ConfigAction::AskDuplicate);
    }
    theme::card()
        .stroke(Stroke::new(1.0, theme::ERR.gamma_multiply(0.5)))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr!("Zone dangereuse", "Danger zone"))
                    .strong()
                    .color(theme::ERR),
            );
            if ui
                .add_enabled(
                    can_delete,
                    theme::danger(tr!(
                        "Retirer / supprimer ce serveur…",
                        "Remove / delete this server…"
                    )),
                )
                .clicked()
            {
                actions.push(ConfigAction::AskDelete);
            }
        });
}

/// Version requise absente : proposer de la télécharger (Adoptium).
fn missing_java_row(
    ui: &mut egui::Ui,
    javas: &[mcsm_core::java::JavaInstall],
    java_major: Option<u32>,
    actions: &mut Vec<ConfigAction>,
) {
    let Some(major) = java_major.filter(|m| mcsm_core::java::pick(javas, *m).is_none()) else {
        return;
    };
    ui.label("");
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(trf!(
                "⚠ Java {major} n'est pas installé",
                "⚠ Java {major} is not installed"
            ))
            .color(theme::WARN),
        );
        if ui
            .button(trf!(
                "⬇ Télécharger Java {major} (Adoptium)",
                "⬇ Download Java {major} (Adoptium)"
            ))
            .clicked()
        {
            actions.push(ConfigAction::InstallJava(major));
        }
    });
    ui.end_row();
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
        ui.label(
            RichText::new(tr!("Lancement", "Launch"))
                .strong()
                .color(theme::ACCENT),
        );
        egui::Grid::new("launch")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label(tr!("Mémoire min", "Min memory"));
                ui.add(
                    egui::DragValue::new(&mut form.min_mb)
                        // Une valeur plus grande, réglée ailleurs, reste telle quelle.
                        .range(256..=form.loaded_settings.memory.min_mb().max(65_536))
                        .clamp_existing_to_range(false)
                        .speed(64)
                        .suffix(tr!(" Mio", " MiB")),
                );
                ui.end_row();
                ui.label(tr!("Mémoire max", "Max memory"));
                ui.add(
                    egui::DragValue::new(&mut form.max_mb)
                        .range(512..=form.loaded_settings.memory.max_mb().max(65_536))
                        .clamp_existing_to_range(false)
                        .speed(64)
                        .suffix(tr!(" Mio", " MiB")),
                );
                ui.end_row();
                ui.label("Java");
                let auto = java_major.map_or_else(
                    || tr!("Automatique", "Automatic").to_owned(),
                    |m| trf!("Automatique (Java {m})", "Automatic (Java {m})"),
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
                missing_java_row(ui, javas, java_major, actions);
                ui.label(tr!("Arguments JVM", "JVM arguments"));
                ui.add(
                    egui::TextEdit::singleline(&mut form.jvm_args)
                        .hint_text("-XX:+UseG1GC -XX:MaxGCPauseMillis=200")
                        .desired_width(420.0),
                );
                ui.end_row();
                ui.label(tr!("Redémarrage auto", "Auto restart"));
                ui.checkbox(
                    &mut form.auto_restart,
                    tr!(
                        "Relancer après un crash (3 tentatives max)",
                        "Restart after a crash (3 attempts max)"
                    ),
                );
                ui.end_row();
            });
        if ui
            .add(theme::primary(tr!(
                "Enregistrer le lancement",
                "Save launch settings"
            )))
            .clicked()
        {
            actions.push(ConfigAction::SaveSettings);
        }
    });
}

/// Horizon : pas de Java ni de mémoire à régler, mais une version à mettre à jour.
fn horizon_card(
    ui: &mut egui::Ui,
    form: &mut ConfigForm,
    running: bool,
    actions: &mut Vec<ConfigAction>,
) {
    let Some((tag, previous)) = form.horizon.clone() else {
        return;
    };
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Horizon").strong().color(theme::ACCENT));
        ui.label(trf!("Version : {tag}", "Version: {tag}"));
        ui.checkbox(
            &mut form.auto_restart,
            tr!(
                "Relancer après un crash (3 tentatives max)",
                "Restart after a crash (3 attempts max)"
            ),
        );
        if ui.button(tr!("Enregistrer", "Save")).clicked()
        {
            actions.push(ConfigAction::SaveSettings);
        }
        ui.separator();
        if running {
            ui.label(
                RichText::new(tr!(
                    "Arrête le serveur pour changer de version.",
                    "Stop the server to change version."
                ))
                .small()
                .color(theme::MUTED),
            );
        }
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(theme::primary(tr!("⬆ Mettre à jour Horizon", "⬆ Update Horizon")))
                    .on_hover_text(tr!(
                        "Dernière Nightly signée d'Horizon. Si besoin, un lien Microsoft s'affiche dans la tâche.",
                        "Horizon's latest signed Nightly. If needed, a Microsoft link appears in the job."
                    ))
                    .clicked()
                {
                    actions.push(ConfigAction::UpdateHorizon { rollback: false });
                }
                if let Some(previous) = &previous
                    && ui
                        .button(trf!("↩ Revenir à {previous}", "↩ Back to {previous}"))
                        .clicked()
                {
                    actions.push(ConfigAction::UpdateHorizon { rollback: true });
                }
            });
        });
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
                    .hint_text(tr!("Filtrer…", "Filter…"))
                    .desired_width(200.0),
            );
        });
        if let Some(e) = &form.props_error {
            ui.label(RichText::new(e).color(theme::ERR));
        } else if form.props.is_empty() {
            ui.label(
                RichText::new(tr!(
                    "Fichier généré au premier démarrage.",
                    "File generated on first start."
                ))
                .color(theme::MUTED),
            );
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
                .add(theme::primary(tr!(
                    "Enregistrer les propriétés",
                    "Save properties"
                )))
                .clicked()
            {
                actions.push(ConfigAction::SaveProperties);
            }
            if ui.button(tr!("Recharger", "Reload")).clicked() {
                actions.push(ConfigAction::Reload);
            }
            ui.label(
                RichText::new(tr!(
                    "Appliqué au prochain redémarrage.",
                    "Applied on next restart."
                ))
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
    AskDuplicate,
    InstallJava(u32),
    UpdateHorizon { rollback: bool },
}

/// Une fois enregistrées, les valeurs du formulaire deviennent la référence des suivantes.
fn after_save(
    s: &ServerSummary,
    accept: impl FnOnce(&mut ConfigForm) + 'static,
) -> impl FnOnce(&mut App, bool) + 'static {
    let server = s.id.clone();
    move |app, ok| {
        app.server_view.detail = Refresh::default();
        if ok
            && app.server_view.for_server.as_ref() == Some(&server)
            && let Some(form) = app.server_view.config.value.as_mut()
        {
            accept(form);
        }
    }
}

fn apply_config(app: &mut App, s: &ServerSummary, action: ConfigAction) {
    let id = s.id.0.as_str();
    match action {
        ConfigAction::UpdateHorizon { rollback } => {
            app.spawn_job(mcsm_core::control::Request::UpdateHorizon {
                server: id.to_owned(),
                rollback,
            });
            app.server_view.config = Refresh::default();
            app.toast(tr!(
                "Horizon : tâche lancée — progression en bas de la fenêtre",
                "Horizon: job started — progress at the bottom of the window"
            ));
        }
        ConfigAction::AcceptEula => {
            let id = id.to_owned();
            app.act(
                tr!("EULA acceptée", "EULA accepted"),
                move |t| t.accept_eula(&id),
                |app, _| app.server_view.detail = Refresh::default(),
            );
        }
        ConfigAction::SaveSettings => {
            let Some(form) = app.server_view.config.value.as_ref() else {
                return;
            };
            let before = form.loaded_settings.clone();
            let settings = match form.settings() {
                Ok(settings) => settings,
                Err(e) => return app.toast_error(e.to_string()),
            };
            let (server, saved) = (s.id.clone(), settings.clone());
            app.act(
                tr!("Lancement enregistré", "Launch settings saved"),
                move |t| t.update_settings(&server.0, &before, settings),
                after_save(s, move |form| form.loaded_settings = saved),
            );
        }
        ConfigAction::SaveProperties => {
            let Some(form) = app.server_view.config.value.as_ref() else {
                return;
            };
            let changes = form.changed_props();
            if changes.is_empty() {
                return app.toast(tr!("Aucune modification", "No change"));
            }
            let (server, saved) = (s.id.clone(), form.props.clone());
            app.act(
                tr!("Propriétés enregistrées", "Properties saved"),
                move |t| t.set_properties(&server.0, &changes),
                after_save(s, move |form| form.loaded_props = saved),
            );
        }
        ConfigAction::Reload => app.server_view.config = Refresh::default(),
        ConfigAction::AskDelete => app.server_view.confirm_delete = Some(false),
        ConfigAction::AskDuplicate => super::duplicate::ask(app, s),
        ConfigAction::InstallJava(major) => {
            app.spawn_job(mcsm_core::control::Request::InstallJava { major });
            app.toast(trf!(
                "Téléchargement de Java {major} lancé — suis la tâche en bas, puis « Recharger »",
                "Java {major} download started — follow the job at the bottom, then “Reload”"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Enregistrer une propriété renvoyait toutes les autres : le monde choisi entre-temps
    /// (`level-name`) revenait à l'ancien.
    #[test]
    fn saving_properties_only_sends_what_was_changed_here() {
        let root = tempfile::tempdir().unwrap();
        let manager = std::sync::Arc::new(
            mcsm_core::Manager::open(mcsm_core::Paths::rooted(root.path())).unwrap(),
        );
        let dir = root.path().join("srv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.jar"), b"").unwrap();
        std::fs::write(
            dir.join("server.properties"),
            "level-name=world\nmotd=salut\nmax-players=20\n",
        )
        .unwrap();
        let id = manager.import_existing(&dir, Some("srv")).unwrap().id.0;
        let target = Target::Local(std::sync::Arc::clone(&manager));
        let mut form = load_form(&target, &id).unwrap();
        // Le téléphone change le monde et l'auto-redémarrage pendant que l'onglet est ouvert.
        manager
            .set_properties(&id, &[("level-name".into(), "aventure".into())])
            .unwrap();
        let mut elsewhere = form.loaded_settings.clone();
        elsewhere.auto_restart = !elsewhere.auto_restart;
        manager.update_settings(&id, elsewhere.clone()).unwrap();
        for (key, value) in &mut form.props {
            if key == "motd" {
                "bonjour".clone_into(value);
            }
        }
        form.max_mb = form.max_mb.saturating_add(512);
        target.set_properties(&id, &form.changed_props()).unwrap();
        target
            .update_settings(&id, &form.loaded_settings, form.settings().unwrap())
            .unwrap();
        let text = std::fs::read_to_string(dir.join("server.properties")).unwrap();
        assert!(text.contains("motd=bonjour"), "{text}");
        assert!(text.contains("level-name=aventure"), "{text}");
        let config = manager.detail(&id).unwrap().config;
        assert_eq!(config.auto_restart, elsewhere.auto_restart);
        assert_eq!(config.memory.max_mb(), form.max_mb);
    }

    #[test]
    fn pending_config_form_does_not_display_a_read_error() {
        let ctx = egui::Context::default();
        let shows_error = |loading| {
            let frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                config_placeholder(ui, loading);
            });
            let message = tr!("Configuration illisible.", "Unreadable configuration.");
            let visible = frame.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == message)
            });
            frame.drop_without_applying_deltas();
            visible
        };
        assert!(shows_error(false), "erreur de lecture masquée");
        assert!(
            !shows_error(true),
            "erreur affichée avant la réponse de l'hôte"
        );
    }

    /// Un server.properties illisible s'affichait « généré au premier démarrage ».
    #[test]
    fn unreadable_properties_are_reported_and_not_shown_as_missing() {
        let root = tempfile::tempdir().unwrap();
        let manager = std::sync::Arc::new(
            mcsm_core::Manager::open(mcsm_core::Paths::rooted(root.path())).unwrap(),
        );
        let dir = root.path().join("srv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.jar"), b"").unwrap();
        let id = manager.import_existing(&dir, Some("srv")).unwrap().id.0;
        std::fs::write(dir.join("server.properties"), b"motd=caf\xe9\n").unwrap();
        let mut form = load_form(&Target::Local(std::sync::Arc::clone(&manager)), &id).unwrap();
        let ctx = egui::Context::default();
        let labels = mcsm_widgets::ui_test::frame(&ctx, Vec::new(), |ui| {
            properties_card(ui, &mut form, "server.properties", &mut Vec::new());
        });
        let missing = tr!(
            "Fichier généré au premier démarrage.",
            "File generated on first start."
        );
        assert!(!labels.iter().any(|(t, _)| t == missing), "{labels:?}");
    }
}
