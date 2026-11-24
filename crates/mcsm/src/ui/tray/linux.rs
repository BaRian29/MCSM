//! Linux : `StatusNotifierItem` (D-Bus) via `ksni`.

use ksni::blocking::TrayMethods as _;

use super::{Notifier, TrayEvent, icon_argb};

/// Icône enregistrée auprès de l'hôte de la zone de notification.
pub struct Tray(ksni::blocking::Handle<Notifier>);

impl Tray {
    /// Enregistre l'icône.
    ///
    /// # Errors
    /// Aucun hôte de zone de notification sur le bus de session.
    pub fn spawn(notifier: Notifier) -> Result<Self, String> {
        notifier.spawn().map(Self).map_err(|e| e.to_string())
    }

    /// Rafraîchit l'infobulle et le menu ; `false` si l'icône a disparu.
    pub fn refresher(&self) -> impl Fn() -> bool + Send + 'static {
        let handle = self.0.clone();
        move || {
            handle.update(|_| ());
            !handle.is_closed()
        }
    }
}

impl ksni::Tray for Notifier {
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
