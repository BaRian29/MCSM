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

fn first_free(hytale: bool, used: &HashSet<u16>) -> Result<u16> {
    (default_port(hytale)..=u16::MAX)
        .find(|p| !used.contains(p))
        .ok_or_else(|| {
            Error::Invalid(tr!("aucun port de jeu disponible", "no game port available").into())
        })
}

/// Le registre reste accessible pendant le téléchargement et l'autorisation Hytale.
/// La réservation disparaît aussi en cas d'échec.
#[must_use = "garder la réservation jusqu’à l’enregistrement du serveur"]
pub(super) struct PortReservation<'a> {
    manager: &'a Manager,
    pub(super) port: u16,
}

impl Drop for PortReservation<'_> {
    fn drop(&mut self) {
        lock(&self.manager.registry)
            .pending_ports
            .remove(&self.port);
    }
}

impl Manager {
    fn launch_port(&self, id: &ServerId) -> Option<u16> {
        self.read_runtime(id, |rt| rt.launch_port)
    }

    /// Port d'un autre serveur, ou `None` avec un avertissement si ses réglages sont
    /// illisibles : un fichier abîmé ne doit pas bloquer les autres serveurs. Le port d'un
    /// serveur en marche reste connu par `launch_port`.
    fn port_of_other(&self, entry: &Entry) -> Option<u16> {
        game_port(entry)
            .inspect_err(|e| {
                let text = trf!(
                    "port de « {} » inconnu, ignoré pour les autres serveurs : {e}",
                    "port of “{}” unknown, ignored for the other servers: {e}",
                    entry.config.name
                );
                let mut warnings = lock(&self.warnings);
                if !warnings.contains(&text) {
                    warnings.push(text);
                }
            })
            .ok()
    }

    fn used_ports(&self, registry: &Registry) -> HashSet<u16> {
        let mut used = registry.pending_ports.clone();
        for (id, entry) in registry.iter() {
            used.extend(self.port_of_other(entry));
            used.extend(self.launch_port(id));
        }
        used
    }

    /// À l'import d'une copie, ne proposer un autre port qu'en cas de conflit. L'appelant
    /// garde le verrou du registre jusqu'à publication pour réserver ce port.
    pub(super) fn replacement_port(
        &self,
        registry: &Registry,
        entry: &Entry,
    ) -> Result<Option<u16>> {
        let used = self.used_ports(registry);
        let requested = game_port(entry)?;
        if requested != 0 && !used.contains(&requested) {
            return Ok(None);
        }
        first_free(is_hytale(entry), &used).map(Some)
    }

    /// Premier conflit parmi les serveurs concernés. Au démarrage, ignorer les
    /// serveurs arrêtés avant de lire leur configuration.
    fn port_user<'a>(
        &self,
        registry: &'a Registry,
        port: u16,
        include: impl Fn(&ServerId) -> bool,
    ) -> Option<&'a str> {
        registry
            .iter()
            .find(|(id, entry)| {
                include(id)
                    && (self.launch_port(id) == Some(port)
                        || self.port_of_other(entry) == Some(port))
            })
            .map(|(_, entry)| entry.config.name.as_str())
    }

    fn hold_port(
        &self,
        mut registry: std::sync::MutexGuard<'_, Registry>,
        port: u16,
    ) -> Result<PortReservation<'_>> {
        if !registry.pending_ports.insert(port) {
            return Err(Error::Invalid(trf!(
                "le port {port} est déjà réservé",
                "port {port} is already reserved"
            )));
        }
        Ok(PortReservation {
            manager: self,
            port,
        })
    }

    pub(super) fn reserve_auto_port(&self, hytale: bool) -> Result<PortReservation<'_>> {
        let registry = lock(&self.registry);
        let port = first_free(hytale, &self.used_ports(&registry))?;
        self.hold_port(registry, port)
    }

    /// Vérifier et réserver sous le même verrou que la publication d'une copie.
    pub(super) fn reserve_port(
        &self,
        port: u16,
        except: Option<&ServerId>,
    ) -> Result<PortReservation<'_>> {
        if port == 0 {
            return Err(Error::Invalid(trf!(
                "port {port} invalide",
                "port {port} is invalid"
            )));
        }
        let registry = lock(&self.registry);
        if let Some(name) = self.port_user(&registry, port, |id| Some(id) != except) {
            return Err(Error::Invalid(trf!(
                "le port {port} est déjà utilisé par le serveur « {name} » : choisis-en un autre",
                "port {port} is already used by server “{name}”: choose another one"
            )));
        }
        self.hold_port(registry, port)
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
    ) -> Result<PortReservation<'_>> {
        let port = game_port(entry)?;
        let registry = lock(&self.registry);
        if let Some(name) = self.port_user(&registry, port, |other| {
            other != id && self.state(other).is_alive()
        }) {
            return Err(Error::Invalid(trf!(
                "le port {port} est déjà utilisé par le serveur « {name} », démarré : change le port de « {} » (server-port ou options Hytale)",
                "port {port} is already used by the running server “{name}”: change the port of “{}” (server-port or Hytale options)",
                entry.config.name
            )));
        }
        // Pendant le lancement, la réservation couvre l'intervalle avant la publication
        // du port du processus dans Runtime.
        self.hold_port(registry, port)
    }

    /// Suggestion à partir des ports connus. Valider le choix avant de l'affecter.
    #[must_use]
    pub fn free_port(&self, hytale: bool) -> u16 {
        let registry = lock(&self.registry);
        let used = registry
            .iter()
            .flat_map(|(id, e)| game_port(e).ok().into_iter().chain(self.launch_port(id)))
            .chain(registry.pending_ports.iter().copied())
            .collect();
        drop(registry);
        first_free(hytale, &used).unwrap_or_else(|_| default_port(hytale))
    }

    /// Port libre pour un serveur fraîchement importé (modpack) : remplace un `server-port`
    /// déjà pris par le premier port libre.
    pub(super) fn reassign_port_if_taken(&self, id: &ServerId, entry: &Entry) -> Result<()> {
        if is_hytale(entry) {
            return Ok(());
        }
        let port = game_port(entry)?;
        let registry = lock(&self.registry);
        if !registry.pending_ports.contains(&port)
            && self
                .port_user(&registry, port, |other| other != id)
                .is_none()
        {
            return Ok(());
        }
        drop(registry);
        let port = self.free_port(false);
        if matches!(entry.config.launch, crate::model::Launch::Horizon { .. }) {
            // Directement dans `server.toml` : le programme d'Horizon peut manquer.
            super::migration::set_port(&mut entry.clone(), port)?;
            self.edit_config(id, |config| {
                config.launch = crate::model::Launch::Horizon { port };
                Ok(())
            })?;
            self.notify();
            return Ok(());
        }
        self.set_properties(&id.0, &[("server-port".to_owned(), port.to_string())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Flavor, Launch, ServerConfig};
    use crate::paths::Paths;

    #[test]
    fn transfer_reserves_the_live_port_until_server_exit() {
        use crate::manager::storage::tests::fake_java;
        use crate::model::RunState;
        use std::time::Duration;

        let (root, m, dir) = crate::manager::tests::test_server();
        fake_java(&m, &dir);
        m.set_properties("test", &[("server-port".into(), "25565".into())])
            .unwrap();
        let zip = root.path().join("server.zip");
        m.export_server("test", &zip, &|_| {}).unwrap();
        let timeout = Duration::from_secs(10);
        m.start("test").unwrap();
        assert_eq!(m.wait_ready("test", timeout).unwrap(), RunState::Running);

        // 25565 reste occupé jusqu'à l'arrêt, 25566 est prévu au redémarrage.
        m.set_properties("test", &[("server-port".into(), "25566".into())])
            .unwrap();
        let copy = m.import_server_archive(&zip, "Copie", &|_| {}).unwrap();
        assert_eq!(copy.port, Some(25567));
        assert_eq!(m.free_port(false), 25568);
        assert!(m.reserve_port(25565, None).is_err());
        assert_eq!(m.reserve_auto_port(false).unwrap().port, 25568);

        // Même une édition manuelle de la copie ne doit pas permettre le conflit.
        std::fs::write(copy.dir.join("server.properties"), "server-port=25565\n").unwrap();
        let (id, entry) = m.entry(&copy.id.0).unwrap();
        assert!(m.ensure_port_available_to_start(&id, &entry).is_err());
        m.stop("test").unwrap();
        assert!(m.wait_stopped(&ServerId::from("test"), timeout));
        assert!(m.ensure_port_available_to_start(&id, &entry).is_ok());
        assert!(m.reserve_port(25565, Some(&id)).is_ok());
    }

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
        assert!(m.reserve_port(MINECRAFT_DEFAULT_PORT, None).is_err());
        let file = dir.join("server.properties");
        let text = format!(
            "server-port=23456\n#{}",
            "x".repeat(crate::files::MAX_BYTES)
        );
        std::fs::write(&file, text).unwrap();
        assert!(m.ensure_port_available_to_start(&id, &entry).is_err());
        // Ses réglages illisibles ne bloquent pas les autres serveurs, mais c'est signalé.
        drop(m.reserve_port(23456, None).unwrap());
        drop(m.reserve_auto_port(false).unwrap());
        assert_eq!(m.take_warnings().len(), 1);
        std::fs::write(&file, "server-port=25566\nserver-port=23456").unwrap();
        assert!(m.reserve_port(23456, None).is_err());
        assert!(m.reserve_port(25566, None).is_ok());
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
        assert!(m.reserve_port(0, None).is_err());
        drop(std::fs::remove_dir_all(root));
    }
}
