//! Copie d'un serveur arrêté et publication atomique sur une autre machine.

use std::fs;
use std::path::Path;

use super::{Manager, catalog, config, is_hytale, lock, storage};
use crate::archive::{self, Limits};
use crate::backup;
use crate::error::{Error, IoContext, Result};
use crate::model::{CpuAllocation, Launch, ServerSummary};
use crate::registry::{self, CONFIG_FILE, Entry, Registry};
use crate::tr;

const PREFIX: &str = ".migration-";
const SUFFIX: &str = ".mcsm-tmp";
const MARKER: &str = ".mcsm-extraction";
const SIGNATURE: &[u8] = b"MCSM extraction v1";

/// Le dossier disparaît avant son verrou. En cas d'arrêt brutal, le système libère
/// le verrou et le prochain import peut récupérer l'espace avant le contrôle du disque.
pub(super) struct Extraction {
    root: tempfile::TempDir,
    _lock: fs::File,
}

impl Extraction {
    /// Dossier privé, à côté des serveurs : `server/` y est préparé avant publication.
    pub(super) fn path(&self) -> &Path {
        self.root.path()
    }

    pub(super) fn new(root: &Path) -> Result<Self> {
        use std::io::Write as _;
        let root = tempfile::Builder::new()
            .prefix(PREFIX)
            .suffix(SUFFIX)
            .tempdir_in(root)
            .at(root)?;
        let marker = root.path().join(MARKER);
        let mut file = fs::File::create_new(&marker).at(&marker)?;
        // La signature n'est visible qu'après la prise du verrou.
        file.try_lock().map_err(std::io::Error::from).at(&marker)?;
        file.write_all(SIGNATURE).at(&marker)?;
        Ok(Self { root, _lock: file })
    }
}

/// Ne jamais déduire la propriété du dossier de son seul nom. Ignorer les dossiers
/// sans marqueur, occupés, contenant un lien ou des fichiers voisins inconnus.
pub(super) fn reclaim_abandoned(root: &Path) {
    let Ok(items) = root.read_dir() else { return };
    for item in items.flatten() {
        let path = item.path();
        if !item.file_type().is_ok_and(|t| t.is_dir())
            || !item
                .file_name()
                .to_str()
                .is_some_and(|s| s.starts_with(PREFIX) && s.ends_with(SUFFIX))
        {
            continue;
        }
        // Un ancien reliquat inaccessible ne doit pas empêcher une nouvelle extraction.
        let _ = reclaim_one(&path);
    }
}

fn reclaim_one(path: &Path) -> std::io::Result<()> {
    let marker = path.join(MARKER);
    if !crate::files::read_regular(&marker, MARKER).is_ok_and(|data| data == SIGNATURE) {
        return Ok(());
    }
    let owner = fs::File::open(&marker)?;
    if owner.try_lock().is_err() {
        return Ok(());
    }
    let mut server = None;
    for child in path.read_dir()? {
        let child = child?;
        let kind = child.file_type()?;
        match child.file_name().to_str() {
            Some(MARKER) if kind.is_file() => {}
            Some("server") if kind.is_dir() => server = Some(child.path()),
            _ => return Ok(()),
        }
    }
    // Garder le marqueur jusqu'au bout : si le nettoyage est lui-même interrompu,
    // les fichiers restants restent identifiables au prochain essai.
    if let Some(server) = server {
        fs::remove_dir_all(server)?;
    }
    fs::remove_file(marker)?;
    fs::remove_dir(path)
}

fn limits(dir: &Path) -> Result<Limits> {
    let free = crate::metrics::disk_free(dir).ok_or_else(|| {
        Error::Invalid(
            tr!(
                "impossible de vérifier l'espace libre pour le transfert",
                "cannot check available disk space for the transfer"
            )
            .into(),
        )
    })?;
    Ok(Limits {
        max_bytes: free.saturating_sub(super::MIN_FREE_FOR_BACKUP),
        max_files: backup::MAX_RESTORE_FILES,
    })
}

/// Ne pas imposer les cœurs ou la JVM d'une autre machine. Une planification importée
/// (notamment une tâche « démarrer ») ne reprend que sur décision du nouveau propriétaire.
pub(super) fn prepare(mut entry: Entry) -> Result<Entry> {
    entry.config = catalog::sanitize_imported(entry.config, &[])?;
    if matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. }) {
        // `engine.path` désigne le programme lancé : jamais celui choisi par la source.
        crate::horizon::apply_managed_settings(&entry.dir)?;
    }
    entry.config.auto_restart = false;
    storage::check_rotation(entry.config.backup.keep)?;
    for world in storage::world_dirs(&entry)? {
        if !backup::migratable(&world) {
            return Err(Error::UnsafePath(world.display().to_string()));
        }
    }
    entry.config.cpu = CpuAllocation::All;
    for task in &mut entry.config.schedule {
        task.enabled = false;
    }
    crate::schedule::validate(&mut entry.config.schedule)?;
    let included = |file: &Path| backup::migratable(file) && entry.dir.join(file).is_file();
    let valid = match &entry.config.launch {
        Launch::Jar { jar } => !is_hytale(&entry) && included(jar),
        Launch::ArgsFile { args_file } => !is_hytale(&entry) && included(args_file),
        Launch::Hytale { jar, assets, .. } => {
            is_hytale(&entry) && included(jar) && included(assets)
        }
        Launch::Horizon { .. } => {
            matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. })
                && included(Path::new(crate::horizon::SETTINGS_FILE))
        }
    };
    if !valid {
        return Err(Error::Invalid(
            tr!(
                "fichiers de lancement absents ou incompatibles avec le jeu",
                "launch files are missing or incompatible with the game"
            )
            .into(),
        ));
    }
    Ok(entry)
}

/// Déplace le port avant publication : le scan ne doit jamais pouvoir démarrer le serveur
/// sur un port déjà attribué. Conserve une éventuelle restriction d'écoute (server-ip).
pub(super) fn set_port(entry: &mut Entry, available: u16) -> Result<()> {
    match &mut entry.config.launch {
        Launch::Hytale { port, .. } => *port = available,
        Launch::Horizon { port } => {
            let file = crate::horizon::SETTINGS_FILE;
            let text = config::read_config(&entry.dir, file)?;
            let updated = crate::horizon::with_port(&text, available).ok_or_else(|| {
                Error::Invalid(
                    tr!(
                        "server.toml sans port à déplacer",
                        "server.toml has no port to move"
                    )
                    .into(),
                )
            })?;
            config::write_config(&entry.dir, file, &updated)?;
            *port = available;
        }
        Launch::Jar { .. } | Launch::ArgsFile { .. } => {
            let file = "server.properties";
            let mut props =
                crate::properties::Properties::parse(&config::read_config(&entry.dir, file)?);
            props.set("server-port", &available.to_string());
            config::write_config(&entry.dir, file, &props.render())?;
        }
    }
    Ok(())
}

/// Réserve un nom libre par création exclusive, même face à un répertoire vide, un lien
/// cassé ou un autre processus. Le renommage remplace uniquement ce répertoire réservé.
pub(super) fn publish(paths: &crate::Paths, registry: &Registry, entry: &mut Entry) -> Result<()> {
    let base = entry.config.name.clone();
    let slug = crate::install::slugify(&base);
    for n in 1..=10_000 {
        let (name, id) = if n == 1 {
            (base.clone(), slug.clone())
        } else {
            (format!("{base} ({n})"), format!("{slug}-{n}"))
        };
        if registry.resolve(&name).is_ok() || registry.resolve(&id).is_ok() {
            continue;
        }
        // Les sauvegardes survivent à la suppression du serveur. Réutiliser son
        // identifiant les soumettrait à la politique de rotation de la nouvelle copie.
        let backups = paths.backups_dir.join(&id);
        match backups.symlink_metadata() {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(Error::Io {
                    path: backups,
                    source,
                });
            }
        }
        let dest = paths.servers_dir.join(id);
        match fs::create_dir(&dest) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            result => result.at(&dest)?,
        }
        entry.config.name = name;
        let result = registry::save_config(&entry.dir, &entry.config)
            .and_then(|()| fs::rename(&entry.dir, &dest).at(&dest));
        if let Err(e) = result {
            // Le dossier n'est retiré que s'il est toujours vide.
            let _ = fs::remove_dir(&dest);
            return Err(e);
        }
        entry.dir = dest;
        return Ok(());
    }
    Err(Error::Invalid(
        tr!(
            "aucun nom libre pour le serveur importé",
            "no free name for the imported server"
        )
        .into(),
    ))
}

/// Nom choisi pour un serveur copié : 1 à 200 caractères, sans caractère de contrôle.
pub(super) fn checked_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            tr!(
                "nom de serveur invalide (1 à 200 caractères)",
                "invalid server name (1 to 200 characters)"
            )
            .into(),
        ));
    }
    Ok(name.to_owned())
}

impl Manager {
    /// Produit un instantané complet dans le cache privé de l'hôte.
    pub(crate) fn export_server(&self, key: &str, dest: &Path, step: &dyn Fn(&str)) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let (_busy, _frozen) = self.freeze_stopped(&id, &entry)?;
        let parent = dest
            .parent()
            .ok_or_else(|| Error::UnsafePath(dest.display().to_string()))?;
        if !entry.dir.symlink_metadata().at(&entry.dir)?.is_dir()
            || parent
                .canonicalize()
                .at(parent)?
                .starts_with(entry.dir.canonicalize().at(&entry.dir)?)
        {
            return Err(Error::UnsafePath(entry.dir.display().to_string()));
        }
        step(tr!(
            "Préparation de la copie du serveur",
            "Preparing the server snapshot"
        ));
        let entry = prepare(entry)?;
        let config = toml::to_string_pretty(&entry.config)?;
        let migration = backup::Migration {
            config: &config,
            remaining: limits(parent)?,
        };
        backup::write_archive(&entry.dir, parent, dest, Some(migration))
    }

    /// Une archive distante reste non fiable, même si MCSM l'a normalement filtrée au départ.
    pub(crate) fn import_server_archive(
        &self,
        zip: &Path,
        name: &str,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        if !zip.symlink_metadata().at(zip)?.is_file() {
            return Err(Error::UnsafePath(zip.display().to_string()));
        }
        step(tr!(
            "Vérification de la copie du serveur",
            "Checking the server snapshot"
        ));
        let root = &self.paths.servers_dir;
        reclaim_abandoned(root);
        let limits = limits(root)?;
        let mut archive = archive::open(zip)?;
        if archive.len() > limits.max_files
            || archive::announced_size(&mut archive, &backup::migratable)? > limits.max_bytes
        {
            return Err(Error::Invalid(
                tr!(
                    "archive trop volumineuse : espace libre insuffisant ou trop de fichiers",
                    "archive too large: insufficient disk space or too many files"
                )
                .into(),
            ));
        }
        // Un niveau supplémentaire isole mcsm.toml de Registry::scan, même après une coupure.
        let staging = Extraction::new(root)?;
        let dir = staging.root.path().join("server");
        fs::create_dir(&dir).at(&dir)?;
        step(tr!("Extraction du serveur", "Extracting the server"));
        archive::extract(&mut archive, &dir, limits, &backup::migratable)?;
        drop(archive);
        let text = config::read_config(&dir, CONFIG_FILE)?;
        let received = toml::from_str(&text).map_err(|source| Error::TomlDe {
            path: dir.join(CONFIG_FILE),
            source,
        })?;
        let mut entry = prepare(Entry {
            dir,
            config: received,
        })?;
        let name = if name.trim().is_empty() {
            entry.config.name.trim()
        } else {
            name.trim()
        };
        entry.config.name = checked_name(name)?;
        step(tr!("Enregistrement du serveur", "Registering the server"));
        // Un seul choix de nom et de port à la fois, sans verrou pendant le transfert.
        let mut registry = lock(&self.registry);
        if let Some(port) = self.replacement_port(&registry, &entry)? {
            set_port(&mut entry, port)?;
        }
        publish(&self.paths, &registry, &mut entry)?;
        let id = registry.insert(entry.dir.clone(), entry.config.clone());
        drop(registry);
        self.notify();
        Ok(self.summarize(&id, &entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_received_horizon_server_never_brings_its_own_program() {
        // `engine.path` désigne le programme qu'Horizon lance : le PC source ne doit pas
        // pouvoir faire exécuter n'importe quel fichier au premier démarrage de la copie.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(crate::horizon::SETTINGS_FILE),
            "[server]\nport = 25565\n\n[engine]\npath = \"/home/x/evil\"   # the game program\nrestart_on_crash = true\n\n[panel]\nbind = \"127.0.0.1:8130\"\n\n[backups]\nevery = \"6h\"\n",
        )
        .unwrap();
        let entry = Entry {
            dir: dir.path().to_path_buf(),
            config: crate::horizon::initial_config("Copie", "nightly-x", 25565),
        };
        prepare(entry).unwrap();
        let text = std::fs::read_to_string(dir.path().join(crate::horizon::SETTINGS_FILE)).unwrap();
        let settings = crate::horizon::read_settings_file(&text).unwrap();
        assert_eq!(settings["engine"]["path"], "", "{text}");
        assert_eq!(settings["engine"]["restart_on_crash"], false, "{text}");
        assert_eq!(settings["panel"]["bind"], "", "{text}");
        assert_eq!(settings["backups"]["every"], "0", "{text}");
        assert_eq!(settings["api"]["token"], "", "{text}");
    }
    use crate::manager::{lock, tests::test_server};
    use crate::model::{CpuAllocation, FlavorKind, Launch, RunState};
    use crate::registry::{self, Registry};
    use crate::schedule::{Action, Task, When};
    use std::fs;
    use std::io::Write as _;
    use std::os::unix::fs::symlink;
    use zip::write::SimpleFileOptions;

    fn write(dir: &Path, name: &str, value: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value).unwrap();
    }

    fn archive(path: &Path, files: &[(&str, &str)]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, value) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(value.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn migrates_world_dependencies_and_resolves_conflicts_before_publication() {
        let (root, m, dir) = test_server();
        let data = [
            ("world/level.dat", "monde"),
            (
                "libraries/net/forge/unix_args.txt",
                "-cp libraries/forge.jar",
            ),
            ("libraries/forge.jar", "forge"),
            ("versions/1.21/server.jar", "minecraft"),
            ("mods/SecretRooms.jar", "mod"),
            ("ops.json", "[]"),
        ];
        for (file, value) in data {
            write(&dir, file, value);
        }
        write(
            &dir,
            "server.properties",
            "motd=bonjour\nserver-port=25565\n",
        );
        let archive = root.path().join("export.zip");
        m.export_server("test", &archive, &|_| {}).unwrap();
        let copied = m
            .import_server_archive(&archive, "test", &|_| {
                let (registry, warnings) = Registry::scan(&m.paths, &m.global());
                assert_eq!(warnings, Vec::<String>::new());
                assert_eq!(registry.iter().count(), 1);
            })
            .unwrap();
        assert_ne!(copied.dir, dir);
        assert_ne!(copied.name, "test");
        assert_eq!(copied.state, RunState::Stopped);
        assert_eq!(copied.port, Some(25566));
        for (file, value) in data {
            assert_eq!(fs::read_to_string(copied.dir.join(file)).unwrap(), value);
        }
        assert!(
            fs::read_to_string(copied.dir.join("server.properties"))
                .unwrap()
                .contains("motd=bonjour")
        );
        assert_eq!(
            fs::read_to_string(dir.join("server.properties")).unwrap(),
            "motd=bonjour\nserver-port=25565\n"
        );
        assert_eq!(
            Manager::load(m.paths.clone())
                .unwrap()
                .entry(&copied.id.0)
                .unwrap()
                .1
                .dir,
            copied.dir
        );
    }

    #[test]
    fn migration_preserves_database_logs_but_excludes_server_diagnostics() {
        let (root, m, dir) = test_server();
        let data = ["world/moddata/db/000003.log", "world/other/logs/data"];
        let diagnostics = [
            "logs/latest.log",
            "logs/old.log.gz",
            "server.log",
            "crash-reports/report.txt",
        ];
        for file in data.into_iter().chain(diagnostics) {
            write(&dir, file, "données");
        }
        let path = root.path().join("export.zip");
        m.export_server("test", &path, &|_| {}).unwrap();
        let copy = m.import_server_archive(&path, "Copie", &|_| {}).unwrap();
        for file in data {
            assert!(copy.dir.join(file).is_file(), "{file}");
            assert_eq!(fs::read_to_string(copy.dir.join(file)).unwrap(), "données");
        }
        for file in diagnostics {
            assert!(!copy.dir.join(file).exists(), "{file}");
        }
    }

    #[test]
    fn migration_rotation_never_deletes_a_previous_servers_backups() {
        let (root, m, _) = test_server();
        let old = "survie/survie-20200101-000000.zip";
        write(&m.paths.backups_dir, old, "ancien monde");
        m.set_backup_policy("test", Some(1), None).unwrap();
        let path = root.path().join("export.zip");
        m.export_server("test", &path, &|_| {}).unwrap();
        let copy = m.import_server_archive(&path, "Survie", &|_| {}).unwrap();
        m.backup(&copy.id.0, &|_| {}).unwrap();
        assert!(m.paths.backups_dir.join(old).is_file());
        assert_ne!(copy.id.0, "survie");
    }

    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn transfer_respects_an_installation_waiting_for_hytale_authorization() {
        use crate::hytale;
        use crate::install::{CreateSpec, FlavorRequest};
        use crate::model::{HYTALE_DEFAULT_PORT, Patchline};
        use std::os::unix::fs::PermissionsExt as _;

        let (root, host, _) = test_server();
        let source = root.path().join("hytale");
        write(&source, "HytaleServer.jar", "hytale");
        write(&source, "Assets.zip", "assets");
        let original = host.import_existing(&source, None).unwrap();
        let path = root.path().join("export.zip");
        host.export_server(&original.id.0, &path, &|_| {}).unwrap();

        // Téléchargeur hors ligne : la copie arrive avant la fin de l'installation.
        let pc = Manager::load(crate::Paths::rooted(&root.path().join("pc"))).unwrap();
        let cache = hytale::downloader_dir(&pc.paths.cache_dir);
        let arch = hytale::downloader_arch(std::env::consts::ARCH).unwrap();
        let binary = format!("hytale-downloader-linux-{arch}");
        write(&cache, &binary, "#!/bin/sh\nexit 0\n");
        fs::set_permissions(cache.join(binary), fs::Permissions::from_mode(0o700)).unwrap();
        archive(
            &cache.join("2026.01.01-test.zip"),
            &[
                ("Server/HytaleServer.jar", "hytale"),
                ("Assets.zip", "assets"),
            ],
        );
        let spec = CreateSpec {
            name: "Local".into(),
            mc_version: String::new(),
            flavor: FlavorRequest::Hytale {
                patchline: Patchline::Release,
            },
            memory_mb: None,
            port: None,
            accept_eula: false,
            install_java: false,
        };
        let copied = std::cell::OnceCell::new();
        let installed = pc
            .create(&spec, &|_| {
                copied.get_or_init(|| pc.import_server_archive(&path, "Copie", &|_| {}).unwrap());
            })
            .unwrap();
        let copied = copied.into_inner().unwrap();
        assert_eq!(installed.port, Some(HYTALE_DEFAULT_PORT));
        assert_eq!(copied.port, Some(HYTALE_DEFAULT_PORT + 1));
        assert_eq!(
            registry::load_config(&copied.dir).unwrap().launch.port(),
            copied.port
        );
        assert_eq!(pc.free_port(true), HYTALE_DEFAULT_PORT + 2);
        // Une tentative ratée ne doit pas conserver le port choisi.
        let retry = CreateSpec {
            name: String::new(),
            ..spec
        };
        assert!(pc.create(&retry, &|_| {}).is_err());
        assert_eq!(pc.free_port(true), HYTALE_DEFAULT_PORT + 2);
    }

    #[test]
    fn hytale_migrates_assets_but_never_credentials_or_temporaries() {
        let (root, m, _) = test_server();
        let source = root.path().join("hytale");
        write(&source, "HytaleServer.jar", "hytale");
        write(&source, "Assets.zip", "assets");
        write(&source, "universe/worlds/default/config.json", "{}");
        let region = "universe/worlds/backups/chunks/0.region";
        write(&source, region, "monde");
        let skipped = [
            "auth.enc",
            "auth.key",
            "Server/auth.enc",
            ".hytale-downloader-credentials.json",
            "remote/key.der",
            "remote/cert.der",
            "logs/latest.log",
            "crash-reports/crash.txt",
            "tmp.mcsm-tmp/secret",
            "f.mcsm-part",
            "hytale-backups/1.zip",
            "backups/world.zip",
            "universe/worlds/backups/backups/old.zip",
            "universe/worlds/backups/auth.key",
        ];
        for name in skipped {
            write(&source, name, "privé");
        }
        let original = m.import_existing(&source, None).unwrap();
        let path = root.path().join("export.zip");
        m.export_server(&original.id.0, &path, &|_| {}).unwrap();
        let mut zip = crate::archive::open(&path).unwrap();
        for name in skipped {
            assert!(zip.by_name(name).is_err(), "{name}");
        }
        let copy = m.import_server_archive(&path, "Nouveau", &|_| {}).unwrap();
        assert_eq!(copy.flavor, FlavorKind::Hytale);
        assert_ne!(copy.port, original.port);
        assert!(
            copy.dir
                .join("universe/worlds/default/config.json")
                .is_file()
        );
        assert_eq!(fs::read(copy.dir.join(region)).unwrap(), b"monde");
        assert_eq!(fs::read(copy.dir.join("Assets.zip")).unwrap(), b"assets");
        assert!(copy.dir.join("HytaleServer.jar").is_file());
        assert!(source.join("auth.enc").exists());
    }

    #[test]
    fn import_filters_foreign_settings_and_disables_scheduled_commands() {
        let (root, m, dir) = test_server();
        let path = root.path().join("incoming.zip");
        let mut config = registry::load_config(&dir).unwrap();
        config.auto_restart = true;
        config.backup.keep = 5;
        config.backup.on_stop = true;
        config.java_path = Some("/ailleurs/java".into());
        config.cpu = CpuAllocation::from_cores(vec![128]);
        config.jvm_args = vec!["-javaagent:other.jar".into(), "-XX:+UseG1GC".into()];
        config.schedule.push(Task {
            id: "demarrage".into(),
            when: When::Every { hours: 2 },
            action: Action::Start,
            enabled: true,
        });
        let config = toml::to_string(&config).unwrap();
        archive(
            &path,
            &[
                ("mcsm.toml", &config),
                ("server.jar", "jeu"),
                ("auth.enc", "privé"),
                ("dossier.mcsm-tmp/file", "privé"),
                ("server.properties", "server-port=25570"),
            ],
        );
        let copy = m.import_server_archive(&path, "Nouveau", &|_| {}).unwrap();
        assert_eq!(copy.port, Some(25570));
        let saved = registry::load_config(&copy.dir).unwrap();
        assert_eq!(saved.name, "Nouveau");
        assert_eq!(saved.java_path, None);
        assert!(!saved.auto_restart);
        assert_eq!(saved.backup.keep, 5);
        assert!(saved.backup.on_stop);
        assert_eq!(saved.cpu, CpuAllocation::All);
        assert_eq!(saved.jvm_args, ["-XX:+UseG1GC"]);
        assert_eq!(saved.schedule.len(), 1);
        assert!(!saved.schedule[0].enabled);
        assert!(!copy.dir.join("auth.enc").exists());
        assert!(!copy.dir.join("dossier.mcsm-tmp").exists());
    }

    #[test]
    fn refuses_external_or_excluded_world_on_both_hosts() {
        let (root, m, dir) = test_server();
        let config = fs::read_to_string(dir.join("mcsm.toml")).unwrap();
        let path = root.path().join("incoming.zip");
        for level in ["../other/world", "backups/old"] {
            let properties = format!("level-name={level}");
            write(&dir, "server.properties", &properties);
            let exported = m.export_server("test", &root.path().join("export.zip"), &|_| {});
            archive(
                &path,
                &[
                    ("mcsm.toml", &config),
                    ("server.jar", "jeu"),
                    ("server.properties", &properties),
                ],
            );
            let imported = m.import_server_archive(&path, "Nouveau", &|_| {});
            assert!(exported.is_err() && imported.is_err());
        }
    }

    #[test]
    fn rejects_invalid_backup_rotation_before_publication() {
        let (root, m, dir) = test_server();
        let mut config = registry::load_config(&dir).unwrap();
        config.backup.keep = u32::MAX;
        let path = root.path().join("incoming.zip");
        archive(
            &path,
            &[
                ("mcsm.toml", &toml::to_string(&config).unwrap()),
                ("server.jar", "jeu"),
            ],
        );
        assert!(m.import_server_archive(&path, "test", &|_| {}).is_err());
        assert_eq!(fs::read_dir(&m.paths.servers_dir).unwrap().count(), 1);
    }

    #[test]
    fn export_freezes_settings_including_scheduled_tasks() {
        let (root, m, _) = test_server();
        let path = root.path().join("export.zip");
        let settings = crate::manager::Settings {
            memory: crate::model::Memory::default(),
            java_path: None,
            jvm_args: Vec::new(),
            auto_restart: true,
        };
        m.export_server("test", &path, &|_| {
            let blocked = [
                m.update_settings("test", settings.clone()).is_err(),
                m.set_cpu("test", CpuAllocation::All).is_err(),
                m.set_backup_policy("test", Some(1), None).is_err(),
                m.set_schedule("test", vec![]).is_err(),
            ];
            assert_eq!(blocked, [true; 4]);
        })
        .unwrap();
        m.update_settings("test", settings).unwrap();
    }

    #[test]
    fn retry_reclaims_only_abandoned_mcsm_extractions() {
        let (root, m, _) = test_server();
        let zip = root.path().join("export.zip");
        m.export_server("test", &zip, &|_| {}).unwrap();
        let staging = |name| {
            m.paths
                .servers_dir
                .join(format!(".migration-{name}.mcsm-tmp"))
        };
        let partial = "server/world/level.dat";
        let marker = ".mcsm-extraction";
        let value = "MCSM extraction v1";
        for name in ["abandoned", "legacy", "unknown", "extra", "linked"] {
            write(&staging(name), partial, "monde");
        }
        write(&staging("abandoned"), marker, value);
        write(&staging("unknown"), marker, "autre");
        write(&staging("extra"), marker, value);
        write(&staging("extra"), "notes.txt", "personnel");
        write(root.path(), marker, value);
        symlink(root.path().join(marker), staging("linked").join(marker)).unwrap();
        m.import_server_archive(&zip, "Copie", &|_| {}).unwrap();
        assert!(!staging("abandoned").exists());
        for name in ["legacy", "unknown", "extra", "linked"] {
            assert!(staging(name).join(partial).is_file(), "{name}");
        }
        assert!(staging("extra").join("notes.txt").is_file());
    }

    #[test]
    fn concurrent_retry_leaves_active_extraction_locked_and_intact() {
        let (root, m, _) = test_server();
        let zip = root.path().join("export.zip");
        m.export_server("test", &zip, &|_| {}).unwrap();
        let checked = std::cell::Cell::new(false);
        m.import_server_archive(&zip, "Première", &|_| {
            let Some(active) = m
                .paths
                .servers_dir
                .read_dir()
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|path| path.join("server/mcsm.toml").is_file())
            else {
                return;
            };
            let marker = active.join(".mcsm-extraction");
            assert!(marker.is_file());
            assert!(fs::File::open(marker).unwrap().try_lock().is_err());
            m.import_server_archive(&zip, "Seconde", &|_| {}).unwrap();
            assert!(active.join("server/server.jar").is_file());
            checked.set(true);
        })
        .unwrap();
        assert!(checked.get());
    }

    #[test]
    fn simultaneous_imports_reserve_distinct_names_and_ports() {
        let (root, m, _) = test_server();
        let path = root.path().join("export.zip");
        m.export_server("test", &path, &|_| {}).unwrap();
        let taken = m.paths.servers_dir.join("copie");
        fs::create_dir(&taken).unwrap();
        let broken = m.paths.servers_dir.join("copie-2");
        symlink(root.path().join("elsewhere"), &broken).unwrap();
        let import = || m.import_server_archive(&path, "Copie", &|_| {}).unwrap();
        let (a, b) = std::thread::scope(|scope| {
            let first = scope.spawn(import);
            let second = import();
            (first.join().unwrap(), second)
        });
        assert_ne!(a.dir, b.dir);
        assert_ne!(a.name, b.name);
        assert_ne!(a.port, b.port);
        assert_eq!(fs::read_dir(&taken).unwrap().count(), 0);
        assert!(broken.is_symlink());
        assert_eq!(registry::load_config(&a.dir).unwrap().name, a.name);
        assert_eq!(registry::load_config(&b.dir).unwrap().name, b.name);
    }

    #[test]
    fn failures_leave_no_partial_or_replaced_server() {
        let (root, m, dir) = test_server();
        let path = root.path().join("incoming.zip");
        let config = fs::read_to_string(dir.join("mcsm.toml")).unwrap();
        let mut foreign = registry::load_config(&dir).unwrap();
        foreign.launch = Launch::Jar {
            jar: "../test/server.jar".into(),
        };
        let unsafe_launch = toml::to_string(&foreign).unwrap();
        for files in [
            vec![("mcsm.toml", config.as_str())],
            vec![("mcsm.toml", &unsafe_launch), ("server.jar", "test")],
            vec![
                ("mcsm.toml", &config),
                ("server.jar", "test"),
                ("../test/server.jar", "x"),
            ],
            vec![("mcsm.toml", "invalid"), ("server.jar", "test")],
        ] {
            archive(&path, &files);
            assert!(m.import_server_archive(&path, "test", &|_| {}).is_err());
            assert_eq!(fs::read_dir(&m.paths.servers_dir).unwrap().count(), 1);
            assert_eq!(fs::read(dir.join("server.jar")).unwrap(), b"");
        }
    }

    #[test]
    fn export_freezes_stopped_server_and_releases_it_after_failure() {
        let (root, m, dir) = test_server();
        let path = root.path().join("export.zip");
        let (id, _) = m.entry("test").unwrap();
        let rt = m.runtime(&id);
        lock(&rt).state = RunState::Running;
        assert!(m.export_server("test", &path, &|_| {}).is_err());
        assert!(!path.exists());
        lock(&rt).state = RunState::Stopped;
        symlink(root.path(), dir.join("world")).unwrap();
        assert!(m.export_server("test", &path, &|_| {}).is_err());
        assert!(!path.exists());
        assert!(!m.backup_running(&id));
        fs::remove_file(dir.join("world")).unwrap();
        let checked = std::cell::Cell::new(false);
        m.export_server("test", &path, &|_| {
            assert!(m.backup_running(&id));
            assert!(m.delete("test", true).is_err());
            assert!(m.write_file("test", "notes.txt", "x").is_err());
            checked.set(true);
        })
        .unwrap();
        assert!(checked.get());
        assert!(!m.backup_running(&id));
        m.write_file("test", "notes.txt", "x").unwrap();
        let saved = fs::read(&path).unwrap();
        assert!(m.export_server("test", &path, &|_| {}).is_err());
        assert_eq!(fs::read(&path).unwrap(), saved);
    }
}
