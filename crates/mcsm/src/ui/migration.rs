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
    after: After,
}

/// Sort du serveur d'origine une fois la copie importée (« Déplacer »).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum After {
    #[default]
    Keep,
    /// Retiré de MCSM sur la source, fichiers conservés.
    Remove,
    /// Supprimé avec ses fichiers sur la source.
    Delete,
}

#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Copy { restart: bool, after: After },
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
        ui.label(tr!(
            "Ensuite, sur le PC source :",
            "Then, on the source PC:"
        ));
        ui.radio_value(
            &mut self.after,
            After::Keep,
            tr!("Garder l'original (copie)", "Keep the original (copy)"),
        );
        ui.radio_value(
            &mut self.after,
            After::Remove,
            tr!(
                "Retirer l'original de MCSM, fichiers gardés sur le disque (déplacer)",
                "Remove the original from MCSM, keeping its files on disk (move)"
            ),
        );
        ui.radio_value(
            &mut self.after,
            After::Delete,
            tr!(
                "Supprimer l'original et ses fichiers — irréversible (déplacer)",
                "Delete the original and its files — irreversible (move)"
            ),
        );
        if self.after == After::Delete {
            ui.colored_label(
                theme::WARN,
                tr!(
                    "Seulement après une copie vérifiée et importée. Les changements faits sur la source après le début de la copie seraient perdus.",
                    "Only after a verified, imported copy. Changes made on the source after the copy started would be lost."
                ),
            );
        }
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
                    after: self.after,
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
        task: Task<(ServerSummary, Option<Result<(), String>>)>,
        progress: Arc<Mutex<String>>,
        pause: Arc<Pause>,
    },
    /// Copie importée ; résultat du retrait de l'original si « Déplacer » a été choisi.
    Finished(Result<(ServerSummary, Option<Result<(), String>>), String>),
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
    fn start(&mut self, manager: Arc<Manager>, ctx: &egui::Context, restart: bool, after: After) {
        let source = self.source.clone();
        let server = self.server.clone();
        let name = self.form.name.trim().to_owned();
        let progress = Arc::new(Mutex::new(tr!("Connexion…", "Connecting…").to_owned()));
        let current = Arc::clone(&progress);
        let pause = Arc::new(Pause::default());
        let control = Arc::clone(&pause);
        let task = Task::spawn(ctx, move || {
            let incoming = Incoming::new(&manager, &source, &server.0).with_pause(&control);
            let copy = incoming
                .copy(&name, restart, &|step| {
                    step.clone_into(&mut lock(&current));
                })
                .map_err(|error| error.to_string())?;
            // L'original n'est retiré qu'une fois la copie vérifiée et enregistrée ici.
            let removed = (after != After::Keep).then(|| {
                tr!(
                    "Retrait de l'original sur la source…",
                    "Removing the original on the source…"
                )
                .clone_into(&mut lock(&current));
                incoming
                    .remove_source(after == After::Delete)
                    .map_err(|error| error.to_string())
            });
            Ok((copy, removed))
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
            Stage::Finished(Ok((server, removed))) => {
                ui.label(trf!("« {} » est prêt sur ce PC. Vérifie Java, le port et les réglages réseau avant le premier démarrage.","“{}” is ready on this PC. Review Java, port and network settings before starting it.", server.name));
                match removed {
                    Some(Ok(())) => {
                        ui.label(tr!(
                            "L'original a été retiré du PC source.",
                            "The original was removed from the source PC."
                        ));
                    }
                    Some(Err(error)) => {
                        ui.colored_label(
                            theme::WARN,
                            trf!(
                                "Copie réussie, mais l'original n'a pas pu être retiré : {error}",
                                "Copy done, but the original could not be removed: {error}"
                            ),
                        );
                    }
                    None => {}
                }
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
        Some(Choice::Copy { restart, after }) => {
            dialog.start(Arc::clone(&app.manager), ctx, restart, after);
        }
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

    /// Hôte source réel (accès distant actif, transferts permis) et copie par l'interface.
    /// Renvoie l'hôte source, le dossier d'origine et le gestionnaire local.
    fn copy_through_ui(
        extra: &[&str],
    ) -> (
        tempfile::TempDir,
        tempfile::TempDir,
        Arc<Manager>,
        std::path::PathBuf,
        Arc<Manager>,
    ) {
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
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc, Arc::clone(&local), None);
        app.set_target(Target::Remote(Arc::new(remote::Link::new(profile))));
        let mut render = |ui: &mut egui::Ui| {
            app.refresh(false);
            button(&mut app, ui, &server);
            show(&mut app, &ctx);
        };
        let labels: Vec<&str> = std::iter::once(tr!("Copier sur ce PC", "Copy to this PC"))
            .chain(extra.iter().copied())
            .chain([
                trust_label(),
                tr!("Copier", "Copy"),
                tr!("Afficher la copie", "Show local copy"),
            ])
            .collect();
        for label in labels {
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
        drop(listener);
        (source, target, host, dir, local)
    }

    #[test]
    fn move_removes_the_source_entry_but_keeps_its_files() {
        let (_s, _t, host, dir, local) = copy_through_ui(&[tr!(
            "Retirer l'original de MCSM, fichiers gardés sur le disque (déplacer)",
            "Remove the original from MCSM, keeping its files on disk (move)"
        )]);
        assert_eq!(local.list().len(), 1);
        assert_eq!(host.list(), [], "l'original doit être retiré de la source");
        assert_eq!(
            std::fs::read(dir.join("world/level.dat")).unwrap(),
            b"world"
        );
    }

    #[test]
    fn move_with_deletion_erases_the_source_files_after_a_verified_copy() {
        let (_s, _t, host, dir, local) = copy_through_ui(&[tr!(
            "Supprimer l'original et ses fichiers — irréversible (déplacer)",
            "Delete the original and its files — irreversible (move)"
        )]);
        let copy = &local.list()[0];
        assert_eq!(
            std::fs::read(copy.dir.join("world/level.dat")).unwrap(),
            b"world"
        );
        assert_eq!(host.list(), []);
        assert!(!dir.exists());
    }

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
        assert_eq!(
            actions,
            [Choice::Copy {
                restart: false,
                after: After::Keep
            }]
        );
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
        assert_eq!(
            actions,
            [Choice::Copy {
                restart: true,
                after: After::Keep
            }]
        );
    }
}
