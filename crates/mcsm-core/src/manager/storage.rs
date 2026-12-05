//! Fichiers des serveurs et sauvegardes.

use crate::{tr, trf};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Manager, is_hytale, lock};
use crate::backup::{self, BackupInfo};
use crate::error::Result;
use crate::error::{Error, IoContext};
use crate::files;
use crate::model::{RunState, ServerId};

/// Espace libre minimal pour lancer une sauvegarde.
const MIN_FREE_FOR_BACKUP: u64 = 2 * 1024 * 1024 * 1024;

/// Marque une sauvegarde en cours ; libérée à la destruction.
struct BackupGuard<'a> {
    manager: &'a Manager,
    id: ServerId,
}

impl<'a> BackupGuard<'a> {
    fn take(manager: &'a Manager, id: &ServerId) -> Result<Self> {
        if lock(&manager.backups_running).insert(id.clone()) {
            Ok(Self {
                manager,
                id: id.clone(),
            })
        } else {
            Err(Error::Invalid(trf!(
                "une sauvegarde de « {} » est déjà en cours",
                "a backup of “{}” is already running",
                id.0
            )))
        }
    }
}

impl Drop for BackupGuard<'_> {
    fn drop(&mut self) {
        lock(&self.manager.backups_running).remove(&self.id);
    }
}

impl Manager {
    // ---------------------------------------------------------------- fichiers

    pub(super) fn file_roots(&self, key: &str) -> Result<(PathBuf, PathBuf)> {
        let (id, entry) = self.entry(key)?;
        Ok((entry.dir, self.backup_dir(&id).join("history")))
    }

    /// Refuse d'écrire, modifier ou supprimer un fichier que MCSM exécute au démarrage (jar,
    /// fichier d'arguments Java, fichiers Hytale) : le réécrire contournerait le filtrage des
    /// arguments JVM et le mode protégé, jusqu'à exécuter du code sur l'hôte.
    fn guard_launch_file(&self, key: &str, path: &str) -> Result<()> {
        let (_, entry) = self.entry(key)?;
        let rel = files::check_relative(path)?;
        let target = crate::fsutil::normal_parts(&rel);
        let launch: Vec<&Path> = match &entry.config.launch {
            crate::model::Launch::Jar { jar } => vec![jar],
            crate::model::Launch::ArgsFile { args_file } => vec![args_file],
            crate::model::Launch::Hytale { jar, assets, .. } => {
                vec![jar, assets, Path::new(crate::hytale::AOT_CACHE)]
            }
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
        Ok(())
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
        self.guard_launch_file(key, path)?;
        let (root, history) = self.file_roots(key)?;
        let written = hide_paths(path, files::write(&root, &history, path, content))?;
        self.notify();
        Ok(written)
    }

    /// Remplace une occurrence unique dans un fichier d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::edit`].
    pub fn edit_file(&self, key: &str, path: &str, old: &str, new: &str) -> Result<files::Written> {
        self.guard_launch_file(key, path)?;
        let (root, history) = self.file_roots(key)?;
        let written = hide_paths(path, files::edit(&root, &history, path, old, new))?;
        self.notify();
        Ok(written)
    }

    /// Supprime un fichier d'un serveur (copie dans l'historique).
    ///
    /// # Errors
    /// Voir [`files::delete`].
    pub fn delete_file(&self, key: &str, path: &str) -> Result<Option<PathBuf>> {
        self.guard_launch_file(key, path)?;
        let (root, history) = self.file_roots(key)?;
        let saved = hide_paths(path, files::delete(&root, &history, path))?;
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
        let _busy = BackupGuard::take(self, &id)?;
        let dest = self.backup_dir(&id);
        std::fs::create_dir_all(&dest).at(&dest)?;
        if crate::metrics::disk_free(&dest).is_some_and(|free| free < MIN_FREE_FOR_BACKUP) {
            return Err(Error::Invalid(
                tr!("moins de 2 Gio libres : sauvegarde refusée (libère de la place ou supprime d'anciennes sauvegardes)", "less than 2 GiB free: backup refused (free some space or delete old backups)").into(),
            ));
        }
        // Les commandes save-off / save-all n'existent que sur Minecraft.
        let live = self.state(&id) == RunState::Running && !is_hytale(&entry);
        if live {
            step(tr!(
                "Sauvegarde du monde en cours (save-all)",
                "Saving the world (save-all)"
            ));
            // Serveur arrêté entre-temps : la copie reste cohérente, il suffit de le signaler.
            let flushed = self
                .send_command(key, "save-off")
                .and_then(|()| self.send_command(key, "save-all flush"));
            if let Err(e) = flushed {
                step(&trf!(
                    "⚠ save-all non envoyé ({e}) : copie sans vidage préalable",
                    "⚠ save-all not sent ({e}): copying without flushing first"
                ));
            }
            std::thread::sleep(Duration::from_secs(5));
        }
        step(tr!("Compression", "Compressing"));
        let result = backup::create(&entry.dir, &dest, &id.0);
        if live && let Err(e) = self.send_command(key, "save-on") {
            // Sans `save-on`, le serveur cesserait d'enregistrer le monde : à signaler.
            step(&trf!(
                "⚠ save-on non renvoyé ({e}) : tape « save-on » dans la console si le serveur tourne encore",
                "⚠ save-on not sent back ({e}): type “save-on” in the console if the server is still running"
            ));
        }
        result
    }

    /// Sauvegardes existantes.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn backups(&self, key: &str) -> Result<Vec<BackupInfo>> {
        let (id, _) = self.entry(key)?;
        Ok(backup::list(&self.backup_dir(&id)))
    }
}

/// Erreur d'E/S d'un outil de fichiers, nommée par le chemin relatif demandé : le chemin complet
/// dévoilerait l'arborescence de l'hôte (nom d'utilisateur…) à un client distant.
fn hide_paths<T>(rel: &str, result: Result<T>) -> Result<T> {
    result.map_err(|e| match e {
        Error::Io { source, .. } => Error::Invalid(trf!("{rel} : {source}", "{rel}: {source}")),
        other => other,
    })
}
