//! Erreurs du cœur MCSM.

use std::path::{Path, PathBuf};

/// Toutes les erreurs remontées par `mcsm-core`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("E/S sur {path} : {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("requête HTTP vers {url} : {message}")]
    Http { url: String, message: String },
    #[error("JSON invalide ({context}) : {source}")]
    Json {
        context: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("TOML invalide dans {path} : {source}")]
    TomlDe {
        path: PathBuf,
        /// En boîte : garde `Error` compact (chemins Windows plus larges).
        #[source]
        source: Box<toml::de::Error>,
    },
    #[error("sérialisation TOML : {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("archive zip : {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("serveur introuvable : {0}")]
    UnknownServer(String),
    #[error("le serveur « {0} » est déjà démarré")]
    AlreadyRunning(String),
    #[error("le serveur « {0} » n'est pas démarré")]
    NotRunning(String),
    #[error("{0}")]
    Invalid(String),
    #[error("aucune version compatible : {0}")]
    NoVersion(String),
    #[cfg_attr(
        not(windows),
        error(
            "Java {0} introuvable — installe-le (ex. `sudo pacman -S jdk{0}-openjdk`, ou `jdk-openjdk` pour la plus récente)"
        )
    )]
    #[cfg_attr(
        windows,
        error(
            "Java {0} introuvable — installe-le (ex. `winget install EclipseAdoptium.Temurin.{0}.JDK`, ou https://adoptium.net)"
        )
    )]
    JavaMissing(u32),
    #[error("somme de contrôle invalide pour {0}")]
    Checksum(String),
    #[error("chemin dangereux refusé : {0}")]
    UnsafePath(String),
    #[error("l'installeur a échoué (code {code:?}) :\n{tail}")]
    Installer { code: Option<i32>, tail: String },
    #[error(
        "cette action nécessite l'application MCSM ouverte (c'est elle qui fait tourner les serveurs) — lance `mcsm`"
    )]
    NeedsHost,
    #[error("accès distant : {0}")]
    Remote(String),
    #[error("l'hôte a refusé l'accès : {0} — ré-appaire-le (Paramètres) avec un nouveau code")]
    AuthRejected(String),
    #[error("une autre instance de MCSM écoute déjà sur {0}")]
    HostAlreadyRunning(PathBuf),
}

/// Alias de résultat du cœur.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Ajoute le chemin concerné à une erreur d'E/S.
pub trait IoContext<T> {
    /// Convertit l'erreur d'E/S en [`Error::Io`] en y attachant `path`.
    ///
    /// # Errors
    /// Retourne [`Error::Io`] si le résultat d'origine est une erreur.
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}
