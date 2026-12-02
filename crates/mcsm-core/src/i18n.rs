//! Langue de l'interface : français ou anglais.
//!
//! Chaque texte affiché est écrit dans les deux langues, côte à côte, là où il est utilisé :
//! [`tr!`](crate::tr) pour un texte fixe, [`trf!`](crate::trf) pour un texte formaté. Le
//! compilateur vérifie ainsi que les deux versions existent et emploient les mêmes variables.
//!
//! La langue est un réglage du processus (lu dans `config.toml` au démarrage, changé dans les
//! paramètres) : elle est gardée dans un atomique plutôt que passée à chaque fonction qui
//! fabrique un message, ce qui toucherait presque toutes les signatures du code.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// Langue de l'interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    Fr,
    En,
}

impl Lang {
    /// Toutes les langues proposées, dans l'ordre d'affichage.
    pub const ALL: [Self; 2] = [Self::En, Self::Fr];

    /// Nom de la langue dans cette langue (pour un sélecteur).
    #[must_use]
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::Fr => "Français",
            Self::En => "English",
        }
    }

    /// Code court (`fr`, `en`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Fr => "fr",
            Self::En => "en",
        }
    }

    /// Langue du système (`LANG`, `LC_ALL`, `LC_MESSAGES`) : anglais sauf si elle commence
    /// par `fr`. Sert de choix proposé par défaut au premier lancement.
    #[must_use]
    pub fn from_env() -> Self {
        let value = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty());
        match value {
            Some(v) if v.starts_with("fr") => Self::Fr,
            Some(_) | None => Self::En,
        }
    }
}

/// Lecture tolérante du réglage `language` : une valeur inconnue (`"de"`, nombre…) vaut « pas
/// encore choisie » au lieu de rendre tout `config.toml` illisible et d'empêcher le démarrage.
///
/// # Errors
/// Jamais pour une valeur TOML/JSON bien formée.
pub fn deserialize_lenient<'de, D>(deserializer: D) -> Result<Option<Lang>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Known(Lang),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<Raw>::deserialize(deserializer)? {
        Some(Raw::Known(lang)) => Some(lang),
        Some(Raw::Other(_)) | None => None,
    })
}

/// `true` : anglais. Lecture et écriture indépendantes de toute autre donnée (`Relaxed`).
static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Change la langue de tous les messages produits ensuite.
pub fn set(lang: Lang) {
    ENGLISH.store(lang == Lang::En, Ordering::Relaxed);
}

/// Langue courante.
#[must_use]
pub fn current() -> Lang {
    if is_english() { Lang::En } else { Lang::Fr }
}

/// La langue courante est-elle l'anglais ?
#[must_use]
pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// Choisit le texte de la langue courante.
#[must_use]
pub fn pick<'a>(fr: &'a str, en: &'a str) -> &'a str {
    choose(current(), fr, en)
}

/// Choisit le texte d'une langue donnée.
#[must_use]
pub const fn choose<'a>(lang: Lang, fr: &'a str, en: &'a str) -> &'a str {
    match lang {
        Lang::Fr => fr,
        Lang::En => en,
    }
}

/// Texte fixe dans la langue courante : `tr!("Démarrer", "Start")`.
#[macro_export]
macro_rules! tr {
    ($fr:expr, $en:expr $(,)?) => {
        $crate::i18n::pick($fr, $en)
    };
}

/// Texte formaté dans la langue courante (`String`) : `trf!("{n} joueurs", "{n} players")`.
///
/// Les arguments supplémentaires sont partagés par les deux formats.
#[macro_export]
macro_rules! trf {
    ($fr:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::i18n::is_english() {
            format!($en $(, $($arg)*)?)
        } else {
            format!($fr $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    // La langue est globale au processus et les tests tournent en parallèle : ils ne la
    // changent pas (le français, langue par défaut, reste celui qu'attendent les autres tests).
    #[test]
    fn default_is_french() {
        let n = 3;
        assert_eq!(current(), Lang::Fr);
        assert_eq!(tr!("Démarrer", "Start"), "Démarrer");
        assert_eq!(trf!("{n} joueurs", "{n} players"), "3 joueurs");
        assert_eq!(trf!("{} joueurs", "{} players", "abc".len()), "3 joueurs");
    }

    #[test]
    fn choose_by_language() {
        assert_eq!(choose(Lang::En, "Démarrer", "Start"), "Start");
        assert_eq!(choose(Lang::Fr, "Démarrer", "Start"), "Démarrer");
    }

    #[test]
    fn all_codes() {
        assert_eq!(Lang::ALL.map(Lang::code), ["en", "fr"]);
    }

    #[test]
    fn unknown_language_is_ignored() {
        #[derive(Deserialize)]
        struct W {
            #[serde(default, deserialize_with = "deserialize_lenient")]
            l: Option<Lang>,
        }
        let read = |text: &str| toml::from_str::<W>(text).unwrap().l;
        assert_eq!(read("l = \"en\""), Some(Lang::En));
        assert_eq!(read("l = \"de\""), None);
        assert_eq!(read("l = 3"), None);
        assert_eq!(read(""), None);
    }

    #[test]
    fn serde_codes() {
        #[derive(Serialize, Deserialize)]
        struct W {
            l: Lang,
        }
        let text = toml::to_string(&W { l: Lang::En }).unwrap();
        assert_eq!(text.trim(), "l = \"en\"");
        assert_eq!(toml::from_str::<W>("l = \"fr\"").unwrap().l, Lang::Fr);
    }
}
