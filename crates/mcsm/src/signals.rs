//! Arrêt propre sur signal.
//!
//! Fermeture de session, `kill`, Ctrl+C, arrêt du service : MCSM arrête d'abord les serveurs
//! (sauvegarde du monde), puis quitte. Sans cela, les serveurs continuaient sans MCSM, et une
//! nouvelle instance pouvait relancer le même monde par-dessus.

use std::sync::Arc;
use std::time::Duration;

use mcsm_core::{Manager, tr};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

/// Délai laissé à chaque serveur pour s'arrêter (`stop`), au-delà il est tué.
const GRACE: Duration = Duration::from_mins(1);

/// Surveille les signaux d'arrêt dans un fil dédié. Échec d'installation : MCSM fonctionne
/// comme avant (le signal par défaut termine le processus).
pub fn stop_servers_on_signal(manager: &Arc<Manager>) {
    let Ok(mut signals) = Signals::new([SIGTERM, SIGINT, SIGHUP]) else {
        return;
    };
    let manager = Arc::downgrade(manager);
    std::thread::spawn(move || {
        if signals.forever().next().is_none() {
            return;
        }
        if let Some(m) = manager.upgrade() {
            if m.running_count() > 0 || m.has_pending_work() {
                eprintln!(
                    "{}",
                    tr!(
                        "MCSM s'arrête : arrêt propre des serveurs et fin des tâches en cours…",
                        "MCSM is stopping: shutting the servers down cleanly and finishing jobs…"
                    )
                );
            }
            m.shutdown_all(GRACE);
        }
        quit();
    });
}

#[expect(
    clippy::exit,
    reason = "fin demandée par un signal, une fois les serveurs arrêtés"
)]
fn quit() -> ! {
    std::process::exit(0)
}
