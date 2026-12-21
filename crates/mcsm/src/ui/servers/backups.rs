//! Onglet Sauvegardes : créer, restaurer, supprimer ; rotation et sauvegarde à l'arrêt.

use mcsm_core::{tr, trf};
use std::time::Duration;

use eframe::egui::{self, RichText};
use mcsm_core::backup::{BackupInfo, MAX_KEEP};
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::model::{RestoreScope, ServerSummary};

use crate::target::Target;
use crate::ui::open_folder;
use crate::ui::{App, theme};

/// Fonction annoncée par les hôtes qui savent restaurer (voir `remote::FEATURES`).
const FEATURE: &str = "backup_restore";

pub(super) fn backups(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let (view, source) = app.server_reads(&s.id);
    view.backups
        .update(&source, Duration::from_secs(3), Target::backups);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                app.can("backup"),
                theme::primary(tr!("💾 Sauvegarder maintenant", "💾 Back up now")),
            )
            .clicked()
        {
            let id = s.id.0.clone();
            app.target.spawn(Request::Backup { server: id });
        }
        if let Some(dir) = app.target.local_backups_dir(&s.id.0)
            && ui
                .button(tr!(
                    "Ouvrir le dossier des sauvegardes",
                    "Open the backups folder"
                ))
                .clicked()
        {
            // Ignoré volontairement : sans dossier, le gestionnaire de fichiers le signale.
            let _ = std::fs::create_dir_all(&dir);
            open_folder(&dir);
        }
    });
    ui.label(
        RichText::new(tr!("Le monde, la configuration et les mods sont inclus ; les bibliothèques et logs sont ignorés. Si le serveur tourne, un save-all est fait avant.", "The world, configuration and mods are included; libraries and logs are skipped. If the server is running, a save-all is done first."))
            .small()
            .color(theme::MUTED),
    );
    ui.add_space(6.0);
    policy(app, ui, s);
    ui.add_space(6.0);
    list(app, ui, s);
    restore_dialog(app, ui.ctx(), s);
    delete_dialog(app, ui.ctx(), s);
}

/// Rotation et sauvegarde à l'arrêt.
fn policy(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if !app.supports(FEATURE) {
        ui.label(
            RichText::new(tr!(
                "Mets à jour MCSM sur l'hôte pour restaurer, supprimer et faire tourner les sauvegardes.",
                "Update MCSM on the host to restore, delete and rotate backups."
            ))
            .small()
            .color(theme::WARN),
        );
        return;
    }
    let Some(current) = app
        .server_view
        .detail
        .value
        .as_ref()
        .map(|d| d.config.backup)
    else {
        return;
    };
    let editable = app.can("set_backup_policy");
    let mut draft = app.server_view.backup_policy.unwrap_or(current);
    theme::card().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(tr!("Garder les", "Keep the"));
            ui.add_enabled(
                editable,
                egui::DragValue::new(&mut draft.keep).range(0..=MAX_KEEP),
            );
            ui.label(tr!("dernières sauvegardes", "latest backups"));
            ui.label(
                RichText::new(tr!("(0 = toutes)", "(0 = all)"))
                    .small()
                    .color(theme::MUTED),
            );
        });
        ui.add_enabled(
            editable,
            egui::Checkbox::new(
                &mut draft.on_stop,
                tr!(
                    "Sauvegarder à chaque arrêt du serveur (pas après un crash ; au plus une toutes les 10 minutes)",
                    "Back up whenever the server is stopped (not after a crash; at most once every 10 minutes)"
                ),
            ),
        );
        if draft != current {
            ui.horizontal(|ui| {
                if ui.add(theme::primary(tr!("Enregistrer", "Save"))).clicked() {
                    let id = s.id.0.clone();
                    app.act(
                        tr!("Réglages enregistrés", "Settings saved"),
                        move |t| t.set_backup_policy(&id, draft),
                        |app, _| app.server_view.detail = super::Refresh::default(),
                    );
                    draft = current;
                    app.server_view.backup_policy = None;
                }
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    draft = current;
                    app.server_view.backup_policy = None;
                }
            });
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
        }
        if !editable {
            ui.label(
                RichText::new(tr!(
                    "Réglages modifiables avec un code Admin.",
                    "These settings need an Admin code."
                ))
                .small()
                .color(theme::MUTED),
            );
        }
    });
    app.server_view.backup_policy = (draft != current).then_some(draft);
}

/// Nom affiché et utilisé dans les requêtes (les hôtes anciens ne renvoient pas `name`).
fn name_of(b: &BackupInfo) -> String {
    if b.name.is_empty() {
        b.file
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    } else {
        b.name.clone()
    }
}

fn list(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let list = app.server_view.backups.value.clone().unwrap_or_default();
    if app.server_view.backups.value.is_none() && app.server_view.backups.is_loading() {
        ui.spinner();
    } else if list.is_empty() {
        ui.label(
            RichText::new(tr!("Aucune sauvegarde pour l'instant.", "No backup yet."))
                .color(theme::MUTED),
        );
    }
    let manage = app.supports(FEATURE);
    let can_restore = manage && app.can("restore_backup");
    let can_delete = manage && app.can("delete_backup");
    let can_pin = manage && app.can("pin_backup");
    let mut pin = None;
    egui::Grid::new("backups")
        .num_columns(5)
        .striped(true)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for b in &list {
                let name = name_of(b);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&name).monospace());
                    if b.pinned {
                        theme::badge(ui, tr!("📌 épinglée", "📌 pinned"), theme::WARN)
                            .on_hover_text(tr!(
                                "Jamais supprimée par la rotation, et hors du compte des sauvegardes gardées.",
                                "Never deleted by rotation, and not counted among the kept backups."
                            ));
                    }
                    if b.pre_restore {
                        theme::badge(ui, tr!("avant restauration", "before restore"), theme::ACCENT_2)
                            .on_hover_text(tr!(
                                "Copie faite automatiquement avant une restauration : la restaurer annule celle-ci.",
                                "Copy made automatically before a restore: restoring it undoes that restore."
                            ));
                    }
                });
                ui.label(RichText::new(human_bytes(b.size_bytes)).color(theme::MUTED));
                if ui
                    .add_enabled(can_restore, egui::Button::new(tr!("↺ Restaurer…", "↺ Restore…")))
                    .on_disabled_hover_text(tr!(
                        "Restaurer demande un code Admin.",
                        "Restoring needs an Admin code."
                    ))
                    .clicked()
                {
                    app.server_view.confirm_restore = Some((name.clone(), RestoreScope::All));
                }
                let pin_label = if b.pinned { tr!("Désépingler", "Unpin") } else { "📌" };
                if ui
                    .add_enabled(can_pin, egui::Button::new(pin_label))
                    .on_hover_text(if b.pinned {
                        tr!("La rotation pourra de nouveau la supprimer", "Rotation may delete it again")
                    } else {
                        tr!("Épingler : la rotation ne la supprimera jamais", "Pin: rotation will never delete it")
                    })
                    .on_disabled_hover_text(tr!(
                        "Épingler demande un code Admin.",
                        "Pinning needs an Admin code."
                    ))
                    .clicked()
                {
                    pin = Some((name.clone(), !b.pinned));
                }
                if ui
                    .add_enabled(can_delete, egui::Button::new("🗑"))
                    .on_hover_text(tr!("Supprimer cette sauvegarde", "Delete this backup"))
                    .clicked()
                {
                    app.server_view.confirm_delete_backup = Some(name);
                }
                ui.end_row();
            }
        });
    if let Some((file, pinned)) = pin {
        let id = s.id.0.clone();
        app.act(
            if pinned {
                tr!("Sauvegarde épinglée", "Backup pinned")
            } else {
                tr!("Sauvegarde désépinglée", "Backup unpinned")
            },
            move |t| t.pin_backup(&id, &file, pinned),
            |app, _| app.server_view.backups = super::Refresh::default(),
        );
    }
}

fn restore_dialog(app: &mut App, ctx: &egui::Context, s: &ServerSummary) {
    let Some((file, mut scope)) = app.server_view.confirm_restore.clone() else {
        return;
    };
    let running = s.state.is_alive();
    let mut open = true;
    let mut decision = None;
    egui::Window::new(tr!("Restaurer une sauvegarde", "Restore a backup"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(RichText::new(&file).monospace());
            ui.add_space(4.0);
            ui.radio_value(
                &mut scope,
                RestoreScope::All,
                tr!(
                    "Tout le serveur : monde, configuration et mods, tels qu'au moment de la sauvegarde",
                    "Whole server: world, configuration and mods, as they were at backup time"
                ),
            );
            ui.radio_value(
                &mut scope,
                RestoreScope::World,
                tr!(
                    "Monde seulement : les mods et la configuration actuels sont gardés",
                    "World only: current mods and configuration are kept"
                ),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr!(
                    "L'état actuel est d'abord sauvegardé (copie « avant restauration ») : tu pourras revenir en arrière. Les réglages MCSM du serveur (mémoire, Java, rotation) ne changent pas.",
                    "The current state is backed up first (a “before restore” copy): you can go back. The server's MCSM settings (memory, Java, rotation) do not change."
                ))
                .small()
                .color(theme::MUTED),
            );
            if running {
                ui.label(
                    RichText::new(tr!(
                        "Arrête d'abord le serveur.",
                        "Stop the server first."
                    ))
                    .color(theme::WARN),
                );
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!running, theme::danger(tr!("Restaurer", "Restore")))
                    .clicked()
                {
                    decision = Some(true);
                }
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
        });
    app.server_view.confirm_restore = Some((file.clone(), scope));
    match decision {
        Some(true) => {
            app.target.spawn(Request::RestoreBackup {
                server: s.id.0.clone(),
                file: file.clone(),
                scope,
            });
            app.server_view.confirm_restore = None;
            app.toast(trf!(
                "Restauration de {file} lancée (voir les tâches)",
                "Restoring {file} (see tasks)"
            ));
        }
        Some(false) => app.server_view.confirm_restore = None,
        None if !open => app.server_view.confirm_restore = None,
        None => {}
    }
}

fn delete_dialog(app: &mut App, ctx: &egui::Context, s: &ServerSummary) {
    let Some(file) = app.server_view.confirm_delete_backup.clone() else {
        return;
    };
    let mut open = true;
    let mut decision = None;
    egui::Window::new(tr!("Supprimer la sauvegarde ?", "Delete the backup?"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(RichText::new(&file).monospace());
            ui.label(tr!(
                "Cette sauvegarde sera définitivement supprimée.",
                "This backup will be permanently deleted."
            ));
            ui.horizontal(|ui| {
                if ui.add(theme::danger(tr!("Supprimer", "Delete"))).clicked() {
                    decision = Some(true);
                }
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
        });
    match decision {
        Some(true) => {
            app.server_view.confirm_delete_backup = None;
            let id = s.id.0.clone();
            app.act(
                tr!("Sauvegarde supprimée", "Backup deleted"),
                move |t| t.delete_backup(&id, &file),
                |app, _| app.server_view.backups = super::Refresh::default(),
            );
        }
        Some(false) => app.server_view.confirm_delete_backup = None,
        None if !open => app.server_view.confirm_delete_backup = None,
        None => {}
    }
}
