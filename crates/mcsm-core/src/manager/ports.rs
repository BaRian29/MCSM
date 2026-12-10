//! Ports réseau des serveurs : deux serveurs gérés par MCSM n'utilisent jamais le même.
//!
//! Le numéro seul compte, TCP (Minecraft) ou UDP (Hytale) : Minecraft ouvre aussi un port UDP
//! du même numéro quand `enable-query` est activé.

use super::{Manager, is_hytale, lock};
use crate::error::{Error, Result};
use crate::model::{HYTALE_DEFAULT_PORT, ServerId};
use crate::registry::Entry;
use crate::trf;

/// Port par défaut d'un serveur Minecraft.
pub const MINECRAFT_DEFAULT_PORT: u16 = 25565;

/// Port de jeu d'un serveur : celui de la commande de lancement (Hytale), sinon `server-port`
/// de `server.properties` (25565 si absent).
pub(super) fn game_port(entry: &Entry) -> u16 {
    configured_port(entry).unwrap_or(MINECRAFT_DEFAULT_PORT)
}

/// Même lecture pour le résumé et pour la détection des conflits de ports.
pub(super) fn configured_port(entry: &Entry) -> Option<u16> {
    entry.config.launch.port().or_else(|| {
        super::config::read_config(&entry.dir, "server.properties")
            .ok()
            .and_then(|t| {
                crate::properties::read_entries(&t)
                    .filter(|(k, _)| k == "server-port")
                    .last()
                    .and_then(|(_, value)| value.trim().parse().ok())
            })
    })
}

impl Manager {
    /// Serveurs (autres que `except`) qui utilisent `port`, avec leur identifiant.
    fn port_users(&self, port: u16, except: Option<&ServerId>) -> Vec<(ServerId, String)> {
        lock(&self.registry)
            .iter()
            .filter(|(id, _)| Some(*id) != except)
            .filter(|(_, e)| game_port(e) == port)
            .map(|(id, e)| (id.clone(), e.config.name.clone()))
            .collect()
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
        match self.port_users(port, except).first() {
            Some((_, name)) => Err(Error::Invalid(trf!(
                "le port {port} est déjà utilisé par le serveur « {name} » : choisis-en un autre",
                "port {port} is already used by server “{name}”: choose another one"
            ))),
            None => Ok(()),
        }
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
        let port = game_port(entry);
        let busy = self
            .port_users(port, Some(id))
            .into_iter()
            .find(|(other, _)| self.state(other).is_alive());
        match busy {
            Some((_, name)) => Err(Error::Invalid(trf!(
                "le port {port} est déjà utilisé par le serveur « {name} », démarré : change le port de « {} » (server-port ou options Hytale)",
                "port {port} is already used by the running server “{name}”: change the port of “{}” (server-port or Hytale options)",
                entry.config.name
            ))),
            None => Ok(()),
        }
    }

    /// Premier port libre à partir du port par défaut du jeu.
    #[must_use]
    pub fn free_port(&self, hytale: bool) -> u16 {
        let start = if hytale {
            HYTALE_DEFAULT_PORT
        } else {
            MINECRAFT_DEFAULT_PORT
        };
        let used: std::collections::HashSet<u16> = lock(&self.registry)
            .iter()
            .map(|(_, e)| game_port(e))
            .collect();
        (start..=u16::MAX)
            .find(|p| !used.contains(p))
            .unwrap_or(start)
    }

    /// Port libre pour un serveur fraîchement importé (modpack) : remplace un `server-port`
    /// déjà pris par le premier port libre.
    pub(super) fn reassign_port_if_taken(&self, id: &ServerId, entry: &Entry) -> Result<()> {
        if is_hytale(entry) || self.port_users(game_port(entry), Some(id)).is_empty() {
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
