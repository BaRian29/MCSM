//! Copie d'un serveur sur ce même PC : nouveau nom, premier port libre, avec ou sans le monde.
//!
//! Reprend les étapes de la migration (préparation, port, publication atomique), sans réseau
//! ni archive : les fichiers sont copiés directement, binaires et bibliothèques compris.

use std::fs;
use std::path::{Path, PathBuf};

use super::migration::{self, Extraction};
use super::storage::{MIN_FREE_FOR_BACKUP, ServerGuard};
use super::{Manager, lock, storage};
use crate::backup::{self, unless_vanished};
use crate::error::{Error, IoContext, Result};
use crate::model::ServerSummary;
use crate::registry::{CONFIG_FILE, Entry};
use crate::{tr, trf};

/// Fichier ou dossier du serveur source à recopier ?
struct Filter {
    /// Dossiers du monde laissés de côté (copie « monde neuf »).
    worlds: Vec<PathBuf>,
}

impl Filter {
    fn keeps(&self, rel: &Path) -> bool {
        // La configuration de MCSM est réécrite à partir de celle, préparée, de la copie.
        rel != Path::new(CONFIG_FILE)
            // Même tri que la migration : ni identifiants (Hytale), ni journaux, ni verrous.
            && backup::migratable(rel)
            && !self.worlds.iter().any(|w| rel.starts_with(w))
    }
}

/// Taille des fichiers à copier. Échoue sur un lien symbolique ou un fichier spécial : la
/// copie serait incomplète (un monde rangé ailleurs par un lien, par exemple).
fn measure(root: &Path, dir: &Path, filter: &Filter) -> Result<u64> {
    let mut total: u64 = 0;
    // Un serveur en marche supprime des fichiers temporaires pendant la copie.
    let Some(items) = unless_vanished(fs::read_dir(dir), false).at(dir)? else {
        return Ok(0);
    };
    for item in items {
        let item = item.at(dir)?;
        let path = item.path();
        let rel = path.strip_prefix(root).unwrap_or(&path);
        if !filter.keeps(rel) {
            continue;
        }
        let kind = item.file_type().at(&path)?;
        let size = if kind.is_dir() {
            measure(root, &path, filter)?
        } else if kind.is_file() {
            unless_vanished(item.metadata(), false)
                .at(&path)?
                .map_or(0, |m| m.len())
        } else {
            return Err(Error::UnsafePath(rel.display().to_string()));
        };
        total = total.saturating_add(size);
    }
    Ok(total)
}

/// Recopie l'arborescence retenue. `fs::copy` laisse le système partager les blocs quand il
/// le peut (Btrfs, XFS) : la copie d'un gros monde y est presque instantanée.
fn copy_tree(root: &Path, dir: &Path, dest: &Path, filter: &Filter) -> Result<()> {
    let Some(items) = unless_vanished(fs::read_dir(dir), false).at(dir)? else {
        return Ok(());
    };
    for item in items {
        let item = item.at(dir)?;
        let path = item.path();
        let rel = path.strip_prefix(root).unwrap_or(&path);
        if !filter.keeps(rel) {
            continue;
        }
        let target = dest.join(rel);
        let kind = item.file_type().at(&path)?;
        if kind.is_dir() {
            fs::create_dir(&target).at(&target)?;
            copy_tree(root, &path, dest, filter)?;
        } else if kind.is_file() {
            // Disparu depuis la lecture du dossier : rien à copier.
            let _copied = unless_vanished(fs::copy(&path, &target), false).at(&path)?;
        } else {
            // Apparu depuis la mesure.
            return Err(Error::UnsafePath(rel.display().to_string()));
        }
    }
    Ok(())
}

impl Manager {
    /// Copie un serveur sur ce PC, même s'il tourne (le monde est d'abord écrit sur le disque,
    /// comme pour une sauvegarde). La copie arrive arrêtée, sous le nom choisi (ou le premier
    /// libre après lui), sur un port libre, planning et redémarrage automatique coupés. Sans
    /// le monde (`fresh_world`), elle en génère un nouveau à son premier démarrage.
    ///
    /// # Errors
    /// Serveur inconnu, nom invalide, sauvegarde ou copie déjà en cours, place insuffisante,
    /// lien symbolique dans le dossier, ou erreur d'E/S.
    pub fn duplicate(
        &self,
        key: &str,
        name: &str,
        fresh_world: bool,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        let (id, source) = self.entry(key)?;
        let name = migration::checked_name(name)?;
        // Une seule copie ou sauvegarde à la fois : elles suspendent l'écriture du monde.
        let _busy = ServerGuard::take(&self.backups_running, &id)?;
        self.ensure_not_restoring(&id)?;
        self.ensure_steady(&id, &source)?;
        let filter = Filter {
            worlds: if fresh_world {
                storage::world_dirs(&source)?
            } else {
                Vec::new()
            },
        };
        step(tr!(
            "Mesure de la place nécessaire",
            "Measuring the space needed"
        ));
        let needed = measure(&source.dir, &source.dir, &filter)?;
        let root = &self.paths.servers_dir;
        check_room(crate::metrics::disk_free(root), needed)?;
        migration::reclaim_abandoned(root);
        // Un niveau supplémentaire isole la copie de Registry::scan, même après une coupure.
        let staging = Extraction::new(root)?;
        let dir = staging.path().join("server");
        fs::create_dir(&dir).at(&dir)?;
        let running = self.state(&id).is_alive();
        let live = self.pause_saving(key, &id, &source, step);
        step(&trf!(
            "Copie des fichiers ({})",
            "Copying files ({})",
            crate::http::human_bytes(needed)
        ));
        let copied = copy_tree(&source.dir, &source.dir, &dir, &filter);
        if live {
            self.resume_saving(key, step);
        }
        copied?;
        self.ensure_not_stopped_during(running, &id, &source)?;
        let mut copy = migration::prepare(Entry {
            dir,
            config: source.config.clone(),
        })?;
        // Même PC, même utilisateur : le Java et les arguments choisis ici restent valables.
        copy.config.java_path.clone_from(&source.config.java_path);
        copy.config.jvm_args.clone_from(&source.config.jvm_args);
        copy.config.name = name;
        step(tr!("Enregistrement du serveur", "Registering the server"));
        let mut registry = lock(&self.registry);
        if let Some(port) = self.replacement_port(&registry, &copy)? {
            migration::set_port(&mut copy, port)?;
        }
        migration::publish(&self.paths, &registry, &mut copy)?;
        let new_id = registry.insert(copy.dir.clone(), copy.config.clone());
        drop(registry);
        drop(staging);
        self.notify();
        Ok(self.summarize(&new_id, &copy))
    }
}

/// Refuse une copie qui laisserait moins de 2 Gio libres (`free` : espace libre mesuré).
fn check_room(free: Option<u64>, needed: u64) -> Result<()> {
    let free = free.ok_or_else(|| {
        Error::Invalid(
            tr!(
                "impossible de vérifier l'espace libre pour la copie",
                "cannot check available disk space for the copy"
            )
            .into(),
        )
    })?;
    if free.saturating_sub(needed) < MIN_FREE_FOR_BACKUP {
        return Err(Error::Invalid(trf!(
            "place insuffisante : la copie demande {} et doit laisser 2 Gio libres",
            "not enough space: the copy needs {} and must leave 2 GiB free",
            crate::http::human_bytes(needed)
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::Settings;
    use crate::manager::tests::test_server;
    use crate::schedule::{Action, Task, When};
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Duration;

    fn write(dir: &Path, name: &str, value: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    /// Serveur de test avec un monde, des mods, des bibliothèques, des journaux et un planning.
    fn furnished() -> (tempfile::TempDir, std::sync::Arc<Manager>, PathBuf) {
        let (root, m, dir) = test_server();
        for (file, value) in [
            ("world/level.dat", "monde"),
            ("world_nether/DIM-1/r.0.0.mca", "nether"),
            ("mods/sodium.jar", "mod"),
            ("libraries/forge.jar", "forge"),
            ("logs/latest.log", "journal"),
            ("server.properties", "motd=salut\nserver-port=25565\n"),
        ] {
            write(&dir, file, value);
        }
        m.set_schedule(
            "test",
            vec![Task {
                id: String::new(),
                when: When::Every { hours: 6 },
                action: Action::Backup,
                enabled: true,
            }],
        )
        .unwrap();
        let config = m.detail("test").unwrap().config;
        m.update_settings(
            "test",
            Settings {
                memory: config.memory,
                java_path: None,
                jvm_args: vec!["-XX:+UseG1GC".into()],
                auto_restart: true,
            },
        )
        .unwrap();
        (root, m, dir)
    }

    fn no_staging_left(m: &Manager) -> bool {
        fs::read_dir(&m.paths.servers_dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with(".migration-"))
    }

    #[test]
    fn a_copy_keeps_the_world_and_mods_on_a_new_port_with_the_schedule_off() {
        let (_root, m, dir) = furnished();
        let copy = m.duplicate("test", "Copie", false, &|_| {}).unwrap();
        assert_eq!(copy.name, "Copie");
        assert_ne!(copy.dir, dir);
        for (file, value) in [
            ("world/level.dat", "monde"),
            ("world_nether/DIM-1/r.0.0.mca", "nether"),
            ("mods/sodium.jar", "mod"),
            ("libraries/forge.jar", "forge"),
        ] {
            assert_eq!(read(&copy.dir, file), value, "{file}");
        }
        assert!(!copy.dir.join("logs").exists());
        let props = read(&copy.dir, "server.properties");
        assert!(
            props.contains("motd=salut") && !props.contains("server-port=25565"),
            "{props}"
        );
        let config = m.detail(&copy.id.0).unwrap().config;
        assert!(config.schedule.iter().all(|t| !t.enabled));
        assert!(!config.auto_restart);
        assert_eq!(config.jvm_args, ["-XX:+UseG1GC"]);
        // L'original n'a pas bougé.
        let original = m.detail("test").unwrap().config;
        assert!(original.schedule.iter().all(|t| t.enabled) && original.auto_restart);
        assert!(read(&dir, "server.properties").contains("server-port=25565"));
        assert!(no_staging_left(&m));
    }

    #[test]
    fn a_fresh_world_copy_leaves_the_world_behind_and_names_never_collide() {
        let (_root, m, _dir) = furnished();
        let first = m.duplicate("test", "Essai", true, &|_| {}).unwrap();
        assert!(!first.dir.join("world").exists() && !first.dir.join("world_nether").exists());
        assert_eq!(read(&first.dir, "mods/sodium.jar"), "mod");
        let second = m.duplicate("test", "Essai", true, &|_| {}).unwrap();
        assert_eq!(second.name, "Essai (2)");
        assert_ne!(second.dir, first.dir);
    }

    #[test]
    fn hytale_credentials_and_server_locks_are_never_copied() {
        let (_root, m, dir) = furnished();
        write(&dir, "auth.enc", "secret");
        write(&dir, "auth.key", "clé");
        write(&dir, "world/session.lock", "");
        let copy = m.duplicate("test", "Copie", false, &|_| {}).unwrap();
        for file in ["auth.enc", "auth.key", "world/session.lock"] {
            assert!(!copy.dir.join(file).exists(), "{file}");
        }
    }

    #[test]
    fn a_symlink_stops_the_copy_before_anything_is_published() {
        let (root, m, dir) = furnished();
        let elsewhere = root.path().join("ailleurs");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.join("world/lien")).unwrap();
        assert!(matches!(
            m.duplicate("test", "Copie", false, &|_| {}),
            Err(Error::UnsafePath(_))
        ));
        assert_eq!(m.list().len(), 1);
        assert!(no_staging_left(&m));
    }

    #[test]
    fn bad_names_and_full_disks_are_refused() {
        let (_root, m, _dir) = furnished();
        for name in ["", "  ", "a\nb"] {
            assert!(
                m.duplicate("test", name, false, &|_| {}).is_err(),
                "{name:?}"
            );
        }
        assert!(check_room(None, 1).is_err());
        assert!(check_room(Some(MIN_FREE_FOR_BACKUP), 1).is_err());
        assert!(check_room(Some(MIN_FREE_FOR_BACKUP + 10), 10).is_ok());
    }

    #[test]
    fn a_server_still_starting_is_not_copied_half_written() {
        let (_root, m, dir) = test_server();
        let java = dir.join("fake-java.sh");
        // Ne termine jamais son démarrage (pas de « Done »).
        fs::write(
            &java,
            "#!/bin/sh\nwhile read l; do [ \"$l\" = stop ] && exit 0; done\n",
        )
        .unwrap();
        fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
        write(&dir, "eula.txt", "eula=true\n");
        write(&dir, "server.properties", "server-port=25993\n");
        let config = m.detail("test").unwrap().config;
        m.update_settings(
            "test",
            Settings {
                memory: config.memory,
                java_path: Some(java),
                jvm_args: Vec::new(),
                auto_restart: false,
            },
        )
        .unwrap();
        m.start("test").unwrap();
        assert_eq!(
            m.detail("test").unwrap().summary.state,
            crate::model::RunState::Starting
        );
        assert!(m.duplicate("test", "Copie", false, &|_| {}).is_err());
        assert_eq!(m.list().len(), 1);
        m.kill("test").unwrap();
    }

    #[test]
    fn a_running_server_stops_writing_its_world_only_during_the_copy() {
        let (_root, m, dir) = test_server();
        let java = dir.join("fake-java.sh");
        fs::write(
            &java,
            "#!/bin/sh\necho 'Done (0.1s)! For help, type \"help\"'\nwhile read l; do echo \"reçu: $l\"; [ \"$l\" = stop ] && exit 0; done\n",
        )
        .unwrap();
        fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
        write(&dir, "eula.txt", "eula=true\n");
        write(&dir, "server.properties", "server-port=25996\n");
        write(&dir, "world/level.dat", "monde");
        let config = m.detail("test").unwrap().config;
        m.update_settings(
            "test",
            Settings {
                memory: config.memory,
                java_path: Some(java),
                jvm_args: Vec::new(),
                auto_restart: false,
            },
        )
        .unwrap();
        m.start("test").unwrap();
        m.wait_ready("test", Duration::from_secs(10)).unwrap();
        let copy = m.duplicate("test", "À chaud", false, &|_| {}).unwrap();
        assert_eq!(read(&copy.dir, "world/level.dat"), "monde");
        let received = || -> Vec<String> {
            m.logs("test", 0, 500)
                .unwrap()
                .into_iter()
                .filter_map(|l| l.text.strip_prefix("reçu: ").map(str::to_owned))
                .collect()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while received().len() < 3 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(received(), ["save-off", "save-all flush", "save-on"]);
        assert!(
            m.detail(&copy.id.0)
                .unwrap()
                .summary
                .state
                .is_alive()
                .eq(&false)
        );
        m.kill("test").unwrap();
    }
}
