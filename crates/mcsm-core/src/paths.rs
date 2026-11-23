//! Emplacements XDG utilisés par MCSM.

use std::path::{Path, PathBuf};

use crate::error::{Error, IoContext, Result};

/// Répertoires de travail de MCSM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `~/.config/mcsm`
    pub config_dir: PathBuf,
    /// `~/.local/share/mcsm`
    pub data_dir: PathBuf,
    /// `~/.local/share/mcsm/servers`
    pub servers_dir: PathBuf,
    /// `~/.local/share/mcsm/backups`
    pub backups_dir: PathBuf,
    /// `~/.cache/mcsm`
    pub cache_dir: PathBuf,
    /// `$XDG_RUNTIME_DIR/mcsm.sock`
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
        let config = dirs::config_dir().ok_or_else(missing)?.join("mcsm");
        let data = dirs::data_dir().ok_or_else(missing)?.join("mcsm");
        let cache = dirs::cache_dir().ok_or_else(missing)?.join("mcsm");
        let socket = dirs::runtime_dir()
            .unwrap_or_else(std::env::temp_dir)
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
            servers_dir: root.join("data/servers"),
            backups_dir: root.join("data/backups"),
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
        .try_for_each(|dir| std::fs::create_dir_all(dir).at(dir))
    }

    /// Fichier de configuration globale.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}
