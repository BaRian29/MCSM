//! Interface graphique egui.

mod actions;
mod claude_tab;
mod create;
mod hytale;
mod journal;
mod migration;
mod poller;
mod remote_ui;
mod resources;
mod servers;
mod settings;
mod single;
pub mod theme;
mod tray;

use mcsm_core::{tr, trf};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use mcsm_core::manager::{JobInfo, JobStatus};
use mcsm_core::model::{ServerId, ServerSummary};
use mcsm_core::remote::{self, Link, Profiles};
use mcsm_core::{Manager, Paths, control};

use crate::target::Target;
use mcsm_core::sync::lock;

/// Donnée chargée en arrière-plan. Chaque état ne porte que ce qui lui est propre.
#[derive(Default)]
pub enum Remote<T> {
    #[default]
    Idle,
    Loading(Arc<Mutex<Option<Result<T, String>>>>),
    Ready(T),
    Failed(String),
}

impl<T: Send + 'static> Remote<T> {
    /// Lance `f` dans un thread ; l'interface est rafraîchie à la fin.
    pub fn load(
        ctx: &egui::Context,
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Self {
        let slot = Arc::new(Mutex::new(None));
        let out = Arc::clone(&slot);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = f();
            *lock(&out) = Some(result);
            ctx.request_repaint();
        });
        Self::Loading(slot)
    }

    /// Récupère le résultat s'il est arrivé.
    pub fn poll(&mut self) {
        let done = match self {
            Self::Loading(slot) => lock(slot).take(),
            Self::Idle | Self::Ready(_) | Self::Failed(_) => None,
        };
        if let Some(result) = done {
            *self = match result {
                Ok(v) => Self::Ready(v),
                Err(e) => Self::Failed(e),
            };
        }
    }

    /// Valeur prête.
    pub const fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(v) => Some(v),
            Self::Idle | Self::Loading(_) | Self::Failed(_) => None,
        }
    }

    /// En cours de chargement ?
    pub const fn is_loading(&self) -> bool {
        matches!(self, Self::Loading(_))
    }
}

/// Délai laissé à chaque serveur pour s'arrêter, puis aux tâches en cours pour finir.
const QUIT_GRACE: Duration = Duration::from_mins(1);

/// Page principale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Servers,
    Journal,
    Claude,
    Settings,
}

/// État de l'hébergement du socket de contrôle.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Host {
    Serving,
    Unavailable(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Info,
    Error,
}

struct Toast {
    text: String,
    kind: ToastKind,
    until: Instant,
}

/// Application.
pub struct App {
    /// Gestionnaire de ce PC (toujours actif : il héberge les serveurs locaux).
    manager: Arc<Manager>,
    /// Cible affichée : ce PC ou un hôte distant.
    target: Target,
    target_error: Option<String>,
    /// Droits et fonctions de l'hôte distant, inconnus avant la première réponse ou hors ligne.
    session: Option<remote::Session>,
    profiles: Profiles,
    listener: Option<remote::Listener>,
    listener_error: Option<String>,
    /// Code fraîchement généré, affiché une seule fois.
    revealed_code: Option<remote_ui::Revealed>,
    jobs: Vec<JobInfo>,
    host: Host,
    page: Page,
    servers: Vec<ServerSummary>,
    refreshed: Option<Instant>,
    selected: Option<ServerId>,
    server_view: servers::ServerView,
    /// Interrogation en arrière-plan quand la cible est distante.
    poller: Option<poller::Poller>,
    /// Contexte de la fenêtre courante (pour réveiller l'interface depuis un thread).
    ctx: Option<egui::Context>,
    create: Option<create::CreateDialog>,
    migration: Option<migration::Dialog>,
    claude: claude_tab::ClaudeTab,
    settings: settings::SettingsPage,
    action_log: mcsm_widgets::ActionLog,
    toasts: Vec<Toast>,
    /// Actions en attente de la réponse d'un hôte distant.
    actions: actions::Actions,
    quitting: bool,
    /// Serveurs arrêtés et tâches finies (ou délai dépassé) : la fenêtre peut se fermer.
    quit_ready: Arc<AtomicBool>,
    /// Icône de la zone de notification (`None` si le bureau n'en propose pas).
    shell: Option<Arc<tray::Shell>>,
    /// Premier lancement : la langue n'a pas encore été choisie.
    choose_language: bool,
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        manager: Arc<Manager>,
        shell: Option<Arc<tray::Shell>>,
    ) -> Self {
        let host = match control::serve(&manager) {
            Ok(()) => {
                // Ce PC fait tourner les serveurs : le planning s'exécute ici (une seule fois,
                // même si la fenêtre est recréée).
                manager.start_scheduler();
                Host::Serving
            }
            Err(e) => Host::Unavailable(e.to_string()),
        };
        let profiles = Profiles::load(manager.paths()).unwrap_or_default();
        let choose_language = manager.global().language.is_none();
        let mut app = Self {
            target: Target::Local(Arc::clone(&manager)),
            target_error: None,
            session: None,
            profiles,
            listener: None,
            listener_error: None,
            revealed_code: None,
            jobs: Vec::new(),
            claude: claude_tab::ClaudeTab::new(),
            settings: settings::SettingsPage::default(),
            action_log: mcsm_widgets::ActionLog::default(),
            manager,
            host,
            page: Page::Servers,
            servers: Vec::new(),
            refreshed: None,
            selected: None,
            server_view: servers::ServerView::default(),
            poller: None,
            ctx: None,
            create: None,
            migration: None,
            toasts: Vec::new(),
            actions: actions::Actions::default(),
            quitting: false,
            quit_ready: Arc::default(),
            shell,
            choose_language,
        };
        app.attach(cc);
        let warnings = app.manager.take_warnings();
        for w in warnings {
            app.toast_error(w);
        }
        if app.manager.global().remote.enabled {
            app.restart_listener();
        }
        app
    }

    /// Rattache l'application à une (nouvelle) fenêtre.
    fn attach(&mut self, cc: &eframe::CreationContext<'_>) {
        theme::apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        self.manager.set_notify(move || ctx.request_repaint());
        if let Some(shell) = &self.shell {
            shell.set_window(Some(cc.egui_ctx.clone()));
        }
        self.ctx = Some(cc.egui_ctx.clone());
        self.restart_poller();
        self.quitting = false;
        self.quit_ready = Arc::default();
        self.refresh(true);
    }

    /// Quelque chose serait-il perdu en fermant maintenant (serveur, sauvegarde, installation) ?
    fn busy(&self) -> bool {
        self.manager.running_count() > 0 || self.manager.has_pending_work()
    }

    /// Quitter pour de bon (menu de l'icône) : arrêt propre des serveurs, fin des tâches en
    /// cours, puis fermeture. Redemandé alors que seules des tâches restent, quitte tout de suite.
    fn begin_quit(&mut self, ctx: &egui::Context) {
        if let Some(shell) = &self.shell {
            shell.request_exit();
        }
        if self.busy() && !self.quitting {
            self.quitting = true;
            self.toast(if self.manager.running_count() > 0 {
                tr!(
                    "Arrêt propre des serveurs avant de quitter…",
                    "Stopping servers cleanly before quitting…"
                )
            } else {
                tr!(
                    "Fin des tâches en cours avant de quitter… (redemande à quitter pour ne pas attendre)",
                    "Finishing running jobs before quitting… (quit again to skip the wait)"
                )
            });
            let (manager, ready) = (Arc::clone(&self.manager), Arc::clone(&self.quit_ready));
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                manager.shutdown_all(QUIT_GRACE);
                ready.store(true, Ordering::Release);
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        } else if self.manager.running_count() == 0 {
            self.quitting = true;
            self.quit_ready.store(true, Ordering::Release);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Traite les clics sur l'icône et la fermeture de la fenêtre.
    fn handle_window_events(&mut self, ctx: &egui::Context) {
        let events: Vec<tray::TrayEvent> = self
            .shell
            .as_ref()
            .map(|s| std::iter::from_fn(|| s.try_event()).collect())
            .unwrap_or_default();
        for event in events {
            match event {
                tray::TrayEvent::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                tray::TrayEvent::Quit => self.begin_quit(ctx),
            }
        }
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let to_tray = self.shell.as_ref().is_some_and(|s| !s.exiting());
        if to_tray {
            // La fenêtre se ferme, MCSM reste dans la zone de notification.
            return;
        }
        if self.quit_ready.load(Ordering::Acquire) {
            return;
        }
        if self.busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.begin_quit(ctx);
        }
    }

    /// (Re)démarre l'écoute distante selon la configuration.
    fn restart_listener(&mut self) {
        if let Some(old) = self.listener.take() {
            old.stop();
        }
        self.listener_error = None;
        if !self.manager.global().remote.enabled {
            return;
        }
        match remote::serve(&self.manager) {
            Ok(l) => self.listener = Some(l),
            Err(e) => self.listener_error = Some(e.to_string()),
        }
    }

    /// L'opération `op` est-elle permise sur la cible ? (l'hôte vérifie de toute façon)
    fn can(&self, op: &str) -> bool {
        !self.target.is_remote()
            || self
                .session
                .as_ref()
                .is_some_and(|s| s.grant.role.allows_op(op))
    }

    /// L'hôte propose-t-il cette fonction ? (faux pour un hôte plus ancien que ce PC)
    fn supports(&self, feature: &str) -> bool {
        !self.target.is_remote() || self.session.as_ref().is_some_and(|s| s.supports(feature))
    }

    /// Change la cible affichée.
    fn set_target(&mut self, target: Target) {
        self.target = target;
        self.actions.target_changed();
        self.target_error = None;
        self.servers.clear();
        self.selected = None;
        self.server_view = servers::ServerView::default();
        self.jobs.clear();
        self.restart_poller();
        let label = self.target.label();
        self.claude.on_target_change(&label);
        self.refresh(true);
    }

    fn server_reads<'a>(
        &'a mut self,
        id: &'a ServerId,
    ) -> (&'a mut servers::ServerView, poller::ServerReads<'a>) {
        (
            &mut self.server_view,
            poller::ServerReads::new(&self.target, self.poller.as_ref(), &id.0),
        )
    }

    /// Un fil de lecture par hôte distant évite de bloquer la fenêtre.
    fn restart_poller(&mut self) {
        self.session = None;
        self.poller = match (&self.target, &self.ctx) {
            (Target::Remote(_), Some(ctx)) => Some(poller::Poller::start(
                self.target.clone(),
                ctx.clone(),
                Duration::from_millis(1500),
            )),
            _ => None,
        };
    }

    /// Bascule sur un hôte mémorisé.
    fn connect_profile(&mut self, name: &str) {
        if let Some(profile) = self.profiles.get(name).cloned() {
            self.set_target(Target::Remote(Arc::new(Link::new(profile))));
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), ToastKind::Info);
    }

    fn toast_error(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), ToastKind::Error);
    }

    fn push_toast(&mut self, text: String, kind: ToastKind) {
        let secs = if kind == ToastKind::Error { 8 } else { 4 };
        self.toasts.push(Toast {
            text,
            kind,
            until: Instant::now()
                .checked_add(Duration::from_secs(secs))
                .unwrap_or_else(Instant::now),
        });
    }

    /// Force le rechargement du détail et du contenu du serveur affiché. Le formulaire de
    /// configuration reste : il peut contenir des changements pas encore enregistrés.
    fn server_view_invalidate(&mut self) {
        self.server_view.invalidate_data();
    }

    /// Affiche le résultat d'une action rapide.
    fn report<T>(&mut self, ok: &str, result: mcsm_core::Result<T>) {
        match result {
            Ok(_) => self.toast(ok),
            Err(e) => self.toast_error(e.to_string()),
        }
    }

    fn refresh(&mut self, force: bool) {
        if let Some(poller) = &self.poller {
            if force {
                poller.poke();
            }
            if let Some(poll) = poller.take() {
                self.session = poll.session;
                self.jobs = poll.jobs;
                self.apply_list(poll.servers);
            }
            return;
        }
        let stale = self
            .refreshed
            .is_none_or(|t| t.elapsed() > Duration::from_millis(700));
        if force || stale {
            let list = self.target.list().map_err(|e| e.to_string());
            self.jobs = self.target.jobs();
            self.apply_list(list);
        }
    }

    fn apply_list(&mut self, list: Result<Vec<ServerSummary>, String>) {
        match list {
            Ok(list) => {
                self.servers = list;
                self.target_error = None;
            }
            Err(e) => self.target_error = Some(e),
        }
        self.refreshed = Some(Instant::now());
        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|id| self.servers.iter().any(|s| &s.id == id));
        if !still_there {
            self.selected = self.servers.first().map(|s| s.id.clone());
        }
    }

    fn selected_summary(&self) -> Option<&ServerSummary> {
        let id = self.selected.as_ref()?;
        self.servers.iter().find(|s| &s.id == id)
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("◆").color(theme::ACCENT).size(24.0));
                    ui.vertical(|ui| {
                        ui.label(RichText::new("MCSM").strong().size(18.0).color(theme::TEXT));
                        ui.label(
                            RichText::new("Minecraft & Hytale")
                                .small()
                                .color(theme::MUTED),
                        );
                    });
                    ui.add_space(24.0);
                    for (page, label) in [
                        (Page::Servers, tr!("🖧  Serveurs", "🖧  Servers")),
                        (Page::Journal, tr!("📜  Journal", "📜  Log")),
                        (Page::Claude, "✦  Claude"),
                        (Page::Settings, tr!("⚙  Paramètres", "⚙  Settings")),
                    ] {
                        let selected = self.page == page;
                        let text = RichText::new(label).color(if selected {
                            theme::ACCENT
                        } else {
                            theme::TEXT
                        });
                        if ui.selectable_label(selected, text).clicked() {
                            self.page = page;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match &self.host {
                            Host::Serving => {
                                theme::badge(ui, "● Claude", theme::ACCENT).on_hover_text(tr!(
                                    "Claude Code peut piloter ce PC (socket local actif)",
                                    "Claude Code can drive this PC (local socket active)"
                                ));
                            }
                            Host::Unavailable(e) => {
                                theme::badge(
                                    ui,
                                    tr!("● socket indisponible", "● socket unavailable"),
                                    theme::WARN,
                                )
                                .on_hover_text(e);
                            }
                        }
                        if let Some(l) = &self.listener {
                            theme::badge(
                                ui,
                                tr!("⇄ hôte distant", "⇄ remote host"),
                                theme::ACCENT_2,
                            )
                            .on_hover_text(trf!(
                                "Accès distant actif sur {}",
                                "Remote access active on {}",
                                l.addr
                            ));
                        }
                        let running = self.servers.iter().filter(|s| s.state.is_alive()).count();
                        theme::badge(
                            ui,
                            &trf!("{running} en ligne", "{running} online"),
                            if running > 0 { theme::OK } else { theme::MUTED },
                        );
                        self.target_picker(ui);
                        if let Some(g) = self.session.as_ref().map(|s| &s.grant) {
                            let color = match g.role {
                                remote::Role::Viewer => theme::MUTED,
                                remote::Role::Operator => theme::ACCENT_2,
                                remote::Role::Admin => theme::WARN,
                            };
                            theme::badge(ui, g.role.label(), color).on_hover_text(trf!(
                                "Code « {} » : {}",
                                "Code “{}”: {}",
                                g.label,
                                g.role.description()
                            ));
                        }
                    });
                });
            });
    }

    fn target_picker(&mut self, ui: &mut egui::Ui) {
        let current = self.target.label();
        let color = if self.target.is_remote() {
            theme::ACCENT_2
        } else {
            theme::TEXT
        };
        let mut choice: Option<Option<String>> = None;
        egui::ComboBox::from_id_salt("target")
            .width(170.0)
            .selected_text(RichText::new(format!("🖥 {current}")).color(color))
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(!self.target.is_remote(), tr!("Ce PC", "This PC"))
                    .clicked()
                {
                    choice = Some(None);
                }
                for p in &self.profiles.hosts {
                    let on = current == p.name && self.target.is_remote();
                    if ui
                        .selectable_label(on, format!("⇄ {}", p.name))
                        .on_hover_text(&p.address)
                        .clicked()
                    {
                        choice = Some(Some(p.name.clone()));
                    }
                }
                ui.separator();
                if ui
                    .button(tr!("+ Ajouter un hôte…", "+ Add a host…"))
                    .clicked()
                {
                    self.page = Page::Settings;
                }
            });
        match choice {
            Some(None) => self.set_target(Target::Local(Arc::clone(&self.manager))),
            Some(Some(name)) => self.connect_profile(&name),
            None => {}
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        let jobs = self.jobs.clone();
        if jobs.is_empty() {
            return;
        }
        let mut copied = false;
        egui::Panel::bottom("jobs")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin::symmetric(16, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    jobs.iter().rev().take(4).for_each(|job| match &job.status {
                        JobStatus::Running { step } => {
                            ui.spinner();
                            ui.label(RichText::new(&job.title).strong());
                            if let Some(url) = mcsm_core::hytale::device_url(step) {
                                ui.label(
                                    RichText::new(tr!("🔑 Autorise :", "🔑 Authorize:"))
                                        .color(theme::WARN)
                                        .strong(),
                                );
                                copied |= device_link(ui, url);
                            } else if let Some((url, code)) =
                                mcsm_core::horizon::sign_in_prompt(step)
                            {
                                ui.label(
                                    RichText::new(tr!(
                                        "🔑 Connecte-toi à Microsoft :",
                                        "🔑 Sign in to Microsoft:"
                                    ))
                                    .color(theme::WARN)
                                    .strong(),
                                );
                                copied |= microsoft_link(ui, url, code);
                            } else {
                                ui.label(RichText::new(step).color(theme::MUTED));
                            }
                            ui.separator();
                        }
                        JobStatus::Done { message } => {
                            ui.label(RichText::new("✔").color(theme::OK));
                            ui.label(&job.title).on_hover_text(message);
                            ui.separator();
                        }
                        JobStatus::Failed { error } => {
                            ui.label(RichText::new("✖").color(theme::ERR));
                            ui.label(RichText::new(&job.title).color(theme::ERR))
                                .on_hover_text(error);
                            ui.label(RichText::new(error).small().color(theme::MUTED));
                            ui.separator();
                        }
                    });
                    if jobs
                        .iter()
                        .any(|j| !matches!(j.status, JobStatus::Running { .. }))
                        && ui.small_button(tr!("Effacer", "Clear")).clicked()
                    {
                        self.act("", Target::clear_jobs, |_, _| {});
                        self.jobs
                            .retain(|j| matches!(j.status, JobStatus::Running { .. }));
                    }
                });
            });
        if copied {
            self.toast(tr!(
                "Adresse d'autorisation copiée",
                "Authorization address copied"
            ));
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.until > Instant::now());
        let waiting = self.actions.waiting();
        if self.toasts.is_empty() && !waiting {
            return;
        }
        egui::Area::new(egui::Id::unique("mcsm-toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -56.0))
            .show(ctx, |ui| {
                if waiting {
                    ui.label(RichText::new(actions::Actions::waiting_text()).color(theme::MUTED));
                }
                for t in &self.toasts {
                    let color = match t.kind {
                        ToastKind::Info => theme::ACCENT,
                        ToastKind::Error => theme::ERR,
                    };
                    egui::Frame::new()
                        .fill(theme::PANEL)
                        .stroke(egui::Stroke::new(1.0, color))
                        .corner_radius(egui::CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            ui.label(RichText::new(&t.text).color(color));
                        });
                }
            });
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_window_events(&ctx);
        if self.choose_language {
            settings::first_launch(self, ui);
            return;
        }
        self.refresh(false);
        self.poll_actions(&ctx);
        if self.page != Page::Settings {
            settings::save_claude_model(self);
        }
        self.top_bar(ui);
        self.bottom_bar(ui);
        match self.page {
            Page::Servers => servers::show(self, ui),
            Page::Journal => journal::show(self, ui),
            Page::Claude => claude_tab::show(self, ui),
            Page::Settings => settings::show(self, ui),
        }
        create::show(self, &ctx);
        migration::show(self, &ctx);
        self.toasts(&ctx);
        // Rafraîchissement périodique des états (le notify couvre les logs).
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

/// Lien d'autorisation Hytale : lien cliquable, code sélectionnable et bouton « Copier ».
/// Renvoie `true` si l'adresse vient d'être copiée.
fn device_link(ui: &mut egui::Ui, url: &str) -> bool {
    // Le lien (et le bouton) s'ouvrent dans le navigateur par défaut (xdg-open / $BROWSER).
    ui.hyperlink_to(RichText::new(url).monospace(), url)
        .on_hover_text(tr!("Ouvrir dans le navigateur", "Open in the browser"));
    if ui
        .small_button(tr!("Ouvrir ↗", "Open ↗"))
        .on_hover_text(tr!(
            "Ouvrir dans le navigateur par défaut",
            "Open in the default browser"
        ))
        .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    if let Some(code) = mcsm_core::hytale::user_code(url) {
        ui.label(RichText::new("code").color(theme::MUTED));
        ui.add(egui::Label::new(RichText::new(code).monospace().strong()).selectable(true));
    }
    let copy = ui.small_button(tr!("Copier", "Copy")).clicked();
    if copy {
        ui.ctx().copy_text(url.to_owned());
    }
    copy
}

/// Lien de connexion Microsoft (Horizon) et code à saisir sur la page.
fn microsoft_link(ui: &mut egui::Ui, url: &str, code: &str) -> bool {
    if ui
        .link(url)
        .on_hover_text(tr!(
            "Ouvrir dans le navigateur par défaut",
            "Open in the default browser"
        ))
        .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    ui.label(RichText::new("code").color(theme::MUTED));
    ui.add(egui::Label::new(RichText::new(code).monospace().strong()).selectable(true));
    let copy = ui
        .small_button(tr!("Copier le code", "Copy the code"))
        .clicked();
    if copy {
        ui.ctx().copy_text(code.to_owned());
    }
    copy
}

/// Fenêtre affichant l'application partagée (qui survit à la fermeture de la fenêtre).
struct Window(Rc<RefCell<Option<App>>>);

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if let Some(app) = self.0.borrow_mut().as_mut() {
            eframe::App::ui(app, ui, frame);
        }
    }
}

fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MCSM — Minecraft & Hytale Server Manager")
            .with_app_id("mcsm")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 600.0]),
        ..Default::default()
    }
}

/// Lance l'interface.
///
/// Avec une zone de notification, fermer la fenêtre range MCSM dans l'icône : clic gauche
/// pour la rouvrir, clic droit → « Quitter » pour arrêter l'application.
///
/// # Errors
/// Échec d'initialisation de la fenêtre ou des chemins.
pub fn run(paths: Paths) -> anyhow::Result<()> {
    // Une seule fenêtre : un deuxième lancement réaffiche la première et s'arrête.
    let presence = match single::claim(&single::presence_path(&paths.socket)) {
        single::Claim::AlreadyRunning => {
            eprintln!(
                "{}",
                tr!(
                    "MCSM est déjà ouvert : sa fenêtre est réaffichée.",
                    "MCSM is already open: its window is shown again."
                )
            );
            return Ok(());
        }
        single::Claim::First(listener) => Some(listener),
        single::Claim::Unavailable => None,
    };
    let manager = Manager::open(paths)?;
    crate::signals::stop_servers_on_signal(&manager);
    let shell = tray::Shell::start(&manager);
    // Fenêtre courante, pour la mettre au premier plan sans icône de notification.
    let window: Arc<Mutex<Option<egui::Context>>> = Arc::default();
    if let Some(listener) = presence {
        let (sh, win) = (shell.clone(), Arc::clone(&window));
        single::listen(listener, move || match &sh {
            Some(shell) => shell.request_show(),
            None => {
                if let Some(ctx) = lock(&win).as_ref() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
            }
        });
    }
    let app: Rc<RefCell<Option<App>>> = Rc::default();
    loop {
        let slot = Rc::clone(&app);
        let m = Arc::clone(&manager);
        let sh = shell.clone();
        let win = Arc::clone(&window);
        eframe::run_native(
            "mcsm",
            native_options(),
            Box::new(move |cc| {
                *lock(&win) = Some(cc.egui_ctx.clone());
                let mut guard = slot.borrow_mut();
                match guard.as_mut() {
                    Some(existing) => existing.attach(cc),
                    None => *guard = Some(App::new(cc, m, sh)),
                }
                drop(guard);
                Ok(Box::new(Window(slot)))
            }),
        )
        .map_err(|e| {
            anyhow::anyhow!(trf!(
                "interface graphique : {e}",
                "graphical interface: {e}"
            ))
        })?;
        let Some(shell) = &shell else { break };
        shell.set_window(None);
        if shell.exiting() {
            break;
        }
        // Fenêtre fermée : MCSM reste dans la zone de notification.
        match shell.wait_event() {
            tray::TrayEvent::Show => {}
            tray::TrayEvent::Quit => {
                manager.shutdown_all(QUIT_GRACE);
                break;
            }
        }
    }
    Ok(())
}

/// Ouvre un dossier dans le gestionnaire de fichiers (`xdg-open`). Le processus est attendu
/// dans un fil, pour ne pas laisser de zombie à chaque clic.
pub fn open_folder(path: &std::path::Path) {
    if let Ok(mut child) = std::process::Command::new("xdg-open").arg(path).spawn() {
        std::thread::spawn(move || child.wait());
    }
}
