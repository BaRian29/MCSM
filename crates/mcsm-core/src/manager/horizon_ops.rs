//! Opérations propres aux serveurs Horizon.

use super::{Manager, lock};
use crate::error::{Error, Result};
use crate::horizon::{self, Toolkit};
use crate::model::Flavor;
use crate::registry::Entry;
use crate::trf;

impl Manager {
    // ---------------------------------------------------------------- Horizon

    /// Outils Horizon de cet hôte.
    #[must_use]
    pub fn horizon(&self) -> Toolkit {
        Toolkit::new(&self.paths.data_dir)
    }

    /// Met à jour un serveur Horizon arrêté vers la dernière Nightly signée (connexion
    /// Microsoft et préparation des fichiers du jeu si besoin), ou revient à la version d'avant.
    ///
    /// # Errors
    /// Pas un serveur Horizon, serveur démarré, outils ou préparation en échec.
    pub fn update_horizon(&self, key: &str, rollback: bool, step: &dyn Fn(&str)) -> Result<String> {
        let (id, entry) = self.entry(key)?;
        if !matches!(entry.config.flavor, Flavor::Horizon { .. }) {
            return Err(Error::Invalid(trf!(
                "« {} » n'est pas un serveur Horizon",
                "“{}” is not a Horizon server",
                entry.config.name
            )));
        }
        // La version change dans mcsm.toml : aucune autre écriture ni démarrage entre-temps.
        let guards = self.freeze_stopped(&id, &entry)?;
        let (_, mut entry): (_, Entry) = self.entry(&id.0)?;
        let toolkit = self.horizon();
        let message = if rollback {
            horizon::rollback(&toolkit, &entry.dir, &mut entry.config)?
        } else {
            horizon::update(&toolkit, &entry.dir, &mut entry.config, step)?
        };
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config = entry.config;
        }
        drop(guards);
        self.notify();
        Ok(message)
    }
}
