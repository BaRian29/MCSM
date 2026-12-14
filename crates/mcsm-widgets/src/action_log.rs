//! Journal des actions, commun au bureau et au téléphone : qui a fait quoi, d'où et quand.

use egui::{RichText, Ui};
use mcsm_core::audit::{self, Entry};
use mcsm_core::control::Request;
use mcsm_core::{tr, trf};
use serde_json::Value;

use crate::Task;

/// Entrées demandées par page.
const PAGE: usize = 100;

/// Origines proposées dans le filtre.
const ORIGINS: [&str; 5] = ["local", "cli", "claude", "schedule", "remote"];

fn origin_label(kind: &str) -> &'static str {
    match kind {
        "local" => tr!("Ce PC", "This PC"),
        "cli" => tr!("Ligne de commande", "Command line"),
        "claude" => "Claude",
        "schedule" => tr!("Planning", "Schedule"),
        _ => tr!("Accès distants", "Remote access"),
    }
}

/// Page reçue : `true` si elle s'ajoute aux précédentes (« Afficher plus »).
type Page = (bool, Vec<Entry>);

#[derive(Default)]
pub struct ActionLog {
    /// Hôte affiché : en changer repart de zéro.
    host: String,
    server: Option<String>,
    origin: Option<&'static str>,
    entries: Vec<Entry>,
    /// Plus rien à charger après la dernière page.
    complete: bool,
    loaded: bool,
    error: Option<String>,
    task: Task<Page>,
}

impl ActionLog {
    /// `servers` : (identifiant, nom) des serveurs de l'hôte, pour le filtre et l'affichage.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        host: &str,
        servers: &[(String, String)],
        call: impl Fn(Request) -> mcsm_core::Result<Value> + Send + 'static,
    ) {
        if self.host != host {
            *self = Self {
                host: host.to_owned(),
                ..Self::default()
            };
        }
        if let Some(result) = self.task.take() {
            self.complete(result);
        }
        let changed = self.filters(ui, servers);
        // Premier affichage ou filtre changé : charger la première page.
        let first = !self.loaded && !self.task.is_running() && self.error.is_none();
        let mut load = (changed || first).then_some(false);
        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        if self.loaded && self.entries.is_empty() {
            ui.label(tr!("Aucune action notée.", "No action logged."));
        }
        egui::ScrollArea::vertical()
            .id_salt("action_log")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for entry in &self.entries {
                    show_entry(ui, entry, servers);
                    ui.separator();
                }
                if self.task.is_running() {
                    ui.spinner();
                } else if self.loaded
                    && !self.complete
                    && ui.button(tr!("Afficher plus", "Show more")).clicked()
                {
                    load = Some(true);
                }
            });
        if let Some(append) = load {
            self.load(ui.ctx(), append, call);
        }
    }

    /// Filtres et bouton « Actualiser ». `true` si la liste est à recharger.
    fn filters(&mut self, ui: &mut Ui, servers: &[(String, String)]) -> bool {
        let mut reload = false;
        ui.horizontal_wrapped(|ui| {
            let name = |id: &str| {
                servers
                    .iter()
                    .find(|(i, _)| i == id)
                    .map_or_else(|| id.to_owned(), |(_, n)| n.clone())
            };
            let current = self
                .server
                .as_deref()
                .map_or_else(|| tr!("Tous les serveurs", "All servers").to_owned(), name);
            egui::ComboBox::from_id_salt("action_log_server")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    reload |= ui
                        .selectable_value(
                            &mut self.server,
                            None,
                            tr!("Tous les serveurs", "All servers"),
                        )
                        .changed();
                    for (id, label) in servers {
                        reload |= ui
                            .selectable_value(&mut self.server, Some(id.clone()), label)
                            .changed();
                    }
                });
            let current = self
                .origin
                .map_or_else(|| tr!("Toutes les origines", "All origins"), origin_label);
            egui::ComboBox::from_id_salt("action_log_origin")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    reload |= ui
                        .selectable_value(
                            &mut self.origin,
                            None,
                            tr!("Toutes les origines", "All origins"),
                        )
                        .changed();
                    for kind in ORIGINS {
                        reload |= ui
                            .selectable_value(&mut self.origin, Some(kind), origin_label(kind))
                            .changed();
                    }
                });
            if ui
                .add_enabled(
                    !self.task.is_running(),
                    egui::Button::new(tr!("⟳ Actualiser", "⟳ Refresh")),
                )
                .clicked()
            {
                reload = true;
            }
        });
        reload
    }

    fn load(
        &mut self,
        ctx: &egui::Context,
        append: bool,
        call: impl Fn(Request) -> mcsm_core::Result<Value> + Send + 'static,
    ) {
        self.error = None;
        let req = Request::ActionLog {
            server: self.server.clone(),
            origin: self.origin.map(str::to_owned),
            since: None,
            offset: if append { self.entries.len() } else { 0 },
            limit: Some(PAGE),
        };
        self.task = Task::spawn(ctx, move || {
            let value = call(req).map_err(|e| e.to_string())?;
            let entries: Vec<Entry> = serde_json::from_value(value).map_err(|e| e.to_string())?;
            Ok((append, entries))
        });
    }

    fn complete(&mut self, result: Result<Page, String>) {
        match result {
            Ok((append, page)) => {
                self.complete = page.len() < PAGE;
                if append {
                    self.entries.extend(page);
                } else {
                    self.entries = page;
                }
                self.loaded = true;
            }
            Err(e) => {
                self.loaded = true;
                self.error = Some(e);
            }
        }
    }
}

/// Une entrée sur deux lignes, lisible aussi sur un téléphone.
fn show_entry(ui: &mut Ui, entry: &Entry, servers: &[(String, String)]) {
    let weak = ui.visuals().weak_text_color();
    ui.label(
        RichText::new(format!(
            "{}  ·  {}",
            mcsm_core::players::local_time(entry.at),
            entry.origin.label()
        ))
        .small()
        .color(weak),
    );
    let server = entry.server.as_deref().map(|id| {
        servers
            .iter()
            .find(|(i, _)| i == id)
            .map_or(id, |(_, name)| name.as_str())
    });
    let mut text = audit::op_label(&entry.op);
    if let Some(server) = server {
        text.push_str(" — ");
        text.push_str(server);
    }
    ui.horizontal_wrapped(|ui| {
        ui.strong(text);
        if !entry.detail.is_empty() {
            ui.label(RichText::new(&entry.detail).small());
        }
    });
    if let Some(error) = &entry.error {
        ui.colored_label(
            ui.visuals().error_fg_color,
            trf!(
                "✖ refusé ou échoué : {error}",
                "✖ refused or failed: {error}"
            ),
        );
    }
}
