//! Onglet Mondes : lister, créer, changer, supprimer. L'import et l'export de fichiers se font
//! depuis un PC (le téléphone n'envoie ni ne reçoit de monde).

use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::manager::{LevelType, WorldInfo};
use mcsm_core::{tr, trf};

use egui::RichText;

use crate::host::{Ops, Refresh};
use crate::theme;

/// Formulaire et confirmation en cours.
#[derive(Debug, Default)]
pub struct State {
    new: Option<NewForm>,
    delete: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NewForm {
    name: String,
    seed: String,
    level_type: LevelType,
    structures: bool,
}

impl NewForm {
    fn request(&self, server: &str) -> Option<Request> {
        let name = self.name.trim();
        let seed = self.seed.trim();
        (!name.is_empty()).then(|| Request::CreateWorld {
            server: server.to_owned(),
            name: name.to_owned(),
            seed: (!seed.is_empty()).then(|| seed.to_owned()),
            level_type: Some(self.level_type),
            structures: Some(self.structures),
        })
    }
}

/// Ce que l'onglet affiche.
pub struct Tab<'a> {
    pub server: &'a str,
    pub list: Option<&'a [WorldInfo]>,
    pub error: Option<&'a str>,
    pub running: bool,
}

pub fn show(ui: &mut egui::Ui, ops: &mut Ops<'_>, tab: &Tab<'_>, state: &mut State) {
    let admin = ops.can("create_world");
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if admin && state.new.is_none() {
                let enabled = !tab.running;
                if ui
                    .add_enabled(
                        enabled,
                        theme::primary(tr!("Nouveau monde", "New world"))
                            .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
                    )
                    .clicked()
                {
                    state.new = Some(NewForm {
                        name: String::new(),
                        seed: String::new(),
                        level_type: LevelType::Normal,
                        structures: true,
                    });
                }
            }
            if tab.running {
                ui.label(theme::muted(tr!(
                    "Arrête le serveur pour changer de monde ou en créer un.",
                    "Stop the server to switch or create a world."
                )));
            }
            ui.label(theme::muted(tr!(
                "Importer ou exporter un monde : depuis MCSM sur un PC.",
                "Importing or exporting a world: from MCSM on a PC."
            )));
            new_form(ui, ops, tab, state);
            if let Some(e) = tab.error {
                theme::error_card(ui, tr!("Mondes illisibles", "Unreadable worlds"), e);
            }
            match tab.list {
                None => {
                    ui.spinner();
                }
                Some([]) => {
                    ui.label(tr!(
                        "Aucun monde pour l'instant : il sera créé au premier démarrage.",
                        "No world yet: it will be created on the first start."
                    ));
                }
                Some(list) => {
                    for world in list {
                        card(ui, ops, tab, state, world, admin);
                    }
                }
            }
        });
}

fn new_form(ui: &mut egui::Ui, ops: &mut Ops<'_>, tab: &Tab<'_>, state: &mut State) {
    let Some(form) = state.new.as_mut() else {
        return;
    };
    let mut close = false;
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(tr!("Nom du monde :", "World name:"));
        ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY));
        ui.label(tr!("Graine (vide : au hasard) :", "Seed (empty: random):"));
        ui.add(egui::TextEdit::singleline(&mut form.seed).desired_width(f32::INFINITY));
        ui.horizontal_wrapped(|ui| {
            for t in LevelType::ALL {
                ui.selectable_value(&mut form.level_type, t, t.label());
            }
        });
        ui.checkbox(
            &mut form.structures,
            tr!("Structures (villages…)", "Structures (villages…)"),
        );
        ui.label(theme::muted(tr!(
            "Le monde actuel est gardé ; le nouveau est généré au prochain démarrage.",
            "The current world is kept; the new one is generated on the next start."
        )));
        let request = form.request(tab.server).filter(|_| !tab.running);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(request.is_some(), theme::primary(tr!("Créer", "Create")))
                .clicked()
                && let Some(request) = request
            {
                ops.send(
                    request,
                    tr!("Nouveau monde prêt", "New world ready"),
                    Refresh::Worlds,
                );
                close = true;
            } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                close = true;
            }
        });
    });
    if close {
        state.new = None;
    }
}

fn card(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    tab: &Tab<'_>,
    state: &mut State,
    world: &WorldInfo,
    admin: bool,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(&world.name).strong());
            if world.active {
                theme::badge(ui, tr!("actif", "active"), theme::OK);
            }
        });
        let mut facts = vec![human_bytes(world.size_bytes)];
        if let Some(v) = &world.version {
            facts.push(format!("Minecraft {v}"));
        }
        if let Some(seed) = world.seed {
            facts.push(trf!("graine {seed}", "seed {seed}"));
        }
        ui.label(theme::muted(facts.join(" · ")));
        if !admin || world.active {
            return;
        }
        if state.delete.as_deref() == Some(world.name.as_str()) {
            ui.label(tr!(
                "Une sauvegarde complète est faite d'abord, puis le monde est supprimé.",
                "A full backup is made first, then the world is deleted."
            ));
            ui.horizontal(|ui| {
                if ui.add(theme::danger(tr!("Supprimer", "Delete"))).clicked() {
                    ops.send(
                        Request::DeleteWorld {
                            server: tab.server.to_owned(),
                            name: world.name.clone(),
                        },
                        tr!("Monde supprimé", "World deleted"),
                        Refresh::Worlds,
                    );
                    state.delete = None;
                } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                    state.delete = None;
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!tab.running, theme::button(tr!("Utiliser", "Use")))
                .clicked()
            {
                ops.send(
                    Request::SwitchWorld {
                        server: tab.server.to_owned(),
                        name: world.name.clone(),
                    },
                    tr!("Monde changé", "World switched"),
                    Refresh::Worlds,
                );
            }
            if ui
                .add_enabled(!tab.running, theme::danger(tr!("Supprimer…", "Delete…")))
                .clicked()
            {
                state.delete = Some(world.name.clone());
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_world_needs_a_name_and_sends_an_empty_seed_as_random() {
        let mut form = NewForm {
            name: "  ".into(),
            seed: " ".into(),
            level_type: LevelType::Flat,
            structures: false,
        };
        assert_eq!(form.request("s"), None);
        form.name = " Aventure ".into();
        assert_eq!(
            form.request("s"),
            Some(Request::CreateWorld {
                server: "s".into(),
                name: "Aventure".into(),
                seed: None,
                level_type: Some(LevelType::Flat),
                structures: Some(false),
            })
        );
    }
}
