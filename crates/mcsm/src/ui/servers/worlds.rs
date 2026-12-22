//! Onglet Mondes : lister, créer, changer, supprimer, importer (zip ou dossier solo), exporter.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use eframe::egui::{self, RichText};
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::manager::{LevelType, WorldInfo};
use mcsm_core::model::ServerSummary;
use mcsm_core::{tr, trf};

use super::Refresh;
use crate::target::Target;
use crate::ui::{App, Remote, theme};

/// Fonction annoncée par les hôtes qui gèrent les mondes (voir `remote::FEATURES`).
pub(super) const FEATURE: &str = "worlds";

/// État de l'onglet.
#[derive(Default)]
pub(super) struct State {
    list: Refresh<Vec<WorldInfo>>,
    new: Option<NewForm>,
    delete: Option<String>,
    transfer: Option<Transfer>,
}

impl State {
    /// État neuf pour un autre serveur, avec l'import ou l'export en cours.
    pub(super) fn keep_transfer(&mut self) -> Self {
        Self {
            transfer: self.transfer.take(),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn with_transfer(ctx: &egui::Context) -> Self {
        Self {
            transfer: Some(Transfer::start(ctx, String::new(), |_| Ok(String::new()))),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) const fn transferring(&self) -> bool {
        self.transfer.is_some()
    }
}

struct NewForm {
    name: String,
    seed: String,
    level_type: LevelType,
    structures: bool,
}

/// Import ou export en cours, avec sa progression.
struct Transfer {
    label: String,
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    result: Remote<String>,
}

impl Transfer {
    fn start(
        ctx: &egui::Context,
        label: String,
        work: impl FnOnce(&dyn Fn(u64, u64)) -> mcsm_core::Result<String> + Send + 'static,
    ) -> Self {
        let (done, total) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (d, t, repaint) = (Arc::clone(&done), Arc::clone(&total), ctx.clone());
        let result = Remote::load(ctx, move || {
            let progress = move |now: u64, all: u64| {
                d.store(now, Ordering::Relaxed);
                t.store(all, Ordering::Relaxed);
                repaint.request_repaint();
            };
            work(&progress).map_err(|e| e.to_string())
        });
        Self {
            label,
            done,
            total,
            result,
        }
    }
}

/// L'onglet existe pour les serveurs Minecraft Java d'un hôte qui gère les mondes.
pub(super) fn available(app: &App, s: &ServerSummary) -> bool {
    use mcsm_core::model::{FlavorKind, Game};
    s.flavor.game() == Game::Minecraft && s.flavor != FlavorKind::Horizon && app.supports(FEATURE)
}

pub(super) fn worlds(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let (view, source) = app.server_reads(&s.id);
    view.worlds
        .list
        .update(&source, Duration::from_secs(5), Target::worlds);
    let admin = app.can("create_world");
    let stopped = !s.state.is_alive();
    toolbar(app, ui, s, admin);
    transfer_status(app, ui);
    ui.add_space(6.0);
    let worlds = app
        .server_view
        .worlds
        .list
        .value
        .clone()
        .unwrap_or_default();
    if worlds.is_empty() {
        ui.label(
            RichText::new(tr!(
                "Aucun monde pour l'instant : il sera créé au premier démarrage.",
                "No world yet: it will be created on the first start."
            ))
            .color(theme::MUTED),
        );
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for world in &worlds {
                card(app, ui, s, world, admin, stopped);
                ui.add_space(6.0);
            }
        });
    new_dialog(app, ui.ctx(), s);
    delete_dialog(app, ui.ctx(), s);
}

fn toolbar(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, admin: bool) {
    let busy = app
        .server_view
        .worlds
        .transfer
        .as_ref()
        .is_some_and(|t| t.result.is_loading());
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(admin, theme::primary(tr!("Nouveau monde…", "New world…")))
            .clicked()
        {
            app.server_view.worlds.new = Some(NewForm {
                name: String::new(),
                seed: String::new(),
                level_type: LevelType::Normal,
                structures: true,
            });
        }
        if ui
            .add_enabled(
                admin && !busy,
                egui::Button::new(tr!("Importer un zip…", "Import a zip…")),
            )
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter(tr!("Monde zippé", "Zipped world"), &["zip"])
                .pick_file()
        {
            import(app, ui.ctx(), s, path);
        }
        if ui
            .add_enabled(
                admin && !busy,
                egui::Button::new(tr!(
                    "Importer un monde solo…",
                    "Import a singleplayer world…"
                )),
            )
            .on_hover_text(tr!(
                "Un dossier de ~/.minecraft/saves",
                "A folder from ~/.minecraft/saves"
            ))
            .clicked()
        {
            let mut dialog = rfd::FileDialog::new();
            if let Some(saves) = dirs::home_dir()
                .map(|h| h.join(".minecraft/saves"))
                .filter(|p| p.is_dir())
            {
                dialog = dialog.set_directory(saves);
            }
            if let Some(path) = dialog.pick_folder() {
                import(app, ui.ctx(), s, path);
            }
        }
    });
    if !s.state.is_alive() {
        return;
    }
    ui.label(
        RichText::new(tr!(
            "Arrête le serveur pour changer de monde ou en créer un.",
            "Stop the server to switch or create a world."
        ))
        .small()
        .color(theme::MUTED),
    );
}

fn card(
    app: &mut App,
    ui: &mut egui::Ui,
    s: &ServerSummary,
    world: &WorldInfo,
    admin: bool,
    stopped: bool,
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
        if let Some(at) = world.modified {
            facts.push(mcsm_core::players::local_time(at));
        }
        ui.label(RichText::new(facts.join(" · ")).small().color(theme::MUTED));
        ui.horizontal(|ui| {
            if !world.active
                && ui
                    .add_enabled(admin && stopped, egui::Button::new(tr!("Utiliser", "Use")))
                    .clicked()
            {
                let request = Request::SwitchWorld {
                    server: s.id.0.clone(),
                    name: world.name.clone(),
                };
                app.act(
                    tr!("Monde changé", "World switched"),
                    move |t| t.call(request).map(drop),
                    |app, _| app.server_view.worlds.list = Refresh::default(),
                );
            }
            if ui
                .add_enabled(admin, egui::Button::new(tr!("Exporter…", "Export…")))
                .clicked()
                && let Some(dest) = rfd::FileDialog::new()
                    .set_file_name(format!("{}.zip", world.name))
                    .save_file()
            {
                export(app, ui.ctx(), s, &world.name, dest);
            }
            if !world.active
                && ui
                    .add_enabled(
                        admin && stopped,
                        theme::danger(tr!("Supprimer…", "Delete…")),
                    )
                    .clicked()
            {
                app.server_view.worlds.delete = Some(world.name.clone());
            }
        });
    });
}

fn transfer_status(app: &mut App, ui: &mut egui::Ui) {
    let Some(transfer) = app.server_view.worlds.transfer.as_mut() else {
        return;
    };
    transfer.result.poll();
    match &transfer.result {
        Remote::Loading(_) => {
            let (done, total) = (
                transfer.done.load(Ordering::Relaxed),
                transfer.total.load(Ordering::Relaxed),
            );
            ui.horizontal(|ui| {
                ui.spinner();
                let text = if total > 0 {
                    format!(
                        "{} — {} / {}",
                        transfer.label,
                        human_bytes(done),
                        human_bytes(total)
                    )
                } else {
                    transfer.label.clone()
                };
                ui.label(text);
            });
        }
        Remote::Ready(message) => {
            let message = message.clone();
            app.server_view.worlds.transfer = None;
            app.server_view.worlds.list = Refresh::default();
            app.toast(message);
        }
        Remote::Failed(e) => {
            let e = e.clone();
            app.server_view.worlds.transfer = None;
            app.toast_error(e);
        }
        Remote::Idle => app.server_view.worlds.transfer = None,
    }
}

/// Ce PC : l'hôte lit le fichier lui-même. Hôte distant : envoi par morceaux (un dossier est
/// d'abord zippé).
fn import(app: &mut App, ctx: &egui::Context, s: &ServerSummary, path: PathBuf) {
    let target = app.target.clone();
    let server = s.id.0.clone();
    let label = trf!("Import du monde ({})", "Importing the world ({})", s.name);
    app.server_view.worlds.transfer = Some(Transfer::start(ctx, label, move |progress| {
        let value = if target.is_remote() {
            let zipped;
            let file = if path.is_dir() {
                zipped = tempfile::Builder::new()
                    .suffix(".zip")
                    .tempfile()
                    .map_err(|e| mcsm_core::Error::Invalid(e.to_string()))?
                    .into_temp_path();
                mcsm_core::transfer::zip_world_dir(&path, &zipped)?;
                zipped.to_path_buf()
            } else {
                path
            };
            let call = |req: &Request| target.call_long(req.clone());
            let upload = mcsm_core::transfer::upload_file(&call, &file, progress)?;
            target.call_long(Request::ImportWorld {
                server,
                upload,
                name: None,
            })?
        } else {
            target.call_long(Request::ImportWorldFile {
                server,
                path,
                name: None,
            })?
        };
        let info: WorldInfo =
            serde_json::from_value(value).map_err(|e| mcsm_core::Error::Invalid(e.to_string()))?;
        Ok(trf!(
            "Monde importé : « {} » — « Utiliser » pour le charger",
            "World imported: “{}” — “Use” to load it",
            info.name
        ))
    }));
}

fn export(app: &mut App, ctx: &egui::Context, s: &ServerSummary, name: &str, dest: PathBuf) {
    let target = app.target.clone();
    let (server, name) = (s.id.0.clone(), name.to_owned());
    let label = trf!(
        "Export de « {name} » ({})",
        "Exporting “{name}” ({})",
        s.name
    );
    app.server_view.worlds.transfer = Some(Transfer::start(ctx, label, move |progress| {
        let call = |req: &Request| target.call_long(req.clone());
        mcsm_core::transfer::download_world(&call, &server, &name, &dest, progress)?;
        Ok(trf!(
            "Monde exporté : {}",
            "World exported: {}",
            dest.display()
        ))
    }));
}

fn new_dialog(app: &mut App, ctx: &egui::Context, s: &ServerSummary) {
    let Some(form) = app.server_view.worlds.new.as_mut() else {
        return;
    };
    let mut open = true;
    let mut decision = None;
    egui::Window::new(tr!("Nouveau monde", "New world"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Grid::new("new_world").num_columns(2).show(ui, |ui| {
                ui.label(tr!("Nom", "Name"));
                ui.text_edit_singleline(&mut form.name);
                ui.end_row();
                ui.label(tr!("Graine", "Seed"));
                ui.add(
                    egui::TextEdit::singleline(&mut form.seed)
                        .hint_text(tr!("au hasard", "random")),
                );
                ui.end_row();
                ui.label(tr!("Type", "Type"));
                egui::ComboBox::from_id_salt("level_type")
                    .selected_text(form.level_type.label())
                    .show_ui(ui, |ui| {
                        for t in LevelType::ALL {
                            ui.selectable_value(&mut form.level_type, t, t.label());
                        }
                    });
                ui.end_row();
            });
            ui.checkbox(
                &mut form.structures,
                tr!(
                    "Villages, temples et autres structures",
                    "Villages, temples and other structures"
                ),
            );
            ui.label(
                RichText::new(tr!(
                    "Le monde actuel est gardé. Le nouveau est généré au prochain démarrage.",
                    "The current world is kept. The new one is generated on the next start."
                ))
                .small()
                .color(theme::MUTED),
            );
            ui.horizontal(|ui| {
                let ready = !form.name.trim().is_empty() && !s.state.is_alive();
                if ui
                    .add_enabled(ready, theme::primary(tr!("Créer", "Create")))
                    .clicked()
                {
                    decision = Some(true);
                }
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
        });
    match decision {
        Some(true) => {
            if let Some(form) = app.server_view.worlds.new.take() {
                let seed = form.seed.trim();
                let request = Request::CreateWorld {
                    server: s.id.0.clone(),
                    name: form.name.trim().to_owned(),
                    seed: (!seed.is_empty()).then(|| seed.to_owned()),
                    level_type: Some(form.level_type),
                    structures: Some(form.structures),
                };
                app.act(
                    tr!(
                        "Nouveau monde prêt : il sera généré au démarrage",
                        "New world ready: it will be generated on start"
                    ),
                    move |t| t.call(request).map(drop),
                    |app, _| app.server_view.worlds.list = Refresh::default(),
                );
            }
        }
        Some(false) => app.server_view.worlds.new = None,
        None if !open => app.server_view.worlds.new = None,
        None => {}
    }
}

fn delete_dialog(app: &mut App, ctx: &egui::Context, s: &ServerSummary) {
    let Some(name) = app.server_view.worlds.delete.clone() else {
        return;
    };
    let mut open = true;
    let mut decision = None;
    egui::Window::new(trf!("Supprimer « {name} » ?", "Delete “{name}”?"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(tr!(
                "Une sauvegarde complète du serveur est faite d'abord (onglet Sauvegardes), puis le monde et ses dimensions sont supprimés.",
                "A full backup of the server is made first (Backups tab), then the world and its dimensions are deleted."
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
            app.spawn_job(Request::DeleteWorld {
                server: s.id.0.clone(),
                name,
            });
            app.toast(tr!(
                "Suppression lancée (sauvegarde d'abord) : suis-la dans les tâches",
                "Deletion started (backup first): follow it in the tasks"
            ));
            app.server_view.worlds.delete = None;
            app.server_view.worlds.list = Refresh::default();
        }
        Some(false) => app.server_view.worlds.delete = None,
        None if !open => app.server_view.worlds.delete = None,
        None => {}
    }
}
