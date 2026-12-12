//! Recherche Modrinth et retour à la version précédente, sur PC et téléphone.
use egui::Ui;
use mcsm_core::control::Request;
use mcsm_core::mod_updates::ContentUpdate;
use mcsm_core::model::{ContentItem, ServerSummary};
use mcsm_core::{tr, trf};
use serde_json::Value;

use crate::Task;

#[derive(Default)]
pub struct Updates {
    task: Task<Outcome>,
    offers: Option<Vec<ContentUpdate>>,
    message: Option<Result<String, String>>,
}

enum Outcome {
    Found(Vec<ContentUpdate>),
    Changed(String),
}

impl Updates {
    fn complete(&mut self, outcome: Result<Outcome, String>) -> bool {
        match outcome {
            Ok(Outcome::Found(offers)) => {
                self.offers = Some(offers);
                self.message = None;
            }
            Ok(Outcome::Changed(file)) => {
                if let Some(offers) = &mut self.offers {
                    offers.retain(|offer| offer.file != file);
                }
                self.message = Some(Ok(trf!(
                    "Version modifiée pour {file}",
                    "Version changed for {file}"
                )));
                return true;
            }
            Err(error) => self.message = Some(Err(error)),
        }
        false
    }

    /// Une tâche à la fois par vue. Renvoie vrai s'il faut relire l'inventaire.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        server: &ServerSummary,
        items: &[ContentItem],
        admin: bool,
        call: impl FnOnce(Request) -> mcsm_core::Result<Value> + Send + 'static,
    ) -> bool {
        let changed = self.task.take().is_some_and(|result| self.complete(result));
        // Une suppression peut aussi arriver pendant une recherche Modrinth.
        if let Some(offers) = &mut self.offers
            && !offers.is_empty()
        {
            let installed: std::collections::HashSet<_> =
                items.iter().map(|item| item.file.as_str()).collect();
            offers.retain(|offer| installed.contains(offer.file.as_str()));
        }
        let id = &server.id.0;
        let mut request = None;
        let supported = !server.flavor.modrinth_loaders().is_empty()
            && !matches!(server.mc_version.as_str(), "" | "?");
        let busy = self.task.is_running();
        ui.add_enabled_ui(!busy && !changed, |ui| {
            if supported
                && ui
                    .button(tr!("Rechercher les mises à jour", "Check for updates"))
                    .clicked()
            {
                request = Some(Request::ContentUpdates { server: id.clone() });
            }
            if let Some(offers) = &self.offers {
                if offers.is_empty() && self.message.is_none() {
                    ui.label(tr!(
                        "Aucune mise à jour compatible trouvée.",
                        "No compatible updates found."
                    ));
                }
                for offer in offers {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{} → {}", offer.file, offer.version));
                        if ui
                            .add_enabled(admin, egui::Button::new(tr!("Mettre à jour", "Update")))
                            .clicked()
                        {
                            request = Some(Request::UpdateContent {
                                server: id.clone(),
                                update: offer.clone(),
                            });
                        }
                    });
                }
            }
            if admin {
                for item in items.iter().filter(|item| item.can_rollback) {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(&item.file);
                        if ui.button(tr!("Version précédente", "Roll back")).clicked() {
                            request = Some(Request::RollbackContent {
                                server: id.clone(),
                                file: item.file.clone(),
                            });
                        }
                    });
                }
            }
        });
        if let Some(request) = request {
            self.message = None;
            self.task = Task::spawn(ui.ctx(), move || {
                let changed = match &request {
                    Request::UpdateContent { update, .. } => Some(update.file.clone()),
                    Request::RollbackContent { file, .. } => Some(file.clone()),
                    _ => None,
                };
                let value = call(request).map_err(|error| error.to_string())?;
                changed.map_or_else(
                    || {
                        serde_json::from_value(value)
                            .map(Outcome::Found)
                            .map_err(|error| error.to_string())
                    },
                    |file| Ok(Outcome::Changed(file)),
                )
            });
        }
        if self.task.is_running() {
            ui.spinner();
        } else if let Some(message) = &self.message {
            match message {
                Ok(text) => {
                    ui.label(text);
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(file: &str) -> ContentUpdate {
        ContentUpdate {
            file: file.into(),
            version: "2.0".into(),
            version_id: "xyz".into(),
            current_sha512: "abc".into(),
        }
    }

    #[test]
    fn only_a_successful_change_consumes_its_offer_and_refreshes_inventory() {
        let mut view = Updates::default();
        let other = offer("b.jar");
        let all = vec![offer("a.jar"), other.clone()];
        assert!(!view.complete(Ok(Outcome::Found(all.clone()))));
        assert!(!view.complete(Err("offline".to_owned())));
        assert_eq!(view.offers.as_deref(), Some(all.as_slice()));
        assert!(view.complete(Ok(Outcome::Changed("a.jar".into()))));
        assert_eq!(view.offers.as_deref(), Some([other].as_slice()));
    }
}
