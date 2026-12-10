//! Mods et plugins.

use crate::{tr, trf};
use std::path::{Path, PathBuf};

use super::{Manager, content_kind, is_hytale};
use crate::error::{Error, IoContext, Result};
use crate::model::{ContentItem, ContentKind};
use crate::modrinth;
use crate::registry::Entry;

impl Manager {
    // ---------------------------------------------------------------- mods / plugins

    pub(super) fn content_dir(&self, key: &str) -> Result<(Entry, ContentKind, PathBuf)> {
        let (id, entry) = self.entry(key)?;
        self.ensure_not_restoring(&id)?;
        let kind = content_kind(&entry).ok_or_else(|| {
            Error::Invalid(trf!(
                "« {} » est un serveur {} : pas de mods ni de plugins",
                "“{}” is a {} server: no mods or plugins",
                entry.config.name,
                entry.config.flavor.kind()
            ))
        })?;
        let dir = entry.dir.join(kind.dir());
        std::fs::create_dir_all(&dir).at(&dir)?;
        Ok((entry, kind, dir))
    }

    /// Mods ou plugins installés.
    ///
    /// # Errors
    /// Serveur inconnu ou sans support de contenu.
    pub fn content(&self, key: &str) -> Result<Vec<ContentItem>> {
        let (_, _, dir) = self.content_dir(key)?;
        let mut items: Vec<ContentItem> = std::fs::read_dir(&dir)
            .at(&dir)?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let size = e.metadata().map_or(0, |m| m.len());
                name.strip_suffix(".disabled")
                    .filter(|base| is_content_file(base))
                    .map(|base| (base.to_owned(), false))
                    .or_else(|| is_content_file(&name).then(|| (name.clone(), true)))
                    .map(|(file, enabled)| ContentItem {
                        file,
                        enabled,
                        size_bytes: size,
                    })
            })
            .collect();
        items.sort_by_key(|i| i.file.to_ascii_lowercase());
        Ok(items)
    }

    pub(super) fn content_file(dir: &Path, file: &str) -> Result<(PathBuf, PathBuf)> {
        // Nom caché (`.x.jar`) refusé comme pour Modrinth : un mod doit rester visible.
        if file.contains(['/', '\\']) || file.starts_with('.') || !is_content_file(file) {
            return Err(Error::UnsafePath(file.to_owned()));
        }
        Ok((dir.join(file), dir.join(format!("{file}.disabled"))))
    }

    /// Active / désactive un mod (renommage `.jar.disabled`).
    ///
    /// # Errors
    /// Fichier invalide ou introuvable.
    pub fn set_content_enabled(&self, key: &str, file: &str, enabled: bool) -> Result<()> {
        let (_, _, dir) = self.content_dir(key)?;
        let (on, off) = Self::content_file(&dir, file)?;
        let (from, to) = if enabled { (off, on) } else { (on, off) };
        if from.exists() {
            std::fs::rename(&from, &to).at(&from)?;
        }
        self.notify();
        Ok(())
    }

    /// Ajoute un fichier de mod / plugin fourni tel quel (ex. un `.zip` `CurseForge` pour Hytale).
    ///
    /// # Errors
    /// Nom de fichier invalide ou erreur d'écriture.
    pub fn add_content_file(&self, key: &str, file: &str, bytes: &[u8]) -> Result<String> {
        let (_, _, dir) = self.content_dir(key)?;
        let (dest, disabled) = Self::content_file(&dir, file)?;
        crate::fsutil::write_atomic(&dest, bytes, 0o644)?;
        if disabled.exists() {
            std::fs::remove_file(&disabled).at(&disabled)?;
        }
        self.notify();
        Ok(file.to_owned())
    }

    /// Supprime un mod / plugin.
    ///
    /// # Errors
    /// Fichier invalide ou erreur de suppression.
    pub fn remove_content(&self, key: &str, file: &str) -> Result<()> {
        let (_, _, dir) = self.content_dir(key)?;
        let paths: [PathBuf; 2] = Self::content_file(&dir, file)?.into();
        for path in paths.iter().filter(|p| p.exists()) {
            std::fs::remove_file(path).at(path)?;
        }
        self.notify();
        Ok(())
    }

    /// Recherche sur Modrinth des mods/plugins compatibles avec ce serveur.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur réseau.
    pub fn search_content(&self, key: &str, query: &str) -> Result<Vec<modrinth::Hit>> {
        let (entry, kind, _) = self.content_dir(key)?;
        no_modrinth_for_hytale(&entry)?;
        let flavor = entry.config.flavor.kind();
        let mc = (entry.config.mc_version != "?").then_some(entry.config.mc_version.as_str());
        modrinth::search(
            query,
            kind.modrinth_type(),
            flavor.modrinth_loaders(),
            mc,
            20,
        )
    }

    /// Installe un projet Modrinth (et ses dépendances obligatoires).
    ///
    /// # Errors
    /// Projet incompatible, erreur réseau.
    pub fn install_content(
        &self,
        key: &str,
        project: &str,
        step: &dyn Fn(&str),
    ) -> Result<Vec<String>> {
        let (entry, _, dir) = self.content_dir(key)?;
        no_modrinth_for_hytale(&entry)?;
        let loaders = entry.config.flavor.kind().modrinth_loaders();
        let installed = modrinth::install(&dir, project, loaders, &entry.config.mc_version, step)?;
        self.notify();
        Ok(installed)
    }
}

/// Fichier de mod / plugin reconnu (`.jar`, ou `.zip` pour Hytale).
fn is_content_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("jar") || x.eq_ignore_ascii_case("zip"))
}

fn no_modrinth_for_hytale(entry: &Entry) -> Result<()> {
    if is_hytale(entry) {
        Err(Error::Invalid(
            tr!("Modrinth ne distribue pas de mods Hytale : ajoute les .zip/.jar (ex. CurseForge) avec add_content_file ou dans mods/", "Modrinth does not distribute Hytale mods: add the .zip/.jar (e.g. CurseForge) with add_content_file or in mods/").into(),
        ))
    } else {
        Ok(())
    }
}
