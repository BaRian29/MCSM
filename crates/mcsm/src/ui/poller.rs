//! Interrogation en arrière-plan d'un hôte distant (liste des serveurs et tâches), pour que
//! la fenêtre ne se fige jamais sur un réseau lent.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use eframe::egui;
use mcsm_core::manager::JobInfo;
use mcsm_core::model::ServerSummary;

use crate::target::Target;

/// Résultat d'un passage.
pub struct Poll {
    pub servers: Result<Vec<ServerSummary>, String>,
    pub jobs: Vec<JobInfo>,
}

/// Réveil anticipé (`true` = un passage est demandé).
type Wake = (Mutex<bool>, Condvar);

/// Thread d'interrogation ; s'arrête à sa destruction.
pub struct Poller {
    stop: Arc<AtomicBool>,
    wake: Arc<Wake>,
    latest: Arc<Mutex<Option<Poll>>>,
}

impl Poller {
    /// Interroge `target` toutes les `period`.
    pub fn start(target: Target, ctx: egui::Context, period: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let wake: Arc<Wake> = Arc::new((Mutex::new(true), Condvar::new()));
        let latest = Arc::new(Mutex::new(None));
        let (s, w, l) = (Arc::clone(&stop), Arc::clone(&wake), Arc::clone(&latest));
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let poll = Poll {
                    servers: target.list().map_err(|e| e.to_string()),
                    jobs: target.jobs(),
                };
                if s.load(Ordering::Relaxed) {
                    break;
                }
                *l.lock().unwrap_or_else(PoisonError::into_inner) = Some(poll);
                ctx.request_repaint();
                wait(&w, period);
            }
        });
        Self { stop, wake, latest }
    }

    /// Dernier résultat, s'il est nouveau.
    pub fn take(&self) -> Option<Poll> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Demande un passage immédiat.
    pub fn poke(&self) {
        let (flag, cvar) = &*self.wake;
        *flag.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cvar.notify_one();
    }
}

/// Attend `period` ou un réveil anticipé, puis réarme le drapeau.
fn wait(wake: &Wake, period: Duration) {
    let (flag, cvar) = wake;
    *cvar
        .wait_timeout_while(
            flag.lock().unwrap_or_else(PoisonError::into_inner),
            period,
            |requested| !*requested,
        )
        .unwrap_or_else(PoisonError::into_inner)
        .0 = false;
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.poke();
    }
}
