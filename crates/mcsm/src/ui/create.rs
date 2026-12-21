//! Fenêtre de création / import de serveur.

use mcsm_core::{tr, trf};
use std::path::PathBuf;

use eframe::egui::{self, RichText};
use mcsm_core::control::Request;
use mcsm_core::install::{self, CreateSpec, FlavorRequest};
use mcsm_core::model::{FlavorKind, Game, Patchline};
use mcsm_core::modrinth::{self, Hit};
use mcsm_core::mrpack::{self, PackInfo};

use super::{App, Remote, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    New,
    Modpack,
    MrpackFile,
    Existing,
}

/// État du formulaire.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Cases indépendantes du formulaire de création."
)]
pub struct CreateDialog {
    /// Jeu choisi ; `None` = écran de choix du jeu.
    game: Option<Game>,
    mode: Mode,
    name: String,
    flavor: FlavorKind,
    snapshots: bool,
    versions: Remote<Vec<String>>,
    versions_for: Option<(FlavorKind, bool)>,
    mc: String,
    loaders: Remote<Vec<String>>,
    loaders_for: Option<(FlavorKind, String)>,
    loader: Option<String>,
    memory_mb: u32,
    port: String,
    eula: bool,
    /// Télécharger Java depuis Adoptium si la version requise manque.
    install_java: bool,
    pack_query: String,
    packs: Remote<Vec<Hit>>,
    pack: Option<Hit>,
    pack_mc: String,
    path: String,
    inspected: Remote<PackInfo>,
    inspected_for: String,
    patchline: Patchline,
    /// Horizon : vérifier les comptes Minecraft des joueurs.
    online_mode: bool,
}

impl CreateDialog {
    pub const fn new() -> Self {
        Self {
            game: None,
            mode: Mode::New,
            name: String::new(),
            flavor: FlavorKind::Fabric,
            snapshots: false,
            versions: Remote::Idle,
            versions_for: None,
            mc: String::new(),
            loaders: Remote::Idle,
            loaders_for: None,
            loader: None,
            memory_mb: 4096,
            port: String::new(),
            eula: false,
            install_java: true,
            pack_query: String::new(),
            packs: Remote::Idle,
            pack: None,
            pack_mc: String::new(),
            path: String::new(),
            inspected: Remote::Idle,
            inspected_for: String::new(),
            patchline: Patchline::Release,
            online_mode: true,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        [&mut self.versions, &mut self.loaders]
            .into_iter()
            .for_each(Remote::poll);
        self.packs.poll();
        self.inspected.poll();
        if self.game != Some(Game::Minecraft) {
            return;
        }
        if self.mode == Mode::New && self.versions_for != Some((self.flavor, self.snapshots)) {
            let (flavor, snapshots) = (self.flavor, self.snapshots);
            self.versions_for = Some((flavor, snapshots));
            self.versions = Remote::load(ctx, move || {
                install::game_versions(flavor, snapshots).map_err(|e| e.to_string())
            });
            self.mc.clear();
        }
        if self.mc.is_empty()
            && let Some(first) = self.versions.ready().and_then(|v| v.first())
        {
            self.mc.clone_from(first);
        }
        let wants_loader = matches!(
            self.flavor,
            FlavorKind::Fabric | FlavorKind::Forge | FlavorKind::NeoForge
        );
        let key = (self.flavor, self.mc.clone());
        if self.mode == Mode::New
            && wants_loader
            && !self.mc.is_empty()
            && self.loaders_for.as_ref() != Some(&key)
        {
            self.loaders_for = Some(key);
            self.loader = None;
            let (flavor, mc) = (self.flavor, self.mc.clone());
            self.loaders = Remote::load(ctx, move || {
                install::loader_versions(flavor, &mc).map_err(|e| e.to_string())
            });
        }
        if self.mode == Mode::MrpackFile && self.inspected_for != self.path && !self.path.is_empty()
        {
            self.inspected_for.clone_from(&self.path);
            let path = PathBuf::from(&self.path);
            self.inspected = Remote::load(ctx, move || {
                mrpack::inspect(&path).map_err(|e| e.to_string())
            });
        }
    }
}

enum Submit {
    Job(Request),
    Existing(PathBuf, Option<String>),
    Pack(Pack),
}

/// Modpack (`.mrpack`) de ce PC, envoyé à la cible (fonctionne aussi vers un hôte distant).
struct Pack {
    path: PathBuf,
    name: Option<String>,
    memory_mb: u32,
    accept_eula: bool,
    install_java: bool,
}

impl Pack {
    /// Lit le fichier (bloquant).
    fn request(self) -> mcsm_core::Result<Request> {
        use base64::Engine as _;
        let bytes = std::fs::read(&self.path)
            .map_err(|e| mcsm_core::Error::Invalid(format!("{} : {e}", self.path.display())))?;
        Ok(Request::ImportMrpackData {
            file_name: self.path.file_name().map_or_else(
                || "pack.mrpack".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            ),
            data_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
            name: self.name,
            memory_mb: Some(self.memory_mb),
            accept_eula: self.accept_eula,
            install_java: self.install_java,
        })
    }
}

fn opt_name(name: &str) -> Option<String> {
    let n = name.trim();
    (!n.is_empty()).then(|| n.to_owned())
}

/// Affiche la fenêtre si elle est ouverte.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let remote = app.target.is_remote();
    // Un hôte plus ancien ne connaît pas Horizon.
    let horizon = app.supports("horizon");
    let Some(dialog) = app.create.as_mut() else {
        return;
    };
    dialog.poll(ctx);
    let mut open = true;
    let mut submit = None;
    let title = dialog.game.map_or_else(
        || tr!("Nouveau serveur", "New server").to_owned(),
        |g| trf!("Nouveau serveur {}", "New {} server", g.label()),
    );
    egui::Window::new(RichText::new(title).strong())
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            let Some(game) = dialog.game else {
                game_picker(dialog, ui, horizon);
                return;
            };
            ui.horizontal(|ui| {
                if ui
                    .button(tr!("← Jeu", "← Game"))
                    .on_hover_text(tr!("Revenir au choix du jeu", "Back to the game choice"))
                    .clicked()
                {
                    dialog.game = None;
                    dialog.mode = Mode::New;
                }
                theme::badge(ui, game.label(), game_color(game));
                ui.separator();
                for (mode, label) in modes(game) {
                    if !(remote && mode == Mode::Existing) {
                        ui.selectable_value(&mut dialog.mode, mode, label);
                    }
                }
            });
            ui.separator();
            submit = match (game, dialog.mode) {
                (Game::Minecraft, Mode::New) => new_form(dialog, ui),
                (Game::Minecraft, Mode::Modpack) => modpack_form(dialog, ui),
                (Game::Minecraft, Mode::MrpackFile) => file_form(dialog, ui),
                (Game::Hytale, Mode::New | Mode::Modpack | Mode::MrpackFile) => {
                    hytale_form(dialog, ui)
                }
                (Game::Horizon, Mode::New | Mode::Modpack | Mode::MrpackFile) => {
                    horizon_form(dialog, ui)
                }
                (_, Mode::Existing) => existing_form(dialog, game, ui),
            };
        });
    match submit {
        Some(Submit::Pack(pack)) => {
            // Lu dans le fil de l'action : un modpack peut peser plusieurs centaines de Mio.
            app.act_long(
                "",
                move |t| {
                    let request = pack.request()?;
                    // Résultat suivi côté hôte (liste des tâches), comme les autres installations.
                    let _ = t.call_long(request);
                    Ok(())
                },
                |_, _| {},
            );
            app.toast(tr!(
                "Installation lancée — progression en bas de la fenêtre",
                "Installation started — progress at the bottom of the window"
            ));
            app.create = None;
        }
        Some(Submit::Job(req)) => {
            app.target.spawn(req);
            app.toast(tr!(
                "Installation lancée — progression en bas de la fenêtre",
                "Installation started — progress at the bottom of the window"
            ));
            app.create = None;
        }
        Some(Submit::Existing(path, name)) => {
            let result = app.target.import_existing(&path, name.as_deref());
            if let Ok(s) = &result {
                app.selected = Some(s.id.clone());
            }
            app.report(tr!("Serveur importé", "Server imported"), result);
            app.refresh(true);
            app.create = None;
        }
        None if !open => app.create = None,
        None => {}
    }
}

/// Onglets proposés pour un jeu.
fn modes(game: Game) -> Vec<(Mode, &'static str)> {
    match game {
        Game::Minecraft => vec![
            (Mode::New, tr!("Nouveau", "New")),
            (Mode::Modpack, tr!("Modpack Modrinth", "Modrinth modpack")),
            (Mode::MrpackFile, tr!("Fichier .mrpack", ".mrpack file")),
            (Mode::Existing, tr!("Serveur existant", "Existing server")),
        ],
        Game::Hytale | Game::Horizon => vec![
            (Mode::New, tr!("Nouveau", "New")),
            (Mode::Existing, tr!("Serveur existant", "Existing server")),
        ],
    }
}

const fn game_color(game: Game) -> egui::Color32 {
    match game {
        Game::Minecraft => theme::flavor_color(FlavorKind::Vanilla),
        Game::Hytale => theme::flavor_color(FlavorKind::Hytale),
        Game::Horizon => theme::flavor_color(FlavorKind::Horizon),
    }
}

/// Premier écran : choix du jeu, avec une grande carte cliquable par jeu.
fn game_picker(d: &mut CreateDialog, ui: &mut egui::Ui, horizon: bool) {
    ui.label(RichText::new(tr!("Pour quel jeu ?", "Which game?")).size(16.0));
    ui.add_space(6.0);
    let games: Vec<Game> = Game::ALL
        .into_iter()
        .filter(|g| horizon || *g != Game::Horizon)
        .collect();
    ui.columns(games.len(), |cols| {
        for (ui, game) in cols.iter_mut().zip(games) {
            let (summary, details) = match game {
                Game::Minecraft => (
                    "Java Edition",
                    tr!("Vanilla, Paper (plugins), Fabric, Forge, NeoForge (mods), modpacks Modrinth ou .mrpack, import d'un serveur existant.", "Vanilla, Paper (plugins), Fabric, Forge, NeoForge (mods), Modrinth or .mrpack modpacks, import of an existing server."),
                ),
                Game::Hytale => (
                    tr!("Serveur dédié officiel", "Official dedicated server"),
                    tr!("Téléchargé avec l'outil officiel (compte Hytale requis). Java 25, 4 Gio minimum, port UDP 5520, mods .zip ou .jar.", "Downloaded with the official tool (Hytale account required). Java 25, 4 GiB minimum, UDP port 5520, .zip or .jar mods."),
                ),
                Game::Horizon => (
                    tr!("Minecraft 26.3 en Rust", "Minecraft 26.3 in Rust"),
                    tr!("Serveur Horizon officiel, sans Java. Clients Java 26.3 et Horizon. Compte Microsoft qui possède Minecraft requis une fois. Mods Horizon (.hmod).", "Official Horizon server, no Java. Java 26.3 and Horizon clients. A Microsoft account that owns Minecraft is needed once. Horizon mods (.hmod)."),
                ),
            };
            let color = game_color(game);
            let response = theme::card()
                .stroke(egui::Stroke::new(1.5, color.gamma_multiply(0.7)))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height(150.0);
                    ui.label(RichText::new(game.label()).size(22.0).strong().color(color));
                    ui.label(RichText::new(summary).color(theme::TEXT));
                    ui.add_space(6.0);
                    ui.label(RichText::new(details).small().color(theme::MUTED));
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                d.game = Some(game);
                d.mode = Mode::New;
                match game {
                    Game::Minecraft => {
                        if d.flavor.game() != Game::Minecraft {
                            d.flavor = FlavorKind::Fabric;
                        }
                    }
                    Game::Hytale => {
                        d.flavor = FlavorKind::Hytale;
                        d.memory_mb = d.memory_mb.max(4096);
                    }
                    Game::Horizon => d.flavor = FlavorKind::Horizon,
                }
            }
        }
    });
}

fn common_fields(d: &mut CreateDialog, ui: &mut egui::Ui, name_hint: &str) {
    egui::Grid::new("common")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label(tr!("Nom", "Name"));
            ui.add(
                egui::TextEdit::singleline(&mut d.name)
                    .hint_text(name_hint)
                    .desired_width(320.0),
            );
            ui.end_row();
            ui.label(tr!("Mémoire max", "Max memory"));
            ui.add(
                egui::DragValue::new(&mut d.memory_mb)
                    .range(1024..=65_536)
                    .speed(128)
                    .suffix(tr!(" Mio", " MiB")),
            );
            ui.end_row();
        });
}

fn eula_box(d: &mut CreateDialog, ui: &mut egui::Ui) {
    java_box(d, ui);
    ui.horizontal(|ui| {
        ui.checkbox(
            &mut d.eula,
            tr!("J'accepte l'EULA Minecraft", "I accept the Minecraft EULA"),
        );
        ui.hyperlink_to(tr!("(lire)", "(read)"), "https://aka.ms/MinecraftEULA");
    });
}

/// Téléchargement automatique de Java (coché par défaut, mais visible : c'est ~200 Mo).
fn java_box(d: &mut CreateDialog, ui: &mut egui::Ui) {
    ui.checkbox(
        &mut d.install_java,
        tr!(
            "Télécharger Java automatiquement s'il manque (Adoptium Temurin, ~200 Mo)",
            "Download Java automatically if missing (Adoptium Temurin, ~200 MB)"
        ),
    )
    .on_hover_text(tr!(
        "La version exacte exigée par le serveur est installée dans le dossier de MCSM, sans mot de \
         passe ni droits administrateur. Les JVM du système restent utilisées quand elles conviennent.",
        "The exact version the server requires is installed in MCSM's folder, without a password \
         or administrator rights. System JVMs are still used when they fit."
    ));
}

fn combo(ui: &mut egui::Ui, id: &str, value: &mut String, list: &Remote<Vec<String>>) {
    match list {
        Remote::Loading(_) | Remote::Idle => {
            ui.spinner();
        }
        Remote::Failed(e) => {
            ui.label(RichText::new(e).color(theme::ERR).small());
        }
        Remote::Ready(items) => {
            egui::ComboBox::from_id_salt(id)
                .width(220.0)
                .selected_text(value.as_str())
                .show_ui(ui, |ui| {
                    for v in items {
                        ui.selectable_value(value, v.clone(), v);
                    }
                });
        }
    }
}

fn loader_row(d: &mut CreateDialog, ui: &mut egui::Ui) {
    match &d.loaders {
        Remote::Ready(list) => {
            let shown = d
                .loader
                .clone()
                .unwrap_or_else(|| tr!("Recommandé", "Recommended").to_owned());
            egui::ComboBox::from_id_salt("loader")
                .width(220.0)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.loader, None, tr!("Recommandé", "Recommended"));
                    for v in list.iter().take(80) {
                        ui.selectable_value(&mut d.loader, Some(v.clone()), v);
                    }
                });
        }
        Remote::Failed(e) => {
            ui.label(RichText::new(e).color(theme::ERR).small());
        }
        Remote::Loading(_) => {
            ui.spinner();
        }
        Remote::Idle => {
            ui.label(
                RichText::new(tr!("choisis d'abord une version", "choose a version first"))
                    .small()
                    .color(theme::MUTED),
            );
        }
    }
}

fn new_form(d: &mut CreateDialog, ui: &mut egui::Ui) -> Option<Submit> {
    common_fields(d, ui, tr!("Mon serveur", "My server"));
    egui::Grid::new("new")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label("Type");
            ui.horizontal(|ui| {
                for k in FlavorKind::MINECRAFT {
                    let text = RichText::new(k.label()).color(theme::flavor_color(k));
                    ui.selectable_value(&mut d.flavor, k, text);
                }
            });
            ui.end_row();
            ui.label(tr!("Version Minecraft", "Minecraft version"));
            ui.horizontal(|ui| {
                let mut mc = d.mc.clone();
                combo(ui, "mc", &mut mc, &d.versions);
                d.mc = mc;
                if matches!(d.flavor, FlavorKind::Vanilla | FlavorKind::Fabric) {
                    ui.checkbox(&mut d.snapshots, "snapshots");
                }
            });
            ui.end_row();
            if matches!(
                d.flavor,
                FlavorKind::Fabric | FlavorKind::Forge | FlavorKind::NeoForge
            ) {
                ui.label(tr!("Chargeur", "Loader"));
                loader_row(d, ui);
                ui.end_row();
            }
            ui.label(tr!("Port TCP", "TCP port"));
            ui.add(
                egui::TextEdit::singleline(&mut d.port)
                    .hint_text(tr!("auto : premier port libre", "auto: first free port"))
                    .desired_width(180.0),
            );
            ui.end_row();
        });
    if matches!(d.flavor, FlavorKind::Forge | FlavorKind::NeoForge) {
        ui.label(
            RichText::new(tr!(
                "L'installeur officiel sera exécuté avec le Java requis par cette version.",
                "The official installer will be run with the Java required by this version."
            ))
            .small()
            .color(theme::MUTED),
        );
    }
    eula_box(d, ui);
    let port = d.port.trim().parse::<u16>().ok();
    let ready = !d.name.trim().is_empty()
        && !d.mc.is_empty()
        && d.eula
        && (d.port.trim().is_empty() || port.is_some());
    if !ui
        .add_enabled(
            ready,
            theme::primary(tr!("Créer le serveur", "Create the server")),
        )
        .clicked()
    {
        return None;
    }
    let flavor = FlavorRequest::from_kind(d.flavor, d.loader.clone())?;
    let spec = CreateSpec {
        name: d.name.trim().to_owned(),
        mc_version: d.mc.clone(),
        flavor,
        memory_mb: Some(d.memory_mb),
        port,
        accept_eula: d.eula,
        install_java: d.install_java,
    };
    Some(Submit::Job(Request::CreateServer(spec)))
}

fn hytale_form(d: &mut CreateDialog, ui: &mut egui::Ui) -> Option<Submit> {
    common_fields(d, ui, tr!("Mon serveur Hytale", "My Hytale server"));
    egui::Grid::new("hytale-new")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label(tr!("Canal", "Channel"));
            ui.horizontal(|ui| {
                for p in Patchline::ALL {
                    ui.radio_value(&mut d.patchline, p, p.label());
                }
            });
            ui.end_row();
            ui.label(tr!("Port UDP", "UDP port"));
            ui.add(
                egui::TextEdit::singleline(&mut d.port)
                    .hint_text(tr!("auto : premier port libre", "auto: first free port"))
                    .desired_width(180.0),
            );
            ui.end_row();
        });
    if d.memory_mb < 4096 {
        d.memory_mb = 4096;
        ui.label(
            RichText::new(tr!(
                "Mémoire remontée à 4096 Mio : c'est le minimum pour Hytale.",
                "Memory raised to 4096 MiB: that is the minimum for Hytale."
            ))
            .small()
            .color(theme::WARN),
        );
    }
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr!("Comment ça se passe", "How it works")).strong().color(theme::ACCENT));
        ui.label(
            tr!("1. MCSM télécharge les fichiers avec l'outil officiel hytale-downloader. La première fois, \
une URL d'autorisation s'affiche dans la tâche en bas de la fenêtre : ouvre-la et connecte-toi avec ton compte Hytale.", "1. MCSM downloads the files with the official hytale-downloader tool. The first time, \
an authorization URL appears in the job at the bottom of the window: open it and sign in with your Hytale account."),
        );
        ui.label(
            tr!("2. Démarre le serveur, puis clique sur « 🔑 Authentifier le serveur » dans la console \
(une seule fois, les identifiants sont ensuite conservés chiffrés).", "2. Start the server, then click “🔑 Authenticate the server” in the console \
(only once, the credentials are then kept encrypted)."),
        );
        ui.label(
            RichText::new(tr!("Prérequis : Java 25 (téléchargé automatiquement si la case ci-dessous est cochée), port UDP ouvert sur le pare-feu / la box.", "Requirements: Java 25 (downloaded automatically if the box below is ticked), UDP port open on the firewall / router."))
                .small()
                .color(theme::MUTED),
        );
    });
    java_box(d, ui);
    let port = d.port.trim().parse::<u16>().ok();
    let ready = !d.name.trim().is_empty() && (d.port.trim().is_empty() || port.is_some());
    if !ui
        .add_enabled(
            ready,
            theme::primary(tr!("Créer le serveur Hytale", "Create the Hytale server")),
        )
        .clicked()
    {
        return None;
    }
    let spec = CreateSpec {
        name: d.name.trim().to_owned(),
        mc_version: "latest".to_owned(),
        flavor: FlavorRequest::Hytale {
            patchline: d.patchline,
        },
        memory_mb: Some(d.memory_mb),
        port,
        accept_eula: false,
        install_java: d.install_java,
    };
    Some(Submit::Job(Request::CreateServer(spec)))
}

fn horizon_form(d: &mut CreateDialog, ui: &mut egui::Ui) -> Option<Submit> {
    egui::Grid::new("horizon-new")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label(tr!("Nom", "Name"));
            ui.add(
                egui::TextEdit::singleline(&mut d.name)
                    .hint_text(tr!("Mon serveur Horizon", "My Horizon server"))
                    .desired_width(320.0),
            );
            ui.end_row();
            ui.label(tr!("Port TCP", "TCP port"));
            ui.add(
                egui::TextEdit::singleline(&mut d.port)
                    .hint_text(tr!("auto : premier port libre", "auto: first free port"))
                    .desired_width(180.0),
            );
            ui.end_row();
        });
    ui.checkbox(
        &mut d.online_mode,
        tr!(
            "Vérifier les comptes Minecraft des joueurs (recommandé)",
            "Check players' Minecraft accounts (recommended)"
        ),
    );
    if !d.online_mode {
        ui.label(
            RichText::new(tr!(
                "Hors ligne, n'importe qui peut rejoindre sous n'importe quel pseudo : garde ce serveur sur ton réseau local ou un VPN.",
                "Offline, anyone can join under any name: keep this server on your LAN or a VPN."
            ))
            .small()
            .color(theme::WARN),
        );
    }
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr!("Comment ça se passe", "How it works")).strong().color(theme::ACCENT));
        ui.label(tr!(
            "1. MCSM installe le lanceur officiel d'Horizon et sa dernière version, vérifiés par la signature d'Horizon.",
            "1. MCSM installs Horizon's official launcher and its latest release, checked against Horizon's signature."
        ));
        ui.label(tr!(
            "2. Horizon ne fournit aucun fichier de Minecraft. La première fois, un lien Microsoft et un code s'affichent dans la tâche en bas de la fenêtre : connecte-toi avec le compte qui possède Minecraft: Java Edition. Les fichiers de Minecraft 26.3 sont ensuite téléchargés chez Mojang.",
            "2. Horizon ships no Minecraft files. The first time, a Microsoft link and a code appear in the job at the bottom of the window: sign in with the account that owns Minecraft: Java Edition. The Minecraft 26.3 files are then downloaded from Mojang."
        ));
        ui.label(
            RichText::new(tr!(
                "Le serveur tourne sans Java. Il accepte les clients Java 26.3 et Horizon. Port TCP à ouvrir sur le pare-feu / la box pour jouer depuis Internet.",
                "The server runs without Java. It accepts Java 26.3 and Horizon clients. Open the TCP port on the firewall / router to play from the Internet."
            ))
            .small()
            .color(theme::MUTED),
        );
    });
    eula_box(d, ui);
    let port = d.port.trim().parse::<u16>().ok();
    let ready = !d.name.trim().is_empty() && (d.port.trim().is_empty() || port.is_some()) && d.eula;
    if !ui
        .add_enabled(
            ready,
            theme::primary(tr!("Créer le serveur Horizon", "Create the Horizon server")),
        )
        .clicked()
    {
        return None;
    }
    Some(Submit::Job(Request::CreateServer(CreateSpec {
        name: d.name.trim().to_owned(),
        mc_version: mcsm_core::horizon::GAME_VERSION.to_owned(),
        flavor: FlavorRequest::Horizon {
            online_mode: d.online_mode,
        },
        memory_mb: None,
        port,
        accept_eula: d.eula,
        install_java: false,
    })))
}

fn modpack_form(d: &mut CreateDialog, ui: &mut egui::Ui) -> Option<Submit> {
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut d.pack_query)
                .hint_text(tr!(
                    "ex. Fabulously Optimized, Cobblemon, All The Mods…",
                    "e.g. Fabulously Optimized, Cobblemon, All The Mods…"
                ))
                .desired_width(360.0),
        );
        let go = (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button(tr!("Chercher", "Search")).clicked();
        if go {
            let q = d.pack_query.clone();
            d.packs = Remote::load(ui.ctx(), move || {
                modrinth::search(&q, "modpack", &[], None, 15).map_err(|e| e.to_string())
            });
        }
    });
    egui::ScrollArea::vertical()
        .max_height(260.0)
        .show(ui, |ui| match &d.packs {
            Remote::Idle => {}
            Remote::Loading(_) => {
                ui.spinner();
            }
            Remote::Failed(e) => {
                ui.label(RichText::new(e).color(theme::ERR));
            }
            Remote::Ready(hits) => {
                for hit in hits {
                    let selected = d
                        .pack
                        .as_ref()
                        .is_some_and(|p| p.project_id == hit.project_id);
                    let resp = ui.selectable_label(
                        selected,
                        format!(
                            "{} — ⬇ {}  ·  {}",
                            hit.title, hit.downloads, hit.description
                        ),
                    );
                    if resp.clicked() {
                        d.pack = Some(hit.clone());
                    }
                }
            }
        });
    ui.separator();
    common_fields(
        d,
        ui,
        tr!("nom du modpack par défaut", "modpack name by default"),
    );
    ui.horizontal(|ui| {
        ui.label(tr!(
            "Version de Minecraft (optionnel)",
            "Minecraft version (optional)"
        ));
        ui.add(
            egui::TextEdit::singleline(&mut d.pack_mc)
                .hint_text(tr!("dernière", "latest"))
                .desired_width(100.0),
        );
    });
    eula_box(d, ui);
    let ready = d.pack.is_some() && d.eula;
    if !ui
        .add_enabled(
            ready,
            theme::primary(tr!("Installer le modpack", "Install the modpack")),
        )
        .clicked()
    {
        return None;
    }
    let pack = d.pack.clone()?;
    let (name, mc, mem, eula) = (opt_name(&d.name), opt_name(&d.pack_mc), d.memory_mb, d.eula);
    Some(Submit::Job(Request::ImportModpack {
        project: pack.project_id,
        mc_version: mc,
        name,
        memory_mb: Some(mem),
        accept_eula: eula,
        install_java: d.install_java,
    }))
}

fn browse(ui: &mut egui::Ui, path: &mut String, folder: bool) {
    if ui.button(tr!("Parcourir…", "Browse…")).clicked() {
        let dialog = rfd::FileDialog::new();
        let picked = if folder {
            dialog.pick_folder()
        } else {
            dialog
                .add_filter(tr!("Modpack Modrinth", "Modrinth modpack"), &["mrpack"])
                .pick_file()
        };
        if let Some(p) = picked {
            *path = p.display().to_string();
        }
    }
}

fn file_form(d: &mut CreateDialog, ui: &mut egui::Ui) -> Option<Submit> {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut d.path)
                .hint_text("/chemin/vers/pack.mrpack")
                .desired_width(380.0),
        );
        browse(ui, &mut d.path, false);
    });
    match &d.inspected {
        Remote::Ready(info) => {
            ui.label(
                RichText::new(trf!(
                    "{} {} — Minecraft {} · {} · {} fichiers serveur",
                    "{} {} — Minecraft {} · {} · {} server files",
                    info.name,
                    info.version,
                    info.mc_version,
                    info.flavor.kind(),
                    info.server_files
                ))
                .color(theme::ACCENT),
            );
        }
        Remote::Failed(e) => {
            ui.label(RichText::new(e).color(theme::ERR));
        }
        Remote::Loading(_) => {
            ui.spinner();
        }
        Remote::Idle => {}
    }
    common_fields(
        d,
        ui,
        tr!("nom du modpack par défaut", "modpack name by default"),
    );
    eula_box(d, ui);
    let ready = d.inspected.ready().is_some() && d.eula;
    if !ui
        .add_enabled(ready, theme::primary(tr!("Importer", "Import")))
        .clicked()
    {
        return None;
    }
    // Le fichier est envoyé à la cible (fonctionne aussi vers un hôte distant).
    Some(Submit::Pack(Pack {
        path: PathBuf::from(&d.path),
        name: opt_name(&d.name),
        memory_mb: d.memory_mb,
        accept_eula: d.eula,
        install_java: d.install_java,
    }))
}

fn existing_form(d: &mut CreateDialog, game: Game, ui: &mut egui::Ui) -> Option<Submit> {
    ui.label(match game {
        Game::Minecraft => tr!("Sélectionne le dossier d'un serveur Minecraft déjà installé (jar, run.sh Forge, etc.). Il reste à sa place.", "Select the folder of an already installed Minecraft server (jar, Forge run.sh, etc.). It stays where it is."),
        Game::Hytale => tr!("Sélectionne le dossier d'un serveur Hytale (contenant HytaleServer.jar et Assets.zip, ou Server/ + Assets.zip). Il reste à sa place.", "Select the folder of a Hytale server (containing HytaleServer.jar and Assets.zip, or Server/ + Assets.zip). It stays where it is."),
        Game::Horizon => tr!("Sélectionne le dossier d'un serveur Horizon (contenant server.toml, créé par horizon-server init). Il reste à sa place ; MCSM coupe le panneau web, les sauvegardes et le redémarrage d'Horizon, qu'il gère lui-même. Horizon doit déjà être installé ici (crée d'abord un serveur Horizon).", "Select the folder of a Horizon server (containing server.toml, made by horizon-server init). It stays where it is; MCSM turns off Horizon's web panel, backups and restart, which it handles itself. Horizon must already be installed here (create a Horizon server first)."),
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut d.path)
                .hint_text("/home/…/mon-serveur")
                .desired_width(380.0),
        );
        browse(ui, &mut d.path, true);
    });
    egui::Grid::new("existing").num_columns(2).show(ui, |ui| {
        ui.label(tr!("Nom", "Name"));
        ui.add(
            egui::TextEdit::singleline(&mut d.name)
                .hint_text(tr!("nom du dossier", "folder name"))
                .desired_width(320.0),
        );
        ui.end_row();
    });
    let ready = !d.path.trim().is_empty();
    ui.add_enabled(ready, theme::primary(tr!("Importer", "Import")))
        .clicked()
        .then(|| Submit::Existing(PathBuf::from(d.path.trim()), opt_name(&d.name)))
}

#[cfg(test)]
mod picker_tests {
    use super::*;
    use mcsm_widgets::ui_test::frame;

    fn cards(horizon: bool) -> Vec<(String, egui::Pos2)> {
        let ctx = egui::Context::default();
        let mut dialog = CreateDialog::new();
        frame(&ctx, vec![], |ui| game_picker(&mut dialog, ui, horizon))
            .into_iter()
            .filter(|(t, _)| Game::ALL.iter().any(|g| g.label() == t))
            .collect()
    }

    #[test]
    fn horizon_is_the_third_card_next_to_minecraft_and_hytale() {
        let cards = cards(true);
        let names: Vec<&str> = cards.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(names, ["Minecraft", "Hytale", "Horizon"]);
        let [minecraft, hytale, horizon] = [cards[0].1, cards[1].1, cards[2].1];
        assert!(minecraft.x < hytale.x && hytale.x < horizon.x);
        // Même rangée de cartes (l'écran de test est étroit : « Minecraft » peut passer à
        // la ligne, d'où un centre un peu plus bas).
        assert!((horizon.y - hytale.y).abs() < 1.0, "{cards:?}");
        assert!((horizon.y - minecraft.y).abs() < 20.0, "{cards:?}");
    }

    #[test]
    fn an_older_host_shows_only_minecraft_and_hytale() {
        let names: Vec<String> = cards(false).into_iter().map(|(t, _)| t).collect();
        assert_eq!(names, ["Minecraft", "Hytale"]);
    }
}
