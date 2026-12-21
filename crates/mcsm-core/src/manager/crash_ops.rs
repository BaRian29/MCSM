//! Plantages d'un serveur : diagnostic du dernier, rapport brut, plantages identiques à la suite.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::{Manager, content_kind, lock};
use crate::crash::{self, Diagnosis, ModFile};
use crate::error::{Error, IoContext, Result};
use crate::model::{ServerId, Stream};
use crate::registry::Entry;
use crate::{tr, trf};

/// Lignes de console relues.
const CONSOLE_LINES: usize = 500;
/// Taille lue au plus dans un rapport de plantage.
const REPORT_MAX: u64 = 2 * 1024 * 1024;
/// Fichiers de mods lus au plus.
const MODS_MAX: usize = 2000;
/// Plantages identiques à la suite au-delà desquels le redémarrage automatique s'arrête.
pub(super) const SAME_CRASHES_MAX: u32 = 3;
/// Un serveur resté en marche plus longtemps repart d'un compteur à zéro.
const STABLE_RUN: Duration = Duration::from_mins(30);

impl Manager {
    /// Explique le dernier plantage d'un serveur : rapport de plantage du dernier lancement,
    /// fin de la console (ou de `logs/latest.log` si MCSM a redémarré depuis) et mods
    /// installés. Les chemins de l'hôte n'y figurent jamais.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn diagnose_crash(&self, key: &str) -> Result<Diagnosis> {
        let (id, entry) = self.entry(key)?;
        // Seulement le dernier lancement : la console garde aussi les précédents, dont la cause
        // a pu être corrigée depuis.
        let lines = self.read_runtime(&id, |rt| rt.launch_logs(CONSOLE_LINES));
        let mut console: Vec<String> = lines.into_iter().map(|l| l.text).collect();
        if console.is_empty() {
            console = self.latest_log_file(key, CONSOLE_LINES).unwrap_or_default();
        }
        let console = console.join("\n");
        let launched = self.read_runtime(&id, |rt| rt.launched_at);
        let report = newest_report(&entry.dir, launched);
        let text = report
            .as_ref()
            .and_then(|path| read_capped(path, REPORT_MAX).ok());
        let mods = self.mod_files(key, &entry);
        let mut diagnosis = crash::analyse(&crash::Input {
            flavor: entry.config.flavor.kind(),
            report: text.as_deref(),
            console: &console,
            mods: &mods,
        });
        diagnosis.report =
            report.and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        Ok(diagnosis)
    }

    /// Texte brut d'un rapport de plantage (le plus récent, ou celui nommé), 1 Mio au plus.
    ///
    /// # Errors
    /// Serveur inconnu, nom invalide, aucun rapport.
    pub fn crash_report(&self, key: &str, file: Option<&str>) -> Result<String> {
        let (_, entry) = self.entry(key)?;
        let dir = reports_dir(&entry.dir)?;
        let path = match file {
            Some(name) => {
                let valid = !name.contains(['/', '\\'])
                    && !name.starts_with('.')
                    && Path::new(name).extension().is_some_and(|x| x == "txt");
                if !valid {
                    return Err(Error::UnsafePath(name.to_owned()));
                }
                dir.join(name)
            }
            None => newest(&entry.dir).map(|(path, _)| path).ok_or_else(|| {
                Error::Invalid(
                    tr!(
                        "aucun rapport de plantage pour ce serveur",
                        "no crash report for this server"
                    )
                    .into(),
                )
            })?,
        };
        if !path.symlink_metadata().at(&path)?.is_file() {
            return Err(Error::UnsafePath(file.unwrap_or_default().to_owned()));
        }
        read_capped(&path, 1024 * 1024)
    }

    /// Mods ou plugins du serveur, avec leurs métadonnées.
    fn mod_files(&self, key: &str, entry: &Entry) -> Vec<ModFile> {
        let Some(kind) = content_kind(entry) else {
            return Vec::new();
        };
        let dir = entry.dir.join(kind.dir());
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Vec::new();
        }
        let items = self.content(key).unwrap_or_default();
        items
            .into_iter()
            .take(MODS_MAX)
            .map(|item| {
                let name = if item.enabled {
                    item.file.clone()
                } else {
                    format!("{}.disabled", item.file)
                };
                let path = dir.join(name);
                // Un lien ne fait jamais lire un fichier hors du dossier du serveur.
                if path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    crash::read_mod(&path, &item.file, item.enabled, item.can_rollback)
                } else {
                    ModFile {
                        file: item.file,
                        enabled: item.enabled,
                        can_rollback: item.can_rollback,
                        ..ModFile::default()
                    }
                }
            })
            .collect()
    }

    /// Après un plantage : explique la cause dans la console et dit si le redémarrage
    /// automatique prévu (`restart`) doit être retenu (même plantage trois fois de suite).
    pub(super) fn after_crash(&self, id: &ServerId, restart: bool) -> bool {
        let diagnosis = self.diagnose_crash(&id.0).unwrap_or_default();
        let rt = self.runtime(id);
        let mut guard = lock(&rt);
        guard.push(Stream::Mcsm, diagnosis.headline());
        let stable = guard.last_uptime.is_some_and(|up| up >= STABLE_RUN);
        // Sans cause ni ligne d'erreur, les plantages muets se ressemblent aussi : sans
        // empreinte, ils redémarreraient sans fin.
        let signature = diagnosis.signature().unwrap_or_else(|| "silent".to_owned());
        let count = match &guard.crash_streak {
            Some((last, n)) if *last == signature && !stable => n.saturating_add(1),
            _ => 1,
        };
        guard.crash_streak = Some((signature, count));
        let hold = restart && count >= SAME_CRASHES_MAX;
        if hold {
            guard.push(
                Stream::Mcsm,
                trf!(
                    "⛔ {count} plantages identiques à la suite : redémarrage automatique suspendu. Corrige la cause puis démarre le serveur.",
                    "⛔ {count} identical crashes in a row: automatic restart paused. Fix the cause, then start the server."
                ),
            );
        }
        drop(guard);
        hold
    }
}

fn reports_dir(server: &Path) -> Result<PathBuf> {
    let dir = server.join("crash-reports");
    // Les rapports, comme les journaux, restent dans le dossier du serveur.
    if dir.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
        return Err(Error::UnsafePath("crash-reports".into()));
    }
    Ok(dir)
}

/// Rapport le plus récent, s'il date du dernier lancement (`launched`), ou à défaut s'il est
/// contemporain de `logs/latest.log` (MCSM redémarré depuis le plantage).
fn newest_report(server: &Path, launched: Option<SystemTime>) -> Option<PathBuf> {
    let (path, modified) = newest(server)?;
    let since = launched.or_else(|| {
        let log = std::fs::metadata(server.join("logs/latest.log"))
            .and_then(|m| m.modified())
            .ok()?;
        log.checked_sub(Duration::from_mins(2))
    })?;
    (modified >= since).then_some(path)
}

/// Rapport le plus récent, quelle que soit sa date.
fn newest(server: &Path) -> Option<(PathBuf, SystemTime)> {
    let dir = reports_dir(server).ok()?;
    std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .max_by_key(|(_, t)| *t)
}

fn read_capped(path: &Path, max: u64) -> Result<String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).at(path)?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).at(path)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::Settings;
    use crate::manager::tests::test_server;
    use crate::model::RunState;
    use std::os::unix::fs::PermissionsExt as _;

    fn write(dir: &Path, name: &str, value: &str) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value).unwrap();
    }

    fn age(path: &Path, secs: u64) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let then = SystemTime::now()
            .checked_sub(Duration::from_secs(secs))
            .unwrap();
        file.set_modified(then).unwrap();
    }

    /// Faux serveur qui démarre puis plante toujours de la même façon, en notant chaque
    /// lancement.
    fn crashing_server(m: &Manager, dir: &Path) {
        fake_server(
            m,
            dir,
            "echo 'Caused by: org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [sodium.mixins.json:A] from mod sodium failed'",
        );
    }

    /// Faux serveur : note son lancement, se dit prêt, écrit `last` puis s'arrête en erreur.
    fn fake_server(m: &Manager, dir: &Path, last: &str) {
        let java = dir.join("fake-java.sh");
        std::fs::write(
            &java,
            format!("#!/bin/sh\necho x >> launches\necho 'Done (0.1s)! For help, type \"help\"'\n{last}\nexit 1\n"),
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        write(dir, "eula.txt", "eula=true\n");
        write(dir, "server.properties", "server-port=25995\n");
        let config = m.detail("test").unwrap().config;
        m.update_settings(
            "test",
            Settings {
                memory: config.memory,
                java_path: Some(java),
                jvm_args: Vec::new(),
                auto_restart: true,
            },
        )
        .unwrap();
    }

    #[test]
    fn three_identical_crashes_stop_automatic_restarts_and_explain_why() {
        let (_root, m, dir) = test_server();
        crashing_server(&m, &dir);
        m.start("test").unwrap();
        let console = || -> Vec<String> {
            m.logs("test", 0, 1000)
                .unwrap()
                .into_iter()
                .map(|l| l.text)
                .collect()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !console().iter().any(|l| l.starts_with('⛔')) && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        // Laisser passer un éventuel redémarrage de trop.
        std::thread::sleep(Duration::from_millis(600));
        let launches = std::fs::read_to_string(dir.join("launches")).unwrap();
        assert_eq!(launches.lines().count(), 3, "{:?}", console());
        assert!(matches!(
            m.detail("test").unwrap().summary.state,
            RunState::Crashed { .. }
        ));
        let lines = console();
        assert_eq!(lines.iter().filter(|l| l.starts_with('🔎')).count(), 3);
        assert!(lines.iter().any(|l| l.contains("sodium")), "{lines:?}");
        let diagnosis = m.diagnose_crash("test").unwrap();
        assert_eq!(diagnosis.signature().as_deref(), Some("mod:sodium"));
    }

    #[test]
    fn silent_identical_crashes_also_stop_automatic_restarts() {
        let (_root, m, dir) = test_server();
        fake_server(&m, &dir, "true");
        m.start("test").unwrap();
        let launches =
            || std::fs::read_to_string(dir.join("launches")).map_or(0, |t| t.lines().count());
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while launches() < 6 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            launches(),
            3,
            "redémarrages sans fin d'un plantage sans trace"
        );
    }

    #[test]
    fn only_a_report_from_the_last_run_is_used() {
        let (_root, m, dir) = test_server();
        write(&dir, "logs/latest.log", "[Server thread/INFO]: Starting\n");
        write(
            &dir,
            "crash-reports/crash-old.txt",
            "Description: Watching Server\nA single server tick took 60.00 seconds",
        );
        age(&dir.join("crash-reports/crash-old.txt"), 3600);
        assert_eq!(m.diagnose_crash("test").unwrap(), Diagnosis::default());
        write(
            &dir,
            "crash-reports/crash-new.txt",
            "Description: Watching Server\nA single server tick took 60.00 seconds",
        );
        let d = m.diagnose_crash("test").unwrap();
        assert_eq!(d.report.as_deref(), Some("crash-new.txt"));
        assert_eq!(d.signature().as_deref(), Some("watchdog"));
    }

    #[test]
    fn raw_reports_stay_inside_the_crash_reports_folder() {
        let (root, m, dir) = test_server();
        assert!(m.crash_report("test", None).is_err());
        write(&dir, "crash-reports/crash-1.txt", "rapport");
        assert_eq!(m.crash_report("test", None).unwrap(), "rapport");
        assert_eq!(
            m.crash_report("test", Some("crash-1.txt")).unwrap(),
            "rapport"
        );
        let outside = root.path().join("secret.txt");
        std::fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("crash-reports/lien.txt")).unwrap();
        for bad in [
            "../server.properties",
            "lien.txt",
            "crash-1.log",
            ".cache.txt",
        ] {
            assert!(m.crash_report("test", Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_console_of_an_earlier_launch_is_not_blamed() {
        let (_root, m, dir) = test_server();
        crashing_server(&m, &dir);
        lock(&m.runtime(&ServerId::from("test"))).crash_streak = None;
        let mut settings = m.detail("test").unwrap().config;
        settings.auto_restart = false;
        m.update_settings(
            "test",
            Settings {
                memory: settings.memory,
                java_path: settings.java_path,
                jvm_args: Vec::new(),
                auto_restart: false,
            },
        )
        .unwrap();
        let crash = || {
            m.start("test").unwrap();
            assert!((0..100).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                let last = m.logs("test", 0, 1).unwrap();
                last.iter().any(|l| l.text.starts_with('🔎'))
            }));
        };
        crash();
        assert_eq!(
            m.diagnose_crash("test").unwrap().signature().as_deref(),
            Some("mod:sodium")
        );
        // Le mod est corrigé ; le lancement suivant s'arrête pour une autre raison, muette.
        std::fs::write(
            dir.join("fake-java.sh"),
            "#!/bin/sh\necho 'Done (0.1s)! For help, type \"help\"'\nexit 1\n",
        )
        .unwrap();
        crash();
        assert_ne!(
            m.diagnose_crash("test").unwrap().signature().as_deref(),
            Some("mod:sodium")
        );
    }
}
