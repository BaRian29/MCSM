//! Joueurs des serveurs Minecraft et Hytale.

use crate::model::Game;
use crate::{Error, Result, tr};
use serde::{Deserialize, Serialize};

/// Une connexion ou une déconnexion observée dans la console du serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerEvent {
    pub name: String,
    pub joined: bool,
    /// Instant en secondes Unix, indépendamment du fuseau horaire de l'hôte.
    pub at: i64,
}

impl PlayerEvent {
    /// Date et heure locales de l'appareil qui affiche le journal.
    #[must_use]
    pub fn local_time(&self) -> String {
        jiff::Timestamp::from_second(self.at).map_or_else(
            |_| "—".to_owned(),
            |t| {
                t.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .datetime()
                    .strftime("%Y-%m-%d %H:%M:%S")
                    .to_string()
            },
        )
    }
}

/// Action de modération traduite dans la syntaxe du jeu par l'hôte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayerAction {
    Kick,
    Ban,
    Unban,
    Op,
    Deop,
    WhitelistAdd,
    WhitelistRemove,
    WhitelistOn,
    WhitelistOff,
}

impl PlayerAction {
    /// Ordre d'affichage dans le menu.
    pub const ALL: [Self; 9] = [
        Self::Kick,
        Self::Ban,
        Self::Unban,
        Self::Op,
        Self::Deop,
        Self::WhitelistAdd,
        Self::WhitelistRemove,
        Self::WhitelistOn,
        Self::WhitelistOff,
    ];

    #[must_use]
    pub const fn requires_name(self) -> bool {
        !matches!(self, Self::WhitelistOn | Self::WhitelistOff)
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Kick => tr!("Expulser", "Kick"),
            Self::Ban => tr!("Bannir", "Ban"),
            Self::Unban => tr!("Débannir", "Unban"),
            Self::Op => tr!("Nommer opérateur", "Grant operator"),
            Self::Deop => tr!("Retirer le rôle d'opérateur", "Revoke operator"),
            Self::WhitelistAdd => tr!("Ajouter à la liste blanche", "Add to whitelist"),
            Self::WhitelistRemove => tr!("Retirer de la liste blanche", "Remove from whitelist"),
            Self::WhitelistOn => tr!("Activer la liste blanche", "Enable whitelist"),
            Self::WhitelistOff => tr!("Désactiver la liste blanche", "Disable whitelist"),
        }
    }

    pub(crate) fn command(self, game: Game, name: &str) -> Result<String> {
        let command = match (self, game) {
            (Self::Kick, _) => "kick",
            (Self::Ban, _) => "ban",
            (Self::Unban, Game::Minecraft) => "pardon",
            (Self::Unban, Game::Hytale) => "unban",
            (Self::Op, Game::Minecraft) => "op",
            (Self::Op, Game::Hytale) => "op add",
            (Self::Deop, Game::Minecraft) => "deop",
            (Self::Deop, Game::Hytale) => "op remove",
            (Self::WhitelistAdd, _) => "whitelist add",
            (Self::WhitelistRemove, _) => "whitelist remove",
            (Self::WhitelistOn, Game::Minecraft) => "whitelist on",
            (Self::WhitelistOn, Game::Hytale) => "whitelist enable",
            (Self::WhitelistOff, Game::Minecraft) => "whitelist off",
            (Self::WhitelistOff, Game::Hytale) => "whitelist disable",
        };
        if !self.requires_name() {
            return Ok(command.to_owned());
        }
        // Une seule cible littérale. Jamais de sélecteur, option ou second argument.
        if crate::logparse::is_player_name(name) || (game == Game::Hytale && is_uuid(name)) {
            return Ok(format!("{command} {name}"));
        }
        Err(Error::Invalid(
            tr!("Pseudo de joueur invalide.", "Invalid player name.").into(),
        ))
    }
}

fn is_uuid(name: &str) -> bool {
    name.len() == 36
        && name.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
