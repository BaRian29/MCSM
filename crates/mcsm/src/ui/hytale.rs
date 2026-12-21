//! Éléments d'interface propres aux serveurs Hytale : authentification, options de lancement,
//! mise à jour et ajout de mods `.zip`.

use base64::Engine as _;
use eframe::egui::{self, RichText, Stroke};
use mcsm_core::control::Request;
use mcsm_core::hytale::{self, AuthStatus};
use mcsm_core::model::{HYTALE_DEFAULT_PORT, HytaleAuth, Launch, ServerSummary};
use mcsm_core::{tr, trf};

use super::{App, theme};

/// Options de lancement Hytale en cours d'édition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HytaleForm {
    pub port: u16,
    pub auth: HytaleAuth,
    pub backup_minutes: u32,
}

impl HytaleForm {
    /// Lit les options depuis la configuration (`None` si ce n'est pas un serveur Hytale).
    pub fn from_launch(launch: &Launch) -> Option<Self> {
        match launch {
            Launch::Hytale {
                port,
                auth,
                backup_minutes,
                ..
            } => Some(Self {
                port: *port,
                auth: *auth,
                backup_minutes: backup_minutes.unwrap_or(0),
            }),
            Launch::Jar { .. } | Launch::ArgsFile { .. } | Launch::Horizon { .. } => None,
        }
    }
}

/// Action demandée depuis la carte Hytale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HytaleAction {
    Save,
    Update,
}

/// Bandeau d'authentification affiché au-dessus de la console.
pub fn auth_banner(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let Some(detail) = app.server_view.detail.value.as_ref() else {
        return;
    };
    let alive = s.state.is_alive();
    let authenticated = matches!(
        detail.config.launch,
        Launch::Hytale {
            auth: HytaleAuth::Authenticated,
            ..
        }
    );
    // L'hôte peut être distant : l'URL est revalidée ici (https vers hytale.com uniquement).
    if let Some(url) = detail.auth_url.as_deref().and_then(hytale::device_url) {
        let mut copied = false;
        theme::card()
            .stroke(Stroke::new(1.0, theme::WARN))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(tr!(
                        "🔑 Autorisation Hytale en attente",
                        "🔑 Hytale authorization pending"
                    ))
                    .strong()
                    .color(theme::WARN),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr!(
                        "Ouvre ce lien, connecte-toi à ton compte Hytale et approuve (15 min) :",
                        "Open this link, sign in to your Hytale account and approve (15 min):"
                    ));
                    copied = super::device_link(ui, url);
                });
            });
        if copied {
            app.toast(tr!(
                "Adresse d'autorisation copiée",
                "Authorization address copied"
            ));
        }
        ui.add_space(6.0);
    } else if alive && authenticated {
        status_row(app, ui, s, detail.auth_status.unwrap_or_default());
        ui.add_space(4.0);
    }
}

fn login(app: &mut App, s: &ServerSummary) {
    let server = s.id.0.clone();
    app.act(
        tr!(
            "Authentification demandée — le lien va s'afficher",
            "Authentication requested — the link will appear"
        ),
        move |t| t.call(Request::HytaleLogin { server }).map(drop),
        |app, _| app.server_view_invalidate(),
    );
}

/// Ligne d'état de l'authentification (serveur démarré, pas d'autorisation en cours).
fn status_row(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, status: AuthStatus) {
    let can_login = app.can("hytale_login");
    let muted = |t: &str| RichText::new(t).small().color(theme::MUTED);
    match status {
        AuthStatus::Saved => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!("✔ Serveur authentifié", "✔ Server authenticated"))
                        .color(theme::OK),
                );
                ui.label(muted(tr!(
                    "identifiants enregistrés chiffrés (auth.enc), rien à refaire au redémarrage",
                    "credentials saved encrypted (auth.enc), nothing to redo on restart"
                )));
                if can_login
                    && ui
                        .small_button(tr!("Se reconnecter", "Sign in again"))
                        .clicked()
                {
                    login(app, s);
                }
            });
        }
        AuthStatus::MemoryOnly => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!(
                        "⚠ Authentifié, mais pas encore enregistré",
                        "⚠ Authenticated, but not saved yet"
                    ))
                    .color(theme::WARN),
                );
                if app.can("send_command")
                    && ui
                        .small_button(tr!("Enregistrer les identifiants", "Save credentials"))
                        .clicked()
                {
                    let id = s.id.0.clone();
                    app.act(
                        tr!("Enregistrement demandé", "Save requested"),
                        move |t| t.send_command(&id, hytale::PERSIST_COMMAND),
                        |_, _| {},
                    );
                }
            });
        }
        AuthStatus::SaveFailed => {
            theme::card()
                .stroke(Stroke::new(1.0, theme::ERR))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(tr!("✖ Hytale n'arrive pas à enregistrer les identifiants", "✖ Hytale cannot save the credentials"))
                            .strong()
                            .color(theme::ERR),
                    );
                    ui.label(
                        tr!("Le serveur chiffre auth.enc avec un identifiant de la machine et n'en trouve pas \
(« Failed to get hardware UUID »). Le serveur reste authentifié jusqu'à son arrêt, mais il faudra \
se reconnecter au prochain démarrage.", "The server encrypts auth.enc with a machine identifier and cannot find one \
(“Failed to get hardware UUID”). The server stays authenticated until it stops, but you will have \
to sign in again on next start."),
                    );
                    ui.label(muted(
                        tr!("Vérifie que /etc/machine-id existe et n'est pas vide (sinon : sudo systemd-machine-id-setup, ou sans systemd : sudo dbus-uuidgen --ensure=/etc/machine-id), \
puis redémarre le serveur et reconnecte-le une dernière fois.", "Check that /etc/machine-id exists and is not empty (otherwise: sudo systemd-machine-id-setup, or without systemd: sudo dbus-uuidgen --ensure=/etc/machine-id), \
then restart the server and sign it in one last time."),
                    ));
                });
        }
        AuthStatus::Unknown | AuthStatus::NeedsLogin | AuthStatus::Pending => {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(can_login, egui::Button::new(tr!("🔑 Authentifier le serveur", "🔑 Authenticate the server")))
                    .on_hover_text(
                        tr!("Envoie « auth login device » ; une fois l'autorisation accordée, MCSM envoie \
« auth persistence Encrypted » pour que le serveur s'en souvienne.", "Sends “auth login device”; once authorization is granted, MCSM sends \
“auth persistence Encrypted” so the server remembers it."),
                    )
                    .clicked()
                {
                    login(app, s);
                }
                let hint = if status == AuthStatus::NeedsLogin {
                    tr!("Le serveur n'est pas authentifié : les joueurs ne peuvent pas se connecter.", "The server is not authenticated: players cannot join.")
                } else {
                    tr!("À faire une seule fois : les identifiants sont ensuite enregistrés.", "Only needed once: the credentials are then saved.")
                };
                ui.label(muted(hint));
            });
        }
    }
}

/// Carte « Lancement Hytale » de l'onglet Configuration.
pub fn config_card(
    ui: &mut egui::Ui,
    form: &mut HytaleForm,
    alive: bool,
    actions: &mut Vec<HytaleAction>,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Hytale").strong().color(theme::ACCENT));
        egui::Grid::new("hytale-launch")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label(tr!("Port UDP (QUIC)", "UDP port (QUIC)"));
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut form.port).range(1..=65535));
                    if form.port != HYTALE_DEFAULT_PORT && ui.small_button(tr!("défaut", "default")).clicked() {
                        form.port = HYTALE_DEFAULT_PORT;
                    }
                    ui.label(
                        RichText::new(tr!("à ouvrir en UDP sur le pare-feu / la box", "to open over UDP on the firewall / router"))
                            .small()
                            .color(theme::MUTED),
                    );
                });
                ui.end_row();
                ui.label(tr!("Authentification", "Authentication"));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut form.auth, HytaleAuth::Authenticated, tr!("Comptes Hytale", "Hytale accounts"));
                    ui.radio_value(&mut form.auth, HytaleAuth::Offline, tr!("Hors ligne (LAN / tests)", "Offline (LAN / testing)"));
                });
                ui.end_row();
                ui.label(tr!("Sauvegardes intégrées", "Built-in backups"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut form.backup_minutes)
                            .range(0..=1440)
                            .suffix(" min"),
                    );
                    ui.label(
                        RichText::new(tr!("0 = désactivées (dossier hytale-backups/)", "0 = disabled (hytale-backups/ folder)"))
                            .small()
                            .color(theme::MUTED),
                    );
                });
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui.add(theme::primary(tr!("Enregistrer", "Save"))).clicked() {
                actions.push(HytaleAction::Save);
            }
            if ui
                .add_enabled(!alive, egui::Button::new(tr!("⬇ Mettre à jour Hytale", "⬇ Update Hytale")))
                .on_hover_text(tr!("Télécharge la dernière version du canal (serveur arrêté). Configs, mondes et mods sont conservés.", "Downloads the latest version of the channel (server stopped). Configs, worlds and mods are kept."))
                .on_disabled_hover_text(tr!("Arrête le serveur d'abord", "Stop the server first"))
                .clicked()
            {
                actions.push(HytaleAction::Update);
            }
        });
        ui.label(
            RichText::new(trf!(
                "Java 25 requis · réglages du jeu dans {} ci-dessous · mondes : universe/worlds/<monde>/config.json", "Java 25 required · game settings in {} below · worlds: universe/worlds/<world>/config.json",
                hytale::CONFIG
            ))
            .small()
            .color(theme::MUTED),
        );
    });
}

/// Applique une action de la carte Hytale.
pub fn apply(app: &mut App, s: &ServerSummary, form: Option<&HytaleForm>, action: HytaleAction) {
    let server = s.id.0.clone();
    match action {
        HytaleAction::Save => {
            let Some(f) = form else { return };
            let request = Request::ConfigureHytale {
                server,
                port: Some(f.port),
                auth_mode: Some(f.auth),
                backup_minutes: Some(f.backup_minutes),
            };
            app.act(
                tr!(
                    "Options Hytale enregistrées (au prochain démarrage)",
                    "Hytale options saved (applied on next start)"
                ),
                move |t| t.call(request).map(drop),
                |app, ok| {
                    if ok {
                        app.server_view_invalidate();
                    }
                },
            );
        }
        HytaleAction::Update => {
            app.target.spawn(Request::UpdateHytale { server });
            app.toast(tr!(
                "Mise à jour lancée — suis la tâche en bas (une autorisation peut être demandée)",
                "Update started — follow the job at the bottom (an authorization may be requested)"
            ));
        }
    }
}

/// Bouton « Ajouter un fichier… » : choisit des `.jar`/`.zip` et les envoie à l'hôte.
pub fn add_files_button(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if !ui
        .add_enabled(
            app.can("add_content_file"),
            egui::Button::new(tr!("+ Ajouter un fichier…", "+ Add a file…")),
        )
        .on_hover_text(tr!(
            "Mods Hytale (.zip/.jar, ex. CurseForge) ou mods/plugins Minecraft (.jar)",
            "Hytale mods (.zip/.jar, e.g. CurseForge) or Minecraft mods/plugins (.jar)"
        ))
        .clicked()
    {
        return;
    }
    let Some(paths) = rfd::FileDialog::new()
        .add_filter("Mods / plugins", &["jar", "zip"])
        .pick_files()
    else {
        return;
    };
    // Lecture puis envoi en tâche de fond, visible dans la barre des tâches.
    let sent = paths.len();
    for path in paths {
        let server = s.id.0.clone();
        app.act_long(
            "",
            move |t| {
                let file = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let bytes = std::fs::read(&path)
                    .map_err(|e| mcsm_core::Error::Invalid(trf!("{file} : {e}", "{file}: {e}")))?;
                // Échec affiché par la tâche correspondante.
                let _ = t.call_long(Request::AddContentFile {
                    server,
                    file,
                    data_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
                });
                Ok(())
            },
            |app, _| app.server_view_invalidate(),
        );
    }
    app.toast(trf!(
        "{sent} fichier(s) en cours d'ajout",
        "{sent} file(s) being added"
    ));
}
