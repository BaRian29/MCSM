//! Onglet Sauvegardes.

use std::time::Instant;

use eframe::egui::{self, RichText};
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::model::ServerSummary;

use super::fresh;
use crate::ui::open_folder;
use crate::ui::{App, theme};

pub(super) fn backups(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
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
            // Ignoré volontairement : sans dossier, le gestionnaire de fichiers le signale.
            let _ = std::fs::create_dir_all(&dir);
            open_folder(&dir);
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
