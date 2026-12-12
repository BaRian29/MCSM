//! Un seul fil par hôte pour les lectures périodiques de l'interface.

use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use mcsm_core::manager::JobInfo;
use mcsm_core::model::ServerSummary;
use mcsm_core::remote::Session;
use mcsm_core::sync::lock;

use crate::target::Target;

pub struct Poll {
    pub servers: Result<Vec<ServerSummary>, String>,
    pub jobs: Vec<JobInfo>,
    pub session: Option<Session>,
}

impl Poll {
    fn read(target: &Target, cached: &mut Option<(Instant, Session)>) -> Self {
        let servers = target.list().map_err(|e| e.to_string());
        let jobs = if servers.is_ok() {
            // L'hôte peut modifier les droits d'une session déjà ouverte.
            if let Target::Remote(link) = target
                && cached
                    .as_ref()
                    .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(12))
            {
                *cached = link.session().ok().map(|session| (Instant::now(), session));
            }
            target.jobs()
        } else {
            // Retirer les droits hors ligne et les relire dès la reconnexion.
            *cached = None;
            Vec::new()
        };
        Self {
            servers,
            jobs,
            session: cached.as_ref().map(|(_, s)| s.clone()),
        }
    }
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
            let mut session = None;
            while out.strong_count() > 0 {
                let elapsed = last.map_or(period, |t: Instant| t.elapsed());
                if elapsed >= period {
                    let poll = Poll::read(&target, &mut session);
                    let Some(slot) = out.upgrade() else { break };
                    *lock(&slot) = Some(poll);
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
    use crate::ui::App;
    use mcsm_core::remote::{Link, Profile};
    use mcsm_core::{Manager, Paths, remote};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn wait_for_connection(app: &mut App, online: bool) {
        app.refresh(true);
        let start = Instant::now();
        while app.target_error.is_none() != online {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "hôte non actualisé"
            );
            std::thread::sleep(Duration::from_millis(10));
            app.refresh(false);
        }
    }

    #[test]
    fn reconnect_restores_permissions_without_reselecting_the_host() {
        let root = tempfile::tempdir().unwrap();
        let manager = Manager::open(Paths::rooted(root.path())).unwrap();
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut app = App::new(&cc, Arc::clone(&manager), None);
        manager
            .update_global(|g| {
                g.remote.bind = "127.0.0.1:0".into();
                g.remote.verifier = remote::verifier_of(&[1; 32]);
                g.remote.allow_files = true;
                g.remote.allow_migration = true;
            })
            .unwrap();
        // L'hôte refuse la première connexion puis devient joignable sans changer de cible.
        let listener = remote::serve(&manager).unwrap();
        app.set_target(Target::Remote(Arc::new(Link::new(Profile {
            name: "test".into(),
            address: listener.addr.to_string(),
            fingerprint: listener.fingerprint.clone(),
            token: "01".repeat(32),
            role: None,
        }))));
        wait_for_connection(&mut app, false);
        manager.update_global(|g| g.remote.enabled = true).unwrap();
        wait_for_connection(&mut app, true);
        let recovered = app
            .session
            .as_ref()
            .is_some_and(|s| s.grant.role == remote::Role::Admin && s.supports("migration"));
        manager.update_global(|g| g.remote.enabled = false).unwrap();
        wait_for_connection(&mut app, false);
        assert!(recovered, "la liste est revenue sans les droits de l'hôte");
        assert!(!app.can("create_server") && !app.supports("migration"));
        app.set_target(Target::Local(manager));
        assert!(app.can("create_server") && app.supports("schedule"));
    }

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
