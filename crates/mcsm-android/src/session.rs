//! Session sur un hôte : liste des serveurs, tâches de fond, page d'un serveur.

use mcsm_core::{tr, trf};
use std::time::Duration;

use egui::RichText;
use mcsm_core::control::Request;
use mcsm_core::manager::{JobInfo, JobStatus};
use mcsm_core::model::ServerSummary;
use mcsm_core::remote::{Profile, Role, Session as HostSession};

use crate::app::{Nav, Toasts};
use crate::host::{Action, Host, HostError, Ops};
use crate::server::{self, ServerView};
use crate::task::Live;
use crate::theme;

/// Connexion ouverte sur un hôte.
pub struct Session {
    host: Host,
    grant: Live<HostSession, HostError>,
    servers: Live<Vec<ServerSummary>>,
    jobs: Live<Vec<JobInfo>>,
    actions: Vec<Action>,
    open: Option<ServerView>,
}

impl Session {
    pub fn new(profile: Profile) -> Self {
        Self {
            host: Host::new(profile),
            // Le rôle est relu régulièrement : l'hôte peut le changer à tout moment.
            grant: Live::every(Duration::from_secs(30)),
            servers: Live::every(Duration::from_secs(3)),
            jobs: Live::every(Duration::from_secs(3)),
            actions: Vec::new(),
            open: None,
        }
    }

    /// Rôle connu, sauf si l'hôte a refusé le code depuis.
    fn role(&self) -> Option<Role> {
        self.grant
            .value()
            .filter(|_| self.rejection().is_none())
            .map(|g| g.grant.role)
    }

    /// Motif du refus si le code a été révoqué.
    fn rejection(&self) -> Option<&str> {
        match self.grant.error() {
            Some(HostError::Rejected(msg)) => Some(msg),
            Some(HostError::Failed(_)) | None => None,
        }
    }

    fn tick(&mut self, ctx: &egui::Context, toasts: &mut Toasts) {
        let host = self.host.clone();
        self.grant.tick(ctx, move || host.session());
        let host = self.host.clone();
        self.servers
            .tick(ctx, move || host.call(&Request::ListServers));
        let host = self.host.clone();
        self.jobs.tick(ctx, move || host.call(&Request::ListJobs));
        let finished: Vec<_> = self.actions.iter_mut().filter_map(Action::take).collect();
        self.actions.retain(Action::is_running);
        for done in finished {
            match done.result {
                Ok(msg) => toasts.info(msg),
                Err(e) => toasts.error(e),
            }
            self.servers.invalidate();
            self.jobs.invalidate();
            if let Some(view) = self.open.as_mut() {
                view.refresh(done.refresh);
            }
        }
    }
}

pub fn show(s: &mut Session, ui: &mut egui::Ui, toasts: &mut Toasts, back: bool) -> Nav {
    let ctx = ui.ctx().clone();
    s.tick(&ctx, toasts);
    // Retour : referme d'abord le menu des sections s'il est ouvert.
    if back && egui::Popup::is_any_open(&ctx) {
        egui::Popup::close_all(&ctx);
    } else if back {
        if s.open.take().is_none() {
            return Nav::Back;
        }
        s.servers.invalidate();
    }
    if let Some(reason) = s.rejection() {
        return rejected(ui, s.host.name(), reason);
    }
    let mut nav = Nav::Stay;
    egui::Panel::top("session_top")
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .inner_margin(egui::Margin::symmetric(10, 8)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let label = if s.open.is_some() {
                    tr!("‹ Serveurs", "‹ Servers")
                } else {
                    tr!("‹ Hôtes", "‹ Hosts")
                };
                if ui.add(theme::button(label)).clicked() {
                    if s.open.take().is_none() {
                        nav = Nav::Back;
                    }
                    s.servers.invalidate();
                }
                ui.label(RichText::new(s.host.name()).strong().size(18.0));
                match s.role() {
                    Some(role) => {
                        theme::badge(ui, role.label(), theme::role_color(role));
                    }
                    None if s.grant.error().is_some() || s.servers.error().is_some() => {
                        theme::badge(ui, tr!("hors ligne", "offline"), theme::ERR);
                    }
                    None => {
                        ui.spinner();
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(lang) = theme::language_button(ui) {
                        nav = Nav::Language(lang);
                    }
                });
            });
            jobs_bar(ui, s);
        });
    let role = s.role();
    let features = s.grant.value().map_or(&[][..], |g| g.features.as_slice());
    let mut ops = Ops {
        ctx: &ctx,
        host: &s.host,
        role,
        features,
        actions: &mut s.actions,
    };
    if let Some(view) = s.open.as_mut() {
        let summary = s
            .servers
            .value()
            .and_then(|list| list.iter().find(|x| x.id.0 == view.id()))
            .cloned();
        server::show(view, ui, &mut ops, summary.as_ref());
    } else {
        let error = s
            .grant
            .error()
            .map(ToString::to_string)
            .or_else(|| s.servers.error().cloned());
        let error = error.as_deref();
        if let Some(id) = server_list(ui, s.servers.value(), error, s.host.address()) {
            s.open = Some(ServerView::new(id));
        }
    }
    nav
}

/// Le code de ce téléphone a été révoqué : on propose de l'oublier.
fn rejected(ui: &mut egui::Ui, name: &str, reason: &str) -> Nav {
    let mut nav = Nav::Stay;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(14)),
        )
        .show(ui, |ui| {
            theme::error_card(
                ui,
                &trf!("{name} a refusé l'accès", "{name} refused access"),
                reason,
            );
            ui.label(tr!(
                "Le code de ce téléphone a été révoqué (ou l'hôte a été réinitialisé). \
                 Oublie cet hôte, puis appaire-le de nouveau avec un nouveau code.",
                "This phone's code was revoked (or the host was reset). \
                 Forget this host, then pair it again with a new code."
            ));
            ui.horizontal(|ui| {
                if ui
                    .add(theme::danger(tr!("Oublier cet hôte", "Forget this host")))
                    .clicked()
                {
                    nav = Nav::Forget(name.to_owned());
                }
                if ui.add(theme::button(tr!("‹ Hôtes", "‹ Hosts"))).clicked() {
                    nav = Nav::Back;
                }
            });
        });
    nav
}

fn jobs_bar(ui: &mut egui::Ui, s: &Session) {
    let running: Vec<(&str, &str)> = s
        .jobs
        .value()
        .into_iter()
        .flatten()
        .filter_map(|j| match &j.status {
            JobStatus::Running { step } => Some((j.title.as_str(), step.as_str())),
            JobStatus::Done { .. } | JobStatus::Failed { .. } => None,
        })
        .collect();
    for (title, step) in running {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(title).small().strong());
        });
        // Le téléchargeur Hytale peut demander une autorisation : lien officiel uniquement.
        // Lien réservé aux codes Admin (il lie un compte Hytale au téléchargeur de l'hôte).
        let admin = s.role().is_some_and(|r| r.allows_op("update_hytale"));
        match mcsm_core::hytale::device_url(step).filter(|_| admin) {
            Some(url) => {
                ui.label(theme::muted(tr!(
                    "Autorisation Hytale requise pour le téléchargement :",
                    "Hytale authorization required for the download:"
                )));
                crate::hytale::device_link(ui, url);
            }
            None => {
                ui.label(theme::muted(step));
            }
        }
    }
}

/// Liste des serveurs. Renvoie l'identifiant du serveur touché.
fn server_list(
    ui: &mut egui::Ui,
    servers: Option<&Vec<ServerSummary>>,
    error: Option<&str>,
    address: &str,
) -> Option<String> {
    let mut opened = None;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(12)),
        )
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(e) = error {
                        theme::error_card(
                            ui,
                            &trf!("{address} injoignable", "{address} unreachable"),
                            e,
                        );
                        ui.add_space(6.0);
                    }
                    let Some(list) = servers else {
                        if error.is_none() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(tr!("Connexion à l'hôte…", "Connecting to the host…"));
                            });
                        }
                        return;
                    };
                    if list.is_empty() {
                        ui.label(tr!(
                            "Aucun serveur sur cet hôte. Crée-en un depuis MCSM sur le PC.",
                            "No server on this host. Create one from MCSM on the PC."
                        ));
                    }
                    // Toutes les cartes sont dessinées, puis on garde celle qui a été touchée.
                    let touched: Vec<String> = list
                        .iter()
                        .filter(|srv| server_card(ui, srv))
                        .map(|srv| srv.id.0.clone())
                        .collect();
                    opened = touched.into_iter().next();
                });
        });
    opened
}

/// Carte d'un serveur ; `true` si elle a été touchée.
fn server_card(ui: &mut egui::Ui, s: &ServerSummary) -> bool {
    let response = theme::card()
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&s.name).strong().size(18.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::badge(ui, s.state.label(), theme::state_color(s.state));
                });
            });
            ui.horizontal_wrapped(|ui| {
                theme::badge(ui, s.flavor.label(), theme::flavor_color(s.flavor));
                theme::badge(ui, &s.mc_version, theme::ACCENT_2);
                let players = match s.players.len() {
                    0 => tr!("aucun joueur", "no player").to_owned(),
                    1 => tr!("1 joueur", "1 player").to_owned(),
                    n => trf!("{n} joueurs", "{n} players"),
                };
                ui.label(theme::muted(players));
            });
        })
        .response;
    ui.add_space(4.0);
    response.interact(egui::Sense::click()).clicked()
}
