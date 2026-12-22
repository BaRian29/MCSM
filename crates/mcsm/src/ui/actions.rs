//! Actions des boutons. Sur ce PC, les plus courtes sont immédiates ; vers un hôte distant elles partent en
//! arrière-plan, pour qu'un hôte lent ou éteint ne fige pas la fenêtre.

use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use eframe::egui;
use mcsm_core::{Result, tr};

use super::{App, Remote};
use crate::target::Target;

/// Suite d'une action, une fois son résultat connu (vrai = réussie).
type After = Box<dyn FnOnce(&mut App, bool)>;
type Job = Box<dyn FnOnce(&Target) + Send>;

struct Pending {
    /// Message de réussite (vide = rien à afficher).
    ok: String,
    after: After,
    since: Instant,
    /// Peut durer : son attente n'est pas anormale.
    alone: bool,
    result: Remote<()>,
}

/// Actions envoyées à l'hôte affiché, dans l'ordre des clics.
#[derive(Default)]
pub(super) struct Actions {
    queue: Option<Sender<Job>>,
    pending: Vec<Pending>,
}

impl Actions {
    /// L'hôte affiché change : les actions déjà envoyées finissent sur l'ancien.
    pub fn target_changed(&mut self) {
        self.queue = None;
    }

    fn send(&mut self, target: &Target, job: Job) {
        let queue = self.queue.get_or_insert_with(|| {
            let (queue, jobs) = mpsc::channel::<Job>();
            let target = target.clone();
            std::thread::spawn(move || {
                for job in jobs {
                    job(&target);
                }
            });
            queue
        });
        // Le fil ne s'arrête qu'une fois la file abandonnée : l'envoi ne peut pas échouer.
        let _ = queue.send(job);
    }

    /// Une réponse se fait-elle attendre ?
    pub fn waiting(&self) -> bool {
        self.pending
            .iter()
            .any(|p| !p.alone && p.since.elapsed() > Duration::from_millis(500))
    }

    pub fn waiting_text() -> &'static str {
        tr!(
            "En attente de la réponse de l'hôte…",
            "Waiting for the host's answer…"
        )
    }
}

impl App {
    /// Exécute `work` sur la cible, puis affiche `ok` ou l'erreur et appelle `after`.
    pub(super) fn act(
        &mut self,
        ok: impl Into<String>,
        work: impl FnOnce(&Target) -> Result<()> + Send + 'static,
        after: impl FnOnce(&mut Self, bool) + 'static,
    ) {
        self.start_action(ok.into(), work, Box::new(after), false);
    }

    /// Comme [`Self::act`], pour une action qui peut durer : toujours en arrière-plan, même sur
    /// ce PC, et sans retarder les suivantes.
    pub(super) fn act_long(
        &mut self,
        ok: impl Into<String>,
        work: impl FnOnce(&Target) -> Result<()> + Send + 'static,
        after: impl FnOnce(&mut Self, bool) + 'static,
    ) {
        self.start_action(ok.into(), work, Box::new(after), true);
    }

    /// Lance une tâche longue, suivie dans la liste des tâches. Une demande qui n'arrive pas
    /// jusqu'à l'hôte est affichée ici.
    pub(super) fn spawn_job(&mut self, req: mcsm_core::control::Request) {
        self.act_long("", move |t| t.run_job(req), |_, _| {});
    }

    fn start_action(
        &mut self,
        ok: String,
        work: impl FnOnce(&Target) -> Result<()> + Send + 'static,
        after: After,
        alone: bool,
    ) {
        if !self.target.is_remote() && !alone {
            let result = work(&self.target).map_err(|e| e.to_string());
            self.finish_action(&ok, after, result);
            return;
        }
        let slot = std::sync::Arc::default();
        let out = std::sync::Arc::clone(&slot);
        let ctx = self.ctx.clone();
        let job: Job = Box::new(move |target| {
            let result = work(target).map_err(|e| e.to_string());
            *mcsm_core::sync::lock(&out) = Some(result);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        if alone {
            let target = self.target.clone();
            std::thread::spawn(move || job(&target));
        } else {
            self.actions.send(&self.target, job);
        }
        self.actions.pending.push(Pending {
            ok,
            after,
            since: Instant::now(),
            alone,
            result: Remote::Loading(slot),
        });
    }

    fn finish_action(&mut self, ok: &str, after: After, result: std::result::Result<(), String>) {
        after(self, result.is_ok());
        match result {
            Ok(()) if ok.is_empty() => {}
            Ok(()) => self.toast(ok),
            Err(e) => self.toast_error(e),
        }
    }

    /// Affiche les réponses arrivées depuis la dernière image.
    pub(super) fn poll_actions(&mut self, ctx: &egui::Context) {
        for mut action in std::mem::take(&mut self.actions.pending) {
            action.result.poll();
            match action.result {
                Remote::Ready(()) => self.finish_action(&action.ok, action.after, Ok(())),
                Remote::Failed(e) => self.finish_action(&action.ok, action.after, Err(e)),
                Remote::Loading(_) => self.actions.pending.push(action),
                Remote::Idle => {}
            }
        }
        if !self.actions.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcsm_core::remote::{Link, Profile};
    use mcsm_core::{Manager, Paths};
    use std::sync::{Arc, Mutex};

    fn app() -> (tempfile::TempDir, App) {
        let root = tempfile::tempdir().unwrap();
        let manager = Manager::open(Paths::rooted(root.path())).unwrap();
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let app = App::new(&cc, manager, None);
        (root, app)
    }

    fn wait(app: &mut App) {
        let start = Instant::now();
        while !app.actions.pending.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10), "action perdue");
            std::thread::sleep(Duration::from_millis(5));
            app.poll_actions(&egui::Context::default());
        }
    }

    /// Un bouton attendait la réponse : la fenêtre restait figée jusqu'à 20 s.
    #[test]
    fn a_silent_host_does_not_freeze_the_window() {
        let (_root, mut app) = app();
        // Accepte la connexion (file d'attente du système) et ne répond jamais.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        app.set_target(Target::Remote(Arc::new(Link::new(Profile {
            name: "test".into(),
            address: silent.local_addr().unwrap().to_string(),
            fingerprint: "00".repeat(32),
            token: "01".repeat(32),
            role: None,
        }))));
        let start = Instant::now();
        app.act("fait", |t| t.stop("srv"), |_, _| {});
        assert!(start.elapsed() < Duration::from_secs(1), "fenêtre figée");
        assert_eq!(app.actions.pending.len(), 1);
    }

    #[test]
    fn remote_actions_keep_the_order_of_the_clicks_and_report_their_result() {
        let (_root, mut app) = app();
        app.set_target(Target::Remote(Arc::new(Link::new(Profile {
            name: "test".into(),
            address: "127.0.0.1:1".into(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        }))));
        app.toasts.clear();
        let order = Arc::new(Mutex::new(Vec::new()));
        for n in 0..20_u64 {
            let order = Arc::clone(&order);
            app.act(
                "fait",
                move |_| {
                    std::thread::sleep(Duration::from_millis(20_u64.saturating_sub(n)));
                    order.lock().unwrap().push(n);
                    Ok(())
                },
                |_, ok| assert!(ok),
            );
        }
        app.act(
            "fait",
            |_| Err(mcsm_core::Error::Invalid("refusé".into())),
            |_, ok| assert!(!ok),
        );
        wait(&mut app);
        assert_eq!(*order.lock().unwrap(), (0..20).collect::<Vec<_>>());
        assert_eq!(app.toasts.len(), 21);
        assert!(app.toasts.iter().any(|t| t.text == "refusé"));
    }

    /// L'installation demandée à un hôte injoignable était annoncée « lancée », puis rien.
    #[test]
    fn a_job_that_never_reaches_the_host_is_reported() {
        let (_root, mut app) = app();
        app.set_target(Target::Remote(Arc::new(Link::new(Profile {
            name: "test".into(),
            address: "127.0.0.1:1".into(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        }))));
        app.toasts.clear();
        app.spawn_job(mcsm_core::control::Request::InstallJava { major: 21 });
        wait(&mut app);
        assert_eq!(app.toasts.len(), 1);
        // Sur ce PC, l'échec est déjà montré par la tâche.
        let target = Target::Local(Arc::clone(&app.manager));
        let gone = mcsm_core::control::Request::Backup {
            server: "absent".into(),
        };
        assert!(target.run_job(gone).is_ok());
    }

    #[test]
    fn the_claude_model_is_saved_when_leaving_the_page() {
        let (_root, mut app) = app();
        app.settings.claude_model = Some("opus".into());
        crate::ui::settings::save_claude_model(&mut app);
        assert_eq!(app.manager.global().claude_model, "opus");
        assert!(app.settings.claude_model.is_none());
    }
}
