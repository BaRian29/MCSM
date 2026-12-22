//! Explication d'un plantage, commune au bureau et au téléphone : causes reconnues,
//! correctifs proposés (avec confirmation) et rapport brut pour les codes Admin.

use egui::{RichText, Ui};
use mcsm_core::control::Request;
use mcsm_core::crash::{Diagnosis, Fix, fix_label};
use mcsm_core::tr;
use serde_json::Value;

use crate::Task;

/// Onglet du serveur vers lequel un correctif renvoie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Section {
    /// Mémoire, port, Java.
    Config,
    /// Recherche de mods, avec la dépendance à chercher.
    Content {
        query: String,
    },
    Backups,
    Resources,
}

/// Ce que le client doit faire après un geste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrashAction {
    /// Envoyer la requête (déjà confirmée) ; le texte décrit le succès.
    Send(Request, &'static str),
    Open(Section),
}

#[derive(Default)]
pub struct CrashPanel {
    server: String,
    diagnosis: Option<Result<Diagnosis, String>>,
    task: Task<Diagnosis>,
    /// Correctif en attente de confirmation.
    confirm: Option<Fix>,
    report: Option<Result<String, String>>,
    report_task: Task<String>,
}

impl CrashPanel {
    /// Relire le diagnostic au prochain affichage (nouveau plantage).
    pub fn invalidate(&mut self) {
        self.diagnosis = None;
        self.report = None;
        self.confirm = None;
        // Une réponse encore en route décrit le plantage d'avant.
        self.task = Task::default();
        self.report_task = Task::default();
    }

    /// `can` : le rôle permet-il cette opération ?
    pub fn show(
        &mut self,
        ui: &mut Ui,
        server: &str,
        can: &dyn Fn(&str) -> bool,
        call: impl Fn(Request) -> mcsm_core::Result<Value> + Send + Clone + 'static,
    ) -> Option<CrashAction> {
        if self.server != server {
            *self = Self {
                server: server.to_owned(),
                ..Self::default()
            };
        }
        if let Some(result) = self.task.take() {
            self.diagnosis = Some(result);
        }
        if let Some(result) = self.report_task.take() {
            self.report = Some(result);
        }
        if self.diagnosis.is_none() && !self.task.is_running() {
            let (call, req) = (
                call.clone(),
                Request::CrashDiagnosis {
                    server: server.to_owned(),
                },
            );
            self.task = Task::spawn(ui.ctx(), move || {
                let value = call(req).map_err(|e| e.to_string())?;
                serde_json::from_value(value).map_err(|e| e.to_string())
            });
        }
        ui.strong(tr!(
            "🔎 Pourquoi le serveur a planté",
            "🔎 Why the server crashed"
        ));
        let diagnosis = match &self.diagnosis {
            None => {
                ui.spinner();
                return None;
            }
            Some(Err(e)) => {
                ui.colored_label(ui.visuals().error_fg_color, e);
                return None;
            }
            Some(Ok(d)) => d.clone(),
        };
        let action = self.causes(ui, &diagnosis, server, can);
        self.raw_report(ui, &diagnosis, server, can, call);
        action
    }

    fn causes(
        &mut self,
        ui: &mut Ui,
        diagnosis: &Diagnosis,
        server: &str,
        can: &dyn Fn(&str) -> bool,
    ) -> Option<CrashAction> {
        if diagnosis.causes.is_empty() {
            ui.label(diagnosis.headline());
        }
        let mut action = None;
        for cause in &diagnosis.causes {
            ui.add_space(4.0);
            ui.label(RichText::new(&cause.title).strong());
            ui.label(&cause.detail);
            ui.horizontal_wrapped(|ui| {
                for fix in &cause.fixes {
                    let (op, _) = target(fix, server);
                    if ui
                        .add_enabled(op.is_none_or(can), egui::Button::new(fix_label(fix)))
                        .clicked()
                    {
                        match target(fix, server) {
                            (Some(_), Target::Send(..)) => self.confirm = Some(fix.clone()),
                            (_, Target::Open(section)) => action = Some(CrashAction::Open(section)),
                            (None, Target::Send(req, ok)) => {
                                action = Some(CrashAction::Send(req, ok));
                            }
                        }
                    }
                }
            });
        }
        if let Some(fix) = self.confirm.clone() {
            ui.separator();
            ui.label(tr!("Confirmer :", "Confirm:"));
            ui.strong(fix_label(&fix));
            ui.horizontal(|ui| {
                if ui.button(tr!("Confirmer", "Confirm")).clicked() {
                    if let (_, Target::Send(req, ok)) = target(&fix, server) {
                        action = Some(CrashAction::Send(req, ok));
                    }
                    self.confirm = None;
                }
                if ui.button(tr!("Annuler", "Cancel")).clicked() {
                    self.confirm = None;
                }
            });
        }
        action
    }

    /// Rapport brut, réservé aux codes Admin (il cite les chemins de l'hôte).
    fn raw_report(
        &mut self,
        ui: &mut Ui,
        diagnosis: &Diagnosis,
        server: &str,
        can: &dyn Fn(&str) -> bool,
        call: impl Fn(Request) -> mcsm_core::Result<Value> + Send + 'static,
    ) {
        let Some(name) = &diagnosis.report else {
            return;
        };
        if !can("crash_report") {
            return;
        }
        match &self.report {
            None if self.report_task.is_running() => {
                ui.spinner();
            }
            None => {
                if ui
                    .button(tr!("Voir le rapport de plantage", "Show the crash report"))
                    .clicked()
                {
                    let req = Request::CrashReport {
                        server: server.to_owned(),
                        file: Some(name.clone()),
                    };
                    self.report_task = Task::spawn(ui.ctx(), move || {
                        let value = call(req).map_err(|e| e.to_string())?;
                        Ok(value
                            .get("report")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned())
                    });
                }
            }
            Some(Err(e)) => {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            Some(Ok(text)) => {
                egui::CollapsingHeader::new(name.as_str())
                    .default_open(true)
                    .show(ui, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("crash_report")
                            .max_height(320.0)
                            .show(ui, |ui| {
                                ui.label(RichText::new(text).monospace().small());
                            });
                    });
            }
        }
    }
}

enum Target {
    Send(Request, &'static str),
    Open(Section),
}

/// Opération à autoriser (`None` : simple navigation) et effet d'un correctif.
fn target(fix: &Fix, server: &str) -> (Option<&'static str>, Target) {
    let server = server.to_owned();
    match fix {
        Fix::DisableMod { file } => (
            Some("set_content_enabled"),
            Target::Send(
                Request::SetContentEnabled {
                    server,
                    file: file.clone(),
                    enabled: false,
                },
                tr!("Mod désactivé", "Mod turned off"),
            ),
        ),
        Fix::RollbackMod { file } => (
            Some("rollback_content"),
            Target::Send(
                Request::RollbackContent {
                    server,
                    file: file.clone(),
                },
                tr!("Version précédente remise", "Previous version restored"),
            ),
        ),
        Fix::InstallJava { major } => (
            Some("install_java"),
            Target::Send(
                Request::InstallJava { major: *major },
                tr!("Installation de Java lancée", "Java installation started"),
            ),
        ),
        Fix::AcceptEula => (
            Some("accept_eula"),
            Target::Send(
                Request::AcceptEula { server },
                tr!("EULA acceptée", "EULA accepted"),
            ),
        ),
        Fix::SearchDependency { query } => (
            None,
            Target::Open(Section::Content {
                query: query.clone(),
            }),
        ),
        Fix::Memory | Fix::Port => (None, Target::Open(Section::Config)),
        Fix::RestoreBackup => (None, Target::Open(Section::Backups)),
        Fix::LagDiagnosis => (None, Target::Open(Section::Resources)),
    }
}
