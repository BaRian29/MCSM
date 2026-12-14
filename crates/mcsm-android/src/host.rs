//! Connexion à un hôte MCSM et actions envoyées depuis l'interface.

use std::sync::{Arc, Mutex};

use mcsm_core::control::Request;
use mcsm_core::remote::{Link, Profile, Role, Session as HostSession};
use mcsm_core::sync::lock;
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
pub struct Host {
    shared: Arc<Link>,
    /// La consultation en ligne ne bloque ni les tâches ni l'authentification Hytale.
    /// `None` tant qu'un chargement est en cours, même si sa page a été fermée.
    catalog: Arc<Mutex<Option<Link>>>,
}

impl Host {
    pub fn new(profile: Profile) -> Self {
        Self {
            shared: Arc::new(Link::new(profile.clone())),
            catalog: Arc::new(Mutex::new(Some(Link::new(profile)))),
        }
    }

    pub fn link(&self) -> Arc<Link> {
        Arc::clone(&self.shared)
    }

    pub fn name(&self) -> &str {
        &self.shared.profile.name
    }

    pub fn address(&self) -> &str {
        &self.shared.profile.address
    }

    /// Requête courte, réponse décodée.
    pub fn call<T: DeserializeOwned>(&self, req: &Request) -> Result<T, String> {
        self.shared.call_typed(req).map_err(|e| e.to_string())
    }

    /// Réserve la connexion du catalogue avant de lancer un fil. Le verrou ne
    /// protège que le passage de la connexion, jamais l'attente de l'hôte.
    pub fn catalog<T: DeserializeOwned>(
        &self,
        request: impl FnOnce() -> Request,
    ) -> Option<impl FnOnce() -> Result<T, String> + Send + 'static> {
        let link = lock(&self.catalog).take()?;
        let slot = Arc::clone(&self.catalog);
        let req = request();
        Some(move || {
            let result = link.call_typed(&req);
            *lock(&slot) = Some(link);
            result.map_err(|e| e.to_string())
        })
    }

    /// Requête dont seul le succès compte. Les opérations longues (installation, sauvegarde,
    /// redémarrage) passent par une connexion dédiée pour ne pas bloquer la console.
    fn run(&self, req: &Request, long: bool) -> Result<(), String> {
        if long {
            self.shared.call_dedicated(req).map(drop)
        } else {
            self.shared.call(req).map(drop)
        }
        .map_err(|e| e.to_string())
    }

    /// Droits accordés et fonctions proposées par l'hôte.
    pub fn session(&self) -> Result<HostSession, HostError> {
        self.shared.session().map_err(HostError::from)
    }
}

/// Ce qu'il faut recharger après une action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// Serveur créé ou modpack importé sur l'hôte.
    Servers,
    /// État du serveur (démarrage, arrêt…).
    State,
    /// Mods / plugins installés.
    Content,
    /// Liste des sauvegardes.
    Backups,
    /// Planning.
    Schedule,
    /// Mondes du serveur.
    Worlds,
    /// `server.properties` et réglages de lancement.
    Config,
    /// Mesures et cœurs alloués.
    Resources,
    /// Serveur retiré de l'hôte : revenir à la liste.
    Removed,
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
    /// Fonctions annoncées par l'hôte (vide pour un hôte plus ancien).
    pub features: &'a [String],
    pub actions: &'a mut Vec<Action>,
}

impl Ops<'_> {
    /// Le rôle connu permet-il l'opération ?
    pub fn can(&self, op: &str) -> bool {
        self.role.is_some_and(|r| r.allows_op(op))
    }

    /// L'hôte propose-t-il cette fonction ?
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    /// Envoie `req` en arrière-plan ; `ok` est affiché en cas de succès.
    pub fn send(&mut self, req: Request, ok: &str, refresh: Refresh) {
        let long = matches!(
            req,
            Request::CreateServer(_)
                | Request::ImportModpack { .. }
                | Request::InstallContent { .. }
                | Request::Backup { .. }
                | Request::RestoreBackup { .. }
                | Request::RestartServer { .. }
                | Request::UpdateHytale { .. }
                | Request::InstallJava { .. }
                | Request::DuplicateServer { .. }
        );
        let (host, ok) = (self.host.clone(), ok.to_owned());
        self.actions.push(Action {
            task: Task::spawn(self.ctx, move || host.run(&req, long).map(|()| ok)),
            refresh,
        });
    }
}
