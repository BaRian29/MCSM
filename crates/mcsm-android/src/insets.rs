//! Zone sûre : l'espace pris par la barre d'état (en haut) et la barre de navigation (en bas).
//!
//! Avec `NativeActivity`, la surface de dessin couvre tout l'écran, barres système comprises.
//! Android indique la partie réellement visible (le « content rect », en pixels physiques) ; on
//! la convertit en marges egui (`SafeAreaInsets`), que tous les panneaux respectent ensuite.

use egui::epaint::MarginF32;

/// Marges utilisées quand Android ne fournit pas de zone visible exploitable
/// (affichage bord à bord imposé par certains téléphones) : barre d'état et boutons de navigation.
pub const FALLBACK: MarginF32 = MarginF32 {
    left: 0.0,
    right: 0.0,
    top: 40.0,
    bottom: 48.0,
};

/// Rectangle visible fourni par Android, en pixels physiques.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PxRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Pixels → points egui (les dimensions d'écran tiennent largement dans un `i16`).
fn points(px: i32, pixels_per_point: f32) -> Option<f32> {
    i16::try_from(px)
        .ok()
        .map(|v| f32::from(v) / pixels_per_point)
}

/// Marges à laisser autour de l'interface, ou `None` si le rectangle n'apprend rien
/// (pas encore connu, ou égal à tout l'écran).
///
/// `screen` : taille de la fenêtre en points.
#[must_use]
pub fn from_content_rect(
    content: PxRect,
    screen: egui::Vec2,
    pixels_per_point: f32,
) -> Option<MarginF32> {
    if content.right <= content.left || content.bottom <= content.top || pixels_per_point <= 0.0 {
        return None;
    }
    let margin = MarginF32 {
        left: points(content.left, pixels_per_point)?.max(0.0),
        top: points(content.top, pixels_per_point)?.max(0.0),
        right: (screen.x - points(content.right, pixels_per_point)?).max(0.0),
        bottom: (screen.y - points(content.bottom, pixels_per_point)?).max(0.0),
    };
    let informative = [margin.left, margin.top, margin.right, margin.bottom]
        .into_iter()
        .any(|m| m >= 1.0);
    informative.then_some(margin)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: egui::Vec2 = egui::vec2(400.0, 800.0);

    #[test]
    fn status_and_navigation_bars() {
        // 1080×2160 px à 2,7 px/pt : barre d'état 108 px, barre de navigation 135 px.
        let rect = PxRect {
            left: 0,
            top: 108,
            right: 1080,
            bottom: 2025,
        };
        let m = from_content_rect(rect, SCREEN, 2.7);
        assert_eq!(
            m.map(|m| (m.top.round(), m.bottom.round(), m.left, m.right.round())),
            Some((40.0, 50.0, 0.0, 0.0))
        );
    }

    #[test]
    fn full_screen_or_unknown_gives_nothing() {
        let full = PxRect {
            left: 0,
            top: 0,
            right: 1080,
            bottom: 2160,
        };
        assert_eq!(from_content_rect(full, SCREEN, 2.7), None);
        let empty = PxRect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        assert_eq!(from_content_rect(empty, SCREEN, 2.7), None);
    }
}
