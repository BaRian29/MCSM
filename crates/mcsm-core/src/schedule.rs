//! Tâches planifiées d'un serveur : modèle, validation et calcul des échéances.
//!
//! Les heures sont celles du fuseau du PC hôte (changements d'heure compris). L'exécution vit
//! dans `manager/scheduler.rs` ; ici, tout est pur et testable.

use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan as _};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::{tr, trf};

/// Tâches au plus par serveur.
pub const MAX_TASKS: usize = 20;
/// Longueur maximale d'une commande planifiée.
pub const MAX_COMMAND_CHARS: usize = 256;
/// Délais des avertissements en jeu avant un redémarrage ou un arrêt (minutes).
pub const WARNINGS: [u32; 3] = [15, 5, 1];

/// Une tâche planifiée (`[[schedule]]` dans `mcsm.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Identifiant court, attribué à l'enregistrement s'il est vide.
    #[serde(default)]
    pub id: String,
    pub when: When,
    pub action: Action,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

const fn enabled_by_default() -> bool {
    true
}

/// Moment d'exécution, à l'heure locale de l'hôte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum When {
    /// Chaque jour (ou certains jours) à `HH:MM`.
    Daily {
        time: String,
        /// Jours retenus ; vide = tous les jours.
        #[serde(default)]
        days: Vec<Day>,
    },
    /// Toutes les `hours` heures, aux heures rondes depuis minuit (ex. 6 : 0 h, 6 h, 12 h, 18 h).
    Every { hours: u32 },
}

/// Jour de la semaine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Day {
    pub const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Mon => tr!("lun", "Mon"),
            Self::Tue => tr!("mar", "Tue"),
            Self::Wed => tr!("mer", "Wed"),
            Self::Thu => tr!("jeu", "Thu"),
            Self::Fri => tr!("ven", "Fri"),
            Self::Sat => tr!("sam", "Sat"),
            Self::Sun => tr!("dim", "Sun"),
        }
    }

    const fn of(weekday: Weekday) -> Self {
        match weekday {
            Weekday::Monday => Self::Mon,
            Weekday::Tuesday => Self::Tue,
            Weekday::Wednesday => Self::Wed,
            Weekday::Thursday => Self::Thu,
            Weekday::Friday => Self::Fri,
            Weekday::Saturday => Self::Sat,
            Weekday::Sunday => Self::Sun,
        }
    }
}

/// Ce que fait la tâche.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Redémarre un serveur en marche (avertissements en jeu avant, sur Minecraft).
    Restart,
    /// Arrête un serveur en marche (avertissements en jeu avant, sur Minecraft).
    Stop,
    /// Démarre un serveur arrêté.
    Start,
    /// Sauvegarde (rotation comprise).
    Backup,
    /// Une ligne de console, envoyée si le serveur tourne.
    Command { command: String },
}

impl Action {
    /// Les joueurs sont-ils prévenus avant ?
    #[must_use]
    pub const fn warns_players(&self) -> bool {
        matches!(self, Self::Restart | Self::Stop)
    }

    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Restart => tr!("Redémarrage", "Restart").into(),
            Self::Stop => tr!("Arrêt", "Stop").into(),
            Self::Start => tr!("Démarrage", "Start").into(),
            Self::Backup => tr!("Sauvegarde", "Backup").into(),
            Self::Command { command } => trf!("Commande « {command} »", "Command “{command}”"),
        }
    }
}

impl When {
    /// Description courte (« chaque jour à 04:00 », « toutes les 6 h »).
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Daily { time, days } if days.is_empty() || days.len() == 7 => {
                trf!("chaque jour à {time}", "every day at {time}")
            }
            Self::Daily { time, days } => {
                let list: Vec<&str> = days.iter().map(|d| d.label()).collect();
                trf!("{} à {time}", "{} at {time}", list.join(", "))
            }
            Self::Every { hours: 1 } => tr!("toutes les heures", "every hour").into(),
            Self::Every { hours } => trf!("toutes les {hours} h", "every {hours} h"),
        }
    }

    /// Heures locales de la journée `date` où la tâche doit s'exécuter.
    fn times_on(&self, date: Date) -> Vec<(i8, i8)> {
        match self {
            Self::Daily { time, days } => {
                let day_ok = days.is_empty() || days.contains(&Day::of(date.weekday()));
                parse_time(time).filter(|_| day_ok).into_iter().collect()
            }
            Self::Every { hours } => {
                let step = usize::try_from((*hours).clamp(1, 24)).unwrap_or(24);
                (0_i8..24).step_by(step).map(|h| (h, 0)).collect()
            }
        }
    }

    /// Échéances locales autour de `at` (quelques jours avant et après), en instants.
    fn around(&self, at: Timestamp, tz: &TimeZone) -> Vec<Timestamp> {
        let today = at.to_zoned_datetime(tz.clone()).date();
        let mut out = Vec::new();
        for offset in -8_i64..=8 {
            let Ok(date) = today.checked_add(offset.days()) else {
                continue;
            };
            for (h, m) in self.times_on(date) {
                // Heure inexistante (passage à l'heure d'été) : l'instant valide suivant.
                if let Ok(z) = tz.to_zoned_datetime(date.at(h, m, 0, 0)) {
                    out.push(z.timestamp());
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Prochaine échéance strictement après `after`.
    #[must_use]
    pub fn next_after(&self, after: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        self.around(after, tz).into_iter().find(|t| *t > after)
    }
}

/// `HH:MM` valide → (heure, minute).
#[must_use]
pub fn parse_time(text: &str) -> Option<(i8, i8)> {
    let (h, m) = text.trim().split_once(':')?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (i8, i8) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some((h, m))
}

/// Vérifie et normalise une liste de tâches avant enregistrement : identifiants uniques
/// attribués si besoin, heures et intervalles valides, commandes d'une seule ligne.
///
/// # Errors
/// Trop de tâches, heure ou intervalle invalide, commande vide, trop longue ou interdite.
pub fn validate(tasks: &mut [Task]) -> Result<()> {
    if tasks.len() > MAX_TASKS {
        return Err(Error::Invalid(trf!(
            "{MAX_TASKS} tâches planifiées au plus par serveur",
            "at most {MAX_TASKS} scheduled tasks per server"
        )));
    }
    for task in tasks.iter_mut() {
        match &mut task.when {
            When::Daily { time, days } => {
                let (h, m) = parse_time(time).ok_or_else(|| {
                    Error::Invalid(trf!(
                        "heure invalide : « {time} » (format HH:MM)",
                        "invalid time: “{time}” (HH:MM format)"
                    ))
                })?;
                *time = format!("{h:02}:{m:02}");
                days.sort_unstable();
                days.dedup();
            }
            When::Every { hours } => {
                if !(1..=24).contains(hours) {
                    return Err(Error::Invalid(
                        tr!("intervalle : de 1 à 24 heures", "interval: 1 to 24 hours").into(),
                    ));
                }
            }
        }
        if let Action::Command { command } = &mut task.action {
            *command = crate::manager::console_command(command).to_owned();
            check_command(command)?;
        }
    }
    assign_ids(tasks);
    Ok(())
}

/// Tâches exécutables telles qu'enregistrées.
///
/// Toutes les règles de [`validate`] sont respectées et l'identifiant est unique. Un
/// `mcsm.toml` modifié à la main n'est pas validé au chargement : une tâche invalide n'est
/// alors jamais planifiée ni lancée.
#[must_use]
pub fn runnable(tasks: &[Task]) -> Vec<&Task> {
    let ok = |t: &&Task| {
        let mut copy = vec![(*t).clone()];
        validate(&mut copy).is_ok()
            && copy.first() == Some(*t)
            && tasks.iter().filter(|o| o.id == t.id).count() == 1
    };
    tasks.iter().filter(ok).collect()
}

/// Une commande planifiée : une ligne, sans caractère de contrôle, ni `auth` (compte Hytale du
/// serveur, qui demande une validation à la main).
fn check_command(command: &str) -> Result<()> {
    if command.is_empty() || command.chars().count() > MAX_COMMAND_CHARS {
        return Err(Error::Invalid(trf!(
            "commande planifiée : de 1 à {MAX_COMMAND_CHARS} caractères",
            "scheduled command: 1 to {MAX_COMMAND_CHARS} characters"
        )));
    }
    if command.chars().any(crate::manager::is_forbidden_in_command) {
        return Err(Error::Invalid(
            tr!(
                "commande planifiée : une seule ligne, sans caractère de contrôle",
                "scheduled command: a single line, without control characters"
            )
            .into(),
        ));
    }
    if command.to_ascii_lowercase().starts_with("auth") {
        return Err(Error::Invalid(
            tr!(
                "les commandes « auth » ne peuvent pas être planifiées",
                "“auth” commands cannot be scheduled"
            )
            .into(),
        ));
    }
    Ok(())
}

/// Identifiant valide : `t` suivi de chiffres, unique dans la liste.
fn assign_ids(tasks: &mut [Task]) {
    let valid = |id: &str| {
        id.len() <= 8
            && id
                .strip_prefix('t')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut used = std::collections::BTreeSet::new();
    for task in tasks.iter_mut() {
        if !valid(&task.id) || !used.insert(task.id.clone()) {
            task.id.clear();
        }
    }
    let mut n = 1_u32;
    for task in tasks.iter_mut().filter(|t| t.id.is_empty()) {
        while used.contains(&format!("t{n}")) {
            n = n.saturating_add(1);
        }
        task.id = format!("t{n}");
        used.insert(task.id.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz() -> TimeZone {
        TimeZone::get("Europe/Paris").unwrap()
    }

    fn at(text: &str) -> Timestamp {
        tz().to_zoned_datetime(text.parse().unwrap())
            .unwrap()
            .timestamp()
    }

    fn daily(time: &str, days: &[Day]) -> When {
        When::Daily {
            time: time.into(),
            days: days.to_vec(),
        }
    }

    #[test]
    fn next_daily_run_respects_days_and_dst() {
        let w = daily("04:00", &[]);
        assert_eq!(
            w.next_after(at("2026-12-10T03:59"), &tz()),
            Some(at("2026-12-10T04:00"))
        );
        assert_eq!(
            w.next_after(at("2026-12-10T04:00"), &tz()),
            Some(at("2026-12-11T04:00"))
        );
        // Jeudi 10 décembre 2026 : prochain samedi ou dimanche.
        let weekend = daily("20:30", &[Day::Sat, Day::Sun]);
        assert_eq!(
            weekend.next_after(at("2026-12-10T12:00"), &tz()),
            Some(at("2026-12-12T20:30"))
        );
        // 29 mars 2026, 2 h 30 n'existe pas (heure d'été) : 3 h 30.
        let gap = daily("02:30", &[]);
        let next = gap.next_after(at("2026-03-29T00:00"), &tz()).unwrap();
        assert_eq!(next, at("2026-03-29T03:30"));
        // 25 octobre 2026, 2 h 30 existe deux fois : une seule exécution.
        let fold = gap.next_after(at("2026-10-25T00:00"), &tz()).unwrap();
        assert_eq!(gap.next_after(fold, &tz()), Some(at("2026-10-26T02:30")));
    }

    #[test]
    fn interval_runs_on_round_hours_from_midnight() {
        let w = When::Every { hours: 6 };
        assert_eq!(
            w.next_after(at("2026-12-10T05:10"), &tz()),
            Some(at("2026-12-10T06:00"))
        );
        assert_eq!(
            w.next_after(at("2026-12-10T19:00"), &tz()),
            Some(at("2026-12-11T00:00"))
        );
        let hourly = When::Every { hours: 1 };
        assert_eq!(
            hourly.next_after(at("2026-12-31T23:30"), &tz()),
            Some(at("2027-01-01T00:00"))
        );
    }

    #[test]
    fn validation_normalizes_and_refuses_bad_tasks() {
        let task = |when, action| Task {
            id: String::new(),
            when,
            action,
            enabled: true,
        };
        let mut ok = vec![
            task(
                daily("4:05", &[Day::Sun, Day::Mon, Day::Sun]),
                Action::Restart,
            ),
            task(
                When::Every { hours: 6 },
                Action::Command {
                    command: " /say salut ".into(),
                },
            ),
        ];
        ok[1].id = "t1".into();
        validate(&mut ok).unwrap();
        assert_eq!(ok[0].when, daily("04:05", &[Day::Mon, Day::Sun]));
        assert_eq!(ok[0].id, "t2");
        assert_eq!(ok[1].id, "t1");
        assert_eq!(
            ok[1].action,
            Action::Command {
                command: "say salut".into()
            }
        );

        for (when, action) in [
            (daily("24:00", &[]), Action::Backup),
            (daily("4h", &[]), Action::Backup),
            (When::Every { hours: 0 }, Action::Backup),
            (When::Every { hours: 25 }, Action::Backup),
            (
                daily("04:00", &[]),
                Action::Command {
                    command: "say a\nop Griefer".into(),
                },
            ),
            (
                daily("04:00", &[]),
                Action::Command {
                    command: "say \u{1b}[m".into(),
                },
            ),
            (
                daily("04:00", &[]),
                Action::Command {
                    command: "  ".into(),
                },
            ),
            (
                daily("04:00", &[]),
                Action::Command {
                    command: "auth login device".into(),
                },
            ),
            (
                daily("04:00", &[]),
                Action::Command {
                    command: "/ auth logout".into(),
                },
            ),
            (
                daily("04:00", &[]),
                Action::Command {
                    command: "// AUTH logout".into(),
                },
            ),
            (
                daily("04:00", &[]),
                Action::Command {
                    command: "x".repeat(MAX_COMMAND_CHARS + 1),
                },
            ),
        ] {
            let mut bad = vec![task(when.clone(), action.clone())];
            assert!(validate(&mut bad).is_err(), "{when:?} {action:?}");
        }
        let mut many = vec![task(When::Every { hours: 1 }, Action::Backup); MAX_TASKS + 1];
        assert!(validate(&mut many).is_err());
    }

    #[test]
    fn duplicate_or_forged_ids_are_replaced() {
        let mut tasks = vec![
            Task {
                id: "t1".into(),
                when: When::Every { hours: 1 },
                action: Action::Backup,
                enabled: true,
            },
            Task {
                id: "t1".into(),
                when: When::Every { hours: 2 },
                action: Action::Backup,
                enabled: true,
            },
            Task {
                id: "../x".into(),
                when: When::Every { hours: 3 },
                action: Action::Backup,
                enabled: false,
            },
        ];
        validate(&mut tasks).unwrap();
        let ids: Vec<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["t1", "t2", "t3"]);
    }

    #[test]
    fn tasks_round_trip_through_toml() {
        #[derive(Serialize, Deserialize)]
        struct Wrap {
            schedule: Vec<Task>,
        }
        let wrap = Wrap {
            schedule: vec![
                Task {
                    id: "t1".into(),
                    when: daily("04:00", &[Day::Sat]),
                    action: Action::Restart,
                    enabled: true,
                },
                Task {
                    id: "t2".into(),
                    when: When::Every { hours: 6 },
                    action: Action::Command {
                        command: "save-all".into(),
                    },
                    enabled: false,
                },
            ],
        };
        let text = toml::to_string(&wrap).unwrap();
        let back: Wrap = toml::from_str(&text).unwrap();
        assert_eq!(back.schedule, wrap.schedule);
    }
}
