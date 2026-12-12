//! Opérations propres aux serveurs Hytale.

use super::{Manager, is_hytale, lock};
use crate::error::{Error, IoContext, Result};
use crate::hytale;
use crate::model::{HytaleAuth, Launch, ServerConfig, ServerId, Stream};
use crate::registry::{self, Entry};
use crate::{tr, trf};

impl Manager {
    // ---------------------------------------------------------------- Hytale

    fn hytale_entry(&self, key: &str) -> Result<(ServerId, Entry)> {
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
        self.ensure_not_restoring(&id)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if !guard.state.is_alive() {
            return Err(Error::NotRunning(entry.config.name));
        }
        guard.push(
            Stream::Mcsm,
            tr!("🔑 Authentification Hytale demandée — les identifiants seront enregistrés chiffrés dès l'autorisation", "🔑 Hytale authentication requested — the credentials will be saved encrypted as soon as it is authorized").into(),
        );
        guard.send_command("auth login device").at(&entry.dir)?;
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
        // Même exclusion que lors de la mise à jour, prise avant de lire les options.
        let id = lock(&self.registry).resolve(key)?.0.clone();
        let frozen = super::storage::ServerGuard::take(&self.restoring, &id)?;
        let (_, mut entry) = self.hytale_entry(&id.0)?;
        let reservation = new_port
            .map(|p| self.reserve_port(p, Some(&id)))
            .transpose()?;
        if let Launch::Hytale {
            port,
            auth,
            backup_minutes,
            ..
        } = &mut entry.config.launch
        {
            if let Some(p) = new_port {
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
        drop(reservation);
        drop(frozen);
        self.notify();
        Ok(entry.config)
    }

    /// Met à jour un serveur Hytale arrêté (téléchargeur officiel, configs conservées).
    ///
    /// # Errors
    /// Serveur démarré, pas Hytale, ou échec du téléchargeur.
    pub fn update_hytale(&self, key: &str, step: &dyn Fn(&str)) -> Result<String> {
        self.update_hytale_with(key, |entry| {
            hytale::update(&self.paths.cache_dir, &entry.dir, &mut entry.config, step)
        })
    }

    fn update_hytale_with(
        &self,
        key: &str,
        update: impl FnOnce(&mut Entry) -> Result<String>,
    ) -> Result<String> {
        let (id, entry) = self.entry(key)?;
        // La mise à jour réécrit aussi mcsm.toml après le téléchargement. Une édition
        // entre-temps serait perdue et pourrait libérer le port pour une autre copie.
        let guards = self.freeze_stopped(&id, &entry)?;
        let (_, mut entry) = self.hytale_entry(&id.0)?;
        let message = update(&mut entry)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config;
        }
        drop(guards);
        self.notify();
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use crate::manager::tests::test_server;
    use std::fs;

    #[test]
    fn transfer_during_hytale_update_keeps_the_original_port_reserved() {
        let (root, m, _) = test_server();
        let dir = root.path().join("hytale");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("HytaleServer.jar"), "v1").unwrap();
        fs::write(dir.join("Assets.zip"), "v1").unwrap();
        m.import_existing(&dir, None).unwrap();
        let path = root.path().join("export.zip");
        m.export_server("hytale", &path, &|_| {}).unwrap();

        m.update_hytale_with("hytale", |_| {
            // Pendant l'autorisation du téléchargeur, l'ancienne configuration est
            // encore celle que la mise à jour va réenregistrer.
            let edit = m.configure_hytale("hytale", Some(5521), None, Some(15));
            let copy = m.import_server_archive(&path, "Copie", &|_| {})?;
            assert_eq!(copy.port, Some(5521));
            assert!(edit.is_err());
            assert!(m.set_backup_policy("hytale", Some(3), None).is_err());
            Ok("v2".into())
        })
        .unwrap();
        assert_eq!(m.detail("hytale").unwrap().summary.port, Some(5520));
        m.configure_hytale("hytale", Some(5522), None, Some(15))
            .unwrap();
        assert_eq!(
            crate::registry::load_config(&dir).unwrap().launch.port(),
            Some(5522)
        );
    }

    #[test]
    fn export_cannot_split_a_hytale_update_between_jar_and_assets() {
        let (root, m, _) = test_server();
        let dir = root.path().join("hytale");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("HytaleServer.jar"), "v1").unwrap();
        fs::write(dir.join("Assets.zip"), "v1").unwrap();
        m.import_existing(&dir, None).unwrap();
        let path = root.path().join("export.zip");
        m.update_hytale_with("hytale", |entry| {
            fs::write(entry.dir.join("HytaleServer.jar"), "v2").unwrap();
            assert!(m.export_server("hytale", &path, &|_| {}).is_err());
            assert!(!path.exists());
            m.export_server("test", &root.path().join("autre.zip"), &|_| {})
                .unwrap();
            fs::write(entry.dir.join("Assets.zip"), "v2").unwrap();
            Ok("v2".into())
        })
        .unwrap();
        m.export_server("hytale", &path, &|_| {}).unwrap();
    }
}
