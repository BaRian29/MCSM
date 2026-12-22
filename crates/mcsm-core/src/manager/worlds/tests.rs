use super::*;
use crate::manager::tests::test_server;
use crate::nbt::tests::level_dat;
use base64::Engine as _;
use std::io::Read as _;

fn write(dir: &Path, name: &str, value: &[u8]) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value).unwrap();
}

fn world(dir: &Path, name: &str, version: &str) {
    write(
        dir,
        &format!("{name}/level.dat"),
        &level_dat(name, version, 3955, 7),
    );
    write(dir, &format!("{name}/region/r.0.0.mca"), b"region");
}

/// Serveur de test en 1.21.1 avec un monde actif `world` et ses dimensions Paper.
fn server() -> (tempfile::TempDir, std::sync::Arc<Manager>, PathBuf) {
    let (root, m, dir) = test_server();
    let config = dir.join(crate::registry::CONFIG_FILE);
    let text = fs::read_to_string(&config).unwrap();
    let text: String = text
        .lines()
        .map(|l| {
            if l.starts_with("mc_version") {
                "mc_version = \"1.21.1\"".to_owned()
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&config, text).unwrap();
    m.rescan();
    write(&dir, "server.properties", b"motd=salut\n");
    world(&dir, "world", "1.21.1");
    world(&dir, "world_nether", "1.21.1");
    write(&dir, "world_nether/DIM-1/region/r.0.0.mca", b"nether");
    write(&dir, "mods/a.jar", b"mod");
    (root, m, dir)
}

fn zip_of(path: &Path, files: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

fn props(dir: &Path) -> String {
    fs::read_to_string(dir.join("server.properties")).unwrap()
}

#[test]
fn worlds_are_listed_with_their_version_and_paper_dimensions_folded_in() {
    let (_root, m, dir) = server();
    world(&dir, "creatif", "1.20.4");
    let worlds = m.list_worlds("test").unwrap();
    let names: Vec<&str> = worlds.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["world", "creatif"]);
    assert!(worlds[0].active && !worlds[1].active);
    assert_eq!(worlds[1].version.as_deref(), Some("1.20.4"));
    assert_eq!(worlds[0].seed, Some(7));
    assert!(
        worlds[0].size_bytes > worlds[1].size_bytes,
        "dimensions comptées"
    );
}

#[test]
fn a_new_world_is_prepared_and_the_old_one_kept() {
    let (_root, m, dir) = server();
    let spec = NewWorld {
        name: "Aventure".into(),
        seed: Some("1234".into()),
        level_type: Some(LevelType::Flat),
        structures: Some(false),
    };
    m.create_world("test", &spec).unwrap();
    let text = props(&dir);
    for line in [
        "level-name=Aventure",
        "level-seed=1234",
        "level-type=minecraft:flat",
        "generate-structures=false",
        "motd=salut",
    ] {
        assert!(text.contains(line), "{line} absent de {text}");
    }
    assert!(dir.join("world/level.dat").exists());
    for bad in ["world", "../x", ".cache", "a/b", "", "mods"] {
        let spec = NewWorld {
            name: bad.into(),
            ..NewWorld::default()
        };
        assert!(m.create_world("test", &spec).is_err(), "{bad:?}");
    }
}

#[test]
fn switching_needs_an_existing_world() {
    let (_root, m, dir) = server();
    world(&dir, "creatif", "1.21.1");
    m.switch_world("test", "creatif").unwrap();
    assert!(props(&dir).contains("level-name=creatif"));
    assert!(m.switch_world("test", "mods").is_err());
    assert!(m.switch_world("test", "absent").is_err());
    assert_eq!(m.list_worlds("test").unwrap()[0].name, "creatif");
}

#[test]
fn deleting_backs_up_first_and_never_touches_the_active_world() {
    let (root, m, dir) = server();
    assert!(m.delete_world("test", "world", &|_| {}).is_err());
    world(&dir, "vieux", "1.21.1");
    world(&dir, "vieux_nether", "1.21.1");
    let outside = root.path().join("ailleurs");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("garder"), b"x").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("vieux_the_end")).unwrap();
    let backup = m.delete_world("test", "vieux", &|_| {}).unwrap();
    assert!(backup.exists());
    assert_eq!(m.backups("test").unwrap().len(), 1);
    for gone in ["vieux", "vieux_nether", "vieux_the_end"] {
        assert!(dir.join(gone).symlink_metadata().is_err(), "{gone}");
    }
    assert!(
        outside.join("garder").exists(),
        "la cible d'un lien reste intacte"
    );
    assert!(dir.join("world/level.dat").exists());
}

#[test]
fn a_zip_imports_with_or_without_a_root_folder_and_names_never_collide() {
    let (root, m, dir) = server();
    let dat = level_dat("Ma survie", "1.21", 3955, 1);
    let nested = root.path().join("nested.zip");
    zip_of(
        &nested,
        &[
            ("Ma survie/level.dat", &dat),
            ("Ma survie/region/r.0.0.mca", b"r"),
            ("Ma survie/session.lock", b""),
            ("autre/lisezmoi.txt", b"x"),
        ],
    );
    let first = m.import_world_file("test", &nested, None, &|_| {}).unwrap();
    assert_eq!(first.name, "Ma survie");
    assert!(dir.join("Ma survie/region/r.0.0.mca").exists());
    assert!(!dir.join("Ma survie/session.lock").exists());
    assert!(!dir.join("autre").exists());
    let flat = root.path().join("flat.zip");
    zip_of(&flat, &[("level.dat", &dat), ("region/r.0.0.mca", b"r")]);
    let second = m.import_world_file("test", &flat, None, &|_| {}).unwrap();
    assert_eq!(second.name, "Ma survie (2)");
    let named = m
        .import_world_file("test", &flat, Some("Copie"), &|_| {})
        .unwrap();
    assert_eq!(named.name, "Copie");
    assert!(
        !props(&dir).contains("level-name=Ma survie"),
        "l'import ne change pas de monde"
    );
    // Aucun reste du dossier de préparation.
    assert!(
        fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with(".monde-"))
    );
}

#[test]
fn broken_newer_or_trapped_imports_are_refused() {
    let (root, m, dir) = server();
    let no_world = root.path().join("vide.zip");
    zip_of(&no_world, &[("lisezmoi.txt", b"x")]);
    assert!(
        m.import_world_file("test", &no_world, None, &|_| {})
            .is_err()
    );
    let newer = root.path().join("recent.zip");
    zip_of(&newer, &[("level.dat", &level_dat("x", "1.21.4", 4189, 1))]);
    let err = m
        .import_world_file("test", &newer, None, &|_| {})
        .unwrap_err();
    assert!(err.to_string().contains("1.21.4"), "{err}");
    let trapped = root.path().join("piege.zip");
    zip_of(
        &trapped,
        &[
            ("level.dat", &level_dat("x", "1.21", 1, 1)),
            ("../../evil.txt", b"x"),
        ],
    );
    let _ = m.import_world_file("test", &trapped, None, &|_| {});
    assert!(!root.path().join("evil.txt").exists());
    assert!(!dir.parent().unwrap().join("evil.txt").exists());
    let not_zip = root.path().join("faux.zip");
    fs::write(&not_zip, b"pas un zip").unwrap();
    assert!(
        m.import_world_file("test", &not_zip, None, &|_| {})
            .is_err()
    );
}

#[test]
fn a_singleplayer_folder_is_copied_but_a_symlink_stops_it() {
    let (root, m, dir) = server();
    let saves = root.path().join("saves/Solo");
    world(saves.parent().unwrap(), "Solo", "1.20.1");
    write(&saves, "DIM-1/region/r.0.0.mca", b"nether");
    let info = m.import_world_file("test", &saves, None, &|_| {}).unwrap();
    assert_eq!(info.name, "Solo");
    assert!(dir.join("Solo/DIM-1/region/r.0.0.mca").exists());
    std::os::unix::fs::symlink(root.path(), saves.join("lien")).unwrap();
    assert!(
        m.import_world_file("test", &saves, Some("Solo2"), &|_| {})
            .is_err()
    );
    assert!(!dir.join("Solo2").exists());
}

#[test]
fn an_export_opens_as_a_singleplayer_world_with_its_dimensions() {
    let (_root, m, _dir) = server();
    let manifest = m.export_world("test", "world", &|_| {}).unwrap();
    let mut bytes = Vec::new();
    while u64::try_from(bytes.len()).unwrap() < manifest.size {
        let offset = u64::try_from(bytes.len()).unwrap();
        let chunk = m
            .read_world_export("test", &manifest.sha256, offset)
            .unwrap();
        bytes.extend(
            base64::engine::general_purpose::STANDARD
                .decode(chunk)
                .unwrap(),
        );
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut nether = String::new();
    zip.by_name("world/DIM-1/region/r.0.0.mca")
        .unwrap()
        .read_to_string(&mut nether)
        .unwrap();
    assert_eq!(nether, "nether");
    assert!(zip.by_name("world/level.dat").is_ok());
    m.release_world_export("test", &manifest.sha256).unwrap();
    assert!(m.read_world_export("test", &manifest.sha256, 0).is_err());
}

#[test]
fn an_upload_resumes_refuses_disorder_and_imports_once_complete() {
    let (_root, m, dir) = server();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("level.dat", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&level_dat("Envoyé", "1.21.1", 1, 1)).unwrap();
    let data = zip.finish().unwrap().into_inner();
    let b64 = |part: &[u8]| base64::engine::general_purpose::STANDARD.encode(part);
    let (head, tail) = data.split_at(data.len() / 2);
    let size = u64::try_from(data.len()).unwrap();
    let id = m.upload_begin(size).unwrap();
    assert!(
        m.import_world_upload("test", &id, None, &|_| {}).is_err(),
        "incomplet"
    );
    let half = u64::try_from(head.len()).unwrap();
    assert!(
        m.upload_chunk(&id, half, &b64(tail)).is_err(),
        "hors d'ordre"
    );
    assert_eq!(m.upload_chunk(&id, 0, &b64(head)).unwrap().received, half);
    // Reprise après une coupure : le même morceau renvoyé ne change rien.
    assert_eq!(m.upload_chunk(&id, 0, &b64(head)).unwrap().received, half);
    assert!(
        m.upload_chunk(&id, half, &b64(data.as_slice())).is_err(),
        "trop de données"
    );
    assert_eq!(
        m.upload_chunk(&id, half, &b64(tail)).unwrap().received,
        size
    );
    let info = m.import_world_upload("test", &id, None, &|_| {}).unwrap();
    assert_eq!(info.name, "Envoyé");
    assert!(dir.join("Envoyé/level.dat").exists());
    assert!(
        m.upload_chunk(&id, 0, &b64(head)).is_err(),
        "envoi effacé après l'import"
    );
    for bad in ["../x", "", "ZZ", &"a".repeat(33)] {
        assert!(m.upload_chunk(bad, 0, &b64(head)).is_err(), "{bad:?}");
    }
    assert!(m.upload_begin(0).is_err());
    assert!(m.upload_begin(u64::MAX).is_err());
}

#[test]
fn versions_names_and_level_types_are_read_safely() {
    assert!(version_parts("24w14a").is_none());
    assert!(newer_than(Some("1.21.4"), "1.21.1"));
    assert!(!newer_than(Some("1.21"), "1.21.1"));
    assert!(!newer_than(Some("24w14a"), "1.21.1"));
    assert_eq!(LevelType::Flat.property("1.18.2"), "flat");
    assert_eq!(
        LevelType::LargeBiomes.property("26.3"),
        "minecraft:large_biomes"
    );
    assert_eq!(name_from("a/b:c"), "a_b_c");
    assert_eq!(name_from("  .  "), tr!("monde importé", "imported world"));
}

/// Faux serveur qui répète chaque commande reçue (`reçu: …`).
fn echoing_java(m: &Manager, dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let java = dir.join("fake-java.sh");
    fs::write(
        &java,
        "#!/bin/sh\necho 'Done (0.1s)! For help, type \"help\"'\nwhile read l; do echo \"reçu: $l\"; [ \"$l\" = stop ] && exit 0; done\n",
    )
    .unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    write(dir, "eula.txt", b"eula=true\n");
    write(dir, "server.properties", b"server-port=25994\n");
    let config = m.detail("test").unwrap().config;
    m.update_settings(
        "test",
        crate::manager::Settings {
            memory: config.memory,
            java_path: Some(java),
            jvm_args: Vec::new(),
            auto_restart: false,
        },
    )
    .unwrap();
}

fn received(m: &Manager) -> Vec<String> {
    m.logs("test", 0, 500)
        .unwrap()
        .into_iter()
        .filter_map(|l| l.text.strip_prefix("reçu: ").map(str::to_owned))
        .collect()
}

#[test]
fn exporting_the_active_world_of_a_running_server_writes_it_to_disk_first() {
    let (_root, m, dir) = server();
    echoing_java(&m, &dir);
    m.start("test").unwrap();
    m.wait_ready("test", std::time::Duration::from_secs(10))
        .unwrap();
    m.export_world("test", "world", &|_| {}).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while received(&m).len() < 3 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(received(&m), ["save-off", "save-all flush", "save-on"]);
    m.kill("test").unwrap();
}

#[test]
fn deleting_a_world_while_the_server_runs_is_refused_before_any_backup() {
    let (_root, m, dir) = server();
    world(&dir, "vieux", "1.21.1");
    echoing_java(&m, &dir);
    m.start("test").unwrap();
    m.wait_ready("test", std::time::Duration::from_secs(10))
        .unwrap();
    assert!(m.delete_world("test", "vieux", &|_| {}).is_err());
    assert_eq!(
        m.backups("test").unwrap().len(),
        0,
        "sauvegarde faite pour rien"
    );
    assert!(dir.join("vieux/level.dat").exists());
    m.kill("test").unwrap();
}

#[test]
fn space_promised_to_open_uploads_counts_against_the_next_one() {
    let (_root, m, _dir) = server();
    let gib = 1024 * 1024 * 1024;
    let free = crate::metrics::disk_free(&m.paths.data_dir).unwrap();
    if free < 8 * gib {
        return; // Disque de test trop petit pour le scénario.
    }
    // Le premier envoi laisse 1 Gio de marge, le second en demande 2 : ensemble, ils
    // passeraient sous les 2 Gio libres exigés.
    let first = free - crate::manager::MIN_FREE_FOR_BACKUP - gib;
    m.upload_begin(first).unwrap();
    assert!(
        m.upload_begin(2 * gib).is_err(),
        "place déjà promise au premier envoi"
    );
}

#[test]
fn a_seed_ending_with_a_backslash_does_not_swallow_the_next_setting() {
    let (_root, m, dir) = server();
    let spec = NewWorld {
        name: "Aventure".into(),
        seed: Some("graine\\".into()),
        level_type: Some(LevelType::Flat),
        structures: Some(false),
    };
    m.create_world("test", &spec).unwrap();
    let props = crate::properties::Properties::parse(&props(&dir));
    assert_eq!(props.get("level-seed"), Some("graine\\"));
    assert_eq!(props.get("level-type"), Some("minecraft:flat"));
    assert_eq!(props.get("generate-structures"), Some("false"));
}

#[test]
fn a_paper_dimension_folder_is_never_used_deleted_or_exported_as_a_world() {
    let (_root, m, dir) = server();
    assert!(m.switch_world("test", "world_nether").is_err());
    assert!(m.delete_world("test", "world_nether", &|_| {}).is_err());
    assert!(m.export_world("test", "world_nether", &|_| {}).is_err());
    assert!(dir.join("world_nether/DIM-1/region/r.0.0.mca").exists());
    assert!(props(&dir).contains("motd=salut") && !props(&dir).contains("level-name"));
    assert_eq!(m.backups("test").unwrap().len(), 0);
}

#[test]
fn the_same_chunk_sent_twice_at_once_is_written_only_once() {
    let (_root, m, _dir) = server();
    let chunk = vec![7u8; 1024 * 1024];
    let b64 = base64::engine::general_purpose::STANDARD.encode(&chunk);
    for _ in 0..20 {
        let size = u64::try_from(chunk.len()).unwrap() * 2;
        let id = m.upload_begin(size).unwrap();
        let start = std::sync::Arc::new(std::sync::Barrier::new(4));
        let senders: Vec<_> = (0..4)
            .map(|_| {
                let (m, id, b64, start) = (
                    std::sync::Arc::clone(&m),
                    id.clone(),
                    b64.clone(),
                    std::sync::Arc::clone(&start),
                );
                std::thread::spawn(move || {
                    start.wait();
                    let _ = m.upload_chunk(&id, 0, &b64);
                })
            })
            .collect();
        for s in senders {
            s.join().unwrap();
        }
        let part = m.paths.data_dir.join("uploads").join(format!("{id}.part"));
        let len = fs::metadata(&part).unwrap().len();
        assert_eq!(
            len,
            u64::try_from(chunk.len()).unwrap(),
            "morceau écrit plusieurs fois"
        );
        m.forget_upload(&id);
    }
}

#[test]
fn a_world_never_takes_a_name_that_backups_or_copies_skip() {
    let (root, m, dir) = server();
    for name in ["logs", "cache", "libraries", "versions", "crash-reports"] {
        assert!(!dir.join(name).exists());
        let spec = NewWorld {
            name: name.into(),
            ..NewWorld::default()
        };
        assert!(m.create_world("test", &spec).is_err(), "{name}");
    }
    let flat = root.path().join("flat.zip");
    zip_of(&flat, &[("level.dat", &level_dat("x", "1.21", 1, 1))]);
    assert!(
        m.import_world_file("test", &flat, Some("cache"), &|_| {})
            .is_err()
    );
    // Nom tiré du monde solo : un autre nom est choisi.
    let named_logs = root.path().join("logs.zip");
    zip_of(
        &named_logs,
        &[("level.dat", &level_dat("logs", "1.21", 1, 1))],
    );
    let info = m
        .import_world_file("test", &named_logs, None, &|_| {})
        .unwrap();
    assert_ne!(info.name, "logs");
    assert!(!props(&dir).contains("level-name=logs"));
}

#[test]
fn an_export_never_follows_a_dimension_link_out_of_the_server() {
    let (root, m, dir) = server();
    let outside = root.path().join("ailleurs");
    write(&outside, "DIM-1/region/secret.mca", b"hors du serveur");
    fs::remove_dir_all(dir.join("world_nether")).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("world_nether")).unwrap();
    let exported = m.export_world("test", "world", &|_| {});
    if let Ok(manifest) = exported {
        let mut bytes = Vec::new();
        while u64::try_from(bytes.len()).unwrap() < manifest.size {
            let offset = u64::try_from(bytes.len()).unwrap();
            let chunk = m
                .read_world_export("test", &manifest.sha256, offset)
                .unwrap();
            bytes.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(chunk)
                    .unwrap(),
            );
        }
        let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let names: Vec<String> = zip
            .file_names()
            .filter_map(Result::ok)
            .map(std::borrow::Cow::into_owned)
            .collect();
        assert!(
            names.iter().all(|n| !n.contains("secret")),
            "fichier hors du serveur exporté : {names:?}"
        );
    }
}

#[test]
fn a_world_is_not_exported_during_a_backup() {
    let (_root, m, _dir) = server();
    let id = crate::model::ServerId::from("test");
    crate::manager::lock(&m.backups_running).insert(id.clone());
    // Avant : l'export renvoyait `save-on` au milieu de la sauvegarde.
    assert!(m.export_world("test", "world", &|_| {}).is_err());
    crate::manager::lock(&m.backups_running).remove(&id);
    m.export_world("test", "world", &|_| {}).unwrap();
}

#[test]
fn a_world_is_not_imported_during_a_restore() {
    let (root, m, dir) = server();
    let zip = root.path().join("monde.zip");
    zip_of(&zip, &[("level.dat", &level_dat("m", "1.21.1", 3955, 7))]);
    let id = crate::model::ServerId::from("test");
    crate::manager::lock(&m.restoring).insert(id.clone());
    assert!(
        m.import_world_file("test", &zip, Some("neuf"), &|_| {})
            .is_err()
    );
    assert!(!dir.join("neuf").exists());
    crate::manager::lock(&m.restoring).remove(&id);
    m.import_world_file("test", &zip, Some("neuf"), &|_| {})
        .unwrap();
}

#[test]
fn a_received_world_survives_a_refused_import() {
    let (root, m, dir) = server();
    let zip = root.path().join("monde.zip");
    zip_of(&zip, &[("level.dat", &level_dat("m", "1.21.1", 3955, 7))]);
    let bytes = fs::read(&zip).unwrap();
    let id = m.upload_begin(u64::try_from(bytes.len()).unwrap()).unwrap();
    m.upload_chunk(
        &id,
        0,
        &base64::engine::general_purpose::STANDARD.encode(&bytes),
    )
    .unwrap();
    assert!(
        m.import_world_upload("test", &id, Some("../x"), &|_| {})
            .is_err()
    );
    m.import_world_upload("test", &id, Some("neuf"), &|_| {})
        .unwrap();
    assert!(dir.join("neuf/level.dat").is_file());
    assert!(m.finished_upload(&id).is_err(), "envoi importé : effacé");
}

/// Un zip de serveur Paper contient un `level.dat` par dimension : importer celui du Nether
/// (premier dans l'archive) perdait le monde principal sans rien dire.
#[test]
fn a_paper_world_is_imported_with_its_dimensions() {
    let (root, m, dir) = server();
    let level = level_dat("world", "1.21.1", 3955, 7);
    let files: [(&str, &[u8]); 8] = [
        ("srv/world_nether/level.dat", &level),
        ("srv/world_nether/DIM-1/region/r.0.0.mca", b"nether"),
        ("srv/world_the_end/level.dat", &level),
        ("srv/world_the_end/DIM1/region/r.0.0.mca", b"end"),
        ("srv/world/DIM1/region/r.0.0.mca", b"vieux"),
        ("srv/world/level.dat", &level),
        ("srv/world/region/r.0.0.mca", b"monde"),
        ("srv/plugins/x.jar", b"x"),
    ];
    let zip = root.path().join("paper.zip");
    zip_of(&zip, &files);
    let folder = root.path().join("dossier");
    for (name, data) in files {
        write(&folder, name, data);
    }
    for (name, source) in [("zip", &zip), ("dossier", &folder.join("srv/world"))] {
        m.import_world_file("test", source, Some(name), &|_| {})
            .unwrap();
        let read = |rel: &str| fs::read_to_string(dir.join(name).join(rel)).unwrap_or_default();
        assert_eq!(read("region/r.0.0.mca"), "monde", "{name}");
        assert_eq!(read("DIM-1/region/r.0.0.mca"), "nether", "{name}");
        assert_eq!(read("DIM1/region/r.0.0.mca"), "end", "{name}");
        assert!(!dir.join(name).join("plugins").exists());
    }
}

#[test]
fn an_archive_with_several_worlds_is_refused() {
    let (root, m, dir) = server();
    let zip = root.path().join("deux.zip");
    let level = level_dat("w", "1.21.1", 3955, 7);
    zip_of(
        &zip,
        &[("survie/level.dat", &level), ("creatif/level.dat", &level)],
    );
    let refused = m
        .import_world_file("test", &zip, Some("neuf"), &|_| {})
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("survie") && refused.contains("creatif"),
        "{refused}"
    );
    assert!(!dir.join("neuf").exists());
}

/// Un serveur en marche crée puis renomme sans cesse des fichiers `.tmp`.
#[test]
fn a_file_vanishing_during_the_copy_does_not_stop_it() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (_root, m, dir) = server();
    let done = AtomicBool::new(false);
    let players = dir.join("world/playerdata");
    fs::create_dir_all(&players).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut i: u32 = 0;
            while !done.load(Ordering::Relaxed) {
                let tmp = players.join(format!("x-{i}.dat.tmp"));
                fs::write(&tmp, b"x").unwrap();
                fs::rename(&tmp, players.join("x.dat")).unwrap();
                i = i.wrapping_add(1);
            }
        });
        let results: Vec<_> = (0..15)
            .flat_map(|i| {
                [
                    m.export_world("test", "world", &|_| {}).map(drop),
                    m.duplicate("test", &format!("c{i}"), false, &|_| {})
                        .map(drop),
                ]
            })
            .collect();
        done.store(true, Ordering::Relaxed);
        for result in results {
            result.unwrap();
        }
    });
}

/// Minecraft 26.1 a sorti la graine de `level.dat`.
#[test]
fn the_seed_is_read_from_its_own_file_too() {
    use crate::nbt::{Tag, tests::write as write_nbt};
    let (_root, m, dir) = server();
    let gz = |root: &Tag| {
        let mut raw = vec![10];
        write_nbt(&mut raw, &Tag::String(String::new()));
        write_nbt(&mut raw, root);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        gz.finish().unwrap()
    };
    let compound = |name: &str, tag: Tag| Tag::Compound(vec![(name.into(), tag)]);
    let level = compound("Data", compound("LevelName", Tag::String("w".into())));
    write(&dir, "world/level.dat", &gz(&level));
    write(
        &dir,
        "world/data/minecraft/world_gen_settings.dat",
        &gz(&compound("data", compound("seed", Tag::Long(-42)))),
    );
    let worlds = m.list_worlds("test").unwrap();
    let world = worlds.iter().find(|w| w.name == "world").unwrap();
    assert_eq!(world.seed, Some(-42));
}

#[test]
fn a_numbered_world_name_stays_short_enough_to_be_used() {
    let long = "m".repeat(NAME_MAX);
    let second = numbered(&long, 2);
    assert_eq!(checked_name(&second).unwrap(), second);
    assert!(second.ends_with("m (2)"), "{second}");
    assert_eq!(numbered("monde", 1), "monde");
}

#[test]
fn a_new_world_never_takes_the_name_of_another_worlds_dimension() {
    let (_root, m, dir) = server();
    let spec = |name: &str| NewWorld {
        name: name.into(),
        ..NewWorld::default()
    };
    write(&dir, "base/level.dat", b"x");
    assert!(m.create_world("test", &spec("base_nether")).is_err());
    assert!(taken(&dir, "base_the_end"));
    assert!(!taken(&dir, "autre_nether"));
}

/// Un serveur passé de Vanilla à Paper garde les deux dimensions : l'export était refusé
/// (deux fois le même fichier dans l'archive).
#[test]
fn an_export_keeps_the_dimension_the_server_really_uses() {
    let (_root, m, dir) = server();
    write(&dir, "world/DIM-1/region/r.0.0.mca", b"dans le monde");
    let nether = |m: &Manager| {
        let manifest = m.export_world("test", "world", &|_| {}).unwrap();
        let data = m.read_world_export("test", &manifest.sha256, 0).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut text = String::new();
        zip.by_name("world/DIM-1/region/r.0.0.mca")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text
    };
    // Serveur à mods : Minecraft lit la dimension rangée dans le monde.
    assert_eq!(nether(&m), "dans le monde");
    // Serveur à plugins (Paper) : la dimension séparée.
    fs::rename(dir.join("mods"), dir.join("plugins")).unwrap();
    assert_eq!(nether(&m), "nether");
}

#[test]
fn a_world_folder_too_big_for_the_disk_is_refused_before_copying() {
    let (root, m, dir) = server();
    let saves = root.path().join("saves");
    world(&saves, "Solo", "1.21.1");
    let free = crate::metrics::disk_free(&dir).unwrap();
    // Fichier creux : il ne prend pas de place, mais sa copie en demanderait autant.
    let big = fs::File::create(saves.join("Solo/region/r.1.0.mca")).unwrap();
    if big.set_len(free.min(1 << 43)).is_err() || free > 1 << 43 {
        return; // Système de fichiers sans fichier creux de cette taille.
    }
    let steps = std::sync::Mutex::new(Vec::new());
    let result = m.import_world_file("test", &saves.join("Solo"), None, &|s| {
        steps.lock().unwrap().push(s.to_owned());
    });
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains(tr!("place insuffisante", "not enough space")),
        "{error}"
    );
}
