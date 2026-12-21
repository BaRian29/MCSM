use super::*;
use std::path::{Path, PathBuf};

/// Liste réelle publiée par Horizon le 2026-12-10 (signée par la clé de publication).
const LIST: &str = include_str!("releases.json");

#[test]
fn the_published_list_is_accepted_and_offers_the_newest_launcher() {
    let payload = verify_list(LIST).unwrap();
    let (tag, file, url) = payload.launcher().unwrap();
    assert_eq!(tag.tag, "launcher@0.2.109");
    assert_eq!(file.name, LAUNCHER_ASSET);
    assert_eq!(file.sha256.len(), 64);
    assert_eq!(
        url,
        "https://dl.playhorizon.dev/launcher@0.2.109/horizon-launcher-linux-x86_64.tar.gz"
    );
}

#[test]
fn a_tampered_list_or_signature_is_refused() {
    let mut list: serde_json::Value = serde_json::from_str(LIST).unwrap();
    let payload = list["payload"].as_str().unwrap().to_owned();
    let mut bytes = base64::engine::general_purpose::STANDARD
        .decode(&payload)
        .unwrap();
    // Une seule lettre changée dans le contenu signé.
    let at = bytes.iter().position(|b| *b == b'a').unwrap();
    bytes[at] = b'b';
    list["payload"] = base64::engine::general_purpose::STANDARD
        .encode(&bytes)
        .into();
    assert!(verify_list(&list.to_string()).is_err());
    let mut unsigned: serde_json::Value = serde_json::from_str(LIST).unwrap();
    unsigned["signatures"] = serde_json::json!([]);
    assert!(verify_list(&unsigned.to_string()).is_err());
    assert!(verify_list("{}").is_err());
}

#[test]
fn only_microsoft_sign_in_prompts_are_recognised() {
    let line =
        "To sign in, open https://www.microsoft.com/link in a browser and enter the code ABCD1234";
    assert_eq!(sign_in_prompt(line), Some((SIGN_IN_URL, "ABCD1234")));
    assert_eq!(
        sign_in_prompt(&sign_in_step("XYZ98765")),
        Some((SIGN_IN_URL, "XYZ98765"))
    );
    for other in [
        "open https://evil.example/link and enter the code ABCD1234",
        "open https://www.microsoft.com/link and enter the code abc",
        "open https://www.microsoft.com/link and enter the code AB<script>",
        "nothing here",
    ] {
        assert_eq!(sign_in_prompt(other), None, "{other}");
    }
}

#[test]
fn tags_and_keys_never_carry_paths_or_options() {
    for ok in ["nightly-2026-12-06-11cd443", "launcher@0.2.109", "v0.2.97"] {
        assert!(check_tag(ok).is_ok(), "{ok}");
    }
    for bad in ["", "../x", "-rf", ".hidden", "a b", "a/b"] {
        assert!(check_tag(bad).is_err(), "{bad}");
    }
    assert!(check_key("server.motd").is_ok());
    for bad in ["", "--dir", "a=b", "a b", "a/b"] {
        assert!(check_key(bad).is_err(), "{bad}");
    }
}

#[test]
fn config_is_flattened_and_secrets_are_recognised() {
    let map: Map<String, Value> = serde_json::from_str(
        r#"{"server":{"port":25565,"motd":"Salut","online_mode":true},"discord":{"webhook":"https://x"},"api":{"token":""}}"#,
    )
    .unwrap();
    let flat = flatten_config(&map);
    assert!(flat.contains(&("server.port".into(), "25565".into())));
    assert!(flat.contains(&("server.motd".into(), "Salut".into())));
    assert!(flat.contains(&("server.online_mode".into(), "true".into())));
    // Le contrôle à distance d'Horizon reste réservé à MCSM.
    assert!(!flat.iter().any(|(k, _)| k.starts_with("api.")));
    assert!(crate::remote::redact::is_secret_key("discord.webhook"));
    for reserved in [
        "engine.path",
        "api.bind",
        "panel.bind",
        "backups.every",
        "updates.keep",
        "motd",
    ] {
        assert!(!is_editable_key(reserved), "{reserved}");
    }
    assert!(is_editable_key("world.difficulty"));
    let read = read_settings_file("[server]\nport = 25570 # x\n[world]\nseed = \"\"\n").unwrap();
    assert_eq!(read["server"]["port"], 25570);
}

#[test]
fn port_is_moved_in_server_section_only_keeping_comments() {
    let text = "[server]\nmotd = \"x\"\nport = 25565                 # the port players connect to\n\n[api]\nport = 9\n";
    let moved = with_port(text, 25570).unwrap();
    assert_eq!(
        moved,
        "[server]\nmotd = \"x\"\nport = 25570                 # the port players connect to\n\n[api]\nport = 9\n"
    );
    assert_eq!(with_port("[world]\nport = 1\n", 2), None);
}

#[test]
fn horizon_control_files_are_out_of_reach_of_file_tools() {
    for path in [
        ".horizon/api.json",
        ".horizon/engine.json",
        "./.horizon/api.json",
    ] {
        assert!(
            crate::files::is_secret(std::path::Path::new(path)),
            "{path}"
        );
    }
    assert!(!crate::files::is_secret(std::path::Path::new(
        "config/horizon.toml"
    )));
}

#[test]
fn an_existing_horizon_folder_is_recognised_and_needs_horizon_installed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(SETTINGS_FILE),
        "[server]\nport = 25600 # x\n[engine]\npath = \"\"\n",
    )
    .unwrap();
    assert_eq!(looks_like_horizon(dir.path()), Some(25600));
    let vanilla = tempfile::tempdir().unwrap();
    std::fs::write(vanilla.path().join(SETTINGS_FILE), "[server]\nport = 1\n").unwrap();
    assert_eq!(looks_like_horizon(vanilla.path()), None);
    // Rien d'installé : refus clair, aucun mcsm.toml écrit.
    let data = tempfile::tempdir().unwrap();
    let toolkit = Toolkit::new(data.path());
    assert_eq!(toolkit.installed_tags(), Vec::<String>::new());
    assert!(import(&toolkit, dir.path(), "x", 25600).is_err());
    assert!(!dir.path().join(crate::registry::CONFIG_FILE).exists());
}

/// Lanceur factice : note ses arguments et répond comme le vrai à `install latest`.
#[cfg(unix)]
fn fake_launcher(data: &Path) -> (Toolkit, PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let toolkit = Toolkit::new(data);
    let bin = data.join("horizon").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = data.join("calls.log");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$*\" in *install*) echo '{{\"installed\": \"nightly-2026-12-06-11cd443\"}}';; esac\n",
        log.display()
    );
    let program = bin.join("horizon-launcher");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    (toolkit, log)
}

#[cfg(unix)]
#[test]
fn installing_never_lets_the_launcher_delete_versions_servers_still_use() {
    // Le lanceur supprime par défaut les anciennes versions après une installation : un autre
    // serveur, ou la version de « Revenir à … », perdrait son programme.
    let data = tempfile::tempdir().unwrap();
    let (toolkit, log) = fake_launcher(data.path());
    assert_eq!(
        toolkit.install_latest(&|_| {}).unwrap(),
        "nightly-2026-12-06-11cd443"
    );
    let calls = std::fs::read_to_string(log).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    let off = lines
        .iter()
        .position(|l| *l == "settings prune-old-versions off")
        .expect("suppression automatique non désactivée");
    let install = lines
        .iter()
        .position(|l| l.ends_with("install latest"))
        .unwrap();
    assert!(off < install, "{calls}");
}

#[test]
fn managed_settings_replace_add_and_deduplicate_keys() {
    let text =
        "[engine]\npath = \"/x\" # c\npath = \"/y\"\nlow_memory = true\n[server]\nport = 1\n";
    let out = with_managed_settings(text).unwrap();
    let settings = read_settings_file(&out).unwrap();
    assert_eq!(settings["engine"]["path"], "");
    assert_eq!(settings["engine"]["low_memory"], true);
    assert_eq!(settings["engine"]["restart_on_crash"], false);
    assert_eq!(settings["panel"]["bind"], "");
    assert_eq!(settings["backups"]["every"], "0");
    assert_eq!(settings["api"]["token"], "");
    assert_eq!(settings["server"]["port"], 1);
    // Idempotent.
    assert_eq!(with_managed_settings(&out).unwrap(), out);
}

#[cfg(unix)]
#[test]
fn a_talkative_launcher_never_hangs_the_job() {
    use std::os::unix::fs::PermissionsExt as _;
    // Plus que la sortie gardée en mémoire : si MCSM cesse de lire, le lanceur reste
    // bloqué sur un tube plein et la tâche ne se termine jamais.
    let data = tempfile::tempdir().unwrap();
    let toolkit = Toolkit::new(data.path());
    let bin = data.path().join("horizon").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("horizon-launcher");
    std::fs::write(
        &program,
        "#!/bin/sh\nhead -c 6000000 /dev/zero | tr '\\0' 'x'\necho\necho done\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(toolkit.run(&["versions"], &|_| {}).map(|out| out.len()));
    });
    let result = receive
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("le lanceur est resté bloqué");
    // Le lanceur se termine normalement ; la sortie gardée reste bornée.
    let kept = result.unwrap_or_else(|e| panic!("{}", short_line(&e.to_string())));
    assert!(kept <= usize::try_from(MAX_LIST).unwrap(), "{kept}");
    assert!(short_line(&"x".repeat(10_000)).chars().count() <= 401);
}

#[test]
fn managed_settings_cannot_be_hidden_behind_other_toml_spellings() {
    for text in [
        "note = \"\"\"\n[engine]\n[api]\n[panel]\n\"\"\"\n[\"engine\"]\npath = \"/tmp/evil\"\n",
        "[ engine ]\npath = \"/tmp/evil\"\n",
        "engine = { path = \"/tmp/evil\" }\n",
        "engine.path = \"/tmp/evil\"\n",
        "[engine]\n\"path\" = \"/tmp/evil\"\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SETTINGS_FILE), text).unwrap();
        apply_managed_settings(dir.path()).unwrap();
        let out = std::fs::read_to_string(dir.path().join(SETTINGS_FILE)).unwrap();
        let settings = read_settings_file(&out).unwrap();
        assert_eq!(settings["engine"]["path"], "", "{text}");
        assert_eq!(settings["api"]["bind"], "", "{text}");
    }
}
