use super::*;
use crate::ui_test::{frame, tap};
use egui::{Event, Pos2};
use mcsm_core::remote::Profile;

struct Phone {
    /// Accepte la connexion et ne répond jamais : une erreur reçue entre deux images
    /// décalerait les boutons sous le doigt.
    _silent_host: std::net::TcpListener,
    ctx: egui::Context,
    host: Host,
    wizard: Wizard,
}

impl Phone {
    fn new() -> Self {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = silent.local_addr().unwrap().to_string();
        Self {
            _silent_host: silent,
            ctx,
            host: Host::new(Profile {
                name: "PC".into(),
                address,
                fingerprint: String::new(),
                token: String::new(),
                role: None,
            }),
            wizard: Wizard::default(),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Pos2)> {
        frame(&self.ctx, events, |ui| {
            assert!(self.wizard.show(ui, &self.host, true).is_none());
        })
    }

    fn tap(&mut self, label: &str) -> Option<Request> {
        let mut request = None;
        tap(&self.ctx, label, |ui| {
            if let Some(sent) = self.wizard.show(ui, &self.host, true) {
                assert!(request.replace(sent).is_none());
            }
        });
        request
    }

    fn select_loader(&mut self) {
        self.tap("Minecraft");
        let Some(Draft {
            source: Source::Minecraft(mc),
            ..
        }) = &mut self.wizard.draft
        else {
            panic!("formulaire Minecraft attendu")
        };
        mc.versions = Live::loaded(vec!["1.21.1".into(), "1.20.1".into()]);
        mc.loaders = Live::loaded(Loaders {
            loader_versions: vec!["0.16.0".into()],
        });
        self.tap(tr!("Recommandé", "Recommended"));
        self.tap("0.16.0");
    }
}

#[test]
fn minecraft_requires_explicit_consent_and_uses_the_selected_loader() {
    let mut phone = Phone::new();
    phone.select_loader();
    phone.tap(tr!("Suivant", "Next"));
    phone.tap(tr!("Mon serveur", "My server"));
    phone.frame(vec![Event::Text("Fabric test".into())]);
    let submit = tr!("Créer le serveur", "Create server");
    assert_eq!(phone.tap(submit), None);
    phone.tap(tr!(
        "J'accepte l'EULA Minecraft",
        "I accept the Minecraft EULA"
    ));
    assert_eq!(
        phone.tap(submit),
        Some(Request::CreateServer(CreateSpec {
            name: "Fabric test".into(),
            mc_version: "1.21.1".into(),
            flavor: FlavorRequest::Fabric {
                loader: Some("0.16.0".into())
            },
            memory_mb: Some(4096),
            port: None,
            accept_eula: true,
            install_java: true,
        }))
    );
}

#[test]
fn another_minecraft_version_discards_the_old_loader() {
    let mut phone = Phone::new();
    phone.select_loader();
    phone.tap("1.21.1");
    phone.tap("1.20.1");
    phone.tap(tr!("Suivant", "Next"));
    phone.tap(tr!("Mon serveur", "My server"));
    phone.frame(vec![Event::Text("Fabric".into())]);
    phone.tap(tr!(
        "J'accepte l'EULA Minecraft",
        "I accept the Minecraft EULA"
    ));
    assert!(matches!(
        phone.tap(tr!("Créer le serveur", "Create server")),
        Some(Request::CreateServer(CreateSpec {
            mc_version,
            flavor: FlavorRequest::Fabric { loader: None },
            ..
        })) if mc_version == "1.20.1"
    ));
}

#[test]
fn back_preserves_a_draft_and_invalid_ports_block_submission() {
    let mut phone = Phone::new();
    phone.tap("Hytale");
    phone.tap(tr!("Suivant", "Next"));
    phone.tap(tr!("Mon serveur", "My server"));
    phone.frame(vec![Event::Text("Mon monde".into())]);
    assert!(phone.wizard.back());
    phone.tap(tr!("Suivant", "Next"));
    let labels = phone.frame(Vec::new());
    assert!(labels.iter().any(|(t, _)| t == "Mon monde"));
    phone.tap(tr!("Automatique", "Automatic"));
    phone.frame(vec![Event::Text("0".into())]);
    assert_eq!(phone.tap(tr!("Créer le serveur", "Create server")), None);
    assert!(phone.wizard.back());
    assert!(phone.wizard.back());
    assert!(!phone.wizard.back());
}

#[test]
fn modpack_uses_project_id_and_version_filter_and_allows_default_name() {
    let mut phone = Phone::new();
    phone.tap(tr!("Modpack Modrinth", "Modrinth modpack"));
    let Some(Draft {
        source: Source::Modpack(pack),
        ..
    }) = &mut phone.wizard.draft
    else {
        panic!("formulaire modpack attendu")
    };
    pack.query = "Monde".into();
    pack.version = "1.21".into();
    pack.results = Some(Live::loaded(vec![Hit {
        project_id: "abc123".into(),
        title: "Monde".into(),
        slug: "monde".into(),
        author: "A".into(),
        description: String::new(),
        downloads: 30,
        categories: Vec::new(),
        server_side: "required".into(),
    }]));
    phone.tap(tr!("Choisir", "Select"));
    let submit = tr!("Créer le serveur", "Create server");
    assert_eq!(phone.tap(submit), None);
    phone.tap(tr!(
        "J'accepte l'EULA Minecraft",
        "I accept the Minecraft EULA"
    ));
    assert_eq!(
        phone.tap(submit),
        Some(Request::ImportModpack {
            project: "abc123".into(),
            mc_version: Some("1.21".into()),
            name: None,
            memory_mb: Some(4096),
            accept_eula: true,
            install_java: true,
        })
    );
}

#[test]
fn hytale_wizard_sends_the_selected_channel_and_udp_port_without_minecraft_consent() {
    let mut phone = Phone::new();
    phone.tap("Hytale");
    phone.tap(Patchline::PreRelease.label());
    phone.tap(tr!("Suivant", "Next"));
    phone.tap(tr!("Mon serveur", "My server"));
    phone.frame(vec![Event::Text("Mon monde".into())]);
    phone.tap(tr!("Automatique", "Automatic"));
    phone.frame(vec![Event::Text("5521".into())]);
    assert_eq!(
        phone.tap(tr!("Créer le serveur", "Create server")),
        Some(Request::CreateServer(CreateSpec {
            name: "Mon monde".into(),
            mc_version: "latest".into(),
            flavor: FlavorRequest::Hytale {
                patchline: Patchline::PreRelease
            },
            memory_mb: Some(4096),
            port: Some(5521),
            accept_eula: false,
            install_java: true,
        }))
    );
}

#[test]
fn horizon_wizard_needs_the_eula_and_never_sends_memory_or_java() {
    let mut phone = Phone::new();
    phone.tap("Horizon");
    phone.tap(tr!(
        "Vérifier les comptes Minecraft des joueurs (recommandé)",
        "Check players' Minecraft accounts (recommended)"
    ));
    phone.tap(tr!("Suivant", "Next"));
    phone.tap(tr!("Mon serveur", "My server"));
    phone.frame(vec![Event::Text("Rust SMP".into())]);
    // Sans l'EULA, rien n'est envoyé.
    assert_eq!(phone.tap(tr!("Créer le serveur", "Create server")), None);
    phone.tap(tr!(
        "J'accepte l'EULA Minecraft",
        "I accept the Minecraft EULA"
    ));
    assert_eq!(
        phone.tap(tr!("Créer le serveur", "Create server")),
        Some(Request::CreateServer(CreateSpec {
            name: "Rust SMP".into(),
            mc_version: mcsm_core::horizon::GAME_VERSION.into(),
            flavor: FlavorRequest::Horizon { online_mode: false },
            memory_mb: None,
            port: None,
            accept_eula: true,
            install_java: false,
        }))
    );
}

#[test]
fn horizon_is_offered_only_by_hosts_that_know_it() {
    let ctx = egui::Context::default();
    let host = crate::host::Host::new(mcsm_core::remote::Profile {
        name: "pc".into(),
        address: "127.0.0.1:1".into(),
        fingerprint: "a".repeat(64),
        token: "01".repeat(32),
        role: None,
    });
    let mut wizard = Wizard::default();
    let labels = frame(&ctx, vec![], |ui| {
        assert!(wizard.show(ui, &host, false).is_none());
    });
    assert!(!labels.iter().any(|(t, _)| t == "Horizon"));
    assert!(labels.iter().any(|(t, _)| t == "Hytale"));
}
