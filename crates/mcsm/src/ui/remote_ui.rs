//! Cartes « Accès à distance » : ce PC comme hôte, et connexion à d'autres PC.

use std::net::UdpSocket;
use std::sync::Arc;

use eframe::egui::{self, RichText, Stroke};
use mcsm_core::remote::{self, Client, HostSettings, Identity, Profile, Role};

use super::{App, Page, Remote, theme};

/// État des formulaires d'accès distant.
#[derive(Default)]
pub struct RemoteForms {
    bind: Option<String>,
    fingerprint: Option<String>,
    address: String,
    name: String,
    code: String,
    probe: Remote<(String, String)>,
    probed_for: String,
    /// L'utilisateur a confirmé avoir comparé l'empreinte (obligatoire avant l'envoi du code).
    fp_checked: bool,
    pairing: Remote<Profile>,
    new_label: String,
    new_role: Role,
}

/// Adresse IP locale probable (aucun paquet n'est envoyé : simple choix de route).
fn lan_ip() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("1.1.1.1:80").ok()?;
    Some(sock.local_addr().ok()?.ip().to_string())
}

/// Code fraîchement créé, affiché une seule fois.
pub struct Revealed {
    label: String,
    role: Role,
    code: String,
}

/// Carte « ce PC comme hôte ».
pub fn host_card(app: &mut App, ui: &mut egui::Ui) {
    let settings = app.manager.global().remote;
    if app.settings.remote.bind.is_none() {
        app.settings.remote.bind = Some(settings.bind.clone());
    }
    if app.settings.remote.fingerprint.is_none() {
        app.settings.remote.fingerprint = Identity::load_or_create(app.manager.paths())
            .ok()
            .map(|i| i.fingerprint());
    }
    let mut action: Option<HostAction> = None;
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("⇄ Ce PC comme hôte").strong().color(theme::ACCENT));
        ui.label(
            "Autorise d'autres PC équipés de MCSM à gérer les serveurs d'ici. Connexion chiffrée (TLS) ; chaque PC reçoit son propre code, avec un rôle, et seul son hachage est conservé.",
        );
        let mut enabled = settings.enabled;
        if ui.checkbox(&mut enabled, "Activer l'accès à distance").changed() {
            action = Some(HostAction::Enable(enabled));
        }
        let mut files = settings.allow_files;
        if ui
            .checkbox(&mut files, "Autoriser la modification des fichiers à distance (codes Admin)")
            .on_hover_text("Configs de mods, server.properties, ops.json… Chaque version écrasée est gardée dans l'historique des sauvegardes.")
            .changed()
        {
            action = Some(HostAction::AllowFiles(files));
        }
        status_grid(app, ui, &settings, &mut action);
        ui.separator();
        codes_table(ui, &settings, &mut action);
        new_code_form(&mut app.settings.remote, ui, &mut action);
        ui.label(
            RichText::new("Hors de ton réseau local, passe par un VPN (Tailscale, WireGuard) plutôt que d'ouvrir le port sur ta box.")
                .small()
                .color(theme::MUTED),
        );
    });
    if let Some(a) = action {
        apply_host(app, a);
    }
    code_dialog(app, ui.ctx());
}

fn status_grid(
    app: &mut App,
    ui: &mut egui::Ui,
    settings: &HostSettings,
    action: &mut Option<HostAction>,
) {
    egui::Grid::new("host")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label("Écoute");
            ui.horizontal(|ui| {
                if let Some(bind) = app.settings.remote.bind.as_mut() {
                    ui.add(egui::TextEdit::singleline(bind).desired_width(180.0));
                    if *bind != settings.bind && ui.button("Appliquer").clicked() {
                        *action = Some(HostAction::Bind(bind.clone()));
                    }
                }
            });
            ui.end_row();
            ui.label("État");
            match (&app.listener, &app.listener_error) {
                (Some(l), _) => {
                    let ip = lan_ip().unwrap_or_else(|| "<IP de ce PC>".to_owned());
                    ui.label(
                        RichText::new(format!(
                            "● en écoute — adresse à saisir sur l'autre PC : {ip}:{}",
                            l.addr.port()
                        ))
                        .color(theme::OK),
                    );
                }
                (None, Some(e)) => {
                    ui.label(RichText::new(e).color(theme::ERR));
                }
                (None, None) => {
                    ui.label(RichText::new("désactivé").color(theme::MUTED));
                }
            }
            ui.end_row();
            ui.label("Empreinte");
            ui.label(
                RichText::new(app.settings.remote.fingerprint.as_deref().unwrap_or("—"))
                    .monospace()
                    .small(),
            );
            ui.end_row();
        });
}

const fn role_color(role: Role) -> egui::Color32 {
    match role {
        Role::Viewer => theme::MUTED,
        Role::Operator => theme::ACCENT_2,
        Role::Admin => theme::WARN,
    }
}

fn codes_table(ui: &mut egui::Ui, settings: &HostSettings, action: &mut Option<HostAction>) {
    let codes = settings.active_codes();
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("Codes d'accès ({})", codes.len())).strong());
        if !codes.is_empty() && ui.add(theme::danger("Tout révoquer")).clicked() {
            *action = Some(HostAction::RevokeAll);
        }
    });
    if codes.is_empty() {
        ui.label(RichText::new("Aucun code : personne ne peut se connecter.").color(theme::WARN));
        return;
    }
    egui::Grid::new("codes")
        .num_columns(4)
        .striped(true)
        .spacing([18.0, 6.0])
        .show(ui, |ui| {
            for c in &codes {
                ui.label(RichText::new(&c.label).strong());
                let mut role = c.role;
                egui::ComboBox::from_id_salt(("role", &c.id))
                    .width(110.0)
                    .selected_text(RichText::new(role.label()).color(role_color(role)))
                    .show_ui(ui, |ui| {
                        for r in Role::ALL {
                            ui.selectable_value(&mut role, r, r.label())
                                .on_hover_text(r.description());
                        }
                    });
                if role != c.role {
                    *action = Some(HostAction::SetRole(c.id.clone(), role));
                }
                ui.label(RichText::new(&c.created).small().color(theme::MUTED));
                if ui.small_button("Révoquer").clicked() {
                    *action = Some(HostAction::Revoke(c.id.clone()));
                }
                ui.end_row();
            }
        });
}

fn new_code_form(forms: &mut RemoteForms, ui: &mut egui::Ui, action: &mut Option<HostAction>) {
    ui.horizontal(|ui| {
        ui.label("Nouveau code");
        ui.add(
            egui::TextEdit::singleline(&mut forms.new_label)
                .hint_text("pour qui ? ex. PC de Léo")
                .desired_width(170.0),
        );
        egui::ComboBox::from_id_salt("new_role")
            .width(110.0)
            .selected_text(forms.new_role.label())
            .show_ui(ui, |ui| {
                for r in Role::ALL {
                    ui.selectable_value(&mut forms.new_role, r, r.label())
                        .on_hover_text(r.description());
                }
            });
        let ready = !forms.new_label.trim().is_empty();
        if ui.add_enabled(ready, theme::primary("Générer")).clicked() {
            *action = Some(HostAction::NewCode(
                std::mem::take(&mut forms.new_label),
                forms.new_role,
            ));
        }
    });
    ui.label(
        RichText::new(format!(
            "{} : {}",
            forms.new_role.label(),
            forms.new_role.description()
        ))
        .small()
        .color(theme::MUTED),
    );
}

enum HostAction {
    Enable(bool),
    AllowFiles(bool),
    Bind(String),
    NewCode(String, Role),
    SetRole(String, Role),
    Revoke(String),
    RevokeAll,
}

fn apply_host(app: &mut App, action: HostAction) {
    let mut settings = app.manager.global().remote;
    // Les sessions relisent les codes à chaque requête : seuls l'activation et l'adresse
    // d'écoute imposent de relancer l'écouteur.
    let relisten =
        matches!(action, HostAction::Enable(_) | HostAction::Bind(_)) || app.listener.is_none();
    let result = match action {
        HostAction::Enable(on) => {
            settings.enabled = on;
            Ok(())
        }
        HostAction::AllowFiles(on) => {
            settings.allow_files = on;
            Ok(())
        }
        HostAction::Bind(bind) => {
            settings.bind = bind;
            Ok(())
        }
        HostAction::SetRole(id, role) => {
            settings.set_role(&id, role);
            Ok(())
        }
        HostAction::Revoke(id) => {
            settings.revoke(&id);
            Ok(())
        }
        HostAction::RevokeAll => {
            settings.revoke_all();
            Ok(())
        }
        HostAction::NewCode(label, role) => settings.add_code(&label, role).map(|code| {
            app.revealed_code = Some(Revealed { label, role, code });
        }),
    };
    let saved = result.and_then(|()| app.manager.update_global(|g| g.remote = settings));
    match saved {
        Ok(()) if relisten => app.restart_listener(),
        Ok(()) => {}
        Err(e) => app.toast_error(e.to_string()),
    }
}

fn code_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(revealed) = app.revealed_code.as_ref() else {
        return;
    };
    let (label, role, code) = (revealed.label.clone(), revealed.role, revealed.code.clone());
    let mut open = true;
    let mut close = false;
    egui::Window::new("Code de connexion")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("Code pour « {label} » —"));
                theme::badge(ui, role.label(), role_color(role));
            });
            ui.label(
                RichText::new(role.description())
                    .small()
                    .color(theme::MUTED),
            );
            ui.label("À saisir sur l'autre PC (Paramètres → Se connecter à un autre PC) :");
            ui.add_space(6.0);
            ui.label(
                RichText::new(&code)
                    .monospace()
                    .size(30.0)
                    .color(theme::ACCENT),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new("⚠ Il ne sera plus jamais affiché : MCSM n'en garde qu'un hachage.")
                    .color(theme::WARN),
            );
            ui.horizontal(|ui| {
                if ui.button("Copier").clicked() {
                    ui.ctx().copy_text(code.clone());
                }
                if ui.add(theme::primary("C'est noté")).clicked() {
                    close = true;
                }
            });
        });
    if close || !open {
        app.revealed_code = None;
    }
}

/// Carte « se connecter à un autre PC ».
pub fn hosts_card(app: &mut App, ui: &mut egui::Ui) {
    let forms = &mut app.settings.remote;
    forms.probe.poll();
    forms.pairing.poll();
    let mut connect: Option<String> = None;
    let mut forget: Option<String> = None;
    let paired = match &forms.pairing {
        Remote::Ready(p) => Some(p.clone()),
        Remote::Idle | Remote::Loading(_) | Remote::Failed(_) => None,
    };
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new("🖥 Se connecter à un autre PC")
                .strong()
                .color(theme::ACCENT),
        );
        for p in &app.profiles.hosts {
            ui.horizontal(|ui| {
                theme::badge(ui, &p.name, theme::ACCENT_2);
                if let Some(role) = p.role {
                    theme::badge(ui, role.label(), role_color(role));
                }
                ui.label(RichText::new(&p.address).monospace());
                ui.label(
                    RichText::new(p.fingerprint.chars().take(19).collect::<String>())
                        .small()
                        .color(theme::MUTED),
                )
                .on_hover_text(&p.fingerprint);
                if ui.add(theme::primary("Gérer")).clicked() {
                    connect = Some(p.name.clone());
                }
                if ui.small_button("Oublier").clicked() {
                    forget = Some(p.name.clone());
                }
            });
        }
        if app.profiles.hosts.is_empty() {
            ui.label(RichText::new("Aucun hôte mémorisé.").color(theme::MUTED));
        }
        ui.separator();
        ui.label(RichText::new("Ajouter un hôte").strong());
        add_host_form(&mut app.settings.remote, ui);
    });
    if let Some(profile) = paired {
        let name = profile.name.clone();
        app.profiles.upsert(profile);
        app.settings.remote = RemoteForms::default();
        save_profiles(app);
        app.toast(format!(
            "Hôte « {name} » appairé — le code n'est pas conservé, seulement son jeton haché"
        ));
        connect = Some(name);
    }
    if let Some(name) = forget {
        app.profiles.hosts.retain(|p| p.name != name);
        save_profiles(app);
        if app.target.is_remote() && app.target.label() == name {
            app.set_target(crate::target::Target::Local(Arc::clone(&app.manager)));
        }
    }
    if let Some(name) = connect {
        app.connect_profile(&name);
        app.page = Page::Servers;
    }
}

fn add_host_form(forms: &mut RemoteForms, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label("Adresse");
        ui.add(
            egui::TextEdit::singleline(&mut forms.address)
                .hint_text("192.168.1.20 ou pc-salon.local[:port]")
                .desired_width(260.0),
        );
        let can = !forms.address.trim().is_empty() && !forms.probe.is_loading();
        if ui
            .add_enabled(can, egui::Button::new("1. Vérifier l'hôte"))
            .clicked()
        {
            let address = forms.address.trim().to_owned();
            forms.probed_for.clone_from(&address);
            forms.fp_checked = false;
            forms.probe = Remote::load(ui.ctx(), move || {
                Client::probe(&address).map_err(|e| e.to_string())
            });
        }
    });
    match &forms.probe {
        Remote::Loading(_) => {
            ui.spinner();
        }
        Remote::Failed(e) => {
            ui.label(RichText::new(e).color(theme::ERR));
        }
        Remote::Idle => {}
        Remote::Ready((host, fp)) => {
            let (host, fp) = (host.clone(), fp.clone());
            egui::Frame::new()
                .stroke(Stroke::new(1.0, theme::WARN))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.label(format!("Hôte « {host} » — empreinte :"));
                    ui.label(RichText::new(&fp).monospace().color(theme::WARN));
                    ui.label(
                        RichText::new("Vérifie qu'elle est identique à celle affichée dans Paramètres sur l'hôte : \
si elle diffère, quelqu'un s'intercale peut-être entre les deux PC.")
                            .small()
                            .color(theme::MUTED),
                    );
                    ui.checkbox(
                        &mut forms.fp_checked,
                        "J'ai comparé : l'empreinte est identique à celle de l'hôte",
                    );
                });
            ui.horizontal(|ui| {
                ui.label("Nom");
                ui.add(
                    egui::TextEdit::singleline(&mut forms.name)
                        .hint_text(host.as_str())
                        .desired_width(140.0),
                );
                ui.label("Code");
                ui.add(
                    egui::TextEdit::singleline(&mut forms.code)
                        .hint_text("XXXX-XXXX-XXXX-XXXX")
                        .font(egui::TextStyle::Monospace)
                        .desired_width(200.0),
                );
                let ready = forms.fp_checked
                    && remote::normalize_code(&forms.code).len() == 16
                    && !forms.pairing.is_loading();
                if ui
                    .add_enabled(ready, theme::primary("2. Appairer"))
                    .clicked()
                {
                    let (name, address, code) = (
                        forms.name.clone(),
                        forms.probed_for.clone(),
                        std::mem::take(&mut forms.code),
                    );
                    forms.pairing = Remote::load(ui.ctx(), move || {
                        Client::pair(&name, &address, &code, Some(&fp)).map_err(|e| e.to_string())
                    });
                }
            });
        }
    }
    match &forms.pairing {
        Remote::Loading(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Dérivation du jeton (Argon2id) et connexion…");
            });
        }
        Remote::Failed(e) => {
            ui.label(RichText::new(e).color(theme::ERR));
        }
        Remote::Idle | Remote::Ready(_) => {}
    }
}

fn save_profiles(app: &mut App) {
    if let Err(e) = app.profiles.save(app.manager.paths()) {
        app.toast_error(e.to_string());
    }
}
