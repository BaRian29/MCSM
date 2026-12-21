//! Registre des serveurs connus : dossiers gérés + serveurs importés.

use crate::trf;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::install::slugify;
use crate::model::{Flavor, Launch, ServerConfig, ServerId};
use crate::paths::Paths;

/// Nom du fichier de configuration d'un serveur.
pub const CONFIG_FILE: &str = "mcsm.toml";

/// Configuration globale (`~/.config/mcsm/config.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalConfig {
    /// Serveurs importés hors de `servers_dir`.
    #[serde(default)]
    pub imported: Vec<PathBuf>,
    /// Modèle Claude à utiliser dans l'onglet Claude (vide = défaut de Claude Code).
    #[serde(default)]
    pub claude_model: String,
    /// Autoriser Claude à lire/éditer les fichiers des serveurs depuis l'onglet Claude.
    #[serde(default)]
    pub claude_file_access: bool,
    /// Autoriser Claude à envoyer des commandes console depuis l'onglet Claude (désactivé par
    /// défaut : une consigne cachée dans le chat pourrait s'en servir pour faire répéter un
    /// fichier lu avec `say`).
    #[serde(default)]
    pub claude_console_access: bool,
    /// Autoriser Claude à changer la configuration depuis l'onglet Claude (propriétés,
    /// réglages, mods, EULA, cœurs, création…) — désactivé par défaut : une consigne glissée
    /// dans le chat pourrait faire passer `online-mode=false`.
    #[serde(default)]
    pub claude_config_access: bool,
    /// Accès distant (côté hôte).
    #[serde(default)]
    pub remote: crate::remote::HostSettings,
    /// Langue de l'interface ; `None` tant qu'elle n'a pas été choisie (premier lancement), ou
    /// si la valeur est inconnue : la langue est alors redemandée.
    #[serde(default, deserialize_with = "crate::i18n::deserialize_lenient")]
    pub language: Option<crate::i18n::Lang>,
}

impl GlobalConfig {
    /// Charge la configuration (défaut si absente).
    ///
    /// # Errors
    /// Fichier illisible ou TOML invalide.
    pub fn load(paths: &Paths) -> Result<Self> {
        let file = paths.config_file();
        let text = match std::fs::read_to_string(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result.at(&file)?,
        };
        toml::from_str(&text).map_err(|source| Error::TomlDe { path: file, source })
    }

    /// Charge la configuration ; si `config.toml` est illisible (TOML invalide, mauvais types),
    /// il est mis de côté et MCSM repart des valeurs par défaut (accès distant désactivé).
    /// Renvoie aussi un avertissement à afficher.
    #[must_use]
    pub fn load_or_recover(paths: &Paths) -> (Self, Option<String>) {
        match Self::load(paths) {
            Ok(config) => (config, None),
            Err(e) => {
                let file = paths.config_file();
                let kept = crate::fsutil::quarantine(&file)
                    .map_or_else(|| file.display().to_string(), |p| p.display().to_string());
                let warning = trf!(
                    "configuration illisible, remise à zéro (accès distant désactivé) — l'ancienne est gardée dans {kept} : {e}",
                    "unreadable configuration, reset to defaults (remote access disabled) — the old one is kept in {kept}: {e}"
                );
                (Self::default(), Some(warning))
            }
        }
    }

    /// Sauvegarde la configuration.
    ///
    /// # Errors
    /// Erreur d'écriture.
    pub fn save(&self, paths: &Paths) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt as _;
        let file = paths.config_file();
        // Premier enregistrement sans `Paths::ensure` (appli Android) : le dossier, privé
        // lui aussi, est créé au besoin.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&paths.config_dir)
            .at(&paths.config_dir)?;
        // Privé (0600) : le fichier contient les vérificateurs des codes d'accès.
        crate::fsutil::write_atomic(&file, toml::to_string_pretty(self)?.as_bytes(), 0o600)
    }
}

/// Lit `mcsm.toml` dans un dossier serveur.
///
/// # Errors
/// Fichier illisible ou TOML invalide.
pub fn load_config(dir: &Path) -> Result<ServerConfig> {
    let file = dir.join(CONFIG_FILE);
    let text = std::fs::read_to_string(&file).at(&file)?;
    toml::from_str(&text).map_err(|source| Error::TomlDe { path: file, source })
}

/// Écrit `mcsm.toml` dans un dossier serveur (en gardant son identifiant, voir [`Identity`]).
///
/// # Errors
/// Erreur d'écriture.
pub fn save_config(dir: &Path, config: &ServerConfig) -> Result<()> {
    let mut table = toml::Table::try_from(config)?;
    if let Some(identity) = read_identity(dir) {
        identity.write_into(&mut table);
    }
    write_table(dir, &table)
}

fn write_table(dir: &Path, table: &toml::Table) -> Result<()> {
    let file = dir.join(CONFIG_FILE);
    crate::fsutil::write_atomic(&file, toml::to_string_pretty(table)?.as_bytes(), 0o644)
}

/// Identifiant d'un serveur, enregistré dans son `mcsm.toml` avec le dossier pour lequel il
/// a été attribué. Sans lui, l'identifiant dépendrait de l'ordre du scan : après la
/// suppression d'un serveur, un autre du même nom de dossier hériterait de ses sauvegardes
/// (`backups/<id>`). Un `mcsm.toml` copié ailleurs (duplication, copie à la main, autre
/// PC) porte un autre dossier : son identifiant est ignoré.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Identity {
    id: String,
    id_dir: PathBuf,
}

impl Identity {
    fn write_into(&self, table: &mut toml::Table) {
        if let Some(dir) = self.id_dir.to_str() {
            table.insert("id".into(), self.id.clone().into());
            table.insert("id_dir".into(), dir.into());
        }
    }
}

fn read_identity(dir: &Path) -> Option<Identity> {
    let text = std::fs::read_to_string(dir.join(CONFIG_FILE)).ok()?;
    // L'identifiant nomme un dossier (`backups/<id>`) : seule la forme que MCSM attribue est
    // acceptée, jamais un chemin glissé dans un `mcsm.toml` venu d'ailleurs.
    toml::from_str::<Identity>(&text)
        .ok()
        .filter(|i| slugify(&i.id) == i.id)
}

/// Note l'identifiant dans `mcsm.toml` (au mieux : un dossier importé en lecture seule
/// garde l'ancien comportement).
fn remember_identity(dir: &Path, id: &ServerId) {
    let identity = Identity {
        id: id.0.clone(),
        id_dir: dir.to_path_buf(),
    };
    if read_identity(dir).as_ref() == Some(&identity) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(dir.join(CONFIG_FILE)) else {
        return;
    };
    let Ok(mut table) = toml::from_str::<toml::Table>(&text) else {
        return;
    };
    identity.write_into(&mut table);
    // Ignoré volontairement : sans identifiant noté, le scan suivant le recalcule.
    let _ = write_table(dir, &table);
}

/// Un serveur enregistré.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub dir: PathBuf,
    pub config: ServerConfig,
}

/// Ensemble des serveurs connus, indexés par identifiant.
#[derive(Debug, Default)]
pub struct Registry {
    entries: BTreeMap<ServerId, Entry>,
    /// Dossier des sauvegardes : un nouveau serveur ne reprend pas l'identifiant d'un serveur
    /// supprimé dont les sauvegardes sont encore là (vide : pas de vérification).
    backups_dir: PathBuf,
    /// Réservés avant une installation ou un changement de port, jusqu'à la publication.
    pub(crate) pending_ports: HashSet<u16>,
}

impl Registry {
    /// Scanne `servers_dir` et les dossiers importés.
    ///
    /// Les serveurs qui ont déjà un identifiant noté le retrouvent d'abord ; les autres
    /// (premier lancement de cette version) reçoivent l'identifiant calculé comme avant,
    /// qui est alors noté.
    #[must_use]
    pub fn scan(paths: &Paths, global: &GlobalConfig) -> (Self, Vec<String>) {
        let managed = std::fs::read_dir(&paths.servers_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join(CONFIG_FILE).is_file());
        let mut found = Vec::new();
        let warnings = managed
            .chain(global.imported.iter().cloned())
            .filter_map(|dir| match load_config(&dir) {
                Ok(config) => {
                    found.push((dir, config));
                    None
                }
                Err(e) => Some(e.to_string()),
            })
            .collect();
        let mut registry = Self::default();
        let mut rest = Vec::new();
        for (dir, config) in found {
            match read_identity(&dir).filter(|i| i.id_dir == dir) {
                Some(identity)
                    if !registry.entries.contains_key(identity.id.as_str())
                        && !registry.entries.values().any(|e| e.dir == dir) =>
                {
                    registry
                        .entries
                        .insert(ServerId(identity.id), Entry { dir, config });
                }
                _ => rest.push((dir, config)),
            }
        }
        for (dir, config) in rest {
            registry.insert(dir, config);
        }
        registry.backups_dir.clone_from(&paths.backups_dir);
        (registry, warnings)
    }

    /// Ajoute un serveur. Identifiant : celui noté dans son `mcsm.toml` pour ce dossier,
    /// sinon dérivé du nom du dossier (sans reprendre un identifiant dont les sauvegardes
    /// existent), puis noté.
    pub fn insert(&mut self, dir: PathBuf, config: ServerConfig) -> ServerId {
        if let Some((id, _)) = self.entries.iter().find(|(_, e)| e.dir == dir) {
            let id = id.clone();
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.config = config;
            }
            return id;
        }
        let noted = read_identity(&dir)
            .filter(|i| i.id_dir == dir && !self.entries.contains_key(i.id.as_str()))
            .map(|i| ServerId(i.id));
        let id = noted.unwrap_or_else(|| self.fresh_id(&dir, &config));
        remember_identity(&dir, &id);
        self.entries.insert(id.clone(), Entry { dir, config });
        id
    }

    fn fresh_id(&self, dir: &Path, config: &ServerConfig) -> ServerId {
        let base = dir
            .file_name()
            .map_or_else(|| slugify(&config.name), |n| slugify(&n.to_string_lossy()));
        let leftover = |id: &ServerId| {
            !self.backups_dir.as_os_str().is_empty() && self.backups_dir.join(&id.0).exists()
        };
        std::iter::once(base.clone())
            .chain((2_u32..10_000).map(|i| format!("{base}-{i}")))
            .map(ServerId)
            .find(|id| !self.entries.contains_key(id) && !leftover(id))
            .unwrap_or(ServerId(base))
    }

    /// Retire un serveur du registre.
    pub fn remove(&mut self, id: &ServerId) -> Option<Entry> {
        self.entries.remove(id)
    }

    /// Recherche par identifiant ou, à défaut, par nom (insensible à la casse).
    ///
    /// # Errors
    /// [`Error::UnknownServer`].
    pub fn resolve(&self, key: &str) -> Result<(&ServerId, &Entry)> {
        self.entries
            .get_key_value(key)
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|(_, e)| e.config.name.eq_ignore_ascii_case(key))
            })
            .ok_or_else(|| Error::UnknownServer(key.to_owned()))
    }

    /// Accès mutable par identifiant exact.
    pub fn get_mut(&mut self, id: &ServerId) -> Option<&mut Entry> {
        self.entries.get_mut(id)
    }

    /// Itère sur les serveurs.
    pub fn iter(&self) -> impl Iterator<Item = (&ServerId, &Entry)> {
        self.entries.iter()
    }
}

/// Devine comment lancer un serveur existant non géré par MCSM.
///
/// # Errors
/// Aucun jar ou fichier d'arguments trouvé.
pub fn guess_existing(dir: &Path, name: &str) -> Result<ServerConfig> {
    const PREFERRED: [&str; 4] = [
        "fabric-server-launch.jar",
        "paper.jar",
        "server.jar",
        "minecraft_server.jar",
    ];
    if dir.join(CONFIG_FILE).is_file() {
        return load_config(dir);
    }
    if let Some((jar, assets)) = crate::hytale::looks_like_hytale(dir) {
        let spec = crate::hytale::HytaleSpec {
            name: name.to_owned(),
            patchline: crate::model::Patchline::Release,
            memory_mb: None,
            port: None,
        };
        let memory = crate::model::Memory::new(4096, 4096).map_err(Error::Invalid)?;
        let mut config = crate::hytale::initial_config(name, "?", &spec, memory);
        if let Launch::Hytale {
            jar: j, assets: a, ..
        } = &mut config.launch
        {
            *j = jar;
            *a = assets;
        }
        save_config(dir, &config)?;
        return Ok(config);
    }
    let launch = crate::install::forge::find_launch(dir).or_else(|_| {
        let jars: Vec<String> = std::fs::read_dir(dir)
            .at(dir)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| {
                Path::new(n)
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("jar"))
            })
            .collect();
        PREFERRED
            .iter()
            .find_map(|p| jars.iter().find(|j| j.eq_ignore_ascii_case(p)))
            .or_else(|| jars.first())
            .map(|jar| Launch::Jar { jar: jar.into() })
            .ok_or_else(|| {
                Error::Invalid(trf!(
                    "aucun .jar trouvé dans {}",
                    "no .jar found in {}",
                    dir.display()
                ))
            })
    })?;
    let config = ServerConfig {
        name: name.to_owned(),
        mc_version: "?".into(),
        flavor: Flavor::Custom,
        launch,
        java_major: None,
        java_path: None,
        memory: crate::model::Memory::default(),
        jvm_args: Vec::new(),
        auto_restart: false,
        cpu: crate::model::CpuAllocation::All,
        backup: crate::model::BackupPolicy::default(),
        schedule: Vec::new(),
    };
    save_config(dir, &config)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_config_saves_without_existing_dir() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("mcsm-fresh-{}", std::process::id()));
        let paths = Paths::rooted(&root);
        assert!(!paths.config_dir.exists());
        GlobalConfig::default()
            .save(&paths)
            .expect("enregistrement");
        assert!(paths.config_file().exists());
        let mode = std::fs::metadata(&paths.config_dir)
            .expect("méta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unreadable_config_is_set_aside() {
        let root = std::env::temp_dir().join(format!("mcsm-cfg-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        let paths = Paths::rooted(&root);
        paths.ensure().unwrap();
        std::fs::write(paths.config_file(), "claude_model = 12\n").unwrap();
        let (config, warning) = GlobalConfig::load_or_recover(&paths);
        assert_eq!(config, GlobalConfig::default());
        assert!(warning.is_some());
        // L'ancien fichier est gardé à côté, le chemin est libre pour une nouvelle configuration.
        assert!(!paths.config_file().exists());
        let kept = std::fs::read_dir(&paths.config_dir)
            .unwrap()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("config.toml.broken-")
            });
        assert!(kept);
        drop(std::fs::remove_dir_all(root));
    }

    #[test]
    fn an_identifier_that_is_not_a_plain_name_is_ignored() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(root.path());
        let dir = paths.servers_dir.join("recu");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.jar"), []).unwrap();
        guess_existing(&dir, "recu").unwrap();
        for bad in ["../../dehors", "/tmp/x", "", "..", "a/b"] {
            let mut table: toml::Table =
                toml::from_str(&std::fs::read_to_string(dir.join(CONFIG_FILE)).unwrap()).unwrap();
            table.insert("id".into(), bad.into());
            table.insert("id_dir".into(), dir.to_str().unwrap().into());
            write_table(&dir, &table).unwrap();
            let (registry, _) = Registry::scan(&paths, &GlobalConfig::default());
            let ids: Vec<_> = registry.iter().map(|(id, _)| id.0.clone()).collect();
            assert_eq!(ids, ["recu"], "{bad:?}");
        }
    }
}
