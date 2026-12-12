//! Copie d'un hôte appairé vers ce PC.
use eframe::egui;
use std::sync::{Arc, Mutex};

use mcsm_core::model::{ServerId, ServerSummary};
use mcsm_core::remote::{
    Profile, Role,
    migration::{Incoming, Pause},
};
use mcsm_core::sync::lock;
use mcsm_core::{Manager, tr, trf};
use mcsm_widgets::Task;

use super::{App, Host, Page, Target, theme};

#[derive(Default)]
struct Form {
    name: String,
    trusted: bool,
    pending: bool,
    restart: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Copy { restart: bool },
    Close,
    Open(ServerId),
}

fn trust_label() -> &'static str {
    tr!("Je fais confiance à cet hôte", "I trust this host")
}

impl Form {
    fn show(&mut self, ui: &mut egui::Ui) -> Option<Choice> {
        ui.label(tr!("Nom de la copie locale", "Name of the local copy"));
        ui.text_edit_singleline(&mut self.name);
        if self.pending {
            ui.label(tr!(
                "Une copie est en attente. Reprendre conserve les données déjà reçues.",
                "A transfer is pending. Resume to keep the data already received."
            ));
            ui.checkbox(
                &mut self.restart,
                tr!("Recommencer depuis zéro", "Start over"),
            );
        }
        let resume = self.pending && !self.restart;
        if !resume {
            ui.label(tr!("Arrête le serveur sur l’hôte avant la copie. Le serveur d’origine restera sur place.", "Stop the server on the host before copying. The original server will stay in place."));
        }
        ui.label(tr!(
            "Les fichiers peuvent contenir du code exécutable et des secrets de plugins. Vérifie la copie avant de la démarrer. Les tâches et le redémarrage automatique seront désactivés.",
            "Files may include executable code and plugin secrets. Inspect the copy before starting it. Schedules and automatic restart will be disabled."
        ));
        ui.checkbox(&mut self.trusted, trust_label());
        let name = self.name.trim();
        let ready = self.trusted
            && !name.is_empty()
            && name.chars().count() <= 200
            && !name.chars().any(char::is_control);
        let label = if resume {
            tr!("Reprendre", "Resume")
        } else {
            tr!("Copier", "Copy")
        };
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, theme::primary(label)).clicked() {
                Some(Choice::Copy {
                    restart: self.pending && self.restart,
                })
            } else if ui.button(tr!("Fermer", "Close")).clicked() {
                Some(Choice::Close)
            } else {
                None
            }
        })
        .inner
    }
}

/// Ce dialogue suit l'opération même si l'utilisateur change d'hôte.
pub(super) struct Dialog {
    source: Profile,
    server: ServerId,
    form: Form,
    state: Stage,
}

enum Stage {
    Ready,
    Running {
        task: Task<ServerSummary>,
        progress: Arc<Mutex<String>>,
        pause: Arc<Pause>,
    },
    Finished(Result<ServerSummary, String>),
}

pub(super) fn button(app: &mut App, ui: &mut egui::Ui, server: &ServerSummary) {
    let Target::Remote(link) = &app.target else {
        return;
    };
    if !app
        .session
        .as_ref()
        .is_some_and(|s| s.grant.role == Role::Admin && s.supports("migration"))
    {
        return;
    }
    let enabled = app.migration.is_none() && app.host == Host::Serving;
    if ui
        .add_enabled(
            enabled,
            egui::Button::new(tr!("Copier sur ce PC", "Copy to this PC")),
        )
        .clicked()
    {
        let pending = Incoming::new(&app.manager, &link.profile, &server.id.0).pending();
        app.migration = Some(Dialog {
            source: link.profile.clone(),
            server: server.id.clone(),
            form: Form {
                name: server.name.clone(),
                pending,
                ..Form::default()
            },
            state: Stage::Ready,
        });
    }
}

impl Dialog {
    fn start(&mut self, manager: Arc<Manager>, ctx: &egui::Context, restart: bool) {
        let source = self.source.clone();
        let server = self.server.clone();
        let name = self.form.name.trim().to_owned();
        let progress = Arc::new(Mutex::new(tr!("Connexion…", "Connecting…").to_owned()));
        let current = Arc::clone(&progress);
        let pause = Arc::new(Pause::default());
        let control = Arc::clone(&pause);
        let task = Task::spawn(ctx, move || {
            Incoming::new(&manager, &source, &server.0)
                .with_pause(&control)
                .copy(&name, restart, &|step| {
                    step.clone_into(&mut lock(&current));
                })
                .map_err(|error| error.to_string())
        });
        self.state = Stage::Running {
            task,
            progress,
            pause,
        };
    }

    fn poll(&mut self, manager: &Manager) {
        if let Stage::Running { task, .. } = &mut self.state
            && let Some(result) = task.take()
        {
            if result.is_err() {
                self.form.pending = Incoming::new(manager, &self.source, &self.server.0).pending();
                self.form.restart = false;
            }
            self.state = Stage::Finished(result);
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui) -> Option<Choice> {
        ui.set_max_width(405.0);
        ui.strong(trf!(
            "{} / {} → Ce PC",
            "{} / {} → This PC",
            self.source.name,
            self.server.0
        ));
        ui.separator();
        match &self.state {
            Stage::Ready => self.form.show(ui),
            Stage::Running {
                progress, pause, ..
            } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(lock(progress).as_str());
                    if pause.available() && ui.button(tr!("Interrompre", "Pause")).clicked() {
                        pause.pause();
                    }
                });
                None
            }
            Stage::Finished(Err(error)) => {
                ui.colored_label(theme::ERR, error);
                self.form.show(ui)
            }
            Stage::Finished(Ok(server)) => {
                ui.label(trf!("« {} » est prêt sur ce PC. Vérifie Java, le port et les réglages réseau avant le premier démarrage.","“{}” is ready on this PC. Review Java, port and network settings before starting it.", server.name));
                if ui
                    .add(theme::primary(tr!("Afficher la copie", "Show local copy")))
                    .clicked()
                {
                    Some(Choice::Open(server.id.clone()))
                } else if ui.button(tr!("Fermer", "Close")).clicked() {
                    Some(Choice::Close)
                } else {
                    None
                }
            }
        }
    }
}

pub(super) fn show(app: &mut App, ctx: &egui::Context) {
    let Some(dialog) = &mut app.migration else {
        return;
    };
    dialog.poll(&app.manager);
    let intent = egui::Window::new(tr!("Transfert vers ce PC", "Transfer to this PC"))
        .id(egui::Id::unique("migration"))
        .resizable(false)
        .show(ctx, |ui| dialog.contents(ui))
        .and_then(|r| r.inner)
        .flatten();
    match intent {
        Some(Choice::Copy { restart }) => dialog.start(Arc::clone(&app.manager), ctx, restart),
        Some(Choice::Open(id)) => {
            app.migration = None;
            app.set_target(Target::Local(Arc::clone(&app.manager)));
            app.page = Page::Servers;
            app.selected = Some(id);
        }
        Some(Choice::Close) => app.migration = None,
        None => {}
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use mcsm_widgets::ui_test::{frame, tap};

    #[test]
    fn desktop_copies_a_remote_world_and_selects_the_local_server() {
        use mcsm_core::{Paths, remote};
        use std::{
            fs,
            time::{Duration, Instant},
        };
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let host = Manager::open(Paths::rooted(source.path())).unwrap();
        let dir = host.paths().servers_dir.join("survie");
        fs::create_dir_all(dir.join("world")).unwrap();
        fs::write(dir.join("server.jar"), b"jar").unwrap();
        fs::write(dir.join("world/level.dat"), b"world").unwrap();
        let server = host.import_existing(&dir, Some("Survie")).unwrap();
        host.update_global(|g| {
            g.remote.bind = "127.0.0.1:0".into();
            g.remote.enabled = true;
            g.remote.verifier = remote::verifier_of(&[1; 32]);
            g.remote.allow_migration = true;
        })
        .unwrap();
        let listener = remote::serve(&host).unwrap();
        let profile = Profile {
            name: "source".into(),
            address: listener.addr.to_string(),
            fingerprint: listener.fingerprint.clone(),
            token: "01".repeat(32),
            role: None,
        };
        let local = Manager::open(Paths::rooted(target.path())).unwrap();
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc, Arc::clone(&local), None);
        app.set_target(Target::Remote(Arc::new(remote::Link::new(profile))));
        let mut render = |ui: &mut egui::Ui| {
            app.refresh(false);
            button(&mut app, ui, &server);
            show(&mut app, &ctx);
        };
        for label in [
            tr!("Copier sur ce PC", "Copy to this PC"),
            trust_label(),
            tr!("Copier", "Copy"),
            tr!("Afficher la copie", "Show local copy"),
        ] {
            let since = Instant::now();
            loop {
                let labels = frame(&ctx, vec![], &mut render);
                if labels.iter().any(|(t, _)| t == label) {
                    break;
                }
                assert!(
                    since.elapsed() < Duration::from_secs(8),
                    "{label} absent de {labels:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            tap(&ctx, label, &mut render);
        }
        assert!(!app.target.is_remote());
        let copy = app.selected_summary().unwrap();
        assert_ne!(copy.dir, dir);
        assert_eq!(
            fs::read(copy.dir.join("world/level.dat")).unwrap(),
            b"world"
        );
        assert_eq!(fs::read(dir.join("world/level.dat")).unwrap(), b"world");
        assert_eq!(local.list().len(), 1);
    }

    fn dialog(pending: bool) -> Form {
        Form {
            name: "Survie".into(),
            pending,
            ..Form::default()
        }
    }

    #[test]
    fn only_a_trusted_source_can_be_confirmed_and_resume_is_the_default() {
        let ctx = egui::Context::default();
        let mut form = dialog(true);
        let mut actions = Vec::new();
        let mut render = |ui: &mut egui::Ui| {
            if let Some(action) = form.show(ui) {
                actions.push(action);
            }
        };
        let resume = tr!("Reprendre", "Resume");
        tap(&ctx, resume, &mut render);
        tap(&ctx, trust_label(), &mut render);
        tap(&ctx, resume, &mut render);
        assert_eq!(actions, [Choice::Copy { restart: false }]);
    }

    #[test]
    fn restart_is_explicit_and_never_appears_for_a_new_transfer() {
        let ctx = egui::Context::default();
        let mut form = dialog(false);
        let first = frame(&ctx, Vec::new(), |ui| {
            assert_eq!(form.show(ui), None);
        });
        let restart = tr!("Recommencer depuis zéro", "Start over");
        assert!(!first.iter().any(|(t, _)| t == restart));
        form.pending = true;
        let mut actions = vec![];
        let mut render = |ui: &mut egui::Ui| {
            if let Some(action) = form.show(ui) {
                actions.push(action);
            }
        };
        tap(&ctx, restart, &mut render);
        tap(&ctx, trust_label(), &mut render);
        tap(&ctx, tr!("Copier", "Copy"), &mut render);
        assert_eq!(actions, [Choice::Copy { restart: true }]);
    }
}
