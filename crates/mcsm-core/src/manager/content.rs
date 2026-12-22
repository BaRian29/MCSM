//! Mods et plugins.

use crate::{tr, trf};
use std::path::{Path, PathBuf};

use super::{Manager, content_kind, is_hytale, lock, storage::ServerGuard};
use crate::error::{Error, IoContext, Result};
use crate::mod_updates::{self, ContentUpdate, UpdateReport};

/// Une recherche Modrinth reste valable une heure, tant que le dossier ne change pas.
const UPDATE_CACHE: std::time::Duration = std::time::Duration::from_hours(1);

/// Bilan d'une mise à jour groupée.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BatchUpdate {
    pub updated: Vec<String>,
    /// Fichier et motif : les autres mises à jour continuent.
    pub failed: Vec<(String, String)>,
}
use crate::model::{ContentItem, ContentKind, ServerId};
use crate::modrinth;
use crate::registry::Entry;

mod horizon_content;
mod rollback;
use rollback::{History, Snapshot};

struct ContentDir {
    id: ServerId,
    entry: Entry,
    kind: ContentKind,
    dir: PathBuf,
}

#[derive(Clone, Copy)]
enum ContentWrite {
    Edit,
    Job,
}

/// Attente maximale du registre des mods Horizon au démarrage d'un serveur.
const START_INDEX_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

impl Manager {
    // ---------------------------------------------------------------- mods / plugins

    fn content_dir(&self, key: &str) -> Result<ContentDir> {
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
        if !dir.symlink_metadata().at(&dir)?.is_dir() {
            return Err(Error::UnsafePath(kind.dir().to_owned()));
        }
        Ok(ContentDir {
            id,
            entry,
            kind,
            dir,
        })
    }

    // Garder les dépendances stables de la vérification à la publication.
    // Les autres serveurs restent disponibles, même pendant le téléchargement.
    fn with_content_write<T>(
        &self,
        key: &str,
        mode: ContentWrite,
        write: impl FnOnce(ContentDir) -> Result<T>,
    ) -> Result<T> {
        // Les envois d'une sélection multiple arrivent en parallèle. Attendre son
        // tour avant de résoudre le serveur, sans bloquer sur les tâches longues.
        let queue = matches!(mode, ContentWrite::Edit).then(|| lock(&self.content_edits));
        let folder = self.content_dir(key)?;
        let busy = ServerGuard::take(&self.content_writes, &folder.id)?;
        let result = write(folder)?;
        drop(busy);
        drop(queue);
        self.notify();
        Ok(result)
    }

    fn mod_history(&self, server: &Path) -> History {
        History::load(&self.paths.data_dir.join("mod-updates"), server)
    }

    pub(super) fn reconcile_mod_history(&self, entry: &Entry) -> Result<()> {
        if let Some(kind) = content_kind(entry) {
            self.mod_history(&entry.dir)
                .reconcile(&entry.dir.join(kind.dir()))?;
        }
        Ok(())
    }

    pub(super) fn remove_mod_history(&self, server: &Path) {
        self.mod_history(server).purge();
    }

    /// Mods ou plugins installés.
    ///
    /// # Errors
    /// Serveur inconnu ou sans support de contenu.
    pub fn content(&self, key: &str) -> Result<Vec<ContentItem>> {
        let ContentDir { dir, entry, .. } = self.content_dir(key)?;
        let previous = self.mod_history(&entry.dir);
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
                        can_rollback: previous.available(&file),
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
        self.with_content_write(
            key,
            ContentWrite::Edit,
            |ContentDir { dir, entry, .. }| {
                let (on, off) = Self::content_file(&dir, file)?;
                if enabled && is_horizon(&entry) {
                    horizon_content::refuse_revoked(&off)?;
                }
                let (from, to) = if enabled { (off, on) } else { (on, off) };
                if from.exists() {
                    if to.try_exists().at(&to)? {
                        return Err(Error::Invalid(trf!(
                            "« {file} » existe à la fois en version active et désactivée",
                            "“{file}” exists both enabled and disabled"
                        )));
                    }
                    std::fs::rename(&from, &to).at(&from)?;
                } else if !to.exists() {
                    return Err(Error::Invalid(trf!(
                        "« {file} » introuvable : recharge la liste",
                        "“{file}” not found: reload the list"
                    )));
                }
                if is_horizon(&entry) {
                    crate::horizon_mods::sync_list(&entry.dir)?;
                }
                Ok(())
            },
        )
    }

    /// Ajoute un fichier de mod / plugin fourni tel quel (ex. un `.zip` `CurseForge` pour Hytale).
    ///
    /// # Errors
    /// Nom de fichier invalide ou erreur d'écriture.
    pub fn add_content_file(&self, key: &str, file: &str, bytes: &[u8]) -> Result<String> {
        self.with_content_write(
            key,
            ContentWrite::Edit,
            |ContentDir { dir, entry, .. }| {
                let (dest, disabled) = Self::content_file(&dir, file)?;
                if is_horizon(&entry) {
                    crate::horizon_mods::manifest(bytes)?;
                }
                crate::fsutil::write_atomic(&dest, bytes, 0o644)?;
                if is_horizon(&entry) {
                    crate::horizon_mods::sync_list(&entry.dir)?;
                }
                self.mod_history(&entry.dir).forget(file);
                if disabled.exists() {
                    std::fs::remove_file(&disabled).at(&disabled)?;
                }
                Ok(file.to_owned())
            },
        )
    }

    /// Supprime un mod / plugin.
    ///
    /// # Errors
    /// Fichier invalide ou erreur de suppression.
    pub fn remove_content(&self, key: &str, file: &str) -> Result<()> {
        self.with_content_write(
            key,
            ContentWrite::Edit,
            |ContentDir { dir, entry, .. }| {
                let paths: [PathBuf; 2] = Self::content_file(&dir, file)?.into();
                for path in paths.iter().filter(|p| p.exists()) {
                    std::fs::remove_file(path).at(path)?;
                }
                self.mod_history(&entry.dir).forget(file);
                Ok(())
            },
        )
    }

    /// Au démarrage d'un serveur Horizon : désactive les mods que le registre a retirés,
    /// d'après l'index déjà en mémoire (aucune attente réseau). Un message par mod.
    pub(super) fn disable_revoked_at_start(&self, id: &ServerId, entry: &Entry) -> Vec<String> {
        let dir = entry.dir.join(crate::horizon_mods::DIR);
        let has_mods = std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some());
        if !is_horizon(entry) || !has_mods {
            return Vec::new();
        }
        // Registre pas encore lu depuis le lancement de MCSM (onglet Mods jamais ouvert) : il
        // est lu maintenant, sans retarder le démarrage de plus de quelques secondes.
        let Some(index) = crate::horizon_mods::index_for_start(START_INDEX_WAIT) else {
            return vec![tr!(
                "⚠ registre des mods Horizon injoignable : les mods retirés du registre n'ont pas été vérifiés",
                "⚠ Horizon mod registry unreachable: mods taken down from the registry were not checked"
            )
            .to_owned()];
        };
        // Une installation ou une mise à jour tient le dossier : elle n'est pas interrompue
        // (le mod retiré sera désactivé au prochain démarrage ou à la prochaine recherche).
        let Ok(_busy) = ServerGuard::take(&self.content_writes, id) else {
            return Vec::new();
        };
        match horizon_content::disable_revoked(&dir, &index) {
            Ok(mut messages) => {
                if !messages.is_empty() {
                    // Horizon refuse d'ouvrir un monde qui contient des blocs d'un mod absent.
                    messages.push(tr!(
                        "ℹ Un mod retiré du registre ne peut pas être réactivé. Si Horizon refuse d'ouvrir le monde parce qu'il contient ses blocs : fais une sauvegarde, puis ajoute dans server.toml (onglet Fichiers) une section [missing_mods] avec allow = true ; le monde s'ouvrira sans ce mod et ses blocs seront perdus. Retire ensuite cette section.",
                        "ℹ A mod taken down from the registry can't be turned back on. If Horizon refuses to open the world because it holds that mod's blocks: make a backup, then add to server.toml (Files tab) a [missing_mods] section with allow = true; the world will open without the mod and its blocks will be lost. Remove that section afterwards."
                    ).to_owned());
                }
                messages
            }
            Err(e) => vec![trf!(
                "⚠ mods retirés du registre non vérifiés : {e}",
                "⚠ mods taken down from the registry not checked: {e}"
            )],
        }
    }

    /// Recherche sur Modrinth des mods/plugins compatibles avec ce serveur.
    ///
    /// # Errors
    /// Serveur inconnu ou erreur réseau.
    pub fn search_content(&self, key: &str, query: &str) -> Result<Vec<modrinth::Hit>> {
        let ContentDir { entry, kind, .. } = self.content_dir(key)?;
        if is_horizon(&entry) {
            return Ok(crate::horizon_mods::index()?.search(query));
        }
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
        self.install_content_with(key, |entry, dir| {
            if is_horizon(entry) {
                return horizon_content::install(entry, dir, project, step);
            }
            let loaders = entry.config.flavor.kind().modrinth_loaders();
            modrinth::install(dir, project, loaders, &entry.config.mc_version, step)
        })
    }

    fn install_content_with(
        &self,
        key: &str,
        install: impl FnOnce(&Entry, &Path) -> Result<Vec<String>>,
    ) -> Result<Vec<String>> {
        self.with_content_write(
            key,
            ContentWrite::Job,
            |ContentDir { entry, dir, .. }| {
                no_modrinth_for_hytale(&entry)?;
                install(&entry, &dir)
            },
        )
    }

    /// Recherche en une seule requête les versions stables compatibles avec ce serveur.
    ///
    /// # Errors
    /// Serveur incompatible, lecture ou requête impossible.
    pub fn content_updates(&self, key: &str, refresh: bool) -> Result<UpdateReport> {
        let ContentDir { id, entry, dir, .. } = self.content_dir(key)?;
        if is_horizon(&entry) {
            // L'index du registre est déjà gardé une heure en mémoire.
            let index = crate::horizon_mods::index()?;
            // Désactiver un mod retiré écrit dans le dossier : seulement s'il est libre (une
            // installation ou une mise à jour peut le tenir), jamais pendant leur travail.
            if let Ok(_busy) = ServerGuard::take(&self.content_writes, &id) {
                horizon_content::disable_revoked(&dir, &index)?;
            }
            return horizon_content::report(&dir, &index);
        }
        no_modrinth_for_hytale(&entry)?;
        let listing = format!(
            "{}:{}:{}",
            crate::mod_updates::listing_key(&dir)?,
            entry.config.mc_version,
            entry.config.flavor.kind()
        );
        if !refresh
            && let Some((key, at, report)) = lock(&self.update_cache).get(&id)
            && *key == listing
            && at.elapsed() < UPDATE_CACHE
        {
            return Ok(report.clone());
        }
        let report = crate::mod_updates::check(
            &dir,
            entry.config.flavor.kind().modrinth_loaders(),
            &entry.config.mc_version,
        )?;
        lock(&self.update_cache).insert(id, (listing, std::time::Instant::now(), report.clone()));
        Ok(report)
    }

    /// Remplace un mod ou plugin et conserve la version précédente.
    ///
    /// # Errors
    /// Mise à jour périmée ou incompatible, échec de vérification ou d'écriture.
    pub fn update_content(
        &self,
        key: &str,
        update: &ContentUpdate,
        backup: bool,
        step: &dyn Fn(&str),
    ) -> Result<()> {
        if backup {
            self.backup_before_update(key, step)?;
        }
        self.update_one(key, update, step)
    }

    /// Sauvegarde complète avant une mise à jour : un mod peut migrer sa configuration ou
    /// le monde au démarrage suivant. Échec : rien n'est mis à jour.
    fn backup_before_update(&self, key: &str, step: &dyn Fn(&str)) -> Result<()> {
        step(tr!(
            "Sauvegarde avant mise à jour",
            "Backing up before updating"
        ));
        self.backup(key, step).map(drop).map_err(|e| {
            Error::Invalid(trf!(
                "sauvegarde impossible, rien n'a été mis à jour : {e}",
                "backup failed, nothing was updated: {e}"
            ))
        })
    }

    /// Met à jour plusieurs mods après une seule sauvegarde. Un échec n'arrête pas les autres :
    /// chaque mod remplacé garde sa version précédente.
    ///
    /// # Errors
    /// Sauvegarde préalable impossible.
    pub fn update_all_content(
        &self,
        key: &str,
        updates: &[ContentUpdate],
        backup: bool,
        step: &dyn Fn(&str),
    ) -> Result<BatchUpdate> {
        if backup {
            self.backup_before_update(key, step)?;
        }
        Ok(Self::update_each(updates, step, |update| {
            self.update_one(key, update, step)
        }))
    }

    fn update_each(
        updates: &[ContentUpdate],
        step: &dyn Fn(&str),
        mut one: impl FnMut(&ContentUpdate) -> Result<()>,
    ) -> BatchUpdate {
        let mut report = BatchUpdate::default();
        for (i, update) in updates.iter().enumerate() {
            step(&trf!(
                "{}/{} : {}",
                "{}/{}: {}",
                i.saturating_add(1),
                updates.len(),
                update.file
            ));
            match one(update) {
                Ok(()) => report.updated.push(update.file.clone()),
                Err(e) => report.failed.push((update.file.clone(), e.to_string())),
            }
        }
        report
    }

    fn update_one(&self, key: &str, update: &ContentUpdate, step: &dyn Fn(&str)) -> Result<()> {
        self.update_content_with(key, update, |entry, dir, dest| {
            if is_horizon(entry) {
                return horizon_content::download_update(dir, update, dest, step);
            }
            crate::mod_updates::download(
                dir,
                update,
                entry.config.flavor.kind().modrinth_loaders(),
                &entry.config.mc_version,
                dest,
                step,
            )
        })
    }

    fn update_content_with(
        &self,
        key: &str,
        update: &ContentUpdate,
        download: impl FnOnce(&Entry, &Path, &Path) -> Result<(String, Vec<String>)>,
    ) -> Result<()> {
        self.with_content_write(key, ContentWrite::Job, |folder| {
            no_modrinth_for_hytale(&folder.entry)?;
            let selected = Snapshot::open(&folder.dir, &update.file)?;
            // À côté du mod pour que le remplacement final reste un renommage atomique.
            let staging = tempfile::Builder::new()
                .suffix(".mcsm-tmp")
                .tempdir_in(&folder.dir)
                .at(&folder.dir)?;
            let dest = staging.path().join("download");
            let history = self.mod_history(&folder.entry.dir);
            let saved = history.save(&selected.path, &update.current_sha512)?;
            let (next, added) = download(&folder.entry, &folder.dir, &dest)?;
            let result = self.commit_content(&folder, &selected, || {
                history.publish(
                    &update.file,
                    &update.current_sha512,
                    &next,
                    saved,
                    &dest,
                    &selected.path,
                )
            });
            if result.is_err() {
                // Mod non remplacé : ses nouvelles dépendances n'ont rien à faire là.
                for name in &added {
                    crate::fsutil::remove_leftover(&folder.dir.join(name));
                }
            }
            result
        })
    }

    /// Rétablit le fichier précédant la dernière mise à jour.
    ///
    /// # Errors
    /// Fichier modifié, copie introuvable ou erreur d'écriture.
    pub fn rollback_content(&self, key: &str, file: &str) -> Result<()> {
        self.with_content_write(key, ContentWrite::Job, |folder| {
            no_modrinth_for_hytale(&folder.entry)?;
            let selected = Snapshot::open(&folder.dir, file)?;
            let history = self.mod_history(&folder.entry.dir);
            let saved = history.recover(file, &selected.path, &folder.dir)?;
            self.commit_content(&folder, &selected, || {
                saved
                    .persist(&selected.path)
                    .map_err(|e| e.error)
                    .at(&selected.path)?;
                history.forget(file);
                Ok(())
            })
        })
    }

    fn commit_content(
        &self,
        folder: &ContentDir,
        selected: &Snapshot,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let now = self.content_dir(&folder.id.0)?;
        if now.dir != folder.dir
            || now.entry.config.flavor != folder.entry.config.flavor
            || now.entry.config.mc_version != folder.entry.config.mc_version
        {
            return Err(mod_updates::stale());
        }
        selected.verify()?;
        commit()
    }
}

/// Fichier de mod / plugin reconnu (`.jar`, `.zip` pour Hytale, `.hmod` pour Horizon).
pub(super) fn is_content_file(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|x| {
        x.eq_ignore_ascii_case("jar")
            || x.eq_ignore_ascii_case("zip")
            || x.eq_ignore_ascii_case("hmod")
    })
}

const fn is_horizon(entry: &Entry) -> bool {
    matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::storage::tests::{fake_java, wait_for};
    use crate::manager::tests::test_server;
    use crate::model::RunState;
    use sha2::{Digest as _, Sha512};
    use std::time::Duration;

    fn fake_update(manager: &Manager, old: &[u8], new: &[u8]) -> Result<()> {
        fake_update_on(manager, "test", old, new)
    }

    fn fake_update_on(manager: &Manager, key: &str, old: &[u8], new: &[u8]) -> Result<()> {
        let update = ContentUpdate {
            file: "example.jar".into(),
            current_sha512: crate::http::to_hex(&Sha512::digest(old)),
            version: "2.0".into(),
            version_id: "new".into(),
        };
        manager.update_content_with(key, &update, |_, _, tmp| {
            std::fs::write(tmp, new).at(tmp)?;
            Ok((crate::http::to_hex(&Sha512::digest(new)), Vec::new()))
        })
    }

    #[test]
    fn batch_update_continues_after_a_failure() {
        let offer = |file: &str| ContentUpdate {
            file: file.into(),
            version: "2".into(),
            version_id: "v".into(),
            current_sha512: "h".into(),
        };
        let all = [offer("a.jar"), offer("b.jar"), offer("c.jar")];
        let report = Manager::update_each(&all, &|_| {}, |u| {
            if u.file == "b.jar" {
                Err(Error::Invalid("réseau".into()))
            } else {
                Ok(())
            }
        });
        assert_eq!(report.updated, ["a.jar", "c.jar"]);
        assert_eq!(report.failed, [("b.jar".to_owned(), "réseau".to_owned())]);
    }

    #[test]
    fn recent_update_check_is_served_from_cache_until_the_folder_changes() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        // Serveur Fabric avec un dossier mods/.
        lock(&m.registry)
            .get_mut(&ServerId::from("test"))
            .unwrap()
            .config
            .flavor = crate::model::Flavor::Fabric {
            loader: "0.16.0".into(),
        };
        lock(&m.registry)
            .get_mut(&ServerId::from("test"))
            .unwrap()
            .config
            .mc_version = "1.21".into();
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods/a.jar"), b"a").unwrap();
        let entry = m.entry("test").unwrap().1;
        let key = format!(
            "{}:1.21:{}",
            mod_updates::listing_key(&dir.join("mods")).unwrap(),
            entry.config.flavor.kind()
        );
        let cached = UpdateReport {
            unknown: vec!["a.jar".into()],
            checked_at: 42,
            ..UpdateReport::default()
        };
        lock(&m.update_cache).insert(
            ServerId::from("test"),
            (key, std::time::Instant::now(), cached.clone()),
        );
        // Sans réseau : la réponse vient forcément du cache.
        assert_eq!(m.content_updates("test", false).unwrap(), cached);
    }

    #[test]
    fn concurrent_files_from_one_selection_are_all_installed() {
        let (_root, manager, server) = test_server();
        std::fs::create_dir(server.join("mods")).unwrap();
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for i in 0..8 {
                let (manager, start) = (&manager, &start);
                scope.spawn(move || {
                    let file = format!("mod-{i}.jar");
                    start.wait();
                    manager.add_content_file("test", &file, b"mod").unwrap();
                });
            }
        });
        assert_eq!(manager.content("test").unwrap().len(), 8);
    }

    #[test]
    fn update_keeps_required_mod_enabled_through_publication() {
        let (_root, manager, server) = test_server();
        std::fs::create_dir(server.join("mods")).unwrap();
        manager
            .add_content_file("test", "example.jar", b"one")
            .unwrap();
        manager
            .add_content_file("test", "required.jar", b"api")
            .unwrap();
        let update = ContentUpdate {
            file: "example.jar".into(),
            current_sha512: crate::http::to_hex(&Sha512::digest(b"one")),
            version: "2.0".into(),
            version_id: "new".into(),
        };
        manager
            .update_content_with("test", &update, |_, dir, tmp| {
                // Le téléchargement démarre après la validation des dépendances.
                assert!(dir.join("required.jar").is_file());
                manager.write_file("test", "mods/notes.txt", "notes")?;
                assert!(manager.delete_file("test", "mods/required.jar").is_err());
                assert!(
                    manager
                        .write_file("test", "./mods/required.jar", "other")
                        .is_err()
                );
                assert!(
                    manager
                        .edit_file("test", "mods/required.jar", "api", "other")
                        .is_err()
                );
                assert!(
                    manager
                        .set_content_enabled("test", "required.jar", false)
                        .is_err()
                );
                assert!(manager.remove_content("test", "required.jar").is_err());
                assert!(
                    manager
                        .add_content_file("test", "required.jar", b"other")
                        .is_err()
                );
                std::fs::write(tmp, b"two").at(tmp)?;
                Ok((crate::http::to_hex(&Sha512::digest(b"two")), Vec::new()))
            })
            .unwrap();
        assert_eq!(
            std::fs::read(server.join("mods/example.jar")).unwrap(),
            b"two"
        );
        assert_eq!(
            std::fs::read(server.join("mods/required.jar")).unwrap(),
            b"api"
        );
        manager
            .set_content_enabled("test", "required.jar", false)
            .unwrap();
    }

    #[test]
    fn full_restore_only_offers_rollback_for_matching_versions() {
        let (_root, manager, server) = test_server();
        std::fs::create_dir(server.join("mods")).unwrap();
        manager
            .add_content_file("test", "example.jar", b"one")
            .unwrap();
        let backup = manager.backup("test", &|_| {}).unwrap();
        let name = backup.file_name().unwrap().to_str().unwrap();
        fake_update(&manager, b"one", b"two").unwrap();
        assert!(manager.content("test").unwrap()[0].can_rollback);
        let undo = manager
            .restore_backup("test", name, crate::model::RestoreScope::All, &|_| {})
            .unwrap();
        assert_eq!(
            std::fs::read(server.join("mods/example.jar")).unwrap(),
            b"one"
        );
        assert!(!manager.content("test").unwrap()[0].can_rollback);
        let name = undo.file_name().unwrap().to_str().unwrap();
        manager
            .restore_backup("test", name, crate::model::RestoreScope::All, &|_| {})
            .unwrap();
        assert!(manager.content("test").unwrap()[0].can_rollback);
        manager.rollback_content("test", "example.jar").unwrap();
        assert_eq!(
            std::fs::read(server.join("mods/example.jar")).unwrap(),
            b"one"
        );
    }

    #[test]
    fn disabled_mod_can_be_updated_twice_then_rolled_back_offline() {
        let (_root, manager, server) = test_server();
        let dir = server.join("mods");
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("example.jar.disabled");
        std::fs::write(&path, b"one").unwrap();
        fake_update(&manager, b"one", b"two").unwrap();
        fake_update(&manager, b"two", b"three").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"three");
        assert!(!dir.join("example.jar").exists());
        let listed = manager.content("test").unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].can_rollback);
        assert!(!listed[0].enabled);
        manager
            .set_content_enabled("test", "example.jar", true)
            .unwrap();
        manager.rollback_content("test", "example.jar").unwrap();
        assert_eq!(std::fs::read(dir.join("example.jar")).unwrap(), b"two");
        assert!(!manager.content("test").unwrap()[0].can_rollback);
        assert!(manager.rollback_content("test", "example.jar").is_err());
    }

    #[test]
    fn a_reused_server_id_cannot_restore_another_servers_mod() {
        let (root, manager, server) = test_server();
        let mods = server.join("mods");
        std::fs::create_dir(&mods).unwrap();
        std::fs::write(mods.join("example.jar"), b"one").unwrap();
        fake_update(&manager, b"one", b"two").unwrap();
        manager.delete("test", false).unwrap();
        let other = root.path().join("imported/test");
        std::fs::create_dir_all(other.join("mods")).unwrap();
        std::fs::write(other.join("server.jar"), []).unwrap();
        std::fs::write(other.join("mods/example.jar"), b"two").unwrap();
        let second = manager.import_existing(&other, None).unwrap();
        assert_eq!(second.id.0, "test");
        assert!(!manager.content("test").unwrap()[0].can_rollback);
        assert!(manager.rollback_content("test", "example.jar").is_err());
        assert_eq!(
            std::fs::read(other.join("mods/example.jar")).unwrap(),
            b"two"
        );
    }

    #[test]
    fn rollback_survives_the_removal_of_a_same_named_server() {
        let (root, manager, _server) = test_server();
        let other = root.path().join("imported/test");
        std::fs::create_dir_all(other.join("mods")).unwrap();
        std::fs::write(other.join("server.jar"), []).unwrap();
        std::fs::write(other.join("mods/example.jar"), b"one").unwrap();
        let second = manager.import_existing(&other, None).unwrap();
        assert_ne!(second.id.0, "test");
        fake_update_on(&manager, &second.id.0, b"one", b"two").unwrap();
        manager.delete("test", true).unwrap();
        let manager = Manager::load(manager.paths.clone()).unwrap();
        // L'identifiant est noté : il ne passe plus à « test » après la suppression.
        assert_eq!(manager.entry(&second.id.0).unwrap().0, second.id);
        assert!(manager.content(&second.id.0).unwrap()[0].can_rollback);
        manager
            .rollback_content(&second.id.0, "example.jar")
            .unwrap();
        assert_eq!(
            std::fs::read(other.join("mods/example.jar")).unwrap(),
            b"one"
        );
    }

    #[test]
    fn deleting_server_files_cleans_only_mcsm_mod_copies() {
        let (_root, manager, server) = test_server();
        let mods = server.join("mods");
        std::fs::create_dir(&mods).unwrap();
        std::fs::write(mods.join("example.jar"), b"one").unwrap();
        fake_update(&manager, b"one", b"two").unwrap();
        let root = manager.paths.data_dir.join("mod-updates");
        let dir = root.read_dir().unwrap().next().unwrap().unwrap().path();
        let note = dir.join("personal-note.txt");
        std::fs::write(&note, "mine").unwrap();
        manager.delete("test", true).unwrap();
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "mine");
        assert_eq!(dir.read_dir().unwrap().count(), 1);
    }

    #[test]
    fn dependencies_added_for_an_update_are_removed_if_the_mod_is_not_replaced() {
        let (_root, manager, server) = test_server();
        let mods = server.join("mods");
        std::fs::create_dir(&mods).unwrap();
        let jar = mods.join("example.jar");
        std::fs::write(&jar, b"one").unwrap();
        let update = ContentUpdate {
            file: "example.jar".into(),
            current_sha512: crate::http::to_hex(&Sha512::digest(b"one")),
            version: "2.0".into(),
            version_id: "new".into(),
        };
        let result = manager.update_content_with("test", &update, |_, dir, tmp| {
            std::fs::write(tmp, b"two").at(tmp)?;
            std::fs::write(dir.join("library-1.jar"), b"lib").at(dir)?;
            // Le mod change sous nos pieds entre le téléchargement et le remplacement.
            std::fs::write(dir.join("example.jar"), b"manual").at(dir)?;
            Ok((
                crate::http::to_hex(&Sha512::digest(b"two")),
                vec!["library-1.jar".into()],
            ))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&jar).unwrap(), b"manual");
        assert!(!mods.join("library-1.jar").exists());
    }

    #[test]
    fn interrupted_update_keeps_the_jar_and_its_previous_version() {
        let (_root, manager, server) = test_server();
        let mods = server.join("mods");
        std::fs::create_dir(&mods).unwrap();
        let jar = mods.join("example.jar");
        std::fs::write(&jar, b"one").unwrap();
        fake_update(&manager, b"one", b"two").unwrap();
        let update = ContentUpdate {
            file: "example.jar".into(),
            current_sha512: crate::http::to_hex(&Sha512::digest(b"two")),
            version: "3.0".into(),
            version_id: "newer".into(),
        };
        let result = manager.update_content_with("test", &update, |_, _, tmp| {
            std::fs::write(tmp, b"partial").at(tmp)?;
            Err(Error::Checksum("test".into()))
        });
        assert!(matches!(result, Err(Error::Checksum(_))));
        assert_eq!(std::fs::read(&jar).unwrap(), b"two");
        assert_eq!(mods.read_dir().unwrap().count(), 1);
        std::fs::write(&jar, b"manual").unwrap();
        assert!(manager.rollback_content("test", "example.jar").is_err());
        assert_eq!(std::fs::read(&jar).unwrap(), b"manual");
        std::fs::write(&jar, b"two").unwrap();
        manager.rollback_content("test", "example.jar").unwrap();
        assert_eq!(std::fs::read(&jar).unwrap(), b"one");
    }

    #[test]
    fn content_never_writes_through_a_linked_mods_folder() {
        let (root, manager, server) = test_server();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, server.join("mods")).unwrap();
        let result = manager.add_content_file("test", "example.jar", b"mod");
        assert!(matches!(result, Err(Error::UnsafePath(_))), "{result:?}");
        assert!(!outside.join("example.jar").exists());
    }

    #[test]
    fn enabling_a_duplicate_does_not_replace_an_installed_mod() {
        let (_root, manager, server) = test_server();
        let dir = server.join("mods");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("example.jar"), b"enabled").unwrap();
        std::fs::write(dir.join("example.jar.disabled"), b"disabled").unwrap();
        assert!(
            manager
                .set_content_enabled("test", "example.jar", true)
                .is_err()
        );
        assert_eq!(std::fs::read(dir.join("example.jar")).unwrap(), b"enabled");
        assert_eq!(
            std::fs::read(dir.join("example.jar.disabled")).unwrap(),
            b"disabled"
        );
    }

    #[test]
    fn restart_during_mod_installation_brings_the_server_back_online() {
        let (_root, m, dir) = test_server();
        std::fs::create_dir(dir.join("mods")).unwrap();
        fake_java(&m, &dir);
        m.start("test").unwrap();
        let ready = || m.wait_ready("test", Duration::from_secs(10)).unwrap();
        assert_eq!(ready(), RunState::Running);
        m.install_content_with("test", |_, _| {
            m.restart("test")?;
            assert_eq!(ready(), RunState::Running);
            Ok(Vec::new())
        })
        .unwrap();
        m.stop("test").unwrap();
        assert!(m.wait_stopped(&ServerId::from("test"), Duration::from_secs(10)));
    }

    #[test]
    fn stop_during_mod_installation_still_saves_the_world() {
        let (_root, m, dir) = test_server();
        std::fs::create_dir(dir.join("mods")).unwrap();
        fake_java(&m, &dir);
        m.set_backup_policy("test", None, Some(true)).unwrap();
        m.start("test").unwrap();
        assert_eq!(
            m.wait_ready("test", Duration::from_secs(10)).unwrap(),
            RunState::Running
        );
        m.install_content_with("test", |_, _| {
            m.stop("test")?;
            assert!(wait_for(|| m.jobs().iter().any(|job| !matches!(
                job.status,
                crate::manager::JobStatus::Running { .. }
            ))));
            assert_eq!(m.backups("test").unwrap().len(), 1);
            Ok(Vec::new())
        })
        .unwrap();
    }

    #[test]
    fn export_cannot_split_a_mod_installation_from_its_dependencies() {
        let (root, m, dir) = test_server();
        std::fs::create_dir(dir.join("mods")).unwrap();
        let path = root.path().join("export.zip");
        m.install_content_with("test", |_, dir| {
            std::fs::write(dir.join("mod.jar"), "mod").unwrap();
            assert!(m.export_server("test", &path, &|_| {}).is_err());
            assert!(!path.exists());
            std::fs::write(dir.join("api.jar"), "api").unwrap();
            Ok(vec!["mod.jar".into(), "api.jar".into()])
        })
        .unwrap();
        m.export_server("test", &path, &|_| {}).unwrap();
    }

    #[test]
    fn switching_a_mod_that_is_gone_says_so() {
        let (_root, manager, dir) = test_server();
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        let error = manager
            .set_content_enabled("test", "parti.jar", false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("parti.jar"), "{error}");
    }
}
