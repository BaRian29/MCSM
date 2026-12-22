//! Application : navigation entre les hôtes, la liste des serveurs et un serveur.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::epaint::MarginF32;
use egui::{Key, Modifiers, RichText, SafeAreaInsets};
use mcsm_core::registry::GlobalConfig;
use mcsm_core::remote::{Profile, Profiles};
use mcsm_core::{Lang, Paths, i18n, trf};

use crate::hosts::{self, Hosts};
use crate::insets::{self, PxRect};
use crate::session::{self, Session};
use crate::theme;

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

/// Messages éphémères en bas de l'écran.
#[derive(Default)]
pub struct Toasts(Vec<Toast>);

impl Toasts {
    pub fn info(&mut self, text: impl Into<String>) {
        self.push(text.into(), ToastKind::Info, 3);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push(text.into(), ToastKind::Error, 6);
    }

    fn push(&mut self, text: String, kind: ToastKind, secs: u64) {
        self.0.push(Toast {
            text,
            kind,
            until: Instant::now()
                .checked_add(Duration::from_secs(secs))
                .unwrap_or_else(Instant::now),
        });
    }

    fn show(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.0.retain(|t| t.until > now);
        if self.0.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        // Au-dessus de la barre de navigation du téléphone.
        let nav_bar = ctx.input(|i| i.safe_area_insets().0.bottom);
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(
                egui::Align2::CENTER_BOTTOM,
                egui::vec2(0.0, -24.0 - nav_bar),
            )
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width((ctx.content_rect().width() - 32.0).max(200.0));
                for t in &self.0 {
                    let color = match t.kind {
                        ToastKind::Info => theme::ACCENT,
                        ToastKind::Error => theme::ERR,
                    };
                    theme::card()
                        .stroke(egui::Stroke::new(1.0, color))
                        .fill(theme::SURFACE)
                        .show(ui, |ui| ui.label(RichText::new(&t.text).color(color)));
                }
            });
    }
}

/// D'où viennent les marges des barres système.
pub enum SafeArea {
    /// Aucune barre système (aperçu sur PC).
    None,
    /// Marges fixes (aperçu sur PC qui simule un téléphone).
    Fixed(MarginF32),
    /// Zone visible fournie par le système, relue à chaque image (rotation, clavier…).
    System(Box<dyn Fn() -> PxRect>),
}

impl SafeArea {
    /// Marges à appliquer, en points ; `None` : aucune.
    fn insets(&self, screen: egui::Vec2, pixels_per_point: f32) -> Option<MarginF32> {
        match self {
            Self::None => None,
            Self::Fixed(margin) => Some(*margin),
            Self::System(content_rect) => Some(
                insets::from_content_rect(content_rect(), screen, pixels_per_point)
                    .unwrap_or(insets::FALLBACK),
            ),
        }
    }
}

/// Écran affiché.
enum Screen {
    Hosts(Hosts),
    Session(Box<Session>),
}

/// Ce que demande un écran à la fin d'une image.
pub enum Nav {
    Stay,
    /// Ouvrir un hôte mémorisé.
    Open(Profile),
    /// Nouvel hôte appairé : l'enregistrer puis l'ouvrir.
    Paired(Profile),
    /// Oublier un hôte (son jeton est effacé du téléphone).
    Forget(String),
    /// Revenir à la liste des hôtes.
    Back,
    /// Changer la langue de l'interface (enregistrée sur le téléphone).
    Language(Lang),
}

/// Application MCSM mobile.
pub struct App {
    safe_area: SafeArea,
    paths: Paths,
    profiles: Profiles,
    installations: std::collections::BTreeMap<String, session::Installation>,
    screen: Screen,
    toasts: Toasts,
    /// Premier lancement : la langue n'a pas encore été choisie.
    choose_language: bool,
    /// Modpack ouvert avec MCSM, en attente du choix d'un PC.
    received: Option<crate::pack::PackFile>,
    /// Lecture en cours du fichier transmis par Android (fournisseur lent : Drive, réseau…).
    incoming: Option<std::sync::mpsc::Receiver<Received>>,
}

/// Nom et contenu d'un fichier reçu, ou motif de l'échec.
pub type Received = Result<(String, Vec<u8>), String>;

impl App {
    /// `data_dir` : stockage privé de l'application (jetons des hôtes appairés).
    /// `safe_area` : source des marges laissées aux barres système.
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, data_dir: &Path, safe_area: SafeArea) -> Self {
        theme::apply(&cc.egui_ctx);
        let paths = Paths::rooted(data_dir);
        let mut toasts = Toasts::default();
        // La langue d'abord : les messages qui suivent en dépendent.
        let language = GlobalConfig::load(&paths).ok().and_then(|g| g.language);
        i18n::set(language.unwrap_or_else(Lang::from_env));
        let profiles = Profiles::load(&paths).unwrap_or_else(|e| {
            toasts.error(trf!(
                "hôtes mémorisés illisibles : {e}",
                "saved hosts unreadable: {e}"
            ));
            Profiles::default()
        });
        // Un seul hôte : on l'ouvre directement.
        let screen = match profiles.hosts.as_slice() {
            [only] => Screen::Session(Box::new(Session::new(only.clone()))),
            _ => Screen::Hosts(Hosts::default()),
        };
        Self {
            safe_area,
            paths,
            profiles,
            screen,
            installations: std::collections::BTreeMap::new(),
            toasts,
            choose_language: language.is_none(),
            received: None,
            incoming: None,
        }
    }

    /// Fichier lu en arrière-plan : l'interface s'affiche sans l'attendre.
    pub fn receive_later(&mut self, incoming: std::sync::mpsc::Receiver<Received>) {
        self.incoming = Some(incoming);
    }

    fn poll_incoming(&mut self) {
        let Some(incoming) = &self.incoming else {
            return;
        };
        match incoming.try_recv() {
            Ok(file) => {
                self.incoming = None;
                self.receive(file);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.incoming = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Fichier transmis par Android au lancement (« Ouvrir avec », « Partager »).
    pub fn receive(&mut self, file: Received) {
        match file.and_then(|(name, bytes)| crate::pack::PackFile::new(&name, bytes)) {
            Ok(pack) => self.received = Some(pack),
            Err(error) => self.toasts.error(trf!(
                "fichier reçu refusé : {error}",
                "received file refused: {error}"
            )),
        }
    }

    /// Applique et enregistre une langue (`config.toml` du stockage privé).
    fn set_language(&mut self, lang: Lang) {
        i18n::set(lang);
        let saved = GlobalConfig::load(&self.paths).and_then(|mut g| {
            g.language = Some(lang);
            g.save(&self.paths)
        });
        if let Err(e) = saved {
            self.toasts.error(trf!(
                "langue non enregistrée : {e}",
                "language not saved: {e}"
            ));
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.profiles.save(&self.paths) {
            self.toasts.error(trf!(
                "impossible d'enregistrer les hôtes : {e}",
                "cannot save hosts: {e}"
            ));
        }
    }

    fn navigate(&mut self, nav: Nav) {
        match nav {
            Nav::Stay => {}
            Nav::Open(profile) => {
                let pending = self.installations.remove(&profile.name);
                let mut session = Box::new(Session::new(profile));
                if let Some(installation) = pending {
                    session.resume_installation(installation);
                }
                self.screen = Screen::Session(session);
            }
            Nav::Paired(mut profile) => {
                // Un autre hôte peut déjà porter ce nom.
                profile.name = self.profiles.upsert(profile.clone());
                self.installations.remove(&profile.name);
                self.toasts
                    .info(trf!("« {} » appairé", "“{}” paired", profile.name));
                self.save();
                self.screen = Screen::Session(Box::new(Session::new(profile)));
            }
            Nav::Forget(name) => {
                self.installations.remove(&name);
                self.profiles.remove(&name);
                self.save();
                self.toasts
                    .info(trf!("« {name} » oublié", "“{name}” forgotten"));
                self.screen = Screen::Hosts(Hosts::default());
            }
            Nav::Back => {
                if let Screen::Session(s) = &mut self.screen
                    && let Some((name, installation)) = s.suspend_installation()
                {
                    self.installations.insert(name, installation);
                }
                self.screen = Screen::Hosts(Hosts::default());
            }
            Nav::Language(lang) => self.set_language(lang),
        }
    }
}

impl eframe::App for App {
    /// Réserve la place des barres système avant que l'interface ne soit disposée.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let screen = raw_input
            .screen_rect
            .unwrap_or_else(|| ctx.input(egui::InputState::viewport_rect))
            .size();
        let pixels_per_point = raw_input
            .viewport()
            .native_pixels_per_point
            .unwrap_or_else(|| ctx.pixels_per_point());
        if let Some(margin) = self.safe_area.insets(screen, pixels_per_point) {
            raw_input.safe_area_insets = Some(SafeAreaInsets(margin));
        }
    }

    /// Couleur sous les barres système : celle des bandeaux de l'application.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::PANEL.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_incoming();
        // Bouton « retour » d'Android (et Échap sur PC).
        let back = ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::BrowserBack)
                | i.consume_key(Modifiers::NONE, Key::Escape)
        });
        // La racine egui couvre tout l'écran : l'interface est limitée à la zone sûre,
        // hors de la barre d'état et de la barre de navigation.
        let safe = egui::UiBuilder::new().max_rect(ctx.content_rect());
        if self.choose_language {
            let chosen = ui.scope_builder(safe, first_launch).inner;
            if let Some(lang) = chosen {
                self.set_language(lang);
                self.choose_language = false;
            }
            return;
        }
        let nav = ui
            .scope_builder(safe, |ui| match &mut self.screen {
                Screen::Hosts(screen) => hosts::show(
                    screen,
                    ui,
                    &self.profiles,
                    back,
                    self.received.as_ref().map(|p| p.info.name.as_str()),
                ),
                Screen::Session(session) => {
                    session::show(session, ui, &mut self.toasts, back, &mut self.received)
                }
            })
            .inner;
        self.navigate(nav);
        self.toasts.show(&ctx);
    }
}

/// Premier lancement : choix de la langue, affiché dans les deux langues.
fn first_launch(ui: &mut egui::Ui) -> Option<Lang> {
    let mut chosen = None;
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(theme::BG))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 2.0 - 160.0).max(24.0));
                ui.label(
                    RichText::new("MCSM")
                        .size(36.0)
                        .strong()
                        .color(theme::ACCENT),
                );
                ui.add_space(8.0);
                ui.label(RichText::new("Choose your language").size(20.0));
                ui.label(theme::muted("Choisis ta langue"));
                ui.add_space(24.0);
                for lang in Lang::ALL {
                    let button = egui::Button::new(RichText::new(lang.native_name()).size(18.0))
                        .min_size(egui::vec2(240.0, 52.0));
                    if ui.add(button).clicked() {
                        chosen = Some(lang);
                    }
                    ui.add_space(10.0);
                }
                ui.add_space(12.0);
                ui.label(theme::muted(
                    "You can change it later (🌐) · Modifiable ensuite (🌐)",
                ));
            });
        });
    chosen
}

#[cfg(test)]
impl App {
    /// Navigue par la liste des hôtes sans recréer la fenêtre Android.
    #[must_use]
    pub fn reopen(session: Session, profile: Profile) -> Option<Box<Session>> {
        let mut app = Self {
            safe_area: SafeArea::None,
            paths: Paths::rooted(Path::new(".")),
            profiles: Profiles::default(),
            installations: std::collections::BTreeMap::new(),
            screen: Screen::Session(Box::new(session)),
            toasts: Toasts::default(),
            choose_language: false,
            received: None,
            incoming: None,
        };
        app.navigate(Nav::Back);
        app.navigate(Nav::Open(profile));
        match app.screen {
            Screen::Session(resumed) => Some(resumed),
            Screen::Hosts(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_received_file_never_holds_the_interface_back() {
        let mut app = App {
            safe_area: SafeArea::None,
            paths: Paths::rooted(Path::new(".")),
            profiles: Profiles::default(),
            installations: std::collections::BTreeMap::new(),
            screen: Screen::Hosts(Hosts::default()),
            toasts: Toasts::default(),
            choose_language: false,
            received: None,
            incoming: None,
        };
        let (send, receive) = std::sync::mpsc::channel();
        app.receive_later(receive);
        // Rien encore : l'interface tourne sans attendre la lecture.
        app.poll_incoming();
        assert!(app.received.is_none() && app.incoming.is_some());
        send.send(Ok(("pack.mrpack".into(), crate::pack::tests::sample())))
            .unwrap();
        app.poll_incoming();
        assert_eq!(
            app.received.as_ref().map(|p| p.info.name.as_str()),
            Some("Petit pack")
        );
        assert!(app.incoming.is_none());
    }

    const SCREEN: egui::Vec2 = egui::vec2(400.0, 800.0);

    #[test]
    fn system_rect_is_converted() {
        let area = SafeArea::System(Box::new(|| PxRect {
            left: 0,
            top: 80,
            right: 800,
            bottom: 1500,
        }));
        let m = area.insets(SCREEN, 2.0);
        assert_eq!(m.map(|m| (m.top, m.bottom)), Some((40.0, 50.0)));
    }

    #[test]
    fn edge_to_edge_falls_back() {
        let area = SafeArea::System(Box::new(|| PxRect {
            left: 0,
            top: 0,
            right: 800,
            bottom: 1600,
        }));
        assert_eq!(area.insets(SCREEN, 2.0), Some(insets::FALLBACK));
        assert_eq!(SafeArea::None.insets(SCREEN, 2.0), None);
    }
}
