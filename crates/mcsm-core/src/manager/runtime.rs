//! État d'exécution d'un serveur (processus, console, joueurs, authentification Hytale).

use crate::{tr, trf};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, ChildStdin};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Délai pendant lequel une URL d'autorisation est attendue après `auth login device`.
const LOGIN_WINDOW: Duration = Duration::from_mins(2);

use super::players::Players;
use super::{MAX_AUTO_RESTARTS, lock};
use crate::console::ConsoleBuffer;
use crate::hytale;
use crate::logparse::{self, Event};
use crate::model::{LogLine, RunState, Stream};

const LOG_CAPACITY: usize = 5000;

/// État d'exécution d'un serveur.
#[derive(Debug)]
pub(super) struct Runtime {
    pub(super) state: RunState,
    pub(super) child: Option<Child>,
    /// Port du processus lancé, même si le prochain démarrage en prévoit un autre.
    pub(super) launch_port: Option<u16>,
    pub(super) stdin: Option<ChildStdin>,
    log: ConsoleBuffer<LOG_CAPACITY>,
    next_seq: u64,
    /// Dernière ligne écrite avant le dernier lancement : les suivantes le concernent.
    before_launch: u64,
    pub(super) players: Players,
    pub(super) stop_requested: bool,
    /// Arrêt demandé par l'utilisateur (pas un redémarrage ni la fermeture de MCSM) : la
    /// sauvegarde à l'arrêt peut s'appliquer.
    pub(super) backup_after_stop: bool,
    pub(super) stop_deadline: Option<Instant>,
    pub(super) started_at: Option<Instant>,
    /// Heure du dernier lancement : seul un rapport de plantage écrit depuis le concerne.
    pub(super) launched_at: Option<std::time::SystemTime>,
    /// Durée de la dernière exécution, connue à l'arrêt.
    pub(super) last_uptime: Option<std::time::Duration>,
    /// Empreinte du dernier plantage et nombre de plantages identiques à la suite.
    pub(super) crash_streak: Option<(String, u32)>,
    pub(super) restarts: u32,
    /// URL d'autorisation Hytale en attente (`/auth login device`).
    pub(super) auth_url: Option<String>,
    /// État de l'authentification Hytale observé depuis le démarrage.
    pub(super) auth_status: hytale::AuthStatus,
    /// `auth persistence Encrypted` déjà envoyé pour ce démarrage.
    pub(super) persist_sent: bool,
    /// Hytale : instant de la dernière demande `auth login device`. Une URL d'autorisation
    /// n'est retenue que peu après une demande (sinon un joueur pourrait en coller une dans
    /// le chat pour faire approuver son propre code).
    pub(super) login_requested: Option<Instant>,
    /// Hytale : fichier d'identifiants chiffrés du serveur démarré.
    pub(super) auth_file: Option<PathBuf>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            state: RunState::Stopped,
            child: None,
            launch_port: None,
            stdin: None,
            log: ConsoleBuffer::default(),
            next_seq: 1,
            before_launch: 0,
            players: Players::default(),
            stop_requested: false,
            backup_after_stop: false,
            stop_deadline: None,
            started_at: None,
            launched_at: None,
            last_uptime: None,
            crash_streak: None,
            restarts: 0,
            auth_url: None,
            auth_status: hytale::AuthStatus::Unknown,
            persist_sent: false,
            login_requested: None,
            auth_file: None,
        }
    }
}

impl Runtime {
    pub(super) fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub(super) fn logs(&self, since: u64, max: usize) -> Vec<LogLine> {
        // Les numéros sont croissants : ne parcourir que la fin du tampon.
        let mut fresh: Vec<_> = self
            .log
            .lines()
            .iter()
            .rev()
            .take_while(|line| line.seq > since)
            .take(max)
            .cloned()
            .collect();
        fresh.reverse();
        fresh
    }

    /// Numéro de la dernière ligne écrite.
    pub(super) const fn last_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    /// Un nouveau lancement commence ici dans la console.
    pub(super) const fn mark_launch(&mut self) {
        self.before_launch = self.last_seq();
    }

    /// Dernières lignes de console du dernier lancement.
    pub(super) fn launch_logs(&self, max: usize) -> Vec<LogLine> {
        self.logs(self.before_launch, max)
    }

    pub(super) fn push(&mut self, stream: Stream, text: String) {
        self.log.push(LogLine {
            seq: self.next_seq,
            stream,
            text,
        });
        self.next_seq = self.next_seq.saturating_add(1);
    }

    /// Suit l'authentification Hytale ; rend les identifiants persistants dès qu'elle réussit
    /// (Hytale ne garde sinon les jetons qu'en mémoire).
    fn track_auth(&mut self, line: &str) {
        use hytale::{AuthSignal, AuthStatus};
        let Some(signal) = hytale::auth_signal(line) else {
            return;
        };
        self.auth_status = match signal {
            AuthSignal::DeviceUrl(url) => {
                let expected = self
                    .login_requested
                    .take()
                    .is_some_and(|t| t.elapsed() < LOGIN_WINDOW);
                if !expected {
                    self.push(
                        Stream::Mcsm,
                        tr!(
                            "⚠ Lien d'autorisation ignoré : aucune connexion n'a été demandée",
                            "⚠ Authorization link ignored: no sign-in was requested"
                        )
                        .into(),
                    );
                    return;
                }
                self.auth_url = Some(url.to_owned());
                self.persist_sent = false;
                AuthStatus::Pending
            }
            // Connexion rechargée depuis auth.enc : déjà enregistrée.
            AuthSignal::Success if self.auth_status == AuthStatus::Saved => AuthStatus::Saved,
            AuthSignal::Success | AuthSignal::MemoryOnly => {
                self.auth_url = None;
                self.persist(tr!("enregistrement des identifiants", "saving credentials"));
                AuthStatus::MemoryOnly
            }
            AuthSignal::Saved => AuthStatus::Saved,
            AuthSignal::SaveFailed => AuthStatus::SaveFailed,
            AuthSignal::NeedsLogin => {
                // Identifiants déjà enregistrés : passer en stockage chiffré les recharge.
                if self.auth_file.as_ref().is_some_and(|f| f.is_file()) {
                    self.persist(tr!(
                        "rechargement des identifiants enregistrés",
                        "reloading saved credentials"
                    ));
                }
                AuthStatus::NeedsLogin
            }
        };
    }

    /// Envoie `auth persistence Encrypted` une fois par démarrage.
    pub(super) fn persist(&mut self, why: &str) {
        if self.persist_sent {
            return;
        }
        self.persist_sent = true;
        if self.write_line(hytale::PERSIST_COMMAND).is_ok() {
            self.push(
                Stream::Mcsm,
                format!("> {} ({why})", hytale::PERSIST_COMMAND),
            );
        }
    }

    pub(super) fn apply(&mut self, line: &str) {
        if self.auth_file.is_some() {
            self.track_auth(line);
        }
        match logparse::parse(line) {
            Some(Event::Ready) if self.state == RunState::Starting => {
                self.state = RunState::Running;
                self.restarts = 0;
            }
            Some(Event::Joined(name)) => self.players.join(name),
            Some(Event::Left(name)) => self.players.leave(name),
            Some(Event::Identified { name, uuid }) => self.players.identify(&name, uuid),
            Some(Event::Ready) | None => {}
        }
    }

    /// Commande saisie dans la console ou envoyée par le bouton de connexion.
    pub(super) fn send_command(&mut self, command: &str) -> std::io::Result<()> {
        self.push(Stream::Mcsm, format!("> {command}"));
        self.write_line(command)?;
        let mut words = command.split_ascii_whitespace();
        if self.auth_file.is_some()
            && words.next().is_some_and(|s| s.eq_ignore_ascii_case("auth"))
            && words
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("login"))
        {
            self.persist_sent = false;
            self.login_requested = Some(Instant::now());
        }
        Ok(())
    }

    pub(super) fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| std::io::Error::other(tr!("stdin fermé", "stdin closed")))?;
        // Défense en profondeur : jamais plus d'une ligne vers la console du serveur.
        if line.chars().any(super::process::is_forbidden_in_command) {
            return Err(std::io::Error::other(tr!(
                "commande sur plusieurs lignes refusée",
                "multi-line command refused"
            )));
        }
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }
}

/// Vérifie la fin du processus ; `Some(redémarrer ?)` s'il s'est terminé.
pub(super) fn poll_exit(rt: &Mutex<Runtime>) -> Option<bool> {
    let mut guard = lock(rt);
    if guard.stop_deadline.is_some_and(|d| Instant::now() >= d) {
        guard.push(
            Stream::Mcsm,
            tr!(
                "⚠ Arrêt trop long, processus tué",
                "⚠ Stop took too long, process killed"
            )
            .into(),
        );
        if let Some(child) = guard.child.as_mut() {
            // Ignoré volontairement : le processus a pu se terminer entre-temps.
            kill_tree(child);
        }
        guard.stop_deadline = None;
    }
    let exited = guard.child.as_mut().map_or(Ok(Some(None)), |c| {
        c.try_wait().map(|s| s.map(|st| st.code()))
    });
    if let Ok(Some(_)) = exited {
        guard.child = None;
        guard.launch_port = None;
        guard.stdin = None;
        guard.players.disconnect_all();
    }
    // Publier le dernier lot avant de signaler l'arrêt, sans maintenir le verrou
    // pendant la synchronisation du disque.
    let pending = guard.players.pending_write();
    if !pending.is_empty() {
        drop(guard);
        let result = pending
            .iter()
            .try_for_each(|(path, bytes)| crate::fsutil::write_atomic(path, bytes, 0o600));
        guard = lock(rt);
        if let Err(e) = result {
            guard.push(
                Stream::Mcsm,
                trf!(
                    "⚠ Enregistrement de l'historique des joueurs impossible : {e}",
                    "⚠ Could not save player history: {e}"
                ),
            );
        }
    }
    let Ok(Some(code)) = exited else {
        return None;
    };
    guard.login_requested = None;
    guard.auth_url = None;
    guard.auth_file = None;
    guard.last_uptime = guard.started_at.map(|t| t.elapsed());
    guard.started_at = None;
    let clean = guard.stop_requested || code == Some(0);
    if clean {
        guard.crash_streak = None;
    }
    guard.state = if clean {
        RunState::Stopped
    } else {
        RunState::Crashed { code }
    };
    guard.push(
        Stream::Mcsm,
        if clean {
            tr!("■ Serveur arrêté", "■ Server stopped").into()
        } else {
            trf!(
                "✖ Le serveur s'est arrêté brutalement ({})",
                "✖ The server stopped abruptly ({})",
                crate::error::exit_label(code)
            )
        },
    );
    let restarts = guard.restarts;
    if !clean {
        guard.restarts = restarts.saturating_add(1);
    }
    drop(guard);
    Some(!clean && restarts < MAX_AUTO_RESTARTS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_keeps_the_newest_lines_within_both_limits() {
        let mut rt = Runtime::default();
        for _ in 0..=LOG_CAPACITY {
            rt.push(Stream::Out, "small".into());
        }
        assert_eq!(rt.log.lines().len(), LOG_CAPACITY);
        assert_eq!(rt.log.lines().front().unwrap().seq, 2);
        rt.push(Stream::Out, "a".repeat(crate::console::MAX_TEXT_BYTES));
        rt.push(Stream::Err, "b".into());
        rt.push(Stream::Out, "c".into());
        let remaining = rt.logs(0, usize::MAX);
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].text, "b");
        assert_eq!(rt.logs(remaining[0].seq, 2), remaining[1..]);
        assert_eq!(rt.logs(0, 1), remaining[1..]);
        assert_eq!(rt.logs(0, 0), Vec::<LogLine>::new());
    }

    #[test]
    fn minecraft_output_cannot_trigger_hytale_authentication() {
        let mut rt = Runtime::default();
        rt.apply("Authentication successful!");
        assert_eq!(rt.auth_status, hytale::AuthStatus::Unknown);
        assert!(!rt.persist_sent);
        rt.auth_file = Some("auth.enc".into());
        rt.apply("Authentication successful!");
        assert_eq!(rt.auth_status, hytale::AuthStatus::MemoryOnly);
    }
}

/// Descendants d'un processus (`/proc/<pid>/task/*/children`), les plus profonds d'abord.
fn descendants(pid: u32, out: &mut Vec<u32>, depth: u8) {
    if depth > 8 {
        return;
    }
    let tasks = std::path::PathBuf::from(format!("/proc/{pid}/task"));
    let Ok(entries) = std::fs::read_dir(tasks) else {
        return;
    };
    for task in entries.flatten() {
        let children = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
        for child in children
            .split_whitespace()
            .filter_map(|c| c.parse::<u32>().ok())
        {
            descendants(child, out, depth.saturating_add(1));
            out.push(child);
        }
    }
}

/// Tue le serveur et ses processus enfants : `horizon-server` lance le jeu dans un processus
/// à part, qui garderait sinon le monde et le port après « Tuer ».
pub(super) fn kill_tree(child: &mut Child) {
    let mut pids = Vec::new();
    descendants(child.id(), &mut pids, 0);
    if !pids.is_empty() {
        // Ignoré volontairement : un enfant a pu se terminer entre-temps.
        let _ = std::process::Command::new("kill")
            .arg("-KILL")
            .args(pids.iter().map(u32::to_string))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = child.kill();
}

#[cfg(test)]
mod kill_tests {
    use super::*;

    fn alive(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| s.split_whitespace().nth(2).is_none_or(|state| state != "Z"))
    }

    #[test]
    fn killing_a_server_also_kills_the_game_it_started() {
        // Comme `horizon-server run` : un superviseur qui lance le jeu dans un enfant.
        let mut supervisor = std::process::Command::new("sh")
            .args(["-c", "sleep 300 & wait"])
            .spawn()
            .unwrap();
        let pid = supervisor.id();
        let mut game = None;
        for _ in 0..200 {
            let mut found = Vec::new();
            descendants(pid, &mut found, 0);
            if let Some(child) = found.first() {
                game = Some(*child);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let game = game.expect("le jeu doit démarrer");
        kill_tree(&mut supervisor);
        supervisor.wait().unwrap();
        for _ in 0..200 {
            if !alive(game) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("le jeu ({game}) tourne encore après « Tuer »");
    }
}
