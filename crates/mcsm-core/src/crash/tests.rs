use super::*;
use std::io::Write as _;

fn m(file: &str, ids: &[&str], loaders: &[Loader]) -> ModFile {
    ModFile {
        file: file.into(),
        enabled: true,
        ids: ids.iter().map(|s| (*s).to_owned()).collect(),
        name: None,
        loaders: loaders.to_vec(),
        can_rollback: false,
    }
}

fn run(flavor: FlavorKind, report: Option<&str>, console: &str, mods: &[ModFile]) -> Diagnosis {
    analyse(&Input {
        flavor,
        report,
        console,
        mods,
    })
}

fn keys(d: &Diagnosis) -> Vec<&str> {
    d.causes.iter().map(|c| c.key.as_str()).collect()
}

#[test]
fn a_newer_class_file_asks_for_the_matching_java() {
    let console = "Exception in thread \"main\" java.lang.UnsupportedClassVersionError: net/minecraft/bundler/Main has been compiled by a more recent version of the Java Runtime (class file version 65.0), this version of the Java Runtime only recognizes class file versions up to 61.0";
    let d = run(FlavorKind::Vanilla, None, console, &[]);
    assert_eq!(keys(&d), ["java:21"]);
    assert_eq!(d.causes[0].fixes, [Fix::InstallJava { major: 21 }]);
}

#[test]
fn memory_port_eula_and_watchdog_are_recognised() {
    for (console, key, fix) in [
        (
            "java.lang.OutOfMemoryError: Java heap space",
            "memory",
            Fix::Memory,
        ),
        (
            "Error occurred during initialization of VM\nCould not reserve enough space for object heap",
            "memory-host",
            Fix::Memory,
        ),
        (
            "[Server thread/WARN]: **** FAILED TO BIND TO PORT!",
            "port",
            Fix::Port,
        ),
        (
            "[main/INFO]: You need to agree to the EULA in order to run the server. Go to eula.txt for more info.",
            "eula",
            Fix::AcceptEula,
        ),
        (
            "[Server Watchdog/ERROR]: A single server tick took 60.00 seconds (should be max 0.05)",
            "watchdog",
            Fix::LagDiagnosis,
        ),
        (
            "[Server thread/ERROR]: Failed to load level",
            "world",
            Fix::RestoreBackup,
        ),
    ] {
        let d = run(FlavorKind::Paper, None, console, &[]);
        assert_eq!(keys(&d), [key], "{console}");
        assert_eq!(d.causes[0].fixes, [fix], "{console}");
    }
}

#[test]
fn fabric_missing_dependencies_and_wrong_game_versions_name_the_files() {
    let console = "\
[main/ERROR]: Incompatible mods found!
More details:
\t - Mod 'Iceberg' (iceberg) 1.3.3 requires any version of fabric-api, which is missing!
\t - Mod 'Sodium' (sodium) 0.5.8+mc1.20.4 requires version 1.20.4 of 'Minecraft' (minecraft), but only the wrong version is present: 1.21.1!";
    let mods = [
        m("iceberg-1.3.3.jar", &["iceberg"], &[Loader::Fabric]),
        m("sodium-0.5.8.jar", &["sodium"], &[Loader::Fabric]),
    ];
    let d = run(FlavorKind::Fabric, None, console, &mods);
    assert_eq!(keys(&d), ["dependency:iceberg:fabric-api", "game:sodium"]);
    assert_eq!(
        d.causes[0].fixes,
        [
            Fix::SearchDependency {
                query: "fabric-api".into()
            },
            Fix::DisableMod {
                file: "iceberg-1.3.3.jar".into()
            }
        ]
    );
    assert_eq!(d.causes[1].files, ["sodium-0.5.8.jar"]);
}

#[test]
fn forge_and_neoforge_missing_dependencies_are_read() {
    let report = "\
-- Mod loading issue --
Missing or unsupported mandatory dependencies:
\tMod ID: 'architectury', Requested by: 'rei', Expected range: '[13.0.6,)', Actual version: '[MISSING]'
\tMod ID: 'cloth_config', Requested by: 'rei', Expected range: '[15,)', Actual version: '11.1.106'";
    let mods = [m("rei.jar", &["rei"], &[Loader::NeoForge])];
    let d = run(FlavorKind::NeoForge, Some(report), "", &mods);
    assert_eq!(
        keys(&d),
        ["dependency:rei:architectury", "dependency:rei:cloth_config"]
    );
    assert!(d.causes[0].detail.contains("architectury"));
    assert!(d.causes[1].detail.contains("version"));
}

#[test]
fn a_failing_mixin_points_at_its_mod_and_offers_rollback_after_an_update() {
    let console = "Caused by: org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [sodium.mixins.json:core.MinecraftMixin] from mod sodium failed injection check";
    let mut sodium = m("sodium.jar", &["sodium"], &[Loader::Fabric]);
    sodium.can_rollback = true;
    let d = run(FlavorKind::Fabric, None, console, &[sodium]);
    assert_eq!(keys(&d), ["mod:sodium"]);
    assert_eq!(
        d.causes[0].fixes,
        [
            Fix::RollbackMod {
                file: "sodium.jar".into()
            },
            Fix::DisableMod {
                file: "sodium.jar".into()
            }
        ]
    );
}

#[test]
fn a_forge_report_names_the_mod_file_without_the_host_path() {
    let report = "\
-- MOD create --
Details:
\tMod File: /home/someone/.local/share/mcsm/servers/s/mods/create-0.5.1.jar
\tFailure message: Create (create) encountered an error during the common_setup event phase";
    let mods = [m("create-0.5.1.jar", &["create"], &[Loader::Forge])];
    let d = run(FlavorKind::Forge, Some(report), "", &mods);
    assert_eq!(keys(&d), ["mod:create"]);
    assert_eq!(d.causes[0].files, ["create-0.5.1.jar"]);
    let text = serde_json::to_string(&d).unwrap();
    assert!(!text.contains("/home/someone"), "{text}");
    assert!(d.causes[0].detail.contains("common_setup"));
}

#[test]
fn duplicates_and_mods_for_another_loader_are_found_from_metadata() {
    let mods = [
        m("jei-1.jar", &["jei"], &[Loader::Forge]),
        m("jei-2.jar", &["jei"], &[Loader::Forge]),
        m("sodium.jar", &["sodium"], &[Loader::Fabric]),
        m("unknown.jar", &[], &[]),
    ];
    let d = run(FlavorKind::Forge, None, "", &mods);
    assert_eq!(keys(&d), ["duplicate:jei", "loader:sodium.jar"]);
    assert_eq!(d.causes[0].files, ["jei-1.jar", "jei-2.jar"]);
    // Fabric ignore les mods Forge : rien à signaler.
    let fabric = run(
        FlavorKind::Fabric,
        None,
        "",
        &[m("jei-1.jar", &["jei"], &[Loader::Forge])],
    );
    assert_eq!(fabric.causes, []);
}

#[test]
fn an_unknown_crash_quotes_its_error_with_paths_masked() {
    let report = "\
Description: Exception in server tick loop

java.lang.NullPointerException: Cannot read field \"x\" because \"/home/someone/secret/world\" is null";
    let d = run(FlavorKind::Vanilla, Some(report), "", &[]);
    assert_eq!(d.causes, []);
    let summary = d.summary.clone().unwrap();
    assert!(
        summary.starts_with("Exception in server tick loop"),
        "{summary}"
    );
    assert!(!summary.contains("/home/someone"), "{summary}");
    assert_eq!(d.signature(), Some(summary));
    assert!(d.headline().contains("NullPointerException"));
}

#[test]
fn nothing_to_read_gives_no_cause_and_no_summary() {
    let d = run(
        FlavorKind::Vanilla,
        None,
        "[Server thread/INFO]: Done (1.2s)!",
        &[],
    );
    assert_eq!(d, Diagnosis::default());
    assert_eq!(d.signature(), None);
}

#[test]
fn paths_are_masked_but_ordinary_words_are_kept() {
    assert_eq!(
        mask_paths("at /home/a/b/mods/x.jar (C:\\Users\\a\\x.jar) and/or 1/2"),
        "at …/x.jar (…/x.jar) and/or 1/2"
    );
}

fn jar(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> std::path::PathBuf {
    let path = dir.join(name);
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for (entry, data) in files {
        zip.start_file(*entry, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    path
}

#[test]
fn mod_metadata_is_read_for_every_loader() {
    let dir = tempfile::tempdir().unwrap();
    let fabric = jar(
        dir.path(),
        "a.jar",
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"Sodium","name":"Sodium"}"#,
        )],
    );
    let quilt = jar(
        dir.path(),
        "q.jar",
        &[("quilt.mod.json", br#"{"quilt_loader":{"id":"qsl"}}"#)],
    );
    let neo = jar(
        dir.path(),
        "b.jar",
        &[(
            "META-INF/neoforge.mods.toml",
            b"modLoader=\"javafml\"\n[[mods]]\nmodId=\"create\"\ndisplayName=\"Create\"\n",
        )],
    );
    let plugin = jar(
        dir.path(),
        "c.jar",
        &[("plugin.yml", b"name: EssentialsX\nversion: 2\n")],
    );
    let read = |p: &Path| read_mod(p, "x.jar", true, false);
    let a = read(&fabric);
    assert_eq!(
        (a.ids, a.loaders, a.name),
        (
            vec!["sodium".to_owned()],
            vec![Loader::Fabric],
            Some("Sodium".into())
        )
    );
    assert_eq!(read(&quilt).ids, ["qsl"]);
    let b = read(&neo);
    assert_eq!(
        (b.ids, b.loaders),
        (vec!["create".to_owned()], vec![Loader::NeoForge])
    );
    let c = read(&plugin);
    assert_eq!(
        (c.ids, c.loaders),
        (vec!["essentialsx".to_owned()], vec![Loader::Bukkit])
    );
}

#[test]
fn broken_or_oversized_jars_are_ignored_without_failing() {
    let dir = tempfile::tempdir().unwrap();
    let not_zip = dir.path().join("bad.jar");
    std::fs::write(&not_zip, b"pas un zip").unwrap();
    assert_eq!(
        read_mod(&not_zip, "bad.jar", true, false).ids,
        Vec::<String>::new()
    );
    let huge = vec![b' '; usize::try_from(META_MAX).unwrap() + 10];
    let big = jar(dir.path(), "big.jar", &[("fabric.mod.json", &huge)]);
    let read = read_mod(&big, "big.jar", true, false);
    assert_eq!((read.ids, read.loaders), (Vec::new(), Vec::new()));
    let garbage = jar(dir.path(), "g.jar", &[("fabric.mod.json", b"{ not json")]);
    assert_eq!(
        read_mod(&garbage, "g.jar", true, false).loaders,
        [Loader::Fabric]
    );
    let absent = read_mod(&dir.path().join("absent.jar"), "absent.jar", true, false);
    assert_eq!(absent.ids, Vec::<String>::new());
}

#[test]
fn paths_written_as_java_urls_are_masked_but_web_links_kept() {
    let line = "Caused by: java.lang.RuntimeException: failed to load union:/home/someone/srv/mods/a.jar%23180!/ \
                from jar:file:/home/someone/srv/libs/b.jar!/x and file:///home/someone/srv/c.toml, see https://aka.ms/MinecraftEULA";
    let masked = mask_paths(line);
    assert!(!masked.contains("someone"), "{masked}");
    assert!(masked.contains("a.jar"), "{masked}");
    assert!(masked.contains("https://aka.ms/MinecraftEULA"), "{masked}");
    let d = run(FlavorKind::Forge, None, line, &[]);
    assert!(!d.summary.unwrap().contains("someone"));
}

#[test]
fn an_ordinary_mixin_warning_never_accuses_a_mod() {
    let console = "[12:00:00] [main/WARN]: @Mixin target net.irisshaders.iris.Iris was not found compat.mixins.json:IrisMixin from mod lithium\njava.lang.OutOfMemoryError: Java heap space";
    let lithium = m("lithium.jar", &["lithium"], &[Loader::Fabric]);
    let d = run(FlavorKind::Fabric, None, console, &[lithium]);
    assert_eq!(keys(&d), ["memory"]);
}

#[test]
fn several_refused_mods_ask_for_the_newest_java() {
    let line = |v: u32| {
        format!(
            "java.lang.UnsupportedClassVersionError: a/B has been compiled by a more recent version of the Java Runtime (class file version {v}.0), this version of the Java Runtime only recognizes class file versions up to 52.0"
        )
    };
    let console = [line(61), line(65), line(61)].join("\n");
    assert_eq!(
        keys(&run(FlavorKind::Fabric, None, &console, &[])),
        ["java:21"]
    );
}
