//! MCSM mobile : client Android de l'accès distant de MCSM.
//!
//! Le téléphone ne fait tourner aucun serveur : il se connecte à un PC hôte (TLS, empreinte
//! épinglée, jeton Argon2id) exactement comme un autre PC client, grâce à
//! [`mcsm_core::remote`]. Le rôle du code (Lecture, Opérateur, Admin) est appliqué par l'hôte ;
//! l'interface se contente de griser ce qui ne sera pas accepté.

mod app;
mod backups;
mod create;
mod horizon;
mod host;
mod hosts;
mod hytale;
mod insets;
#[cfg(target_os = "android")]
mod intent;
mod pack;
mod resources;
mod schedule;
mod server;
mod session;
mod task;
mod theme;
mod worlds;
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
    let reader = android.clone();
    let options = eframe::NativeOptions {
        android_app: Some(android),
        ..eframe::NativeOptions::default()
    };
    // Rien à faire d'une erreur ici : l'activité se termine de toute façon.
    let _ = eframe::run_native(
        "MCSM",
        options,
        Box::new(move |cc| {
            let mut app = App::new(cc, &data_dir, safe_area);
            // Un fichier ouvert depuis Drive ou un partage réseau peut mettre longtemps à
            // arriver : l'interface ne l'attend pas (sinon écran noir, voire « ne répond pas »).
            let (send, receive) = std::sync::mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                if let Some(file) = intent::received(&reader) {
                    let _ = send.send(file);
                    ctx.request_repaint();
                }
            });
            app.receive_later(receive);
            Ok(Box::new(app))
        }),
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
    // `MCSM_PREVIEW_MRPACK=chemin` simule un fichier ouvert avec MCSM.
    let received = std::env::var_os("MCSM_PREVIEW_MRPACK").map(|path| {
        let path = std::path::PathBuf::from(path);
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        std::fs::read(&path)
            .map(|bytes| (name, bytes))
            .map_err(|e| e.to_string())
    });
    eframe::run_native(
        "mcsm-mobile",
        options,
        Box::new(move |cc| {
            let mut app = App::new(cc, &data_dir, safe_area);
            if let Some(file) = received {
                app.receive(file);
            }
            Ok(Box::new(app))
        }),
    )
}
