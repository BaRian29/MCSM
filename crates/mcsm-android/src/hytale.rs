//! Serveurs Hytale : authentification du serveur, options de lancement et mise à jour.
//!
//! Même protocole que l'interface du PC (`hytale_login`, `configure_hytale`, `update_hytale`).
//! Les commandes `auth …` engagent le compte Hytale lié au serveur : l'hôte les réserve aux codes
//! Admin, et l'interface les grise pour les autres rôles.

use egui::{RichText, Stroke};
use mcsm_core::control::Request;
use mcsm_core::hytale::{self, AuthStatus};
use mcsm_core::manager::ServerDetail;
use mcsm_core::model::{HYTALE_DEFAULT_PORT, HYTALE_JAVA, HytaleAuth, Launch};

use crate::host::{Ops, Refresh};
use crate::theme;

/// Mémoire minimale conseillée pour un serveur Hytale (Mio).
pub const MIN_MEMORY_MB: u32 = 4096;

/// URL d'autorisation, seulement si c'est un lien `https://…hytale.com` avec un code « device ».
///
/// L'hôte filtre déjà les logs, mais il peut être distant (ou ancien) : le téléphone ne rend
/// cliquable qu'un lien officiel, jamais un lien collé par un joueur dans le chat.
#[must_use]
pub fn official_url(candidate: &str) -> Option<&str> {
    hytale::device_url(candidate).filter(|url| *url == candidate.trim())
}

/// Lien d'autorisation : bouton qui ouvre le navigateur, et code « device » en clair.
pub fn device_link(ui: &mut egui::Ui, url: &str) {
    if ui
        .add(
            theme::primary("Ouvrir la page d'autorisation")
                .min_size(egui::vec2(ui.available_width(), theme::TOUCH)),
        )
        .clicked()
    {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    if let Some(code) = hytale::user_code(url) {
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::muted("code à vérifier sur la page :"));
            ui.label(RichText::new(code).monospace().strong().size(18.0));
        });
    }
    ui.label(theme::muted(url));
}

/// La commande touche-t-elle au compte Hytale du serveur (`auth …`) ?
#[must_use]
pub fn is_auth_command(command: &str) -> bool {
    command
        .trim()
        .trim_start_matches('/')
        .to_ascii_lowercase()
        .starts_with("auth")
}

/// Bandeau d'authentification au-dessus de la console (serveurs Hytale uniquement).
pub fn auth_banner(
    ui: &mut egui::Ui,
    ops: &mut Ops<'_>,
    server: &str,
    alive: bool,
    detail: &ServerDetail,
) {
    let authenticated = matches!(
        detail.config.launch,
        Launch::Hytale {
            auth: HytaleAuth::Authenticated,
            ..
        }
    );
    let admin = ops.can("hytale_login");
    // Qui approuve le lien lie **son** compte Hytale au serveur : lien et code ne sont montrés
    // qu'aux codes Admin, même si un hôte plus ancien les transmet à tout le monde.
    if let Some(url) = detail
        .auth_url
        .as_deref()
        .and_then(official_url)
        .filter(|_| admin)
    {
        theme::card()
            .stroke(Stroke::new(1.0, theme::WARN))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("🔑 Autorisation Hytale en attente")
                        .strong()
                        .color(theme::WARN),
                );
                ui.label("Connecte-toi à ton compte Hytale et approuve (lien valable 15 min).");
                device_link(ui, url);
            });
        ui.add_space(4.0);
        return;
    }
    if !(alive && authenticated) {
        return;
    }
    let login = |ops: &mut Ops<'_>| {
        ops.send(
            Request::HytaleLogin {
                server: server.to_owned(),
            },
            "Authentification demandée — le lien va s'afficher",
            Refresh::State,
        );
    };
    match detail.auth_status.unwrap_or_default() {
        AuthStatus::Saved => {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("✔ Serveur authentifié").color(theme::OK));
                ui.label(theme::muted("identifiants enregistrés (auth.enc)"));
                if admin && ui.add(theme::button("Se reconnecter")).clicked() {
                    login(ops);
                }
            });
        }
        AuthStatus::MemoryOnly => {
            ui.label(RichText::new("⚠ Authentifié, mais pas encore enregistré").color(theme::WARN));
            // `auth persistence …` est une commande `auth` : réservée aux codes Admin.
            if admin
                && ui
                    .add(theme::button("Enregistrer les identifiants"))
                    .clicked()
            {
                ops.send(
                    Request::SendCommand {
                        server: server.to_owned(),
                        command: hytale::PERSIST_COMMAND.to_owned(),
                        no_wait: true,
                    },
                    "Enregistrement demandé",
                    Refresh::State,
                );
            }
        }
        AuthStatus::SaveFailed => {
            theme::error_card(
                ui,
                "Hytale n'arrive pas à enregistrer les identifiants",
                "auth.enc est chiffré avec l'identifiant de la machine, introuvable. Sur l'hôte : \
                 vérifie /etc/machine-id (sinon sudo systemd-machine-id-setup), redémarre le \
                 serveur puis reconnecte-le une dernière fois.",
            );
        }
        status @ (AuthStatus::Unknown | AuthStatus::NeedsLogin | AuthStatus::Pending) => {
            if ui
                .add_enabled(admin, theme::primary("🔑 Authentifier le serveur"))
                .clicked()
            {
                login(ops);
            }
            ui.label(theme::muted(match (status, admin) {
                (_, false) => "L'authentification du serveur est réservée aux codes Admin.",
                (AuthStatus::NeedsLogin, true) => {
                    "Le serveur n'est pas authentifié : les joueurs ne peuvent pas se connecter."
                }
                (AuthStatus::Unknown | AuthStatus::Pending, true) => {
                    "À faire une seule fois : les identifiants sont ensuite enregistrés."
                }
                // Exclus par le motif `status @ …` ci-dessus.
                (AuthStatus::Saved | AuthStatus::MemoryOnly | AuthStatus::SaveFailed, true) => "",
            }));
        }
    }
    ui.add_space(4.0);
}

/// Options de lancement Hytale en cours d'édition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HytaleForm {
    pub port: u16,
    pub auth: HytaleAuth,
    pub backup_minutes: u32,
}

impl HytaleForm {
    /// Lit les options depuis la configuration (`None` si ce n'est pas un serveur Hytale).
    #[must_use]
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

/// Carte « Hytale » de l'onglet Config.
pub fn config_card(
    ui: &mut egui::Ui,
    form: &mut HytaleForm,
    ops: &mut Ops<'_>,
    server: &str,
    alive: bool,
) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Hytale").strong().color(theme::ACCENT));
        ui.label("Port UDP (QUIC)");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut form.port).range(1..=65_535));
            if form.port != HYTALE_DEFAULT_PORT && ui.add(theme::button("Défaut")).clicked() {
                form.port = HYTALE_DEFAULT_PORT;
            }
        });
        ui.label(theme::muted("à ouvrir en UDP sur le pare-feu et la box"));
        ui.label("Authentification des joueurs");
        ui.radio_value(&mut form.auth, HytaleAuth::Authenticated, "Comptes Hytale");
        ui.radio_value(
            &mut form.auth,
            HytaleAuth::Offline,
            "Hors ligne (LAN, tests)",
        );
        ui.label("Sauvegardes intégrées");
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut form.backup_minutes)
                    .range(0..=1440)
                    .suffix(" min"),
            );
            ui.label(theme::muted("0 = désactivées"));
        });
        if ui
            .add(theme::primary("Enregistrer les options Hytale"))
            .clicked()
        {
            ops.send(
                Request::ConfigureHytale {
                    server: server.to_owned(),
                    port: Some(form.port),
                    auth_mode: Some(form.auth),
                    backup_minutes: Some(form.backup_minutes),
                },
                "Options Hytale enregistrées (au prochain démarrage)",
                Refresh::Config,
            );
        }
        let update = ui.add_enabled(!alive, theme::button("⬇ Mettre à jour Hytale"));
        if update.clicked() {
            ops.send(
                Request::UpdateHytale {
                    server: server.to_owned(),
                },
                "Hytale mis à jour",
                Refresh::State,
            );
        }
        ui.label(theme::muted(if alive {
            "Arrête le serveur pour le mettre à jour."
        } else {
            "Télécharge la dernière version du canal ; configs, mondes et mods sont conservés. \
             Une autorisation peut être demandée (lien dans la barre des tâches en haut)."
        }));
        ui.label(theme::muted(format!(
            "Java {HYTALE_JAVA} requis · réglages du jeu dans {} ci-dessous",
            hytale::CONFIG
        )));
    });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_official_links_are_clickable() {
        let ok = "https://accounts.hytale.com/device?user_code=ABCD-1234";
        assert_eq!(official_url(ok), Some(ok));
        for bad in [
            "https://accounts.hytale.com@evil.example/?user_code=X",
            "https://hytale.com.evil.example/?user_code=X",
            "http://accounts.hytale.com/device?user_code=X",
            "https://evil.example/?user_code=X https://accounts.hytale.com/device?user_code=Y",
            "https://accounts.hytale.com/device",
        ] {
            assert_eq!(official_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn auth_commands() {
        for c in [
            "auth login device",
            "/auth logout",
            "  AUTH persistence Encrypted",
        ] {
            assert!(is_auth_command(c), "{c}");
        }
        for c in ["say auth", "list"] {
            assert!(!is_auth_command(c), "{c}");
        }
        // Même règle que l'hôte : tout ce qui commence par « auth » est concerné.
        assert!(is_auth_command("authors"));
    }
}
