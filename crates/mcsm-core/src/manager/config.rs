//! EULA, propriétés et réglages des serveurs.

use super::{Manager, Settings, is_hytale, lock};
use crate::error::{Error, IoContext, Result};
use crate::hytale;
use crate::properties::Properties;
use crate::registry;
use crate::trf;

/// Seul un fichier absent autorise à repartir d'une configuration vide.
pub(super) fn read_config(dir: &std::path::Path, name: &str) -> Result<String> {
    let path = dir.join(name);
    let bytes = match crate::files::read_regular(&path, name) {
        Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(String::new());
        }
        result => result?,
    };
    String::from_utf8(bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        .at(&path)
}

pub(super) fn write_config(dir: &std::path::Path, name: &str, text: &str) -> Result<()> {
    if text.len() > crate::files::MAX_BYTES {
        return Err(Error::Invalid(trf!(
            "{name} dépasse 1 Mio",
            "{name} exceeds 1 MiB"
        )));
    }
    crate::fsutil::write_atomic_keeping_mode(&dir.join(name), text.as_bytes(), 0o644)
}

/// Dossier du monde (`level-name`, `world.name`) : un chemin relatif qui reste dans le
/// dossier du serveur. Sinon le jeu écrirait son monde ailleurs sur le disque, hors de
/// portée des sauvegardes et des règles qui confinent les outils de fichiers.
fn check_world_name(key: &str, value: &str) -> Result<()> {
    let path = std::path::Path::new(value.trim());
    if crate::fsutil::is_contained(path) && !crate::fsutil::normal_parts(path).is_empty() {
        Ok(())
    } else {
        Err(Error::Invalid(trf!(
            "{key} : « {value} » doit être un nom de dossier dans celui du serveur",
            "{key}: “{value}” must be a folder name inside the server folder"
        )))
    }
}

impl Manager {
    // ---------------------------------------------------------------- configuration

    /// Accepte l'EULA Minecraft pour ce serveur.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur d'écriture.
    pub fn accept_eula(&self, key: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        let file = entry.dir.join("eula.txt");
        crate::fsutil::write_atomic(
            &file,
            "# Acceptée via MCSM — https://aka.ms/MinecraftEULA\neula=true\n".as_bytes(),
            0o644,
        )
    }

    /// Contenu de `server.properties`.
    ///
    /// # Errors
    /// Serveur inconnu ou configuration illisible.
    pub fn properties(&self, key: &str) -> Result<Vec<(String, String)>> {
        let (_, entry) = self.entry(key)?;
        if let crate::model::Flavor::Horizon { tag, .. } = &entry.config.flavor {
            let toolkit = crate::horizon::Toolkit::new(&self.paths.data_dir);
            // Version pas encore installée ici (copie reçue d'un autre PC) : lecture directe.
            let map = match toolkit.config(tag, &entry.dir) {
                Ok(map) => map,
                Err(_) => crate::horizon::read_settings_file(&read_config(
                    &entry.dir,
                    crate::horizon::SETTINGS_FILE,
                )?)?,
            };
            return Ok(crate::horizon::flatten_config(&map));
        }
        if is_hytale(&entry) {
            let text = read_config(&entry.dir, hytale::CONFIG)?;
            return if text.is_empty() {
                Ok(Vec::new())
            } else {
                hytale::json_properties(&text)
            };
        }
        let text = read_config(&entry.dir, "server.properties")?;
        Ok(crate::properties::read_entries(&text).collect())
    }

    /// Modifie des clés de `server.properties` (pris en compte au prochain démarrage).
    ///
    /// # Errors
    /// Serveur inconnu, clé invalide ou erreur d'écriture.
    pub fn set_properties(&self, key: &str, changes: &[(String, String)]) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        if let Some((bad, _)) = changes
            .iter()
            // `\r` termine aussi une ligne pour Java : il permettrait d'injecter une autre clé.
            .find(|(k, v)| {
                k.is_empty() || k.contains(['=', '\n', '\r']) || v.contains(['\n', '\r'])
            })
        {
            return Err(Error::Invalid(trf!(
                "propriété invalide : {bad:?}",
                "invalid property: {bad:?}"
            )));
        }
        for (key, value) in changes {
            if matches!(
                key.as_str(),
                "level-name" | "world.name" | "properties.level-name"
            ) {
                check_world_name(key, value)?;
            }
        }
        if let crate::model::Flavor::Horizon { tag, .. } = &entry.config.flavor {
            return self.set_horizon_settings(&id, &entry, tag, changes);
        }
        if is_hytale(&entry) {
            let _turn = lock(&self.config_writes);
            let text = read_config(&entry.dir, hytale::CONFIG)?;
            let out = hytale::apply_json_properties(&text, changes)?;
            write_config(&entry.dir, hytale::CONFIG, &out)?;
            self.notify();
            return Ok(());
        }
        // `server.properties` : clés sans caractère spécial pour Java, valeurs sans contrôle
        // (la valeur est en plus échappée à l'écriture : un `\` final reste dans la valeur).
        if let Some((bad, _)) = changes.iter().find(|(k, v)| {
            !crate::properties::is_valid_key(k) || v.chars().any(|c| c.is_control() && c != '\t')
        }) {
            return Err(Error::Invalid(trf!(
                "propriété invalide : {bad:?} (clé sans espace ni = : # ! \\, valeur sur une seule ligne)",
                "invalid property: {bad:?} (key without space nor = : # ! \\, value on a single line)"
            )));
        }
        // Deux serveurs ne partagent jamais un port.
        let _reservation =
            if let Some((_, value)) = changes.iter().rev().find(|(k, _)| k == "server-port") {
                let port = value.trim().parse::<u16>().map_err(|_| {
                    Error::Invalid(trf!(
                        "server-port : « {value} » n'est pas un port (1 à 65535)",
                        "server-port: “{value}” is not a port (1 to 65535)"
                    ))
                })?;
                Some(self.reserve_port(port, Some(&id))?)
            } else {
                None
            };
        // Lire, modifier, écrire : un client à la fois, sinon l'un efface le réglage de l'autre.
        let _turn = lock(&self.config_writes);
        let mut props = Properties::parse(&read_config(&entry.dir, "server.properties")?);
        for (k, v) in changes {
            props.set(k, v);
        }
        write_config(&entry.dir, "server.properties", &props.render())?;
        self.notify();
        Ok(())
    }

    /// `server.toml` d'un serveur Horizon : valeurs vérifiées par Horizon, port réservé
    /// comme pour les autres serveurs et recopié dans `mcsm.toml`.
    fn set_horizon_settings(
        &self,
        id: &crate::model::ServerId,
        entry: &crate::registry::Entry,
        tag: &str,
        changes: &[(String, String)],
    ) -> Result<()> {
        if let Some((bad, _)) = changes
            .iter()
            .find(|(k, _)| !crate::horizon::is_editable_key(k))
        {
            return Err(Error::Invalid(trf!(
                "réglage Horizon non modifiable ici : {bad}",
                "Horizon setting not editable here: {bad}"
            )));
        }
        let port = changes
            .iter()
            .rev()
            .find(|(k, _)| k == "server.port")
            .map(|(_, value)| {
                value.trim().parse::<u16>().map_err(|_| {
                    Error::Invalid(trf!(
                        "server.port : « {value} » n'est pas un port (1 à 65535)",
                        "server.port: “{value}” is not a port (1 to 65535)"
                    ))
                })
            })
            .transpose()?;
        let _reservation = port
            .map(|port| self.reserve_port(port, Some(id)))
            .transpose()?;
        crate::horizon::Toolkit::new(&self.paths.data_dir).set_config(tag, &entry.dir, changes)?;
        if let Some(port) = port {
            self.edit_config(id, |config| {
                config.launch = crate::model::Launch::Horizon { port };
                Ok(())
            })?;
        }
        self.notify();
        Ok(())
    }

    /// Modifie `mcsm.toml` à partir de sa version actuelle, une écriture à la fois : deux
    /// réglages changés ensemble (PC, téléphone, Claude) sont gardés tous les deux.
    pub(super) fn edit_config(
        &self,
        id: &crate::model::ServerId,
        edit: impl FnOnce(&mut crate::model::ServerConfig) -> Result<()>,
    ) -> Result<crate::model::ServerConfig> {
        let _turn = lock(&self.config_writes);
        let (_, mut entry) = self.entry(&id.0)?;
        edit(&mut entry.config)?;
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(id) {
            e.config.clone_from(&entry.config);
        }
        Ok(entry.config)
    }

    /// Applique seulement ce qui diffère entre `before` et `after` : un autre réglage changé
    /// ailleurs entre-temps est gardé.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur d'écriture.
    pub fn change_settings(&self, key: &str, before: &Settings, after: Settings) -> Result<()> {
        let (id, _) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        self.edit_config(&id, |config| {
            if after.memory != before.memory {
                config.memory = after.memory;
            }
            if after.java_path != before.java_path {
                config.java_path = after.java_path.filter(|p| !p.as_os_str().is_empty());
            }
            if after.jvm_args != before.jvm_args {
                config.jvm_args = after.jvm_args;
            }
            if after.auto_restart != before.auto_restart {
                config.auto_restart = after.auto_restart;
            }
            Ok(())
        })?;
        self.notify();
        Ok(())
    }

    /// Met à jour mémoire / Java / arguments / redémarrage auto.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur d'écriture.
    pub fn update_settings(&self, key: &str, settings: Settings) -> Result<()> {
        let (id, _) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        self.edit_config(&id, |config| {
            config.memory = settings.memory;
            config.java_path = settings.java_path.filter(|p| !p.as_os_str().is_empty());
            config.jvm_args = settings.jvm_args;
            config.auto_restart = settings.auto_restart;
            Ok(())
        })?;
        self.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_server;

    #[test]
    fn the_world_folder_never_leaves_the_server_folder() {
        let (_root, m, dir) = test_server();
        for bad in ["../ailleurs", "/tmp/monde", "monde/../../x", ""] {
            let change = [("level-name".to_owned(), bad.to_owned())];
            assert!(
                m.set_properties("test", &change).is_err(),
                "{bad:?} accepté"
            );
        }
        let ok = [("level-name".to_owned(), "monde 2".to_owned())];
        m.set_properties("test", &ok).unwrap();
        assert!(
            std::fs::read_to_string(dir.join("server.properties"))
                .unwrap()
                .contains("level-name=monde 2")
        );
    }

    #[test]
    fn configuration_reads_reject_links_and_oversized_files() {
        let (root, m, dir) = test_server();
        let outside = root.path().join("outside");
        std::fs::write(&outside, "server-port=23456\n").unwrap();
        let props = dir.join("server.properties");
        std::os::unix::fs::symlink(&outside, &props).unwrap();
        assert!(m.properties("test").is_err());
        assert_eq!(m.detail("test").unwrap().summary.port, None);
        assert!(
            m.set_properties("test", &[("pvp".into(), "true".into())])
                .is_err()
        );
        assert!(props.is_symlink());
        std::fs::remove_file(&props).unwrap();
        std::fs::write(&props, vec![b'x'; crate::files::MAX_BYTES + 1]).unwrap();
        assert!(m.properties("test").is_err());
    }

    #[test]
    fn edit_cannot_make_configuration_too_large_to_read_back() {
        let (_root, m, dir) = test_server();
        let file = dir.join("server.properties");
        std::fs::write(&file, "pvp=false\n").unwrap();
        let changes = [("motd".into(), "x".repeat(crate::files::MAX_BYTES))];
        assert!(m.set_properties("test", &changes).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "pvp=false\n");
    }

    #[test]
    fn editing_unreadable_properties_preserves_the_original() {
        let (_root, manager, dir) = test_server();
        let file = dir.join("server.properties");
        let bytes = b"motd=\xff\n";
        std::fs::write(&file, bytes).unwrap();
        let change = [("pvp".into(), "true".into())];
        assert!(manager.set_properties("test", &change).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        std::fs::remove_file(&file).unwrap();
        manager.set_properties("test", &change).unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), "pvp=true\n");
    }

    #[test]
    fn settings_changed_at_the_same_time_are_all_kept() {
        let (_root, m, _dir) = test_server();
        let settings = m.detail("test").unwrap().config;
        std::thread::scope(|scope| {
            for round in 0..40u32 {
                let (keep, on) = (round + 1, round % 2 == 0);
                let policy = scope.spawn({
                    let m = &m;
                    move || m.set_backup_policy("test", Some(keep), None).unwrap()
                });
                m.update_settings(
                    "test",
                    crate::manager::Settings {
                        memory: settings.memory,
                        java_path: None,
                        jvm_args: Vec::new(),
                        auto_restart: on,
                    },
                )
                .unwrap();
                policy.join().unwrap();
                let now = m.detail("test").unwrap().config;
                assert_eq!((now.backup.keep, now.auto_restart), (keep, on));
            }
        });
    }

    #[test]
    fn properties_and_players_changed_at_the_same_time_are_all_kept() {
        let (_root, m, dir) = test_server();
        let ops: Vec<_> = (0..240u32)
            .map(|i| {
                serde_json::json!({
                    "name": format!("p{}_{}", i / 4, i % 4),
                    "uuid": format!("00000000-0000-3000-8000-{i:012x}"),
                    "level": 4, "bypassesPlayerLimit": false
                })
            })
            .collect();
        let file = dir.join("ops.json");
        std::fs::write(&file, serde_json::to_string(&ops).unwrap()).unwrap();
        for round in 0..60usize {
            std::thread::scope(|scope| {
                for client in 0..4 {
                    let m = &m;
                    scope.spawn(move || {
                        let change = [(format!("key-{client}"), round.to_string())];
                        m.set_properties("test", &change).unwrap();
                        let name = format!("p{round}_{client}");
                        m.player_action("test", crate::players::PlayerAction::Deop, &name)
                            .unwrap();
                    });
                }
            });
            let props = m.properties("test").unwrap();
            for client in 0..4 {
                let wanted = (format!("key-{client}"), round.to_string());
                assert!(props.contains(&wanted), "{wanted:?} perdu : {props:?}");
            }
            let left = std::fs::read_to_string(&file).unwrap();
            assert_eq!(
                left.matches("uuid").count(),
                4 * (59 - round),
                "retrait perdu"
            );
        }
    }

    #[test]
    fn a_setting_changed_during_a_refresh_is_kept() {
        let (_root, m, dir) = test_server();
        // Assez de serveurs pour que la relecture dure.
        for n in 0..40 {
            let other = dir.with_file_name(format!("z{n}"));
            std::fs::create_dir_all(&other).unwrap();
            std::fs::write(other.join("server.jar"), []).unwrap();
            m.import_existing(&other, None).unwrap();
        }
        std::thread::scope(|scope| {
            let refresh = scope.spawn(|| (0..60).for_each(|_| m.rescan()));
            let mut keep = 0;
            while !refresh.is_finished() {
                keep = keep % 50 + 1;
                m.set_backup_policy("test", Some(keep), None).unwrap();
                std::thread::sleep(std::time::Duration::from_micros(300));
                assert_eq!(m.detail("test").unwrap().config.backup.keep, keep);
            }
        });
    }

    #[test]
    fn two_clients_changing_different_settings_keep_both() {
        use crate::control::{Request, handle};
        let (_root, m, _dir) = test_server();
        let ask = |max: Option<u32>, restart: Option<bool>| Request::UpdateSettings {
            server: "test".into(),
            min_memory_mb: None,
            max_memory_mb: max,
            java_path: None,
            jvm_args: None,
            auto_restart: restart,
        };
        for round in 0..200u32 {
            let (max, on) = (4096 + round, round % 2 == 0);
            std::thread::scope(|scope| {
                scope.spawn(|| handle(&m, ask(Some(max), None)).unwrap());
                scope.spawn(|| handle(&m, ask(None, Some(on))).unwrap());
            });
            let now = m.detail("test").unwrap().config;
            assert_eq!((now.memory.max_mb(), now.auto_restart), (max, on));
        }
    }
}
