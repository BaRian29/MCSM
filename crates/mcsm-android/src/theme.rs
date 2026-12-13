//! Thème de MCSM (ardoise profonde, accent sarcelle), dimensionné pour le tactile.

use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Stroke, TextStyle};
use mcsm_core::model::{FlavorKind, RunState};
use mcsm_core::remote::Role;

pub const BG_DEEP: Color32 = Color32::from_rgb(0x0a, 0x0e, 0x11);
pub const BG: Color32 = Color32::from_rgb(0x10, 0x15, 0x19);
pub const PANEL: Color32 = Color32::from_rgb(0x14, 0x1a, 0x1f);
pub const SURFACE: Color32 = Color32::from_rgb(0x1b, 0x23, 0x29);
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x23, 0x2e, 0x36);
pub const BORDER: Color32 = Color32::from_rgb(0x29, 0x35, 0x3e);
pub const TEXT: Color32 = Color32::from_rgb(0xdc, 0xe5, 0xea);
pub const MUTED: Color32 = Color32::from_rgb(0x84, 0x95, 0xa0);
pub const ACCENT: Color32 = Color32::from_rgb(0x00, 0xc4, 0xa3);
pub const ACCENT_2: Color32 = Color32::from_rgb(0x12, 0xa8, 0xd8);
pub const OK: Color32 = Color32::from_rgb(0x3a, 0xd0, 0x7a);
pub const WARN: Color32 = Color32::from_rgb(0xf2, 0xb5, 0x41);
pub const ERR: Color32 = Color32::from_rgb(0xef, 0x55, 0x67);

/// Hauteur minimale d'une cible tactile (points egui ≈ dp Android).
pub const TOUCH: f32 = 44.0;

const fn radius(r: u8) -> CornerRadius {
    CornerRadius::same(r)
}

/// Polices Android utilisées en secours pour les symboles absents des polices egui.
const FALLBACK_FONTS: [&str; 3] = [
    "/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf",
    "/system/fonts/NotoSansSymbols-Regular-Subsetted2.ttf",
    "/system/fonts/DroidSans.ttf",
];

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let loaded: Vec<String> = FALLBACK_FONTS
        .iter()
        .filter_map(|path| {
            let bytes = std::fs::read(path).ok()?;
            let name = format!("system:{path}");
            fonts.font_data.insert(
                name.clone(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            Some(name)
        })
        .collect();
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.extend(loaded.iter().cloned());
        }
    }
    ctx.set_fonts(fonts);
}

/// Applique le thème.
pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        let mut v = egui::Visuals::dark();
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = radius(16);
        v.menu_corner_radius = radius(12);
        v.extreme_bg_color = BG_DEEP;
        v.faint_bg_color = PANEL;
        v.code.bg_color = BG_DEEP;
        v.hyperlink_color = ACCENT_2;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERR;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, ACCENT);

        let w = &mut v.widgets;
        for (state, fill, stroke) in [
            (&mut w.noninteractive, PANEL, BORDER),
            (&mut w.inactive, SURFACE, BORDER),
            (&mut w.hovered, SURFACE_HI, ACCENT.gamma_multiply(0.7)),
            (&mut w.active, ACCENT.gamma_multiply(0.45), ACCENT),
            (&mut w.open, SURFACE_HI, ACCENT),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, stroke);
            state.corner_radius = radius(10);
        }
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.fg_stroke = Stroke::new(1.5, TEXT);
        w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);

        style.visuals = v;
        style.spacing.item_spacing = egui::vec2(10.0, 10.0);
        style.spacing.button_padding = egui::vec2(16.0, 10.0);
        style.spacing.interact_size = egui::vec2(TOUCH, TOUCH);
        style.spacing.icon_width = 24.0;
        style.spacing.icon_width_inner = 14.0;
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.window_margin = Margin::same(18);
        style.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(23.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(16.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(16.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(13.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into();
    });
}

/// Cadre « carte ».
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(radius(14))
        .inner_margin(Margin::same(14))
}

/// Bouton principal sarcelle.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_owned()).color(BG_DEEP).strong())
        .fill(ACCENT)
        .min_size(egui::vec2(TOUCH, TOUCH))
}

/// Bouton secondaire.
pub fn button(text: &str) -> egui::Button<'static> {
    egui::Button::new(text.to_owned()).min_size(egui::vec2(TOUCH, TOUCH))
}

/// Bouton de danger.
pub fn danger(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_owned()).color(ERR))
        .fill(ERR.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, ERR.gamma_multiply(0.5)))
        .min_size(egui::vec2(TOUCH, TOUCH))
}

/// Pastille colorée.
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.15))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.6)))
        .corner_radius(radius(20))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(color).small().strong());
        })
        .response
}

/// Texte secondaire.
pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(MUTED)
}

/// Carte d'erreur.
pub fn error_card(ui: &mut egui::Ui, title: &str, detail: &str) {
    card().stroke(Stroke::new(1.0, ERR)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(format!("⚠ {title}")).strong().color(ERR));
        ui.label(RichText::new(detail).small());
    });
}

#[must_use]
pub const fn state_color(state: RunState) -> Color32 {
    match state {
        RunState::Running => OK,
        RunState::Starting | RunState::Stopping => WARN,
        RunState::Crashed { .. } => ERR,
        RunState::Stopped => MUTED,
    }
}

#[must_use]
pub const fn flavor_color(kind: FlavorKind) -> Color32 {
    match kind {
        FlavorKind::Vanilla => Color32::from_rgb(0x7c, 0xc5, 0x5b),
        FlavorKind::Paper => Color32::from_rgb(0x5f, 0x9b, 0xf5),
        FlavorKind::Fabric => Color32::from_rgb(0xd9, 0xc2, 0x8d),
        FlavorKind::Forge => Color32::from_rgb(0xe0, 0x8a, 0x4a),
        FlavorKind::NeoForge => Color32::from_rgb(0xf0, 0x7a, 0x3c),
        FlavorKind::Hytale => Color32::from_rgb(0x4f, 0xb8, 0xe8),
        FlavorKind::Horizon => Color32::from_rgb(0xb3, 0x8c, 0xf5),
        FlavorKind::Custom => MUTED,
    }
}

#[must_use]
pub const fn role_color(role: Role) -> Color32 {
    match role {
        Role::Viewer => MUTED,
        Role::Operator => ACCENT_2,
        Role::Admin => ACCENT,
    }
}

/// Bouton de langue (« 🌐 EN » quand l'interface est en français) : renvoie la langue choisie.
pub fn language_button(ui: &mut egui::Ui) -> Option<mcsm_core::Lang> {
    use mcsm_core::{Lang, i18n};
    let other = match i18n::current() {
        Lang::Fr => Lang::En,
        Lang::En => Lang::Fr,
    };
    let label = format!("🌐 {}", other.code().to_uppercase());
    ui.add(button(&label))
        .on_hover_text(other.native_name())
        .clicked()
        .then_some(other)
}
