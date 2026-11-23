//! Création, import et suppression de serveurs.

use std::path::{Path, PathBuf};

use super::{Manager, lock};
use crate::error::{Error, IoContext, Result};
use crate::install::{self, CreateSpec};
use crate::model::{ServerConfig, ServerSummary};
use crate::mrpack;
use crate::registry::{self, Entry};

impl Manager {
    // ---------------------------------------------------------------- création

    pub(super) fn register(&self, dir: PathBuf, config: ServerConfig) -> ServerSummary {
        let id = lock(&self.registry).insert(dir.clone(), config.clone());
        self.notify();
        self.summarize(&id, &Entry { dir, config })
    }

    /// Crée un serveur (bloquant, peut durer plusieurs minutes).
    ///
    /// # Errors
    /// Voir [`install::create`].
    pub fn create(&self, spec: &CreateSpec, step: &dyn Fn(&str)) -> Result<ServerSummary> {
        let (dir, config) = install::create(
            &self.paths.servers_dir,
            &self.paths.cache_dir,
            &self.javas(),
            spec,
            step,
        )?;
        Ok(self.register(dir, config))
    }

    /// Importe un `.mrpack` local.
    ///
    /// # Errors
    /// Voir [`mrpack::import`].
    pub fn import_mrpack(
        &self,
        pack: &Path,
        name: Option<&str>,
        memory_mb: Option<u32>,
        accept_eula: bool,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        let (dir, config) = mrpack::import(
            &self.paths,
            &self.javas(),
            pack,
            name,
            memory_mb,
            accept_eula,
            step,
        )?;
        Ok(self.register(dir, config))
    }

    /// Télécharge un modpack depuis Modrinth et l'importe.
    ///
    /// # Errors
    /// Voir [`mrpack::download_from_modrinth`] et [`Self::import_mrpack`].
    pub fn import_modrinth_pack(
        &self,
        project: &str,
        mc: Option<&str>,
        name: Option<&str>,
        memory_mb: Option<u32>,
        accept_eula: bool,
        step: &dyn Fn(&str),
    ) -> Result<ServerSummary> {
        let pack = mrpack::download_from_modrinth(project, mc, &self.paths.cache_dir, step)?;
        let result = self.import_mrpack(&pack, name, memory_mb, accept_eula, step);
        let _ = std::fs::remove_file(&pack);
        result
    }

    /// Enregistre un serveur existant (dossier quelconque).
    ///
    /// # Errors
    /// Dossier invalide ou rien de lançable.
    pub fn import_existing(&self, dir: &Path, name: Option<&str>) -> Result<ServerSummary> {
        let dir = dir.canonicalize().at(dir)?;
        let fallback = dir.file_name().map_or_else(
            || "Serveur importé".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let config = registry::guess_existing(&dir, name.unwrap_or(&fallback))?;
        if !dir.starts_with(&self.paths.servers_dir) {
            self.update_global(|g| {
                if !g.imported.contains(&dir) {
                    g.imported.push(dir.clone());
                }
            })?;
        }
        Ok(self.register(dir, config))
    }

    /// Retire un serveur ; supprime ses fichiers seulement s'il est géré par MCSM.
    ///
    /// # Errors
    /// Serveur en marche, inconnu, ou erreur de suppression.
    pub fn delete(&self, key: &str, delete_files: bool) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        if self.snapshot(&id).0.is_alive() {
            return Err(Error::AlreadyRunning(entry.config.name));
        }
        lock(&self.registry).remove(&id);
        lock(&self.runtimes).remove(&id);
        self.update_global(|g| g.imported.retain(|d| d != &entry.dir))?;
        if delete_files && entry.dir.starts_with(&self.paths.servers_dir) {
            std::fs::remove_dir_all(&entry.dir).at(&entry.dir)?;
        }
        self.notify();
        Ok(())
    }
}
