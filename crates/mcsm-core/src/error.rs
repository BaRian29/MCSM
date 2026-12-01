//! Erreurs du cœur MCSM.

use std::path::{Path, PathBuf};

/// Fin d'un processus, pour l'utilisateur : « code 1 », ou « interrompu par un signal »
/// quand il n'y a pas de code de sortie.
#[must_use]
pub fn exit_label(code: Option<i32>) -> String {
    code.map_or_else(
        || "interrompu par un signal".to_owned(),
        |c| format!("code {c}"),
    )
}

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
        #[source]
        source: toml::de::Error,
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
    #[error(
        "Java {0} introuvable — installe-le (ex. `sudo pacman -S jdk{0}-openjdk`, ou `jdk-openjdk` pour la plus récente)"
    )]
    JavaMissing(u32),
    #[error("somme de contrôle invalide pour {0}")]
    Checksum(String),
    #[error("chemin dangereux refusé : {0}")]
    UnsafePath(String),
    #[error("l'installeur a échoué ({}) :\n{tail}", exit_label(*.code))]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_label_is_readable() {
        assert_eq!(exit_label(Some(1)), "code 1");
        assert_eq!(exit_label(None), "interrompu par un signal");
        let err = Error::Installer {
            code: Some(2),
            tail: "x".into(),
        };
        assert_eq!(err.to_string(), "l'installeur a échoué (code 2) :\nx");
    }
}
