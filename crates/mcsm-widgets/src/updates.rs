//! Recherche Modrinth et retour à la version précédente, sur PC et téléphone.
use egui::Ui;
use mcsm_core::control::Request;
use mcsm_core::manager::BatchUpdate;
use mcsm_core::mod_updates::UpdateReport;
use mcsm_core::model::{ContentItem, ServerSummary};
use mcsm_core::{tr, trf};
use serde_json::Value;

use crate::Task;

pub struct Updates {
    task: Task<Outcome>,
    report: Option<UpdateReport>,
    message: Option<Result<String, String>>,
    /// Sauvegarde complète avant une mise à jour (cochée par défaut).
    backup: bool,
    /// Récapitulatif de « Tout mettre à jour » affiché, en attente de confirmation.
    confirm_all: bool,
    /// Première recherche lancée seule à l'ouverture (résultat d'une heure côté hôte).
    asked: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            task: Task::default(),
            report: None,
            message: None,
            backup: true,
            confirm_all: false,
            asked: false,
        }
    }
}

enum Outcome {
    Found(UpdateReport),
    Changed(String),
    Batch(BatchUpdate),
}

impl Updates {
    fn retire(&mut self, files: &[String]) {
        if let Some(report) = &mut self.report {
            report.updates.retain(|offer| !files.contains(&offer.file));
        }
    }

    fn complete(&mut self, outcome: Result<Outcome, String>) -> bool {
        match outcome {
            Ok(Outcome::Found(report)) => {
                self.report = Some(report);
                self.message = None;
            }
            Ok(Outcome::Changed(file)) => {
                self.retire(std::slice::from_ref(&file));
                self.message = Some(Ok(trf!(
                    "Version modifiée pour {file}",
                    "Version changed for {file}"
                )));
                return true;
            }
            Ok(Outcome::Batch(batch)) => {
                self.retire(&batch.updated);
                self.message = Some(if batch.failed.is_empty() {
                    Ok(trf!(
                        "{} mod(s) mis à jour",
                        "{} mod(s) updated",
                        batch.updated.len()
                    ))
                } else {
                    let failed: Vec<String> = batch
                        .failed
                        .iter()
                        .map(|(file, error)| format!("{file} : {error}"))
                        .collect();
                    Err(trf!(
                        "{} mis à jour, {} en échec — {}",
                        "{} updated, {} failed — {}",
                        batch.updated.len(),
                        batch.failed.len(),
                        failed.join(" ; ")
                    ))
                });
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
        if let Some(report) = &mut self.report {
            let installed: std::collections::HashSet<_> =
                items.iter().map(|item| item.file.as_str()).collect();
            report
                .updates
                .retain(|offer| installed.contains(offer.file.as_str()));
            report
                .unknown
                .retain(|file| installed.contains(file.as_str()));
        }
        let id = &server.id.0;
        let mut request = None;
        // Horizon : registre officiel d'Horizon au lieu de Modrinth.
        let supported = server.flavor == mcsm_core::model::FlavorKind::Horizon
            || (!server.flavor.modrinth_loaders().is_empty()
                && !matches!(server.mc_version.as_str(), "" | "?"));
        let busy = self.task.is_running();
        if supported && !self.asked && !busy {
            self.asked = true;
            request = Some(Request::ContentUpdates {
                server: id.clone(),
                refresh: false,
            });
        }
        ui.add_enabled_ui(!busy && !changed, |ui| {
            if supported {
                self.header(ui, id, &mut request);
            }
            self.offers(ui, id, admin, &mut request);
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
            self.start(ui, request, call);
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

    /// Mises à jour proposées, « Tout mettre à jour » à confirmer et fichiers inconnus.
    fn offers(&mut self, ui: &mut Ui, id: &str, admin: bool, request: &mut Option<Request>) {
        if let Some(report) = &self.report {
            if admin && !report.updates.is_empty() {
                ui.checkbox(
                    &mut self.backup,
                    tr!(
                        "Sauvegarder le serveur avant la mise à jour",
                        "Back up the server before updating"
                    ),
                );
            }
            for offer in &report.updates {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("⬆ {} → {}", offer.file, offer.version));
                    if ui
                        .add_enabled(admin, egui::Button::new(tr!("Mettre à jour", "Update")))
                        .clicked()
                    {
                        *request = Some(Request::UpdateContent {
                            server: id.to_owned(),
                            update: offer.clone(),
                            backup: self.backup,
                        });
                    }
                });
            }
            if admin && report.updates.len() > 1 {
                if self.confirm_all {
                    ui.label(tr!(
                        "Ces mods seront mis à jour, chacun gardant sa version précédente :",
                        "These mods will be updated, each keeping its previous version:"
                    ));
                    ui.horizontal(|ui| {
                        if ui.button(tr!("Confirmer", "Confirm")).clicked() {
                            self.confirm_all = false;
                            *request = Some(Request::UpdateAllContent {
                                server: id.to_owned(),
                                updates: report.updates.clone(),
                                backup: self.backup,
                            });
                        }
                        if ui.button(tr!("Annuler", "Cancel")).clicked() {
                            self.confirm_all = false;
                        }
                    });
                } else if ui
                    .button(trf!(
                        "Tout mettre à jour ({})",
                        "Update all ({})",
                        report.updates.len()
                    ))
                    .clicked()
                {
                    self.confirm_all = true;
                }
            }
            if !report.unknown.is_empty() {
                egui::CollapsingHeader::new(trf!(
                "Source inconnue ({})",
                "Unknown source ({})",
                report.unknown.len()
            ))
            .id_salt("unknown_source")
            .show(ui, |ui| {
                ui.small(tr!(
                    "Inconnus du catalogue (installés à la main ou depuis un autre site) : à mettre à jour toi-même.",
                    "Unknown to the catalog (added by hand or from another site): update them yourself."
                ));
                for file in &report.unknown {
                    ui.label(file);
                }
            });
            }
        }
    }

    fn start(
        &mut self,
        ui: &Ui,
        request: Request,
        call: impl FnOnce(Request) -> mcsm_core::Result<Value> + Send + 'static,
    ) {
        self.message = None;
        self.task = Task::spawn(ui.ctx(), move || {
            let batch = matches!(request, Request::UpdateAllContent { .. });
            let changed = match &request {
                Request::UpdateContent { update, .. } => Some(update.file.clone()),
                Request::RollbackContent { file, .. } => Some(file.clone()),
                _ => None,
            };
            let value = call(request).map_err(|error| error.to_string())?;
            if batch {
                return serde_json::from_value(value)
                    .map(Outcome::Batch)
                    .map_err(|error| error.to_string());
            }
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

    /// Nombre de mises à jour (badge), heure de la recherche et relance manuelle.
    fn header(&self, ui: &mut Ui, id: &str, request: &mut Option<Request>) {
        ui.horizontal_wrapped(|ui| {
            match &self.report {
                Some(report) if !report.updates.is_empty() => {
                    ui.colored_label(
                        egui::Color32::from_rgb(0xf2, 0xb5, 0x41),
                        trf!(
                            "⬆ {} mise(s) à jour disponible(s)",
                            "⬆ {} update(s) available",
                            report.updates.len()
                        ),
                    );
                }
                Some(_) => {
                    ui.label(tr!("Mods à jour", "Mods up to date"));
                }
                None => {}
            }
            if let Some(report) = self.report.as_ref().filter(|r| r.checked_at > 0) {
                ui.small(trf!(
                    "vérifié le {}",
                    "checked {}",
                    mcsm_core::players::local_time(report.checked_at)
                ));
            }
            let label = if self.report.is_some() {
                tr!("Rechercher à nouveau", "Check again")
            } else {
                tr!("Rechercher les mises à jour", "Check for updates")
            };
            if ui.button(label).clicked() {
                *request = Some(Request::ContentUpdates {
                    server: id.to_owned(),
                    refresh: self.report.is_some(),
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcsm_core::mod_updates::ContentUpdate;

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
        let report = |updates| UpdateReport {
            updates,
            ..UpdateReport::default()
        };
        assert!(!view.complete(Ok(Outcome::Found(report(all.clone())))));
        assert!(!view.complete(Err("offline".to_owned())));
        assert_eq!(view.report, Some(report(all)));
        assert!(view.complete(Ok(Outcome::Changed("a.jar".into()))));
        assert_eq!(view.report, Some(report(vec![other])));
        let batch = BatchUpdate {
            updated: vec!["b.jar".into()],
            failed: vec![("c.jar".into(), "réseau".into())],
        };
        assert!(view.complete(Ok(Outcome::Batch(batch))));
        assert_eq!(view.report, Some(report(Vec::new())));
        assert!(matches!(&view.message, Some(Err(text)) if text.contains("c.jar")));
    }
}
