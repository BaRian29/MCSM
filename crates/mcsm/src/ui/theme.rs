//! Thème de MCSM : fond ardoise profond, accent sarcelle/cyan.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals,
};

pub const BG_DEEP: Color32 = Color32::from_rgb(0x0a, 0x0e, 0x11);
pub const BG: Color32 = Color32::from_rgb(0x10, 0x15, 0x19);
pub const PANEL: Color32 = Color32::from_rgb(0x14, 0x1a, 0x1f);
pub const SURFACE: Color32 = Color32::from_rgb(0x1b, 0x23, 0x29);
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x23, 0x2e, 0x36);
pub const BORDER: Color32 = Color32::from_rgb(0x29, 0x35, 0x3e);
pub const TEXT: Color32 = Color32::from_rgb(0xdc, 0xe5, 0xea);
pub const MUTED: Color32 = Color32::from_rgb(0x84, 0x95, 0xa0);
/// Sarcelle (accent principal).
pub const ACCENT: Color32 = Color32::from_rgb(0x00, 0xc4, 0xa3);
/// Cyan secondaire.
pub const ACCENT_2: Color32 = Color32::from_rgb(0x12, 0xa8, 0xd8);
pub const OK: Color32 = Color32::from_rgb(0x3a, 0xd0, 0x7a);
pub const WARN: Color32 = Color32::from_rgb(0xf2, 0xb5, 0x41);
pub const ERR: Color32 = Color32::from_rgb(0xef, 0x55, 0x67);

const fn radius(r: u8) -> CornerRadius {
    CornerRadius::same(r)
}

/// Polices système utilisées en secours pour les symboles (Arch puis Debian/Fedora).
const FALLBACK_FONTS: [&str; 7] = [
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansSymbols-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/FiraSans-Regular.ttf",
];

/// Ajoute les polices système disponibles comme secours (symboles ● ◆ ⟳…).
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

/// Applique le thème au contexte egui.
pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        let mut v = Visuals::dark();
        v.override_text_color = Some(TEXT);
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = radius(12);
        v.menu_corner_radius = radius(10);
        v.extreme_bg_color = BG_DEEP;
        v.faint_bg_color = PANEL;
        v.code.bg_color = BG_DEEP;
        v.hyperlink_color = ACCENT_2;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERR;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.grid.striped = true;
        v.table.striped = true;

        let w = &mut v.widgets;
        w.noninteractive.bg_fill = PANEL;
        w.noninteractive.weak_bg_fill = PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = radius(8);

        w.inactive.bg_fill = SURFACE;
        w.inactive.weak_bg_fill = SURFACE;
        w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.corner_radius = radius(8);

        w.hovered.bg_fill = SURFACE_HI;
        w.hovered.weak_bg_fill = SURFACE_HI;
        w.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
        w.hovered.fg_stroke = Stroke::new(1.5, TEXT);
        w.hovered.corner_radius = radius(8);

        w.active.bg_fill = ACCENT.gamma_multiply(0.45);
        w.active.weak_bg_fill = ACCENT.gamma_multiply(0.45);
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
        w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        w.active.corner_radius = radius(8);

        w.open.bg_fill = SURFACE_HI;
        w.open.weak_bg_fill = SURFACE_HI;
        w.open.bg_stroke = Stroke::new(1.0, ACCENT);
        w.open.corner_radius = radius(8);

        style.visuals = v;
        style.spacing.item_spacing = egui::vec2(8.0, 7.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.window_margin = Margin::same(16);
        style.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(22.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(12.0, FontFamily::Proportional),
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
        .corner_radius(radius(10))
        .inner_margin(Margin::same(14))
}

/// Bouton principal sarcelle.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_owned()).color(BG_DEEP).strong())
        .fill(ACCENT)
        .corner_radius(radius(8))
}

/// Bouton de danger.
pub fn danger(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_owned()).color(ERR))
        .fill(ERR.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, ERR.gamma_multiply(0.5)))
}

/// Pastille de couleur avec texte.
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.15))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.6)))
        .corner_radius(radius(20))
        .inner_margin(Margin::symmetric(9, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).color(color).small().strong());
        })
        .response
}

/// Couleur associée à un état.
#[must_use]
pub const fn state_color(state: mcsm_core::model::RunState) -> Color32 {
    use mcsm_core::model::RunState;
    match state {
        RunState::Running => OK,
        RunState::Starting | RunState::Stopping => WARN,
        RunState::Crashed { .. } => ERR,
        RunState::Stopped => MUTED,
    }
}

/// Couleur associée à une saveur.
#[must_use]
pub const fn flavor_color(kind: mcsm_core::model::FlavorKind) -> Color32 {
    use mcsm_core::model::FlavorKind;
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
