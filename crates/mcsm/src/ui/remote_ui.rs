//! Cartes « Accès à distance » : ce PC comme hôte, et connexion à d'autres PC.

use mcsm_core::{audit, tr, trf};
use std::net::{SocketAddr, UdpSocket};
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

/// Ligne « en écoute » : l'adresse que l'autre PC doit saisir. Une écoute sur la boucle locale
/// n'est joignable que depuis ce PC : on ne propose alors pas l'IP du réseau local.
fn listening_status(listen: SocketAddr, lan: impl FnOnce() -> Option<String>) -> String {
    // `::ffff:127.0.0.1` est la boucle locale : Rust ne le voit qu'une fois ramené à l'IPv4.
    let ip = listen.ip().to_canonical();
    if ip.is_loopback() {
        return trf!(
            "● en écoute sur {listen} — ce PC seulement : mets 0.0.0.0:{} dans « Écoute » pour les autres PC",
            "● listening on {listen} — this PC only: set Listen to 0.0.0.0:{} for other PCs",
            listen.port()
        );
    }
    let addr = if ip.is_unspecified() {
        let lan = lan().unwrap_or_else(|| tr!("<IP de ce PC>", "<this PC's IP>").to_owned());
        format!("{lan}:{}", listen.port())
    } else {
        // `SocketAddr` met les crochets autour d'une IPv6.
        listen.to_string()
    };
    trf!(
        "● en écoute — adresse à saisir sur l'autre PC : {addr}",
        "● listening — address to enter on the other PC: {addr}"
    )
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
        ui.label(RichText::new(tr!("⇄ Ce PC comme hôte", "⇄ This PC as host")).strong().color(theme::ACCENT));
        ui.label(
            tr!("Autorise d'autres PC équipés de MCSM à gérer les serveurs d'ici. Connexion chiffrée (TLS) ; chaque PC reçoit son propre code, avec un rôle, et seul son hachage est conservé.", "Lets other PCs running MCSM manage the servers here. Encrypted connection (TLS); each PC gets its own code, with a role, and only its hash is kept."),
        );
        let mut enabled = settings.enabled;
        if ui.checkbox(&mut enabled, tr!("Activer l'accès à distance", "Enable remote access")).changed() {
            action = Some(HostAction::Enable(enabled));
        }
        let mut files = settings.allow_files;
        if ui
            .checkbox(&mut files, tr!("Autoriser la modification des fichiers à distance (codes Admin)", "Allow remote file editing (Admin codes)"))
            .on_hover_text(tr!("Configs de mods, server.properties, ops.json… Chaque version écrasée est gardée dans l'historique des sauvegardes.", "Mod configs, server.properties, ops.json… Every overwritten version is kept in the backup history."))
            .changed()
        {
            action = Some(HostAction::AllowFiles(files));
        }
        let mut migration = settings.allow_migration;
        if ui.add_enabled(settings.allow_files, egui::Checkbox::new(&mut migration,
            tr!("Autoriser les transferts de serveurs (codes Admin)", "Allow server transfers (Admin codes)")))
            .on_disabled_hover_text(tr!("Autorise d’abord la modification des fichiers à distance.", "Allow remote file editing first."))
            .changed()
        {
            action = Some(HostAction::AllowMigration(migration));
        }
        if migration && settings.allow_files {
            ui.label(RichText::new(tr!(
                "Les administrateurs peuvent copier les serveurs arrêtés, y compris les mondes et les secrets éventuels de plugins. Désactive cette option après le transfert.",
                "Admins can copy stopped servers, including worlds and any plugin secrets. Turn this off after the transfer."
            )).small().color(theme::WARN));
        }
        let mut admin_internet = settings.admin_from_internet;
        if ui
            .checkbox(
                &mut admin_internet,
                tr!(
                    "Accepter les codes Admin depuis Internet (déconseillé)",
                    "Accept Admin codes from the Internet (not recommended)"
                ),
            )
            .on_hover_text(tr!(
                "Désactivé : un code Admin ne fonctionne que depuis le réseau local ou un VPN (Tailscale, WireGuard). Un code Admin divulgué ne suffit alors pas à prendre le contrôle de ce PC depuis Internet. Les codes Lecture et Opérateur fonctionnent partout.",
                "Disabled: an Admin code only works from the local network or a VPN (Tailscale, WireGuard), so a leaked Admin code is not enough to take control of this PC from the Internet. Viewer and Operator codes work everywhere."
            ))
            .changed()
        {
            action = Some(HostAction::AdminFromInternet(admin_internet));
        }
        status_grid(app, ui, &settings, &mut action);
        ui.separator();
        codes_table(ui, &settings, &mut action);
        new_code_form(&mut app.settings.remote, ui, &mut action);
        journal(app, ui);
        ui.label(
            RichText::new(tr!("Ouvrir le port sur ta box est possible : connexion chiffrée en TLS 1.3, blocage progressif des adresses qui se trompent, et les codes Admin restent limités au réseau local et aux VPN. Donne aux amis des codes Lecture ou Opérateur, et surveille le journal des connexions.", "Opening the port on your router is possible: TLS 1.3 encryption, progressive blocking of addresses that guess wrong, and Admin codes stay limited to the local network and VPNs. Give friends Viewer or Operator codes, and keep an eye on the connection log."))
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
            ui.label(tr!("Écoute", "Listen"));
            ui.horizontal(|ui| {
                if let Some(bind) = app.settings.remote.bind.as_mut() {
                    ui.add(egui::TextEdit::singleline(bind).desired_width(180.0));
                    if *bind != settings.bind && ui.button(tr!("Appliquer", "Apply")).clicked() {
                        *action = Some(HostAction::Bind(bind.clone()));
                    }
                }
            });
            ui.end_row();
            ui.label(tr!("État", "Status"));
            match (&app.listener, &app.listener_error) {
                (Some(l), _) => {
                    ui.label(RichText::new(listening_status(l.addr, lan_ip)).color(theme::OK));
                }
                (None, Some(e)) => {
                    ui.label(RichText::new(e).color(theme::ERR));
                }
                (None, None) => {
                    ui.label(RichText::new(tr!("désactivé", "disabled")).color(theme::MUTED));
                }
            }
            ui.end_row();
            ui.label(tr!("Empreinte", "Fingerprint"));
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
        ui.label(
            RichText::new(trf!("Codes d'accès ({})", "Access codes ({})", codes.len())).strong(),
        );
        if !codes.is_empty()
            && ui
                .add(theme::danger(tr!("Tout révoquer", "Revoke all")))
                .clicked()
        {
            *action = Some(HostAction::RevokeAll);
        }
    });
    if codes.is_empty() {
        ui.label(
            RichText::new(tr!(
                "Aucun code : personne ne peut se connecter.",
                "No code: nobody can connect."
            ))
            .color(theme::WARN),
        );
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
                if ui.small_button(tr!("Révoquer", "Revoke")).clicked() {
                    *action = Some(HostAction::Revoke(c.id.clone()));
                }
                ui.end_row();
            }
        });
}

fn new_code_form(forms: &mut RemoteForms, ui: &mut egui::Ui, action: &mut Option<HostAction>) {
    ui.horizontal(|ui| {
        ui.label(tr!("Nouveau code", "New code"));
        ui.add(
            egui::TextEdit::singleline(&mut forms.new_label)
                .hint_text(tr!("pour qui ? ex. PC de Léo", "for whom? e.g. Leo's PC"))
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
        if ui
            .add_enabled(ready, theme::primary(tr!("Générer", "Generate")))
            .clicked()
        {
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
    AllowMigration(bool),
    AdminFromInternet(bool),
    Bind(String),
    NewCode(String, Role),
    SetRole(String, Role),
    Revoke(String),
    RevokeAll,
}

impl HostAction {
    /// Applique l'action aux réglages (un nouveau code passe par `add_access_code`).
    fn apply(self, settings: &mut HostSettings) {
        match self {
            Self::Enable(on) => settings.enabled = on,
            Self::AllowFiles(on) => settings.allow_files = on,
            Self::AllowMigration(on) => settings.allow_migration = on,
            Self::AdminFromInternet(on) => settings.admin_from_internet = on,
            Self::Bind(bind) => settings.bind = bind,
            Self::SetRole(id, role) => {
                settings.set_role(&id, role);
            }
            Self::Revoke(id) => {
                settings.revoke(&id);
            }
            Self::RevokeAll => settings.revoke_all(),
            Self::NewCode(..) => {}
        }
    }

    /// Opération et résumé pour le journal des actions (jamais le code lui-même).
    fn describe(&self) -> (&'static str, String) {
        match self {
            Self::Enable(on) => ("host_settings", format!("enabled={on}")),
            Self::AllowFiles(on) => ("host_settings", format!("allow_files={on}")),
            Self::AllowMigration(on) => ("host_settings", format!("allow_migration={on}")),
            Self::AdminFromInternet(on) => ("host_settings", format!("admin_from_internet={on}")),
            Self::Bind(bind) => ("host_settings", format!("bind={bind}")),
            Self::NewCode(label, role) => ("new_code", format!("{label} ({})", role.label())),
            Self::SetRole(id, role) => ("set_code_role", format!("{id} → {}", role.label())),
            Self::Revoke(id) => ("revoke_code", id.clone()),
            Self::RevokeAll => ("revoke_code", tr!("tous", "all").to_owned()),
        }
    }
}

fn apply_host(app: &mut App, action: HostAction) {
    // Les sessions relisent les codes à chaque requête : seuls l'activation et l'adresse
    // d'écoute imposent de relancer l'écouteur.
    let relisten =
        matches!(action, HostAction::Enable(_) | HostAction::Bind(_)) || app.listener.is_none();
    let (op, detail) = action.describe();
    // Toujours appliqué sous le verrou de `config.toml`, sur la configuration relue : un code
    // créé ou révoqué entre-temps par `mcsm host` n'est jamais écrasé.
    let saved = match action {
        HostAction::NewCode(label, role) => app
            .manager
            .add_access_code(&label, role, false)
            .map(|code| app.revealed_code = Some(Revealed { label, role, code })),
        other => app.manager.update_global(|g| other.apply(&mut g.remote)),
    };
    let entry = audit::Entry::now(audit::Origin::Local, op, None, &detail).result(&saved);
    audit::record(app.manager.paths(), &entry);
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
    egui::Window::new(tr!("Code de connexion", "Access code"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(trf!("Code pour « {label} » —", "Code for “{label}” —"));
                theme::badge(ui, role.label(), role_color(role));
            });
            ui.label(
                RichText::new(role.description())
                    .small()
                    .color(theme::MUTED),
            );
            ui.label(tr!(
                "À saisir sur l'autre PC (Paramètres → Se connecter à un autre PC) :",
                "To enter on the other PC (Settings → Connect to another PC):"
            ));
            ui.add_space(6.0);
            ui.label(
                RichText::new(&code)
                    .monospace()
                    .size(30.0)
                    .color(theme::ACCENT),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr!(
                    "⚠ Il ne sera plus jamais affiché : MCSM n'en garde qu'un hachage.",
                    "⚠ It will never be shown again: MCSM only keeps a hash of it."
                ))
                .color(theme::WARN),
            );
            ui.horizontal(|ui| {
                if ui.button(tr!("Copier", "Copy")).clicked() {
                    ui.ctx().copy_text(code.clone());
                }
                if ui
                    .add(theme::primary(tr!("C'est noté", "Got it")))
                    .clicked()
                {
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
            RichText::new(tr!(
                "🖥 Se connecter à un autre PC",
                "🖥 Connect to another PC"
            ))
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
                if ui.add(theme::primary(tr!("Gérer", "Manage"))).clicked() {
                    connect = Some(p.name.clone());
                }
                if ui.small_button(tr!("Oublier", "Forget")).clicked() {
                    forget = Some(p.name.clone());
                }
            });
        }
        if app.profiles.hosts.is_empty() {
            ui.label(
                RichText::new(tr!("Aucun hôte mémorisé.", "No saved host.")).color(theme::MUTED),
            );
        }
        ui.separator();
        ui.label(RichText::new(tr!("Ajouter un hôte", "Add a host")).strong());
        add_host_form(&mut app.settings.remote, ui);
    });
    if let Some(profile) = paired {
        let name = profile.name.clone();
        app.profiles.upsert(profile);
        app.settings.remote = RemoteForms::default();
        save_profiles(app);
        app.toast(trf!(
            "Hôte « {name} » appairé — le code n'est pas conservé, seulement son jeton haché",
            "Host “{name}” paired — the code is not kept, only its hashed token"
        ));
        connect = Some(name);
    }
    if let Some(name) = forget {
        app.profiles.remove(&name);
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

/// Empreinte annoncée par l'hôte, à comparer avant d'envoyer le code.
fn fingerprint_check(forms: &mut RemoteForms, ui: &mut egui::Ui, host: &str, fp: &str) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, theme::WARN))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.label(trf!(
                "Hôte « {host} » — empreinte :",
                "Host “{host}” — fingerprint:"
            ));
            ui.label(RichText::new(fp).monospace().color(theme::WARN));
            ui.label(
                RichText::new(tr!(
                    "Vérifie qu'elle est identique à celle affichée dans Paramètres sur l'hôte : \
si elle diffère, quelqu'un s'intercale peut-être entre les deux PC.",
                    "Check that it matches the one shown in Settings on the host: \
if it differs, someone may be sitting between the two PCs."
                ))
                .small()
                .color(theme::MUTED),
            );
            ui.checkbox(
                &mut forms.fp_checked,
                tr!(
                    "J'ai comparé : l'empreinte est identique à celle de l'hôte",
                    "I compared: the fingerprint matches the host's"
                ),
            );
        });
}

fn add_host_form(forms: &mut RemoteForms, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(tr!("Adresse", "Address"));
        ui.add(
            egui::TextEdit::singleline(&mut forms.address)
                .hint_text(tr!(
                    "192.168.1.20 ou pc-salon.local[:port]",
                    "192.168.1.20 or livingroom-pc.local[:port]"
                ))
                .desired_width(260.0),
        );
        let can = !forms.address.trim().is_empty() && !forms.probe.is_loading();
        if ui
            .add_enabled(
                can,
                egui::Button::new(tr!("1. Vérifier l'hôte", "1. Check the host")),
            )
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
            fingerprint_check(forms, ui, &host, &fp);
            ui.horizontal(|ui| {
                ui.label(tr!("Nom", "Name"));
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
                    .add_enabled(ready, theme::primary(tr!("2. Appairer", "2. Pair")))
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
                ui.label(tr!(
                    "Dérivation du jeton (Argon2id) et connexion…",
                    "Deriving the token (Argon2id) and connecting…"
                ));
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

/// Dernières connexions distantes (réussites, échecs, blocages, refus).
fn journal(app: &App, ui: &mut egui::Ui) {
    let lines = remote::journal_tail(app.manager.paths(), 12);
    egui::CollapsingHeader::new(tr!("Journal des connexions", "Connection log"))
        .id_salt("remote_journal")
        .show(ui, |ui| {
            if lines.is_empty() {
                ui.label(
                    RichText::new(tr!(
                        "Aucune connexion pour l'instant.",
                        "No connection yet."
                    ))
                    .small()
                    .color(theme::MUTED),
                );
            }
            for line in lines.iter().rev() {
                let alert = [
                    "échec",
                    "bloquée",
                    "refusé",
                    "dépassé",
                    "failed",
                    "blocked",
                    "refused",
                    "exceeded",
                ]
                .iter()
                .any(|w| line.contains(w));
                ui.label(RichText::new(line).monospace().small().color(if alert {
                    theme::WARN
                } else {
                    theme::MUTED
                }));
            }
            ui.label(
                RichText::new(
                    remote::journal_path(app.manager.paths())
                        .display()
                        .to_string(),
                )
                .small()
                .color(theme::MUTED),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::listening_status;

    /// Adresse du réseau local que trouverait `lan_ip`.
    const LAN: fn() -> Option<String> = || Some("192.168.1.5".to_owned());

    #[test]
    fn without_a_lan_address_a_placeholder_is_shown() {
        let status = listening_status("0.0.0.0:47830".parse().unwrap(), || None);
        assert!(status.contains(":47830"), "{status}");
    }

    #[test]
    fn a_host_listening_only_on_loopback_does_not_offer_its_lan_address() {
        let status = listening_status("127.0.0.1:47830".parse().unwrap(), LAN);
        assert!(!status.contains("192.168.1.5"), "{status}");
        assert!(status.contains("127.0.0.1:47830"), "{status}");
    }

    #[test]
    fn ipv4_mapped_addresses_are_treated_like_their_ipv4_form() {
        let status = listening_status("[::ffff:127.0.0.1]:47830".parse().unwrap(), LAN);
        assert!(!status.contains("192.168.1.5"), "{status}");
        assert!(status.contains("0.0.0.0:47830"), "boucle locale : {status}");
        let status = listening_status("[::ffff:0.0.0.0]:47830".parse().unwrap(), LAN);
        assert!(
            status.contains("192.168.1.5:47830"),
            "toutes les adresses : {status}"
        );
    }

    #[test]
    fn a_host_listening_everywhere_offers_its_lan_address() {
        let status = listening_status("0.0.0.0:47830".parse().unwrap(), LAN);
        assert!(status.contains("192.168.1.5:47830"), "{status}");
    }

    #[test]
    fn a_host_bound_to_one_address_offers_that_address() {
        let status = listening_status("10.0.0.7:47830".parse().unwrap(), LAN);
        assert!(status.contains("10.0.0.7:47830"), "{status}");
    }
}
