//! Emplacements XDG utilisés par MCSM.

use crate::tr;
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
    /// `$XDG_RUNTIME_DIR/mcsm.sock` (à défaut `~/.cache/mcsm/mcsm.sock`)
    pub socket: PathBuf,
}

/// Longueur maximale d'un chemin de socket Unix sous Linux (`sun_path`, octet nul compris).
const SOCKET_PATH_MAX: usize = 108;

/// Socket d'une installation à racine unique : `<racine>/mcsm.sock`, ou, si ce chemin est trop
/// long pour un socket Unix, `$XDG_RUNTIME_DIR/mcsm-<empreinte de la racine>.sock` (une
/// empreinte par racine : deux installations ne partagent jamais le même socket).
fn rooted_socket(root: &Path) -> PathBuf {
    let socket = root.join("mcsm.sock");
    if socket.as_os_str().len() < SOCKET_PATH_MAX {
        return socket;
    }
    dirs::runtime_dir().map_or(socket, |run| {
        use sha2::{Digest as _, Sha256};
        let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
        let short = crate::http::to_hex(digest.get(..8).unwrap_or_default());
        run.join(format!("mcsm-{short}.sock"))
    })
}

impl Paths {
    /// Calcule les chemins à partir des variables XDG (ou de `MCSM_HOME`, chemin absolu).
    ///
    /// # Errors
    /// Échoue si aucun répertoire personnel n'est détectable.
    pub fn discover() -> Result<Self> {
        // Vide ou relatif : ignoré (sinon MCSM écrirait dans le dossier courant).
        if let Some(home) = std::env::var_os("MCSM_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Ok(Self::rooted(&home));
        }
        let missing = || {
            Error::Invalid(
                tr!(
                    "impossible de localiser les répertoires XDG",
                    "cannot locate the XDG directories"
                )
                .into(),
            )
        };
        let config = dirs::config_dir().ok_or_else(missing)?.join("mcsm");
        let data = dirs::data_dir().ok_or_else(missing)?.join("mcsm");
        let cache = dirs::cache_dir().ok_or_else(missing)?.join("mcsm");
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
            servers_dir: root.join("data/servers"),
            backups_dir: root.join("data/backups"),
            cache_dir: root.join("cache"),
            socket: rooted_socket(root),
        }
    }

    /// Crée les répertoires s'ils n'existent pas.
    ///
    /// # Errors
    /// Retourne une erreur d'E/S si la création échoue.
    pub fn ensure(&self) -> Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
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
            .try_for_each(|dir| {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).at(dir)
            })
    }

    /// Fichier de configuration globale.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}
