//! Catalogues de versions et de modpacks consultés par le PC hôte.

use egui::RichText;
use mcsm_core::control::Request;
use mcsm_core::install;
use mcsm_core::model::FlavorKind;
use mcsm_core::modrinth::Hit;
use mcsm_core::{tr, trf};
use serde::de::DeserializeOwned;

use super::{Minecraft, Modpack};
use crate::host::Host;
use crate::task::Live;
use crate::theme;

pub(super) fn optional_version(version: &str) -> Option<&str> {
    let version = version.trim();
    (!version.is_empty()).then_some(version)
}

impl Modpack {
    pub(super) fn selection(&self) -> Option<&Hit> {
        self.results.as_ref()?.value()?.get(self.selected?)
    }

    /// La sélection reste liée à la recherche qui a produit le résultat.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, host: &Host) -> bool {
        ui.heading(tr!("Modpack Modrinth", "Modrinth modpack"));
        let query = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(tr!("Nom du modpack", "Modpack name"))
                .desired_width(f32::INFINITY),
        );
        let version = ui.add(
            egui::TextEdit::singleline(&mut self.version)
                .hint_text(tr!(
                    "Version Minecraft (facultative)",
                    "Minecraft version (optional)"
                ))
                .char_limit(64)
                .desired_width(f32::INFINITY),
        );
        if query.changed() || version.changed() {
            self.results = None;
            self.selected = None;
        }
        let valid =
            optional_version(&self.version).is_none_or(|v| install::check_version(v).is_ok());
        if !valid {
            ui.label(
                RichText::new(tr!(
                    "Version Minecraft invalide.",
                    "Invalid Minecraft version."
                ))
                .color(theme::ERR),
            );
        }
        let ready = valid && !self.results.as_ref().is_some_and(Live::is_loading);
        let search = ui.add_enabled(ready, theme::primary(tr!("Rechercher", "Search")));
        let enter = (query.lost_focus() || version.lost_focus())
            && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ready && (search.clicked() || enter) {
            self.results = Some(Live::once());
            self.selected = None;
        }
        let Some(results) = &mut self.results else {
            return false;
        };
        let Some(hits) = catalog(ui, host, results, || Request::SearchModpacks {
            query: self.query.trim().to_owned(),
            mc_version: optional_version(&self.version).map(str::to_owned),
        }) else {
            return false;
        };
        if hits.is_empty() {
            ui.label(theme::muted(tr!(
                "Aucun modpack compatible.",
                "No compatible modpacks."
            )));
        }
        for (index, hit) in hits.iter().enumerate() {
            ui.separator();
            ui.label(RichText::new(&hit.title).strong());
            ui.label(theme::muted(&hit.description));
            ui.label(theme::muted(trf!(
                "{} · {} téléchargements",
                "{} · {} downloads",
                hit.author,
                hit.downloads
            )));
            if ui.add(theme::button(tr!("Choisir", "Select"))).clicked() {
                self.selected = Some(index);
                return true;
            }
        }
        false
    }
}

impl Minecraft {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, host: &Host) -> bool {
        ui.heading("Minecraft");
        let mut flavor = self.flavor;
        ui.horizontal_wrapped(|ui| {
            for kind in FlavorKind::MINECRAFT {
                ui.selectable_value(&mut flavor, kind, kind.label());
            }
        });
        let mut snapshots = self.snapshots && flavor == self.flavor;
        if matches!(flavor, FlavorKind::Vanilla | FlavorKind::Fabric) {
            ui.checkbox(
                &mut snapshots,
                tr!("Inclure les snapshots", "Include snapshots"),
            );
        }
        if (flavor, snapshots) != (self.flavor, self.snapshots) {
            // Un résultat en vol n'appartient plus à la sélection courante.
            *self = Self {
                flavor,
                snapshots,
                ..Self::default()
            };
        }
        ui.label(tr!("Version Minecraft", "Minecraft version"));
        let Some(versions) = catalog(ui, host, &mut self.versions, || Request::ListVersions {
            flavor,
            snapshots,
            mc_version: None,
        }) else {
            return false;
        };
        let Some(first) = versions.first() else {
            ui.label(theme::muted(tr!(
                "Aucune version disponible.",
                "No versions available."
            )));
            return false;
        };
        if self.version.is_empty() {
            self.version.clone_from(first);
        }
        egui::ComboBox::from_id_salt("game_version")
            .width(ui.available_width())
            .selected_text(&self.version)
            .show_ui(ui, |ui| {
                for version in versions {
                    if ui
                        .selectable_label(&self.version == version, version)
                        .clicked()
                        && &self.version != version
                    {
                        self.version.clone_from(version);
                        self.loader = None;
                        self.loaders = Live::once();
                    }
                }
            });
        if matches!(
            flavor,
            FlavorKind::Fabric | FlavorKind::Forge | FlavorKind::NeoForge
        ) {
            self.loader_picker(ui, host);
        }
        install::check_version(&self.version).is_ok()
    }

    fn loader_picker(&mut self, ui: &mut egui::Ui, host: &Host) {
        ui.label(tr!("Chargeur", "Loader"));
        let recommended = tr!("Recommandé", "Recommended");
        let Some(loaders) = catalog(ui, host, &mut self.loaders, || Request::ListVersions {
            flavor: self.flavor,
            mc_version: Some(self.version.clone()),
            snapshots: false,
        }) else {
            ui.label(theme::muted(tr!(
                "Par défaut, l'hôte choisit le chargeur recommandé.",
                "The host chooses the recommended loader by default."
            )));
            return;
        };
        egui::ComboBox::from_id_salt("loader")
            .width(ui.available_width())
            .selected_text(self.loader.as_deref().unwrap_or(recommended))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.loader, None, recommended);
                for version in &loaders.loader_versions {
                    if ui
                        .selectable_label(self.loader.as_ref() == Some(version), version)
                        .clicked()
                    {
                        self.loader = Some(version.clone());
                    }
                }
            });
    }
}

fn catalog<'a, T: DeserializeOwned + Send + 'static>(
    ui: &mut egui::Ui,
    host: &Host,
    data: &'a mut Live<T>,
    request: impl FnOnce() -> Request,
) -> Option<&'a T> {
    data.tick_lazy(ui.ctx(), || host.catalog(request));
    if data.is_loading() || (data.value().is_none() && data.error().is_none()) {
        ui.spinner();
    } else if let Some(error) = data.error() {
        ui.label(RichText::new(error).color(theme::ERR));
        if ui.add(theme::button(tr!("Réessayer", "Retry"))).clicked() {
            data.invalidate();
        }
    }
    data.value()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::frame;
    use mcsm_core::remote::Profile;
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    #[test]
    fn slow_catalog_only_builds_the_first_and_latest_request() {
        // Réserver la connexion sans répondre au premier échange TLS.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = Host::new(Profile {
            name: "test".into(),
            address: listener.local_addr().unwrap().to_string(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        });
        let ctx = egui::Context::default();
        let requests = RefCell::new(Vec::new());
        let render = |data: &mut Live<Vec<String>>, flavor| {
            frame(&ctx, Vec::new(), |ui| {
                catalog(ui, &host, data, || {
                    requests.borrow_mut().push(flavor);
                    Request::ListVersions {
                        flavor,
                        snapshots: false,
                        mc_version: None,
                    }
                });
            });
        };
        let mut first = Live::once();
        render(&mut first, FlavorKind::Fabric);
        render(&mut first, FlavorKind::Fabric);
        drop(first);
        // La préférence change avant que l'hôte ne réponde.
        render(&mut Live::once(), FlavorKind::Paper);
        let mut latest = Live::once();
        render(&mut latest, FlavorKind::Forge);
        assert_eq!(*requests.borrow(), [FlavorKind::Fabric]);
        // La consultation des tâches doit pouvoir se connecter pendant ce temps.
        listener.set_nonblocking(true).unwrap();
        let accept = || {
            let start = Instant::now();
            loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(start.elapsed() < Duration::from_secs(5));
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        };
        let blocked = accept();
        let session = host.clone();
        let jobs = std::thread::spawn(move || {
            session.call::<Vec<mcsm_core::manager::JobInfo>>(&Request::ListJobs)
        });
        let separate = accept();
        drop((listener, blocked, separate));
        assert!(jobs.join().unwrap().is_err());
        let start = Instant::now();
        while latest.error().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
            render(&mut latest, FlavorKind::Forge);
        }
        render(&mut latest, FlavorKind::Forge);
        assert_eq!(*requests.borrow(), [FlavorKind::Fabric, FlavorKind::Forge]);
    }
}
