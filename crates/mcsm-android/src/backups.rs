//! Onglet Sauvegardes : créer, restaurer, supprimer ; rotation et sauvegarde à l'arrêt.

use mcsm_core::{tr, trf};

use egui::RichText;
use mcsm_core::backup::{BackupInfo, MAX_KEEP};
use mcsm_core::control::Request;
use mcsm_core::model::{BackupPolicy, RestoreScope};

use crate::host::{Ops, Refresh};
use crate::theme;

/// Fonction annoncée par les hôtes qui savent restaurer (voir `remote::FEATURES`).
const FEATURE: &str = "backup_restore";

/// Action à confirmer, et réglages en cours d'édition.
#[derive(Debug, Default)]
pub struct State {
    pending: Option<Pending>,
    draft: Option<BackupPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Restore(String, RestoreScope),
    Delete(String),
}

/// Ce que l'onglet affiche.
pub struct Tab<'a> {
    pub server: &'a str,
    pub list: Option<&'a [BackupInfo]>,
    pub error: Option<&'a str>,
    /// Réglages du serveur (`None` tant que le détail n'est pas chargé).
    pub policy: Option<BackupPolicy>,
    pub running: bool,
}

pub fn show(ui: &mut egui::Ui, ops: &mut Ops<'_>, tab: &Tab<'_>, state: &mut State) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if ops.can("backup")
                && ui
                    .add(
                        theme::primary(tr!("Sauvegarder maintenant", "Back up now"))
                            .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
                    )
                    .clicked()
            {
                ops.send(
                    Request::Backup {
                        server: tab.server.to_owned(),
                    },
                    tr!("Sauvegarde terminée", "Backup finished"),
                    Refresh::Backups,
                );
            }
            ui.label(theme::muted(tr!(
                "Monde, configuration et mods, en zip sur l'hôte. Si le serveur tourne, \
                 il est mis en pause d'écriture le temps de la copie.",
                "World, configuration and mods, zipped on the host. If the server is running, \
                 its writes are paused during the copy."
            )));
            ui.add_space(6.0);
            if ops.supports(FEATURE) {
                policy(ui, ops, tab, state);
            } else {
                ui.label(RichText::new(tr!(
                    "Mets à jour MCSM sur l'hôte pour restaurer, supprimer et faire tourner les sauvegardes.",
                    "Update MCSM on the host to restore, delete and rotate backups."
                )).small().color(theme::WARN));
            }
            ui.add_space(6.0);
            if let Some(e) = tab.error {
                theme::error_card(ui, tr!("Sauvegardes illisibles", "Unreadable backups"), e);
            }
            match tab.list {
                None => {
                    ui.spinner();
                }
                Some([]) => {
                    ui.label(tr!("Aucune sauvegarde pour l'instant.", "No backup yet."));
                }
                Some(list) => {
                    for b in list {
                        row(ui, ops, tab, state, b);
                    }
                }
            }
        });
}

/// Nom de la sauvegarde (les hôtes anciens ne renvoient pas `name`).
fn name_of(b: &BackupInfo) -> String {
    if b.name.is_empty() {
        b.file.file_name().map_or_else(
            || b.file.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    } else {
        b.name.clone()
    }
}

fn policy(ui: &mut egui::Ui, ops: &mut Ops<'_>, tab: &Tab<'_>, state: &mut State) {
    let Some(current) = tab.policy else {
        return;
    };
    let editable = ops.can("set_backup_policy");
    let mut draft = state.draft.unwrap_or(current);
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Garder les", "Keep the"));
            ui.add_enabled(
                editable,
                egui::DragValue::new(&mut draft.keep).range(0..=MAX_KEEP),
            );
            ui.label(tr!("dernières (0 = toutes)", "latest (0 = all)"));
        });
        ui.add_enabled(
            editable,
            egui::Checkbox::new(
                &mut draft.on_stop,
                tr!("Sauvegarder à chaque arrêt", "Back up on every stop"),
            ),
        );
        if !editable {
            ui.label(theme::muted(tr!(
                "Modifiable avec un code Admin.",
                "Needs an Admin code to change."
            )));
        }
        if draft != current {
            if draft.keep != 0 && draft.keep < current.keep.max(1) {
                ui.label(
                    RichText::new(tr!(
                        "Les sauvegardes en trop seront supprimées à la prochaine sauvegarde.",
                        "Extra backups will be deleted at the next backup."
                    ))
                    .small()
                    .color(theme::WARN),
                );
            }
            ui.horizontal(|ui| {
                if ui.add(theme::primary(tr!("Enregistrer", "Save"))).clicked() {
                    ops.send(
                        Request::SetBackupPolicy {
                            server: tab.server.to_owned(),
                            keep: Some(draft.keep),
                            on_stop: Some(draft.on_stop),
                        },
                        tr!("Réglages enregistrés", "Settings saved"),
                        Refresh::Backups,
                    );
                    draft = current;
                } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                    draft = current;
                }
            });
        }
    });
    state.draft = (draft != current).then_some(draft);
}

fn row(ui: &mut egui::Ui, ops: &mut Ops<'_>, tab: &Tab<'_>, state: &mut State, b: &BackupInfo) {
    let name = name_of(b);
    let manage = ops.supports(FEATURE);
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(&name).monospace().small());
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::muted(crate::server::size(b.size_bytes)));
            if b.pinned {
                theme::badge(ui, tr!("📌 épinglée", "📌 pinned"), theme::WARN);
            }
            if b.pre_restore {
                theme::badge(
                    ui,
                    tr!("avant restauration", "before restore"),
                    theme::ACCENT_2,
                );
            }
        });
        match state.pending.clone() {
            Some(Pending::Restore(file, scope)) if file == name => {
                confirm_restore(ui, ops, tab, state, &file, scope);
            }
            Some(Pending::Delete(file)) if file == name => {
                confirm_delete(ui, ops, tab, state, &file);
            }
            _ if manage => actions(ui, ops, tab, state, b, &name),
            _ => {}
        }
    });
}

fn confirm_restore(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    tab: &Tab<'_>,
    state: &mut State,
    file: &str,
    mut scope: RestoreScope,
) {
    ui.radio_value(
        &mut scope,
        RestoreScope::All,
        tr!(
            "Tout le serveur (monde, config, mods)",
            "Whole server (world, config, mods)"
        ),
    );
    ui.radio_value(
        &mut scope,
        RestoreScope::World,
        tr!("Monde seulement", "World only"),
    );
    ui.label(theme::muted(tr!(
        "L'état actuel est d'abord sauvegardé : tu pourras revenir en arrière.",
        "The current state is backed up first: you can go back."
    )));
    state.pending = Some(Pending::Restore(file.to_owned(), scope));
    if tab.running {
        ui.label(
            RichText::new(tr!("Arrête d'abord le serveur.", "Stop the server first."))
                .color(theme::WARN),
        );
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!tab.running, theme::danger(tr!("Restaurer", "Restore")))
            .clicked()
        {
            ops.send(
                Request::RestoreBackup {
                    server: tab.server.to_owned(),
                    file: file.to_owned(),
                    scope,
                },
                &trf!("{file} restaurée", "{file} restored"),
                Refresh::Backups,
            );
            state.pending = None;
        } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
            state.pending = None;
        }
    });
}

fn confirm_delete(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    tab: &Tab<'_>,
    state: &mut State,
    file: &str,
) {
    ui.label(
        RichText::new(tr!(
            "Supprimer définitivement cette sauvegarde ?",
            "Permanently delete this backup?"
        ))
        .color(theme::ERR),
    );
    ui.horizontal(|ui| {
        if ui
            .add(theme::danger(tr!("Oui, supprimer", "Yes, delete")))
            .clicked()
        {
            ops.send(
                Request::DeleteBackup {
                    server: tab.server.to_owned(),
                    file: file.to_owned(),
                },
                tr!("Sauvegarde supprimée", "Backup deleted"),
                Refresh::Backups,
            );
            state.pending = None;
        } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
            state.pending = None;
        }
    });
}

/// Boutons d'une sauvegarde, selon le rôle.
fn actions(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    tab: &Tab<'_>,
    state: &mut State,
    b: &BackupInfo,
    name: &str,
) {
    ui.horizontal_wrapped(|ui| {
        if ops.can("restore_backup")
            && ui
                .add(theme::button(tr!("↺ Restaurer…", "↺ Restore…")))
                .clicked()
        {
            state.pending = Some(Pending::Restore(name.to_owned(), RestoreScope::All));
        }
        let pin = if b.pinned {
            tr!("Désépingler", "Unpin")
        } else {
            tr!("📌 Épingler", "📌 Pin")
        };
        if ops.can("pin_backup") && ui.add(theme::button(pin)).clicked() {
            ops.send(
                Request::PinBackup {
                    server: tab.server.to_owned(),
                    file: name.to_owned(),
                    pinned: !b.pinned,
                },
                if b.pinned {
                    tr!("Sauvegarde désépinglée", "Backup unpinned")
                } else {
                    tr!("Sauvegarde épinglée", "Backup pinned")
                },
                Refresh::Backups,
            );
        }
        if ops.can("delete_backup")
            && ui
                .add(theme::button(tr!("🗑 Supprimer…", "🗑 Delete…")))
                .clicked()
        {
            state.pending = Some(Pending::Delete(name.to_owned()));
        }
    });
}
