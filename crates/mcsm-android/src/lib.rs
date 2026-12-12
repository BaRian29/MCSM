//! MCSM mobile : client Android de l'accès distant de MCSM.
//!
//! Le téléphone ne fait tourner aucun serveur : il se connecte à un PC hôte (TLS, empreinte
//! épinglée, jeton Argon2id) exactement comme un autre PC client, grâce à
//! [`mcsm_core::remote`]. Le rôle du code (Lecture, Opérateur, Admin) est appliqué par l'hôte ;
//! l'interface se contente de griser ce qui ne sera pas accepté.

mod app;
mod backups;
mod create;
mod host;
mod hosts;
mod hytale;
mod insets;
mod resources;
mod schedule;
mod server;
mod session;
mod task;
mod theme;
#[cfg(test)]
use mcsm_widgets::ui_test;

pub use app::{App, SafeArea};

/// Point d'entrée Android (appelé par `android-activity` au lancement de l'activité).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
// ABI Rust explicite : `android-activity` appelle `android_main` depuis du code Rust.
extern "Rust" fn android_main(android: winit::platform::android::activity::AndroidApp) {
    // Stockage privé de l'application : `/data/data/fr.mcsm.mobile/files`.
    let data_dir = android
        .internal_data_path()
        .unwrap_or_else(std::env::temp_dir);
    let window = android.clone();
    let safe_area = SafeArea::System(Box::new(move || {
        let r = window.content_rect();
        insets::PxRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }));
    let options = eframe::NativeOptions {
        android_app: Some(android),
        ..eframe::NativeOptions::default()
    };
    // Rien à faire d'une erreur ici : l'activité se termine de toute façon.
    let _ = eframe::run_native(
        "MCSM",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, &data_dir, safe_area)))),
    );
}

/// Aperçu sur PC, dans une fenêtre au format téléphone (`cargo run -p mcsm-android --example desktop`).
///
/// Les hôtes appairés sont rangés à part (`~/.local/share/mcsm/mobile-preview`), pour ne pas
/// toucher aux profils du MCSM de bureau. `MCSM_PREVIEW_BARS=1` simule les barres système
/// d'un téléphone (marges en haut et en bas).
///
/// # Errors
/// Fenêtre impossible à créer.
#[cfg(not(target_os = "android"))]
pub fn run_desktop() -> eframe::Result {
    let data_dir = mcsm_core::Paths::discover().map_or_else(
        |_| std::env::temp_dir().join("mcsm-mobile-preview"),
        |p| p.data_dir.join("mobile-preview"),
    );
    let safe_area = if std::env::var_os("MCSM_PREVIEW_BARS").is_some() {
        SafeArea::Fixed(insets::FALLBACK)
    } else {
        SafeArea::None
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(mcsm_core::tr!(
                "MCSM mobile — aperçu",
                "MCSM mobile — preview"
            ))
            .with_inner_size([400.0, 820.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "mcsm-mobile",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, &data_dir, safe_area)))),
    )
}
