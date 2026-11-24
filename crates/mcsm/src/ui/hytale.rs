//! Éléments d'interface propres aux serveurs Hytale : authentification, options de lancement,
//! mise à jour et ajout de mods `.zip`.

use base64::Engine as _;
use eframe::egui::{self, RichText, Stroke};
use mcsm_core::control::Request;
use mcsm_core::hytale::{self, AuthStatus};
use mcsm_core::manager::ServerDetail;
use mcsm_core::model::{HYTALE_DEFAULT_PORT, HytaleAuth, Launch, ServerSummary};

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
            Launch::Jar { .. } | Launch::ArgsFile { .. } => None,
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
pub fn auth_banner(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, detail: &ServerDetail) {
    let alive = s.state.is_alive();
    let authenticated = matches!(
        detail.config.launch,
        Launch::Hytale {
            auth: HytaleAuth::Authenticated,
            ..
        }
    );
    // L'hôte peut être distant : l'URL est revalidée ici (https vers hytale.com uniquement).
    if let Some(url) = detail
        .auth_url
        .as_deref()
        .and_then(hytale::device_url)
        .map(str::to_owned)
    {
        let url = &url;
        let mut copied = false;
        theme::card()
            .stroke(Stroke::new(1.0, theme::WARN))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("🔑 Autorisation Hytale en attente")
                        .strong()
                        .color(theme::WARN),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        "Ouvre ce lien, connecte-toi à ton compte Hytale et approuve (15 min) :",
                    );
                    copied = super::device_link(ui, url);
                });
            });
        if copied {
            app.toast("Adresse d'autorisation copiée");
        }
        ui.add_space(6.0);
    } else if alive && authenticated {
        status_row(app, ui, s, detail.auth_status.unwrap_or_default());
        ui.add_space(4.0);
    }
}

fn login(app: &mut App, s: &ServerSummary) {
    let r = app
        .target
        .call(Request::HytaleLogin {
            server: s.id.0.clone(),
        })
        .map(drop);
    app.server_view_invalidate();
    app.report("Authentification demandée — le lien va s'afficher", r);
}

/// Ligne d'état de l'authentification (serveur démarré, pas d'autorisation en cours).
fn status_row(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary, status: AuthStatus) {
    let can_login = app.can("hytale_login");
    let muted = |t: &str| RichText::new(t).small().color(theme::MUTED);
    match status {
        AuthStatus::Saved => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("✔ Serveur authentifié").color(theme::OK));
                ui.label(muted(
                    "identifiants enregistrés chiffrés (auth.enc), rien à refaire au redémarrage",
                ));
                if can_login && ui.small_button("Se reconnecter").clicked() {
                    login(app, s);
                }
            });
        }
        AuthStatus::MemoryOnly => {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("⚠ Authentifié, mais pas encore enregistré").color(theme::WARN),
                );
                if app.can("send_command")
                    && ui.small_button("Enregistrer les identifiants").clicked()
                {
                    let r = app.target.send_command(&s.id.0, hytale::PERSIST_COMMAND);
                    app.report("Enregistrement demandé", r);
                }
            });
        }
        AuthStatus::SaveFailed => {
            theme::card()
                .stroke(Stroke::new(1.0, theme::ERR))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("✖ Hytale n'arrive pas à enregistrer les identifiants")
                            .strong()
                            .color(theme::ERR),
                    );
                    ui.label(
                        "Le serveur chiffre auth.enc avec un identifiant de la machine et n'en trouve pas \
(« Failed to get hardware UUID »). Le serveur reste authentifié jusqu'à son arrêt, mais il faudra \
se reconnecter au prochain démarrage.",
                    );
                    ui.label(muted(if cfg!(windows) {
                        "Vérifie que le service « Windows Management Instrumentation » fonctionne (identifiant \
matériel), puis redémarre le serveur et reconnecte-le une dernière fois."
                    } else {
                        "Vérifie que /etc/machine-id existe et n'est pas vide (sinon : sudo systemd-machine-id-setup), \
puis redémarre le serveur et reconnecte-le une dernière fois."
                    }));
                });
        }
        AuthStatus::Unknown | AuthStatus::NeedsLogin | AuthStatus::Pending => {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(can_login, egui::Button::new("🔑 Authentifier le serveur"))
                    .on_hover_text(
                        "Envoie « auth login device » ; une fois l'autorisation accordée, MCSM envoie \
« auth persistence Encrypted » pour que le serveur s'en souvienne.",
                    )
                    .clicked()
                {
                    login(app, s);
                }
                let hint = if status == AuthStatus::NeedsLogin {
                    "Le serveur n'est pas authentifié : les joueurs ne peuvent pas se connecter."
                } else {
                    "À faire une seule fois : les identifiants sont ensuite enregistrés."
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
                ui.label("Port UDP (QUIC)");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut form.port).range(1..=65535));
                    if form.port != HYTALE_DEFAULT_PORT && ui.small_button("défaut").clicked() {
                        form.port = HYTALE_DEFAULT_PORT;
                    }
                    ui.label(
                        RichText::new("à ouvrir en UDP sur le pare-feu / la box")
                            .small()
                            .color(theme::MUTED),
                    );
                });
                ui.end_row();
                ui.label("Authentification");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut form.auth, HytaleAuth::Authenticated, "Comptes Hytale");
                    ui.radio_value(&mut form.auth, HytaleAuth::Offline, "Hors ligne (LAN / tests)");
                });
                ui.end_row();
                ui.label("Sauvegardes intégrées");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut form.backup_minutes)
                            .range(0..=1440)
                            .suffix(" min"),
                    );
                    ui.label(
                        RichText::new("0 = désactivées (dossier hytale-backups/)")
                            .small()
                            .color(theme::MUTED),
                    );
                });
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui.add(theme::primary("Enregistrer")).clicked() {
                actions.push(HytaleAction::Save);
            }
            if ui
                .add_enabled(!alive, egui::Button::new("⬇ Mettre à jour Hytale"))
                .on_hover_text("Télécharge la dernière version du canal (serveur arrêté). Configs, mondes et mods sont conservés.")
                .on_disabled_hover_text("Arrête le serveur d'abord")
                .clicked()
            {
                actions.push(HytaleAction::Update);
            }
        });
        ui.label(
            RichText::new(format!(
                "Java 25 requis · réglages du jeu dans {} ci-dessous · mondes : universe/worlds/<monde>/config.json",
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
            let r = app
                .target
                .call(Request::ConfigureHytale {
                    server,
                    port: Some(f.port),
                    auth_mode: Some(f.auth),
                    backup_minutes: Some(f.backup_minutes),
                })
                .map(drop);
            app.server_view_invalidate();
            app.report("Options Hytale enregistrées (au prochain démarrage)", r);
        }
        HytaleAction::Update => {
            app.target.spawn(Request::UpdateHytale { server });
            app.toast(
                "Mise à jour lancée — suis la tâche en bas (une autorisation peut être demandée)",
            );
        }
    }
}

/// Bouton « Ajouter un fichier… » : choisit des `.jar`/`.zip` et les envoie à l'hôte.
pub fn add_files_button(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if !ui
        .add_enabled(
            app.can("add_content_file"),
            egui::Button::new("+ Ajouter un fichier…"),
        )
        .on_hover_text("Mods Hytale (.zip/.jar, ex. CurseForge) ou mods/plugins Minecraft (.jar)")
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
    // Lecture locale immédiate ; l'envoi (éventuellement distant) part en tâche de fond,
    // visible dans la barre des tâches avec son éventuelle erreur.
    let mut sent = 0_usize;
    for path in &paths {
        let file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match std::fs::read(path) {
            Ok(bytes) => {
                app.target.spawn(Request::AddContentFile {
                    server: s.id.0.clone(),
                    file,
                    data_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
                });
                sent = sent.saturating_add(1);
            }
            Err(e) => app.toast_error(format!("{file} : {e}")),
        }
    }
    if sent > 0 {
        app.server_view_invalidate();
        app.toast(format!("{sent} fichier(s) en cours d'ajout"));
    }
}
