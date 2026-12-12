//! Ports réseau des serveurs : deux serveurs gérés par MCSM n'utilisent jamais le même.
//!
//! Le numéro seul compte, TCP (Minecraft) ou UDP (Hytale) : Minecraft ouvre aussi un port UDP
//! du même numéro quand `enable-query` est activé.

use super::{Manager, is_hytale, lock};
use crate::error::{Error, Result};
use crate::model::{HYTALE_DEFAULT_PORT, ServerId};
use crate::registry::{Entry, Registry};
use crate::{tr, trf};
use std::collections::HashSet;

/// Port par défaut d'un serveur Minecraft.
pub const MINECRAFT_DEFAULT_PORT: u16 = 25565;

/// Port de jeu d'un serveur : celui de la commande de lancement (Hytale), sinon `server-port`
/// de `server.properties` (25565 si absent).
fn game_port(entry: &Entry) -> Result<u16> {
    Ok(configured_port(entry)?.unwrap_or(MINECRAFT_DEFAULT_PORT))
}

/// Une erreur de lecture ne signifie pas que le port par défaut est utilisé.
pub(super) fn configured_port(entry: &Entry) -> Result<Option<u16>> {
    if let Some(port) = entry.config.launch.port() {
        return Ok(Some(port));
    }
    let text = super::config::read_config(&entry.dir, "server.properties")?;
    crate::properties::read_entries(&text)
        .filter(|(k, _)| k == "server-port")
        .last()
        .map(|(_, value)| {
            value
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p != 0)
                .ok_or_else(|| {
                    Error::Invalid(trf!(
                        "server-port invalide pour « {} »",
                        "invalid server-port for “{}”",
                        entry.config.name
                    ))
                })
        })
        .transpose()
}

const fn default_port(hytale: bool) -> u16 {
    if hytale {
        HYTALE_DEFAULT_PORT
    } else {
        MINECRAFT_DEFAULT_PORT
    }
}

fn first_free(hytale: bool, used: &HashSet<u16>) -> Option<u16> {
    (default_port(hytale)..=u16::MAX).find(|p| !used.contains(p))
}

/// À l'import d'une copie, ne proposer un autre port qu'en cas de conflit. L'appelant
/// garde le verrou du registre jusqu'à publication pour réserver ce port.
pub(super) fn replacement_port(registry: &Registry, entry: &Entry) -> Result<Option<u16>> {
    let used = registry
        .iter()
        .map(|(_, e)| game_port(e))
        .collect::<Result<HashSet<_>>>()?;
    let requested = game_port(entry)?;
    if requested != 0 && !used.contains(&requested) {
        return Ok(None);
    }
    first_free(is_hytale(entry), &used)
        .map(Some)
        .ok_or_else(|| {
            Error::Invalid(tr!("aucun port de jeu disponible", "no game port available").into())
        })
}

impl Manager {
    /// Premier conflit parmi les serveurs concernés. Au démarrage, ignorer les
    /// serveurs arrêtés avant de lire leur configuration.
    fn port_user(&self, port: u16, include: impl Fn(&ServerId) -> bool) -> Result<Option<String>> {
        for (id, entry) in lock(&self.registry).iter() {
            if include(id) && game_port(entry)? == port {
                return Ok(Some(entry.config.name.clone()));
            }
        }
        Ok(None)
    }

    /// Refuse un port déjà attribué à un autre serveur.
    ///
    /// # Errors
    /// Port 0, ou port utilisé par un autre serveur.
    pub(super) fn ensure_port_free(&self, port: u16, except: Option<&ServerId>) -> Result<()> {
        if port == 0 {
            return Err(Error::Invalid(trf!(
                "port {port} invalide",
                "port {port} is invalid"
            )));
        }
        if let Some(name) = self.port_user(port, |id| Some(id) != except)? {
            return Err(Error::Invalid(trf!(
                "le port {port} est déjà utilisé par le serveur « {name} » : choisis-en un autre",
                "port {port} is already used by server “{name}”: choose another one"
            )));
        }
        Ok(())
    }

    /// Refuse de démarrer un serveur si un autre serveur **en marche** occupe son port
    /// (cas de serveurs importés, ou d'un `server.properties` modifié à la main).
    ///
    /// # Errors
    /// Port occupé par un serveur démarré.
    pub(super) fn ensure_port_available_to_start(
        &self,
        id: &ServerId,
        entry: &Entry,
    ) -> Result<()> {
        let port = game_port(entry)?;
        if let Some(name) =
            self.port_user(port, |other| other != id && self.state(other).is_alive())?
        {
            return Err(Error::Invalid(trf!(
                "le port {port} est déjà utilisé par le serveur « {name} », démarré : change le port de « {} » (server-port ou options Hytale)",
                "port {port} is already used by the running server “{name}”: change the port of “{}” (server-port or Hytale options)",
                entry.config.name
            )));
        }
        Ok(())
    }

    /// Suggestion à partir des ports connus. Valider le choix avant de l'affecter.
    #[must_use]
    pub fn free_port(&self, hytale: bool) -> u16 {
        let used = lock(&self.registry)
            .iter()
            .filter_map(|(_, e)| game_port(e).ok())
            .collect();
        first_free(hytale, &used).unwrap_or_else(|| default_port(hytale))
    }

    /// Port libre pour un serveur fraîchement importé (modpack) : remplace un `server-port`
    /// déjà pris par le premier port libre.
    pub(super) fn reassign_port_if_taken(&self, id: &ServerId, entry: &Entry) -> Result<()> {
        if is_hytale(entry)
            || self
                .port_user(game_port(entry)?, |other| other != id)?
                .is_none()
        {
            return Ok(());
        }
        let port = self.free_port(false);
        self.set_properties(&id.0, &[("server-port".to_owned(), port.to_string())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Flavor, Launch, ServerConfig};
    use crate::paths::Paths;

    /// Gestionnaire isolé avec des serveurs Minecraft fictifs (nom, port).
    fn manager_with(servers: &[(&str, u16)]) -> (std::sync::Arc<Manager>, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "mcsm-ports-{}-{}",
            std::process::id(),
            servers.len()
        ));
        drop(std::fs::remove_dir_all(&root));
        let paths = Paths::rooted(&root);
        for (name, port) in servers {
            let dir = paths.servers_dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let config = ServerConfig {
                name: (*name).to_owned(),
                mc_version: "1.21.1".into(),
                flavor: Flavor::Vanilla,
                launch: Launch::Jar {
                    jar: "server.jar".into(),
                },
                java_major: Some(21),
                java_path: None,
                memory: crate::model::Memory::default(),
                jvm_args: Vec::new(),
                auto_restart: false,
                cpu: crate::model::CpuAllocation::All,
                backup: crate::model::BackupPolicy::default(),
                schedule: Vec::new(),
            };
            crate::registry::save_config(&dir, &config).unwrap();
            std::fs::write(
                dir.join("server.properties"),
                format!("server-port={port}\n"),
            )
            .unwrap();
        }
        (Manager::open(paths).unwrap(), root)
    }

    #[test]
    fn port_checks_distinguish_absent_and_unreadable_settings() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let (id, entry) = m.entry("test").unwrap();
        assert!(m.ensure_port_available_to_start(&id, &entry).is_ok());
        assert!(m.ensure_port_free(MINECRAFT_DEFAULT_PORT, None).is_err());
        let file = dir.join("server.properties");
        let text = format!(
            "server-port=23456\n#{}",
            "x".repeat(crate::files::MAX_BYTES)
        );
        std::fs::write(&file, text).unwrap();
        assert!(m.ensure_port_available_to_start(&id, &entry).is_err());
        assert!(m.ensure_port_free(23456, None).is_err());
        std::fs::write(&file, "server-port=25566\nserver-port=23456").unwrap();
        assert!(m.ensure_port_free(23456, None).is_err());
        assert!(m.ensure_port_free(25566, None).is_ok());
    }

    #[test]
    fn a_port_is_never_shared() {
        let (m, root) = manager_with(&[("alpha", 25565), ("beta", 25566)]);
        // Changer beta vers le port d'alpha : refusé ; vers un port libre : accepté.
        let refused = m.set_properties("beta", &[("server-port".into(), "25565".into())]);
        assert!(refused.is_err_and(|e| e.to_string().contains("alpha")));
        assert!(
            m.set_properties("beta", &[("server-port".into(), "25570".into())])
                .is_ok()
        );
        // Garder son propre port n'est pas un conflit.
        assert!(
            m.set_properties("alpha", &[("server-port".into(), "25565".into())])
                .is_ok()
        );
        assert!(
            m.set_properties("alpha", &[("server-port".into(), "abc".into())])
                .is_err()
        );
        // Premier port libre : 25566 (25565 pris par alpha, 25570 par beta).
        assert_eq!(m.free_port(false), 25566);
        assert_eq!(m.free_port(true), HYTALE_DEFAULT_PORT);
        assert!(m.ensure_port_free(0, None).is_err());
        drop(std::fs::remove_dir_all(root));
    }
}
