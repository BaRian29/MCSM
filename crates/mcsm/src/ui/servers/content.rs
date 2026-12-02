//! Onglet Mods / Plugins.

use mcsm_core::{tr, trf};
use std::time::Instant;

use eframe::egui::{self, RichText};
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::model::{Game, ServerSummary};

use super::fresh;
use crate::ui::hytale::{self};
use crate::ui::open_folder;
use crate::ui::{App, Remote, theme};

pub(super) fn content(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let supported = app.server_view.detail.as_ref().and_then(|(_, d)| d.content);
    let Some(kind) = supported else {
        ui.label(
            RichText::new(tr!("Ce serveur est vanilla : choisis Fabric, Forge, NeoForge (mods), Paper (plugins) ou Hytale pour ajouter du contenu.", "This server is vanilla: choose Fabric, Forge, NeoForge (mods), Paper (plugins) or Hytale to add content."))
                .color(theme::MUTED),
        );
        return;
    };
    let label = match kind {
        mcsm_core::model::ContentKind::Mods => "mods",
        mcsm_core::model::ContentKind::Plugins => "plugins",
    };
    if !fresh(app.server_view.content.as_ref(), 2) {
        app.server_view.content = Some((
            Instant::now(),
            app.target.content(&s.id.0).unwrap_or_default(),
        ));
    }
    app.server_view.results.poll();
    ui.columns(2, |cols| {
        let [left, right] = cols else { return };
        installed(app, left, s, label);
        if s.flavor.game() == Game::Hytale {
            hytale_mods_help(right);
        } else {
            search(app, right, s, label);
        }
    });
}

fn installed(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, label: &str) {
    let items = app
        .server_view
        .content
        .as_ref()
        .map(|(_, i)| i.clone())
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(trf!(
                "{} {label} installés",
                "{} {label} installed",
                items.len()
            ))
            .strong()
            .color(theme::ACCENT),
        );
        if !app.target.is_remote() && ui.small_button(tr!("Ouvrir", "Open")).clicked() {
            open_folder(&s.dir.join(label));
        }
        hytale::add_files_button(app, ui, s);
    });
    let can_edit = app.can("set_content_enabled");
    ui.add_enabled_ui(can_edit, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("installed")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in &items {
                    ui.horizontal(|ui| {
                        let mut on = item.enabled;
                        if ui
                            .checkbox(&mut on, "")
                            .on_hover_text(tr!("Activer / désactiver", "Enable / disable"))
                            .changed()
                        {
                            let r = app.target.set_content_enabled(&s.id.0, &item.file, on);
                            app.server_view.content = None;
                            app.report(
                                if on {
                                    tr!("Activé", "Enabled")
                                } else {
                                    tr!("Désactivé", "Disabled")
                                },
                                r,
                            );
                        }
                        let text = RichText::new(&item.file).monospace();
                        ui.label(if item.enabled {
                            text
                        } else {
                            text.color(theme::MUTED).strikethrough()
                        });
                        ui.label(
                            RichText::new(human_bytes(item.size_bytes))
                                .small()
                                .color(theme::MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button("🗑")
                                .on_hover_text(tr!("Supprimer", "Delete"))
                                .clicked()
                            {
                                let r = app.target.remove_content(&s.id.0, &item.file);
                                app.server_view.content = None;
                                app.report(tr!("Supprimé", "Deleted"), r);
                            }
                        });
                    });
                }
                if s.state.is_alive() {
                    ui.label(
                        RichText::new(tr!(
                            "Redémarre le serveur pour appliquer les changements.",
                            "Restart the server to apply the changes."
                        ))
                        .small()
                        .color(theme::WARN),
                    );
                }
            });
    });
}

fn hytale_mods_help(ui: &mut egui::Ui) {
    ui.label(
        RichText::new(tr!("Mods Hytale", "Hytale mods"))
            .strong()
            .color(theme::ACCENT),
    );
    ui.label(tr!(
        "Modrinth ne distribue pas de mods Hytale. Télécharge-les (.zip ou .jar) depuis \
CurseForge puis ajoute-les avec « Ajouter un fichier… » — ça marche aussi à distance.",
        "Modrinth does not distribute Hytale mods. Download them (.zip or .jar) from \
CurseForge then add them with “Add a file…” — this works remotely too."
    ));
    ui.hyperlink_to(
        tr!("Mods Hytale sur CurseForge", "Hytale mods on CurseForge"),
        "https://www.curseforge.com/hytale",
    );
}

fn search(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, label: &str) {
    let can_install = app.can("install_content");
    ui.label(
        RichText::new(trf!(
            "Ajouter des {label} depuis Modrinth",
            "Add {label} from Modrinth"
        ))
        .strong()
        .color(theme::ACCENT),
    );
    let mut go = false;
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut app.server_view.query)
                .hint_text(tr!(
                    "ex. lithium, sodium, chunky, luckperms…",
                    "e.g. lithium, sodium, chunky, luckperms…"
                ))
                .desired_width(ui.available_width() - 90.0),
        );
        go = (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button(tr!("Chercher", "Search")).clicked();
    });
    if go {
        let target = app.target.clone();
        let id = s.id.0.clone();
        let query = app.server_view.query.clone();
        app.server_view.results = Remote::load(ui.ctx(), move || {
            target
                .search_content(&id, &query)
                .map_err(|e| e.to_string())
        });
    }
    egui::ScrollArea::vertical()
        .id_salt("results")
        .auto_shrink([false, false])
        .show(ui, |ui| match &app.server_view.results {
            Remote::Idle => {
                ui.label(
                    RichText::new(trf!(
                        "Résultats filtrés pour {} {}.",
                        "Results filtered for {} {}.",
                        s.flavor,
                        s.mc_version
                    ))
                    .color(theme::MUTED),
                );
            }
            Remote::Loading(_) => {
                ui.spinner();
            }
            Remote::Failed(e) => {
                ui.label(RichText::new(e).color(theme::ERR));
            }
            Remote::Ready(hits) if hits.is_empty() => {
                ui.label(
                    RichText::new(tr!("Aucun résultat compatible.", "No compatible result."))
                        .color(theme::MUTED),
                );
            }
            Remote::Ready(hits) => {
                let hits = hits.clone();
                for hit in &hits {
                    hit_card(app, ui, s, hit, can_install);
                }
            }
        });
}

/// Un résultat Modrinth, avec son bouton « Installer ».
fn hit_card(
    app: &mut App,
    ui: &mut egui::Ui,
    s: &ServerSummary,
    hit: &mcsm_core::modrinth::Hit,
    can_install: bool,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(&hit.title).strong());
            ui.label(
                RichText::new(trf!("par {}", "by {}", hit.author))
                    .small()
                    .color(theme::MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(can_install, theme::primary(tr!("Installer", "Install")))
                    .clicked()
                {
                    let id = s.id.0.clone();
                    let project = hit.project_id.clone();
                    app.target.spawn(Request::InstallContent {
                        server: id,
                        project,
                    });
                    app.server_view.content = None;
                }
            });
        });
        ui.label(RichText::new(&hit.description).small());
        ui.label(
            RichText::new(trf!(
                "⬇ {}  ·  côté serveur : {}",
                "⬇ {}  ·  server side: {}",
                hit.downloads,
                hit.server_side
            ))
            .small()
            .color(theme::MUTED),
        );
    });
}
