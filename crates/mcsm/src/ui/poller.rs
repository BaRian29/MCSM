//! Un seul fil par hôte pour les lectures périodiques de l'interface.

use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use mcsm_core::manager::JobInfo;
use mcsm_core::model::ServerSummary;
use mcsm_core::sync::lock;

use crate::target::Target;

pub struct Poll {
    pub servers: Result<Vec<ServerSummary>, String>,
    pub jobs: Vec<JobInfo>,
}

enum Work {
    Refresh,
    Read(Box<dyn FnOnce(&Target) + Send>),
}

pub struct Poller {
    work: SyncSender<Work>,
    latest: Arc<Mutex<Option<Poll>>>,
}

impl Poller {
    pub fn start(target: Target, ctx: egui::Context, period: Duration) -> Self {
        // Une lecture par donnée affichée. Borner aussi la file si l'on change
        // plusieurs fois de serveur pendant que l'hôte est injoignable.
        let (work, requests) = mpsc::sync_channel(8);
        let latest = Arc::new(Mutex::new(None));
        let out = Arc::downgrade(&latest);
        std::thread::spawn(move || {
            let mut last = None;
            while out.strong_count() > 0 {
                let elapsed = last.map_or(period, |t: Instant| t.elapsed());
                if elapsed >= period {
                    let servers = target.list().map_err(|e| e.to_string());
                    let jobs = if servers.is_ok() {
                        target.jobs()
                    } else {
                        Vec::new()
                    };
                    let Some(slot) = out.upgrade() else { break };
                    *lock(&slot) = Some(Poll { servers, jobs });
                    last = Some(Instant::now());
                    ctx.request_repaint();
                    continue;
                }
                match requests.recv_timeout(period.saturating_sub(elapsed)) {
                    Ok(Work::Read(read)) => {
                        read(&target);
                        ctx.request_repaint();
                    }
                    Ok(Work::Refresh) => last = None,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self { work, latest }
    }

    pub fn take(&self) -> Option<Poll> {
        lock(&self.latest).take()
    }

    pub fn poke(&self) {
        let _ = self.work.try_send(Work::Refresh);
    }
}

/// Source et instant d'une lecture pour le serveur sélectionné.
pub(super) struct ServerReads<'a> {
    target: &'a Target,
    poller: Option<&'a Poller>,
    server: &'a str,
    now: Instant,
}

impl<'a> ServerReads<'a> {
    pub fn new(target: &'a Target, poller: Option<&'a Poller>, server: &'a str) -> Self {
        Self {
            target,
            poller,
            server,
            now: Instant::now(),
        }
    }

    pub const fn is_remote(&self) -> bool {
        self.target.is_remote()
    }
}

/// Conserve la dernière valeur réussie et au plus une lecture en cours.
/// Abandonner la vue ou l'invalider déconnecte le résultat de l'ancien serveur.
pub(super) struct Refresh<T> {
    pub value: Option<T>,
    tried: Option<Instant>,
    pending: Option<Arc<OnceLock<T>>>,
}

impl<T> Default for Refresh<T> {
    fn default() -> Self {
        Self {
            value: None,
            tried: None,
            pending: None,
        }
    }
}

impl<T: Send + Sync + 'static> Refresh<T> {
    pub const fn is_loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn update(
        &mut self,
        source: &ServerReads<'_>,
        period: Duration,
        read: impl FnOnce(&Target, &str) -> mcsm_core::Result<T> + Send + 'static,
    ) {
        if let Some(slot) = &mut self.pending {
            // Le travail garde une référence faible en file, puis forte pendant la lecture.
            // Une fois ces références libérées, le résultat appartient uniquement à la vue.
            let Some(done) = Arc::get_mut(slot) else {
                return;
            };
            if let Some(value) = done.take() {
                self.value = Some(value);
            } else {
                self.tried = Some(source.now);
            }
            self.pending = None;
            return;
        }
        if self
            .tried
            .is_some_and(|t| source.now.saturating_duration_since(t) < period)
        {
            return;
        }
        self.tried = Some(source.now);
        if let Some(poller) = source.poller {
            let server = source.server.to_owned();
            let slot = Arc::new(OnceLock::new());
            let out = Arc::downgrade(&slot);
            let job = Work::Read(Box::new(move |target| {
                // Si la sélection a changé, ne pas interroger l'ancien serveur.
                if let Some(out) = out.upgrade()
                    && let Ok(value) = read(target, &server)
                {
                    let _ = out.set(value);
                }
            }));
            if poller.work.try_send(job).is_ok() {
                self.pending = Some(slot);
            }
        } else if !source.is_remote()
            && let Ok(value) = read(source.target, source.server)
        {
            self.value = Some(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcsm_core::remote::{Link, Profile};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn discarded_view_does_not_read_its_old_server() {
        let target = Target::Remote(Arc::new(Link::new(Profile {
            name: "test".into(),
            address: String::new(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        })));
        let (work, requests) = mpsc::sync_channel(1);
        let poller = Poller {
            work,
            latest: Arc::default(),
        };
        let called = Arc::new(AtomicBool::new(false));
        let capture = Arc::clone(&called);
        let mut old = Refresh::<()>::default();
        old.update(
            &ServerReads::new(&target, Some(&poller), "ancien"),
            Duration::ZERO,
            move |_, _| {
                capture.store(true, Ordering::Relaxed);
                Ok(())
            },
        );
        drop(old);
        let Work::Read(read) = requests.try_recv().unwrap() else {
            panic!("lecture attendue")
        };
        read(&target);
        assert!(!called.load(Ordering::Relaxed), "lecture obsolète exécutée");
    }
}
