//! Exécution des tâches planifiées, dans le processus qui fait tourner les serveurs (interface
//! ou `mcsm headless`). Dernières exécutions et historique : `schedule.json` (dossier de données).

use crate::{tr, trf};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use super::{Manager, is_hytale, lock};
use crate::error::{Error, Result};
use crate::model::{ServerId, Stream};
use crate::schedule::{self, Action, Task, When};

/// Entrées d'historique gardées par serveur.
const HISTORY: usize = 50;
/// Au-delà de ce retard, une échéance est « manquée » (MCSM fermé, PC en veille).
const GRACE_SECS: i64 = 10 * 60;
/// Intervalle entre deux examens du planning.
const TICK: Duration = Duration::from_secs(15);

/// Issue d'une exécution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    /// Rien à faire (serveur arrêté, déjà démarré…).
    Skipped,
    Failed,
    /// Échéance passée pendant que MCSM était fermé ou le PC en veille.
    Missed,
}

/// Une ligne d'historique.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Instant (secondes Unix).
    pub at: i64,
    pub task: String,
    pub label: String,
    pub outcome: Outcome,
    #[serde(default)]
    pub detail: String,
    /// Lancée à la main (« Lancer maintenant »).
    #[serde(default)]
    pub manual: bool,
    /// Heure locale de l'hôte, pour l'affichage.
    #[serde(default)]
    pub local: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ServerLog {
    /// Dernière échéance traitée (ou création de la tâche), par tâche.
    #[serde(default)]
    last: BTreeMap<String, i64>,
    #[serde(default)]
    history: VecDeque<Entry>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    servers: BTreeMap<String, ServerLog>,
}

/// Échéance suivie d'une tâche.
#[derive(Debug)]
struct Slot {
    when: When,
    action: Action,
    next: Option<Timestamp>,
    /// Exécution (ou compte à rebours) en cours.
    armed: bool,
    /// Tâche active quand l'échéance a été calculée : réactivée, elle repart de maintenant.
    enabled: bool,
}

/// État du planificateur.
#[derive(Debug, Default)]
pub(super) struct Scheduler {
    persisted: Option<Persisted>,
    /// Contenu écrit en dernier : le fichier n'est réécrit que s'il change.
    saved: Vec<u8>,
    slots: HashMap<(ServerId, String), Slot>,
    /// Tâches lancées à la main, en cours.
    manual: HashSet<(ServerId, String)>,
    started: bool,
}

/// Une exécution à lancer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    server: ServerId,
    task: Task,
    due: Timestamp,
    manual: bool,
}

/// Une tâche et sa prochaine exécution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskView {
    #[serde(flatten)]
    pub task: Task,
    /// Prochaine exécution, heure locale de l'hôte (`None` : désactivée).
    pub next: Option<String>,
    pub when_label: String,
    pub action_label: String,
}

/// Planning d'un serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleView {
    pub tasks: Vec<TaskView>,
    /// Plus récentes d'abord.
    pub history: Vec<Entry>,
    /// Fuseau horaire de l'hôte (les heures du planning y sont exprimées).
    pub timezone: String,
}

fn local(ts: Timestamp, tz: &TimeZone) -> String {
    ts.to_zoned_datetime(tz.clone())
        .datetime()
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn from_secs(secs: i64) -> Timestamp {
    Timestamp::from_second(secs).unwrap_or(Timestamp::UNIX_EPOCH)
}

impl Slot {
    fn new(task: &Task, next: Option<Timestamp>) -> Self {
        Self {
            when: task.when.clone(),
            action: task.action.clone(),
            next,
            armed: false,
            enabled: task.enabled,
        }
    }
}

impl Manager {
    fn schedule_file(&self) -> std::path::PathBuf {
        self.paths.data_dir.join("schedule.json")
    }

    /// Charge `schedule.json` une fois (illisible : mis de côté, on repart de zéro).
    fn persisted<'a>(&self, s: &'a mut Scheduler) -> &'a mut Persisted {
        s.persisted.get_or_insert_with(|| {
            let path = self.schedule_file();
            std::fs::read_to_string(&path).map_or_else(
                |_| Persisted::default(),
                |text| {
                    serde_json::from_str(&text).unwrap_or_else(|_| {
                        // Ignoré volontairement : au pire, le fichier corrompu est écrasé.
                        let _ = crate::fsutil::quarantine(&path);
                        Persisted::default()
                    })
                },
            )
        })
    }

    fn save_schedule_state(&self, s: &mut Scheduler) {
        if let Some(p) = &s.persisted
            && let Ok(json) = serde_json::to_vec_pretty(p)
            && json != s.saved
            // Au pire, l'historique récent est perdu : le planning lui-même est dans mcsm.toml.
            && crate::fsutil::write_atomic(&self.schedule_file(), &json, 0o600).is_ok()
        {
            s.saved = json;
        }
    }

    /// Serveur retiré : un futur serveur du même nom n'hérite pas de son historique.
    pub(super) fn forget_schedule(&self, id: &ServerId) {
        let mut s = lock(&self.scheduler);
        if self.persisted(&mut s).servers.remove(&id.0).is_some() {
            self.save_schedule_state(&mut s);
        }
    }

    fn record(&self, s: &mut Scheduler, server: &ServerId, entry: Entry) {
        let log = self
            .persisted(s)
            .servers
            .entry(server.0.clone())
            .or_default();
        log.history.push_front(entry);
        log.history.truncate(HISTORY);
    }

    /// Démarre le planificateur (une seule fois). À n'appeler que dans le processus qui fait
    /// tourner les serveurs : l'interface ou `mcsm headless`.
    pub fn start_scheduler(&self) {
        {
            let mut s = lock(&self.scheduler);
            if s.started {
                return;
            }
            s.started = true;
        }
        let me = std::sync::Weak::clone(&self.me);
        std::thread::spawn(move || {
            while let Some(m) = me.upgrade() {
                let runs = m.plan(Timestamp::now(), &TimeZone::system());
                for run in runs {
                    let m2 = Arc::clone(&m);
                    std::thread::spawn(move || m2.execute(&run));
                }
                drop(m);
                std::thread::sleep(TICK);
            }
        });
    }

    /// Examine le planning à l'instant `now` : échéances manquées notées (sauvegardes
    /// rattrapées une fois), exécutions à lancer renvoyées.
    fn plan(&self, now: Timestamp, tz: &TimeZone) -> Vec<Run> {
        let servers: Vec<(ServerId, Vec<Task>, bool)> = lock(&self.registry)
            .iter()
            .map(|(id, e)| {
                let tasks = schedule::runnable(&e.config.schedule)
                    .into_iter()
                    .cloned()
                    .collect();
                (id.clone(), tasks, is_hytale(e))
            })
            .collect();
        let mut runs = Vec::new();
        let mut s = lock(&self.scheduler);
        let present: HashSet<(ServerId, String)> = servers
            .iter()
            .flat_map(|(id, tasks, _)| tasks.iter().map(move |t| (id.clone(), t.id.clone())))
            .collect();
        s.slots.retain(|k, slot| present.contains(k) || slot.armed);
        for (id, tasks, hytale) in &servers {
            for task in tasks {
                if !task.enabled {
                    // Désactivée : une fois réactivée, elle repartira de ce moment-là au lieu
                    // de partir aussitôt sur une échéance passée (sans avertissement).
                    let key = (id.clone(), task.id.clone());
                    if s.slots
                        .get(&key)
                        .is_none_or(|slot| slot.enabled && !slot.armed)
                    {
                        s.slots.insert(key, Slot::new(task, None));
                    }
                    continue;
                }
                if let Some(run) = self.plan_task(&mut s, id, task, *hytale, now, tz) {
                    runs.push(run);
                }
            }
        }
        self.save_schedule_state(&mut s);
        drop(s);
        runs
    }

    fn plan_task(
        &self,
        s: &mut Scheduler,
        id: &ServerId,
        task: &Task,
        hytale: bool,
        now: Timestamp,
        tz: &TimeZone,
    ) -> Option<Run> {
        let key = (id.clone(), task.id.clone());
        match s.slots.get(&key) {
            Some(slot) if slot.armed => return None,
            Some(slot) if slot.when == task.when && slot.action == task.action && slot.enabled => {}
            Some(_) => {
                // Modifiée ou réactivée : prochaine échéance à partir de maintenant.
                s.slots
                    .insert(key.clone(), Slot::new(task, task.when.next_after(now, tz)));
            }
            None => {
                // Vue pour la première fois par ce processus : depuis sa dernière exécution
                // connue, sinon depuis maintenant (une tâche créée n'est jamais « manquée »).
                let log = self.persisted(s).servers.entry(id.0.clone()).or_default();
                let since = *log.last.entry(task.id.clone()).or_insert(now.as_second());
                let next = task.when.next_after(from_secs(since), tz);
                s.slots.insert(key.clone(), Slot::new(task, next));
            }
        }
        // Déjà lancée à la main : pas d'exécution planifiée en même temps.
        let manual = s.manual.contains(&key);
        let slot = s.slots.get_mut(&key)?;
        if manual {
            return None;
        }
        let next = slot.next?;
        if now.as_second() > next.as_second().saturating_add(GRACE_SECS) {
            slot.next = task.when.next_after(now, tz);
            if task.action == Action::Backup {
                // Une seule sauvegarde de rattrapage, même après plusieurs échéances manquées.
                slot.armed = true;
                return Some(Run {
                    server: id.clone(),
                    task: task.clone(),
                    due: now,
                    manual: false,
                });
            }
            self.persisted(s)
                .servers
                .entry(id.0.clone())
                .or_default()
                .last
                .insert(task.id.clone(), next.as_second());
            self.record(
                s,
                id,
                Entry {
                    at: next.as_second(),
                    task: task.id.clone(),
                    label: task.action.label(),
                    outcome: Outcome::Missed,
                    detail: tr!(
                        "MCSM était fermé ou le PC en veille à cette heure-là",
                        "MCSM was closed or the PC asleep at that time"
                    )
                    .into(),
                    manual: false,
                    local: local(next, tz),
                },
            );
            return None;
        }
        // Compte à rebours des avertissements (Minecraft : commande `say`).
        let lead = if task.action.warns_players() && !hytale {
            i64::from(schedule::WARNINGS[0]).saturating_mul(60)
        } else {
            0
        };
        if now.as_second().saturating_add(lead) >= next.as_second() {
            slot.armed = true;
            return Some(Run {
                server: id.clone(),
                task: task.clone(),
                due: next,
                manual: false,
            });
        }
        None
    }

    /// La tâche est-elle toujours planifiée telle quelle ? (sinon le compte à rebours s'arrête)
    fn still_planned(&self, run: &Run) -> bool {
        run.manual
            || self.entry(&run.server.0).is_ok_and(|(_, e)| {
                e.config.schedule.iter().any(|t| {
                    t.id == run.task.id
                        && t.enabled
                        && t.action == run.task.action
                        && t.when == run.task.when
                })
            })
    }

    /// Attend l'instant `at` ; faux si la tâche a été retirée ou modifiée entre-temps.
    fn wait_until(&self, run: &Run, at: Timestamp) -> bool {
        loop {
            if !self.still_planned(run) {
                return false;
            }
            let left = at.as_second().saturating_sub(Timestamp::now().as_second());
            if left <= 0 {
                return true;
            }
            std::thread::sleep(
                Duration::from_secs(1).min(Duration::from_secs(left.unsigned_abs())),
            );
        }
    }

    fn alive(&self, id: &ServerId) -> bool {
        self.state(id).is_alive()
    }

    fn console(&self, id: &ServerId, line: String) {
        lock(&self.runtime(id)).push(Stream::Mcsm, line);
        self.notify();
    }

    /// Exécute une tâche (après le compte à rebours) et note le résultat.
    fn execute(&self, run: &Run) {
        let id = &run.server;
        let key = &id.0;
        let label = run.task.action.label();
        let hytale = self.entry(key).is_ok_and(|(_, e)| is_hytale(&e));
        let stopped = || -> Result<(Outcome, String)> {
            Ok((
                Outcome::Skipped,
                tr!("serveur arrêté", "server stopped").into(),
            ))
        };
        let result: Result<(Outcome, String)> = (|| {
            if run.task.action.warns_players() && !run.manual && !hytale && self.alive(id) {
                for minutes in schedule::WARNINGS {
                    let at = from_secs(
                        run.due
                            .as_second()
                            .saturating_sub(i64::from(minutes).saturating_mul(60)),
                    );
                    // Avertissement déjà dépassé (tâche armée en retard) : on passe au suivant.
                    if at.as_second() < Timestamp::now().as_second().saturating_sub(30) {
                        continue;
                    }
                    if !self.wait_until(run, at) {
                        return Ok((
                            Outcome::Skipped,
                            tr!("tâche retirée", "task removed").into(),
                        ));
                    }
                    if !self.alive(id) {
                        return stopped();
                    }
                    let text = if run.task.action == Action::Restart {
                        trf!(
                            "Redémarrage du serveur dans {minutes} min",
                            "Server restart in {minutes} min"
                        )
                    } else {
                        trf!(
                            "Arrêt du serveur dans {minutes} min",
                            "Server stop in {minutes} min"
                        )
                    };
                    // Avertissement manqué (console fermée) : l'action a lieu quand même.
                    let _ = self.send_command(key, &format!("say {text}"));
                }
            }
            if !self.wait_until(run, run.due) {
                return Ok((
                    Outcome::Skipped,
                    tr!("tâche retirée", "task removed").into(),
                ));
            }
            self.console(
                id,
                trf!("⏰ Tâche planifiée : {label}", "⏰ Scheduled task: {label}"),
            );
            match &run.task.action {
                Action::Restart if self.alive(id) => {
                    self.restart(key).map(|()| (Outcome::Done, String::new()))
                }
                Action::Stop if self.alive(id) => self
                    .request_stop(key, true)
                    .map(|()| (Outcome::Done, String::new())),
                Action::Command { command } if self.alive(id) => self
                    .send_command(key, command)
                    .map(|()| (Outcome::Done, String::new())),
                Action::Restart | Action::Stop | Action::Command { .. } => stopped(),
                Action::Start if self.alive(id) => Ok((
                    Outcome::Skipped,
                    tr!("déjà démarré", "already running").into(),
                )),
                Action::Start => self
                    .start_when_free(key)
                    .map(|()| (Outcome::Done, String::new())),
                Action::Backup => {
                    let title = trf!("Sauvegarde planifiée de {key}", "Scheduled backup of {key}");
                    self.tracked(title, |step| self.backup(key, step))
                        .map(|file| {
                            let name = file.file_name().unwrap_or_default().to_string_lossy();
                            (Outcome::Done, name.into_owned())
                        })
                }
            }
        })();
        let (outcome, detail) = result.unwrap_or_else(|e| (Outcome::Failed, e.to_string()));
        self.audit_run(run, outcome, &detail);
        self.finish(run, outcome, detail);
    }

    /// Note la tâche dans le journal des actions, sous le nom de l'opération équivalente.
    fn audit_run(&self, run: &Run, outcome: Outcome, detail: &str) {
        let (op, what) = match &run.task.action {
            Action::Restart => ("restart_server", ""),
            Action::Stop => ("stop_server", ""),
            Action::Start => ("start_server", ""),
            Action::Backup => ("backup", ""),
            // Le verbe seul, comme pour une commande envoyée à la main.
            Action::Command { command } => (
                "send_command",
                command.split_whitespace().next().unwrap_or_default(),
            ),
        };
        let mut entry = crate::audit::Entry::now(
            crate::audit::Origin::Schedule,
            op,
            Some(&run.server.0),
            what,
        );
        match outcome {
            Outcome::Failed => {
                entry.ok = false;
                entry.error = Some(detail.to_owned());
            }
            Outcome::Skipped | Outcome::Missed => {
                entry.detail = trf!("ignorée : {detail}", "skipped: {detail}");
            }
            Outcome::Done => {}
        }
        crate::audit::record(self.paths(), &entry);
    }

    fn finish(&self, run: &Run, outcome: Outcome, detail: String) {
        let tz = TimeZone::system();
        let now = Timestamp::now();
        let mut s = lock(&self.scheduler);
        let key = (run.server.clone(), run.task.id.clone());
        if run.manual {
            s.manual.remove(&key);
        } else {
            self.persisted(&mut s)
                .servers
                .entry(run.server.0.clone())
                .or_default()
                .last
                .insert(run.task.id.clone(), run.due.as_second());
            if let Some(slot) = s.slots.get_mut(&key) {
                slot.armed = false;
                let after = if now > run.due { now } else { run.due };
                slot.next = slot.when.next_after(after, &tz);
            }
        }
        self.record(
            &mut s,
            &run.server,
            Entry {
                at: now.as_second(),
                task: run.task.id.clone(),
                label: run.task.action.label(),
                outcome,
                detail,
                manual: run.manual,
                local: local(now, &tz),
            },
        );
        self.save_schedule_state(&mut s);
        drop(s);
        self.notify();
    }

    /// Planning d'un serveur : tâches, prochaines exécutions et historique.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn schedule(&self, key: &str) -> Result<ScheduleView> {
        let (id, entry) = self.entry(key)?;
        let tz = TimeZone::system();
        let now = Timestamp::now();
        let mut s = lock(&self.scheduler);
        let log = self
            .persisted(&mut s)
            .servers
            .get(&id.0)
            .cloned()
            .unwrap_or_default();
        let planned: Vec<Option<Timestamp>> = entry
            .config
            .schedule
            .iter()
            .map(|task| {
                s.slots
                    .get(&(id.clone(), task.id.clone()))
                    .and_then(|slot| slot.next)
            })
            .collect();
        drop(s);
        let runnable: HashSet<&str> = schedule::runnable(&entry.config.schedule)
            .into_iter()
            .map(|t| t.id.as_str())
            .collect();
        let tasks = entry
            .config
            .schedule
            .iter()
            .zip(planned)
            .map(|(task, planned)| {
                // Tâche invalide (mcsm.toml modifié à la main) : jamais exécutée, pas d'échéance.
                let next = if task.enabled && runnable.contains(task.id.as_str()) {
                    planned
                        .or_else(|| task.when.next_after(now, &tz))
                        .map(|t| local(t, &tz))
                } else {
                    None
                };
                TaskView {
                    when_label: task.when.label(),
                    action_label: task.action.label(),
                    task: task.clone(),
                    next,
                }
            })
            .collect();
        Ok(ScheduleView {
            tasks,
            history: log.history.into_iter().collect(),
            timezone: tz.iana_name().unwrap_or("local").to_owned(),
        })
    }

    /// Remplace les tâches planifiées d'un serveur (validées et numérotées).
    ///
    /// # Errors
    /// Tâche invalide ou écriture de `mcsm.toml` impossible.
    pub fn set_schedule(&self, key: &str, tasks: Vec<Task>) -> Result<Vec<Task>> {
        self.replace_schedule(key, tasks, None)
    }

    /// Comme [`Self::set_schedule`], mais seulement si le planning est encore `expected`.
    ///
    /// # Errors
    /// Planning modifié entre-temps, ou erreur de [`Self::set_schedule`].
    pub fn replace_schedule(
        &self,
        key: &str,
        mut tasks: Vec<Task>,
        expected: Option<&[Task]>,
    ) -> Result<Vec<Task>> {
        schedule::validate(&mut tasks)?;
        let (id, entry) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        // Une tâche nouvelle ou modifiée repart de zéro, même si elle reprend l'identifiant
        // d'une tâche supprimée : elle n'hérite pas de sa dernière exécution.
        let unchanged = |t: &Task| {
            entry
                .config
                .schedule
                .iter()
                .any(|old| old.id == t.id && old.when == t.when && old.action == t.action)
        };
        let fresh: Vec<String> = tasks
            .iter()
            .filter(|t| !unchanged(t))
            .map(|t| t.id.clone())
            .collect();
        self.edit_config(&id, |config| {
            if expected.is_some_and(|e| e != config.schedule) {
                return Err(Error::Invalid(
                    tr!(
                        "le planning a changé entre-temps : recommence avec la nouvelle version",
                        "the schedule has changed in the meantime: try again with the new version"
                    )
                    .into(),
                ));
            }
            config.schedule.clone_from(&tasks);
            Ok(())
        })?;
        {
            // Oubliée, sa dernière exécution sera « maintenant » au prochain examen du planning.
            let mut s = lock(&self.scheduler);
            let log = self.persisted(&mut s).servers.entry(id.0).or_default();
            log.last
                .retain(|task, _| tasks.iter().any(|t| &t.id == task) && !fresh.contains(task));
            self.save_schedule_state(&mut s);
            drop(s);
        }
        self.notify();
        Ok(tasks)
    }

    /// Lance une tâche tout de suite, sans avertissement (« Lancer maintenant »).
    ///
    /// # Errors
    /// Tâche inconnue ou déjà en cours.
    pub fn run_task_now(&self, key: &str, task_id: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let task = schedule::runnable(&entry.config.schedule)
            .into_iter()
            .find(|t| t.id == task_id)
            .cloned()
            .ok_or_else(|| {
                Error::Invalid(trf!(
                    "tâche inconnue : {task_id}",
                    "unknown task: {task_id}"
                ))
            })?;
        let k = (id.clone(), task.id.clone());
        {
            let mut s = lock(&self.scheduler);
            if s.manual.contains(&k) || s.slots.get(&k).is_some_and(|slot| slot.armed) {
                return Err(Error::Invalid(
                    tr!(
                        "cette tâche est déjà en cours",
                        "this task is already running"
                    )
                    .into(),
                ));
            }
            s.manual.insert(k);
        }
        let run = Run {
            server: id,
            task,
            due: Timestamp::now(),
            manual: true,
        };
        let me = self
            .me
            .upgrade()
            .ok_or_else(|| Error::Invalid("MCSM se ferme".into()))?;
        std::thread::spawn(move || me.execute(&run));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_server;
    use super::*;
    use crate::manager::Settings;
    use crate::model::RunState;
    use crate::schedule::Day;
    use std::os::unix::fs::PermissionsExt as _;

    fn tz() -> TimeZone {
        TimeZone::get("Europe/Paris").unwrap()
    }

    fn at(text: &str) -> Timestamp {
        tz().to_zoned_datetime(text.parse().unwrap())
            .unwrap()
            .timestamp()
    }

    fn task(id: &str, time: &str, action: Action) -> Task {
        Task {
            id: id.into(),
            when: When::Daily {
                time: time.into(),
                days: Vec::new(),
            },
            action,
            enabled: true,
        }
    }

    fn history(m: &Manager) -> Vec<Entry> {
        m.schedule("test").unwrap().history
    }

    fn wait_for(what: impl Fn() -> bool) -> bool {
        (0..150).any(|_| {
            let ok = what();
            if !ok {
                std::thread::sleep(Duration::from_millis(100));
            }
            ok
        })
    }

    /// Faux Java : annonce le démarrage, répète ce qu'il reçoit, s'arrête sur `stop`.
    fn fake_java(m: &Manager, dir: &std::path::Path) {
        let java = dir.join("fake-java.sh");
        std::fs::write(
            &java,
            "#!/bin/sh\necho 'Done (0.1s)! For help, type \"help\"'\nwhile read l; do echo \"reçu: $l\"; [ \"$l\" = stop ] && exit 0; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
        std::fs::write(dir.join("server.properties"), "server-port=25997\n").unwrap();
        let config = m.detail("test").unwrap().config;
        m.update_settings(
            "test",
            Settings {
                memory: config.memory,
                java_path: Some(java),
                jvm_args: Vec::new(),
                auto_restart: false,
            },
        )
        .unwrap();
    }

    #[test]
    fn new_tasks_are_never_missed_and_restarts_arm_early_for_warnings() {
        let (_root, m, _dir) = test_server();
        m.set_schedule(
            "test",
            vec![
                task("", "04:00", Action::Restart),
                task("", "04:00", Action::Backup),
            ],
        )
        .unwrap();
        // Créées à 3 h 30 : rien de manqué ; le redémarrage s'arme 15 min avant, pas la sauvegarde.
        assert_eq!(m.plan(at("2026-12-10T03:30"), &tz()), []);
        assert_eq!(history(&m), []);
        let runs = m.plan(at("2026-12-10T03:46"), &tz());
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].task.action, Action::Restart);
        assert_eq!(runs[0].due, at("2026-12-10T04:00"));
        let runs = m.plan(at("2026-12-10T04:00"), &tz());
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].task.action, Action::Backup);
        // Armées : pas de seconde exécution tant qu'elles ne sont pas terminées.
        assert_eq!(m.plan(at("2026-12-10T04:01"), &tz()), []);
    }

    #[test]
    fn missed_backups_are_caught_up_once_and_other_tasks_only_logged() {
        let (_root, m, _dir) = test_server();
        m.set_schedule(
            "test",
            vec![
                task("", "04:00", Action::Restart),
                task("", "04:00", Action::Backup),
                task(
                    "",
                    "05:00",
                    Action::Command {
                        command: "say hop".into(),
                    },
                ),
            ],
        )
        .unwrap();
        // Vues à 3 h le 10 ; MCSM fermé jusqu'au 12 à midi.
        assert_eq!(m.plan(at("2026-12-10T03:00"), &tz()), []);
        let runs = m.plan(at("2026-12-12T12:00"), &tz());
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].task.action, Action::Backup);
        assert_eq!(runs[0].due, at("2026-12-12T12:00"));
        let missed: Vec<String> = history(&m)
            .iter()
            .filter(|e| e.outcome == Outcome::Missed)
            .map(|e| e.task.clone())
            .collect();
        assert_eq!(missed, ["t3", "t1"]);
        // Le planning reprend à l'échéance suivante, sans rafale.
        assert_eq!(m.plan(at("2026-12-12T12:01"), &tz()), []);
        let next = m.plan(at("2026-12-13T03:50"), &tz());
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].due, at("2026-12-13T04:00"));
    }

    #[test]
    fn re_enabled_task_waits_for_its_next_due_time() {
        let (root, m, _dir) = test_server();
        let mut restart = task("", "04:00", Action::Restart);
        m.set_schedule("test", vec![restart.clone()]).unwrap();
        assert_eq!(m.plan(at("2026-12-10T03:30"), &tz()), []);
        // Désactivée à 3 h 40, réactivée à 4 h 05 : pas de redémarrage immédiat sans
        // avertissement, ni d'échéance « manquée ».
        restart.id = "t1".into();
        restart.enabled = false;
        m.set_schedule("test", vec![restart.clone()]).unwrap();
        assert_eq!(m.plan(at("2026-12-10T03:40"), &tz()), []);
        assert_eq!(m.plan(at("2026-12-10T03:50"), &tz()), []);
        restart.enabled = true;
        m.set_schedule("test", vec![restart.clone()]).unwrap();
        assert_eq!(m.plan(at("2026-12-10T04:05"), &tz()), []);
        assert_eq!(history(&m), []);
        let next = m.plan(at("2026-12-11T03:46"), &tz());
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].due, at("2026-12-11T04:00"));
        // Même chose quand MCSM redémarre pendant que la tâche est désactivée.
        restart.enabled = false;
        m.set_schedule("test", vec![restart.clone()]).unwrap();
        drop(m);
        let reopened = Manager::load(crate::paths::Paths::rooted(root.path())).unwrap();
        assert_eq!(reopened.plan(at("2026-12-13T12:00"), &tz()), []);
        restart.enabled = true;
        reopened.set_schedule("test", vec![restart]).unwrap();
        assert_eq!(reopened.plan(at("2026-12-13T12:01"), &tz()), []);
        assert_eq!(reopened.schedule("test").unwrap().history, []);
    }

    #[test]
    fn recreated_task_does_not_inherit_the_old_last_run() {
        let (root, m, _dir) = test_server();
        m.set_schedule("test", vec![task("", "04:00", Action::Backup)])
            .unwrap();
        assert_eq!(m.plan(at("2026-12-01T03:00"), &tz()), []);
        // Supprimée puis recréée (même identifiant t1) le 12, avant une relance de MCSM.
        m.set_schedule("test", Vec::new()).unwrap();
        m.set_schedule("test", vec![task("", "05:00", Action::Restart)])
            .unwrap();
        assert_eq!(m.detail("test").unwrap().config.schedule[0].id, "t1");
        drop(m);
        let reopened = Manager::load(crate::paths::Paths::rooted(root.path())).unwrap();
        assert_eq!(reopened.plan(at("2026-12-12T12:00"), &tz()), []);
        assert_eq!(reopened.schedule("test").unwrap().history, []);
    }

    #[test]
    fn hand_edited_invalid_tasks_never_run() {
        let (root, m, dir) = test_server();
        drop(m);
        // mcsm.toml modifié à la main : identifiant en double, commande `auth`, intervalle nul.
        let toml = std::fs::read_to_string(dir.join("mcsm.toml")).unwrap();
        let extra = r#"
[[schedule]]
id = "t1"
when = { kind = "daily", time = "04:00" }
action = { kind = "command", command = "auth login device" }

[[schedule]]
id = "t1"
when = { kind = "daily", time = "04:00" }
action = { kind = "backup" }

[[schedule]]
id = "t2"
when = { kind = "every", hours = 0 }
action = { kind = "command", command = "say a\nop Griefer" }
"#;
        std::fs::write(dir.join("mcsm.toml"), format!("{toml}{extra}")).unwrap();
        let m = Manager::load(crate::paths::Paths::rooted(root.path())).unwrap();
        assert_eq!(m.detail("test").unwrap().config.schedule.len(), 3);
        assert_eq!(m.plan(at("2026-12-10T03:00"), &tz()), []);
        assert_eq!(m.plan(at("2026-12-10T04:00"), &tz()), []);
        assert!(m.run_task_now("test", "t1").is_err());
        assert!(m.run_task_now("test", "t2").is_err());
        let view = m.schedule("test").unwrap();
        assert!(view.tasks.iter().all(|t| t.next.is_none()), "{view:?}");
    }

    #[test]
    fn a_task_never_runs_twice_at_once() {
        let (_root, m, _dir) = test_server();
        m.set_schedule("test", vec![task("", "04:00", Action::Backup)])
            .unwrap();
        assert_eq!(m.plan(at("2026-12-10T03:00"), &tz()), []);
        // « Lancer » en cours au moment de l'échéance : pas d'exécution planifiée en parallèle.
        lock(&m.scheduler)
            .manual
            .insert((ServerId("test".into()), "t1".into()));
        assert_eq!(m.plan(at("2026-12-10T04:00"), &tz()), []);
        lock(&m.scheduler)
            .manual
            .remove(&(ServerId("test".into()), "t1".into()));
        assert_eq!(m.plan(at("2026-12-10T04:01"), &tz()).len(), 1);
    }

    #[test]
    fn manual_runs_record_their_outcome() {
        let (_root, m, _dir) = test_server();
        m.set_schedule(
            "test",
            vec![
                task(
                    "",
                    "04:00",
                    Action::Command {
                        command: "say hop".into(),
                    },
                ),
                task("", "04:00", Action::Backup),
            ],
        )
        .unwrap();
        assert!(m.run_task_now("test", "t9").is_err());
        m.run_task_now("test", "t1").unwrap();
        m.run_task_now("test", "t2").unwrap();
        assert!(wait_for(|| history(&m).len() == 2));
        let h = history(&m);
        let cmd = h.iter().find(|e| e.task == "t1").unwrap();
        assert_eq!((cmd.outcome, cmd.manual), (Outcome::Skipped, true));
        let backup = h.iter().find(|e| e.task == "t2").unwrap();
        assert_eq!(backup.outcome, Outcome::Done, "{backup:?}");
        assert_eq!(m.backups("test").unwrap().len(), 1);
        // Journal des actions : origine « planning », la commande réduite à son verbe.
        let log = crate::audit::read(m.paths(), &crate::audit::Query::default());
        assert!(
            log.iter()
                .all(|e| e.origin == crate::audit::Origin::Schedule)
        );
        let ops: Vec<&str> = log.iter().map(|e| e.op.as_str()).collect();
        assert!(
            ops.contains(&"backup") && ops.contains(&"send_command"),
            "{log:?}"
        );
        assert!(log.iter().all(|e| !e.detail.contains("hop")), "{log:?}");
    }

    #[test]
    fn scheduled_restart_and_command_reach_the_running_server() {
        let (_root, m, dir) = test_server();
        fake_java(&m, &dir);
        m.set_schedule(
            "test",
            vec![
                task("", "04:00", Action::Restart),
                task(
                    "",
                    "04:00",
                    Action::Command {
                        command: "say coucou".into(),
                    },
                ),
            ],
        )
        .unwrap();
        m.start("test").unwrap();
        assert_eq!(
            m.wait_ready("test", Duration::from_secs(10)).unwrap(),
            RunState::Running
        );
        let tasks = m.detail("test").unwrap().config.schedule;
        let id = ServerId("test".into());
        let past = from_secs(Timestamp::now().as_second() - 2);
        m.execute(&Run {
            server: id.clone(),
            task: tasks[1].clone(),
            due: past,
            manual: false,
        });
        assert!(wait_for(|| m
            .logs("test", 0, 1000)
            .unwrap()
            .iter()
            .any(|l| l.text.contains("reçu: say coucou"))));
        m.execute(&Run {
            server: id,
            task: tasks[0].clone(),
            due: past,
            manual: false,
        });
        assert_eq!(
            m.wait_ready("test", Duration::from_secs(10)).unwrap(),
            RunState::Running
        );
        let h = history(&m);
        assert!(h.iter().all(|e| e.outcome == Outcome::Done), "{h:?}");
        assert!(
            m.logs("test", 0, 1000)
                .unwrap()
                .iter()
                .any(|l| l.text.contains("■"))
        );
        m.kill("test").unwrap();
    }

    #[test]
    fn countdown_stops_when_the_task_is_removed() {
        let (_root, m, dir) = test_server();
        fake_java(&m, &dir);
        m.set_schedule("test", vec![task("", "04:00", Action::Stop)])
            .unwrap();
        m.start("test").unwrap();
        m.wait_ready("test", Duration::from_secs(10)).unwrap();
        let t = m.detail("test").unwrap().config.schedule[0].clone();
        let soon = from_secs(Timestamp::now().as_second() + 3);
        let m2 = Arc::clone(&m);
        let run = Run {
            server: ServerId("test".into()),
            task: t,
            due: soon,
            manual: false,
        };
        let worker = std::thread::spawn(move || m2.execute(&run));
        m.set_schedule("test", Vec::new()).unwrap();
        worker.join().unwrap();
        assert_eq!(history(&m)[0].outcome, Outcome::Skipped);
        assert!(m.state(&ServerId("test".into())).is_alive());
        m.kill("test").unwrap();
    }

    #[test]
    fn view_lists_next_runs_in_host_time() {
        let (_root, m, _dir) = test_server();
        let mut weekly = task("", "20:30", Action::Backup);
        weekly.when = When::Daily {
            time: "20:30".into(),
            days: vec![Day::Sat],
        };
        let mut off = task("", "04:00", Action::Start);
        off.enabled = false;
        m.set_schedule("test", vec![weekly, off]).unwrap();
        let view = m.schedule("test").unwrap();
        assert!(
            view.tasks[0]
                .next
                .as_deref()
                .is_some_and(|n| n.ends_with("20:30"))
        );
        assert_eq!(view.tasks[1].next, None);
        assert_ne!(view.timezone, "");
    }

    /// Deux appareils ajoutent chacun une tâche à partir du même planning : la première tâche
    /// était effacée en silence.
    #[test]
    fn a_schedule_changed_elsewhere_is_not_overwritten() {
        let (_root, m, _) = test_server();
        let seen = m.schedule("test").unwrap().tasks;
        assert!(seen.is_empty());
        let phone = vec![task("", "04:00", Action::Backup)];
        let send = |tasks: Vec<Task>, expected: Vec<Task>| {
            crate::control::handle(
                &m,
                crate::control::Request::SetSchedule {
                    server: "test".into(),
                    tasks,
                    expected: Some(expected),
                },
            )
        };
        send(phone, Vec::new()).unwrap();
        assert!(send(vec![task("", "05:00", Action::Stop)], Vec::new()).is_err());
        let now: Vec<Task> = m
            .schedule("test")
            .unwrap()
            .tasks
            .into_iter()
            .map(|t| t.task)
            .collect();
        assert_eq!(now.len(), 1);
        assert_eq!(now[0].action, Action::Backup);
        send(Vec::new(), now).unwrap();
    }

    #[test]
    fn a_new_server_does_not_inherit_the_history_of_a_deleted_one() {
        let (_root, m, _) = test_server();
        m.set_schedule("test", vec![task("", "04:00", Action::Backup)])
            .unwrap();
        let id = ServerId("test".into());
        m.plan(Timestamp::now(), &TimeZone::UTC);
        assert!(
            m.persisted(&mut lock(&m.scheduler))
                .servers
                .contains_key("test")
        );
        m.delete(&id.0, false).unwrap();
        assert!(
            !m.persisted(&mut lock(&m.scheduler))
                .servers
                .contains_key("test")
        );
    }

    #[test]
    fn the_schedule_file_is_only_rewritten_when_it_changes() {
        let (_root, m, _) = test_server();
        m.set_schedule("test", vec![task("", "04:00", Action::Backup)])
            .unwrap();
        let now = Timestamp::now();
        m.plan(now, &TimeZone::UTC);
        // Une réécriture remettrait le contenu : le fichier modifié ici doit rester tel quel.
        std::fs::write(m.schedule_file(), "témoin").unwrap();
        m.plan(now, &TimeZone::UTC);
        assert_eq!(
            std::fs::read_to_string(m.schedule_file()).unwrap(),
            "témoin"
        );
    }
}
