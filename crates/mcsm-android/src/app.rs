//! Application : navigation entre les hôtes, la liste des serveurs et un serveur.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::epaint::MarginF32;
use egui::{Key, Modifiers, RichText, SafeAreaInsets};
use mcsm_core::Paths;
use mcsm_core::remote::{Profile, Profiles};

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
}

/// Application MCSM mobile.
pub struct App {
    safe_area: SafeArea,
    paths: Paths,
    profiles: Profiles,
    screen: Screen,
    toasts: Toasts,
}

impl App {
    /// `data_dir` : stockage privé de l'application (jetons des hôtes appairés).
    /// `safe_area` : source des marges laissées aux barres système.
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, data_dir: &Path, safe_area: SafeArea) -> Self {
        theme::apply(&cc.egui_ctx);
        let paths = Paths::rooted(data_dir);
        let mut toasts = Toasts::default();
        let profiles = Profiles::load(&paths).unwrap_or_else(|e| {
            toasts.error(format!("hôtes mémorisés illisibles : {e}"));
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
            toasts,
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.profiles.save(&self.paths) {
            self.toasts
                .error(format!("impossible d'enregistrer les hôtes : {e}"));
        }
    }

    fn navigate(&mut self, nav: Nav) {
        match nav {
            Nav::Stay => {}
            Nav::Open(profile) => self.screen = Screen::Session(Box::new(Session::new(profile))),
            Nav::Paired(profile) => {
                self.toasts.info(format!("« {} » appairé", profile.name));
                self.profiles.upsert(profile.clone());
                self.save();
                self.screen = Screen::Session(Box::new(Session::new(profile)));
            }
            Nav::Forget(name) => {
                self.profiles.hosts.retain(|p| p.name != name);
                self.save();
                self.toasts.info(format!("« {name} » oublié"));
                self.screen = Screen::Hosts(Hosts::default());
            }
            Nav::Back => self.screen = Screen::Hosts(Hosts::default()),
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
        // Bouton « retour » d'Android (et Échap sur PC).
        let back = ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::BrowserBack)
                | i.consume_key(Modifiers::NONE, Key::Escape)
        });
        // La racine egui couvre tout l'écran : l'interface est limitée à la zone sûre,
        // hors de la barre d'état et de la barre de navigation.
        let safe = egui::UiBuilder::new().max_rect(ctx.content_rect());
        let nav = ui
            .scope_builder(safe, |ui| match &mut self.screen {
                Screen::Hosts(screen) => hosts::show(screen, ui, &self.profiles, back),
                Screen::Session(session) => session::show(session, ui, &mut self.toasts, back),
            })
            .inner;
        self.navigate(nav);
        self.toasts.show(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
