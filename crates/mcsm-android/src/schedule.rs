//! Onglet Planning : tâches planifiées, prochaines exécutions et historique.

use mcsm_core::{tr, trf};

use egui::RichText;
use mcsm_core::control::Request;
use mcsm_core::manager::{ScheduleOutcome, ScheduleView};
use mcsm_core::schedule::{Action, Day, Task, When};

use crate::host::{Ops, Refresh};
use crate::theme;

/// Fonction annoncée par les hôtes qui savent planifier (voir `remote::FEATURES`).
const FEATURE: &str = "schedule";

/// Formulaire d'ajout et suppression à confirmer.
#[derive(Debug)]
pub struct State {
    kind: usize,
    daily: bool,
    time: String,
    days: [bool; 7],
    hours: u32,
    command: String,
    confirm_delete: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            kind: 0,
            daily: true,
            time: "04:00".into(),
            days: [false; 7],
            hours: 6,
            command: String::new(),
            confirm_delete: None,
        }
    }
}

fn kinds() -> [&'static str; 5] {
    [
        tr!("Redémarrer", "Restart"),
        tr!("Arrêter", "Stop"),
        tr!("Démarrer", "Start"),
        tr!("Sauvegarder", "Back up"),
        tr!("Commande", "Command"),
    ]
}

impl State {
    fn task(&self) -> Task {
        Task {
            id: String::new(),
            when: if self.daily {
                When::Daily {
                    time: self.time.trim().to_owned(),
                    days: Day::ALL
                        .iter()
                        .zip(self.days)
                        .filter_map(|(d, on)| on.then_some(*d))
                        .collect(),
                }
            } else {
                When::Every { hours: self.hours }
            },
            action: match self.kind {
                0 => Action::Restart,
                1 => Action::Stop,
                2 => Action::Start,
                3 => Action::Backup,
                _ => Action::Command {
                    command: self.command.trim().to_owned(),
                },
            },
            enabled: true,
        }
    }
}

/// Ce que l'onglet affiche.
pub struct Tab<'a> {
    pub server: &'a str,
    pub view: Option<&'a ScheduleView>,
    pub error: Option<&'a str>,
}

fn save(ops: &mut Ops<'_>, server: &str, view: &ScheduleView, tasks: Vec<Task>, ok: &str) {
    ops.send(
        Request::SetSchedule {
            server: server.to_owned(),
            tasks,
            expected: Some(view.tasks.iter().map(|t| t.task.clone()).collect()),
        },
        ok,
        Refresh::Schedule,
    );
}

pub fn show(ui: &mut egui::Ui, ops: &mut Ops<'_>, tab: &Tab<'_>, state: &mut State) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !ops.supports(FEATURE) {
                ui.label(RichText::new(tr!(
                    "Mets à jour MCSM sur l'hôte pour planifier des tâches.",
                    "Update MCSM on the host to schedule tasks."
                )).color(theme::WARN));
                return;
            }
            if let Some(e) = tab.error {
                theme::error_card(ui, tr!("Planning illisible", "Unreadable schedule"), e);
            }
            let Some(view) = tab.view else {
                ui.spinner();
                return;
            };
            ui.label(theme::muted(trf!(
                "Heures de l'hôte ({}). Joueurs prévenus 15, 5 et 1 min avant un redémarrage ou un arrêt (Minecraft).",
                "Host time ({}). Players are warned 15, 5 and 1 min before a restart or stop (Minecraft).",
                view.timezone
            )));
            ui.add_space(6.0);
            if view.tasks.is_empty() {
                ui.label(tr!("Aucune tâche planifiée.", "No scheduled task."));
            }
            for t in &view.tasks {
                task_card(ui, ops, tab, state, view, t);
            }
            if ops.can("set_schedule") {
                ui.add_space(6.0);
                add_form(ui, ops, tab, state, view);
            }
            ui.add_space(6.0);
            history(ui, view);
        });
}

fn task_card(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    tab: &Tab<'_>,
    state: &mut State,
    view: &ScheduleView,
    t: &mcsm_core::manager::TaskView,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(&t.action_label).strong());
        ui.label(theme::muted(t.when_label.clone()));
        ui.label(theme::muted(t.next.as_ref().map_or_else(
            || tr!("Désactivée", "Disabled").to_owned(),
            |next| trf!("Prochaine : {next}", "Next: {next}"),
        )));
        if state.confirm_delete.as_deref() == Some(t.task.id.as_str()) {
            ui.horizontal(|ui| {
                if ui
                    .add(theme::danger(tr!("Oui, supprimer", "Yes, delete")))
                    .clicked()
                {
                    let rest = view
                        .tasks
                        .iter()
                        .filter(|x| x.task.id != t.task.id)
                        .map(|x| x.task.clone())
                        .collect();
                    save(
                        ops,
                        tab.server,
                        view,
                        rest,
                        tr!("Tâche supprimée", "Task deleted"),
                    );
                    state.confirm_delete = None;
                } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                    state.confirm_delete = None;
                }
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ops.can("run_task") && ui.add(theme::button(tr!("▶ Lancer", "▶ Run"))).clicked()
            {
                ops.send(
                    Request::RunTask {
                        server: tab.server.to_owned(),
                        task: t.task.id.clone(),
                    },
                    tr!("Tâche lancée", "Task started"),
                    Refresh::Schedule,
                );
            }
            if ops.can("set_schedule") {
                let toggle = if t.task.enabled {
                    tr!("Désactiver", "Disable")
                } else {
                    tr!("Activer", "Enable")
                };
                if ui.add(theme::button(toggle)).clicked() {
                    let all = view
                        .tasks
                        .iter()
                        .map(|x| {
                            let mut task = x.task.clone();
                            if task.id == t.task.id {
                                task.enabled = !task.enabled;
                            }
                            task
                        })
                        .collect();
                    save(
                        ops,
                        tab.server,
                        view,
                        all,
                        tr!("Planning enregistré", "Schedule saved"),
                    );
                }
                if ui.add(theme::button("🗑")).clicked() {
                    state.confirm_delete = Some(t.task.id.clone());
                }
            }
        });
    });
}

fn add_form(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    tab: &Tab<'_>,
    state: &mut State,
    view: &ScheduleView,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr!("Nouvelle tâche", "New task")).strong());
        ui.horizontal_wrapped(|ui| {
            for (i, label) in kinds().into_iter().enumerate() {
                ui.selectable_value(&mut state.kind, i, label);
            }
        });
        if state.kind == 4 {
            ui.add(
                egui::TextEdit::singleline(&mut state.command)
                    .hint_text(tr!("ex. say Bonne nuit !", "e.g. say Good night!"))
                    .desired_width(f32::INFINITY),
            );
        }
        ui.horizontal(|ui| {
            ui.radio_value(&mut state.daily, true, tr!("À heure fixe", "At a set time"));
            ui.radio_value(&mut state.daily, false, tr!("Intervalle", "Interval"));
        });
        if state.daily {
            ui.horizontal(|ui| {
                ui.label(tr!("Heure", "Time"));
                ui.add(egui::TextEdit::singleline(&mut state.time).desired_width(70.0));
            });
            ui.horizontal_wrapped(|ui| {
                for (i, day) in Day::ALL.iter().enumerate() {
                    if let Some(on) = state.days.get_mut(i) {
                        ui.toggle_value(on, day.label());
                    }
                }
            });
            ui.label(theme::muted(tr!(
                "Aucun jour coché = tous les jours",
                "No day ticked = every day"
            )));
        } else {
            ui.horizontal(|ui| {
                ui.label(tr!("Toutes les", "Every"));
                ui.add(egui::DragValue::new(&mut state.hours).range(1..=24));
                ui.label(tr!("heures", "hours"));
            });
        }
        if ui
            .add(
                theme::primary(tr!("Ajouter", "Add"))
                    .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
            )
            .clicked()
        {
            let mut all: Vec<Task> = view.tasks.iter().map(|t| t.task.clone()).collect();
            all.push(state.task());
            save(
                ops,
                tab.server,
                view,
                all,
                tr!("Tâche ajoutée", "Task added"),
            );
            state.command.clear();
        }
    });
}

fn history(ui: &mut egui::Ui, view: &ScheduleView) {
    ui.label(RichText::new(tr!("Historique", "History")).strong());
    if view.history.is_empty() {
        ui.label(theme::muted(tr!("Rien pour l'instant.", "Nothing yet.")));
    }
    for e in view.history.iter().take(15) {
        let (text, color) = match e.outcome {
            ScheduleOutcome::Done => (tr!("fait", "done"), theme::OK),
            ScheduleOutcome::Skipped => (tr!("ignoré", "skipped"), theme::MUTED),
            ScheduleOutcome::Failed => (tr!("échec", "failed"), theme::ERR),
            ScheduleOutcome::Missed => (tr!("manqué", "missed"), theme::WARN),
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&e.local).monospace().small());
            ui.label(RichText::new(text).color(color));
            ui.label(&e.label);
        });
        if !e.detail.is_empty() {
            ui.label(theme::muted(e.detail.clone()));
        }
    }
}
