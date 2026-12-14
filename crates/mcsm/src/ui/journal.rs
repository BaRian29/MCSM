//! Page « Journal » : qui a fait quoi sur les serveurs de l'hôte affiché, d'où et quand.

use eframe::egui::{self, RichText};
use mcsm_core::tr;

use super::{App, theme};

/// Fonction annoncée par les hôtes qui tiennent le journal (voir `remote::FEATURES`).
const FEATURE: &str = "action_log";

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(18)),
        )
        .show(ui, |ui| {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(tr!("📜 Journal des actions", "📜 Action log"))
                        .strong()
                        .color(theme::ACCENT),
                );
                ui.label(
                    RichText::new(tr!(
                        "Tout ce qui a changé quelque chose : depuis ce PC, la ligne de commande, Claude, le planning ou un accès distant (avec le nom du code et l'adresse). Les consultations n'y figurent pas. Gardé 90 jours.",
                        "Everything that changed something: from this PC, the command line, Claude, the schedule or remote access (with the code name and address). Lookups are not included. Kept for 90 days."
                    ))
                    .small()
                    .color(theme::MUTED),
                );
                ui.add_space(6.0);
                if !app.supports(FEATURE) {
                    ui.label(tr!(
                        "Cet hôte ne tient pas de journal : il utilise une version de MCSM antérieure à 1.6.",
                        "This host keeps no log: it runs a version of MCSM older than 1.6."
                    ));
                    return;
                }
                if !app.can(FEATURE) {
                    ui.label(tr!(
                        "Le journal est réservé aux codes Admin : il contient des adresses IP et les noms des codes.",
                        "The log is for Admin codes only: it contains IP addresses and code names."
                    ));
                    return;
                }
                let servers: Vec<(String, String)> = app
                    .servers
                    .iter()
                    .map(|s| (s.id.0.clone(), s.name.clone()))
                    .collect();
                let host = app.target.label();
                let target = app.target.clone();
                app.action_log
                    .show(ui, &host, &servers, move |req| target.call(req));
            });
        });
}
