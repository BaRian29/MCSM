//! Icône dans la zone de notification : protocole `StatusNotifierItem` sous Linux (KDE Plasma
//! et autres bureaux compatibles), zone de notification native sous Windows.
//!
//! - clic gauche : réaffiche la fenêtre ;
//! - clic droit : menu « Afficher MCSM » / « Quitter » ;
//! - fermer la fenêtre la range dans la zone de notification, MCSM continue de tourner.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use mcsm_core::manager::Manager;
use mcsm_core::sync::lock;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

/// Demande venant de l'icône.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Réafficher (ou mettre au premier plan) la fenêtre.
    Show,
    /// Arrêter proprement les serveurs puis quitter MCSM.
    Quit,
}

/// État partagé entre l'icône, la fenêtre et la boucle principale.
pub struct Shell {
    events: Mutex<Receiver<TrayEvent>>,
    /// Contexte de la fenêtre ouverte, pour la réveiller quand l'icône est cliquée.
    window: Arc<Mutex<Option<egui::Context>>>,
    /// Quitter pour de bon à la prochaine fermeture de fenêtre.
    exit: AtomicBool,
    _tray: imp::Tray,
}

impl Shell {
    /// Enregistre l'icône. `None` si aucun hôte de zone de notification n'est disponible :
    /// la fermeture de la fenêtre quitte alors l'application comme avant.
    pub fn start(manager: &Arc<Manager>) -> Option<Arc<Self>> {
        let (tx, rx) = mpsc::channel();
        let running = Arc::new(AtomicUsize::new(manager.running_count()));
        let window = Arc::new(Mutex::new(None::<egui::Context>));
        let notifier = Notifier {
            tx,
            running: Arc::clone(&running),
            window: Arc::clone(&window),
        };
        let tray = match imp::Tray::spawn(notifier) {
            Ok(t) => t,
            Err(e) => {
                eprintln!(
                    "mcsm : pas d'icône de notification ({e}) — fermer la fenêtre quittera MCSM"
                );
                return None;
            }
        };
        spawn_status_updater(Arc::downgrade(manager), tray.refresher(), running);
        Some(Arc::new(Self {
            events: Mutex::new(rx),
            window,
            exit: AtomicBool::new(false),
            _tray: tray,
        }))
    }

    /// Fenêtre ouverte (ou fermée avec `None`).
    pub fn set_window(&self, ctx: Option<egui::Context>) {
        *lock(&self.window) = ctx;
    }

    /// Événement en attente, sans bloquer.
    pub fn try_event(&self) -> Option<TrayEvent> {
        lock(&self.events).try_recv().ok()
    }

    /// Attend le prochain événement (fenêtre fermée). `Quit` si l'icône a disparu.
    pub fn wait_event(&self) -> TrayEvent {
        lock(&self.events).recv().unwrap_or(TrayEvent::Quit)
    }

    /// Marque la sortie définitive.
    pub fn request_exit(&self) {
        self.exit.store(true, Ordering::SeqCst);
    }

    /// La sortie définitive a-t-elle été demandée ?
    pub fn exiting(&self) -> bool {
        self.exit.load(Ordering::SeqCst)
    }
}

/// Met à jour l'infobulle (nombre de serveurs en ligne) quand il change. `refresh` signale
/// le changement à l'icône et renvoie `false` quand elle a disparu.
fn spawn_status_updater(
    manager: std::sync::Weak<Manager>,
    refresh: impl Fn() -> bool + Send + 'static,
    running: Arc<AtomicUsize>,
) {
    std::thread::spawn(move || {
        while let Some(m) = manager.upgrade() {
            let now = m.running_count();
            drop(m);
            let alive = if running.swap(now, Ordering::SeqCst) == now {
                true
            } else {
                refresh()
            };
            if !alive {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// Ce que l'icône transmet à l'application (événements, nombre de serveurs en ligne).
pub struct Notifier {
    tx: Sender<TrayEvent>,
    running: Arc<AtomicUsize>,
    window: Arc<Mutex<Option<egui::Context>>>,
}

impl Notifier {
    /// Transmet un événement et réveille la fenêtre ouverte.
    pub fn send(&self, event: TrayEvent) {
        let _ = self.tx.send(event);
        if let Some(ctx) = lock(&self.window).as_ref() {
            ctx.request_repaint();
        }
    }

    /// « N serveurs en ligne ».
    pub fn status_line(&self) -> String {
        match self.running.load(Ordering::SeqCst) {
            0 => "Aucun serveur en ligne".to_owned(),
            1 => "1 serveur en ligne".to_owned(),
            n => format!("{n} serveurs en ligne"),
        }
    }
}

/// Mélange linéaire de deux composantes (`weight` sur 255 pour `to`).
fn mix(from: u8, to: u8, weight: u32) -> u8 {
    let start = u32::from(from).saturating_mul(255_u32.saturating_sub(weight));
    let end = u32::from(to).saturating_mul(weight);
    let value = start.saturating_add(end).checked_div(255).unwrap_or(0);
    u8::try_from(value).unwrap_or(u8::MAX)
}

/// Icône MCSM (losange dégradé sarcelle → cyan) en ARGB32 gros-boutiste, `size × size`.
#[must_use]
pub fn icon_argb(size: u32) -> Vec<u8> {
    let center = size / 2;
    let outer = center.saturating_sub(1);
    let inner = outer.saturating_mul(3) / 5;
    let span = size.saturating_mul(2).max(1);
    (0..size)
        .flat_map(|row| (0..size).map(move |col| (col, row)))
        .flat_map(|(col, row)| {
            let dist = col.abs_diff(center).saturating_add(row.abs_diff(center));
            let ring = dist >= inner.saturating_add(2) || dist <= inner.saturating_sub(2);
            // Dégradé de #00c4a3 (haut-gauche) à #12a8d8 (bas-droite).
            let weight = col
                .saturating_add(row)
                .saturating_mul(255)
                .checked_div(span)
                .unwrap_or(0);
            if dist <= outer && ring {
                [
                    0xff,
                    mix(0x00, 0x12, weight),
                    mix(0xc4, 0xa8, weight),
                    mix(0xa3, 0xd8, weight),
                ]
            } else {
                [0, 0, 0, 0]
            }
        })
        .collect()
}

/// Même icône en RGBA (fenêtre, zone de notification Windows).
#[must_use]
pub fn icon_rgba(size: u32) -> Vec<u8> {
    icon_argb(size)
        .chunks_exact(4)
        .flat_map(|px| match *px {
            [a, r, g, b] => [r, g, b, a],
            _ => [0; 4],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_expected_size_and_shape() {
        let px = icon_argb(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        // Coin transparent, sommet du losange opaque.
        assert_eq!(px[0], 0);
        let top = (32 + 16) * 4;
        assert_eq!(px[top], 0xff);
    }
}
