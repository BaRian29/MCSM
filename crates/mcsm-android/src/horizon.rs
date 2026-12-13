//! Horizon sur le téléphone : lien de connexion Microsoft.

use egui::RichText;
use mcsm_core::tr;

use crate::theme;

/// Bouton qui ouvre la page de Microsoft, et code à y saisir (sélectionnable).
pub fn sign_in_link(ui: &mut egui::Ui, url: &str, code: &str) {
    if ui
        .add(
            theme::primary(tr!(
                "Ouvrir la page de connexion Microsoft",
                "Open the Microsoft sign-in page"
            ))
            .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
        )
        .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::muted(tr!("code à saisir :", "code to enter:")));
        ui.add(
            egui::Label::new(RichText::new(code).monospace().strong().size(20.0)).selectable(true),
        );
        if ui.button(tr!("Copier", "Copy")).clicked() {
            ui.ctx().copy_text(code.to_owned());
        }
    });
    ui.label(theme::muted(url));
}
