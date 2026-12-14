//! Copier un serveur sur l'hôte affiché : carte de l'onglet Configuration et fenêtre de choix.

use eframe::egui::{self, RichText};
use mcsm_core::control::Request;
use mcsm_core::model::ServerSummary;
use mcsm_core::{tr, trf};

use crate::ui::{App, theme};

/// Fonction annoncée par les hôtes qui savent copier un serveur (voir `remote::FEATURES`).
pub(super) const FEATURE: &str = "duplicate";

/// Choix en cours dans la fenêtre.
pub(super) struct Form {
    name: String,
    with_world: bool,
}

/// Carte « Dupliquer ce serveur » ; vrai si le bouton vient d'être pressé.
pub(super) fn card(ui: &mut egui::Ui, enabled: bool) -> bool {
    let mut clicked = false;
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr!("Dupliquer", "Duplicate")).strong());
        ui.label(
            RichText::new(tr!(
                "Copie ce serveur sur le même PC pour tester une mise à jour ou un mod sans toucher à l'original. Possible même s'il tourne.",
                "Copies this server on the same PC to test an update or a mod without touching the original. Works even while it runs."
            ))
            .small()
            .color(theme::MUTED),
        );
        clicked = ui
            .add_enabled(enabled, egui::Button::new(tr!("Dupliquer…", "Duplicate…")))
            .clicked();
    });
    ui.add_space(8.0);
    clicked
}

/// Ouvre la fenêtre avec un nom proposé.
pub(super) fn ask(app: &mut App, s: &ServerSummary) {
    app.server_view.duplicate = Some(Form {
        name: trf!("{} (copie)", "{} (copy)", s.name),
        with_world: true,
    });
}

/// Fenêtre de choix : nom et monde. La copie part en tâche de fond, suivie dans les tâches.
pub(super) fn dialog(app: &mut App, ctx: &egui::Context, s: &ServerSummary) {
    let Some(form) = app.server_view.duplicate.as_mut() else {
        return;
    };
    let mut open = true;
    let mut decision = None;
    egui::Window::new(trf!("Dupliquer « {} »", "Duplicate “{}”", s.name))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(tr!("Nom de la copie", "Name of the copy"));
            ui.text_edit_singleline(&mut form.name);
            ui.checkbox(&mut form.with_world, tr!("Copier le monde", "Copy the world"));
            if !form.with_world {
                ui.label(
                    RichText::new(tr!(
                        "La copie générera un nouveau monde à son premier démarrage (même graine si server.properties en fixe une).",
                        "The copy will generate a new world on its first start (same seed if server.properties sets one)."
                    ))
                    .small()
                    .color(theme::MUTED),
                );
            }
            ui.label(
                RichText::new(tr!(
                    "La copie arrive arrêtée, sur un port libre, planning et redémarrage automatique coupés. Les identifiants Hytale ne sont pas copiés. Il doit rester 2 Gio libres après la copie.",
                    "The copy arrives stopped, on a free port, with the schedule and automatic restart off. Hytale credentials are not copied. 2 GiB must stay free after the copy."
                ))
                .small()
                .color(theme::MUTED),
            );
            ui.horizontal(|ui| {
                let ready = !form.name.trim().is_empty();
                if ui
                    .add_enabled(ready, theme::primary(tr!("Dupliquer", "Duplicate")))
                    .clicked()
                {
                    decision = Some(true);
                }
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
        });
    match decision {
        Some(true) => {
            if let Some(form) = app.server_view.duplicate.take() {
                app.target.spawn(Request::DuplicateServer {
                    server: s.id.0.clone(),
                    name: form.name.trim().to_owned(),
                    fresh_world: !form.with_world,
                });
                app.toast(tr!(
                    "Copie lancée : suis-la dans les tâches en bas",
                    "Copy started: follow it in the tasks below"
                ));
            }
        }
        Some(false) => app.server_view.duplicate = None,
        None if !open => app.server_view.duplicate = None,
        None => {}
    }
}
