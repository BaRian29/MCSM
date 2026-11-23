//! Icône dans la zone de notification (protocole `StatusNotifierItem`, KDE Plasma et
//! autres bureaux compatibles).
//!
//! - clic gauche : réaffiche la fenêtre ;
//! - clic droit : menu « Afficher MCSM » / « Quitter » ;
//! - fermer la fenêtre la range dans la zone de notification, MCSM continue de tourner.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use eframe::egui;
use ksni::blocking::TrayMethods as _;
use mcsm_core::manager::Manager;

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
    _handle: ksni::blocking::Handle<McsmTray>,
}

impl Shell {
    /// Enregistre l'icône. `None` si aucun hôte de zone de notification n'est disponible :
    /// la fermeture de la fenêtre quitte alors l'application comme avant.
    pub fn start(manager: &Arc<Manager>) -> Option<Arc<Self>> {
        let (tx, rx) = mpsc::channel();
        let running = Arc::new(AtomicUsize::new(manager.running_count()));
        let window = Arc::new(Mutex::new(None::<egui::Context>));
        let tray = McsmTray {
            tx,
            running: Arc::clone(&running),
            window: Arc::clone(&window),
        };
        let handle = match tray.spawn() {
            Ok(h) => h,
            Err(e) => {
                eprintln!(
                    "mcsm : pas d'icône de notification ({e}) — fermer la fenêtre quittera MCSM"
                );
                return None;
            }
        };
        let shell = Arc::new(Self {
            events: Mutex::new(rx),
            window,
            exit: AtomicBool::new(false),
            _handle: handle.clone(),
        });
        spawn_status_updater(Arc::downgrade(manager), handle, running);
        Some(shell)
    }

    /// Fenêtre ouverte (ou fermée avec `None`).
    pub fn set_window(&self, ctx: Option<egui::Context>) {
        *self.window.lock().unwrap_or_else(PoisonError::into_inner) = ctx;
    }

    /// Événement en attente, sans bloquer.
    pub fn try_event(&self) -> Option<TrayEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_recv()
            .ok()
    }

    /// Attend le prochain événement (fenêtre fermée). `Quit` si l'icône a disparu.
    pub fn wait_event(&self) -> TrayEvent {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv()
            .unwrap_or(TrayEvent::Quit)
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

/// Met à jour l'infobulle (nombre de serveurs en ligne) quand il change.
fn spawn_status_updater(
    manager: std::sync::Weak<Manager>,
    handle: ksni::blocking::Handle<McsmTray>,
    running: Arc<AtomicUsize>,
) {
    std::thread::spawn(move || {
        while let Some(m) = manager.upgrade() {
            let now = m.running_count();
            drop(m);
            if running.swap(now, Ordering::SeqCst) != now {
                handle.update(|_| ());
            }
            if handle.is_closed() {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// L'icône elle-même.
pub struct McsmTray {
    tx: Sender<TrayEvent>,
    running: Arc<AtomicUsize>,
    window: Arc<Mutex<Option<egui::Context>>>,
}

impl McsmTray {
    fn send(&self, event: TrayEvent) {
        let _ = self.tx.send(event);
        if let Some(ctx) = self
            .window
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            ctx.request_repaint();
        }
    }

    fn status_line(&self) -> String {
        match self.running.load(Ordering::SeqCst) {
            0 => "Aucun serveur en ligne".to_owned(),
            1 => "1 serveur en ligne".to_owned(),
            n => format!("{n} serveurs en ligne"),
        }
    }
}

impl ksni::Tray for McsmTray {
    fn id(&self) -> String {
        "mcsm".into()
    }

    fn title(&self) -> String {
        "MCSM".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }

    fn icon_name(&self) -> String {
        "mcsm".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [22_u16, 32, 48]
            .into_iter()
            .map(|size| ksni::Icon {
                width: i32::from(size),
                height: i32::from(size),
                data: icon_argb(u32::from(size)),
            })
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "MCSM".into(),
            description: format!(
                "{} — clic gauche : afficher, clic droit : quitter",
                self.status_line()
            ),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayEvent::Show);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};
        vec![
            StandardItem {
                label: "Afficher MCSM".into(),
                icon_name: "window-restore".into(),
                activate: Box::new(|t: &mut Self| t.send(TrayEvent::Show)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.status_line(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quitter".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| t.send(TrayEvent::Quit)),
                ..Default::default()
            }
            .into(),
        ]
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
