//! Gestes sur un écran de téléphone, sans fenêtre ni réseau.

use crate::ui_test::{frame, tap};
use egui::Context;
use mcsm_core::control::Request;
use mcsm_core::model::{FlavorKind, RunState, ServerId, ServerSummary};
use mcsm_core::players::{ListEntry, PlayerAction, PlayerLists, PlayerOverview};
use mcsm_core::tr;

use crate::Players;

fn server() -> ServerSummary {
    ServerSummary {
        id: ServerId("test".into()),
        name: "Test".into(),
        mc_version: "1.21".into(),
        flavor: FlavorKind::Fabric,
        loader_version: None,
        state: RunState::Running,
        players: vec!["Alex".into()],
        port: None,
        dir: std::path::PathBuf::new(),
    }
}

#[test]
fn operator_selects_an_online_player_and_confirms_once() {
    let ctx = Context::default();
    let mut panel = Players::default();
    let server = server();
    let mut actions = Vec::new();
    let mut render = |ui: &mut egui::Ui| {
        if let Some(action) = panel.show(ui, &server, true, Some(&[]), None) {
            actions.push(action);
        }
    };
    for label in [
        "Alex",
        tr!("Choisir une action", "Choose an action"),
        PlayerAction::Kick.label(),
        tr!("Confirmer", "Confirm"),
    ] {
        tap(&ctx, label, &mut render);
    }
    assert_eq!(
        actions,
        [Request::PlayerAction {
            server: "test".into(),
            name: "Alex".into(),
            action: PlayerAction::Kick
        }]
    );
}

#[test]
fn stopped_server_ban_is_lifted_from_the_list_after_confirmation() {
    let ctx = Context::default();
    // Sections dépliées d'un coup : sinon le bouton se déplace pendant l'animation.
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let mut panel = Players::default();
    let mut server = server();
    server.state = RunState::Stopped;
    server.players.clear();
    let overview = PlayerOverview {
        lists: PlayerLists {
            supported: true,
            banned: vec![ListEntry {
                name: "Griefer".into(),
                ..ListEntry::default()
            }],
            ..PlayerLists::default()
        },
        ..PlayerOverview::default()
    };
    let mut actions = Vec::new();
    let mut render = |ui: &mut egui::Ui| {
        if let Some(action) = panel.show(ui, &server, true, Some(&[]), Some(&overview)) {
            actions.push(action);
        }
    };
    for label in [
        tr!("Bannis (1)", "Banned players (1)"),
        PlayerAction::Unban.label(),
        tr!("Confirmer", "Confirm"),
    ] {
        tap(&ctx, label, &mut render);
    }
    assert_eq!(
        actions,
        [Request::PlayerAction {
            server: "test".into(),
            name: "Griefer".into(),
            action: PlayerAction::Unban
        }]
    );
}

#[test]
fn viewer_sees_players_but_cannot_issue_commands() {
    let ctx = Context::default();
    let mut panel = Players::default();
    let server = server();
    let labels = frame(&ctx, Vec::new(), |ui| {
        assert!(panel.show(ui, &server, false, Some(&[]), None).is_none());
    });
    assert!(labels.iter().any(|(label, _)| label == "Alex"));
    assert!(
        !labels
            .iter()
            .any(|(label, _)| label == tr!("Choisir une action", "Choose an action"))
    );
}

#[test]
fn removing_a_mod_retires_its_update_offer() {
    use mcsm_core::model::ContentItem;
    use std::time::{Duration, Instant};

    let ctx = Context::default();
    let server = server();
    let mut panel = crate::Updates::default();
    let mut render = |ui: &mut egui::Ui, items: &[ContentItem]| {
        panel.show(ui, &server, items, true, |_| {
            Ok(serde_json::json!({"updates": [{
                "file": "example.jar", "version": "2.0",
                "version_id": "next", "current_sha512": "abc"
            }]}))
        });
    };
    let items = [ContentItem {
        file: "example.jar".into(),
        enabled: false,
        size_bytes: 1,
        can_rollback: false,
    }];
    // La première recherche part seule à l'ouverture de l'onglet.
    let update = tr!("Mettre à jour", "Update");
    let start = Instant::now();
    while !frame(&ctx, vec![], |ui| render(ui, &items))
        .iter()
        .any(|(t, _)| t == update)
    {
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    // Suppression puis installation d'un autre fichier sous le même nom.
    for inventory in [&[][..], &items[..]] {
        let visible = frame(&ctx, vec![], |ui| render(ui, inventory));
        assert!(!visible.iter().any(|(t, _)| t == update), "{visible:?}");
    }
}

#[test]
fn update_and_rollback_each_take_one_tap_and_refresh_once() {
    use crate::Updates;
    use mcsm_core::{mod_updates::ContentUpdate, model::ContentItem};
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };
    let ctx = Context::default();
    let mut panel = Updates::default();
    let server = server();
    let offer = ContentUpdate {
        file: "example.jar".into(),
        version: "2.0".into(),
        version_id: "next".into(),
        current_sha512: "abc".into(),
    };
    let changed = Cell::new(0_u8);
    let (send, recv) = std::sync::mpsc::channel();
    let mut render = |ui: &mut egui::Ui| {
        let item = ContentItem {
            file: "example.jar".into(),
            enabled: true,
            size_bytes: 1,
            can_rollback: changed.get() == 1,
        };
        let send = send.clone();
        let reply = serde_json::json!({"updates": [offer]});
        if panel.show(ui, &server, &[item], true, move |req| {
            let _ = send.send(req);
            Ok(reply)
        }) {
            changed.set(changed.get().saturating_add(1));
        }
    };
    let timeout = Instant::now();
    for label in [
        tr!("Mettre à jour", "Update"),
        tr!("Version précédente", "Roll back"),
    ] {
        while !frame(&ctx, vec![], &mut render)
            .iter()
            .any(|(t, _)| t == label)
        {
            assert!(timeout.elapsed() < Duration::from_secs(5), "{label}");
        }
        tap(&ctx, label, &mut render);
    }
    while changed.get() < 2 {
        frame(&ctx, vec![], &mut render);
        assert!(timeout.elapsed() < Duration::from_secs(5));
    }
    assert_eq!(
        recv.try_iter().collect::<Vec<_>>(),
        [
            Request::ContentUpdates {
                server: "test".into(),
                refresh: false
            },
            Request::UpdateContent {
                server: "test".into(),
                update: offer,
                backup: true
            },
            Request::RollbackContent {
                server: "test".into(),
                file: "example.jar".into()
            }
        ]
    );
    assert_eq!(changed.get(), 2);
}

#[test]
fn update_all_shows_a_summary_and_sends_one_request_after_confirmation() {
    use crate::Updates;
    use mcsm_core::mod_updates::ContentUpdate;
    use mcsm_core::model::ContentItem;
    use std::time::{Duration, Instant};

    let ctx = Context::default();
    let mut panel = Updates::default();
    let server = server();
    let offer = |file: &str| ContentUpdate {
        file: file.into(),
        version: "2.0".into(),
        version_id: "next".into(),
        current_sha512: "abc".into(),
    };
    let offers = vec![offer("a.jar"), offer("b.jar")];
    let items: Vec<ContentItem> = ["a.jar", "b.jar"]
        .into_iter()
        .map(|file| ContentItem {
            file: file.into(),
            enabled: true,
            size_bytes: 1,
            can_rollback: false,
        })
        .collect();
    let (send, recv) = std::sync::mpsc::channel();
    let mut render = |ui: &mut egui::Ui| {
        let send = send.clone();
        let reply = serde_json::json!({"updates": offers, "unknown": ["maison.jar"]});
        panel.show(ui, &server, &items, true, move |req| {
            let _ = send.send(req);
            Ok(reply)
        });
    };
    let all = tr!("Tout mettre à jour (2)", "Update all (2)");
    let start = Instant::now();
    while !frame(&ctx, vec![], &mut render)
        .iter()
        .any(|(t, _)| t == all)
    {
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    tap(
        &ctx,
        tr!(
            "Sauvegarder le serveur avant la mise à jour",
            "Back up the server before updating"
        ),
        &mut render,
    );
    tap(&ctx, all, &mut render);
    // Rien n'est envoyé avant la confirmation.
    assert_eq!(recv.try_iter().count(), 1);
    tap(&ctx, tr!("Confirmer", "Confirm"), &mut render);
    while start.elapsed() < Duration::from_secs(5) {
        if let Ok(req) = recv.try_recv() {
            assert_eq!(
                req,
                Request::UpdateAllContent {
                    server: "test".into(),
                    updates: offers.clone(),
                    backup: false
                }
            );
            return;
        }
        frame(&ctx, vec![], &mut render);
    }
    panic!("aucune mise à jour groupée envoyée");
}

#[test]
fn the_action_log_names_servers_and_shows_refusals() {
    use mcsm_core::audit::{Entry, Origin};
    use std::sync::{Arc, Mutex};
    let ctx = Context::default();
    let mut log = crate::ActionLog::default();
    let mut stop = Entry::now(Origin::Local, "stop_server", Some("survie"), "");
    stop.at = 1;
    let refused = Entry::now(
        Origin::Remote {
            code: Some("téléphone".into()),
            role: None,
            ip: "192.168.1.20".into(),
        },
        "delete_server",
        Some("survie"),
        "",
    )
    .result::<()>(&Err(mcsm_core::Error::Invalid("rôle insuffisant".into())));
    let page = serde_json::to_value(vec![refused, stop]).unwrap();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let servers = [("survie".to_owned(), "Survie".to_owned())];
    let mut labels = Vec::new();
    for _ in 0..200 {
        let (page, sent) = (page.clone(), Arc::clone(&sent));
        labels = frame(&ctx, Vec::new(), |ui| {
            let (page, sent) = (page.clone(), Arc::clone(&sent));
            log.show(ui, "PC", &servers, move |req| {
                sent.lock().unwrap().push(req);
                Ok(page.clone())
            });
        });
        if labels.iter().any(|(t, _)| t.contains("Survie")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let texts: Vec<&str> = labels.iter().map(|(t, _)| t.as_str()).collect();
    let stop_label = format!("{} — Survie", mcsm_core::audit::op_label("stop_server"));
    assert!(texts.contains(&stop_label.as_str()), "{texts:?}");
    assert!(
        texts.iter().any(|t| t.contains("rôle insuffisant")),
        "{texts:?}"
    );
    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "une seule page demandée : {sent:?}");
    assert!(matches!(
        &sent[0],
        Request::ActionLog {
            server: None,
            offset: 0,
            limit: Some(100),
            ..
        }
    ));
}

#[test]
fn a_crash_fix_is_sent_only_after_confirmation_and_only_with_the_right_role() {
    use crate::{CrashAction, CrashPanel, CrashSection};
    use mcsm_core::crash::{Cause, Diagnosis, Fix, fix_label};
    let diagnosis = Diagnosis {
        report: None,
        causes: vec![Cause {
            key: "mod:sodium".into(),
            title: "Un mod a planté".into(),
            detail: "sodium".into(),
            files: vec!["sodium.jar".into()],
            fixes: vec![
                Fix::DisableMod {
                    file: "sodium.jar".into(),
                },
                Fix::Memory,
            ],
        }],
        summary: None,
    };
    let value = serde_json::to_value(&diagnosis).unwrap();
    let disable = fix_label(&Fix::DisableMod {
        file: "sodium.jar".into(),
    });
    let memory = fix_label(&Fix::Memory);
    for admin in [true, false] {
        let ctx = Context::default();
        let mut panel = CrashPanel::default();
        let actions = std::cell::RefCell::new(Vec::new());
        let can = move |_: &str| admin;
        let mut render = |ui: &mut egui::Ui| {
            let value = value.clone();
            if let Some(a) = panel.show(ui, "test", &can, move |_| Ok(value.clone())) {
                actions.borrow_mut().push(a);
            }
        };
        for _ in 0..200 {
            let labels = frame(&ctx, Vec::new(), &mut render);
            if labels.iter().any(|(t, _)| *t == disable) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        tap(&ctx, &disable, &mut render);
        let confirm = tr!("Confirmer", "Confirm");
        let asked = frame(&ctx, Vec::new(), &mut render)
            .iter()
            .any(|(t, _)| t == confirm);
        assert_eq!(asked, admin);
        if admin {
            assert!(actions.borrow().is_empty(), "rien avant la confirmation");
            tap(&ctx, confirm, &mut render);
        }
        tap(&ctx, &memory, &mut render);
        let expected_send = Request::SetContentEnabled {
            server: "test".into(),
            file: "sodium.jar".into(),
            enabled: false,
        };
        let actions = actions.into_inner();
        let sent = actions
            .iter()
            .filter(|a| matches!(a, CrashAction::Send(r, _) if *r == expected_send))
            .count();
        assert_eq!(sent, usize::from(admin), "admin={admin}");
        assert!(actions.contains(&CrashAction::Open(CrashSection::Config)));
    }
}

/// Réponse lente au moment où le serveur redémarre : l'explication du premier plantage
/// s'affichait pour le suivant.
#[test]
fn a_late_crash_answer_is_not_shown_for_the_next_crash() {
    use crate::CrashPanel;
    use mcsm_core::crash::Diagnosis;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    let answer = |title: &str| {
        serde_json::to_value(Diagnosis {
            report: None,
            causes: vec![mcsm_core::crash::Cause {
                key: title.into(),
                title: title.into(),
                detail: String::new(),
                files: Vec::new(),
                fixes: Vec::new(),
            }],
            summary: None,
        })
        .unwrap()
    };
    let ctx = Context::default();
    let mut panel = CrashPanel::default();
    let (release, wait) = mpsc::channel::<()>();
    let (sent, done) = mpsc::channel::<()>();
    let wait = Arc::new(Mutex::new((wait, sent)));
    let first = answer("premier");
    frame(&ctx, Vec::new(), |ui| {
        let (wait, first) = (Arc::clone(&wait), first.clone());
        panel.show(ui, "test", &|_| true, move |_| {
            {
                let gate = wait.lock().unwrap();
                gate.0.recv().unwrap();
                gate.1.send(()).unwrap();
            }
            Ok(first.clone())
        });
    });
    // Le serveur est reparti, puis la réponse arrive.
    panel.invalidate();
    release.send(()).unwrap();
    done.recv().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let second = answer("second");
    let mut seen = Vec::new();
    for _ in 0..200 {
        seen = frame(&ctx, Vec::new(), |ui| {
            let second = second.clone();
            panel.show(ui, "test", &|_| true, move |_| Ok(second.clone()));
        });
        if seen.iter().any(|(t, _)| t == "premier" || t == "second") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(seen.iter().any(|(t, _)| t == "second"), "{seen:?}");
}
