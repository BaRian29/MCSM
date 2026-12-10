//! Onglet Sauvegardes.

use mcsm_core::tr;
use std::time::Duration;

use eframe::egui::{self, RichText};
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::model::ServerSummary;

use crate::target::Target;
use crate::ui::open_folder;
use crate::ui::{App, theme};

pub(super) fn backups(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let (view, source) = app.server_reads(&s.id);
    view.backups
        .update(&source, Duration::from_secs(3), Target::backups);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                app.can("backup"),
                theme::primary(tr!("💾 Sauvegarder maintenant", "💾 Back up now")),
            )
            .clicked()
        {
            let id = s.id.0.clone();
            app.target.spawn(Request::Backup { server: id });
        }
        if let Some(dir) = app.target.local_backups_dir(&s.id.0)
            && ui
                .button(tr!(
                    "Ouvrir le dossier des sauvegardes",
                    "Open the backups folder"
                ))
                .clicked()
        {
            // Ignoré volontairement : sans dossier, le gestionnaire de fichiers le signale.
            let _ = std::fs::create_dir_all(&dir);
            open_folder(&dir);
        }
    });
    ui.label(
        RichText::new(tr!("Le monde, la configuration et les mods sont inclus ; les bibliothèques et logs sont ignorés. Si le serveur tourne, un save-all est fait avant.", "The world, configuration and mods are included; libraries and logs are skipped. If the server is running, a save-all is done first."))
            .small()
            .color(theme::MUTED),
    );
    ui.add_space(6.0);
    let list = app.server_view.backups.value.as_deref().unwrap_or_default();
    if app.server_view.backups.value.is_none() && app.server_view.backups.is_loading() {
        ui.spinner();
    } else if list.is_empty() {
        ui.label(
            RichText::new(tr!("Aucune sauvegarde pour l'instant.", "No backup yet."))
                .color(theme::MUTED),
        );
    }
    egui::Grid::new("backups")
        .num_columns(2)
        .striped(true)
        .spacing([24.0, 6.0])
        .show(ui, |ui| {
            for b in list {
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
