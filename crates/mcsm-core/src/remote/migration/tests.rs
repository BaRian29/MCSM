use super::*;
use crate::{Paths, remote};
use serde_json::json;
use std::fs;

fn profile() -> Profile {
    Profile {
        name: "source".into(),
        address: String::new(),
        fingerprint: "a".repeat(64),
        token: "01".repeat(32),
        role: None,
    }
}

#[test]
fn import_of_a_complete_download_can_be_retried_offline() {
    let (_source, host, dir) = crate::manager::tests::test_server();
    fs::write(dir.join("server.jar"), b"original").unwrap();
    let local = tempfile::tempdir().unwrap();
    let dest = Manager::open(Paths::rooted(local.path())).unwrap();
    let offline = Profile {
        address: "127.0.0.1:0".into(),
        ..profile()
    };
    let pull = Incoming::new(&dest, &offline, "test");
    // Le nom n'est validé qu'après réception et libération de l'instantané.
    let mut released = false;
    let outcome = pull.receive("nom\ninvalide", false, &|_| {}, |req| {
        let reply = crate::control::handle(&host, req.clone())?;
        released |= matches!(req, Request::ReleaseMigration { .. });
        Ok(reply)
    });
    assert!(matches!(outcome, Err(Error::Invalid(_))));
    assert!(released && pull.pending() && dest.list().is_empty());
    drop(host);
    drop(dest);
    let dest = Manager::open(Paths::rooted(local.path())).unwrap();
    let pull = Incoming::new(&dest, &offline, "test");
    let server = pull.copy("Local", false, &|_| {}).unwrap();
    assert_eq!(
        fs::read(server.dir.join("server.jar")).unwrap(),
        b"original"
    );
    assert!(!pull.pending());
}

#[test]
fn faster_connection_cannot_exceed_the_host_limit_across_windows() {
    let mut pace = Window::new();
    let start = Instant::now();
    for _ in 0..90 {
        assert_eq!(pace.reserve(start), None);
    }
    // L'hôte a réinitialisé son compteur pendant la première série du client.
    let reset = start.checked_add(Duration::from_secs(2)).unwrap();
    let mut now = reset;
    for _ in 0..201 {
        if let Some(delay) = pace.reserve(now) {
            now = now.checked_add(delay).unwrap();
            assert_eq!(pace.reserve(now), None);
        }
    }
    assert!(now.duration_since(reset) >= Duration::from_secs(10));
}

#[test]
fn pause_interrupts_a_stalled_snapshot_without_waiting_for_the_peer() {
    stalled_peer(true);
}

#[test]
fn missing_release_reply_does_not_block_local_import() {
    stalled_peer(false);
}

fn stalled_peer(pause_preparation: bool) {
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;
    use std::sync::mpsc;

    let (_source, host, _) = crate::manager::tests::test_server();
    let identity = remote::Identity::load_or_create(host.paths()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = Profile {
        address: listener.local_addr().unwrap().to_string(),
        fingerprint: identity.fingerprint(),
        ..profile()
    };
    let (done, imported) = mpsc::channel();
    let pause = std::sync::Arc::new(Pause::default());
    let control = std::sync::Arc::clone(&pause);
    let server = std::thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let tls = rustls::ServerConnection::new(identity.server_config().unwrap()).unwrap();
        let mut stream = BufReader::new(rustls::StreamOwned::new(tls, tcp));
        let hello = json!({"mcsm":"","salt":"","host":"mcsm"});
        let welcome = json!({"ok":true,"data":{"id":"a","label":"test","role":"admin"}});
        let mut buf = String::new();
        crate::control::write_json_line(stream.get_mut(), &hello).unwrap();
        stream.read_line(&mut buf).unwrap();
        crate::control::write_json_line(stream.get_mut(), &welcome).unwrap();
        loop {
            buf.clear();
            stream.read_line(&mut buf).unwrap();
            let req = serde_json::from_str::<Request>(&buf).unwrap();
            if pause_preparation && matches!(req, Request::PrepareMigration { .. }) {
                control.pause();
                return imported.recv_timeout(Duration::from_secs(3)).is_ok();
            }
            if matches!(req, Request::ReleaseMigration { .. }) {
                return imported.recv_timeout(Duration::from_secs(5)).is_ok();
            }
            let response = crate::control::response(crate::control::handle(&host, req));
            crate::control::write_json_line(stream.get_mut(), &response).unwrap();
        }
    });
    let root = tempfile::tempdir().unwrap();
    let dest = Manager::open(Paths::rooted(root.path())).unwrap();
    let pull = Incoming::new(&dest, &source, "test");
    let result = pull.with_pause(&pause).copy("Local", false, &|_| {});
    if pause_preparation {
        assert!(result.is_err());
        assert_eq!(dest.list(), []);
    } else {
        assert_eq!(result.unwrap().name, "Local");
    }
    let _ = done.send(());
    assert!(server.join().unwrap(), "l'import attend la fermeture TLS");
}

#[test]
fn transfer_resumes_over_new_tls_connection_after_interruption_and_reopen() {
    let (_source, host, dir) = crate::manager::tests::test_server();
    let mut world = vec![0; CHUNK_SIZE + 31_000];
    getrandom::fill(&mut world).unwrap();
    fs::create_dir(dir.join("world")).unwrap();
    fs::write(dir.join("world/level.dat"), &world).unwrap();
    host.update_global(|g| {
        g.remote.enabled = true;
        g.remote.bind = "127.0.0.1:0".into();
        g.remote.verifier = remote::verifier_of(&[1; 32]);
        g.remote.allow_files = true;
        g.remote.allow_migration = true;
    })
    .unwrap();
    let listener = remote::serve(&host).unwrap();
    let profile = Profile {
        address: listener.addr.to_string(),
        fingerprint: listener.fingerprint.clone(),
        ..profile()
    };
    let root = tempfile::tempdir().unwrap();
    let dest = Manager::open(Paths::rooted(root.path())).unwrap();
    let pull = Incoming::new(&dest, &profile, "test");
    let connect = || Client::connect(&profile, Some(Duration::from_secs(30))).unwrap();
    let mut first = connect();
    let mut offsets = Vec::new();
    let outcome = pull.receive("Local", false, &|_| {}, |req| {
        if let Request::ReadMigration { offset, .. } = req {
            offsets.push(*offset);
            if *offset != 0 {
                return Err(Error::Remote("connexion interrompue".into()));
            }
        }
        first.call(req)
    });
    let second_offset = u64::try_from(CHUNK_SIZE).unwrap();
    assert_eq!(offsets, [0, second_offset]);
    assert!(outcome.is_err());
    assert!(pull.pending());
    assert_eq!(dest.list(), []);
    drop(first);
    drop(dest);

    // L'original peut évoluer pendant la coupure. Seul l'instantané est repris.
    fs::write(dir.join("world/level.dat"), b"new").unwrap();
    let dest = Manager::open(Paths::rooted(root.path())).unwrap();
    let pull = Incoming::new(&dest, &profile, "test");
    assert!(pull.pending());
    let mut second = connect();
    let mut resumed = vec![];
    let mut released = false;
    let summary = pull
        .receive("Local", false, &|_| {}, |req| {
            assert!(!matches!(req, Request::PrepareMigration { .. }));
            if let Request::ReadMigration { offset, .. } = req {
                resumed.push(*offset);
            }
            let reply = second.call(req)?;
            released |= matches!(req, Request::ReleaseMigration { .. });
            Ok(reply)
        })
        .unwrap();
    assert_eq!(resumed, [second_offset]);
    assert_eq!(
        fs::read(summary.dir.join("world/level.dat")).unwrap(),
        world
    );
    assert_eq!(fs::read(dir.join("world/level.dat")).unwrap(), b"new");
    assert!(released && !pull.pending());
    assert_eq!(dest.list().len(), 1);
}

#[test]
fn short_or_corrupt_chunks_never_publish_and_another_host_cannot_resume_them() {
    let root = tempfile::tempdir().unwrap();
    let dest = Manager::open(Paths::rooted(root.path())).unwrap();
    let source = profile();
    let pull = Incoming::new(&dest, &source, "../../test");
    for data in [b"hi".as_slice(), b"four", b"extra", b""] {
        let reply = |req: &Request| match req {
            Request::PrepareMigration { .. } => Ok(json!({"size":4,"sha256":"0".repeat(64)})),
            Request::ReadMigration { .. } => Ok(json!(STANDARD.encode(data))),
            _ => panic!("aucune publication ni libération sur erreur"),
        };
        let outcome = pull.receive("", true, &|_| {}, reply);
        assert!(outcome.is_err());
        assert_eq!(dest.list(), []);
        assert!(pull.pending());
        let other = Profile {
            fingerprint: "b".repeat(64),
            ..profile()
        };
        assert!(!Incoming::new(&dest, &other, "../../test").pending());
        assert!(!Incoming::new(&dest, &source, "test").pending());
    }
}

#[test]
fn competing_import_is_excluded_before_it_can_replace_the_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let dest = Manager::open(Paths::rooted(root.path())).unwrap();
    let source = profile();
    let pull = Incoming::new(&dest, &source, "test");
    let mut probed = false;
    let _ = pull.receive("", false, &|_| {}, |_| {
        probed = true;
        let other = pull.receive("", true, &|_| {}, |_| {
            panic!("le second transfert doit être refusé")
        });
        assert!(other.is_err());
        Err(Error::Remote("interrompu".into()))
    });
    assert!(probed);
}

#[test]
fn receiving_never_truncates_a_linked_file() {
    let root = tempfile::tempdir().unwrap();
    let dest = Manager::open(Paths::rooted(root.path())).unwrap();
    let source = profile();
    let pull = Incoming::new(&dest, &source, "test");
    let other = root.path().join("notes");
    fs::write(&other, b"notes").unwrap();
    std::os::unix::fs::symlink(&other, pull.base.with_extension("part")).unwrap();
    let _ = pull.receive("", true, &|_| {}, |_| {
        Ok(json!({"size":4,"sha256":"0".repeat(64)}))
    });
    assert_eq!(fs::read(other).unwrap(), b"notes");
}

#[test]
fn progress_shows_speed_and_time_left_for_this_session_only() {
    use std::time::Duration;
    let mib = 1024 * 1024;
    assert_eq!(
        progress_line(10 * mib, 100 * mib, 0, Duration::from_secs(5)),
        trf!("Réception — {} %", "Receiving — {}%", 10)
    );
    // 20 Mio reçus en 2 s (10 Mio/s), 60 Mio restants : 6 s.
    assert_eq!(
        progress_line(40 * mib, 100 * mib, 20 * mib, Duration::from_secs(2)),
        trf!(
            "Réception — 40 % · 10,0 Mo/s · reste 6 s",
            "Receiving — 40% · 10.0 MB/s · 6 s left"
        )
    );
    assert!(progress_line(mib, 5000 * mib, mib, Duration::from_secs(1)).contains(" h "));
}
