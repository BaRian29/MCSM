//! Emplacements utilisés par MCSM (XDG sous Linux, `%APPDATA%` / `%LOCALAPPDATA%` sous Windows).

use std::path::{Path, PathBuf};

use crate::error::{Error, IoContext, Result};

/// Répertoires de travail de MCSM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `~/.config/mcsm` (`%APPDATA%\mcsm\config`)
    pub config_dir: PathBuf,
    /// `~/.local/share/mcsm` (`%LOCALAPPDATA%\mcsm\data` : les mondes ne suivent pas le profil itinérant)
    pub data_dir: PathBuf,
    /// `~/.local/share/mcsm/servers`
    pub servers_dir: PathBuf,
    /// `~/.local/share/mcsm/backups`
    pub backups_dir: PathBuf,
    /// `~/.cache/mcsm` (`%LOCALAPPDATA%\mcsm\cache`)
    pub cache_dir: PathBuf,
    /// `$XDG_RUNTIME_DIR/mcsm.sock` (à défaut `~/.cache/mcsm/mcsm.sock`)
    pub socket: PathBuf,
}

impl Paths {
    /// Calcule les chemins à partir des variables XDG (ou de `MCSM_HOME` si défini).
    ///
    /// # Errors
    /// Échoue si aucun répertoire personnel n'est détectable.
    pub fn discover() -> Result<Self> {
        if let Some(home) = std::env::var_os("MCSM_HOME") {
            return Ok(Self::rooted(Path::new(&home)));
        }
        let missing = || Error::Invalid("impossible de localiser les répertoires XDG".into());
        // Sous Linux, `data_local_dir` est `~/.local/share` (comme `data_dir`) ; sous Windows,
        // `%LOCALAPPDATA%` évite de faire suivre des Gio de mondes au profil itinérant.
        // `config_dir` et `cache_dir` coïncident sous Windows : sous-dossiers distincts.
        let (config, cache) = if cfg!(windows) {
            (
                dirs::config_dir()
                    .ok_or_else(missing)?
                    .join("mcsm")
                    .join("config"),
                dirs::cache_dir()
                    .ok_or_else(missing)?
                    .join("mcsm")
                    .join("cache"),
            )
        } else {
            (
                dirs::config_dir().ok_or_else(missing)?.join("mcsm"),
                dirs::cache_dir().ok_or_else(missing)?.join("mcsm"),
            )
        };
        let data = if cfg!(windows) {
            dirs::data_local_dir()
                .ok_or_else(missing)?
                .join("mcsm")
                .join("data")
        } else {
            dirs::data_local_dir().ok_or_else(missing)?.join("mcsm")
        };
        // Jamais dans /tmp (partagé entre utilisateurs) : sans $XDG_RUNTIME_DIR, le socket va
        // dans le cache privé (0700), sinon un autre compte pourrait piloter MCSM.
        let socket = dirs::runtime_dir()
            .unwrap_or_else(|| cache.clone())
            .join("mcsm.sock");
        Ok(Self {
            servers_dir: data.join("servers"),
            backups_dir: data.join("backups"),
            config_dir: config,
            data_dir: data,
            cache_dir: cache,
            socket,
        })
    }

    /// Tous les chemins sous une même racine (tests, installations portables).
    #[must_use]
    pub fn rooted(root: &Path) -> Self {
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            servers_dir: root.join("data").join("servers"),
            backups_dir: root.join("data").join("backups"),
            cache_dir: root.join("cache"),
            socket: root.join("mcsm.sock"),
        }
    }

    /// Crée les répertoires s'ils n'existent pas.
    ///
    /// # Errors
    /// Retourne une erreur d'E/S si la création échoue.
    pub fn ensure(&self) -> Result<()> {
        [
            &self.config_dir,
            &self.data_dir,
            &self.servers_dir,
            &self.backups_dir,
            &self.cache_dir,
        ]
        .into_iter()
        .try_for_each(|dir| std::fs::create_dir_all(dir).at(dir))?;
        // Privés : codes d'accès (config), identifiants Hytale et mondes (data), jetons du
        // téléchargeur Hytale et socket de secours (cache).
        [&self.config_dir, &self.data_dir, &self.cache_dir]
            .into_iter()
            .try_for_each(|dir| crate::platform::restrict_dir(dir).at(dir))
    }

    /// Fichier de configuration globale.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}
