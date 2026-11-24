//! Windows : icône de la zone de notification (`tray-icon`), dans un fil dédié qui pompe
//! ses propres messages Win32 — la fenêtre egui peut être fermée sans que l'icône se fige.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    TranslateMessage,
};

use super::{Notifier, TrayEvent, icon_rgba};

/// Taille de l'icône (Windows la redimensionne selon l'échelle d'affichage).
const ICON_SIZE: u32 = 32;
/// Attente maximale entre deux tours de boucle (arrêt, infobulle).
const TICK_MS: u32 = 250;

/// Icône vivante tant que cette valeur existe.
pub struct Tray {
    stop: Arc<AtomicBool>,
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Tray {
    /// Crée l'icône dans son fil.
    ///
    /// # Errors
    /// Création de l'icône refusée par le système.
    pub fn spawn(notifier: Notifier) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, started) = mpsc::channel();
        let flag = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("mcsm-tray".into())
            .spawn(move || match Menus::build(&notifier) {
                Ok((icon, menus)) => {
                    let _ = ready.send(Ok(()));
                    run(&icon, &menus, &notifier, &flag);
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
        started
            .recv()
            .map_err(|_| "fil de l'icône interrompu".to_owned())??;
        Ok(Self { stop })
    }

    /// Le fil de l'icône relit lui-même le nombre de serveurs : rien à signaler.
    pub fn refresher(&self) -> impl Fn() -> bool + Send + 'static {
        let stop = Arc::clone(&self.stop);
        move || !stop.load(Ordering::SeqCst)
    }
}

/// Éléments du menu contextuel.
struct Menus {
    show: MenuItem,
    status: MenuItem,
    quit: MenuItem,
}

impl Menus {
    fn build(notifier: &Notifier) -> Result<(TrayIcon, Self), String> {
        let menus = Self {
            show: MenuItem::new("Afficher MCSM", true, None),
            status: MenuItem::new(notifier.status_line(), false, None),
            quit: MenuItem::new("Quitter", true, None),
        };
        let menu = Menu::new();
        menu.append_items(&[
            &menus.show,
            &menus.status,
            &PredefinedMenuItem::separator(),
            &menus.quit,
        ])
        .map_err(|e| e.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_tooltip(tooltip(notifier))
            .with_icon(rgba_icon()?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| e.to_string())?;
        Ok((icon, menus))
    }
}

fn tooltip(notifier: &Notifier) -> String {
    format!("MCSM — {}", notifier.status_line())
}

fn rgba_icon() -> Result<Icon, String> {
    Icon::from_rgba(icon_rgba(ICON_SIZE), ICON_SIZE, ICON_SIZE).map_err(|e| e.to_string())
}

/// Traite les messages Win32 en attente (clics, menu) sans bloquer.
fn pump_messages() {
    let mut msg = MSG::default();
    // SAFETY: `msg` est une structure locale valide ; fenêtre nulle = tous les messages du fil.
    while unsafe { PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
        // SAFETY: `msg` vient d'être rempli par `PeekMessageW`.
        unsafe {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
}

fn run(icon: &TrayIcon, menus: &Menus, notifier: &Notifier, stop: &AtomicBool) {
    let mut shown = notifier.status_line();
    let mut last_check = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        // SAFETY: aucune poignée attendue (liste vide) ; réveil au premier message ou après
        // `TICK_MS` millisecondes.
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, TICK_MS, QS_ALLINPUT);
        }
        pump_messages();
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == *menus.show.id() {
                notifier.send(TrayEvent::Show);
            } else if event.id == *menus.quit.id() {
                notifier.send(TrayEvent::Quit);
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                notifier.send(TrayEvent::Show);
            }
        }
        if last_check.elapsed() >= Duration::from_secs(2) {
            last_check = Instant::now();
            let now = notifier.status_line();
            if now != shown {
                let _ = icon.set_tooltip(Some(tooltip(notifier)));
                menus.status.set_text(&now);
                shown = now;
            }
        }
    }
}
