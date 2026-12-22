//! Mondes d'un serveur Minecraft Java : lister, créer, changer, supprimer, importer (zip, dossier
//! solo ou envoi par morceaux) et exporter au format solo.
//!
//! Le monde actif est celui de `level-name`. Changer ou créer un monde demande le serveur
//! arrêté et garde l'ancien à côté ; supprimer fait d'abord une sauvegarde complète.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Manager, config, is_hytale, lock};
use crate::archive;
use crate::backup::unless_vanished;
use crate::error::{Error, IoContext, Result};
use crate::model::{Flavor, ServerId};
use crate::nbt;
use crate::registry::Entry;
use crate::transfer::Manifest;
use crate::{tr, trf};

/// Dossiers propres aux dimensions séparées de Paper / Spigot.
const COMPANIONS: [(&str, &str); 2] = [("_nether", "DIM-1"), ("_the_end", "DIM1")];
/// Longueur maximale d'un nom de monde.
const NAME_MAX: usize = 64;
/// Fichiers au plus dans un monde importé.
const IMPORT_FILES_MAX: usize = 2_000_000;

/// Un monde du serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldInfo {
    /// Nom du dossier.
    pub name: String,
    /// Monde de `level-name`, chargé au démarrage.
    pub active: bool,
    /// Taille, dimensions séparées comprises.
    pub size_bytes: u64,
    /// Version de Minecraft qui l'a enregistré en dernier.
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub seed: Option<i64>,
    /// Dernier enregistrement (secondes Unix).
    #[serde(default)]
    pub modified: Option<i64>,
}

/// Type de génération d'un nouveau monde.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LevelType {
    #[default]
    Normal,
    Flat,
    Amplified,
    LargeBiomes,
}

impl LevelType {
    pub const ALL: [Self; 4] = [Self::Normal, Self::Flat, Self::Amplified, Self::LargeBiomes];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => tr!("Normal", "Normal"),
            Self::Flat => tr!("Plat", "Flat"),
            Self::Amplified => tr!("Amplifié", "Amplified"),
            Self::LargeBiomes => tr!("Grands biomes", "Large biomes"),
        }
    }

    /// Valeur de `level-type` : `minecraft:flat` depuis 1.19, `flat` avant.
    fn property(self, mc_version: &str) -> &'static str {
        let modern = version_parts(mc_version).is_none_or(|v| v.as_slice() >= [1, 19].as_slice());
        match (self, modern) {
            (Self::Normal, true) => "minecraft:normal",
            (Self::Flat, true) => "minecraft:flat",
            (Self::Amplified, true) => "minecraft:amplified",
            (Self::LargeBiomes, true) => "minecraft:large_biomes",
            (Self::Normal, false) => "default",
            (Self::Flat, false) => "flat",
            (Self::Amplified, false) => "amplified",
            (Self::LargeBiomes, false) => "largeBiomes",
        }
    }
}

/// Réglages d'un nouveau monde.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWorld {
    pub name: String,
    /// Vide : graine au hasard.
    #[serde(default)]
    pub seed: Option<String>,
    #[serde(default)]
    pub level_type: Option<LevelType>,
    /// Villages, temples… (par défaut : oui).
    #[serde(default)]
    pub structures: Option<bool>,
}

/// `1.21.1` → `[1, 21, 1]` ; `None` pour un instantané (`24w14a`) ou un nom inconnu.
fn version_parts(version: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = version.trim().split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty())
}

/// Le monde a-t-il été enregistré par une version plus récente que celle du serveur ?
/// Inconnu (instantané, version absente) : non, faute de pouvoir comparer.
fn newer_than(world: Option<&str>, server: &str) -> bool {
    match (world.and_then(version_parts), version_parts(server)) {
        (Some(w), Some(s)) => w > s,
        _ => false,
    }
}

/// Nom de dossier valide pour un monde.
///
/// # Errors
/// Nom vide, trop long, avec un séparateur, ou réservé.
pub fn checked_name(name: &str) -> Result<String> {
    let name = name.trim();
    let valid = !name.is_empty()
        && name.chars().count() <= NAME_MAX
        && !name.starts_with('.')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        && crate::fsutil::is_contained(Path::new(name));
    if valid && reserved(name) {
        return Err(Error::Invalid(trf!(
            "« {name} » est un dossier que les sauvegardes ou les copies ignorent : choisis un autre nom",
            "“{name}” is a folder that backups or copies skip: pick another name"
        )));
    }
    if valid {
        Ok(name.to_owned())
    } else {
        Err(Error::Invalid(trf!(
            "nom de monde invalide : 1 à {NAME_MAX} caractères, sans / ni \\ ni point au début",
            "invalid world name: 1 to {NAME_MAX} characters, no / or \\ or leading dot"
        )))
    }
}

/// Nom que les sauvegardes ou les copies ignorent (`logs`, `cache`, `libraries`…) : un monde
/// rangé là ne serait jamais sauvegardé ni copié.
fn reserved(name: &str) -> bool {
    !crate::backup::always_kept(Path::new(name))
}

/// Nom tiré d'un titre libre (nom du monde solo, nom du fichier) : caractères interdits remplacés.
fn name_from(title: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':') {
                '_'
            } else {
                c
            }
        })
        .take(NAME_MAX)
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim().to_owned();
    if clean.is_empty() {
        tr!("monde importé", "imported world").to_owned()
    } else {
        clean
    }
}

fn level_info(world: &Path) -> nbt::LevelInfo {
    let mut info = nbt::read_gzip(&world.join("level.dat"))
        .map(|tag| nbt::level_info(&tag))
        .unwrap_or_default();
    // Depuis Minecraft 26.1, la graine est dans un fichier à part.
    if info.seed.is_none() {
        info.seed = nbt::read_gzip(&world.join("data/minecraft/world_gen_settings.dat"))
            .ok()
            .and_then(|tag| nbt::world_gen_seed(&tag));
    }
    info
}

fn is_world(dir: &Path) -> bool {
    dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        && dir
            .join("level.dat")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
}

/// Dossier de dimension séparée d'un monde Paper (`world_nether` à côté de `world`).
fn is_companion(server: &Path, name: &str) -> bool {
    COMPANIONS.iter().any(|(suffix, _)| {
        name.strip_suffix(suffix)
            .is_some_and(|base| !base.is_empty() && is_world(&server.join(base)))
    })
}

/// Monde à part entière du serveur : jamais la dimension Paper d'un autre monde, qu'on ne
/// peut ni charger seule, ni supprimer sans abîmer son monde.
fn own_world(server: &Path, name: &str) -> bool {
    is_world(&server.join(name)) && !is_companion(server, name)
}

/// Nom inutilisable pour un nouveau monde : déjà pris, ou celui de la dimension Paper d'un
/// monde présent (`world_nether` à côté de `world`), qui serait pris pour elle.
fn taken(server: &Path, name: &str) -> bool {
    occupied(server, name) || is_companion(server, name)
}

/// `nom`, puis `nom (2)`, `nom (3)`… raccourci pour ne jamais dépasser [`NAME_MAX`].
fn numbered(name: &str, n: usize) -> String {
    if n == 1 {
        return name.to_owned();
    }
    let suffix = format!(" ({n})");
    let base: String = name
        .chars()
        .take(NAME_MAX.saturating_sub(suffix.len()))
        .collect();
    format!("{}{suffix}", base.trim_end())
}

fn occupied(server: &Path, name: &str) -> bool {
    std::iter::once(String::new())
        .chain(COMPANIONS.iter().map(|(suffix, _)| (*suffix).to_owned()))
        .any(|suffix| {
            server
                .join(format!("{name}{suffix}"))
                .symlink_metadata()
                .is_ok()
        })
}

/// Recopie un monde solo. Un lien symbolique fait échouer la copie (monde rangé ailleurs).
fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir(dest).at(dest)?;
    for item in fs::read_dir(src).at(src)? {
        let item = item.at(src)?;
        let path = item.path();
        let target = dest.join(item.file_name());
        let kind = item.file_type().at(&path)?;
        if item.file_name() == "session.lock" {
            continue;
        }
        if kind.is_dir() {
            copy_dir(&path, &target)?;
        } else if kind.is_file() {
            fs::copy(&path, &target).at(&path)?;
        } else {
            return Err(Error::UnsafePath(path.display().to_string()));
        }
    }
    Ok(())
}

impl Manager {
    /// Serveur Minecraft Java dont on gère les mondes.
    fn world_server(&self, key: &str) -> Result<(ServerId, Entry)> {
        let (id, entry) = self.entry(key)?;
        if is_hytale(&entry) || matches!(entry.config.flavor, Flavor::Horizon { .. }) {
            return Err(Error::Invalid(
                tr!(
                    "gestion des mondes : serveurs Minecraft Java seulement pour l'instant",
                    "world management: Minecraft Java servers only for now"
                )
                .into(),
            ));
        }
        Ok((id, entry))
    }

    fn active_world(entry: &Entry) -> String {
        let text = config::read_config(&entry.dir, "server.properties").unwrap_or_default();
        crate::properties::Properties::parse(&text)
            .get("level-name")
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .unwrap_or("world")
            .to_owned()
    }

    /// Mondes du serveur, le monde actif en premier.
    ///
    /// # Errors
    /// Serveur inconnu ou qui n'est pas un serveur Minecraft Java.
    pub fn list_worlds(&self, key: &str) -> Result<Vec<WorldInfo>> {
        let (_, entry) = self.world_server(key)?;
        let active = Self::active_world(&entry);
        let mut worlds: Vec<WorldInfo> = Vec::new();
        for item in fs::read_dir(&entry.dir).at(&entry.dir)?.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let path = item.path();
            if name.starts_with('.') || !is_world(&path) {
                continue;
            }
            // Dimension séparée d'un monde Paper : comptée avec lui.
            if is_companion(&entry.dir, &name) {
                continue;
            }
            let size = std::iter::once(path.clone())
                .chain(
                    COMPANIONS
                        .iter()
                        .map(|(s, _)| entry.dir.join(format!("{name}{s}"))),
                )
                .map(|p| crate::metrics::dir_size(&p))
                .fold(0u64, u64::saturating_add);
            let info = level_info(&path);
            let modified = fs::metadata(path.join("level.dat"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_secs()).ok());
            worlds.push(WorldInfo {
                active: name == active,
                name,
                size_bytes: size,
                version: info.version,
                seed: info.seed,
                modified,
            });
        }
        worlds.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.name.cmp(&b.name)));
        Ok(worlds)
    }

    /// Change les propriétés d'un serveur arrêté.
    fn set_world_properties(&self, key: &str, changes: &[(&str, String)]) -> Result<()> {
        let (id, entry) = self.world_server(key)?;
        let (_busy, _frozen) = self.freeze_stopped(&id, &entry)?;
        let _turn = lock(&self.config_writes);
        let text = config::read_config(&entry.dir, "server.properties")?;
        let mut props = crate::properties::Properties::parse(&text);
        for (k, v) in changes {
            props.set(k, v);
        }
        config::write_config(&entry.dir, "server.properties", &props.render())?;
        self.notify();
        Ok(())
    }

    /// Prépare un nouveau monde : il sera généré au prochain démarrage. L'ancien reste à côté.
    ///
    /// # Errors
    /// Serveur en marche, nom invalide ou déjà pris.
    pub fn create_world(&self, key: &str, spec: &NewWorld) -> Result<()> {
        let (_, entry) = self.world_server(key)?;
        let name = checked_name(&spec.name)?;
        if taken(&entry.dir, &name) {
            return Err(Error::Invalid(trf!(
                "« {name} » existe déjà dans le dossier du serveur",
                "“{name}” already exists in the server folder"
            )));
        }
        let seed = spec.seed.as_deref().map(str::trim).unwrap_or_default();
        if seed.chars().count() > 64 || seed.chars().any(char::is_control) {
            return Err(Error::Invalid(
                tr!(
                    "graine invalide (64 caractères au plus)",
                    "invalid seed (64 characters at most)"
                )
                .into(),
            ));
        }
        let level_type = spec
            .level_type
            .unwrap_or_default()
            .property(&entry.config.mc_version);
        self.set_world_properties(
            key,
            &[
                ("level-name", name),
                ("level-seed", seed.to_owned()),
                ("level-type", level_type.to_owned()),
                (
                    "generate-structures",
                    spec.structures.unwrap_or(true).to_string(),
                ),
            ],
        )
    }

    /// Fait d'un monde existant le monde chargé au démarrage.
    ///
    /// # Errors
    /// Serveur en marche ou monde inconnu.
    pub fn switch_world(&self, key: &str, name: &str) -> Result<()> {
        let (_, entry) = self.world_server(key)?;
        let name = checked_name(name)?;
        if !own_world(&entry.dir, &name) {
            return Err(Error::Invalid(trf!(
                "« {name} » n'est pas un monde de ce serveur",
                "“{name}” is not a world of this server"
            )));
        }
        self.set_world_properties(key, &[("level-name", name)])
    }

    /// Supprime un monde (jamais le monde actif), après une sauvegarde complète du serveur.
    /// Renvoie la sauvegarde faite.
    ///
    /// # Errors
    /// Monde actif ou inconnu, serveur en marche, sauvegarde impossible.
    pub fn delete_world(&self, key: &str, name: &str, step: &dyn Fn(&str)) -> Result<PathBuf> {
        let (id, entry) = self.world_server(key)?;
        let name = checked_name(name)?;
        if name == Self::active_world(&entry) {
            return Err(Error::Invalid(
                tr!(
                    "c'est le monde actif : choisis-en un autre avant de le supprimer",
                    "this is the active world: switch to another one before deleting it"
                )
                .into(),
            ));
        }
        if !own_world(&entry.dir, &name) {
            return Err(Error::Invalid(trf!(
                "« {name} » n'est pas un monde de ce serveur",
                "“{name}” is not a world of this server"
            )));
        }
        // Serveur en marche : refuser avant de lancer une sauvegarde complète pour rien.
        drop(self.freeze_stopped(&id, &entry)?);
        let backup = self.backup(key, step)?;
        let (_busy, _frozen) = self.freeze_stopped(&id, &entry)?;
        step(&trf!("Suppression de « {name} »", "Deleting “{name}”"));
        for suffix in std::iter::once("").chain(COMPANIONS.iter().map(|(s, _)| *s)) {
            let dir = entry.dir.join(format!("{name}{suffix}"));
            // Un lien est retiré sans toucher à sa cible.
            match dir.symlink_metadata() {
                Ok(m) if m.is_dir() => fs::remove_dir_all(&dir).at(&dir)?,
                Ok(_) => fs::remove_file(&dir).at(&dir)?,
                Err(_) => {}
            }
        }
        self.notify();
        Ok(backup)
    }

    /// Importe un monde depuis un fichier zip ou un dossier de ce PC (monde solo du lanceur).
    ///
    /// # Errors
    /// Pas de `level.dat`, monde plus récent que le serveur, archive piégée, nom pris.
    pub fn import_world_file(
        &self,
        key: &str,
        source: &Path,
        name: Option<&str>,
        step: &dyn Fn(&str),
    ) -> Result<WorldInfo> {
        let meta = source.symlink_metadata().at(source)?;
        if meta.is_dir() {
            if !is_world(source) {
                return Err(no_level_dat());
            }
            let title = source.file_name().map(|n| n.to_string_lossy().into_owned());
            return self.import_world_from(key, name, title.as_deref(), step, |dest| {
                step(tr!("Copie du monde", "Copying the world"));
                let needed = COMPANIONS
                    .iter()
                    .filter_map(|(suffix, dim)| companion_dir(source, suffix, dim))
                    .chain([source.to_path_buf()])
                    .map(|dir| crate::metrics::dir_size(&dir))
                    .fold(0, u64::saturating_add);
                super::storage::ensure_room(
                    crate::metrics::disk_free(dest.parent().unwrap_or(dest)),
                    needed,
                )?;
                copy_dir(source, dest)?;
                gather_companions(source, dest, copy_dir)
            });
        }
        if !meta.is_file() {
            return Err(Error::UnsafePath(source.display().to_string()));
        }
        let title = source.file_stem().map(|n| n.to_string_lossy().into_owned());
        self.import_world_zip(key, source, name, title.as_deref(), step)
    }

    /// Importe le monde contenu dans une archive zip (à la racine ou dans un dossier).
    pub(super) fn import_world_zip(
        &self,
        key: &str,
        zip: &Path,
        name: Option<&str>,
        title: Option<&str>,
        step: &dyn Fn(&str),
    ) -> Result<WorldInfo> {
        step(tr!("Vérification de l'archive", "Checking the archive"));
        let mut archive = archive::open(zip)?;
        let prefix = world_prefix(&archive)?;
        let (_, entry) = self.world_server(key)?;
        let free = crate::metrics::disk_free(&entry.dir).unwrap_or(0);
        let limits = archive::Limits {
            max_bytes: free.saturating_sub(super::MIN_FREE_FOR_BACKUP),
            max_files: IMPORT_FILES_MAX,
        };
        self.import_world_from(key, name, title, step, |dest| {
            step(tr!("Extraction du monde", "Extracting the world"));
            let staging = dest.with_extension("unzip.mcsm-tmp");
            fs::create_dir(&staging).at(&staging)?;
            let dimensions: Vec<PathBuf> = COMPANIONS
                .iter()
                .filter_map(|(suffix, dim)| companion_dir(&prefix, suffix, dim))
                .collect();
            let keep = |rel: &Path| {
                (rel.starts_with(&prefix) || dimensions.iter().any(|d| rel.starts_with(d)))
                    && rel.file_name().is_none_or(|n| n != "session.lock")
            };
            let result = archive::extract(&mut archive, &staging, limits, &keep).and_then(|_| {
                let world = staging.join(&prefix);
                fs::rename(&world, dest).at(dest)?;
                if prefix.as_os_str().is_empty() {
                    return Ok(());
                }
                gather_companions(&world, dest, |from, to| fs::rename(from, to).at(to))
            });
            // Au mieux : le dossier d'extraction est vide après le déplacement.
            let _ = fs::remove_dir_all(&staging);
            result
        })
    }

    /// Prépare le monde dans un dossier temporaire du serveur, vérifie sa version, puis le
    /// publie sous un nom libre.
    fn import_world_from(
        &self,
        key: &str,
        name: Option<&str>,
        title: Option<&str>,
        step: &dyn Fn(&str),
        fill: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<WorldInfo> {
        let (id, entry) = self.world_server(key)?;
        // Ni restauration ni autre écriture dans le dossier du serveur pendant l'import.
        let _writing = super::storage::ServerGuard::take(&self.content_writes, &id)?;
        self.ensure_not_restoring(&id)?;
        let staging = tempfile::Builder::new()
            .prefix(".monde-")
            .suffix(".mcsm-tmp")
            .tempdir_in(&entry.dir)
            .at(&entry.dir)?;
        let world = staging.path().join("world");
        fill(&world)?;
        if !is_world(&world) {
            return Err(no_level_dat());
        }
        let info = level_info(&world);
        if newer_than(info.version.as_deref(), &entry.config.mc_version) {
            return Err(Error::Invalid(trf!(
                "monde enregistré par Minecraft {} : plus récent que ce serveur ({}). L'ouvrir avec une version plus ancienne l'abîmerait.",
                "world saved by Minecraft {}: newer than this server ({}). Opening it with an older version would damage it.",
                info.version.as_deref().unwrap_or_default(),
                entry.config.mc_version
            )));
        }
        let wanted = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => checked_name(n)?,
            None => name_from(
                info.name
                    .as_deref()
                    .or(title)
                    .unwrap_or_else(|| tr!("monde importé", "imported world")),
            ),
        };
        let final_name = (1..=1000)
            .map(|n| numbered(&wanted, n))
            .find(|candidate| !taken(&entry.dir, candidate) && !reserved(candidate))
            .ok_or_else(|| Error::Invalid(tr!("aucun nom libre", "no free name").into()))?;
        step(tr!("Enregistrement du monde", "Saving the world"));
        let dest = entry.dir.join(&final_name);
        fs::rename(&world, &dest).at(&dest)?;
        self.notify();
        Ok(self
            .list_worlds(key)?
            .into_iter()
            .find(|w| w.name == final_name)
            .unwrap_or(WorldInfo {
                name: final_name,
                active: false,
                size_bytes: 0,
                version: info.version,
                seed: info.seed,
                modified: None,
            }))
    }

    /// Archive un monde au format solo (`<nom>/level.dat`, dimensions dans `DIM-1` et `DIM1`)
    /// dans le cache privé de l'hôte, à télécharger par morceaux.
    ///
    /// # Errors
    /// Monde inconnu, lien symbolique dans le monde, erreur d'E/S.
    pub fn export_world(&self, key: &str, name: &str, step: &dyn Fn(&str)) -> Result<Manifest> {
        let (id, entry) = self.world_server(key)?;
        let name = checked_name(name)?;
        if !own_world(&entry.dir, &name) {
            return Err(Error::Invalid(trf!(
                "« {name} » n'est pas un monde de ce serveur",
                "“{name}” is not a world of this server"
            )));
        }
        // Une seule copie à la fois : l'export partage son fichier temporaire et suspend, comme
        // une sauvegarde, l'écriture du monde.
        let _busy = super::storage::ServerGuard::take(&self.backups_running, &id)?;
        self.ensure_not_restoring(&id)?;
        let (_, dir) = self.snapshot_cache(key, "world-export")?;
        let tmp = tempfile::TempPath::try_from_path(dir.join("world.mcsm-tmp")).at(&dir)?;
        // Serveur en marche : le monde est d'abord écrit sur le disque, comme pour une
        // sauvegarde, sinon l'archive contiendrait des régions à moitié enregistrées.
        self.ensure_steady(&id, &entry)?;
        let needed = std::iter::once("")
            .chain(COMPANIONS.iter().map(|(suffix, _)| *suffix))
            .map(|suffix| crate::metrics::dir_size(&entry.dir.join(format!("{name}{suffix}"))))
            .fold(0, u64::saturating_add);
        super::storage::ensure_room(crate::metrics::disk_free(&dir), needed)?;
        let running = self.state(&id).is_alive();
        let live = self.pause_saving(key, &id, &entry, step);
        step(tr!("Compression du monde", "Compressing the world"));
        let zipped = zip_world(
            &entry.dir,
            &name,
            super::content_kind(&entry) == Some(crate::model::ContentKind::Plugins),
            &tmp,
        );
        if live {
            self.resume_saving(key, step);
        }
        zipped?;
        self.ensure_not_stopped_during(running, &id, &entry)?;
        step(tr!("Calcul de l'empreinte", "Hashing"));
        super::transfer::publish_snapshot(&dir, tmp)
    }

    /// Morceau d'un monde exporté (base64).
    ///
    /// # Errors
    /// Export absent ou position hors de l'archive.
    pub fn read_world_export(&self, key: &str, sha256: &str, offset: u64) -> Result<String> {
        let (_, dir) = self.snapshot_cache(key, "world-export")?;
        super::transfer::read_snapshot(&dir, sha256, offset)
    }

    /// Libère un monde exporté, une fois téléchargé.
    ///
    /// # Errors
    /// Empreinte invalide ou erreur d'E/S.
    pub fn release_world_export(&self, key: &str, sha256: &str) -> Result<()> {
        let (_, dir) = self.snapshot_cache(key, "world-export")?;
        super::transfer::release_snapshot(&dir, sha256)
    }
}

/// Archive `<nom>/…` du monde, avec ses dimensions Paper remises au format solo.
pub fn zip_world(server: &Path, name: &str, split: bool, dest: &Path) -> Result<()> {
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(fs::File::create(dest).at(dest)?));
    let root = Path::new(name);
    let world = server.join(name);
    let mut companions = Vec::new();
    for (suffix, dim) in COMPANIONS {
        // Chaque élément est vérifié sans suivre de lien : un `world_nether` qui pointe hors
        // du serveur ne doit pas faire exporter ce qu'il y a là-bas.
        let base = server.join(format!("{name}{suffix}"));
        let companion = base.join(dim);
        for path in [&base, &companion] {
            match path.symlink_metadata() {
                Err(_) => break,
                Ok(m) if m.is_dir() => {}
                Ok(_) => {
                    let rel = path.strip_prefix(server).unwrap_or(path);
                    return Err(Error::UnsafePath(rel.display().to_string()));
                }
            }
        }
        // Serveur passé de Vanilla à Paper (ou l'inverse) : la dimension existe aux deux
        // endroits, et l'archive ne garde que celle que le serveur utilise.
        if companion.symlink_metadata().is_ok_and(|m| m.is_dir())
            && (split || world.join(dim).symlink_metadata().is_err())
        {
            companions.push((companion, root.join(dim)));
        }
    }
    let replaced: Vec<&Path> = companions.iter().map(|(_, to)| to.as_path()).collect();
    add_dir(&mut zip, &world, root, &replaced)?;
    for (companion, to) in &companions {
        add_dir(&mut zip, companion, to, &[])?;
    }
    zip.finish()?.flush().at(dest)?;
    Ok(())
}

fn no_level_dat() -> Error {
    Error::Invalid(
        tr!(
            "aucun level.dat : ce n'est pas un monde Minecraft",
            "no level.dat: this is not a Minecraft world"
        )
        .into(),
    )
}

/// Dossier du monde dans l'archive : celui du `level.dat` le moins profond. Les dimensions
/// séparées de Paper (`world_nether` à côté de `world`) ont aussi un `level.dat` : elles ne
/// comptent pas comme des mondes.
///
/// # Errors
/// Aucun monde, ou plusieurs mondes entre lesquels rien ne permet de choisir.
fn world_prefix(archive: &zip::ZipArchive<fs::File>) -> Result<PathBuf> {
    let found: std::collections::BTreeSet<PathBuf> = archive
        .file_names()
        .filter_map(Result::ok)
        .filter_map(|name| {
            let path = Path::new(name.as_ref());
            (path.file_name()? == "level.dat").then(|| path.parent().map(Path::to_path_buf))?
        })
        .filter(|parent| crate::fsutil::is_contained(parent) || parent.as_os_str().is_empty())
        .collect();
    let is_dimension = |path: &Path| {
        path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            COMPANIONS.iter().any(|(suffix, _)| {
                n.strip_suffix(suffix)
                    .is_some_and(|base| found.contains(&path.with_file_name(base)))
            })
        })
    };
    let worlds: Vec<&PathBuf> = found.iter().filter(|p| !is_dimension(p)).collect();
    let depth = |p: &PathBuf| p.components().count();
    let shallowest = worlds.iter().map(|p| depth(p)).min();
    let nearest: Vec<&PathBuf> = worlds
        .into_iter()
        .filter(|p| Some(depth(p)) == shallowest)
        .collect();
    match nearest.as_slice() {
        [] => Err(no_level_dat()),
        [only] => Ok((*only).clone()),
        several => {
            let names: Vec<String> = several
                .iter()
                .take(5)
                .map(|p| p.display().to_string())
                .collect();
            Err(Error::Invalid(trf!(
                "l'archive contient plusieurs mondes ({}) : garde un seul monde dans le zip",
                "the archive contains several worlds ({}): keep a single world in the zip",
                names.join(", ")
            )))
        }
    }
}

/// Dimension séparée de Paper rangée à côté du monde `world` : `world_nether/DIM-1`.
fn companion_dir(world: &Path, suffix: &str, dim: &str) -> Option<PathBuf> {
    let mut name = world.file_name()?.to_owned();
    name.push(suffix);
    Some(world.with_file_name(name).join(dim))
}

/// Remet les dimensions séparées de `source` (monde Paper) dans `dest`, au format solo.
fn gather_companions(
    source: &Path,
    dest: &Path,
    place: impl Fn(&Path, &Path) -> Result<()>,
) -> Result<()> {
    for (suffix, dim) in COMPANIONS {
        let Some(from) = companion_dir(source, suffix, dim) else {
            continue;
        };
        // Ni le dossier `world_nether` ni sa dimension ne doivent être des liens.
        let real = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir());
        if !(from.parent().is_some_and(real) && real(&from)) {
            continue;
        }
        let to = dest.join(dim);
        if to.symlink_metadata().is_ok() {
            // Paper ne lit que la dimension séparée : l'autre est un reste d'avant Paper.
            fs::remove_dir_all(&to).at(&to)?;
        }
        place(&from, &to)?;
    }
    Ok(())
}

/// Ajoute un dossier à l'archive sous `as_path`. Ni liens, ni verrou du monde.
fn add_dir(
    zip: &mut zip::ZipWriter<std::io::BufWriter<fs::File>>,
    dir: &Path,
    as_path: &Path,
    skip: &[&Path],
) -> Result<()> {
    // Un serveur en marche supprime des fichiers temporaires pendant la copie.
    let Some(items) = unless_vanished(fs::read_dir(dir), false).at(dir)? else {
        return Ok(());
    };
    for item in items {
        let item = item.at(dir)?;
        let path = item.path();
        let name = as_path.join(item.file_name());
        if skip.contains(&name.as_path()) {
            continue;
        }
        let kind = item.file_type().at(&path)?;
        let text = name
            .to_str()
            .ok_or_else(|| Error::UnsafePath(path.display().to_string()))?
            .to_owned();
        if kind.is_dir() {
            zip.add_directory(text, zip::write::SimpleFileOptions::default())?;
            add_dir(zip, &path, &name, skip)?;
        } else if kind.is_file() {
            if item.file_name() == "session.lock" {
                continue;
            }
            let options = zip::write::SimpleFileOptions::default()
                .large_file(true)
                .compression_method(crate::backup::compression_for(&path));
            let Some(mut src) = unless_vanished(fs::File::open(&path), false).at(&path)? else {
                continue;
            };
            zip.start_file(text, options)?;
            std::io::copy(&mut src, zip).at(&path)?;
        } else {
            return Err(Error::UnsafePath(path.display().to_string()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
