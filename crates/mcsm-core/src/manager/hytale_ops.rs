//! Opérations propres aux serveurs Hytale.

use super::{Manager, is_hytale, lock};
use crate::error::{Error, Result};
use crate::hytale;
use crate::model::{HytaleAuth, Launch, ServerConfig, ServerId, Stream};
use crate::registry::{self, Entry};
use crate::{tr, trf};

impl Manager {
    // ---------------------------------------------------------------- Hytale

    pub(super) fn hytale_entry(&self, key: &str) -> Result<(ServerId, Entry)> {
        let (id, entry) = self.entry(key)?;
        if is_hytale(&entry) {
            Ok((id, entry))
        } else {
            Err(Error::Invalid(trf!(
                "« {} » n'est pas un serveur Hytale",
                "“{}” is not a Hytale server",
                entry.config.name
            )))
        }
    }

    /// Lance l'authentification « device » d'un serveur Hytale démarré. Une fois l'autorisation
    /// accordée, MCSM envoie `auth persistence Encrypted` pour que les identifiants survivent
    /// aux redémarrages (l'envoyer avant la connexion ne sauvegarde rien).
    ///
    /// # Errors
    /// Pas un serveur Hytale, ou serveur arrêté.
    pub fn hytale_login(&self, key: &str) -> Result<()> {
        let (id, entry) = self.hytale_entry(key)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if !guard.state.is_alive() {
            return Err(Error::NotRunning(entry.config.name));
        }
        guard.push(
            Stream::Mcsm,
            tr!("🔑 Authentification Hytale demandée — les identifiants seront enregistrés chiffrés dès l'autorisation", "🔑 Hytale authentication requested — the credentials will be saved encrypted as soon as it is authorized").into(),
        );
        guard.push(Stream::Mcsm, "> auth login device".into());
        guard.persist_sent = false;
        guard.login_requested = Some(std::time::Instant::now());
        guard
            .write_line("auth login device")
            .map_err(|e| Error::Io {
                path: entry.dir.clone(),
                source: e,
            })?;
        drop(guard);
        self.notify();
        Ok(())
    }

    /// Modifie les options de lancement Hytale (port UDP, authentification, sauvegardes).
    ///
    /// # Errors
    /// Pas un serveur Hytale ou erreur d'écriture.
    pub fn configure_hytale(
        &self,
        key: &str,
        new_port: Option<u16>,
        new_auth: Option<HytaleAuth>,
        new_backup: Option<u32>,
    ) -> Result<ServerConfig> {
        let (id, mut entry) = self.hytale_entry(key)?;
        if let Launch::Hytale {
            port,
            auth,
            backup_minutes,
            ..
        } = &mut entry.config.launch
        {
            if let Some(p) = new_port {
                if p == 0 {
                    return Err(Error::Invalid(
                        tr!("port 0 invalide", "port 0 is invalid").into(),
                    ));
                }
                *port = p;
            }
            if let Some(a) = new_auth {
                *auth = a;
            }
            if let Some(minutes) = new_backup {
                *backup_minutes = Some(minutes).filter(|m| *m > 0);
            }
        }
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config.clone();
        }
        self.notify();
        Ok(entry.config)
    }

    /// Met à jour un serveur Hytale arrêté (téléchargeur officiel, configs conservées).
    ///
    /// # Errors
    /// Serveur démarré, pas Hytale, ou échec du téléchargeur.
    pub fn update_hytale(&self, key: &str, step: &dyn Fn(&str)) -> Result<String> {
        let (id, mut entry) = self.hytale_entry(key)?;
        if self.state(&id).is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        let message = hytale::update(&self.paths.cache_dir, &entry.dir, &mut entry.config, step)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config;
        }
        self.notify();
        Ok(message)
    }
}
