//! Page d'un serveur : console, configuration, mods / plugins, sauvegardes.

use mcsm_core::{tr, trf};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use egui::{RichText, Stroke};
use mcsm_core::backup::BackupInfo;
use mcsm_core::console::ConsoleBuffer;
use mcsm_core::control::Request;
use mcsm_core::logparse::{self, Level};
use mcsm_core::manager::{ServerDetail, ServerMetrics};
use mcsm_core::model::{ContentItem, FlavorKind, LogLine, ServerSummary, Stream};
use mcsm_core::modrinth::Hit;
use mcsm_core::topology::CpuInfo;

use crate::host::{Host, Ops, Refresh};
use crate::hytale::{self, HytaleForm};
use crate::resources::{self, Resources};
use crate::task::{Live, Task};
use crate::theme;

/// Lignes de console gardées en mémoire.
const MAX_CONSOLE: usize = 600;
/// Valeur que l'hôte met à la place d'un secret pour les codes Lecture et Opérateur.
const MASKED: &str = mcsm_core::remote::redact::MASK;

/// Commande que l'hôte refuserait : vérifiée sur le téléphone pour expliquer pourquoi,
/// plutôt que d'afficher un refus après coup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Blocked {
    /// `auth …` : compte Hytale du serveur, réservé aux codes Admin.
    Auth,
    /// Retour à la ligne ou caractère de contrôle (collage, clavier) : une commande tient
    /// sur une seule ligne, sinon elle pourrait en cacher une seconde.
    ControlChars,
}

impl Blocked {
    fn message(self) -> &'static str {
        match self {
            Self::Auth => {
                tr!(
                    "Les commandes « auth » (compte Hytale du serveur) sont réservées aux codes Admin.",
                    "“auth” commands (the server's Hytale account) are reserved to Admin codes."
                )
            }
            Self::ControlChars => {
                tr!(
                    "La commande contient un retour à la ligne ou un caractère invisible : \
                 une commande tient sur une seule ligne.",
                    "The command contains a line break or an invisible character: \
                 a command fits on a single line."
                )
            }
        }
    }
}

/// Raison pour laquelle `command` ne peut pas être envoyée, d'après les règles de l'hôte.
fn blocked(command: &str, can_auth: bool) -> Option<Blocked> {
    if command
        .chars()
        .any(mcsm_core::manager::is_forbidden_in_command)
    {
        Some(Blocked::ControlChars)
    } else if hytale::is_auth_command(command) && !can_auth {
        Some(Blocked::Auth)
    } else {
        None
    }
}
/// Commandes proposées en un geste.
const QUICK_COMMANDS: [&str; 4] = ["list", "save-all", "time set day", "weather clear"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Console,
    Players,
    Resources,
    Config,
    Content,
    Backups,
    Schedule,
    Worlds,
    Files,
}

/// Bouton « burger » (trois traits, dessinés : aucune police requise).
fn burger(ui: &mut egui::Ui) -> egui::Response {
    let response = ui.add(egui::Button::new("").min_size(egui::vec2(theme::TOUCH, theme::TOUCH)));
    let rect = response.rect;
    let stroke = egui::Stroke::new(2.2, theme::TEXT);
    let half = 9.0;
    for dy in [-6.0, 0.0, 6.0] {
        let y = rect.center().y + dy;
        ui.painter().line_segment(
            [
                egui::pos2(rect.center().x - half, y),
                egui::pos2(rect.center().x + half, y),
            ],
            stroke,
        );
    }
    response
}

/// Menu des sections du serveur ; renvoie la section choisie.
fn section_menu(ui: &mut egui::Ui, current: Tab, worlds: bool) -> Option<Tab> {
    let button = burger(ui).on_hover_text("Sections");
    egui::Popup::menu(&button)
        .width(230.0)
        .show(|ui| {
            ui.spacing_mut().button_padding = egui::vec2(14.0, 10.0);
            Tab::ALL
                .into_iter()
                .filter(|tab| worlds || *tab != Tab::Worlds)
                .filter(|tab| {
                    let selected = *tab == current;
                    let text = RichText::new(tab.label()).size(17.0).color(if selected {
                        theme::ACCENT
                    } else {
                        theme::TEXT
                    });
                    ui.add(
                        egui::Button::selectable(selected, text)
                            .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
                    )
                    .clicked()
                })
                .last()
        })
        .and_then(|inner| inner.inner)
}

impl Tab {
    const ALL: [Self; 9] = [
        Self::Console,
        Self::Players,
        Self::Resources,
        Self::Config,
        Self::Content,
        Self::Backups,
        Self::Schedule,
        Self::Worlds,
        Self::Files,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Console => "Console",
            Self::Players => tr!("Joueurs", "Players"),
            Self::Resources => tr!("Ressources", "Resources"),
            Self::Config => "Config",
            Self::Content => "Mods",
            Self::Backups => tr!("Sauvegardes", "Backups"),
            Self::Schedule => tr!("Planning", "Schedule"),
            Self::Worlds => tr!("Mondes", "Worlds"),
            Self::Files => tr!("Fichiers", "Files"),
        }
    }
}

/// Action destructrice en attente de confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Confirm {
    Kill,
    Remove(String),
}

#[derive(Default)]
struct Console {
    history: ConsoleBuffer<MAX_CONSOLE>,
    fetch: Task<Vec<LogLine>>,
    polled: Option<Instant>,
    input: String,
}

/// Formulaire de configuration, comparé à l'original pour n'envoyer que les changements.
struct ConfigForm {
    original: BTreeMap<String, String>,
    props: BTreeMap<String, String>,
    filter: String,
    min_mb: u32,
    max_mb: u32,
    auto_restart: bool,
    /// Mémoire et redémarrage lus sur l'hôte.
    loaded: (u32, u32, bool),
    loaded_hytale: Option<HytaleForm>,
    /// Options de lancement Hytale (`None` pour Minecraft).
    hytale: Option<HytaleForm>,
    /// Horizon : version utilisée et version d'avant la dernière mise à jour.
    horizon: Option<(String, Option<String>)>,
}

impl ConfigForm {
    /// Garde ce qui était modifié mais pas encore enregistré dans l'ancien formulaire : une
    /// carte s'enregistre sans effacer la saisie des autres, et un échec n'efface rien.
    fn keep_edits(&mut self, old: Self) {
        for (key, value) in &mut self.props {
            if let Some(edited) = old.props.get(key)
                && old.original.get(key) != Some(edited)
            {
                value.clone_from(edited);
            }
        }
        if (old.min_mb, old.max_mb) != (old.loaded.0, old.loaded.1) {
            (self.min_mb, self.max_mb) = (old.min_mb, old.max_mb);
        }
        if old.auto_restart != old.loaded.2 {
            self.auto_restart = old.auto_restart;
        }
        if old.hytale != old.loaded_hytale {
            self.hytale = old.hytale;
        }
        self.filter = old.filter;
    }

    /// Redémarrage automatique à envoyer : rien s'il n'a pas été touché ici, il a pu être
    /// changé sur le PC depuis.
    fn changed_restart(&self) -> Option<bool> {
        (self.auto_restart != self.loaded.2).then_some(self.auto_restart)
    }

    /// Mémoire à envoyer : rien si elle n'a pas été touchée ici.
    fn changed_memory(&self) -> (Option<u32>, Option<u32>) {
        if (self.min_mb, self.max_mb) == (self.loaded.0, self.loaded.1) {
            (None, None)
        } else {
            (Some(self.min_mb), Some(self.max_mb))
        }
    }
}

#[derive(Default)]
struct Search {
    query: String,
    task: Task<Vec<Hit>>,
    hits: Option<Result<Vec<Hit>, String>>,
}

/// Page ouverte sur un serveur.
pub struct ServerView {
    id: String,
    tab: Tab,
    detail: Live<ServerDetail>,
    console: Console,
    props: Live<BTreeMap<String, String>>,
    form: Option<ConfigForm>,
    /// Formulaire à relire sur l'hôte (il reste affiché en attendant).
    form_stale: bool,
    players: mcsm_widgets::Players,
    history: Live<Vec<mcsm_core::players::PlayerEvent>>,
    overview: Live<mcsm_core::players::PlayerOverview>,
    content: Live<Vec<ContentItem>>,
    updates: mcsm_widgets::Updates,
    search: Search,
    backups: Live<Vec<BackupInfo>>,
    worlds: Live<Vec<mcsm_core::manager::WorldInfo>>,
    worlds_state: crate::worlds::State,
    schedule: Live<mcsm_core::manager::ScheduleView>,
    metrics: Live<ServerMetrics>,
    topology: Live<Vec<CpuInfo>>,
    /// Cœurs cochés mais pas encore appliqués.
    cpu_selection: Option<BTreeSet<u32>>,
    confirm: Option<Confirm>,
    /// Suppression du serveur en cours de confirmation.
    delete: Option<DeleteForm>,
    duplicate: Option<DuplicateForm>,
    crash: mcsm_widgets::CrashPanel,
    /// Explication demandée alors que le serveur n'est pas marqué « planté ».
    crash_open: bool,
    files: mcsm_widgets::Files,
    backup_state: crate::backups::State,
    schedule_state: crate::schedule::State,
}

impl ServerView {
    pub fn new(id: String) -> Self {
        Self {
            id,
            tab: Tab::Console,
            detail: Live::every(Duration::from_secs(2)),
            console: Console::default(),
            props: Live::once(),
            form: None,
            form_stale: false,
            players: mcsm_widgets::Players::default(),
            history: Live::every(Duration::from_secs(5)),
            overview: Live::every(Duration::from_secs(5)),
            content: Live::once(),
            updates: mcsm_widgets::Updates::default(),
            search: Search::default(),
            backups: Live::every(Duration::from_secs(15)),
            worlds: Live::every(Duration::from_secs(15)),
            worlds_state: crate::worlds::State::default(),
            schedule: Live::every(Duration::from_secs(10)),
            // L'hôte échantillonne toutes les 2 s.
            metrics: Live::every(Duration::from_secs(2)),
            topology: Live::once(),
            cpu_selection: None,
            confirm: None,
            delete: None,
            duplicate: None,
            crash: mcsm_widgets::CrashPanel::default(),
            crash_open: false,
            files: mcsm_widgets::Files::default(),
            backup_state: crate::backups::State::default(),
            schedule_state: crate::schedule::State::default(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Recharge ce qu'une action vient de modifier.
    pub fn refresh(&mut self, what: Refresh) {
        self.detail.invalidate();
        match what {
            Refresh::State | Refresh::Servers | Refresh::Removed => {}
            Refresh::Content => self.content.invalidate(),
            Refresh::Backups => self.backups.invalidate(),
            Refresh::Worlds => self.worlds.invalidate(),
            Refresh::Schedule => self.schedule.invalidate(),
            Refresh::Resources => {
                self.metrics.invalidate();
                self.cpu_selection = None;
            }
            Refresh::Config => {
                self.props.invalidate();
                self.form_stale = true;
            }
        }
    }

    fn tick(&mut self, ctx: &egui::Context, host: &Host) {
        let server = self.id.clone();
        let h = host.clone();
        self.detail
            .tick(ctx, move || h.call(&Request::ServerInfo { server }));
        match self.tab {
            Tab::Console => self.console.tick(ctx, host, &self.id),
            // Chargés dans la vue (fonctions de l'hôte, composant partagé avec le PC).
            Tab::Players | Tab::Files => {}
            Tab::Resources => {
                let (h, server) = (host.clone(), self.id.clone());
                self.metrics.tick(ctx, move || {
                    h.call(&Request::GetMetrics {
                        server,
                        detailed: true,
                    })
                });
                let h = host.clone();
                self.topology
                    .tick(ctx, move || h.call(&Request::CpuTopology));
            }
            Tab::Config => {
                let (h, server) = (host.clone(), self.id.clone());
                self.props
                    .tick(ctx, move || h.call(&Request::GetProperties { server }));
                self.build_form();
            }
            Tab::Content => {
                let (h, server) = (host.clone(), self.id.clone());
                self.content
                    .tick(ctx, move || h.call(&Request::ListContent { server }));
                if let Some(hits) = self.search.task.take() {
                    self.search.hits = Some(hits);
                }
            }
            Tab::Backups => {
                let (h, server) = (host.clone(), self.id.clone());
                self.backups
                    .tick(ctx, move || h.call(&Request::ListBackups { server }));
            }
            Tab::Schedule => {
                let (h, server) = (host.clone(), self.id.clone());
                self.schedule
                    .tick(ctx, move || h.call(&Request::ListSchedule { server }));
            }
            Tab::Worlds => {
                let (h, server) = (host.clone(), self.id.clone());
                self.worlds
                    .tick(ctx, move || h.call(&Request::ListWorlds { server }));
            }
        }
    }

    /// Construit le formulaire à partir de données fraîches.
    fn build_form(&mut self) {
        if (self.form.is_some() && !self.form_stale)
            || self.props.is_loading()
            || self.detail.is_loading()
        {
            return;
        }
        let (Some(props), Some(detail)) = (self.props.value(), self.detail.value()) else {
            return;
        };
        let hytale = HytaleForm::from_launch(&detail.config.launch);
        let memory = detail.config.memory;
        let mut form = ConfigForm {
            original: props.clone(),
            props: props.clone(),
            filter: String::new(),
            min_mb: memory.min_mb(),
            max_mb: memory.max_mb(),
            auto_restart: detail.config.auto_restart,
            loaded: (memory.min_mb(), memory.max_mb(), detail.config.auto_restart),
            loaded_hytale: hytale.clone(),
            hytale,
            horizon: match &detail.config.flavor {
                mcsm_core::model::Flavor::Horizon { tag, previous } => {
                    Some((tag.clone(), previous.clone()))
                }
                _ => None,
            },
        };
        if let Some(old) = self.form.take() {
            form.keep_edits(old);
        }
        self.form = Some(form);
        self.form_stale = false;
    }
}

impl Console {
    fn tick(&mut self, ctx: &egui::Context, host: &Host, server: &str) {
        if let Some(result) = self.fetch.take()
            && let Ok(lines) = result
        {
            self.history.extend(lines);
        }
        let due = self
            .polled
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(900));
        if due && !self.fetch.is_running() {
            self.polled = Some(Instant::now());
            let req = Request::GetLogs {
                server: server.to_owned(),
                lines: Some(MAX_CONSOLE),
                since: Some(self.history.last_seq()),
            };
            let host = host.clone();
            self.fetch = Task::spawn(ctx, move || host.call(&req));
        }
        ctx.request_repaint_after(Duration::from_millis(900));
    }
}

/// Bandeau du haut : menu des sections et section affichée.
fn nav_bar(
    view: &mut ServerView,
    ui: &mut egui::Ui,
    ops: &Ops<'_>,
    summary: Option<&ServerSummary>,
) {
    egui::Panel::top("server_nav")
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin {
                    left: 12,
                    right: 12,
                    top: 8,
                    bottom: 0,
                }),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let worlds = summary.is_some_and(|s| {
                    s.flavor.game() == mcsm_core::model::Game::Minecraft
                        && s.flavor != FlavorKind::Horizon
                }) && ops.supports("worlds");
                if let Some(tab) = section_menu(ui, view.tab, worlds) {
                    view.tab = tab;
                }
                ui.label(
                    RichText::new(view.tab.label())
                        .size(19.0)
                        .strong()
                        .color(theme::ACCENT),
                );
            });
        });
}

/// Affiche la page. `summary` : dernière entrée de la liste (avant que le détail n'arrive).
pub fn show(
    view: &mut ServerView,
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    summary: Option<&ServerSummary>,
) {
    view.tick(ops.ctx, ops.host);
    nav_bar(view, ui, ops, summary);
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(12)),
        )
        .show(ui, |ui| {
            let detail_summary = view.detail.value().map(|d| d.summary.clone());
            let Some(summary) = detail_summary.as_ref().or(summary) else {
                match view.detail.error() {
                    Some(e) => {
                        theme::error_card(ui, tr!("Serveur introuvable", "Server not found"), e);
                    }
                    None => {
                        ui.spinner();
                    }
                }
                return;
            };
            if view.tab != Tab::Players {
                header(view, ui, ops, summary);
                ui.add_space(6.0);
            }
            match view.tab {
                Tab::Console => console(view, ui, ops, summary),
                Tab::Players => {
                    // En paysage ou avec le clavier, l'en-tête peut occuper tout l'écran.
                    egui::ScrollArea::vertical()
                        .id_salt(("players", &view.id))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            header(view, ui, ops, summary);
                            ui.add_space(6.0);
                            players(view, ui, ops, summary);
                        });
                }
                Tab::Resources => {
                    let r = Resources {
                        metrics: view.metrics.value(),
                        error: view.metrics.error().map(String::as_str),
                        topology: view.topology.value().map_or(&[], Vec::as_slice),
                        game: summary.flavor.game(),
                        selection: &mut view.cpu_selection,
                    };
                    resources::show(ui, ops, &view.id, r);
                }
                Tab::Config => config(view, ui, ops),
                Tab::Content => content(view, ui, ops),
                Tab::Backups => {
                    let tab = crate::backups::Tab {
                        server: &view.id,
                        list: view.backups.value().map(Vec::as_slice),
                        error: view.backups.error().map(String::as_str),
                        policy: view.detail.value().map(|d| d.config.backup),
                        running: summary.state.is_alive(),
                    };
                    crate::backups::show(ui, ops, &tab, &mut view.backup_state);
                }
                Tab::Worlds => {
                    let tab = crate::worlds::Tab {
                        server: &view.id,
                        list: view.worlds.value().map(Vec::as_slice),
                        error: view.worlds.error().map(String::as_str),
                        running: summary.state.is_alive(),
                    };
                    crate::worlds::show(ui, ops, &tab, &mut view.worlds_state);
                }
                Tab::Schedule => {
                    let tab = crate::schedule::Tab {
                        server: &view.id,
                        view: view.schedule.value(),
                        error: view.schedule.error().map(String::as_str),
                    };
                    crate::schedule::show(ui, ops, &tab, &mut view.schedule_state);
                }
                Tab::Files => {
                    let link = ops.host.link();
                    view.files
                        .show(ui, &view.id, ops.can("write_file"), move |req| {
                            link.call_dedicated(&req)
                        });
                }
            }
        });
}

fn header(view: &mut ServerView, ui: &mut egui::Ui, ops: &mut Ops<'_>, s: &ServerSummary) {
    // En-tête compact au-dessus de chaque onglet.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = 26.0;
        ui.label(RichText::new(&s.name).heading().strong());
        theme::badge(ui, s.state.label(), theme::state_color(s.state));
        let loader = s
            .loader_version
            .as_ref()
            .map(|l| format!(" · {l}"))
            .unwrap_or_default();
        let flavor = format!("{} {}{loader}", s.flavor.label(), s.mc_version);
        theme::badge(ui, &flavor, theme::flavor_color(s.flavor));
    });
    if let Some(d) = view.detail.value() {
        ui.label(theme::muted(facts(s, d)));
    }
    if !ops.can("start_server") {
        ui.label(theme::muted(tr!(
            "Lecture seule : demande un code Opérateur à l'hôte pour démarrer ou arrêter.",
            "Read-only: ask the host for an Operator code to start or stop."
        )));
        return;
    }
    let server = s.id.0.clone();
    ui.horizontal_wrapped(|ui| {
        if view.confirm == Some(Confirm::Kill) {
            ui.label(
                RichText::new(tr!(
                    "Tuer le processus ? (arrêt brutal)",
                    "Kill the process? (hard stop)"
                ))
                .color(theme::ERR),
            );
            if ui
                .add(theme::danger(tr!("Oui, tuer", "Yes, kill")))
                .clicked()
            {
                ops.send(
                    Request::KillServer { server },
                    tr!("Processus tué", "Process killed"),
                    Refresh::State,
                );
                view.confirm = None;
            } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                view.confirm = None;
            }
        } else if s.state.is_alive() {
            if ui.add(theme::button(tr!("■ Arrêter", "■ Stop"))).clicked() {
                ops.send(
                    Request::StopServer { server },
                    tr!("Arrêt demandé", "Stop requested"),
                    Refresh::State,
                );
            } else if ui
                .add(theme::button(tr!("↻ Redémarrer", "↻ Restart")))
                .clicked()
            {
                ops.send(
                    Request::RestartServer { server },
                    tr!("Serveur redémarré", "Server restarted"),
                    Refresh::State,
                );
            } else if ui.add(theme::danger(tr!("✖ Tuer", "✖ Kill"))).clicked() {
                view.confirm = Some(Confirm::Kill);
            }
        } else if ui
            .add(theme::primary(tr!("▶ Démarrer", "▶ Start")))
            .clicked()
        {
            ops.send(
                Request::StartServer { server },
                tr!("Démarrage…", "Starting…"),
                Refresh::State,
            );
            view.tab = Tab::Console;
        }
    });
}

fn player_count(players: &[String]) -> String {
    if players.is_empty() {
        String::new()
    } else {
        trf!(" · {} en ligne", " · {} online", players.len())
    }
}

/// Ligne d'informations : port, RAM, durée, joueurs.
fn facts(s: &ServerSummary, d: &ServerDetail) -> String {
    let port = match (s.port, s.flavor == FlavorKind::Hytale) {
        (Some(p), true) => format!("{p} UDP"),
        (Some(p), false) => p.to_string(),
        (None, _) => "25565".to_owned(),
    };
    let ram = d.rss_mb.map_or_else(|| "—".to_owned(), |r| r.to_string());
    let uptime = d
        .uptime_secs
        .map(|up| format!(" · {}h{:02}", up / 3600, (up % 3600) / 60))
        .unwrap_or_default();
    let players = player_count(&s.players);
    // Horizon n'est pas une JVM : pas de mémoire maximale.
    if s.flavor == FlavorKind::Horizon {
        return trf!(
            "Port {port} · RAM {ram} Mio{uptime}{players}",
            "Port {port} · RAM {ram} MiB{uptime}{players}"
        );
    }
    trf!(
        "Port {port} · RAM {ram} / {} Mio{uptime}{players}",
        "Port {port} · RAM {ram} / {} MiB{uptime}{players}",
        d.config.memory.max_mb()
    )
}

/// Champ de commande et bouton « Envoyer » ; renvoie la commande validée.
fn command_input(
    view: &mut ServerView,
    ui: &mut egui::Ui,
    editable: bool,
    sendable: bool,
    is_hytale: bool,
) -> Option<String> {
    let mut out = None;
    ui.horizontal(|ui| {
        let edit = ui.add_enabled(
            editable,
            egui::TextEdit::singleline(&mut view.console.input)
                .hint_text(if is_hytale {
                    tr!("Commande", "Command")
                } else {
                    tr!(
                        "Commande (say, op, gamerule…)",
                        "Command (say, op, gamerule…)"
                    )
                })
                .font(egui::TextStyle::Monospace)
                .desired_width((ui.available_width() - 110.0).max(80.0)),
        );
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let send = ui
            .add_enabled(sendable, theme::primary(tr!("Envoyer", "Send")))
            .clicked();
        if (enter || send) && sendable && !view.console.input.trim().is_empty() {
            out = Some(std::mem::take(&mut view.console.input));
        }
    });
    out
}

/// Explication du plantage : d'office après un plantage, sur demande serveur arrêté.
fn crash_card(view: &mut ServerView, ui: &mut egui::Ui, ops: &mut Ops<'_>, s: &ServerSummary) {
    if !ops.supports("crash_diagnosis") {
        return;
    }
    if s.state.is_alive() {
        view.crash.invalidate();
        view.crash_open = false;
        return;
    }
    let crashed = matches!(s.state, mcsm_core::model::RunState::Crashed { .. });
    if !crashed && !view.crash_open {
        if ui
            .add(theme::button(tr!(
                "Analyser le dernier plantage",
                "Analyse the last crash"
            )))
            .clicked()
        {
            view.crash_open = true;
        }
        return;
    }
    let link = ops.host.link();
    let role = ops.role;
    let can = move |op: &str| role.is_some_and(|r| r.allows_op(op));
    let mut action = None;
    theme::card()
        .stroke(Stroke::new(1.0, theme::ERR))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            action = view
                .crash
                .show(ui, &s.id.0, &can, move |req| link.call_dedicated(&req));
        });
    ui.add_space(6.0);
    match action {
        Some(mcsm_widgets::CrashAction::Send(req, ok)) => {
            ops.send(req, ok, Refresh::Content);
            view.crash.invalidate();
        }
        Some(mcsm_widgets::CrashAction::Open(section)) => {
            view.tab = match section {
                mcsm_widgets::CrashSection::Config => Tab::Config,
                mcsm_widgets::CrashSection::Content { query } => {
                    view.search.query = query;
                    Tab::Content
                }
                mcsm_widgets::CrashSection::Backups => Tab::Backups,
                mcsm_widgets::CrashSection::Resources => Tab::Resources,
            };
        }
        None => {}
    }
}

fn console(view: &mut ServerView, ui: &mut egui::Ui, ops: &mut Ops<'_>, s: &ServerSummary) {
    crash_card(view, ui, ops, s);
    let can_send = ops.can("send_command") && s.state.is_alive();
    let server = s.id.0.as_str();
    let is_hytale = s.flavor == FlavorKind::Hytale;
    if is_hytale && let Some(detail) = view.detail.value() {
        hytale::auth_banner(ui, ops, server, s.state.is_alive(), detail);
    }
    let problem = blocked(&view.console.input, ops.can("hytale_login"));
    let mut to_send: Vec<String> = Vec::new();
    // Saisie en haut : le clavier virtuel ne la recouvre pas.
    to_send.extend(command_input(
        view,
        ui,
        can_send,
        can_send && problem.is_none(),
        is_hytale,
    ));
    if let Some(problem) = problem {
        ui.label(RichText::new(problem.message()).small().color(theme::WARN));
    }
    // Raccourcis propres à Minecraft (Hytale a ses propres commandes).
    if !is_hytale {
        ui.horizontal_wrapped(|ui| {
            to_send.extend(
                QUICK_COMMANDS
                    .iter()
                    .filter(|cmd| {
                        ui.add_enabled(can_send, egui::Button::new(theme::muted(**cmd)))
                            .clicked()
                    })
                    .map(|cmd| (*cmd).to_owned()),
            );
        });
    }
    for command in to_send {
        let ok = format!("› {command}");
        ops.send(
            Request::SendCommand {
                server: server.to_owned(),
                command,
                no_wait: true,
            },
            &ok,
            Refresh::State,
        );
    }
    egui::Frame::new()
        .fill(theme::BG_DEEP)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height());
            if view.console.history.lines().is_empty() {
                ui.label(theme::muted(if s.state.is_alive() {
                    tr!(
                        "En attente de la sortie du serveur…",
                        "Waiting for the server output…"
                    )
                } else {
                    tr!(
                        "Console vide — démarre le serveur pour voir sa sortie ici.",
                        "Empty console — start the server to see its output here."
                    )
                }));
                return;
            }
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for line in view.console.history.lines() {
                        let color = match (line.stream, logparse::level(&line.text)) {
                            (Stream::Mcsm, _) => theme::ACCENT,
                            (_, Level::Error) => theme::ERR,
                            (_, Level::Warn) => theme::WARN,
                            (Stream::Err, Level::Info) => theme::MUTED,
                            (Stream::Out, Level::Info) => theme::TEXT,
                        };
                        ui.label(RichText::new(&line.text).monospace().color(color));
                    }
                });
        });
}

fn config(view: &mut ServerView, ui: &mut egui::Ui, ops: &mut Ops<'_>) {
    let admin = ops.can("update_settings");
    let server = view.id.clone();
    let eula = view.detail.value().is_none_or(|d| d.eula_accepted);
    let alive = view
        .detail
        .value()
        .is_some_and(|d| d.summary.state.is_alive());
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !eula {
                theme::card()
                    .stroke(Stroke::new(1.0, theme::WARN))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(tr!(
                                "⚠ EULA Minecraft non acceptée",
                                "⚠ Minecraft EULA not accepted"
                            ))
                            .color(theme::WARN)
                            .strong(),
                        );
                        ui.label(tr!(
                            "Le serveur ne démarrera pas sans l'EULA de Mojang.",
                            "The server will not start without Mojang's EULA."
                        ));
                        ui.hyperlink_to(
                            tr!("Lire l'EULA", "Read the EULA"),
                            "https://aka.ms/MinecraftEULA",
                        );
                        if ui
                            .add_enabled(
                                admin,
                                theme::primary(tr!(
                                    "J'ai lu et j'accepte l'EULA",
                                    "I have read and accept the EULA"
                                )),
                            )
                            .clicked()
                        {
                            ops.send(
                                Request::AcceptEula {
                                    server: server.clone(),
                                },
                                tr!("EULA acceptée", "EULA accepted"),
                                Refresh::State,
                            );
                        }
                    });
            }
            if let Some(e) = view.props.error() {
                theme::error_card(
                    ui,
                    tr!("Configuration illisible", "Unreadable configuration"),
                    e,
                );
            }
            let Some(form) = view.form.as_mut() else {
                ui.spinner();
                return;
            };
            if !admin {
                ui.label(theme::muted(tr!(
                    "Lecture seule : un code Admin est nécessaire pour modifier la configuration.",
                    "Read-only: an Admin code is needed to change the configuration."
                )));
            }
            ui.add_enabled_ui(admin, |ui| {
                if let Some(detail) = view.detail.value() {
                    missing_java_card(ui, ops, detail);
                }
                if let Some(h) = form.hytale.as_mut() {
                    hytale::config_card(ui, h, ops, &server, alive);
                }
                if form.horizon.is_some() {
                    horizon_card(ui, form, ops, &server, alive);
                } else {
                    launch_card(ui, form, ops, &server);
                }
                properties_card(ui, form, ops, &server);
            });
            let name = view.detail.value().map(|d| d.summary.name.clone());
            if let Some(name) = &name
                && ops.can("duplicate_server")
                && ops.supports("duplicate")
            {
                ui.add_space(12.0);
                duplicate_card(ui, &mut view.duplicate, ops, &server, name);
            }
            if ops.can("delete_server")
                && let Some(name) = &name
            {
                ui.add_space(12.0);
                delete_card(ui, &mut view.delete, ops, &server, name, alive);
            }
        });
}

/// Copie du serveur sur l'hôte : nom et monde.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DuplicateForm {
    name: String,
    with_world: bool,
}

impl DuplicateForm {
    fn new(name: &str) -> Self {
        Self {
            name: trf!("{name} (copie)", "{name} (copy)"),
            with_world: true,
        }
    }

    fn request(&self, server: &str) -> Option<Request> {
        let name = self.name.trim();
        (!name.is_empty()).then(|| Request::DuplicateServer {
            server: server.to_owned(),
            name: name.to_owned(),
            fresh_world: !self.with_world,
        })
    }
}

fn duplicate_card(
    ui: &mut egui::Ui,
    form: &mut Option<DuplicateForm>,
    ops: &mut Ops<'_>,
    server: &str,
    name: &str,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr!("Dupliquer ce serveur", "Duplicate this server")).strong());
        let Some(state) = form.as_mut() else {
            ui.label(theme::muted(tr!(
                "Copie sur le même PC, pour tester sans toucher à l'original. Possible même s'il tourne.",
                "Copy on the same PC, to test without touching the original. Works even while it runs."
            )));
            if ui.add(theme::button(tr!("Dupliquer…", "Duplicate…"))).clicked() {
                *form = Some(DuplicateForm::new(name));
            }
            return;
        };
        ui.label(tr!("Nom de la copie :", "Name of the copy:"));
        ui.add(egui::TextEdit::singleline(&mut state.name).desired_width(f32::INFINITY));
        ui.checkbox(&mut state.with_world, tr!("Copier le monde", "Copy the world"));
        ui.label(theme::muted(tr!(
            "La copie arrive arrêtée, sur un port libre, planning coupé. Identifiants Hytale non copiés.",
            "The copy arrives stopped, on a free port, schedule off. Hytale credentials are not copied."
        )));
        let request = state.request(server);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(request.is_some(), theme::primary(tr!("Dupliquer", "Duplicate")))
                .clicked()
                && let Some(request) = request
            {
                ops.send(request, tr!("Serveur dupliqué", "Server duplicated"), Refresh::State);
                *form = None;
            } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                *form = None;
            }
        });
    });
}

/// Saisie de la suppression : le nom tapé doit être exactement celui du serveur.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct DeleteForm {
    typed: String,
    files: bool,
}

impl DeleteForm {
    fn request(&self, server: &str, name: &str, alive: bool) -> Option<Request> {
        (!alive && self.typed.trim() == name).then(|| Request::DeleteServer {
            server: server.to_owned(),
            delete_files: self.files,
        })
    }
}

fn delete_card(
    ui: &mut egui::Ui,
    form: &mut Option<DeleteForm>,
    ops: &mut Ops<'_>,
    server: &str,
    name: &str,
    alive: bool,
) {
    theme::card().stroke(Stroke::new(1.0, theme::ERR)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr!("Supprimer ce serveur", "Delete this server")).strong());
        let Some(state) = form.as_mut() else {
            if ui.add(theme::danger(tr!("Supprimer…", "Delete…"))).clicked() {
                *form = Some(DeleteForm::default());
            }
            return;
        };
        if alive {
            ui.label(RichText::new(tr!("Arrête d'abord le serveur.", "Stop the server first.")).color(theme::WARN));
        }
        ui.label(trf!(
            "Tape « {name} » pour confirmer :",
            "Type “{name}” to confirm:"
        ));
        ui.add(egui::TextEdit::singleline(&mut state.typed).desired_width(f32::INFINITY));
        ui.checkbox(
            &mut state.files,
            tr!(
                "Supprimer aussi ses fichiers (mondes compris) — irréversible",
                "Also delete its files (worlds included) — irreversible"
            ),
        );
        ui.label(theme::muted(tr!(
            "Sinon, le serveur est seulement retiré de MCSM. Un serveur importé depuis un autre dossier n'est jamais supprimé du disque.",
            "Otherwise the server is only removed from MCSM. A server imported from another folder is never deleted from disk."
        )));
        let request = state.request(server, name, alive);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(request.is_some(), theme::danger(tr!("Supprimer", "Delete")))
                .clicked()
                && let Some(request) = request
            {
                ops.send(request, tr!("Serveur retiré", "Server removed"), Refresh::Removed);
                *form = None;
            } else if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                *form = None;
            }
        });
    });
}

/// Java requis absent de l'hôte : proposer de le télécharger (Adoptium, côté hôte).
fn missing_java_card(ui: &mut egui::Ui, ops: &mut Ops<'_>, detail: &ServerDetail) {
    let Some(major) = detail.config.java_major.filter(|_| detail.java.is_none()) else {
        return;
    };
    theme::card()
        .stroke(Stroke::new(1.0, theme::WARN))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(trf!(
                    "⚠ Java {major} n'est pas installé sur l'hôte",
                    "⚠ Java {major} is not installed on the host"
                ))
                .strong()
                .color(theme::WARN),
            );
            ui.label(theme::muted(tr!(
                "Le serveur ne peut pas démarrer. L'hôte peut télécharger un JDK Temurin \
                 (Adoptium, ~200 Mo) dans le dossier de MCSM.",
                "The server cannot start. The host can download a Temurin JDK \
                 (Adoptium, ~200 MB) into MCSM's folder."
            )));
            if ui
                .add(theme::primary(&trf!(
                    "⬇ Télécharger Java {major}",
                    "⬇ Download Java {major}"
                )))
                .clicked()
            {
                ops.send(
                    Request::InstallJava { major },
                    &trf!("Java {major} installé", "Java {major} installed"),
                    Refresh::State,
                );
            }
        });
    ui.add_space(6.0);
}

fn launch_card(ui: &mut egui::Ui, form: &mut ConfigForm, ops: &mut Ops<'_>, server: &str) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr!("Lancement", "Launch"))
                .strong()
                .color(theme::ACCENT),
        );
        // Curseurs sur toute la largeur : plus précis au doigt.
        ui.spacing_mut().slider_width = (ui.available_width() - 130.0).max(120.0);
        ui.label(tr!("Mémoire max", "Max memory"));
        ui.add(
            // Une valeur plus grande, réglée sur le PC, reste telle quelle.
            egui::Slider::new(&mut form.max_mb, 512..=form.loaded.1.max(32_768))
                .clamping(egui::SliderClamping::Edits)
                .step_by(256.0)
                .suffix(tr!(" Mio", " MiB")),
        );
        ui.label(tr!("Mémoire min", "Min memory"));
        ui.add(
            egui::Slider::new(&mut form.min_mb, 256..=form.loaded.1.max(32_768))
                .clamping(egui::SliderClamping::Edits)
                .step_by(256.0)
                .suffix(tr!(" Mio", " MiB")),
        );
        form.min_mb = form.min_mb.min(form.max_mb);
        if form.hytale.is_some() && form.max_mb < hytale::MIN_MEMORY_MB {
            ui.label(
                RichText::new(tr!(
                    "Hytale demande au moins 4 Gio.",
                    "Hytale needs at least 4 GiB."
                ))
                .small()
                .color(theme::WARN),
            );
        }
        ui.checkbox(
            &mut form.auto_restart,
            tr!("Relancer après un crash", "Restart after a crash"),
        );
        if ui
            .add(theme::primary(tr!(
                "Enregistrer le lancement",
                "Save launch settings"
            )))
            .clicked()
        {
            let (min_memory_mb, max_memory_mb) = form.changed_memory();
            ops.send(
                Request::UpdateSettings {
                    server: server.to_owned(),
                    min_memory_mb,
                    max_memory_mb,
                    java_path: None,
                    jvm_args: None,
                    auto_restart: form.changed_restart(),
                },
                tr!(
                    "Lancement enregistré (appliqué au prochain démarrage)",
                    "Launch settings saved (applied on next start)"
                ),
                Refresh::Config,
            );
        }
    });
    ui.add_space(6.0);
}

/// Horizon : pas de mémoire ni de Java, mais une version à mettre à jour (serveur arrêté).
fn horizon_card(
    ui: &mut egui::Ui,
    form: &mut ConfigForm,
    ops: &mut Ops<'_>,
    server: &str,
    alive: bool,
) {
    let Some((tag, previous)) = form.horizon.clone() else {
        return;
    };
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Horizon").strong().color(theme::ACCENT));
        ui.label(trf!("Version : {tag}", "Version: {tag}"));
        ui.checkbox(
            &mut form.auto_restart,
            tr!("Relancer après un crash", "Restart after a crash"),
        );
        if ui.add(theme::button(tr!("Enregistrer", "Save"))).clicked() {
            ops.send(
                Request::UpdateSettings {
                    server: server.to_owned(),
                    min_memory_mb: None,
                    max_memory_mb: None,
                    java_path: None,
                    jvm_args: None,
                    auto_restart: form.changed_restart(),
                },
                tr!("Enregistré", "Saved"),
                Refresh::Config,
            );
        }
        if alive {
            ui.label(theme::muted(tr!(
                "Arrête le serveur pour changer de version.",
                "Stop the server to change version."
            )));
        }
        ui.add_enabled_ui(!alive && ops.can("update_horizon"), |ui| {
            if ui
                .add(
                    theme::primary(tr!("Mettre à jour Horizon", "Update Horizon"))
                        .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
                )
                .clicked()
            {
                ops.send(
                    Request::UpdateHorizon {
                        server: server.to_owned(),
                        rollback: false,
                    },
                    tr!("Horizon mis à jour", "Horizon updated"),
                    Refresh::Config,
                );
            }
            if let Some(previous) = &previous
                && ui
                    .add(theme::button(&trf!(
                        "Revenir à {previous}",
                        "Back to {previous}"
                    )))
                    .clicked()
            {
                ops.send(
                    Request::UpdateHorizon {
                        server: server.to_owned(),
                        rollback: true,
                    },
                    tr!("Version précédente rétablie", "Previous version restored"),
                    Refresh::Config,
                );
            }
        });
    });
    ui.add_space(6.0);
}

fn properties_card(ui: &mut egui::Ui, form: &mut ConfigForm, ops: &mut Ops<'_>, server: &str) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        let file = if form.hytale.is_some() {
            mcsm_core::hytale::CONFIG
        } else if form.horizon.is_some() {
            mcsm_core::horizon::SETTINGS_FILE
        } else {
            "server.properties"
        };
        ui.label(RichText::new(file).strong().color(theme::ACCENT));
        if form.props.is_empty() {
            ui.label(theme::muted(tr!(
                "Fichier généré au premier démarrage.",
                "File generated on first start."
            )));
            return;
        }
        ui.add(
            egui::TextEdit::singleline(&mut form.filter)
                .hint_text(if form.hytale.is_some() {
                    tr!("Filtrer (MaxPlayers, MOTD…)", "Filter (MaxPlayers, MOTD…)")
                } else {
                    tr!(
                        "Filtrer (motd, pvp, difficulty…)",
                        "Filter (motd, pvp, difficulty…)"
                    )
                })
                .desired_width(f32::INFINITY),
        );
        let filter = form.filter.trim().to_ascii_lowercase();
        for (key, value) in form
            .props
            .iter_mut()
            .filter(|(k, _)| filter.is_empty() || k.to_ascii_lowercase().contains(&filter))
        {
            ui.separator();
            if value == MASKED {
                // Secret (mot de passe RCON, jeton…) masqué par l'hôte pour ce rôle : jamais
                // renvoyé, puisque seules les clés modifiées sont enregistrées.
                ui.label(RichText::new(key.as_str()).monospace().small());
                ui.label(theme::muted(tr!(
                    "masqué par l'hôte (code Admin requis)",
                    "masked by the host (Admin code required)"
                )));
            } else if value == "true" || value == "false" {
                let mut on = value == "true";
                if ui
                    .checkbox(&mut on, RichText::new(key.as_str()).monospace())
                    .changed()
                {
                    *value = on.to_string();
                }
            } else {
                ui.label(RichText::new(key.as_str()).monospace().small());
                ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
            }
        }
        let changed: BTreeMap<String, String> = form
            .props
            .iter()
            .filter(|(k, v)| form.original.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        ui.separator();
        let label = match changed.len() {
            0 => tr!("Aucune modification", "No change").to_owned(),
            1 => tr!("Enregistrer 1 modification", "Save 1 change").to_owned(),
            n => trf!("Enregistrer {n} modifications", "Save {n} changes"),
        };
        if ui
            .add_enabled(!changed.is_empty(), theme::primary(&label))
            .clicked()
        {
            ops.send(
                Request::SetProperties {
                    server: server.to_owned(),
                    properties: changed,
                },
                tr!(
                    "Propriétés enregistrées (appliquées au prochain redémarrage)",
                    "Properties saved (applied on next restart)"
                ),
                Refresh::Config,
            );
        }
    });
}

fn players(view: &mut ServerView, ui: &mut egui::Ui, ops: &mut Ops<'_>, server: &ServerSummary) {
    let supported = ops.supports("players");
    if supported {
        let (host, server) = (ops.host.clone(), view.id.clone());
        view.history.tick(ops.ctx, move || {
            host.call(&Request::PlayerHistory { server })
        });
        let (host, server) = (ops.host.clone(), view.id.clone());
        view.overview.tick(ops.ctx, move || {
            host.call(&Request::PlayerOverview { server })
        });
        if let Some(error) = view.history.error() {
            ui.colored_label(theme::ERR, error);
        } else if view.history.value().is_none() {
            ui.spinner();
        }
    } else {
        ui.label(tr!(
            "Mets à jour MCSM sur l’hôte pour gérer les joueurs et voir l’historique.",
            "Update MCSM on the host for player actions and history."
        ));
    }
    let manage = supported && ops.can("player_action");
    if let Some(req) = view.players.show(
        ui,
        server,
        manage,
        view.history.value().map(Vec::as_slice),
        view.overview.value(),
    ) {
        view.overview.invalidate();
        ops.send(req, tr!("Commande envoyée", "Command sent"), Refresh::State);
    }
}

fn content(view: &mut ServerView, ui: &mut egui::Ui, ops: &mut Ops<'_>) {
    let Some(kind) = view.detail.value().map(|d| d.content) else {
        ui.spinner();
        return;
    };
    let Some(kind) = kind else {
        ui.label(tr!(
            "Ce serveur n'accepte ni mods ni plugins (vanilla).",
            "This server accepts neither mods nor plugins (vanilla)."
        ));
        return;
    };
    let noun = kind.dir();
    let admin = ops.can("install_content");
    let is_hytale = view
        .detail
        .value()
        .is_some_and(|d| d.summary.flavor == FlavorKind::Hytale);
    let server = view.id.clone();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            theme::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(trf!("Installés ({noun}/)", "Installed ({noun}/)"))
                        .strong()
                        .color(theme::ACCENT),
                );
                if !is_hytale
                    && ops.supports("mod_updates")
                    && let (Some(items), Some(detail)) = (view.content.value(), view.detail.value())
                {
                    let link = ops.host.link();
                    if view
                        .updates
                        .show(ui, &detail.summary, items, admin, move |req| {
                            link.call_dedicated(&req)
                        })
                    {
                        view.content.invalidate();
                    }
                }
                if let Some(e) = view.content.error() {
                    ui.label(RichText::new(e).color(theme::ERR).small());
                }
                match view.content.value() {
                    None => {
                        ui.spinner();
                    }
                    Some(items) if items.is_empty() => {
                        ui.label(theme::muted(tr!(
                            "Rien d'installé pour l'instant.",
                            "Nothing installed yet."
                        )));
                    }
                    Some(items) => {
                        for item in items {
                            if let Some(act) = installed_row(ui, item, view.confirm.as_ref(), admin)
                            {
                                apply(act, &server, &mut view.confirm, ops);
                            }
                        }
                    }
                }
            });
            ui.add_space(6.0);
            if is_hytale {
                // Modrinth ne distribue pas de mods Hytale ; sur Android, choisir un fichier
                // demanderait l'accès au stockage partagé, que l'application ne réclame pas.
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(tr!("Ajouter un mod Hytale", "Add a Hytale mod"))
                            .strong()
                            .color(theme::ACCENT),
                    );
                    ui.label(theme::muted(tr!(
                        "Modrinth ne distribue pas de mods Hytale. Ajoute les .zip / .jar \
                         (CurseForge…) depuis MCSM sur un PC, avec « Ajouter un fichier… ». \
                         Tu peux ensuite les activer, désactiver ou retirer d'ici.",
                        "Modrinth does not distribute Hytale mods. Add the .zip / .jar \
                         (CurseForge…) from MCSM on a PC, with “Add a file…”. \
                         You can then enable, disable or remove them from here."
                    )));
                });
            } else {
                let horizon = view
                    .detail
                    .value()
                    .is_some_and(|d| d.summary.flavor == FlavorKind::Horizon);
                search_card(ui, &mut view.search, ops, &server, admin, horizon);
            }
        });
}

/// Geste sur un élément installé.
enum ContentAct {
    Toggle { file: String, enabled: bool },
    AskRemove(String),
    Remove(String),
    Cancel,
}

fn installed_row(
    ui: &mut egui::Ui,
    item: &ContentItem,
    confirm: Option<&Confirm>,
    admin: bool,
) -> Option<ContentAct> {
    let mut act = None;
    ui.separator();
    ui.label(RichText::new(&item.file).monospace().small());
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::muted(size(item.size_bytes)));
        let mut enabled = item.enabled;
        if ui
            .add_enabled(
                admin,
                egui::Checkbox::new(&mut enabled, tr!("actif", "active")),
            )
            .changed()
        {
            act = Some(ContentAct::Toggle {
                file: item.file.clone(),
                enabled,
            });
        }
        if confirm == Some(&Confirm::Remove(item.file.clone())) {
            if ui.add(theme::danger(tr!("Supprimer", "Delete"))).clicked() {
                act = Some(ContentAct::Remove(item.file.clone()));
            }
            if ui.add(theme::button(tr!("Annuler", "Cancel"))).clicked() {
                act = Some(ContentAct::Cancel);
            }
        } else if ui
            .add_enabled(admin, theme::button(tr!("Retirer…", "Remove…")))
            .clicked()
        {
            act = Some(ContentAct::AskRemove(item.file.clone()));
        }
    });
    act
}

fn apply(act: ContentAct, server: &str, confirm: &mut Option<Confirm>, ops: &mut Ops<'_>) {
    let server = server.to_owned();
    match act {
        ContentAct::Toggle { file, enabled } => {
            let msg = if enabled {
                tr!("Activé", "Enabled")
            } else {
                tr!("Désactivé", "Disabled")
            };
            ops.send(
                Request::SetContentEnabled {
                    server,
                    file,
                    enabled,
                },
                msg,
                Refresh::Content,
            );
        }
        ContentAct::AskRemove(file) => *confirm = Some(Confirm::Remove(file)),
        ContentAct::Remove(file) => {
            ops.send(
                Request::RemoveContent { server, file },
                tr!("Supprimé", "Deleted"),
                Refresh::Content,
            );
            *confirm = None;
        }
        ContentAct::Cancel => *confirm = None,
    }
}

fn search_card(
    ui: &mut egui::Ui,
    search: &mut Search,
    ops: &mut Ops<'_>,
    server: &str,
    admin: bool,
    horizon: bool,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(if horizon {
                tr!(
                    "Ajouter depuis le registre Horizon",
                    "Add from the Horizon registry"
                )
            } else {
                tr!("Ajouter depuis Modrinth", "Add from Modrinth")
            })
            .strong()
            .color(theme::ACCENT),
        );
        let edit = ui.add(
            egui::TextEdit::singleline(&mut search.query)
                .hint_text(if horizon {
                    tr!("Rechercher (salvage, lights…)", "Search (salvage, lights…)")
                } else {
                    tr!("Rechercher (Chunky, Lithium…)", "Search (Chunky, Lithium…)")
                })
                .desired_width(f32::INFINITY),
        );
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ready = !search.query.trim().is_empty() && !search.task.is_running();
        if (ui
            .add_enabled(ready, theme::button(tr!("Rechercher", "Search")))
            .clicked()
            || enter)
            && ready
        {
            let (host, req) = (
                ops.host.clone(),
                Request::SearchContent {
                    server: server.to_owned(),
                    query: search.query.trim().to_owned(),
                },
            );
            search.task = Task::spawn(ops.ctx, move || host.call(&req));
        }
        if search.task.is_running() {
            ui.spinner();
        }
        match &search.hits {
            Some(Err(e)) => {
                ui.label(RichText::new(e.as_str()).color(theme::ERR).small());
            }
            Some(Ok(hits)) if hits.is_empty() => {
                ui.label(theme::muted(tr!(
                    "Aucun résultat compatible avec ce serveur.",
                    "No result compatible with this server."
                )));
            }
            Some(Ok(hits)) => {
                for hit in hits {
                    ui.separator();
                    ui.label(RichText::new(&hit.title).strong());
                    ui.label(theme::muted(&hit.description));
                    ui.horizontal(|ui| {
                        ui.label(theme::muted(trf!(
                            "{} téléchargements",
                            "{} downloads",
                            hit.downloads
                        )));
                        if ui
                            .add_enabled(admin, theme::primary(tr!("Installer", "Install")))
                            .clicked()
                        {
                            ops.send(
                                Request::InstallContent {
                                    server: server.to_owned(),
                                    project: hit.project_id.clone(),
                                },
                                &trf!(
                                    "{} installé (redémarre pour le charger)",
                                    "{} installed (restart to load it)",
                                    hit.title
                                ),
                                Refresh::Content,
                            );
                        }
                    });
                }
            }
            None => {}
        }
    });
}

/// Taille lisible, sans conversion flottante.
pub fn size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes < MIB {
        trf!("{} Kio", "{} KiB", bytes / KIB)
    } else {
        let tenths = bytes.saturating_mul(10) / MIB;
        trf!("{}.{} Mio", "{}.{} MiB", tenths / 10, tenths % 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplication_needs_a_name_and_keeps_the_world_by_default() {
        let mut form = DuplicateForm::new("Survie");
        assert_eq!(
            form.request("survie"),
            Some(Request::DuplicateServer {
                server: "survie".into(),
                name: tr!("Survie (copie)", "Survie (copy)").into(),
                fresh_world: false,
            })
        );
        form.with_world = false;
        form.name = "  Essai  ".into();
        assert!(matches!(
            form.request("survie"),
            Some(Request::DuplicateServer { name, fresh_world: true, .. }) if name == "Essai"
        ));
        form.name = "   ".into();
        assert_eq!(form.request("survie"), None);
    }

    #[test]
    fn deletion_needs_the_exact_name_and_a_stopped_server() {
        let mut form = DeleteForm::default();
        assert_eq!(form.request("srv", "Survie", false), None);
        form.typed = "survie".into();
        assert_eq!(form.request("srv", "Survie", false), None);
        form.typed = " Survie ".into();
        assert_eq!(form.request("srv", "Survie", true), None);
        assert_eq!(
            form.request("srv", "Survie", false),
            Some(Request::DeleteServer {
                server: "srv".into(),
                delete_files: false
            })
        );
        form.files = true;
        assert!(matches!(
            form.request("srv", "Survie", false),
            Some(Request::DeleteServer {
                delete_files: true,
                ..
            })
        ));
    }

    #[test]
    fn players_actions_and_history_are_reachable_in_landscape() {
        use mcsm_core::model::{RunState, ServerId};
        use mcsm_core::remote::{Profile, Role};

        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let host = Host::new(Profile {
            name: "PC".into(),
            address: "127.0.0.1:invalide".into(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        });
        let summary = ServerSummary {
            id: ServerId::from("test"),
            name: "Test".into(),
            mc_version: "1.21".into(),
            flavor: FlavorKind::Fabric,
            loader_version: None,
            state: RunState::Running,
            players: vec!["Alex".into()],
            port: None,
            dir: std::path::PathBuf::new(),
        };
        let mut view = ServerView::new(summary.id.0.clone());
        view.tab = Tab::Players;
        view.history = Live::loaded(vec![mcsm_core::players::PlayerEvent {
            name: "Sam".into(),
            joined: false,
            at: 1_700_000_000,
        }]);
        let mut ops = Ops {
            ctx: &ctx,
            host: &host,
            role: Some(Role::Operator),
            features: &["players".into()],
            actions: &mut Vec::new(),
        };
        let mut missing = vec!["Alex", tr!("Choisir une action", "Choose an action"), "Sam"];
        // 640 × 360 pt moins les barres système (88 pt) et celle de l'hôte (60 pt).
        for _ in 0..40 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 212.0),
                )),
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(300.0, 110.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -16.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            let frame = ctx.run_ui(input, |ui| show(&mut view, ui, &mut ops, Some(&summary)));
            for shape in &frame.shapes {
                if let egui::Shape::Text(text) = &shape.shape
                    && shape
                        .clip_rect
                        .contains_rect(egui::Rect::from_min_size(text.pos, text.galley.size()))
                {
                    missing.retain(|label| *label != text.galley.text());
                }
            }
            frame.drop_without_applying_deltas();
        }
        assert!(missing.is_empty(), "hors écran : {missing:?}");
    }

    #[test]
    fn large_rosters_leave_room_for_the_players_tab() {
        let players: Vec<_> = (0..100).map(|i| format!("Player{i}")).collect();
        let header = player_count(&players);
        assert!(header.contains("100"));
        assert!(header.len() < 32);
    }

    #[test]
    fn mobile_console_limits_text_before_the_line_limit() {
        let mut console = Console::default();
        for seq in 1..=550 {
            console.history.extend([LogLine {
                seq,
                stream: Stream::Err,
                text: "x".repeat(16 * 1024),
            }]);
        }
        let bytes: usize = console
            .history
            .lines()
            .iter()
            .map(|line| line.text.capacity())
            .sum();
        assert!(bytes <= 8 * 1024 * 1024, "{bytes}");
        assert_eq!(console.history.last_seq(), 550);
    }

    #[test]
    fn commands_follow_host_rules() {
        assert_eq!(blocked("say salut", false), None);
        assert_eq!(blocked("auth login device", true), None);
        assert_eq!(blocked("auth login device", false), Some(Blocked::Auth));
        for sneaky in [
            "say a\nop Griefer",
            "say a\rstop",
            "say \u{2028}stop",
            "say \u{1b}[m",
        ] {
            assert_eq!(
                blocked(sneaky, true),
                Some(Blocked::ControlChars),
                "{sneaky:?}"
            );
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(size(512), "0 Kio");
        assert_eq!(size(300 * 1024), "300 Kio");
        assert_eq!(size(1024 * 1024), "1.0 Mio");
        assert_eq!(size(15 * 1024 * 1024 / 10), "1.5 Mio");
    }

    fn config_view(ctx: &egui::Context, max_mb: u32) -> ServerView {
        let mut view = ServerView::new("srv".into());
        load_config(&mut view, ctx, max_mb, "salut");
        view
    }

    /// Répond comme l'hôte aux deux lectures du formulaire, puis le construit.
    fn load_config(view: &mut ServerView, ctx: &egui::Context, max_mb: u32, motd: &str) {
        use mcsm_core::model::{Flavor, Launch, Memory, RunState, ServerConfig, ServerId};
        let detail = ServerDetail {
            summary: ServerSummary {
                id: ServerId("srv".into()),
                name: "Srv".into(),
                mc_version: "1.21.1".into(),
                flavor: FlavorKind::Vanilla,
                loader_version: None,
                state: RunState::Stopped,
                players: Vec::new(),
                port: None,
                dir: "/srv".into(),
            },
            config: ServerConfig {
                name: "Srv".into(),
                mc_version: "1.21.1".into(),
                flavor: Flavor::Vanilla,
                launch: Launch::Jar {
                    jar: "server.jar".into(),
                },
                java_major: None,
                java_path: None,
                memory: Memory::new(1024, max_mb).unwrap(),
                jvm_args: Vec::new(),
                auto_restart: false,
                cpu: mcsm_core::model::CpuAllocation::default(),
                backup: mcsm_core::model::BackupPolicy::default(),
                schedule: Vec::new(),
            },
            eula_accepted: true,
            rss_mb: None,
            uptime_secs: None,
            java: None,
            content: None,
            auth_url: None,
            auth_status: None,
        };
        let props = BTreeMap::from([
            ("motd".to_owned(), motd.to_owned()),
            ("pvp".to_owned(), "true".to_owned()),
        ]);
        for _ in 0..2 {
            let (detail, props) = (detail.clone(), props.clone());
            view.detail.tick(ctx, move || Ok(detail));
            view.props.tick(ctx, move || Ok(props));
            std::thread::sleep(Duration::from_millis(50));
        }
        view.detail.invalidate();
        view.build_form();
    }

    fn show_launch_card(ctx: &egui::Context, form: &mut ConfigForm) {
        let host = Host::new(mcsm_core::remote::Profile {
            name: "PC".into(),
            address: "127.0.0.1:invalide".into(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        });
        let mut actions = Vec::new();
        for _ in 0..3 {
            let mut ops = Ops {
                ctx,
                host: &host,
                role: Some(mcsm_core::remote::Role::Admin),
                features: &[],
                actions: &mut actions,
            };
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 800.0),
                )),
                ..egui::RawInput::default()
            };
            ctx.run_ui(input, |ui| launch_card(ui, form, &mut ops, "srv"))
                .drop_without_applying_deltas();
        }
    }

    /// Ouvrir l'onglet ramenait 48 Gio à 32, puis l'enregistrait avec le reste.
    #[test]
    fn a_big_memory_set_on_the_pc_is_left_alone() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        for max_mb in [49_152, 6_000] {
            let mut view = config_view(&ctx, max_mb);
            let form = view.form.as_mut().unwrap();
            show_launch_card(&ctx, form);
            assert_eq!((form.min_mb, form.max_mb), (1024, max_mb));
        }
    }

    /// Enregistrer une carte effaçait ce qui était saisi dans les autres.
    #[test]
    fn saving_one_card_keeps_what_is_typed_in_the_others() {
        let ctx = egui::Context::default();
        let mut view = config_view(&ctx, 4096);
        let form = view.form.as_mut().unwrap();
        form.max_mb = 8192;
        form.props.insert("motd".into(), "bonjour".into());
        view.refresh(Refresh::Config);
        // L'hôte a enregistré la mémoire ; `pvp` a changé ailleurs entre-temps.
        load_config(&mut view, &ctx, 8192, "salut");
        let form = view.form.as_ref().unwrap();
        assert_eq!(form.props["motd"], "bonjour");
        assert_eq!(form.original["motd"], "salut");
        assert_eq!(form.max_mb, 8192);
    }

    /// Enregistrer la mémoire renvoyait aussi l'ancien redémarrage automatique : le réglage
    /// fait entre-temps sur le PC était annulé.
    #[test]
    fn an_untouched_auto_restart_is_not_sent_back() {
        let ctx = egui::Context::default();
        let mut view = config_view(&ctx, 4096);
        let form = view.form.as_mut().unwrap();
        form.max_mb = 8192;
        assert_eq!(form.changed_restart(), None);
        form.auto_restart = !form.auto_restart;
        assert_eq!(form.changed_restart(), Some(form.auto_restart));
    }
}
