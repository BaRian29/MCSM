//! Fichiers des serveurs et sauvegardes.

use std::path::PathBuf;
use std::time::Duration;

use super::{Manager, is_hytale};
use crate::backup::{self, BackupInfo};
use crate::error::Result;
use crate::files;
use crate::model::{RunState, ServerId};

impl Manager {
    // ---------------------------------------------------------------- fichiers

    pub(super) fn file_roots(&self, key: &str) -> Result<(PathBuf, PathBuf)> {
        let (id, entry) = self.entry(key)?;
        Ok((entry.dir, self.backup_dir(&id).join("history")))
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
        files::list(&root, path, recursive)
    }

    /// Lit un fichier texte d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::read`].
    pub fn read_file(&self, key: &str, path: &str) -> Result<files::FileText> {
        let (root, _) = self.file_roots(key)?;
        files::read(&root, path)
    }

    /// Écrit un fichier texte d'un serveur (ancienne version historisée).
    ///
    /// # Errors
    /// Voir [`files::write`].
    pub fn write_file(&self, key: &str, path: &str, content: &str) -> Result<files::Written> {
        let (root, history) = self.file_roots(key)?;
        let written = files::write(&root, &history, path, content)?;
        self.notify();
        Ok(written)
    }

    /// Remplace une occurrence unique dans un fichier d'un serveur.
    ///
    /// # Errors
    /// Voir [`files::edit`].
    pub fn edit_file(&self, key: &str, path: &str, old: &str, new: &str) -> Result<files::Written> {
        let (root, history) = self.file_roots(key)?;
        let written = files::edit(&root, &history, path, old, new)?;
        self.notify();
        Ok(written)
    }

    /// Supprime un fichier d'un serveur (copie dans l'historique).
    ///
    /// # Errors
    /// Voir [`files::delete`].
    pub fn delete_file(&self, key: &str, path: &str) -> Result<Option<PathBuf>> {
        let (root, history) = self.file_roots(key)?;
        let saved = files::delete(&root, &history, path)?;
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
        // Les commandes save-off / save-all n'existent que sur Minecraft.
        let live = self.state(&id) == RunState::Running && !is_hytale(&entry);
        if live {
            step("Sauvegarde du monde en cours (save-all)");
            let _ = self.send_command(key, "save-off");
            let _ = self.send_command(key, "save-all flush");
            std::thread::sleep(Duration::from_secs(5));
        }
        step("Compression");
        let result = backup::create(&entry.dir, &self.backup_dir(&id), &id.0);
        if live {
            let _ = self.send_command(key, "save-on");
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
