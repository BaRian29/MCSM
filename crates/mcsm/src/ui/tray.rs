//! Icône dans la zone de notification (protocole `StatusNotifierItem`, KDE Plasma et
//! autres bureaux compatibles).
//!
//! - clic gauche : réaffiche la fenêtre ;
//! - clic droit : menu « Afficher MCSM » / « Quitter » ;
//! - fermer la fenêtre la range dans la zone de notification, MCSM continue de tourner.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use ksni::blocking::TrayMethods as _;
use mcsm_core::manager::Manager;
use mcsm_core::sync::lock;
use mcsm_core::{tr, trf};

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
    /// Pour demander l'affichage depuis un autre fil (deuxième lancement de MCSM).
    sender: Mutex<Sender<TrayEvent>>,
    /// Contexte de la fenêtre ouverte, pour la réveiller quand l'icône est cliquée.
    window: Arc<Mutex<Option<egui::Context>>>,
    /// Quitter pour de bon à la prochaine fermeture de fenêtre.
    exit: AtomicBool,
    handle: ksni::blocking::Handle<McsmTray>,
}

impl Shell {
    /// Enregistre l'icône. `None` si aucun hôte de zone de notification n'est disponible :
    /// la fermeture de la fenêtre quitte alors l'application comme avant.
    pub fn start(manager: &Arc<Manager>) -> Option<Arc<Self>> {
        let (tx, rx) = mpsc::channel();
        let running = Arc::new(AtomicUsize::new(manager.running_count()));
        let window = Arc::new(Mutex::new(None::<egui::Context>));
        let tray = McsmTray {
            tx: tx.clone(),
            running: Arc::clone(&running),
            window: Arc::clone(&window),
        };
        let handle = match tray.spawn() {
            Ok(h) => h,
            Err(e) => {
                eprintln!(
                    "{}",
                    trf!(
                        "mcsm : pas d'icône de notification ({e}) — fermer la fenêtre quittera MCSM",
                        "mcsm: no tray icon ({e}) — closing the window will quit MCSM"
                    )
                );
                return None;
            }
        };
        let shell = Arc::new(Self {
            events: Mutex::new(rx),
            sender: Mutex::new(tx),
            window,
            exit: AtomicBool::new(false),
            handle: handle.clone(),
        });
        spawn_status_updater(Arc::downgrade(manager), handle, running);
        Some(shell)
    }

    /// Réaffiche la fenêtre (rouverte si elle était rangée dans la zone de notification).
    pub fn request_show(&self) {
        // Récepteur fermé : MCSM est en train de quitter, rien à afficher.
        let _ = lock(&self.sender).send(TrayEvent::Show);
        if let Some(ctx) = lock(&self.window).as_ref() {
            ctx.request_repaint();
        }
    }

    /// Redessine le menu et l'infobulle (après un changement de langue).
    pub fn refresh_menu(&self) {
        self.handle.update(|_| ());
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
    ///
    /// Ordres `Relaxed` dans ce module : drapeau et compteur autonomes, qui ne publient
    /// aucune autre donnée (rien à synchroniser au-delà de leur propre valeur).
    pub fn request_exit(&self) {
        self.exit.store(true, Ordering::Relaxed);
    }

    /// La sortie définitive a-t-elle été demandée ?
    pub fn exiting(&self) -> bool {
        self.exit.load(Ordering::Relaxed)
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
            if running.swap(now, Ordering::Relaxed) != now {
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
        // Ignoré volontairement : l'application est en train de quitter (récepteur fermé).
        let _ = self.tx.send(event);
        if let Some(ctx) = lock(&self.window).as_ref() {
            ctx.request_repaint();
        }
    }

    fn status_line(&self) -> String {
        match self.running.load(Ordering::Relaxed) {
            0 => tr!("Aucun serveur en ligne", "No server online").to_owned(),
            1 => tr!("1 serveur en ligne", "1 server online").to_owned(),
            n => trf!("{n} serveurs en ligne", "{n} servers online"),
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
            description: trf!(
                "{} — clic gauche : afficher, clic droit : quitter",
                "{} — left click: show, right click: quit",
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
                label: tr!("Afficher MCSM", "Show MCSM").into(),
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
                label: tr!("Quitter", "Quit").into(),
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
