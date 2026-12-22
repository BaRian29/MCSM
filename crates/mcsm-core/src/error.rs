//! Erreurs du cœur MCSM.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::{tr, trf};

/// Fin d'un processus, pour l'utilisateur : « code 1 », ou « interrompu par un signal »
/// quand il n'y a pas de code de sortie.
#[must_use]
pub fn exit_label(code: Option<i32>) -> String {
    code.map_or_else(
        || tr!("interrompu par un signal", "interrupted by a signal").to_owned(),
        |c| format!("code {c}"),
    )
}

/// Toutes les erreurs remontées par `mcsm-core`.
///
/// Le message suit la langue de l'interface ([`crate::i18n`]) : `Display` est donc écrit à la
/// main plutôt que dérivé avec `thiserror`, dont les messages sont fixes.
#[derive(Debug)]
pub enum Error {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Http {
        url: String,
        message: String,
    },
    Json {
        context: String,
        source: serde_json::Error,
    },
    TomlDe {
        path: PathBuf,
        source: toml::de::Error,
    },
    TomlSer(toml::ser::Error),
    Zip(zip::result::ZipError),
    UnknownServer(String),
    AlreadyRunning(String),
    NotRunning(String),
    Invalid(String),
    NoVersion(String),
    JavaMissing(u32),
    Checksum(String),
    UnsafePath(String),
    Installer {
        code: Option<i32>,
        tail: String,
    },
    NeedsHost,
    Remote(String),
    /// Code invalide ou révoqué : il en faut un nouveau.
    AuthRejected(String),
    /// Refus passager (réseau non autorisé, trop de tentatives) : le code reste bon.
    AuthDeferred(String),
    HostAlreadyRunning(PathBuf),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Io { path, source } => {
                let path = path.display();
                trf!("E/S sur {path} : {source}", "I/O on {path}: {source}")
            }
            Self::Http { url, message } => {
                trf!("requête HTTP vers {url} : {message}", "HTTP request to {url}: {message}")
            }
            Self::Json { context, source } => {
                trf!("JSON invalide ({context}) : {source}", "invalid JSON ({context}): {source}")
            }
            Self::TomlDe { path, source } => {
                let path = path.display();
                trf!("TOML invalide dans {path} : {source}", "invalid TOML in {path}: {source}")
            }
            Self::TomlSer(e) => trf!("sérialisation TOML : {e}", "TOML serialization: {e}"),
            Self::Zip(e) => trf!("archive zip : {e}", "zip archive: {e}"),
            Self::UnknownServer(s) => trf!("serveur introuvable : {s}", "server not found: {s}"),
            Self::AlreadyRunning(s) => trf!(
                "le serveur « {s} » est déjà démarré",
                "server “{s}” is already running"
            ),
            Self::NotRunning(s) => trf!(
                "le serveur « {s} » n'est pas démarré",
                "server “{s}” is not running"
            ),
            Self::Invalid(s) => s.clone(),
            Self::NoVersion(s) => trf!("aucune version compatible : {s}", "no compatible version: {s}"),
            Self::JavaMissing(v) => trf!(
                "Java {v} introuvable — télécharge-le depuis Paramètres → Java ou l'onglet Configuration du serveur (Adoptium), ou installe le paquet OpenJDK {v} de ta distribution",
                "Java {v} not found — download it from Settings → Java or the server's Configuration tab (Adoptium), or install your distribution's OpenJDK {v} package"
            ),
            Self::Checksum(s) => trf!("somme de contrôle invalide pour {s}", "invalid checksum for {s}"),
            Self::UnsafePath(s) => trf!("chemin dangereux refusé : {s}", "unsafe path refused: {s}"),
            Self::Installer { code, tail } => {
                let code = exit_label(*code);
                trf!(
                    "l'installeur a échoué ({code}) :\n{tail}",
                    "the installer failed ({code}):\n{tail}"
                )
            }
            Self::NeedsHost => tr!(
                "cette action nécessite l'application MCSM ouverte (c'est elle qui fait tourner les serveurs) — lance `mcsm`",
                "this action needs the MCSM application open (it is what runs the servers) — run `mcsm`"
            )
            .to_owned(),
            Self::Remote(s) => trf!("accès distant : {s}", "remote access: {s}"),
            Self::AuthRejected(s) => trf!(
                "l'hôte a refusé l'accès : {s} — ré-appaire-le (Paramètres) avec un nouveau code",
                "the host refused access: {s} — pair it again (Settings) with a new code"
            ),
            Self::AuthDeferred(s) => trf!(
                "l'hôte refuse la connexion pour l'instant : {s}",
                "the host refuses the connection for now: {s}"
            ),
            Self::HostAlreadyRunning(p) => {
                let p = p.display();
                trf!(
                    "une autre instance de MCSM écoute déjà sur {p}",
                    "another MCSM instance is already listening on {p}"
                )
            }
        };
        f.write_str(&text)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::TomlDe { source, .. } => Some(source),
            Self::TomlSer(e) => Some(e),
            Self::Zip(e) => Some(e),
            Self::Http { .. }
            | Self::UnknownServer(_)
            | Self::AlreadyRunning(_)
            | Self::NotRunning(_)
            | Self::Invalid(_)
            | Self::NoVersion(_)
            | Self::JavaMissing(_)
            | Self::Checksum(_)
            | Self::UnsafePath(_)
            | Self::Installer { .. }
            | Self::NeedsHost
            | Self::Remote(_)
            | Self::AuthRejected(_)
            | Self::AuthDeferred(_)
            | Self::HostAlreadyRunning(_) => None,
        }
    }
}

impl From<toml::ser::Error> for Error {
    fn from(e: toml::ser::Error) -> Self {
        Self::TomlSer(e)
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        Self::Zip(e)
    }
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
