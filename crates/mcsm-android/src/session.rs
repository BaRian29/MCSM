//! Session sur un hôte : liste des serveurs, tâches de fond, page d'un serveur.

use mcsm_core::{tr, trf};
use std::time::Duration;

use egui::RichText;
use mcsm_core::control::Request;
use mcsm_core::manager::{JobInfo, JobStatus};
use mcsm_core::model::ServerSummary;
use mcsm_core::remote::{Profile, Role, Session as HostSession};

use crate::app::{Nav, Toasts};
use crate::create::Wizard;
use crate::host::{Action, Host, HostError, Ops, Refresh};
use crate::server::{self, ServerView};
use crate::task::Live;
use crate::theme;

enum Page {
    Servers,
    Server(Box<ServerView>),
    Create,
    /// Journal des actions de l'hôte (codes Admin).
    Journal(Box<mcsm_widgets::ActionLog>),
}

/// Garder seulement le brouillon et le résultat en attente pendant la visite
/// d'un autre hôte, sans conserver la session ni ses droits en cache.
pub struct Installation {
    form: Box<Wizard>,
    action: Action,
}

/// Connexion ouverte sur un hôte.
pub struct Session {
    host: Host,
    grant: Live<HostSession, HostError>,
    servers: Live<Vec<ServerSummary>>,
    jobs: Live<Vec<JobInfo>>,
    actions: Vec<Action>,
    form: Option<Box<Wizard>>,
    page: Page,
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
            form: None,
            page: Page::Servers,
        }
    }

    pub fn suspend_installation(&mut self) -> Option<(String, Installation)> {
        let index = self
            .actions
            .iter()
            .position(|a| a.refresh == Refresh::Servers)?;
        let form = self.form.take()?;
        let action = self.actions.swap_remove(index);
        Some((self.host.name().to_owned(), Installation { form, action }))
    }

    pub fn resume_installation(&mut self, pending: Installation) {
        self.form = Some(pending.form);
        self.actions.push(pending.action);
    }

    fn creating(&self) -> bool {
        self.actions.iter().any(|a| a.refresh == Refresh::Servers)
    }

    fn back(&mut self) -> Nav {
        if matches!(self.page, Page::Servers) {
            return Nav::Back;
        }
        // Retour ne change les étapes que si l'assistant est visible.
        if matches!(self.page, Page::Create)
            && !self.creating()
            && self
                .role()
                .is_some_and(|role| role.allows_op("create_server"))
        {
            if self.form.as_deref_mut().is_some_and(Wizard::back) {
                return Nav::Stay;
            }
            self.form = None;
        }
        self.page = Page::Servers;
        self.servers.invalidate();
        Nav::Stay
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
            if done.refresh == Refresh::Removed && done.result.is_ok() {
                self.page = Page::Servers;
            }
            if done.refresh == Refresh::Servers {
                if done.result.is_ok() {
                    self.form = None;
                    if matches!(self.page, Page::Create) {
                        self.page = Page::Servers;
                    }
                } else if matches!(self.page, Page::Servers) {
                    self.page = Page::Create;
                }
            }
            match done.result {
                Ok(msg) => toasts.info(msg),
                Err(e) => toasts.error(e),
            }
            self.servers.invalidate();
            self.jobs.invalidate();
            if let Page::Server(view) = &mut self.page {
                view.refresh(done.refresh);
            }
        }
    }
}

pub fn show(
    s: &mut Session,
    ui: &mut egui::Ui,
    toasts: &mut Toasts,
    back: bool,
    received: &mut Option<crate::pack::PackFile>,
) -> Nav {
    let ctx = ui.ctx().clone();
    s.tick(&ctx, toasts);
    // Retour : referme d'abord le menu des sections s'il est ouvert.
    if back && egui::Popup::is_any_open(&ctx) {
        egui::Popup::close_all(&ctx);
    } else if back && matches!(s.back(), Nav::Back) {
        return Nav::Back;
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
                let label = match s.page {
                    Page::Servers => tr!("‹ Hôtes", "‹ Hosts"),
                    Page::Server(_) | Page::Journal(_) => tr!("‹ Serveurs", "‹ Servers"),
                    Page::Create => tr!("‹ Retour", "‹ Back"),
                };
                if ui.add(theme::button(label)).clicked() {
                    nav = s.back();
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
    show_page(s, ui, &ctx, received);
    nav
}

fn show_page(
    s: &mut Session,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    received: &mut Option<crate::pack::PackFile>,
) {
    let role = s.role();
    let creating = s.creating();
    let features = s.grant.value().map_or(&[][..], |g| g.features.as_slice());
    let journal = role.is_some_and(|r| r.allows_op("action_log"))
        && features.iter().any(|f| f == "action_log");
    let mut ops = Ops {
        ctx,
        host: &s.host,
        role,
        features,
        actions: &mut s.actions,
    };
    if matches!(s.page, Page::Create) && !ops.can("create_server") {
        // À la réouverture, l'échec de l'installation peut arriver avant le rôle.
        // Garder le brouillon masqué pendant la vérification des droits.
        if role.is_none() {
            egui::CentralPanel::default().show(ui, |ui| {
                if let Some(error) = s.grant.error() {
                    theme::error_card(ui, s.host.name(), &error.to_string());
                } else {
                    ui.spinner();
                }
            });
            return;
        }
        s.page = Page::Servers;
    }
    match &mut s.page {
        Page::Server(view) => {
            let summary = s
                .servers
                .value()
                .and_then(|list| list.iter().find(|x| x.id.0 == view.id()));
            server::show(view, ui, &mut ops, summary);
        }
        Page::Create if creating => {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.spinner();
                ui.label(tr!(
                    "Installation en cours sur l'hôte. Tu peux revenir à la liste des serveurs.",
                    "Installation in progress on the host. You can return to the server list."
                ));
            });
        }
        Page::Create => {
            let horizon = features.iter().any(|f| f == "horizon");
            if let Some(request) = s.form.get_or_insert_default().show(ui, &s.host, horizon) {
                ops.send(
                    request,
                    tr!("Serveur créé", "Server created"),
                    Refresh::Servers,
                );
                s.jobs.invalidate();
            }
        }
        Page::Journal(log) => {
            let servers: Vec<(String, String)> = s
                .servers
                .value()
                .map(|list| {
                    list.iter()
                        .map(|x| (x.id.0.clone(), x.name.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let link = s.host.link();
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(theme::BG)
                        .inner_margin(egui::Margin::same(12)),
                )
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(tr!("Journal des actions", "Action log"))
                            .strong()
                            .size(18.0),
                    );
                    log.show(ui, s.host.name(), &servers, move |req| {
                        link.call_dedicated(&req)
                    });
                });
        }
        Page::Servers => {
            if received_card(s, ui, role, creating, received) {
                return;
            }
            let error = s
                .grant
                .error()
                .map(ToString::to_string)
                .or_else(|| s.servers.error().cloned());
            s.page = server_list(
                ui,
                s.servers.value().map(Vec::as_slice),
                error.as_deref(),
                s.host.address(),
                role.filter(|_| !creating),
                journal,
            );
        }
    }
}

/// Modpack ouvert avec MCSM : proposé sur la liste des serveurs du PC ouvert.
/// Vrai si l'assistant vient de s'ouvrir avec ce modpack.
fn received_card(
    s: &mut Session,
    ui: &mut egui::Ui,
    role: Option<Role>,
    creating: bool,
    received: &mut Option<crate::pack::PackFile>,
) -> bool {
    let Some(pack) = received.as_ref() else {
        return false;
    };
    let can = role.is_some_and(|r| r.allows_op("create_server"));
    let (mut open, mut dismiss) = (false, false);
    egui::Panel::top("received_pack")
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(10)),
        )
        .show(ui, |ui| {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(trf!(
                        "📦 Modpack reçu : {}",
                        "📦 Modpack received: {}",
                        pack.info.name
                    ))
                    .strong(),
                );
                ui.label(theme::muted(format!(
                    "Minecraft {} · {}",
                    pack.info.mc_version,
                    pack.size_label()
                )));
                ui.horizontal_wrapped(|ui| {
                    if can {
                        open = ui
                            .add_enabled(
                                !creating,
                                theme::primary(tr!(
                                    "Créer un serveur avec ce modpack",
                                    "Create a server with this modpack"
                                )),
                            )
                            .clicked();
                    } else if role.is_some() {
                        ui.label(theme::muted(tr!(
                            "Il faut un code Admin sur ce PC pour créer un serveur.",
                            "Creating a server on this PC needs an Admin code."
                        )));
                    }
                    dismiss = ui.button(tr!("Ignorer", "Dismiss")).clicked();
                });
            });
        });
    if dismiss {
        *received = None;
    } else if open && let Some(pack) = received.take() {
        s.form = Some(Box::new(Wizard::with_pack(pack)));
        s.page = Page::Create;
        return true;
    }
    false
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
        match mcsm_core::hytale::device_url(step) {
            Some(_) if !admin => {
                ui.label(theme::muted(tr!(
                    "Autorisation en attente sur l'hôte",
                    "Waiting for authorization on the host"
                )));
            }
            Some(url) => {
                ui.label(theme::muted(tr!(
                    "Autorisation Hytale requise pour le téléchargement :",
                    "Hytale authorization required for the download:"
                )));
                crate::hytale::device_link(ui, url);
            }
            None => match mcsm_core::horizon::sign_in_prompt(step) {
                // Même règle : connecter un compte Microsoft au lanceur de l'hôte est réservé
                // aux codes Admin.
                Some(_) if !admin => {
                    ui.label(theme::muted(tr!(
                        "Connexion Microsoft en attente sur l'hôte",
                        "Waiting for a Microsoft sign-in on the host"
                    )));
                }
                Some((url, code)) => {
                    ui.label(theme::muted(tr!(
                        "Connecte-toi avec le compte Microsoft qui possède Minecraft: Java Edition :",
                        "Sign in with the Microsoft account that owns Minecraft: Java Edition:"
                    )));
                    crate::horizon::sign_in_link(ui, url, code);
                }
                None => {
                    ui.label(theme::muted(step));
                }
            },
        }
    }
}

/// Liste des serveurs et point d'entrée de l'assistant de création.
fn server_list(
    ui: &mut egui::Ui,
    servers: Option<&[ServerSummary]>,
    error: Option<&str>,
    address: &str,
    role: Option<Role>,
    journal: bool,
) -> Page {
    let mut page = Page::Servers;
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
                    if role.is_some_and(|r| r.allows_op("create_server"))
                        && ui
                            .add_enabled(
                                error.is_none(),
                                theme::primary(tr!("Créer un serveur", "Create a server")),
                            )
                            .clicked()
                    {
                        page = Page::Create;
                    }
                    if journal
                        && ui
                            .add(theme::button(tr!("Journal des actions", "Action log")))
                            .clicked()
                    {
                        page = Page::Journal(Box::default());
                    }
                    if list.is_empty() {
                        ui.label(tr!(
                            "Aucun serveur sur cet hôte.",
                            "No servers on this host."
                        ));
                    }
                    for server in list {
                        if server_card(ui, server) {
                            page = Page::Server(Box::new(ServerView::new(server.id.0.clone())));
                        }
                    }
                });
        });
    page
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_test::{frame, tap};

    fn profile() -> Profile {
        Profile {
            name: "PC".into(),
            address: "127.0.0.1:invalide".into(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        }
    }

    #[test]
    fn cached_device_link_is_never_rendered_for_a_demoted_user() {
        let ctx = egui::Context::default();
        let mut s = Session::new(profile());
        let mut grant = HostSession::local();
        grant.grant.role = Role::Viewer;
        s.grant = Live::loaded(grant);
        s.jobs = Live::loaded(vec![JobInfo {
            id: 1,
            title: "Hytale".into(),
            status: JobStatus::Running {
                step: "https://accounts.hytale.com/device?user_code=ABCD-1234".into(),
            },
        }]);
        let labels = frame(&ctx, vec![], |ui| jobs_bar(ui, &s));
        assert!(labels.iter().any(|(t, _)| t == "Hytale"));
        assert!(!labels.iter().any(|(t, _)| t.contains("ABCD-1234")));
    }

    #[test]
    fn failed_installation_keeps_the_form_for_correction() {
        let (ctx, mut session, mut toasts) = submit_then_fail(false);
        assert_draft_visible(&ctx, &mut session, &mut toasts);
    }

    #[test]
    fn reopening_host_recovers_pending_installation_and_draft() {
        let (ctx, mut session, mut toasts) = submit_then_fail(true);
        session.grant = Live::loaded(HostSession::local());
        assert_draft_visible(&ctx, &mut session, &mut toasts);
    }

    #[test]
    fn back_while_checking_role_leaves_the_hidden_draft_intact() {
        let (ctx, mut session, mut toasts) = submit_then_fail(true);
        let labels = frame(&ctx, vec![], |ui| {
            show(&mut session, ui, &mut toasts, true, &mut None);
        });
        assert!(
            labels.iter().any(|(t, _)| t == tr!("‹ Hôtes", "‹ Hosts")),
            "Retour doit rouvrir la liste des serveurs en un seul appui"
        );
        session.grant = Live::loaded(HostSession::local());
        session.servers = Live::loaded(vec![]);
        tap(&ctx, tr!("Créer un serveur", "Create a server"), |ui| {
            show(&mut session, ui, &mut toasts, false, &mut None);
        });
        assert_draft_visible(&ctx, &mut session, &mut toasts);
    }

    fn submit_then_fail(reopen: bool) -> (egui::Context, Session, Toasts) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut s = Session::new(profile());
        s.grant = Live::loaded(HostSession::local());
        s.servers = Live::loaded(Vec::new());
        s.jobs = Live::loaded(Vec::new());
        let mut toasts = Toasts::default();
        let mut render = |ui: &mut egui::Ui| {
            show(&mut s, ui, &mut toasts, false, &mut None);
        };
        for label in [
            tr!("Créer un serveur", "Create a server"),
            "Hytale",
            tr!("Suivant", "Next"),
            tr!("Mon serveur", "My server"),
        ] {
            tap(&ctx, label, &mut render);
        }
        frame(&ctx, vec![egui::Event::Text("Essai".into())], &mut render);
        tap(&ctx, tr!("Créer le serveur", "Create server"), &mut render);
        assert_eq!(s.actions.len(), 1);
        if reopen {
            assert!(matches!(s.back(), Nav::Stay));
            assert!(matches!(s.back(), Nav::Back));
            s = *crate::app::App::reopen(s, profile()).unwrap();
            assert!(s.creating(), "une seconde installation est proposée");
            s.servers = Live::loaded(vec![]);
            s.jobs = Live::loaded(vec![]);
        }
        let start = std::time::Instant::now();
        while !s.actions.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
            s.tick(&ctx, &mut toasts);
        }
        if reopen {
            // Le résultat de l'installation peut précéder la réponse de WhoAmI.
            let pending = frame(&ctx, vec![], |ui| {
                show(&mut s, ui, &mut toasts, false, &mut None);
            });
            assert!(!pending.iter().any(|(t, _)| t == "Essai"));
        }
        (ctx, s, toasts)
    }

    fn assert_draft_visible(ctx: &egui::Context, session: &mut Session, toasts: &mut Toasts) {
        let labels = frame(ctx, Vec::new(), |ui| {
            show(session, ui, toasts, false, &mut None);
        });
        assert!(
            labels.iter().any(|(t, _)| t == "Essai"),
            "saisie perdue après l'échec de connexion"
        );
    }

    #[test]
    fn empty_host_offers_creation_only_to_admins() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        for role in [
            None,
            Some(Role::Viewer),
            Some(Role::Operator),
            Some(Role::Admin),
        ] {
            let frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                server_list(ui, Some(&[]), None, "PC", role, false);
            });
            let label = tr!("Créer un serveur", "Create a server");
            let visible = frame.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
            });
            frame.drop_without_applying_deltas();
            assert_eq!(visible, role == Some(Role::Admin), "{role:?}");
        }
    }

    #[test]
    fn the_action_log_button_follows_what_the_host_allows() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        for journal in [false, true] {
            let frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                server_list(ui, Some(&[]), None, "PC", Some(Role::Admin), journal);
            });
            let label = tr!("Journal des actions", "Action log");
            let visible = frame.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
            });
            frame.drop_without_applying_deltas();
            assert_eq!(visible, journal);
        }
    }
}
