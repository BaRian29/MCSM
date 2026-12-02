//! Connexion à un hôte MCSM et actions envoyées depuis l'interface.

use mcsm_core::trf;
use std::sync::Arc;

use mcsm_core::control::Request;
use mcsm_core::remote::{Grant, Link, Profile, Role};
use serde::de::DeserializeOwned;

use crate::task::Task;

/// Échec d'une requête à l'hôte.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    /// Code révoqué ou invalide : il faut ré-appairer.
    #[error("{0}")]
    Rejected(String),
    /// Hôte injoignable, ou erreur renvoyée par l'hôte.
    #[error("{0}")]
    Failed(String),
}

impl From<mcsm_core::Error> for HostError {
    fn from(e: mcsm_core::Error) -> Self {
        match e {
            mcsm_core::Error::AuthRejected(_) => Self::Rejected(e.to_string()),
            other => Self::Failed(other.to_string()),
        }
    }
}

/// Hôte appairé (connexion TLS partagée, reconnexion automatique).
#[derive(Debug, Clone)]
pub struct Host(Arc<Link>);

impl Host {
    pub fn new(profile: Profile) -> Self {
        Self(Arc::new(Link::new(profile)))
    }

    pub fn name(&self) -> &str {
        &self.0.profile.name
    }

    pub fn address(&self) -> &str {
        &self.0.profile.address
    }

    /// Requête courte, réponse décodée.
    pub fn call<T: DeserializeOwned>(&self, req: &Request) -> Result<T, String> {
        let value = self.0.call(req).map_err(|e| e.to_string())?;
        serde_json::from_value(value).map_err(|e| {
            trf!(
                "réponse inattendue de l'hôte : {e}",
                "unexpected host response: {e}"
            )
        })
    }

    /// Requête dont seul le succès compte. Les opérations longues (installation, sauvegarde,
    /// redémarrage) passent par une connexion dédiée pour ne pas bloquer la console.
    fn run(&self, req: &Request, long: bool) -> Result<(), String> {
        if long {
            self.0.call_dedicated(req).map(drop)
        } else {
            self.0.call(req).map(drop)
        }
        .map_err(|e| e.to_string())
    }

    /// Droits accordés par l'hôte.
    pub fn grant(&self) -> Result<Grant, HostError> {
        self.0.grant().map_err(HostError::from)
    }
}

/// Ce qu'il faut recharger après une action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// État du serveur (démarrage, arrêt…).
    State,
    /// Mods / plugins installés.
    Content,
    /// Liste des sauvegardes.
    Backups,
    /// `server.properties` et réglages de lancement.
    Config,
    /// Mesures et cœurs alloués.
    Resources,
}

/// Action envoyée à l'hôte, avec le message à afficher en cas de succès.
pub struct Action {
    task: Task<String>,
    pub refresh: Refresh,
}

/// Fin d'une action.
pub struct Done {
    pub result: Result<String, String>,
    pub refresh: Refresh,
}

impl Action {
    /// L'action attend-elle encore l'hôte ?
    pub const fn is_running(&self) -> bool {
        self.task.is_running()
    }

    /// Résultat, si l'action est terminée.
    pub fn take(&mut self) -> Option<Done> {
        self.task.take().map(|result| Done {
            result,
            refresh: self.refresh,
        })
    }
}

/// Lanceur d'actions : vérifie le rôle avant d'envoyer quoi que ce soit.
pub struct Ops<'a> {
    pub ctx: &'a egui::Context,
    pub host: &'a Host,
    pub role: Option<Role>,
    pub actions: &'a mut Vec<Action>,
}

impl Ops<'_> {
    /// Le rôle connu permet-il l'opération ?
    pub fn can(&self, op: &str) -> bool {
        self.role.is_some_and(|r| r.allows_op(op))
    }

    /// Envoie `req` en arrière-plan ; `ok` est affiché en cas de succès.
    pub fn send(&mut self, req: Request, ok: &str, refresh: Refresh) {
        let long = matches!(
            req,
            Request::InstallContent { .. }
                | Request::Backup { .. }
                | Request::RestartServer { .. }
                | Request::UpdateHytale { .. }
                | Request::InstallJava { .. }
        );
        let (host, ok) = (self.host.clone(), ok.to_owned());
        self.actions.push(Action {
            task: Task::spawn(self.ctx, move || host.run(&req, long).map(|()| ok)),
            refresh,
        });
    }
}
