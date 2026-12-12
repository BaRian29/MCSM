//! Onglet commun au bureau et au téléphone.

use egui::Ui;
use mcsm_core::control::Request;
use mcsm_core::model::ServerSummary;
use mcsm_core::players::{PlayerAction, PlayerEvent};
use mcsm_core::{tr, trf};

#[derive(Default)]
pub struct Players {
    name: String,
    action: Option<PlayerAction>,
}

impl Players {
    fn request(&mut self, server: &str) -> Option<Request> {
        let action = self.action.take()?;
        let name = if action.requires_name() {
            let name = self.name.trim();
            if name.is_empty() {
                return None;
            }
            name.to_owned()
        } else {
            String::new()
        };
        Some(Request::PlayerAction {
            server: server.to_owned(),
            action,
            name,
        })
    }

    /// Une action n'est renvoyée qu'après confirmation. L'hôte vérifie toujours le nom et le rôle.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        server: &ServerSummary,
        can_manage: bool,
        history: Option<&[PlayerEvent]>,
    ) -> Option<Request> {
        let online = &server.players;
        ui.strong(trf!("En ligne ({})", "Online ({})", online.len()));
        let select = |ui: &mut Ui, current: &mut String, name: &str| {
            if ui.selectable_label(current == name, name).clicked() {
                name.clone_into(current);
            }
        };
        if online.is_empty() {
            ui.label(tr!("Aucun joueur connecté.", "No players online."));
        } else {
            let row = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .id_salt("online")
                .max_height(ui.available_height() * 0.28)
                .auto_shrink([false, true])
                .show_rows(ui, row, online.len(), |ui, range| {
                    for player in online.get(range).unwrap_or_default() {
                        select(ui, &mut self.name, player);
                    }
                });
        }
        let mut request = None;
        ui.separator();
        if can_manage {
            if server.state.is_alive() {
                request = self.actions(ui, &server.id.0);
            } else {
                self.action = None;
                ui.label(tr!(
                    "Démarre le serveur pour gérer les joueurs.",
                    "Start the server to manage players."
                ));
            }
            ui.separator();
        } else {
            self.action = None;
        }
        ui.strong(tr!("Connexions récentes", "Recent sessions"));
        if let Some(history) = history {
            if history.is_empty() {
                ui.label(tr!(
                    "Aucune connexion enregistrée.",
                    "No recorded sessions."
                ));
            }
            let row = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .id_salt("history")
                .auto_shrink([false, false])
                .show_rows(ui, row, history.len(), |ui, range| {
                    for event in history.get(range).unwrap_or_default() {
                        ui.horizontal(|ui| {
                            ui.small(event.local_time());
                            ui.label(if event.joined {
                                tr!("Arrivée", "Joined")
                            } else {
                                tr!("Départ", "Left")
                            });
                            select(ui, &mut self.name, &event.name);
                        });
                    }
                });
        }
        request
    }

    fn actions(&mut self, ui: &mut Ui, server: &str) -> Option<Request> {
        ui.add(
            egui::TextEdit::singleline(&mut self.name)
                .hint_text(tr!("Nom du joueur", "Player name"))
                .desired_width(f32::INFINITY)
                .char_limit(36),
        );
        let mut confirmed = false;
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("player_action")
                .selected_text(self.action.map_or_else(
                    || tr!("Choisir une action", "Choose an action"),
                    PlayerAction::label,
                ))
                .show_ui(ui, |ui| {
                    for action in PlayerAction::ALL {
                        ui.selectable_value(&mut self.action, Some(action), action.label());
                    }
                });
            if let Some(action) = self.action {
                let ready = !action.requires_name() || !self.name.trim().is_empty();
                confirmed = ui
                    .add_enabled(ready, egui::Button::new(tr!("Confirmer", "Confirm")))
                    .clicked();
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    self.action = None;
                }
            }
        });
        if confirmed {
            self.request(server)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_sends_once_and_never_uses_an_old_name_for_a_global_action() {
        let mut panel = Players {
            name: "  Alex ".into(),
            action: Some(PlayerAction::Ban),
        };
        assert_eq!(
            panel.request("vanilla"),
            Some(Request::PlayerAction {
                server: "vanilla".into(),
                action: PlayerAction::Ban,
                name: "Alex".into()
            })
        );
        assert!(panel.request("vanilla").is_none());
        panel.action = Some(PlayerAction::WhitelistOn);
        assert!(
            matches!(panel.request("second"), Some(Request::PlayerAction {
            name, server, action: PlayerAction::WhitelistOn
        }) if name.is_empty() && server == "second")
        );
    }
}
