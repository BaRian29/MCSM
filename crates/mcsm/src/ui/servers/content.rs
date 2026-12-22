//! Onglet Mods / Plugins.

use mcsm_core::{tr, trf};
use std::time::Duration;

use eframe::egui::{self, RichText};
use mcsm_core::control::Request;
use mcsm_core::http::human_bytes;
use mcsm_core::manager::ServerDetail;
use mcsm_core::model::{ContentKind, Game, ServerSummary};

use super::Refresh;
use crate::target::Target;
use crate::ui::hytale;
use crate::ui::open_folder;
use crate::ui::{App, Remote, theme};

fn content_kind(ui: &mut egui::Ui, detail: &Refresh<ServerDetail>) -> Option<ContentKind> {
    let Some(value) = &detail.value else {
        if detail.is_loading() {
            ui.spinner();
        } else {
            ui.label(tr!(
                "Détails du serveur indisponibles.",
                "Server details unavailable."
            ));
        }
        return None;
    };
    if value.content.is_none() {
        ui.label(
            RichText::new(tr!("Pour ajouter du contenu, choisis Fabric, Forge, NeoForge (mods), Paper (plugins), Hytale ou Horizon.", "To add content, choose Fabric, Forge, NeoForge (mods), Paper (plugins), Hytale or Horizon."))
                .color(theme::MUTED),
        );
    }
    value.content
}

pub(super) fn content(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let (view, source) = app.server_reads(&s.id);
    let Some(kind) = content_kind(ui, &view.detail) else {
        return;
    };
    let label = kind.dir();
    view.content
        .update(&source, Duration::from_secs(2), Target::content);
    view.results.poll();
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

fn installed_heading(label: &str, count: Option<usize>) -> String {
    count.map_or_else(
        || tr!("Contenu installé", "Installed content").to_owned(),
        |count| trf!("{count} {label} installés", "{count} {label} installed"),
    )
}

fn updates(app: &mut App, ui: &mut egui::Ui, server: &ServerSummary) {
    let admin = app.can("update_content");
    let view = &mut app.server_view;
    let Some(items) = &view.content.value else {
        return;
    };
    let target = app.target.clone();
    let changed = egui::ScrollArea::vertical()
        .id_salt("updates")
        .max_height(ui.available_height() * 0.4)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            view.updates.show(ui, server, items, admin, move |request| {
                target.call_long(request)
            })
        })
        .inner;
    if changed {
        view.content = Refresh::default();
    }
}

fn installed(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, label: &str) {
    let count = app.server_view.content.value.as_ref().map(Vec::len);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(installed_heading(label, count))
                .strong()
                .color(theme::ACCENT),
        );
        if !app.target.is_remote() && ui.small_button(tr!("Ouvrir", "Open")).clicked() {
            open_folder(&s.dir.join(label));
        }
        hytale::add_files_button(app, ui, s);
    });
    if app.supports("mod_updates") && s.flavor.game().speaks_minecraft() {
        updates(app, ui, s);
    }
    let inventory = &app.server_view.content;
    let Some(items) = &inventory.value else {
        if inventory.is_loading() {
            ui.spinner();
        } else {
            ui.label(tr!("Inventaire indisponible.", "Inventory unavailable."));
        }
        return;
    };
    let can_edit = app.can("set_content_enabled");
    // Mod à activer, désactiver ou (`None`) supprimer.
    let mut changes: Vec<(String, Option<bool>)> = Vec::new();
    ui.add_enabled_ui(can_edit, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("installed")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in items {
                    ui.horizontal(|ui| {
                        let mut on = item.enabled;
                        if ui
                            .checkbox(&mut on, "")
                            .on_hover_text(tr!("Activer / désactiver", "Enable / disable"))
                            .changed()
                        {
                            changes.push((item.file.clone(), Some(on)));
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
                                changes.push((item.file.clone(), None));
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
    for (file, enable) in changes {
        let id = s.id.0.clone();
        app.act(
            match enable {
                Some(true) => tr!("Activé", "Enabled"),
                Some(false) => tr!("Désactivé", "Disabled"),
                None => tr!("Supprimé", "Deleted"),
            },
            move |t| {
                enable.map_or_else(
                    || t.remove_content(&id, &file),
                    |on| t.set_content_enabled(&id, &file, on),
                )
            },
            |app, _| app.server_view.content = Refresh::default(),
        );
    }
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
        RichText::new(if s.flavor.game() == Game::Horizon {
            tr!(
                "Ajouter des mods depuis le registre Horizon (relus par l'équipe d'Horizon)",
                "Add mods from the Horizon registry (reviewed by the Horizon team)"
            )
            .to_owned()
        } else {
            trf!(
                "Ajouter des {label} depuis Modrinth",
                "Add {label} from Modrinth"
            )
        })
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
    let mut install = None;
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
                for hit in hits {
                    if hit_card(ui, hit, can_install) {
                        install = Some(hit.project_id.clone());
                    }
                }
            }
        });
    if let Some(project) = install {
        app.spawn_job(Request::InstallContent {
            server: s.id.0.clone(),
            project,
        });
        app.server_view.content = Refresh::default();
    }
}

/// Un résultat Modrinth. Renvoie `true` si « Installer » a été sélectionné.
fn hit_card(ui: &mut egui::Ui, hit: &mcsm_core::modrinth::Hit, can_install: bool) -> bool {
    let mut install = false;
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
                install = ui
                    .add_enabled(can_install, theme::primary(tr!("Installer", "Install")))
                    .clicked();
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
    install
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_count_is_only_shown_after_a_snapshot_arrives() {
        assert!(!installed_heading("mods", None).contains('0'));
        assert_eq!(
            installed_heading("mods", Some(0)),
            tr!("0 mods installés", "0 mods installed"),
        );
    }

    #[test]
    fn missing_server_details_do_not_identify_a_vanilla_server() {
        let frame = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            assert!(content_kind(ui, &Refresh::default()).is_none());
        });
        let shows_vanilla = frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("vanilla"))
        });
        let unavailable = tr!(
            "Détails du serveur indisponibles.",
            "Server details unavailable."
        );
        let shows_unavailable = frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == unavailable)
        });
        frame.drop_without_applying_deltas();
        assert!(
            !shows_vanilla,
            "type de serveur affiché sans réponse de l'hôte"
        );
        assert!(shows_unavailable, "état de lecture manquant");
    }
}
