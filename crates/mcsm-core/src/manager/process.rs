//! Cycle de vie des processus : démarrage, arrêt, console.

use crate::{tr, trf};
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use super::runtime::{Runtime, poll_exit};
use super::{Manager, STOP_GRACE, eula_accepted, is_hytale, lock};
use crate::error::{Error, IoContext, Result};
use crate::hytale;
use crate::model::{Launch, LogLine, RunState, ServerId, Stream};
use crate::topology;

/// Attente avant un redémarrage automatique.
#[cfg(not(test))]
const AUTO_RESTART_DELAY: Duration = Duration::from_secs(5);
#[cfg(test)]
const AUTO_RESTART_DELAY: Duration = Duration::from_millis(100);

/// Intervalle entre deux vérifications d'une opération sur les fichiers en cours.
const FILES_POLL: Duration = Duration::from_millis(200);

/// Longueur maximale d'une ligne de console gardée : un serveur (ou un mod) qui écrit des
/// centaines de Mio sans retour à la ligne ne doit pas faire exploser la mémoire de MCSM.
const MAX_LINE: usize = 32 * 1024;
/// Commande console la plus longue : tient dans le tube vers le serveur (64 Kio sous Linux).
const MAX_COMMAND: usize = 32 * 1024;

/// Lit une ligne dans `buf`, en n'en gardant que `max` octets (le reste est lu puis jeté).
/// `Ok(None)` : fin du flux ; `Ok(Some(true))` : ligne tronquée.
fn read_capped(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<Option<bool>> {
    let mut truncated = false;
    let mut any = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(any.then_some(truncated));
        }
        any = true;
        let (take, end) = chunk
            .iter()
            .position(|&b| b == b'\n')
            .map_or((chunk.len(), false), |i| (i.saturating_add(1), true));
        let keep = take.min(max.saturating_sub(buf.len()));
        buf.extend_from_slice(chunk.get(..keep).unwrap_or_default());
        truncated |= keep < take;
        reader.consume(take);
        if end {
            return Ok(Some(truncated));
        }
    }
}

/// Processus d'un serveur de jeu : Java, Horizon, ou un script à la place de Java (`-Xmx…`,
/// `-jar`). Un terminal ou un éditeur ouvert dans le dossier n'en est pas un.
fn is_game_server(proc_dir: &std::path::Path) -> bool {
    let named = std::fs::read_link(proc_dir.join("exe"))
        .ok()
        .and_then(|exe| {
            exe.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
        })
        .is_some_and(|name| name.starts_with("java") || name.starts_with("horizon"));
    named
        || std::fs::read(proc_dir.join("cmdline")).is_ok_and(|line| {
            line.split(|b| *b == 0)
                .any(|arg| arg == b"-jar" || arg.starts_with(b"-Xmx"))
        })
}

/// Serveur de jeu dont le dossier de travail est `dir` : lancé par une instance de MCSM arrêtée
/// brutalement (ou à la main), que cette instance-ci ne connaît pas.
pub(super) fn process_running_in(dir: &std::path::Path) -> Option<u32> {
    find_process_in(dir, is_game_server)
}

/// N'importe quel programme dont le dossier de travail est `dir` : avant de remplacer les
/// fichiers, même un terminal ou un éditeur compte.
pub(super) fn any_process_in(dir: &std::path::Path) -> Option<u32> {
    find_process_in(dir, |_| true)
}

fn find_process_in(
    dir: &std::path::Path,
    accept: impl Fn(&std::path::Path) -> bool,
) -> Option<u32> {
    let dir = dir.canonicalize().ok()?;
    let me = std::process::id();
    std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != me)
        .find(|pid| {
            let proc_dir = std::path::Path::new("/proc").join(pid.to_string());
            std::fs::read_link(proc_dir.join("cwd")).is_ok_and(|cwd| cwd == dir)
                && accept(&proc_dir)
        })
}

/// Ligne de commande d'un serveur : Java (épinglé sur ses cœurs), mémoire, arguments, lancement.
fn command_for(entry: &crate::registry::Entry, java: &std::path::Path) -> Command {
    // Épinglage CPU : `taskset` exécute ensuite Java dans le même processus (même PID).
    let mut cmd = entry.config.cpu.cores().map_or_else(
        || Command::new(java),
        |cores| {
            let mut c = Command::new("taskset");
            c.arg("-c").arg(topology::format_cpu_list(cores)).arg(java);
            c
        },
    );
    cmd.arg(format!("-Xms{}M", entry.config.memory.min_mb()))
        .arg(format!("-Xmx{}M", entry.config.memory.max_mb()))
        .args(&entry.config.jvm_args);
    match &entry.config.launch {
        Launch::Jar { jar } => cmd.arg("-jar").arg(jar).arg("nogui"),
        Launch::ArgsFile { args_file } => cmd.arg(format!("@{}", args_file.display())).arg("nogui"),
        // Horizon ne passe jamais par Java (voir `command_and_banner`).
        Launch::Horizon { .. } => &mut cmd,
        Launch::Hytale {
            jar,
            assets,
            port,
            auth,
            backup_minutes,
        } => cmd.args(hytale::launch_args(
            &entry.dir,
            jar,
            assets,
            *port,
            *auth,
            *backup_minutes,
        )),
    };
    cmd
}

impl Manager {
    // ---------------------------------------------------------------- processus

    /// Commande de lancement, programme lancé (pour les erreurs) et ligne d'accueil.
    fn command_and_banner(
        &self,
        entry: &crate::registry::Entry,
    ) -> Result<(Command, std::path::PathBuf, String)> {
        if let crate::model::Flavor::Horizon { tag, .. } = &entry.config.flavor {
            let toolkit = crate::horizon::Toolkit::new(&self.paths.data_dir);
            let program = toolkit.server_program(tag)?;
            if !program.is_file() {
                return Err(Error::Invalid(trf!(
                    "Horizon {tag} n'est pas installé sur ce PC : utilise « Mettre à jour Horizon » dans Configuration",
                    "Horizon {tag} is not installed on this PC: use “Update Horizon” in Configuration"
                )));
            }
            let cmd = toolkit.run_command(&program, entry.config.cpu.cores());
            let banner = trf!("▶ Démarrage d'Horizon {tag}", "▶ Starting Horizon {tag}");
            return Ok((cmd, program, banner));
        }
        let java = self.java_for(&entry.config)?;
        let banner = trf!(
            "▶ Démarrage avec {} ({} Mio max)",
            "▶ Starting with {} ({} MiB max)",
            java.display(),
            entry.config.memory.max_mb()
        );
        Ok((command_for(entry, &java), java, banner))
    }

    /// Démarre un serveur (à la demande : le compteur de redémarrages automatiques repart de 0).
    ///
    /// # Errors
    /// Déjà démarré, EULA non acceptée, Java absent, échec du lancement.
    pub fn start(&self, key: &str) -> Result<()> {
        self.launch(key, true)
    }

    /// Attend la fin d'une sauvegarde (ou d'une autre opération sur les fichiers) du serveur.
    pub(super) fn wait_files_free(&self, id: &ServerId) {
        while self.backup_running(id) {
            std::thread::sleep(FILES_POLL);
        }
    }

    /// Démarre un serveur dès que ses fichiers sont libres : une sauvegarde en cours retarde le
    /// démarrage au lieu de le faire échouer (redémarrage, tâche planifiée).
    ///
    /// # Errors
    /// Voir [`Self::start`].
    pub(super) fn start_when_free(&self, key: &str) -> Result<()> {
        let (id, _) = self.entry(key)?;
        loop {
            self.wait_files_free(&id);
            let result = self.start(key);
            // Une autre opération a pu commencer juste avant le lancement : attendre encore.
            if result.is_ok() || !self.backup_running(&id) {
                return result;
            }
        }
    }

    fn launch(&self, key: &str, manual: bool) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        // Avant les vérifications du port et du dossier, qui verraient ce serveur-ci comme
        // un autre programme.
        if lock(&self.runtime(&id)).state.is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        if !is_hytale(&entry) && !eula_accepted(&entry.dir) {
            return Err(Error::Invalid(trf!(
                "l'EULA Minecraft n'est pas acceptée pour « {} » (https://aka.ms/MinecraftEULA) — accepte-la dans Configuration",
                "the Minecraft EULA is not accepted for “{}” (https://aka.ms/MinecraftEULA) — accept it in Configuration",
                entry.config.name
            )));
        }
        let reservation = self.ensure_port_available_to_start(&id, &entry)?;
        if let Some(pid) = process_running_in(&entry.dir) {
            return Err(Error::Invalid(trf!(
                "un programme (PID {pid}) tourne déjà dans le dossier de « {} », sans doute un serveur resté actif après un arrêt brutal de MCSM : arrête-le (kill {pid}) avant de le redémarrer, sinon deux serveurs écriraient le même monde",
                "a program (PID {pid}) is already running in the folder of “{}”, probably a server left running after MCSM was killed: stop it (kill {pid}) before starting again, otherwise two servers would write the same world",
                entry.config.name
            )));
        }
        let (mut cmd, program, banner) = self.command_and_banner(&entry)?;
        // Horizon : un mod retiré du registre ne doit pas être chargé (comme le lanceur).
        let revoked = self.disable_revoked_at_start(&id, &entry);
        // Tenu jusqu'au passage à `Starting` : une sauvegarde ou une restauration ne peut pas
        // commencer entre cette vérification et le lancement (voir `restore_backup`).
        let busy = lock(&self.backups_running);
        if busy.contains(&id) {
            return Err(Error::Invalid(trf!(
                "une opération sur les fichiers de « {} » est en cours : attends qu'elle se termine",
                "a file operation on “{}” is running: wait for it to finish",
                entry.config.name
            )));
        }
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if guard.state.is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        // Lu sous ce verrou : `shutdown_all` lève le drapeau avant de le prendre pour lister les
        // serveurs, et voit donc tout serveur lancé juste avant.
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Invalid(
                tr!(
                    "MCSM se ferme : démarrage annulé",
                    "MCSM is closing: start cancelled"
                )
                .into(),
            ));
        }
        // Horizon : `server.toml` a pu être modifié depuis (à la main, par les outils de
        // fichiers) ; ce que MCSM gère (programme lancé, panneau, API, sauvegardes et
        // redémarrage d'Horizon) est rétabli avant chaque lancement.
        if matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. })
            && entry.dir.join(crate::horizon::SETTINGS_FILE).is_file()
        {
            crate::horizon::apply_managed_settings(&entry.dir)?;
        }
        if manual {
            guard.restarts = 0;
            // Démarrage à la main après correction : trois nouvelles chances.
            guard.crash_streak = None;
        }
        guard.launched_at = Some(std::time::SystemTime::now());
        let players = self.load_players(&entry.dir);
        cmd.current_dir(&entry.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().at(&program)?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        guard.stdin = child.stdin.take();
        guard.mark_launch();
        guard.push(Stream::Mcsm, banner);
        for message in revoked {
            guard.push(Stream::Mcsm, message);
        }
        guard.child = Some(child);
        guard.launch_port = Some(reservation.port);
        guard.state = RunState::Starting;
        guard.stop_requested = false;
        guard.backup_after_stop = false;
        guard.stop_deadline = None;
        guard.started_at = Some(Instant::now());
        guard.players = players;
        guard.login_requested = None;
        guard.auth_url = None;
        guard.auth_status = hytale::AuthStatus::Unknown;
        guard.persist_sent = false;
        guard.auth_file = is_hytale(&entry).then(|| entry.dir.join(hytale::AUTH_FILE));
        drop(guard);
        drop(busy);
        drop(reservation);
        if let Some(out) = stdout {
            self.spawn_reader(Arc::clone(&rt), out, Stream::Out);
        }
        if let Some(err) = stderr {
            self.spawn_reader(Arc::clone(&rt), err, Stream::Err);
        }
        self.spawn_supervisor(id, rt);
        self.notify();
        Ok(())
    }

    pub(super) fn spawn_reader(
        &self,
        rt: Arc<Mutex<Runtime>>,
        pipe: impl Read + Send + 'static,
        stream: Stream,
    ) {
        let pid = lock(&rt).pid();
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            let mut buf = Vec::new();
            while let Ok(Some(truncated)) = read_capped(&mut reader, &mut buf, MAX_LINE) {
                // Couleurs de la console retirées avant toute analyse (lien d'autorisation…).
                let raw = String::from_utf8_lossy(&buf);
                // Sans le retour à la ligne, le cas courant reste emprunté dans strip.
                let mut line = crate::ansi::strip(raw.trim_end_matches(['\r', '\n'])).into_owned();
                line.truncate(line.trim_end().len());
                if truncated {
                    line.push_str(tr!(" … [tronquée]", " … [truncated]"));
                }
                buf.clear();
                {
                    let mut guard = lock(&rt);
                    // Les derniers octets d'un ancien processus peuvent arriver après
                    // l'arrêt, voire le redémarrage. Garder la trace sans modifier l'état.
                    if pid.is_some() && guard.pid() == pid {
                        guard.apply(&line);
                    }
                    guard.push(stream, line);
                }
                if let Some(m) = me.upgrade() {
                    m.notify();
                }
            }
        });
    }

    pub(super) fn spawn_supervisor(&self, id: ServerId, rt: Arc<Mutex<Runtime>>) {
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let restart = loop {
                std::thread::sleep(Duration::from_millis(300));
                if let Some(restart) = poll_exit(&rt) {
                    break restart;
                }
            };
            let Some(manager) = me.upgrade() else { return };
            manager.notify();
            let config = manager.entry(&id.0).ok().map(|(_, e)| e.config);
            let auto = config.as_ref().is_some_and(|c| c.auto_restart);
            let crashed = matches!(lock(&rt).state, crate::model::RunState::Crashed { .. });
            let hold = crashed && manager.after_crash(&id, restart && auto);
            manager.notify();
            let stopped_by_user = {
                let g = lock(&rt);
                g.backup_after_stop && g.state == crate::model::RunState::Stopped
            };
            if stopped_by_user && config.is_some_and(|c| c.backup.on_stop) {
                manager.backup_on_stop(&id, &rt);
            }
            if restart && auto && !hold {
                let crashed_run = lock(&rt).launched_at;
                std::thread::sleep(AUTO_RESTART_DELAY);
                // Pas de relance pendant une sauvegarde ou une restauration du même serveur.
                manager.wait_files_free(&id);
                // Entre-temps, l'utilisateur a pu couper la relance automatique, ou démarrer
                // (puis arrêter) le serveur lui-même : sa décision l'emporte.
                let still_wanted = manager
                    .entry(&id.0)
                    .is_ok_and(|(_, e)| e.config.auto_restart);
                let untouched = {
                    let g = lock(&rt);
                    matches!(g.state, crate::model::RunState::Crashed { .. })
                        && g.launched_at == crashed_run
                };
                if !(still_wanted && untouched) {
                    return;
                }
                lock(&rt).push(
                    Stream::Mcsm,
                    tr!("↻ Redémarrage automatique", "↻ Automatic restart").into(),
                );
                if let Err(e) = manager.launch(&id.0, false) {
                    lock(&rt).push(
                        Stream::Mcsm,
                        trf!("✖ Redémarrage impossible : {e}", "✖ Restart failed: {e}"),
                    );
                }
            }
        });
    }

    /// Demande un arrêt propre (`stop`), tué après 60 s.
    ///
    /// # Errors
    /// Serveur inconnu ou non démarré.
    pub fn stop(&self, key: &str) -> Result<()> {
        self.request_stop(key, true)
    }

    /// Arrêt propre ; `by_user` autorise la sauvegarde à l'arrêt (faux pour un redémarrage ou
    /// la fermeture de MCSM, qui ne doivent pas attendre une sauvegarde).
    pub(super) fn request_stop(&self, key: &str, by_user: bool) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if !guard.state.is_alive() {
            return Err(Error::NotRunning(entry.config.name));
        }
        guard.stop_requested = true;
        guard.backup_after_stop = by_user;
        guard.state = RunState::Stopping;
        guard.stop_deadline = Instant::now().checked_add(STOP_GRACE);
        if guard.write_line("stop").is_err()
            && let Some(child) = guard.child.as_mut()
        {
            super::runtime::kill_tree(child);
        }
        drop(guard);
        self.notify();
        Ok(())
    }

    /// Tue le processus immédiatement.
    ///
    /// # Errors
    /// Serveur inconnu ou non démarré.
    pub fn kill(&self, key: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        guard.stop_requested = true;
        let child = guard
            .child
            .as_mut()
            .ok_or(Error::NotRunning(entry.config.name))?;
        super::runtime::kill_tree(child);
        drop(guard);
        Ok(())
    }

    /// Attend que le serveur atteigne `Running` (ou s'arrête). Renvoie l'état final.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn wait_ready(&self, key: &str, timeout: Duration) -> Result<RunState> {
        let (id, _) = self.entry(key)?;
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let state = self.state(&id);
            let timed_out = deadline.is_none_or(|d| Instant::now() >= d);
            if matches!(state, RunState::Running) || !state.is_alive() || timed_out {
                return Ok(state);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    pub(super) fn wait_stopped(&self, id: &ServerId, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let state = self.state(id);
            if !state.is_alive() {
                return true;
            }
            if deadline.is_none_or(|d| Instant::now() >= d) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Arrête puis redémarre (bloquant). Une sauvegarde en cours se termine d'abord, serveur
    /// toujours en marche : arrêté avant, il ne pourrait pas redémarrer et resterait éteint.
    ///
    /// # Errors
    /// Voir [`Self::stop`] et [`Self::start`].
    pub fn restart(&self, key: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        if self.state(&id).is_alive() {
            self.wait_files_free(&id);
            if self.state(&id) == RunState::Stopped {
                // Arrêté à la main pendant l'attente : cette décision l'emporte.
                return Err(Error::NotRunning(entry.config.name));
            }
        }
        if self.state(&id).is_alive() {
            self.request_stop(key, false)?;
            if !self.wait_stopped(&id, STOP_GRACE.saturating_add(Duration::from_secs(5))) {
                return Err(Error::Invalid(trf!(
                    "« {} » ne s'arrête pas",
                    "“{}” does not stop",
                    entry.config.name
                )));
            }
        }
        self.start_when_free(key)
    }

    /// Envoie une commande à la console.
    ///
    /// # Errors
    /// Serveur inconnu ou non démarré.
    pub fn send_command(&self, key: &str, command: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        let command = console_command(command);
        // Une seule ligne : un retour à la ligne glisserait une seconde commande (par exemple
        // `auth login device`) derrière une commande permise.
        if let Some(bad) = command.chars().find(|c| is_forbidden_in_command(*c)) {
            return Err(Error::Invalid(trf!(
                "caractère interdit dans une commande console : U+{:04X} (une seule ligne, sans caractère de contrôle)",
                "forbidden character in a console command: U+{:04X} (a single line, no control characters)",
                u32::from(bad)
            )));
        }
        // Un serveur qui ne lit pas sa console (démarrage, gel) laisse le tube se remplir. Une
        // commande plus grande que le tube bloquerait MCSM, verrou du serveur en main.
        if command.len() > MAX_COMMAND {
            return Err(Error::Invalid(trf!(
                "commande trop longue (au plus {MAX_COMMAND} octets)",
                "command too long (at most {MAX_COMMAND} bytes)"
            )));
        }
        let rt = self.runtime(&id);
        let mut guard = lock(&rt);
        if !guard.state.is_alive() {
            return Err(Error::NotRunning(entry.config.name));
        }
        guard.send_command(command).at(&entry.dir)?;
        drop(guard);
        self.notify();
        Ok(())
    }

    /// Lignes de console après `since` (exclu), au plus `max` dernières.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn logs(&self, key: &str, since: u64, max: usize) -> Result<Vec<LogLine>> {
        let id = lock(&self.registry).resolve(key)?.0.clone();
        Ok(self.read_runtime(&id, |rt| rt.logs(since, max)))
    }

    /// Lit `logs/latest.log` (utile quand le serveur a été lancé hors de MCSM).
    ///
    /// # Errors
    /// Serveur inconnu ou fichier absent.
    pub fn latest_log_file(&self, key: &str, max_lines: usize) -> Result<Vec<String>> {
        let (_, entry) = self.entry(key)?;
        let logs = entry.dir.join("logs");
        // Les journaux, comme les fichiers ordinaires, restent dans le dossier du serveur.
        if !logs.symlink_metadata().at(&logs)?.is_dir() {
            return Err(Error::UnsafePath("logs".into()));
        }
        let latest = logs.join("latest.log");
        // Hytale n'écrit pas de latest.log : on prend le journal le plus récent.
        let file = if latest.symlink_metadata().is_ok_and(|m| m.is_file()) {
            latest
        } else {
            std::fs::read_dir(&logs)
                .at(&logs)?
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "log"))
                .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
                .ok_or_else(|| {
                    Error::Invalid(trf!(
                        "aucun journal dans {}",
                        "no log in {}",
                        logs.display()
                    ))
                })?
        };
        let text = tail(&file, LOG_TAIL_BYTES)?;
        // Ne pas indexer les millions de lignes possibles des 4 derniers Mio.
        let mut lines: Vec<String> = text
            .lines()
            .rev()
            .take(max_lines)
            .map(|l| l.chars().take(MAX_LOG_LINE_CHARS).collect())
            .collect();
        lines.reverse();
        Ok(lines)
    }

    /// Une sauvegarde, une installation ou une autre tâche est-elle en cours ?
    #[must_use]
    pub fn has_pending_work(&self) -> bool {
        !lock(&self.backups_running).is_empty()
            || !lock(&self.content_writes).is_empty()
            || self
                .jobs()
                .iter()
                .any(|j| matches!(j.status, super::JobStatus::Running { .. }))
    }

    /// Attend la fin des tâches en cours, `timeout` au plus. Vrai s'il n'en reste aucune.
    pub fn wait_pending_work(&self, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        while self.has_pending_work() {
            if deadline.is_none_or(|d| Instant::now() >= d) {
                return false;
            }
            std::thread::sleep(FILES_POLL);
        }
        true
    }

    /// Arrête proprement tous les serveurs (fermeture de l'application), puis laisse finir les
    /// sauvegardes et les tâches en cours (`timeout` au plus pour chaque étape).
    ///
    /// Plus aucun serveur ne démarre ensuite : un redémarrage en cours (à la main, planifié ou
    /// après un crash) relancerait sinon un serveur que MCSM laisserait derrière lui.
    pub fn shutdown_all(&self, timeout: Duration) {
        self.closing.store(true, Ordering::SeqCst);
        let alive: Vec<ServerId> = lock(&self.registry)
            .iter()
            .map(|(id, _)| id.clone())
            .filter(|id| self.state(id).is_alive())
            .collect();
        // Ignorés volontairement : un serveur peut s'être arrêté entre la liste et l'ordre
        // (`NotRunning`), ce qui est le but recherché ; l'attente ci-dessous fait foi.
        for id in &alive {
            let _ = self.request_stop(&id.0, false);
        }
        for id in &alive {
            if !self.wait_stopped(id, timeout) {
                let _ = self.kill(&id.0);
            }
        }
        // Délai dépassé : MCSM quitte quand même, l'archive partielle est effacée plus tard.
        let _ = self.wait_pending_work(timeout);
    }

    /// Nombre de serveurs en cours d'exécution.
    #[must_use]
    pub fn running_count(&self) -> usize {
        lock(&self.runtimes)
            .values()
            .filter(|rt| lock(rt).state.is_alive())
            .count()
    }
}

/// Longueur maximale d'une ligne renvoyée par `latest_log_file`.
const MAX_LOG_LINE_CHARS: usize = 2000;

/// Octets lus au plus à la fin d'un journal (un `latest.log` peut peser des centaines de Mo).
const LOG_TAIL_BYTES: u64 = 4 * 1024 * 1024;

/// Fin d'un fichier texte, sans le charger entièrement.
fn tail(file: &std::path::Path, max: u64) -> Result<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut f = std::fs::File::open(file).at(file)?;
    let len = f.metadata().at(file)?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(max))).at(file)?;
    let mut bytes = Vec::new();
    f.take(max).read_to_end(&mut bytes).at(file)?;
    // Le début du fragment peut tomber au milieu d'un caractère UTF-8.
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Commande telle que la console la reçoit : sans espaces autour ni `/` en tête (même
/// `/ auth` ou `//auth`), pour que les vérifications (`auth` réservé…) voient la même chose.
#[must_use]
pub fn console_command(command: &str) -> &str {
    command
        .trim()
        .trim_start_matches(|c: char| c == '/' || c.is_whitespace())
}

/// Caractère refusé dans une commande console : contrôles (dont `\r`, `\n`) et séparateurs
/// de ligne Unicode.
#[must_use]
pub fn is_forbidden_in_command(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{85}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::Settings;
    use std::os::unix::fs::PermissionsExt as _;

    /// Faux Java : note son lancement, se dit prêt, puis attend `stop` (ou plante après
    /// `crash_after` secondes).
    fn scripted_server(m: &Manager, dir: &std::path::Path, crash_after: Option<f32>, auto: bool) {
        let java = dir.join("fake-java.sh");
        let body = crash_after.map_or_else(
            || "while read l; do [ \"$l\" = stop ] && exit 0; done".to_owned(),
            |s| format!("sleep {s}; exit 1"),
        );
        std::fs::write(
            &java,
            format!("#!/bin/sh\necho x >> launches\necho 'Done (0.1s)! For help, type \"help\"'\n{body}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
        std::fs::write(dir.join("server.properties"), "server-port=25993\n").unwrap();
        let config = m.detail("test").unwrap().config;
        m.update_settings(
            "test",
            Settings {
                memory: config.memory,
                java_path: Some(java),
                jvm_args: Vec::new(),
                auto_restart: auto,
            },
        )
        .unwrap();
    }

    fn launches(dir: &std::path::Path) -> usize {
        std::fs::read_to_string(dir.join("launches")).map_or(0, |t| t.lines().count())
    }

    #[test]
    fn starting_a_running_server_says_it_is_already_running() {
        let (_root, m, dir) = super::super::tests::test_server();
        scripted_server(&m, &dir, None, false);
        m.start("test").unwrap();
        // Avant : « un programme (PID …) tourne déjà dans le dossier… : kill PID » visait le
        // serveur que MCSM fait lui-même tourner.
        let again = m.start("test");
        assert!(matches!(again, Err(Error::AlreadyRunning(_))), "{again:?}");
        m.kill("test").unwrap();
    }

    /// Remplace le script du faux Java (voir [`scripted_server`]).
    fn script(dir: &std::path::Path, body: &str) {
        std::fs::write(
            dir.join("fake-java.sh"),
            format!("#!/bin/sh\necho x >> launches\necho 'Done (0.1s)! For help, type \"help\"'\n{body}\n"),
        )
        .unwrap();
    }

    fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
        assert!(
            (0..200).any(|_| {
                std::thread::sleep(Duration::from_millis(25));
                ok()
            }),
            "{what}"
        );
    }

    #[test]
    fn a_restart_during_a_backup_waits_for_it_before_stopping_the_server() {
        let (_root, m, dir) = super::super::tests::test_server();
        scripted_server(&m, &dir, None, false);
        let id = ServerId::from("test");
        m.start("test").unwrap();
        eventually("démarré", || m.state(&id) == RunState::Running);
        lock(&m.backups_running).insert(id.clone());
        std::thread::scope(|scope| {
            let restart = scope.spawn(|| m.restart("test"));
            std::thread::sleep(Duration::from_millis(700));
            let during = m.state(&id);
            lock(&m.backups_running).remove(&id);
            // Avant : arrêté tout de suite, puis démarrage refusé ; il restait éteint.
            let result = restart.join().unwrap();
            assert_eq!(during, RunState::Running);
            result.unwrap();
        });
        eventually("redémarré", || m.state(&id) == RunState::Running);
        assert_eq!(launches(&dir), 2);
        m.kill("test").unwrap();
    }

    #[test]
    fn a_backup_waits_until_the_server_says_the_world_is_saved() {
        let (_root, m, dir) = super::super::tests::test_server();
        scripted_server(&m, &dir, None, false);
        script(
            &dir,
            "while read l; do case \"$l\" in stop) exit 0;; 'save-all flush') sleep 0.6; echo ok > flushed; echo '[12:00:00] [Server thread/INFO]: Saved the game';; esac; done",
        );
        m.start("test").unwrap();
        eventually("démarré", || {
            m.state(&ServerId::from("test")) == RunState::Running
        });
        let zip = m.backup("test", &|_| {}).unwrap();
        m.kill("test").unwrap();
        let archive = zip::ZipArchive::new(std::fs::File::open(zip).unwrap()).unwrap();
        assert!(archive.index_for_name("flushed").is_some());
    }

    #[test]
    fn closing_waits_for_a_running_backup() {
        let (_root, m, _dir) = super::super::tests::test_server();
        let id = ServerId::from("test");
        lock(&m.backups_running).insert(id.clone());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                lock(&m.backups_running).remove(&id);
            });
            m.shutdown_all(Duration::from_secs(5));
            assert!(!m.backup_running(&id), "fermé pendant la sauvegarde");
        });
    }

    #[test]
    fn a_shell_opened_in_the_server_folder_does_not_prevent_starting() {
        let (_root, m, dir) = super::super::tests::test_server();
        scripted_server(&m, &dir, None, false);
        let mut shell = Command::new("sleep")
            .arg("20")
            .current_dir(&dir)
            .spawn()
            .unwrap();
        let started = m.start("test");
        shell.kill().unwrap();
        shell.wait().unwrap();
        started.unwrap();
        m.kill("test").unwrap();
    }

    #[test]
    fn a_server_left_running_by_another_mcsm_still_prevents_starting() {
        let (_root, m, dir) = super::super::tests::test_server();
        scripted_server(&m, &dir, None, false);
        let mut orphan = Command::new(dir.join("fake-java.sh"))
            .args(["-Xmx64M", "-jar", "server.jar", "nogui"])
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let started = m.start("test");
        orphan.kill().unwrap();
        orphan.wait().unwrap();
        assert!(started.is_err());
    }

    #[test]
    fn auto_restart_turned_off_during_the_delay_is_respected() {
        let (_root, m, dir) = super::super::tests::test_server();
        scripted_server(&m, &dir, Some(0.3), true);
        m.start("test").unwrap();
        // Une sauvegarde retient la relance automatique pendant qu'on la désactive.
        lock(&m.backups_running).insert(ServerId::from("test"));
        let crashed = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            matches!(
                m.detail("test").unwrap().summary.state,
                RunState::Crashed { .. }
            )
        });
        assert!(crashed);
        std::thread::sleep(AUTO_RESTART_DELAY + Duration::from_millis(300));
        scripted_server(&m, &dir, Some(0.3), false);
        lock(&m.backups_running).remove(&ServerId::from("test"));
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(
            launches(&dir),
            1,
            "relancé alors que l'utilisateur a coupé la relance"
        );
    }

    #[test]
    fn late_console_output_is_visible_but_cannot_reconnect_a_player_after_exit() {
        let (_root, m, _dir) = super::super::tests::test_server();
        let rt = m.runtime(&ServerId::from("test"));
        let (sent, received) = std::sync::mpsc::channel();
        m.set_notify(move || sent.send(()).unwrap());
        m.spawn_reader(rt, &b"Alex joined the game\n"[..], Stream::Out);
        received.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(
            m.logs("test", 0, 1).unwrap()[0].text,
            "Alex joined the game"
        );
        let summary = m.detail("test").unwrap().summary;
        assert_eq!(summary.state, RunState::Stopped);
        assert_eq!(summary.players, Vec::<String>::new());
    }

    #[test]
    fn only_a_successful_login_command_arms_hytale_authentication() {
        use std::os::fd::OwnedFd;
        let (_root, m, dir) = super::super::tests::test_server();
        let rt = m.runtime(&ServerId::from("test"));
        {
            let mut guard = lock(&rt);
            guard.state = RunState::Running;
            guard.auth_file = Some(dir.join(hytale::AUTH_FILE));
            guard.persist_sent = true;
        }
        assert!(m.send_command("test", "auth login device").is_err());
        assert!(lock(&rt).login_requested.is_none());
        let (_reader, writer) = std::io::pipe().unwrap();
        lock(&rt).stdin = Some(OwnedFd::from(writer).into());
        m.send_command("test", "auth loginOther").unwrap();
        assert!(lock(&rt).login_requested.is_none());
        m.send_command("test", "/AUTH  LOGIN DEVICE").unwrap();
        let guard = lock(&rt);
        assert!(guard.login_requested.is_some());
        assert!(!guard.persist_sent);
        drop(guard);
    }

    #[test]
    fn reading_a_stopped_server_keeps_only_the_requested_log_tail() {
        let (_root, m, dir) = super::super::tests::test_server();
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        assert_eq!(
            m.detail("test").unwrap().summary.players,
            Vec::<String>::new()
        );
        assert_eq!(m.logs("test", 0, 100).unwrap(), Vec::<LogLine>::new());
        assert_eq!(lock(&m.runtimes).len(), 0);

        std::fs::write(logs.join("server.log"), "old\r\n\nlast\n").unwrap();
        assert_eq!(m.latest_log_file("test", 2).unwrap(), ["", "last"]);
        assert_eq!(m.latest_log_file("test", 0).unwrap(), Vec::<String>::new());
        std::fs::write(logs.join("latest.log"), "first\nend").unwrap();
        assert_eq!(m.latest_log_file("test", 1).unwrap(), ["end"]);
        std::fs::remove_file(logs.join("latest.log")).unwrap();
        std::os::unix::fs::symlink(dir.join("mcsm.toml"), logs.join("latest.log")).unwrap();
        assert_eq!(m.latest_log_file("test", 1).unwrap(), ["last"]);
    }

    #[test]
    fn long_lines_are_capped() {
        let data = [vec![b'A'; 100_000], b"\nok\n".to_vec(), vec![b'B'; 10]].concat();
        let mut reader = std::io::BufReader::with_capacity(4096, data.as_slice());
        let mut buf = Vec::new();
        assert_eq!(
            read_capped(&mut reader, &mut buf, 1024).unwrap(),
            Some(true)
        );
        assert_eq!(buf.len(), 1024);
        buf.clear();
        assert_eq!(
            read_capped(&mut reader, &mut buf, 1024).unwrap(),
            Some(false)
        );
        assert_eq!(buf, b"ok\n");
        buf.clear();
        // Dernière ligne sans retour à la ligne, puis fin du flux.
        assert_eq!(
            read_capped(&mut reader, &mut buf, 1024).unwrap(),
            Some(false)
        );
        assert_eq!(buf, b"BBBBBBBBBB");
        buf.clear();
        assert_eq!(read_capped(&mut reader, &mut buf, 1024).unwrap(), None);
    }

    /// Une commande plus grande que le tube bloquait MCSM tant que le serveur ne lisait pas.
    #[test]
    fn a_huge_command_never_blocks_on_a_frozen_server() {
        use std::os::fd::OwnedFd;
        let (_root, m, _dir) = super::super::tests::test_server();
        let rt = m.runtime(&ServerId::from("test"));
        let (reader, writer) = std::io::pipe().unwrap();
        lock(&rt).state = RunState::Running;
        lock(&rt).stdin = Some(OwnedFd::from(writer).into());
        let (done, result) = std::sync::mpsc::channel();
        let sender = Arc::clone(&m);
        std::thread::spawn(move || {
            let sent = sender.send_command("test", &"a".repeat(200 * 1024));
            done.send(sent.is_err()).unwrap();
        });
        let refused = result.recv_timeout(Duration::from_secs(5));
        drop(reader);
        assert_eq!(refused, Ok(true), "commande bloquée ou acceptée");
    }
}
