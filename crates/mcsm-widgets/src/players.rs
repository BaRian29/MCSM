//! Onglet commun au bureau et au téléphone.

use egui::Ui;
use mcsm_core::control::Request;
use mcsm_core::model::ServerSummary;
use mcsm_core::players::{ListEntry, PlayerAction, PlayerEvent, PlayerOverview, PlayerStats};
use mcsm_core::{tr, trf};

#[derive(Default)]
pub struct Players {
    name: String,
    action: Option<PlayerAction>,
    sort: SortBy,
}

/// Ordre de la liste « Joueurs vus ».
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SortBy {
    #[default]
    LastSeen,
    PlayTime,
    FirstSeen,
    Name,
}

impl SortBy {
    const ALL: [Self; 4] = [Self::LastSeen, Self::PlayTime, Self::FirstSeen, Self::Name];

    fn label(self) -> &'static str {
        match self {
            Self::LastSeen => tr!("Dernière venue", "Last seen"),
            Self::PlayTime => tr!("Temps de jeu", "Play time"),
            Self::FirstSeen => tr!("Première venue", "First seen"),
            Self::Name => tr!("Nom", "Name"),
        }
    }

    /// Plus récent ou plus long d'abord ; noms dans l'ordre alphabétique, sans la casse.
    fn sorted(self, stats: &[PlayerStats]) -> Vec<&PlayerStats> {
        let mut list: Vec<&PlayerStats> = stats.iter().collect();
        let by_name =
            |a: &&PlayerStats, b: &&PlayerStats| a.name.to_lowercase().cmp(&b.name.to_lowercase());
        match self {
            Self::LastSeen => list.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| by_name(a, b))),
            Self::PlayTime => {
                list.sort_by(|a, b| b.total_secs.cmp(&a.total_secs).then_with(|| by_name(a, b)));
            }
            Self::FirstSeen => {
                list.sort_by(|a, b| a.first.cmp(&b.first).then_with(|| by_name(a, b)));
            }
            Self::Name => list.sort_by(by_name),
        }
        list
    }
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
        overview: Option<&PlayerOverview>,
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
        // Minecraft arrêté : l'hôte modifie directement les fichiers de listes.
        let offline_ok = overview.is_some_and(|o| o.lists.supported);
        if can_manage {
            if server.state.is_alive() {
                request = self.actions(ui, &server.id.0);
            } else if offline_ok {
                ui.small(tr!(
                    "Serveur arrêté : les changements sont écrits directement dans ses fichiers (liste blanche, opérateurs, bannis).",
                    "Server stopped: changes are written directly to its files (whitelist, operators, bans)."
                ));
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
        if let Some(overview) = overview {
            self.lists(ui, overview, can_manage);
            self.summary(ui, overview);
            ui.separator();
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

    /// Listes du serveur. Toucher un nom le choisit ; le bouton prépare l'action qui le
    /// retire, à confirmer comme les autres.
    fn lists(&mut self, ui: &mut Ui, overview: &PlayerOverview, can_manage: bool) {
        let lists = &overview.lists;
        if let Some(error) = &overview.lists_error {
            ui.colored_label(egui::Color32::from_rgb(0xef, 0x55, 0x67), error);
            return;
        }
        if !lists.supported {
            ui.small(tr!(
                "Listes Hytale (liste blanche, bannis) : gère-les avec les actions, serveur démarré.",
                "Hytale lists (whitelist, bans): manage them with the actions while the server runs."
            ));
            return;
        }
        let state = match lists.whitelist_enabled {
            Some(true) => tr!("activée", "on"),
            Some(false) => tr!("désactivée", "off"),
            None => tr!("non réglée", "not set"),
        };
        let sections: [(String, &[ListEntry], Option<PlayerAction>); 4] = [
            (
                trf!(
                    "Liste blanche — {state} ({})",
                    "Whitelist — {state} ({})",
                    lists.whitelist.len()
                ),
                &lists.whitelist,
                Some(PlayerAction::WhitelistRemove),
            ),
            (
                trf!("Opérateurs ({})", "Operators ({})", lists.ops.len()),
                &lists.ops,
                Some(PlayerAction::Deop),
            ),
            (
                trf!("Bannis ({})", "Banned players ({})", lists.banned.len()),
                &lists.banned,
                Some(PlayerAction::Unban),
            ),
            (
                trf!(
                    "Adresses bannies ({})",
                    "Banned addresses ({})",
                    lists.banned_ips.len()
                ),
                &lists.banned_ips,
                None,
            ),
        ];
        for (title, entries, undo) in sections {
            egui::CollapsingHeader::new(title)
                .id_salt(("player_list", undo.map(PlayerAction::label)))
                .show(ui, |ui| {
                    if entries.is_empty() {
                        ui.small(tr!("Vide.", "Empty."));
                    }
                    for entry in entries {
                        ui.horizontal_wrapped(|ui| {
                            if undo.is_some() {
                                if ui
                                    .selectable_label(self.name == entry.name, &entry.name)
                                    .clicked()
                                {
                                    entry.name.clone_into(&mut self.name);
                                }
                            } else {
                                ui.label(&entry.name);
                            }
                            if !entry.detail.is_empty() {
                                ui.small(&entry.detail);
                            }
                            if let Some(action) = undo.filter(|_| can_manage)
                                && ui.small_button(action.label()).clicked()
                            {
                                entry.name.clone_into(&mut self.name);
                                self.action = Some(action);
                            }
                        });
                    }
                });
        }
    }

    /// Bilan par joueur : dernière et première venue, temps de jeu, sessions.
    fn summary(&mut self, ui: &mut Ui, overview: &PlayerOverview) {
        let stats = &overview.stats;
        egui::CollapsingHeader::new(trf!("Joueurs vus ({})", "Players seen ({})", stats.len()))
            .id_salt("player_summary")
            .show(ui, |ui| {
                if stats.is_empty() {
                    ui.small(tr!("Aucun joueur pour l'instant.", "No player yet."));
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.small(tr!("Trier par :", "Sort by:"));
                    for sort in SortBy::ALL {
                        ui.selectable_value(&mut self.sort, sort, sort.label());
                    }
                });
                let sorted = self.sort.sorted(stats);
                let row = ui.spacing().interact_size.y * 2.0;
                egui::ScrollArea::vertical()
                    .id_salt("summary")
                    .max_height(ui.available_height().max(row * 4.0) * 0.5)
                    .auto_shrink([false, true])
                    .show_rows(ui, row, stats.len(), |ui, range| {
                        for s in sorted.get(range).unwrap_or_default().iter().copied() {
                            ui.horizontal_wrapped(|ui| {
                                if ui.selectable_label(self.name == s.name, &s.name).clicked() {
                                    s.name.clone_into(&mut self.name);
                                }
                                ui.small(trf!(
                                    "{} · {} session(s) · dernière venue {}",
                                    "{} · {} session(s) · last seen {}",
                                    s.total_label(),
                                    s.sessions,
                                    mcsm_core::players::local_time(s.last)
                                ));
                            });
                            ui.small(trf!(
                                "première venue {}",
                                "first seen {}",
                                mcsm_core::players::local_time(s.first)
                            ));
                        }
                    });
            });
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
            sort: SortBy::default(),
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

#[cfg(test)]
mod sort_tests {
    use super::*;

    fn player(name: &str, first: i64, last: i64, total_secs: u64) -> PlayerStats {
        PlayerStats {
            name: name.into(),
            uuid: String::new(),
            first,
            last,
            total_secs,
            sessions: 1,
        }
    }

    #[test]
    fn players_seen_can_be_sorted_by_each_column() {
        let stats = [
            player("zoe", 10, 50, 300),
            player("Alex", 20, 90, 100),
            player("bob", 5, 70, 900),
        ];
        let names = |sort: SortBy| -> Vec<&str> {
            sort.sorted(&stats)
                .iter()
                .map(|s| s.name.as_str())
                .collect()
        };
        assert_eq!(names(SortBy::LastSeen), ["Alex", "bob", "zoe"]);
        assert_eq!(names(SortBy::PlayTime), ["bob", "zoe", "Alex"]);
        assert_eq!(names(SortBy::FirstSeen), ["bob", "zoe", "Alex"]);
        assert_eq!(names(SortBy::Name), ["Alex", "bob", "zoe"]);
    }
}
