//! Joueurs des serveurs Minecraft et Hytale.

use crate::model::Game;
use crate::{Error, Result, tr, trf};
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

/// Date et heure locales d'un instant Unix, sur l'appareil qui affiche.
#[must_use]
pub fn local_time(at: i64) -> String {
    jiff::Timestamp::from_second(at).map_or_else(
        |_| "—".to_owned(),
        |t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .datetime()
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

/// Bilan d'un joueur, tenu au fil de ses connexions (pas limité aux derniers événements).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerStats {
    pub name: String,
    /// Annoncé par Minecraft à la connexion (vide tant qu'il n'a pas été vu).
    #[serde(default)]
    pub uuid: String,
    /// Première et dernière venue (secondes Unix).
    pub first: i64,
    pub last: i64,
    /// Temps de jeu cumulé, sessions terminées.
    #[serde(default)]
    pub total_secs: u64,
    #[serde(default)]
    pub sessions: u32,
}

impl PlayerStats {
    /// Durée lisible : « 45 min », « 3 h 05 », « 2 j 4 h ».
    #[must_use]
    pub fn total_label(&self) -> String {
        let minutes = self.total_secs / 60;
        let (days, hours, mins) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
        if days > 0 {
            trf!("{days} j {hours} h", "{days} d {hours} h")
        } else if hours > 0 {
            format!("{hours} h {mins:02}")
        } else {
            format!("{mins} min")
        }
    }
}

/// Une ligne d'une liste du serveur (liste blanche, opérateurs, bannis).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListEntry {
    /// Pseudo, ou adresse IP pour les bannissements d'adresse.
    pub name: String,
    #[serde(default)]
    pub uuid: String,
    /// Niveau d'opérateur, motif d'un bannissement…
    #[serde(default)]
    pub detail: String,
}

/// Listes du serveur, lues dans ses fichiers (serveur en marche ou arrêté).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerLists {
    /// Faux pour un jeu dont MCSM ne lit pas les fichiers (Hytale : format non documenté).
    pub supported: bool,
    /// `white-list` de `server.properties`.
    #[serde(default)]
    pub whitelist_enabled: Option<bool>,
    #[serde(default)]
    pub whitelist: Vec<ListEntry>,
    #[serde(default)]
    pub ops: Vec<ListEntry>,
    #[serde(default)]
    pub banned: Vec<ListEntry>,
    #[serde(default)]
    pub banned_ips: Vec<ListEntry>,
}

/// Bilans et listes d'un serveur.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerOverview {
    /// Plus récents d'abord.
    pub stats: Vec<PlayerStats>,
    pub lists: PlayerLists,
    /// Erreur de lecture d'une liste, affichée sans masquer les bilans.
    #[serde(default)]
    pub lists_error: Option<String>,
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

    /// Ajout dans une liste : il faut l'UUID du joueur si le serveur est arrêté.
    #[must_use]
    pub const fn adds_entry(self) -> bool {
        matches!(self, Self::WhitelistAdd | Self::Op | Self::Ban)
    }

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
            (Self::Unban, Game::Minecraft | Game::Horizon) => "pardon",
            (Self::Unban, Game::Hytale) => "unban",
            (Self::Op, Game::Minecraft | Game::Horizon) => "op",
            (Self::Op, Game::Hytale) => "op add",
            (Self::Deop, Game::Minecraft | Game::Horizon) => "deop",
            (Self::Deop, Game::Hytale) => "op remove",
            (Self::WhitelistAdd, _) => "whitelist add",
            (Self::WhitelistRemove, _) => "whitelist remove",
            (Self::WhitelistOn, Game::Minecraft | Game::Horizon) => "whitelist on",
            (Self::WhitelistOn, Game::Hytale) => "whitelist enable",
            (Self::WhitelistOff, Game::Minecraft | Game::Horizon) => "whitelist off",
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
