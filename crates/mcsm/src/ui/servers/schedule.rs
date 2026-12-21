//! Onglet Planning : tâches planifiées, prochaines exécutions et historique.

use mcsm_core::{tr, trf};
use std::time::Duration;

use eframe::egui::{self, RichText};
use mcsm_core::manager::{ScheduleOutcome, ScheduleView};
use mcsm_core::model::ServerSummary;
use mcsm_core::schedule::{Action, Day, Task, When};

use crate::target::Target;
use crate::ui::{App, theme};

/// Fonction annoncée par les hôtes qui savent planifier (voir `remote::FEATURES`).
const FEATURE: &str = "schedule";

/// Type d'action choisi dans le formulaire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Kind {
    #[default]
    Restart,
    Stop,
    Start,
    Backup,
    Command,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::Restart,
        Self::Stop,
        Self::Start,
        Self::Backup,
        Self::Command,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Restart => tr!("Redémarrer", "Restart"),
            Self::Stop => tr!("Arrêter", "Stop"),
            Self::Start => tr!("Démarrer", "Start"),
            Self::Backup => tr!("Sauvegarder", "Back up"),
            Self::Command => tr!("Commande console", "Console command"),
        }
    }
}

/// Formulaire d'ajout d'une tâche.
#[derive(Debug, Clone)]
pub struct TaskForm {
    kind: Kind,
    daily: bool,
    time: String,
    days: [bool; 7],
    hours: u32,
    command: String,
}

impl Default for TaskForm {
    fn default() -> Self {
        Self {
            kind: Kind::Restart,
            daily: true,
            time: "04:00".into(),
            days: [false; 7],
            hours: 6,
            command: String::new(),
        }
    }
}

impl TaskForm {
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
                Kind::Restart => Action::Restart,
                Kind::Stop => Action::Stop,
                Kind::Start => Action::Start,
                Kind::Backup => Action::Backup,
                Kind::Command => Action::Command {
                    command: self.command.trim().to_owned(),
                },
            },
            enabled: true,
        }
    }
}

pub(super) fn schedule(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if !app.supports(FEATURE) {
        ui.label(
            RichText::new(tr!(
                "Mets à jour MCSM sur l'hôte pour planifier des tâches.",
                "Update MCSM on the host to schedule tasks."
            ))
            .color(theme::WARN),
        );
        return;
    }
    let (view, source) = app.server_reads(&s.id);
    view.schedule
        .update(&source, Duration::from_secs(5), Target::schedule);
    let Some(current) = app.server_view.schedule.value.clone() else {
        ui.spinner();
        return;
    };
    ui.label(
        RichText::new(trf!(
            "Heures de l'hôte ({}). Avant un redémarrage ou un arrêt planifié, les joueurs sont prévenus 15, 5 et 1 minute avant (Minecraft). Une sauvegarde manquée (PC éteint) est faite au retour ; les autres tâches manquées sont seulement notées.",
            "Host time ({}). Before a scheduled restart or stop, players are warned 15, 5 and 1 minute ahead (Minecraft). A missed backup (PC off) is made when MCSM is back; other missed tasks are only logged.",
            current.timezone
        ))
        .small()
        .color(theme::MUTED),
    );
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            tasks(app, ui, s, &current);
            if app.can("set_schedule") {
                ui.add_space(8.0);
                add_form(app, ui, s, &current);
            }
            ui.add_space(8.0);
            history(ui, &current);
        });
}

/// `view` : le planning affiché, d'où viennent les `tasks` modifiées.
fn save(app: &mut App, s: &ServerSummary, view: &ScheduleView, tasks: Vec<Task>, ok: &str) {
    let seen: Vec<Task> = view.tasks.iter().map(|t| t.task.clone()).collect();
    let id = s.id.0.clone();
    app.act(
        ok,
        move |t| t.set_schedule(&id, tasks, &seen),
        |app, _| app.server_view.schedule = super::Refresh::default(),
    );
}

fn tasks(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, view: &ScheduleView) {
    if view.tasks.is_empty() {
        ui.label(
            RichText::new(tr!("Aucune tâche planifiée.", "No scheduled task.")).color(theme::MUTED),
        );
        return;
    }
    let edit = app.can("set_schedule");
    let run = app.can("run_task");
    let mut change: Option<Vec<Task>> = None;
    egui::Grid::new("schedule")
        .num_columns(6)
        .striped(true)
        .spacing([14.0, 6.0])
        .show(ui, |ui| {
            ui.label(
                RichText::new(tr!("Active", "On"))
                    .small()
                    .color(theme::MUTED),
            );
            ui.label(
                RichText::new(tr!("Quand", "When"))
                    .small()
                    .color(theme::MUTED),
            );
            ui.label(
                RichText::new(tr!("Action", "Action"))
                    .small()
                    .color(theme::MUTED),
            );
            ui.label(
                RichText::new(tr!("Prochaine", "Next"))
                    .small()
                    .color(theme::MUTED),
            );
            ui.label("");
            ui.label("");
            ui.end_row();
            for (i, t) in view.tasks.iter().enumerate() {
                let mut on = t.task.enabled;
                if ui
                    .add_enabled(edit, egui::Checkbox::without_text(&mut on))
                    .changed()
                {
                    let mut all: Vec<Task> = view.tasks.iter().map(|t| t.task.clone()).collect();
                    if let Some(task) = all.get_mut(i) {
                        task.enabled = on;
                    }
                    change = Some(all);
                }
                ui.label(&t.when_label);
                ui.label(&t.action_label);
                ui.label(RichText::new(t.next.as_deref().unwrap_or("—")).color(theme::MUTED));
                if ui
                    .add_enabled(run, egui::Button::new(tr!("▶ Lancer", "▶ Run")))
                    .on_hover_text(tr!(
                        "Lancer maintenant, sans avertir les joueurs",
                        "Run now, without warning players"
                    ))
                    .clicked()
                {
                    let (id, task) = (s.id.0.clone(), t.task.id.clone());
                    app.act(
                        tr!("Tâche lancée", "Task started"),
                        move |t| t.run_task(&id, &task),
                        |app, _| app.server_view.schedule = super::Refresh::default(),
                    );
                }
                if ui
                    .add_enabled(edit, egui::Button::new("🗑"))
                    .on_hover_text(tr!("Supprimer la tâche", "Delete the task"))
                    .clicked()
                {
                    change = Some(
                        view.tasks
                            .iter()
                            .filter(|x| x.task.id != t.task.id)
                            .map(|x| x.task.clone())
                            .collect(),
                    );
                }
                ui.end_row();
            }
        });
    if let Some(all) = change {
        save(
            app,
            s,
            view,
            all,
            tr!("Planning enregistré", "Schedule saved"),
        );
    }
}

fn add_form(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, view: &ScheduleView) {
    let mut form = app.server_view.task_form.clone();
    let mut add = false;
    theme::card().show(ui, |ui| {
        ui.label(RichText::new(tr!("Nouvelle tâche", "New task")).strong());
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("task_kind")
                .selected_text(form.kind.label())
                .show_ui(ui, |ui| {
                    for k in Kind::ALL {
                        ui.selectable_value(&mut form.kind, k, k.label());
                    }
                });
            if form.kind == Kind::Command {
                ui.add(
                    egui::TextEdit::singleline(&mut form.command)
                        .hint_text(tr!("ex. say Bonne nuit !", "e.g. say Good night!"))
                        .desired_width(260.0),
                );
            }
        });
        ui.horizontal(|ui| {
            ui.radio_value(&mut form.daily, true, tr!("À heure fixe", "At a set time"));
            ui.radio_value(&mut form.daily, false, tr!("Toutes les", "Every"));
            if form.daily {
                ui.add(egui::TextEdit::singleline(&mut form.time).desired_width(64.0));
                for (i, day) in Day::ALL.iter().enumerate() {
                    if let Some(on) = form.days.get_mut(i) {
                        ui.toggle_value(on, day.label());
                    }
                }
                ui.label(
                    RichText::new(tr!("(aucun jour = tous)", "(no day = every day)"))
                        .small()
                        .color(theme::MUTED),
                );
            } else {
                ui.add(egui::DragValue::new(&mut form.hours).range(1..=24));
                ui.label(tr!("heures (depuis minuit)", "hours (from midnight)"));
            }
        });
        add = ui.add(theme::primary(tr!("Ajouter", "Add"))).clicked();
    });
    if add {
        let mut all: Vec<Task> = view.tasks.iter().map(|t| t.task.clone()).collect();
        all.push(form.task());
        save(app, s, view, all, tr!("Tâche ajoutée", "Task added"));
        form.command.clear();
    }
    app.server_view.task_form = form;
}

fn history(ui: &mut egui::Ui, view: &ScheduleView) {
    ui.label(RichText::new(tr!("Historique", "History")).strong());
    if view.history.is_empty() {
        ui.label(RichText::new(tr!("Rien pour l'instant.", "Nothing yet.")).color(theme::MUTED));
        return;
    }
    egui::Grid::new("schedule_history")
        .num_columns(4)
        .spacing([14.0, 4.0])
        .show(ui, |ui| {
            for e in view.history.iter().take(20) {
                ui.label(RichText::new(&e.local).monospace().small());
                let (text, color) = match e.outcome {
                    ScheduleOutcome::Done => (tr!("fait", "done"), theme::OK),
                    ScheduleOutcome::Skipped => (tr!("ignoré", "skipped"), theme::MUTED),
                    ScheduleOutcome::Failed => (tr!("échec", "failed"), theme::ERR),
                    ScheduleOutcome::Missed => (tr!("manqué", "missed"), theme::WARN),
                };
                ui.label(RichText::new(text).color(color));
                let manual = if e.manual {
                    tr!(" (à la main)", " (by hand)")
                } else {
                    ""
                };
                ui.label(format!("{}{manual}", e.label));
                ui.label(RichText::new(&e.detail).small().color(theme::MUTED));
                ui.end_row();
            }
        });
}
