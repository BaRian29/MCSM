//! Fichiers des serveurs et sauvegardes.

use crate::{tr, trf};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use super::{Manager, is_hytale, lock};
use crate::backup::{self, BackupInfo};
use crate::error::Result;
use crate::error::{Error, IoContext};
use crate::files;
use crate::model::{BackupPolicy, RestoreScope, RunState, ServerId};

/// Espace libre minimal pour lancer une sauvegarde.
pub const MIN_FREE_FOR_BACKUP: u64 = 2 * 1024 * 1024 * 1024;
/// Attente au plus, après `save-all flush`, que le serveur annonce le monde enregistré.
#[cfg(not(test))]
const SAVE_FLUSH_MAX: Duration = Duration::from_mins(1);
#[cfg(test)]
const SAVE_FLUSH_MAX: Duration = Duration::from_millis(1500);
/// Attente au plus qu'un serveur finisse de démarrer ou de s'arrêter avant une sauvegarde.
#[cfg(not(test))]
const STEADY_MAX: Duration = Duration::from_mins(5);
#[cfg(test)]
const STEADY_MAX: Duration = Duration::from_secs(3);
/// Dossiers liés cités au plus dans un avertissement.
const LINKS_SHOWN: usize = 5;
/// Attente quand le serveur n'annonce rien de connu (Horizon).
#[cfg(not(test))]
const SAVE_FLUSH_WAIT: Duration = Duration::from_secs(5);
#[cfg(test)]
const SAVE_FLUSH_WAIT: Duration = Duration::from_millis(200);
/// Pas de sauvegarde à l'arrêt si la précédente est plus récente que ça.
pub const ON_STOP_MIN_INTERVAL: Duration = Duration::from_mins(10);

/// Réserve un serveur pour une opération, sans garder le verrou pendant les E/S.
pub(super) struct ServerGuard<'a> {
    servers: &'a Mutex<HashSet<ServerId>>,
    id: ServerId,
}

impl<'a> ServerGuard<'a> {
    pub(super) fn take(servers: &'a Mutex<HashSet<ServerId>>, id: &ServerId) -> Result<Self> {
        if lock(servers).insert(id.clone()) {
            Ok(Self {
                servers,
                id: id.clone(),
            })
        } else {
            Err(Error::Invalid(trf!(
                "une opération sur les fichiers de « {} » est déjà en cours",
                "a file operation on “{}” is already running",
                id.0
            )))
        }
    }
}

impl Drop for ServerGuard<'_> {
    fn drop(&mut self) {
        lock(self.servers).remove(&self.id);
    }
}

/// Un export, une restauration, une suppression ou une mise à jour Hytale
/// exclut à la fois les modifications de contenu et les sauvegardes.
pub(super) struct ExclusiveGuard<'a> {
    _content: ServerGuard<'a>,
    _backup: ServerGuard<'a>,
}

impl<'a> ExclusiveGuard<'a> {
    pub(super) fn take(manager: &'a Manager, id: &ServerId) -> Result<Self> {
        Ok(Self {
            _content: ServerGuard::take(&manager.content_writes, id)?,
            _backup: ServerGuard::take(&manager.backups_running, id)?,
        })
    }
}

impl Manager {
    // ---------------------------------------------------------------- fichiers

    pub(super) fn file_roots(&self, key: &str) -> Result<(PathBuf, PathBuf)> {
        let (id, entry) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        Ok((entry.dir, self.backup_dir(&id).join("history")))
    }

    /// Refuse d'écrire, modifier ou supprimer un fichier que MCSM exécute au démarrage (jar,
    /// fichier d'arguments Java, fichiers Hytale) : le réécrire contournerait le filtrage des
    /// arguments JVM et le mode protégé, jusqu'à exécuter du code sur l'hôte.
    fn reserve_file_write(&self, key: &str, path: &str) -> Result<Option<ServerGuard<'_>>> {
        let (id, entry) = self.entry(key)?;
        let rel = files::check_relative(path)?;
        let target = crate::fsutil::normal_parts(&rel);
        let launch: Vec<&Path> = match &entry.config.launch {
            crate::model::Launch::Jar { jar } => vec![jar],
            crate::model::Launch::ArgsFile { args_file } => vec![args_file],
            crate::model::Launch::Hytale { jar, assets, .. } => {
                vec![jar, assets, Path::new(crate::hytale::AOT_CACHE)]
            }
            // `engine.path` y désigne le programme lancé : MCSM seul le modifie.
            crate::model::Launch::Horizon { .. } => vec![Path::new(crate::horizon::SETTINGS_FILE)],
        };
        if launch
            .into_iter()
            .any(|f| crate::fsutil::normal_parts(f) == target)
        {
            return Err(Error::Invalid(trf!(
                "{path} est lancé par MCSM au démarrage du serveur : il ne peut pas être modifié par les outils de fichiers",
                "{path} is run by MCSM when the server starts: it cannot be changed with the file tools"
            )));
        }
        // Les outils de fichiers ont les mêmes contraintes que l'onglet Mods.
        let content = matches!(target.as_slice(), [folder, file]
            if matches!(folder.as_str(), "mods" | "plugins")
                && super::content::is_content_file(file.strip_suffix(".disabled").unwrap_or(file)));
        content
            .then(|| ServerGuard::take(&self.content_writes, &id))
            .transpose()
    }

    /// Liste les fichiers d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::list`].
    pub fn list_files(
        &self,
        key: &str,
        path: Option<&str>,
        recursive: bool,
    ) -> Result<Vec<files::FileEntry>> {
        let (root, _) = self.file_roots(key)?;
        hide_paths(path.unwrap_or("."), files::list(&root, path, recursive))
    }

    /// Lit un fichier texte d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::read`].
    pub fn read_file(&self, key: &str, path: &str) -> Result<files::FileText> {
        let (root, _) = self.file_roots(key)?;
        hide_paths(path, files::read(&root, path))
    }

    /// Écrit un fichier texte d'un serveur (ancienne version historisée).
    ///
    /// # Errors
    /// Voir [`files::write`].
    pub fn write_file(&self, key: &str, path: &str, content: &str) -> Result<files::Written> {
        let edit = self.reserve_file_write(key, path)?;
        let (root, history) = self.file_roots(key)?;
        // Lire, modifier, écrire : un client à la fois, sinon l'un efface le travail de l'autre.
        let turn = lock(&self.config_writes);
        let written = hide_paths(path, files::write(&root, &history, path, content))?;
        drop(turn);
        drop(edit);
        self.notify();
        Ok(written)
    }

    /// Remplace une occurrence unique dans un fichier d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::edit`].
    pub fn edit_file(&self, key: &str, path: &str, old: &str, new: &str) -> Result<files::Written> {
        let edit = self.reserve_file_write(key, path)?;
        let (root, history) = self.file_roots(key)?;
        let turn = lock(&self.config_writes);
        let written = hide_paths(path, files::edit(&root, &history, path, old, new))?;
        drop(turn);
        drop(edit);
        self.notify();
        Ok(written)
    }

    /// Supprime un fichier d'un serveur (copie dans l'historique).
    ///
    /// # Errors
    /// Voir [`files::delete`].
    pub fn delete_file(&self, key: &str, path: &str) -> Result<Option<PathBuf>> {
        let edit = self.reserve_file_write(key, path)?;
        let (root, history) = self.file_roots(key)?;
        let saved = hide_paths(path, files::delete(&root, &history, path))?;
        drop(edit);
        self.notify();
        Ok(saved)
    }

    // ---------------------------------------------------------------- sauvegardes

    pub(super) fn backup_dir(&self, id: &ServerId) -> PathBuf {
        self.paths.backups_dir.join(&id.0)
    }

    /// Sauvegarde zip (flush du monde si le serveur tourne).
    ///
    /// # Errors
    /// Erreur d'E/S.
    pub fn backup(&self, key: &str, step: &dyn Fn(&str)) -> Result<PathBuf> {
        let (id, entry) = self.entry(key)?;
        // Une seule sauvegarde à la fois par serveur, et jamais sur un disque presque plein
        // (un code Opérateur pourrait sinon remplir le disque en les enchaînant).
        let _busy = ServerGuard::take(&self.backups_running, &id)?;
        let dest = self.backup_dir(&id);
        std::fs::create_dir_all(&dest).at(&dest)?;
        self.wait_steady(&id, &entry, step)?;
        let survey = backup::survey(&entry.dir, &dest)?;
        ensure_room(crate::metrics::disk_free(&dest), survey.bytes)?;
        if !survey.links.is_empty() {
            self.warn_skipped_links(&id, &survey.links, step);
        }
        let running = self.state(&id).is_alive();
        let live = self.pause_saving(key, &id, &entry, step);
        step(tr!("Compression", "Compressing"));
        let mut result = backup::create(&entry.dir, &dest, &id.0);
        if let Ok(mixed) = &result
            && running
            && self.state(&id) != RunState::Running
        {
            result = Ok(self.backup_again(&id, &entry, &dest, mixed, step));
        }
        if let Ok(new) = &result {
            let pins = lock(&self.pins);
            // Jamais celle qui vient d'être faite : au passage à l'heure d'hiver, son nom (heure
            // locale) peut la faire passer pour la plus ancienne.
            let removed = backup::prune_except(&dest, &id.0, entry.config.backup.keep, Some(new));
            drop(pins);
            if !removed.is_empty() {
                step(&trf!(
                    "Rotation : {} ancienne(s) sauvegarde(s) supprimée(s)",
                    "Rotation: {} old backup(s) deleted",
                    removed.len()
                ));
            }
        }
        if live {
            self.resume_saving(key, step);
        }
        result
    }

    /// Le serveur s'est arrêté pendant la copie `mixed` : elle mélange le monde d'avant et celui
    /// enregistré à l'arrêt. Elle est refaite, puis supprimée. Sans nouvelle copie possible,
    /// elle est gardée, avec un avertissement.
    fn backup_again(
        &self,
        id: &ServerId,
        entry: &crate::registry::Entry,
        dest: &Path,
        mixed: &Path,
        step: &dyn Fn(&str),
    ) -> PathBuf {
        step(tr!(
            "Le serveur s'est arrêté pendant la copie : nouvelle copie",
            "The server stopped during the copy: copying again"
        ));
        let again = self
            .wait_steady(id, entry, step)
            .and_then(|()| backup::survey(&entry.dir, dest))
            .and_then(|survey| ensure_room(crate::metrics::disk_free(dest), survey.bytes))
            .and_then(|()| backup::create(&entry.dir, dest, &id.0));
        match again {
            Ok(file) => {
                crate::fsutil::remove_leftover(mixed);
                file
            }
            Err(e) => {
                step(&trf!(
                    "⚠ nouvelle copie impossible ({e}) : la sauvegarde peut être incohérente",
                    "⚠ could not copy again ({e}): the backup may be inconsistent"
                ));
                mixed.to_path_buf()
            }
        }
    }

    /// Refuse une copie (export, duplication) pendant laquelle le serveur s'est arrêté : elle
    /// mélange le monde d'avant et celui enregistré à l'arrêt. `running` : en marche au début.
    pub(super) fn ensure_not_stopped_during(
        &self,
        running: bool,
        id: &ServerId,
        entry: &crate::registry::Entry,
    ) -> Result<()> {
        if running && self.state(id) != RunState::Running {
            return Err(Error::Invalid(trf!(
                "« {} » s'est arrêté pendant la copie : recommence",
                "“{}” stopped during the copy: try again",
                entry.config.name
            )));
        }
        Ok(())
    }

    /// Serveur Minecraft en marche : écrit le monde sur le disque et suspend l'écriture
    /// automatique le temps d'une copie. Vrai s'il faudra appeler [`Self::resume_saving`].
    pub(super) fn pause_saving(
        &self,
        key: &str,
        id: &ServerId,
        entry: &crate::registry::Entry,
        step: &dyn Fn(&str),
    ) -> bool {
        // Les commandes save-off / save-all n'existent que sur Minecraft.
        let live = self.state(id) == RunState::Running && !is_hytale(entry);
        if live {
            step(tr!(
                "Sauvegarde du monde en cours (save-all)",
                "Saving the world (save-all)"
            ));
            let since = self.read_runtime(id, super::runtime::Runtime::last_seq);
            // Serveur arrêté entre-temps : la copie reste cohérente, il suffit de le signaler.
            let flushed = self
                .send_command(key, "save-off")
                .and_then(|()| self.send_command(key, "save-all flush"));
            if let Err(e) = flushed {
                step(&trf!(
                    "⚠ save-all non envoyé ({e}) : copie sans vidage préalable",
                    "⚠ save-all not sent ({e}): copying without flushing first"
                ));
            } else if matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. }) {
                std::thread::sleep(SAVE_FLUSH_WAIT);
            } else if !self.wait_saved(id, since) {
                step(tr!(
                    "⚠ le serveur n'a pas confirmé l'enregistrement du monde : copie quand même",
                    "⚠ the server did not confirm that the world was saved: copying anyway"
                ));
            }
        }
        live
    }

    /// Attend que le serveur annonce l'écriture du monde (« Saved the game ») après la ligne
    /// `since` de la console. Faux si rien n'est venu à temps.
    fn wait_saved(&self, id: &ServerId, since: u64) -> bool {
        let started = std::time::Instant::now();
        loop {
            // Fin de ligne exacte, après l'en-tête du journal : un joueur qui écrit la même
            // phrase dans le chat n'est pas pris pour le serveur.
            let saved = self.read_runtime(id, |rt| {
                rt.logs(since, usize::MAX).iter().any(|l| {
                    l.text.ends_with("]: Saved the game") || l.text.ends_with("]: Saved the world")
                })
            });
            if saved || self.state(id) != RunState::Running {
                return true;
            }
            if started.elapsed() >= SAVE_FLUSH_MAX {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Attend qu'un serveur qui démarre ou s'arrête ait fini (voir [`Self::ensure_steady`]).
    fn wait_steady(
        &self,
        id: &ServerId,
        entry: &crate::registry::Entry,
        step: &dyn Fn(&str),
    ) -> Result<()> {
        let started = std::time::Instant::now();
        while self.ensure_steady(id, entry).is_err() && started.elapsed() < STEADY_MAX {
            step(tr!(
                "En attente : le serveur démarre ou s'arrête",
                "Waiting: the server is starting or stopping"
            ));
            std::thread::sleep(Duration::from_millis(200));
        }
        self.ensure_steady(id, entry)
    }

    /// Prévient, dans la tâche et dans la console, que des dossiers rangés ailleurs par un lien
    /// ne sont pas dans la sauvegarde.
    fn warn_skipped_links(&self, id: &ServerId, links: &[PathBuf], step: &dyn Fn(&str)) {
        let mut names: Vec<String> = links
            .iter()
            .take(LINKS_SHOWN)
            .map(|l| l.display().to_string())
            .collect();
        if links.len() > LINKS_SHOWN {
            names.push("…".into());
        }
        let text = trf!(
            "⚠ Liens vers un autre emplacement, absents de la sauvegarde : {}. Sauvegarde ces dossiers à part.",
            "⚠ Links to another location, not in the backup: {}. Back these folders up separately.",
            names.join(", ")
        );
        step(&text);
        lock(&self.runtime(id)).push(crate::model::Stream::Mcsm, text);
    }

    /// Refuse une copie à chaud pendant un démarrage ou un arrêt : le serveur charge ou
    /// enregistre alors son monde, sans qu'on puisse suspendre ses écritures.
    pub(super) fn ensure_steady(
        &self,
        id: &ServerId,
        entry: &crate::registry::Entry,
    ) -> Result<()> {
        if matches!(self.state(id), RunState::Starting | RunState::Stopping) {
            return Err(Error::Invalid(trf!(
                "« {} » démarre ou s'arrête : attends qu'il soit démarré ou arrêté",
                "“{}” is starting or stopping: wait until it is running or stopped",
                entry.config.name
            )));
        }
        Ok(())
    }

    /// Rend au serveur l'écriture automatique du monde après [`Self::pause_saving`].
    pub(super) fn resume_saving(&self, key: &str, step: &dyn Fn(&str)) {
        // Arrêté pendant la copie : plus rien à rétablir, un prochain démarrage repart à neuf.
        if self
            .entry(key)
            .is_ok_and(|(id, _)| self.state(&id) != RunState::Running)
        {
            return;
        }
        if let Err(e) = self.send_command(key, "save-on") {
            // Sans `save-on`, le serveur cesserait d'enregistrer le monde : à signaler.
            step(&trf!(
                "⚠ save-on non renvoyé ({e}) : tape « save-on » dans la console si le serveur tourne encore",
                "⚠ save-on not sent back ({e}): type “save-on” in the console if the server is still running"
            ));
        }
    }

    /// Sauvegardes existantes.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn backups(&self, key: &str) -> Result<Vec<BackupInfo>> {
        let (id, _) = self.entry(key)?;
        Ok(backup::list(&self.backup_dir(&id)))
    }

    /// Âge de la sauvegarde la plus récente (copies d'avant restauration comprises).
    #[must_use]
    pub fn last_backup_age(&self, key: &str) -> Option<Duration> {
        let (id, _) = self.entry(key).ok()?;
        backup::list(&self.backup_dir(&id))
            .iter()
            .filter_map(|b| {
                std::fs::metadata(&b.file)
                    .ok()?
                    .modified()
                    .ok()?
                    .elapsed()
                    .ok()
            })
            .min()
    }

    /// Sauvegarde après un arrêt demandé par l'utilisateur, sauf si une sauvegarde a moins de
    /// [`ON_STOP_MIN_INTERVAL`] : arrêter et relancer en boucle ne remplit pas le disque.
    pub(super) fn backup_on_stop(
        &self,
        id: &ServerId,
        rt: &std::sync::Mutex<super::runtime::Runtime>,
    ) {
        use crate::model::Stream;
        // Arrêté pendant une sauvegarde : elle se refait d'elle-même après l'arrêt.
        self.wait_files_free(id);
        if self
            .last_backup_age(&id.0)
            .is_some_and(|age| age < ON_STOP_MIN_INTERVAL)
        {
            lock(rt).push(
                Stream::Mcsm,
                tr!(
                    "💾 Sauvegarde à l'arrêt ignorée : la dernière date de moins de 10 minutes",
                    "💾 Backup on stop skipped: the last one is less than 10 minutes old"
                )
                .into(),
            );
            return;
        }
        lock(rt).push(
            Stream::Mcsm,
            tr!("💾 Sauvegarde à l'arrêt…", "💾 Backing up on stop…").into(),
        );
        let title = trf!("Sauvegarde à l'arrêt de {}", "Backup on stop of {}", id.0);
        let line = match self.tracked(title, |step| self.backup(&id.0, step)) {
            Ok(file) => trf!(
                "💾 Sauvegarde à l'arrêt : {}",
                "💾 Backup on stop: {}",
                file.file_name().unwrap_or_default().to_string_lossy()
            ),
            Err(e) => trf!(
                "✖ Sauvegarde à l'arrêt impossible : {e}",
                "✖ Backup on stop failed: {e}"
            ),
        };
        lock(rt).push(Stream::Mcsm, line);
        self.notify();
    }

    /// Refuse de modifier les fichiers pendant une opération qui exige un état stable.
    ///
    /// # Errors
    /// Restauration en cours.
    pub(super) fn ensure_not_restoring(&self, id: &ServerId) -> Result<()> {
        if lock(&self.restoring).contains(id) {
            return Err(Error::Invalid(trf!(
                "restauration, export ou mise à jour de « {} » en cours : réessaie plus tard",
                "“{}” is being restored, exported or updated: try again later",
                id.0
            )));
        }
        Ok(())
    }

    /// Une sauvegarde (ou une restauration) de ce serveur est-elle en cours ?
    pub(super) fn backup_running(&self, id: &ServerId) -> bool {
        lock(&self.backups_running).contains(id)
    }

    /// Empêche le démarrage et les modifications pendant une restauration, un export ou une mise à jour.
    pub(super) fn freeze_stopped(
        &self,
        id: &ServerId,
        entry: &crate::registry::Entry,
    ) -> Result<(ExclusiveGuard<'_>, ServerGuard<'_>)> {
        // Pris avant de lire l'état : `launch` refuse de démarrer tant qu'il est tenu.
        let busy = ExclusiveGuard::take(self, id)?;
        let frozen = ServerGuard::take(&self.restoring, id)?;
        // Le second test couvre un serveur lancé par une autre instance de MCSM (interface
        // ouverte pendant un `mcsm backup restore`) ou resté actif après un arrêt brutal.
        if self.state(id).is_alive() || super::process::any_process_in(&entry.dir).is_some() {
            return Err(Error::Invalid(trf!(
                "arrête « {} » avant de restaurer, transférer ou mettre à jour le serveur",
                "stop “{}” before restoring, transferring or updating the server",
                entry.config.name
            )));
        }
        Ok((busy, frozen))
    }

    /// Restaure une sauvegarde, serveur arrêté. L'état actuel est d'abord sauvegardé
    /// (`…-pre-restore.zip`) : une restauration se défait en restaurant cette copie.
    /// Renvoie le chemin de cette copie.
    ///
    /// # Errors
    /// Serveur en marche, sauvegarde introuvable ou illisible, place insuffisante, ou échec
    /// de la restauration (le serveur garde alors son état actuel).
    pub fn restore_backup(
        &self,
        key: &str,
        file: &str,
        scope: RestoreScope,
        step: &dyn Fn(&str),
    ) -> Result<PathBuf> {
        let (id, entry) = self.entry(key)?;
        let (_busy, frozen) = self.freeze_stopped(&id, &entry)?;
        let dest = self.backup_dir(&id);
        let zip = backup::find(&dest, file)?;
        crate::archive::open(&zip)?;
        let worlds = match scope {
            RestoreScope::All => None,
            RestoreScope::World => Some(world_dirs(&entry)?),
        };
        // La copie de l'état actuel doit tenir, elle aussi.
        ensure_room(
            crate::metrics::disk_free(&dest),
            backup::survey(&entry.dir, &dest)?.bytes,
        )?;
        step(tr!("Copie de l'état actuel", "Copying the current state"));
        let safety = backup::create_tagged(&entry.dir, &dest, &id.0, true)?;
        // Libérer la place avant de calculer le budget d'extraction. La nouvelle copie
        // peut faire sortir de la rotation la source, encore nécessaire en cas d'échec.
        let pins = lock(&self.pins);
        let _rotated = backup::prune_except(&dest, &id.0, entry.config.backup.keep, Some(&zip));
        drop(pins);
        step(&trf!("Restauration de {file}", "Restoring {file}"));
        let room = crate::metrics::disk_free(&entry.dir)
            .map_or(u64::MAX, |free| free.saturating_sub(MIN_FREE_FOR_BACKUP));
        let safety_name = safety
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        backup::restore(&entry.dir, &zip, worlds.as_deref(), room).map_err(|e| {
            Error::Invalid(trf!(
                "restauration annulée : {e} — copie de l'état d'avant : {safety_name}",
                "restore cancelled: {e} — copy of the previous state: {safety_name}"
            ))
        })?;
        let pins = lock(&self.pins);
        let _rotated = backup::prune(&dest, &id.0, entry.config.backup.keep);
        drop(pins);
        // Horizon : `server.toml` revient de la sauvegarde ; `engine.path` (programme lancé)
        // et les autres réglages gérés par MCSM ne doivent jamais en dépendre.
        if worlds.is_none() && matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. }) {
            crate::horizon::apply_managed_settings(&entry.dir)?;
            // Le port de la sauvegarde ne doit pas remplacer celui réservé par MCSM.
            if let Some(port) = entry.config.launch.port()
                && let Err(e) = super::migration::set_port(&mut entry.clone(), port)
            {
                step(&trf!("⚠ Port non vérifié : {e}", "⚠ Port not checked: {e}"));
            }
        }
        if worlds.is_none()
            && let Err(e) = self.reconcile_mod_history(&entry)
        {
            step(&trf!(
                "⚠ Historique des mods non vérifié : {e}",
                "⚠ Mod history not checked: {e}"
            ));
        }
        drop(frozen);
        // Une ancienne configuration peut viser un port pris depuis par un autre serveur.
        if let Ok((_, restored)) = self.entry(key)
            && let Err(e) = self.reassign_port_if_taken(&id, &restored)
        {
            step(&trf!("⚠ Port non vérifié : {e}", "⚠ Port not checked: {e}"));
        }
        self.notify();
        Ok(safety)
    }

    /// Supprime une sauvegarde.
    ///
    /// # Errors
    /// Sauvegarde introuvable, ou en cours d'utilisation par une restauration.
    pub fn delete_backup(&self, key: &str, file: &str) -> Result<()> {
        let (id, _) = self.entry(key)?;
        let _busy = ServerGuard::take(&self.backups_running, &id)?;
        let _pins = lock(&self.pins);
        backup::delete(&self.backup_dir(&id), file)?;
        self.notify();
        Ok(())
    }

    /// Épingle ou désépingle une sauvegarde : épinglée, la rotation ne la supprime jamais.
    ///
    /// # Errors
    /// Sauvegarde introuvable ou écriture impossible.
    pub fn pin_backup(&self, key: &str, file: &str, pinned: bool) -> Result<()> {
        let (id, _) = self.entry(key)?;
        let _pins = lock(&self.pins);
        backup::set_pinned(&self.backup_dir(&id), file, pinned)?;
        self.notify();
        Ok(())
    }

    /// Règle la rotation et la sauvegarde à l'arrêt (rotation appliquée à la prochaine
    /// sauvegarde).
    ///
    /// # Errors
    /// Valeur hors limites ou écriture de `mcsm.toml` impossible.
    pub fn set_backup_policy(
        &self,
        key: &str,
        keep: Option<u32>,
        on_stop: Option<bool>,
    ) -> Result<BackupPolicy> {
        if let Some(keep) = keep {
            check_rotation(keep)?;
        }
        let (id, _) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        let config = self.edit_config(&id, |config| {
            if let Some(keep) = keep {
                config.backup.keep = keep;
            }
            if let Some(on_stop) = on_stop {
                config.backup.on_stop = on_stop;
            }
            Ok(())
        })?;
        self.notify();
        Ok(config.backup)
    }
}

/// Refuse une sauvegarde qui laisserait moins de 2 Gio libres. `needed` est la taille des
/// fichiers à copier : un monde est déjà compressé, l'archive fait presque la même taille.
pub(super) fn ensure_room(free: Option<u64>, needed: u64) -> Result<()> {
    if free.is_some_and(|free| free.saturating_sub(needed) < MIN_FREE_FOR_BACKUP) {
        return Err(Error::Invalid(trf!(
            "place insuffisante : la sauvegarde demande jusqu'à {} et doit laisser 2 Gio libres (libère de la place ou supprime d'anciennes sauvegardes)",
            "not enough space: the backup needs up to {} and must leave 2 GiB free (free some space or delete old backups)",
            crate::http::human_bytes(needed)
        )));
    }
    Ok(())
}

pub(super) fn check_rotation(keep: u32) -> Result<()> {
    if keep > backup::MAX_KEEP {
        return Err(Error::Invalid(trf!(
            "rotation : {} sauvegardes au plus (0 = toutes les garder)",
            "rotation: {} backups at most (0 = keep them all)",
            backup::MAX_KEEP
        )));
    }
    Ok(())
}

/// Dossiers du monde, relatifs au dossier du serveur : `universe` pour Hytale ; pour
/// Minecraft, `level-name` (défaut `world`) et ses dimensions séparées de Paper/Spigot.
///
/// # Errors
/// `level-name` qui sort du dossier du serveur.
pub(super) fn world_dirs(entry: &crate::registry::Entry) -> Result<Vec<PathBuf>> {
    if is_hytale(entry) {
        return Ok(vec![PathBuf::from("universe")]);
    }
    let text = super::config::read_config(&entry.dir, "server.properties").unwrap_or_default();
    let props = crate::properties::Properties::parse(&text);
    // Horizon : `server.toml` fait foi (`server.properties` n'est réécrit qu'au démarrage).
    let horizon_level = matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. })
        .then(|| {
            let text =
                super::config::read_config(&entry.dir, crate::horizon::SETTINGS_FILE).ok()?;
            let settings = crate::horizon::read_settings_file(&text).ok()?;
            settings
                .get("world")?
                .get("name")?
                .as_str()
                .map(str::to_owned)
        })
        .flatten();
    let level = horizon_level
        .as_deref()
        .or_else(|| props.get("level-name"))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or("world");
    if !crate::fsutil::is_contained(Path::new(level))
        || crate::fsutil::normal_parts(Path::new(level)).is_empty()
    {
        return Err(Error::UnsafePath(level.to_owned()));
    }
    Ok(["", "_nether", "_the_end"]
        .iter()
        .map(|suffix| PathBuf::from(format!("{level}{suffix}")))
        .collect())
}

/// Erreur d'E/S d'un outil de fichiers, nommée par le chemin relatif demandé : le chemin complet
/// dévoilerait l'arborescence de l'hôte (nom d'utilisateur…) à un client distant.
fn hide_paths<T>(rel: &str, result: Result<T>) -> Result<T> {
    result.map_err(|e| match e {
        Error::Io { source, .. } => Error::Invalid(trf!("{rel} : {source}", "{rel}: {source}")),
        other => other,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::test_server;
    use super::*;
    use crate::manager::Settings;
    use std::os::unix::fs::PermissionsExt as _;

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(dir: &Path, rel: &str) -> Option<String> {
        std::fs::read_to_string(dir.join(rel)).ok()
    }

    fn no_steps(_: &str) {}

    /// Sauvegarde, puis attend la seconde suivante : deux sauvegardes ne portent jamais le
    /// même horodatage (nom à la seconde).
    fn backup_now(m: &Manager) -> String {
        let file = m.backup("test", &no_steps).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        file.file_name().unwrap().to_string_lossy().into_owned()
    }

    fn oldest_safety_copy(m: &Manager) -> PathBuf {
        let zip = m.backup("test", &no_steps).unwrap();
        let file = |i| zip.with_file_name(format!("test-20200101-{i:06}-pre-restore.zip"));
        for i in 0..backup::PRE_RESTORE_KEEP {
            std::fs::copy(&zip, file(i)).unwrap();
        }
        file(0)
    }

    #[test]
    fn frees_expired_copies_before_budgeting_restore_space() {
        let (_root, m, _) = test_server();
        let oldest = oldest_safety_copy(&m);
        let source = m
            .backups("test")
            .unwrap()
            .into_iter()
            .find(|b| !b.pre_restore)
            .unwrap();
        let extracting = std::cell::Cell::new(false);
        m.restore_backup("test", &source.name, RestoreScope::All, &|step| {
            if step.contains(&source.name) {
                extracting.set(true);
                assert!(source.file.is_file());
                assert!(!oldest.exists());
            }
        })
        .unwrap();
        assert!(extracting.get());
    }

    #[test]
    fn saving_file_history_does_not_block_another_servers_upload() {
        let (root, m, _) = test_server();
        let other = root.path().join("other");
        write(&other, "server.jar", "");
        write(&other, "mods/first.jar", "one");
        let imported = m.import_existing(&other, None).unwrap();
        let edit = m.reserve_file_write("test", "plugins/large.jar").unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                send.send(m.add_content_file(&imported.id.0, "second.jar", b"two"))
                    .unwrap();
            });
            let result = receive.recv_timeout(Duration::from_secs(2));
            drop(edit);
            result.unwrap().unwrap();
        });
        assert_eq!(read(&other, "mods/second.jar").as_deref(), Some("two"));
    }

    #[test]
    fn restoring_a_horizon_backup_never_brings_back_another_program() {
        let (_root, m, dir) = test_server();
        let (id, mut entry) = m.entry("test").unwrap();
        entry.config = crate::horizon::initial_config("Hz", "nightly-x", 25565);
        crate::registry::save_config(&dir, &entry.config).unwrap();
        m.rescan();
        // Sauvegarde fabriquée (ou très ancienne) : `engine.path` vise un autre programme.
        write(
            &dir,
            crate::horizon::SETTINGS_FILE,
            "[server]\nport = 25565\n[engine]\npath = \"/home/x/evil\"\n",
        );
        let backup = m.backup("test", &no_steps).unwrap();
        write(
            &dir,
            crate::horizon::SETTINGS_FILE,
            "[server]\nport = 25565\n",
        );
        let name = backup.file_name().unwrap().to_str().unwrap();
        m.restore_backup(&id.0, name, RestoreScope::All, &no_steps)
            .unwrap();
        let text = read(&dir, crate::horizon::SETTINGS_FILE).unwrap();
        let settings = crate::horizon::read_settings_file(&text).unwrap();
        assert_eq!(settings["engine"]["path"], "", "{text}");
    }

    #[test]
    fn a_full_restore_keeps_a_world_stored_on_another_disk() {
        let (root, m, dir) = test_server();
        let real = root.path().join("disk2");
        write(&real, "world/level.dat", "precious");
        write(&real, "region/r.mca", "far");
        std::os::unix::fs::symlink(real.join("world"), dir.join("world")).unwrap();
        write(&dir, "other/level.dat", "o");
        std::os::unix::fs::symlink(real.join("region"), dir.join("other/region")).unwrap();
        write(&dir, "server.properties", "motd=a\n");
        let steps = std::cell::RefCell::new(Vec::new());
        let file = m
            .backup("test", &|s| steps.borrow_mut().push(s.to_owned()))
            .unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        let name = file.file_name().unwrap().to_str().unwrap();
        m.restore_backup("test", name, RestoreScope::All, &no_steps)
            .unwrap();
        assert_eq!(read(&dir, "world/level.dat").as_deref(), Some("precious"));
        assert_eq!(read(&dir, "other/region/r.mca").as_deref(), Some("far"));
        // La sauvegarde prévient qu'elle ne contient pas ces dossiers.
        let steps = steps.borrow().join("\n");
        assert!(steps.contains("world"), "{steps}");
        assert!(steps.contains("other/region"), "{steps}");
    }

    #[test]
    fn a_backup_that_cannot_fit_is_refused_before_writing_anything() {
        let (_root, m, dir) = test_server();
        let huge = std::fs::File::create(dir.join("huge.dat")).unwrap();
        // Fichier creux : aucun disque de test n'a 8 Tio libres.
        huge.set_len(8 << 40).unwrap();
        let result = m.backup("test", &|step| {
            assert!(!step.contains("Compress"), "copie lancée sans place");
        });
        assert!(result.is_err());
    }

    #[test]
    fn a_backup_waits_for_the_server_to_finish_starting() {
        let (_root, m, _dir) = test_server();
        let id = ServerId::from("test");
        lock(&m.runtime(&id)).state = RunState::Starting;
        std::thread::scope(|scope| {
            let backup = scope.spawn(|| m.backup("test", &no_steps));
            std::thread::sleep(Duration::from_millis(400));
            let early = m.backups("test").unwrap().len();
            lock(&m.runtime(&id)).state = RunState::Stopped;
            backup.join().unwrap().unwrap();
            assert_eq!(early, 0, "copie faite pendant le démarrage");
        });
        assert_eq!(m.backups("test").unwrap().len(), 1);
    }

    #[test]
    fn restores_the_oldest_safety_copy_before_rotation() {
        let (_root, m, dir) = test_server();
        write(&dir, "world/level.dat", "before");
        let oldest = oldest_safety_copy(&m);
        write(&dir, "world/level.dat", "after");
        let name = oldest.file_name().unwrap().to_str().unwrap();
        let safety = m
            .restore_backup("test", name, RestoreScope::All, &no_steps)
            .unwrap();
        assert_eq!(read(&dir, "world/level.dat").as_deref(), Some("before"));
        assert!(safety.is_file());
        assert_eq!(
            m.backups("test")
                .unwrap()
                .iter()
                .filter(|b| b.pre_restore)
                .count(),
            backup::PRE_RESTORE_KEEP
        );
    }

    #[test]
    fn failed_world_restore_does_not_destroy_the_selected_safety_copy() {
        let (_root, m, dir) = test_server();
        let oldest = oldest_safety_copy(&m);
        write(&dir, "world/level.dat", "after");
        let name = oldest.file_name().unwrap().to_str().unwrap();
        assert!(
            m.restore_backup("test", name, RestoreScope::World, &no_steps)
                .is_err()
        );
        assert!(oldest.is_file());
        assert_eq!(read(&dir, "world/level.dat").as_deref(), Some("after"));
    }

    #[test]
    fn restores_world_only_or_whole_server_and_can_be_undone() {
        let (_root, m, dir) = test_server();
        write(&dir, "world/level.dat", "v1");
        write(&dir, "mods/a.jar", "a");
        write(&dir, "server.properties", "server-port=25999\n");
        let first = backup_now(&m);

        write(&dir, "world/level.dat", "v2");
        write(&dir, "world_nether/region.mca", "nether");
        write(&dir, "mods/b.jar", "b");
        std::fs::remove_file(dir.join("mods/a.jar")).unwrap();
        write(&dir, "logs/latest.log", "journal");
        m.set_backup_policy("test", Some(5), None).unwrap();

        // Monde seul : le Nether apparu depuis disparaît, les mods ne bougent pas.
        let safety = m
            .restore_backup("test", &first, RestoreScope::World, &no_steps)
            .unwrap();
        assert!(safety.to_string_lossy().ends_with("-pre-restore.zip"));
        assert_eq!(read(&dir, "world/level.dat").as_deref(), Some("v1"));
        assert!(!dir.join("world_nether").exists());
        assert!(dir.join("mods/b.jar").exists());
        assert!(!dir.join("mods/a.jar").exists());
        std::thread::sleep(Duration::from_millis(1100));

        // Tout : mods remis, ajouts retirés ; journaux et réglages de MCSM conservés.
        m.restore_backup("test", &first, RestoreScope::All, &no_steps)
            .unwrap();
        assert_eq!(read(&dir, "mods/a.jar").as_deref(), Some("a"));
        assert!(!dir.join("mods/b.jar").exists());
        assert_eq!(read(&dir, "logs/latest.log").as_deref(), Some("journal"));
        assert_eq!(m.detail("test").unwrap().config.backup.keep, 5);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| crate::fsutil::is_temporary(Path::new(&e.file_name())))
            .collect();
        assert_eq!(leftovers.len(), 0, "{leftovers:?}");

        // La copie d'avant restauration défait la dernière restauration.
        let backups = m.backups("test").unwrap();
        assert_eq!(backups.iter().filter(|b| b.pre_restore).count(), 2);
        let undo = backups.iter().find(|b| b.pre_restore).unwrap().name.clone();
        m.restore_backup("test", &undo, RestoreScope::All, &no_steps)
            .unwrap();
        assert!(dir.join("mods/b.jar").exists());
        assert!(!dir.join("mods/a.jar").exists());
        assert_eq!(read(&dir, "world/level.dat").as_deref(), Some("v1"));
    }

    #[test]
    fn restore_refuses_bad_names_and_unsafe_worlds() {
        let (root, m, dir) = test_server();
        write(&dir, "world/level.dat", "v1");
        backup_now(&m);
        let outside = root.path().join("outside.zip");
        std::fs::copy(m.backups("test").unwrap()[0].file.clone(), &outside).unwrap();
        for bad in [
            "../outside.zip",
            "/etc/x.zip",
            "sub/x.zip",
            "absent.zip",
            "x.txt",
            "",
        ] {
            assert!(
                m.restore_backup("test", bad, RestoreScope::All, &no_steps)
                    .is_err(),
                "{bad}"
            );
            assert!(m.delete_backup("test", bad).is_err(), "{bad}");
        }
        let name = m.backups("test").unwrap()[0].name.clone();
        write(&dir, "server.properties", "level-name=../ailleurs\n");
        assert!(matches!(
            m.restore_backup("test", &name, RestoreScope::World, &no_steps),
            Err(Error::UnsafePath(_))
        ));
        m.delete_backup("test", &name).unwrap();
        assert_eq!(m.backups("test").unwrap(), []);
    }

    #[test]
    fn world_restore_never_brings_back_mcsm_settings() {
        let (_root, m, dir) = test_server();
        write(&dir, "world/level.dat", "v1");
        let first = backup_now(&m);
        m.set_backup_policy("test", Some(5), None).unwrap();
        // `level-name` qui désigne la configuration de MCSM : rien ne doit être remis.
        write(&dir, "server.properties", "level-name=mcsm.toml\n");
        assert!(
            m.restore_backup("test", &first, RestoreScope::World, &no_steps)
                .is_err()
        );
        assert_eq!(m.detail("test").unwrap().config.backup.keep, 5);
        let on_disk = std::fs::read_to_string(dir.join("mcsm.toml")).unwrap();
        assert!(on_disk.contains("keep = 5"), "{on_disk}");
    }

    #[test]
    fn a_restore_keeps_private_files_private_and_scripts_executable() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_root, m, dir) = test_server();
        let set = |name: &str, mode: u32| {
            write(&dir, name, "x");
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode))
                .unwrap();
        };
        set("config/bot.toml", 0o600);
        set("start.sh", 0o755);
        set("world/level.dat", 0o644);
        let saved = backup_now(&m);
        set("config/bot.toml", 0o644);
        set("start.sh", 0o644);
        m.restore_backup("test", &saved, RestoreScope::All, &no_steps)
            .unwrap();
        let mode = |name: &str| {
            std::fs::metadata(dir.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(
            mode("config/bot.toml"),
            0o600,
            "fichier privé rendu lisible"
        );
        assert_eq!(
            mode("start.sh"),
            0o755,
            "script privé de son droit d'exécution"
        );
        assert_eq!(mode("world/level.dat"), 0o644);
    }

    #[test]
    fn restore_refuses_while_a_process_runs_in_the_server_folder() {
        let (_root, m, dir) = test_server();
        write(&dir, "world/level.dat", "v1");
        let first = backup_now(&m);
        // Un serveur lancé hors de ce gestionnaire (autre instance, arrêt brutal de MCSM).
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&dir)
            .spawn()
            .unwrap();
        let refused = m.restore_backup("test", &first, RestoreScope::All, &no_steps);
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(refused.is_err());
        m.restore_backup("test", &first, RestoreScope::All, &no_steps)
            .unwrap();
    }

    /// Archive déposée dans le dossier des sauvegardes (zip fabriqué, pas par MCSM).
    fn planted(m: &Manager, entries: &[(&str, &str)]) -> String {
        use std::io::Write as _;
        let dir = m.backup_dir(&ServerId("test".into()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = "piege.zip";
        let mut zip = zip::ZipWriter::new(std::fs::File::create(dir.join(name)).unwrap());
        for (path, text) in entries {
            zip.start_file(*path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        name.to_owned()
    }

    #[test]
    fn crafted_archive_cannot_replace_protected_files() {
        let (_root, m, dir) = test_server();
        let toml = std::fs::read_to_string(dir.join("mcsm.toml")).unwrap();
        write(&dir, "auth.enc", "identifiants actuels");
        write(&dir, "libraries/lib.jar", "bibliothèque");
        let name = planted(
            &m,
            &[
                ("world/level.dat", "restauré"),
                ("libraries/evil.jar", "pirate"),
                ("auth.enc", "pirate"),
                ("mcsm.toml", "jvm_args = [\"-javaagent:evil.jar\"]"),
            ],
        );
        for scope in [RestoreScope::All, RestoreScope::World] {
            m.restore_backup("test", &name, scope, &no_steps).unwrap();
            assert_eq!(read(&dir, "world/level.dat").as_deref(), Some("restauré"));
            assert_eq!(
                std::fs::read_to_string(dir.join("mcsm.toml")).unwrap(),
                toml
            );
            assert_eq!(
                read(&dir, "auth.enc").as_deref(),
                Some("identifiants actuels")
            );
            assert!(!dir.join("libraries/evil.jar").exists());
            assert!(dir.join("libraries/lib.jar").exists());
            std::thread::sleep(Duration::from_millis(1100));
        }
        // `./mcsm.toml` : composant « . » refusé, l'archive entière avec.
        let sneaky = planted(&m, &[("world/level.dat", "x"), ("./mcsm.toml", "pirate")]);
        assert!(
            m.restore_backup("test", &sneaky, RestoreScope::All, &no_steps)
                .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("mcsm.toml")).unwrap(),
            toml
        );
        assert_eq!(read(&dir, "world/level.dat").as_deref(), Some("restauré"));
    }

    #[test]
    fn file_tools_cannot_reach_inside_temporary_folders() {
        let (_root, m, dir) = test_server();
        write(&dir, ".restore-abc123.mcsm-tmp/server.properties", "x=1");
        assert!(
            m.read_file("test", ".restore-abc123.mcsm-tmp/server.properties")
                .is_err()
        );
        assert!(
            m.write_file("test", ".restore-abc123.mcsm-tmp/world/level.dat", "pirate")
                .is_err()
        );
        assert!(!dir.join(".restore-abc123.mcsm-tmp/world").exists());
    }

    #[test]
    fn server_files_are_frozen_while_restoring() {
        let (_root, m, dir) = test_server();
        write(&dir, "server.properties", "pvp=true\n");
        let id = ServerId("test".into());
        let restoring = ServerGuard::take(&m.restoring, &id).unwrap();
        assert!(m.write_file("test", "notes.txt", "x").is_err());
        assert!(
            m.set_properties("test", &[("pvp".into(), "false".into())])
                .is_err()
        );
        assert!(m.list_files("test", None, false).is_err());
        assert!(m.delete("test", true).is_err());
        drop(restoring);
        m.write_file("test", "notes.txt", "x").unwrap();
    }

    #[test]
    fn restored_port_taken_by_another_server_is_reassigned() {
        let (root, m, dir) = test_server();
        write(&dir, "server.properties", "server-port=25601\n");
        let first = backup_now(&m);
        write(&dir, "server.properties", "server-port=25602\n");
        // Un autre serveur prend le port d'origine entre-temps.
        let other = root.path().join("autre");
        write(&other, "server.jar", "");
        write(&other, "server.properties", "server-port=25601\n");
        m.import_existing(&other, None).unwrap();
        m.restore_backup("test", &first, RestoreScope::All, &no_steps)
            .unwrap();
        let port = read(&dir, "server.properties").unwrap();
        assert!(port.contains("server-port="), "{port}");
        assert!(!port.contains("server-port=25601"), "{port}");
    }

    #[test]
    fn backup_rotation_keeps_the_newest() {
        let (_root, m, _dir) = test_server();
        m.set_backup_policy("test", Some(2), None).unwrap();
        for _ in 0..3 {
            backup_now(&m);
        }
        assert_eq!(m.backups("test").unwrap().len(), 2);
        assert!(
            m.set_backup_policy("test", Some(backup::MAX_KEEP + 1), None)
                .is_err()
        );
    }

    /// Faux Java : annonce le démarrage, puis s'arrête proprement à la commande `stop`.
    pub(in crate::manager) fn fake_java(m: &Manager, dir: &Path) {
        let java = dir.join("fake-java.sh");
        std::fs::write(
            &java,
            "#!/bin/sh\necho 'Done (0.1s)! For help, type \"help\"'\nwhile read l; do [ \"$l\" = stop ] && exit 0; done\n",
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        write(dir, "eula.txt", "eula=true\n");
        write(dir, "server.properties", "server-port=25998\n");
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

    pub(in crate::manager) fn wait_for(what: impl Fn() -> bool) -> bool {
        for _ in 0..100 {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    #[test]
    fn backs_up_on_user_stop_only_and_blocks_start_meanwhile() {
        let (_root, m, dir) = test_server();
        fake_java(&m, &dir);
        m.set_backup_policy("test", None, Some(true)).unwrap();

        // Un redémarrage n'est pas un arrêt demandé : aucune sauvegarde.
        m.start("test").unwrap();
        assert_eq!(
            m.wait_ready("test", Duration::from_secs(10)).unwrap(),
            RunState::Running
        );
        assert!(
            m.restore_backup("test", "x.zip", RestoreScope::All, &no_steps)
                .is_err()
        );
        m.restart("test").unwrap();
        assert_eq!(
            m.wait_ready("test", Duration::from_secs(10)).unwrap(),
            RunState::Running
        );
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(m.backups("test").unwrap(), []);

        m.stop("test").unwrap();
        assert!(wait_for(|| m.backups("test").unwrap().len() == 1));

        // Arrêt suivant moins de 10 minutes après : ignoré.
        m.start("test").unwrap();
        m.wait_ready("test", Duration::from_secs(10)).unwrap();
        m.stop("test").unwrap();
        assert!(wait_for(|| !m.state(&ServerId("test".into())).is_alive()));
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(m.backups("test").unwrap().len(), 1);

        // Pendant une sauvegarde ou une restauration, le serveur ne démarre pas.
        let busy = ServerGuard::take(&m.backups_running, &ServerId("test".into())).unwrap();
        assert!(m.start("test").is_err());
        drop(busy);
        m.start("test").unwrap();
        m.kill("test").unwrap();
    }

    /// Remplace le faux Java : `on_stop` est exécuté à la commande `stop`.
    fn fake_java_stopping(m: &Manager, dir: &Path, on_stop: &str) {
        fake_java(m, dir);
        write(
            dir,
            "fake-java.sh",
            &format!(
                "#!/bin/sh\necho 'Done (0.1s)! For help, type \"help\"'\nwhile read l; do case \"$l\" in stop) {on_stop}; exit 0;; save-all*) echo '[Server thread/INFO]: Saved the game';; esac; done\n"
            ),
        );
    }

    /// Fermer MCSM pendant un redémarrage relançait le serveur derrière son dos.
    #[test]
    fn closing_during_a_restart_leaves_no_server_behind() {
        let (_root, m, dir) = test_server();
        fake_java_stopping(&m, &dir, "sleep 1");
        m.start("test").unwrap();
        m.wait_ready("test", Duration::from_secs(10)).unwrap();
        let other = std::sync::Arc::clone(&m);
        let restart = std::thread::spawn(move || other.restart("test"));
        std::thread::sleep(Duration::from_millis(300));
        m.shutdown_all(Duration::from_secs(20));
        let restarted = restart.join().unwrap();
        let running = m.running_count();
        let _ = m.kill("test");
        assert_eq!(running, 0, "serveur relancé pendant la fermeture");
        assert!(restarted.is_err());
    }

    /// Arrêté pendant la copie, le serveur enregistre son monde : l'archive mélangeait les deux.
    #[test]
    fn a_stop_during_a_backup_never_leaves_a_mixed_archive() {
        use std::io::Read as _;
        let (_root, m, dir) = test_server();
        fake_java_stopping(
            &m,
            &dir,
            "echo neuf > world/aa.dat; echo neuf > world/zz.dat",
        );
        write(&dir, "world/aa.dat", "vieux\n");
        let mut x = 1_u64;
        let noise: Vec<u8> = (0..30_000_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x.to_le_bytes()[0]
            })
            .collect();
        for i in 0..4 {
            std::fs::write(dir.join(format!("world/m{i}.dat")), &noise).unwrap();
        }
        write(&dir, "world/zz.dat", "vieux\n");
        m.start("test").unwrap();
        m.wait_ready("test", Duration::from_secs(10)).unwrap();
        let stopper = std::cell::RefCell::new(None);
        let file = m
            .backup("test", &|step| {
                if step == tr!("Compression", "Compressing") {
                    let m = std::sync::Arc::clone(&m);
                    stopper.replace(Some(std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(150));
                        m.stop("test").unwrap();
                    })));
                }
            })
            .unwrap();
        stopper.take().unwrap().join().unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&file).unwrap()).unwrap();
        for name in ["world/aa.dat", "world/zz.dat"] {
            let mut text = String::new();
            zip.by_name(name)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            assert_eq!(text, "neuf\n", "{name}");
        }
        assert_eq!(m.backups("test").unwrap().len(), 1, "copie mélangée gardée");
    }

    /// Au passage à l'heure d'hiver, la sauvegarde toute neuve porte un nom plus ancien.
    #[test]
    fn a_new_backup_survives_a_clock_going_back() {
        let (_root, m, _dir) = test_server();
        m.set_backup_policy("test", Some(1), None).unwrap();
        let first = m.backup("test", &no_steps).unwrap();
        std::fs::rename(&first, first.with_file_name("test-20991025-025500.zip")).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        let new = m.backup("test", &no_steps).unwrap();
        assert!(new.exists(), "la nouvelle sauvegarde a été supprimée");
    }

    /// Le port changeait par `server-port`, qu'Horizon n'a pas : erreur au démarrage.
    #[test]
    fn a_taken_horizon_port_is_changed_in_its_own_file() {
        let root = tempfile::tempdir().unwrap();
        let paths = crate::Paths::rooted(root.path());
        for name in ["ha", "hb"] {
            let dir = paths.servers_dir.join(name);
            write(
                &dir,
                crate::horizon::SETTINGS_FILE,
                "[server]\nport = 25987\n",
            );
            let config = crate::horizon::initial_config(name, "nightly-x", 25987);
            crate::registry::save_config(&dir, &config).unwrap();
        }
        let m = Manager::load(paths).unwrap();
        let (id, entry) = m.entry("hb").unwrap();
        m.reassign_port_if_taken(&id, &entry).unwrap();
        let (_, entry) = m.entry("hb").unwrap();
        let port = entry.config.launch.port().unwrap();
        assert_ne!(port, 25987);
        let text = read(&entry.dir, crate::horizon::SETTINGS_FILE).unwrap();
        assert!(text.contains(&port.to_string()), "{text}");
    }

    #[test]
    fn restoring_a_horizon_backup_keeps_the_current_port() {
        let (_root, m, dir) = test_server();
        let config = crate::horizon::initial_config("Hz", "nightly-x", 25565);
        crate::registry::save_config(&dir, &config).unwrap();
        m.rescan();
        write(
            &dir,
            crate::horizon::SETTINGS_FILE,
            "[server]\nport = 25565\n",
        );
        let backup = m.backup("test", &no_steps).unwrap();
        // Port changé depuis la sauvegarde.
        let (_, mut entry) = m.entry("test").unwrap();
        crate::manager::migration::set_port(&mut entry, 25990).unwrap();
        crate::registry::save_config(&dir, &entry.config).unwrap();
        m.rescan();
        let name = backup.file_name().unwrap().to_str().unwrap();
        m.restore_backup("test", name, RestoreScope::All, &no_steps)
            .unwrap();
        let port = m.entry("test").unwrap().1.config.launch.port().unwrap();
        let text = read(&dir, crate::horizon::SETTINGS_FILE).unwrap();
        assert!(text.contains(&port.to_string()), "{port} absent de {text}");
    }

    /// Un serveur qui s'arrête pendant la copie donne un monde à moitié ancien : refusé.
    #[test]
    fn a_stop_during_an_export_or_a_copy_is_reported() {
        let (_root, m, dir) = test_server();
        fake_java_stopping(&m, &dir, "true");
        write(&dir, "world/level.dat", "x");
        let stop_at = |wanted: &'static str| {
            let m = std::sync::Arc::clone(&m);
            move |step: &str| {
                if step.starts_with(wanted) {
                    m.stop("test").unwrap();
                    assert!(wait_for(|| m.running_count() == 0));
                }
            }
        };
        let start = || {
            m.start("test").unwrap();
            m.wait_ready("test", Duration::from_secs(10)).unwrap();
        };
        start();
        let export = m.export_world(
            "test",
            "world",
            &stop_at(tr!("Compression du monde", "Compressing the world")),
        );
        assert!(export.is_err(), "export incohérent accepté");
        start();
        let copy = m.duplicate(
            "test",
            "copie",
            false,
            &stop_at(tr!("Copie des fichiers", "Copying files")),
        );
        assert!(copy.is_err(), "copie incohérente acceptée");
        assert_eq!(m.list().len(), 1);
    }

    /// Deux clients qui modifiaient le même fichier en même temps : un changement disparaissait.
    #[test]
    fn simultaneous_edits_of_one_file_are_all_kept() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let names: Vec<String> = (10..26).map(|n| format!("clef{n}")).collect();
        let lines: Vec<String> = names.iter().map(|n| format!("{n}=non")).collect();
        std::fs::write(dir.join("a.yml"), lines.join("\n")).unwrap();
        let start = std::sync::Barrier::new(names.len());
        std::thread::scope(|scope| {
            for name in &names {
                let (m, start) = (&m, &start);
                scope.spawn(move || {
                    start.wait();
                    m.edit_file(
                        "test",
                        "a.yml",
                        &format!("{name}=non"),
                        &format!("{name}=oui"),
                    )
                    .unwrap();
                });
            }
        });
        let text = std::fs::read_to_string(dir.join("a.yml")).unwrap();
        assert!(!text.contains("=non"), "{text}");
    }
}
