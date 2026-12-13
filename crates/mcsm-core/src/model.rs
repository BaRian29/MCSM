//! Modèle de données : un serveur, sa saveur (vanilla / moddé) et son état.

use crate::{tr, trf};
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Identifiant stable d'un serveur (nom du dossier, en slug).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServerId(pub String);

impl std::borrow::Borrow<str> for ServerId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for ServerId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Type de serveur. Chaque variante ne porte que les données qui ont du sens pour elle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Flavor {
    Vanilla,
    Paper {
        build: u32,
    },
    Fabric {
        loader: String,
    },
    Forge {
        forge: String,
    },
    #[serde(rename = "neoforge")]
    NeoForge {
        neoforge: String,
    },
    /// Serveur dédié Hytale (récupéré via le `hytale-downloader` officiel).
    Hytale {
        #[serde(default)]
        patchline: Patchline,
    },
    /// Serveur Horizon (Minecraft 26.3 en Rust) : version installée par le lanceur officiel,
    /// et celle d'avant la dernière mise à jour, pour revenir en arrière.
    Horizon {
        tag: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<String>,
    },
    /// Serveur importé dont on ne connaît que le moyen de lancement.
    Custom,
}

/// Canal de mise à jour Hytale.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Patchline {
    #[default]
    Release,
    PreRelease,
}

impl Patchline {
    /// Tous les canaux.
    pub const ALL: [Self; 2] = [Self::Release, Self::PreRelease];

    /// Valeur attendue par `hytale-downloader -patchline`.
    #[must_use]
    pub const fn as_arg(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::PreRelease => "pre-release",
        }
    }

    /// Nom lisible.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Release => "Release",
            Self::PreRelease => tr!("Pré-release", "Pre-release"),
        }
    }
}

/// Jeu servi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Game {
    Minecraft,
    Hytale,
    /// Minecraft Java 26.3 réécrit en Rust (<https://playhorizon.dev>).
    Horizon,
}

impl Game {
    /// Jeux pris en charge.
    pub const ALL: [Self; 3] = [Self::Minecraft, Self::Hytale, Self::Horizon];

    /// Nom lisible.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Minecraft => "Minecraft",
            Self::Hytale => "Hytale",
            Self::Horizon => "Horizon",
        }
    }

    /// Les joueurs, les commandes et les listes sont-ils ceux de Minecraft Java ?
    /// (Horizon sert le protocole et les fichiers de Minecraft 26.3.)
    #[must_use]
    pub const fn speaks_minecraft(self) -> bool {
        matches!(self, Self::Minecraft | Self::Horizon)
    }
}

/// Mode d'authentification d'un serveur Hytale (`--auth-mode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HytaleAuth {
    /// Comptes Hytale vérifiés (nécessite `/auth login device` une fois).
    #[default]
    Authenticated,
    /// Sans vérification (réseau local / tests).
    Offline,
}

impl HytaleAuth {
    /// Valeur de `--auth-mode`.
    #[must_use]
    pub const fn as_arg(self) -> &'static str {
        match self {
            Self::Authenticated => "authenticated",
            Self::Offline => "offline",
        }
    }
}

/// Port UDP (QUIC) par défaut d'un serveur Hytale.
pub const HYTALE_DEFAULT_PORT: u16 = 5520;

/// Version de Java exigée par le serveur Hytale.
pub const HYTALE_JAVA: u32 = 25;

impl Flavor {
    /// Famille du serveur, sans les versions.
    #[must_use]
    pub const fn kind(&self) -> FlavorKind {
        match self {
            Self::Vanilla => FlavorKind::Vanilla,
            Self::Paper { .. } => FlavorKind::Paper,
            Self::Fabric { .. } => FlavorKind::Fabric,
            Self::Forge { .. } => FlavorKind::Forge,
            Self::NeoForge { .. } => FlavorKind::NeoForge,
            Self::Hytale { .. } => FlavorKind::Hytale,
            Self::Horizon { .. } => FlavorKind::Horizon,
            Self::Custom => FlavorKind::Custom,
        }
    }

    /// Version du chargeur, si pertinente.
    #[must_use]
    pub fn loader_version(&self) -> Option<String> {
        match self {
            Self::Paper { build } => Some(format!("build {build}")),
            Self::Fabric { loader } => Some(loader.clone()),
            Self::Forge { forge } => Some(forge.clone()),
            Self::NeoForge { neoforge } => Some(neoforge.clone()),
            Self::Hytale { patchline } => Some(patchline.label().to_owned()),
            Self::Horizon { tag, .. } => Some(tag.clone()),
            Self::Vanilla | Self::Custom => None,
        }
    }
}

/// Famille de serveur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlavorKind {
    Vanilla,
    Paper,
    Fabric,
    Forge,
    #[serde(rename = "neoforge")]
    NeoForge,
    Hytale,
    Horizon,
    Custom,
}

impl FlavorKind {
    /// Familles proposées à la création.
    pub const INSTALLABLE: [Self; 7] = [
        Self::Vanilla,
        Self::Paper,
        Self::Fabric,
        Self::Forge,
        Self::NeoForge,
        Self::Hytale,
        Self::Horizon,
    ];

    /// Familles Minecraft proposées à la création.
    pub const MINECRAFT: [Self; 5] = [
        Self::Vanilla,
        Self::Paper,
        Self::Fabric,
        Self::Forge,
        Self::NeoForge,
    ];

    /// Jeu servi par cette famille.
    #[must_use]
    pub const fn game(self) -> Game {
        match self {
            Self::Hytale => Game::Hytale,
            Self::Horizon => Game::Horizon,
            Self::Vanilla
            | Self::Paper
            | Self::Fabric
            | Self::Forge
            | Self::NeoForge
            | Self::Custom => Game::Minecraft,
        }
    }

    /// Nom lisible.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Vanilla => "Vanilla",
            Self::Paper => "Paper",
            Self::Fabric => "Fabric",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
            Self::Hytale => "Hytale",
            Self::Horizon => "Horizon",
            Self::Custom => tr!("Personnalisé", "Custom"),
        }
    }

    /// Le serveur accepte-t-il des mods / plugins, et où ?
    #[must_use]
    pub const fn content(self) -> Option<ContentKind> {
        match self {
            Self::Fabric | Self::Forge | Self::NeoForge | Self::Hytale => Some(ContentKind::Mods),
            Self::Paper => Some(ContentKind::Plugins),
            Self::Horizon => Some(ContentKind::HorizonMods),
            Self::Vanilla | Self::Custom => None,
        }
    }

    /// Chargeurs Modrinth compatibles.
    #[must_use]
    pub const fn modrinth_loaders(self) -> &'static [&'static str] {
        match self {
            Self::Fabric => &["fabric"],
            Self::Forge => &["forge"],
            Self::NeoForge => &["neoforge"],
            Self::Paper => &["paper", "spigot", "bukkit"],
            Self::Vanilla | Self::Hytale | Self::Horizon | Self::Custom => &[],
        }
    }
}

impl fmt::Display for FlavorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Contenu additionnel d'un serveur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentKind {
    Mods,
    Plugins,
    /// Mods Horizon (`.hmod`), activés dans `horizon-mods.txt`.
    HorizonMods,
}

impl ContentKind {
    /// Dossier dans le serveur.
    #[must_use]
    pub const fn dir(self) -> &'static str {
        match self {
            Self::Mods => "mods",
            Self::Plugins => "plugins",
            Self::HorizonMods => "horizon-mods",
        }
    }

    /// Type de projet Modrinth.
    #[must_use]
    pub const fn modrinth_type(self) -> &'static str {
        match self {
            Self::Mods | Self::HorizonMods => "mod",
            Self::Plugins => "plugin",
        }
    }
}

/// Comment démarrer le serveur, relativement à son dossier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Launch {
    /// `java … -jar <jar> nogui`
    Jar { jar: PathBuf },
    /// `java … @<args_file> nogui` (Forge/NeoForge modernes)
    ArgsFile { args_file: PathBuf },
    /// `java [-XX:AOTCache=…] -jar <jar> --assets <assets> --bind 0.0.0.0:<port> --auth-mode …`
    Hytale {
        jar: PathBuf,
        assets: PathBuf,
        port: u16,
        #[serde(default)]
        auth: HytaleAuth,
        /// Sauvegardes automatiques intégrées (`--backup`), en minutes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backup_minutes: Option<u32>,
    },
    /// `horizon-server run` : le programme vient de la version du type de serveur, le port
    /// est celui de `server.toml` (gardé ici pour réserver les ports sans relancer Horizon).
    Horizon { port: u16 },
}

impl Launch {
    /// Port réseau porté par la commande de lancement (Hytale, Horizon).
    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        match self {
            Self::Hytale { port, .. } | Self::Horizon { port } => Some(*port),
            Self::Jar { .. } | Self::ArgsFile { .. } => None,
        }
    }
}

/// Mémoire allouée à la JVM, en Mio. `min_mb <= max_mb` garanti par le constructeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawMemory", into = "RawMemory")]
pub struct Memory {
    min_mb: u32,
    max_mb: u32,
}

#[derive(Serialize, Deserialize)]
struct RawMemory {
    min_mb: u32,
    max_mb: u32,
}

impl Memory {
    /// Mémoire maximale la plus faible acceptée.
    pub const MIN_MAX_MB: u32 = 512;
    /// Mémoire initiale la plus faible acceptée (en dessous, Java refuse de démarrer).
    pub const MIN_MIN_MB: u32 = 64;
    /// Plafond : 1 Tio, bien au-delà de toute machine, mais pas une valeur absurde.
    pub const MAX_MB: u32 = 1024 * 1024;

    /// Construit une allocation valide.
    ///
    /// # Errors
    /// Refuse `min > max`, une mémoire max < 512 Mio ou > 1 Tio, une mémoire min < 64 Mio.
    pub fn new(min_mb: u32, max_mb: u32) -> Result<Self, String> {
        if max_mb < Self::MIN_MAX_MB {
            Err(trf!(
                "mémoire max trop faible ({max_mb} Mio, minimum 512)",
                "max memory too low ({max_mb} MiB, minimum 512)"
            ))
        } else if max_mb > Self::MAX_MB {
            Err(trf!(
                "mémoire max trop élevée ({max_mb} Mio, maximum 1048576)",
                "max memory too high ({max_mb} MiB, maximum 1048576)"
            ))
        } else if min_mb < Self::MIN_MIN_MB {
            Err(trf!(
                "mémoire min trop faible ({min_mb} Mio, minimum 64)",
                "min memory too low ({min_mb} MiB, minimum 64)"
            ))
        } else if min_mb > max_mb {
            Err(trf!(
                "mémoire min ({min_mb}) > max ({max_mb})",
                "min memory ({min_mb}) > max ({max_mb})"
            ))
        } else {
            Ok(Self { min_mb, max_mb })
        }
    }

    /// Mémoire initiale.
    #[must_use]
    pub const fn min_mb(self) -> u32 {
        self.min_mb
    }

    /// Mémoire maximale.
    #[must_use]
    pub const fn max_mb(self) -> u32 {
        self.max_mb
    }
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            min_mb: 1024,
            max_mb: 4096,
        }
    }
}

impl TryFrom<RawMemory> for Memory {
    type Error = String;
    /// Au chargement d'un `mcsm.toml` (modifié à la main, ancienne version…), les valeurs sont
    /// ramenées dans les bornes plutôt que de faire disparaître le serveur de la liste.
    fn try_from(raw: RawMemory) -> Result<Self, Self::Error> {
        let max_mb = raw.max_mb.clamp(Self::MIN_MAX_MB, Self::MAX_MB);
        let min_mb = raw.min_mb.clamp(Self::MIN_MIN_MB, max_mb);
        Self::new(min_mb, max_mb)
    }
}

impl From<Memory> for RawMemory {
    fn from(m: Memory) -> Self {
        Self {
            min_mb: m.min_mb,
            max_mb: m.max_mb,
        }
    }
}

/// Fichier `mcsm.toml` présent dans chaque dossier de serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub name: String,
    pub mc_version: String,
    pub flavor: Flavor,
    pub launch: Launch,
    /// Version majeure de Java requise (issue du manifeste Mojang).
    pub java_major: Option<u32>,
    /// Chemin forcé vers `java` ; sinon choix automatique selon `java_major`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub java_path: Option<PathBuf>,
    #[serde(default)]
    pub memory: Memory,
    #[serde(default)]
    pub jvm_args: Vec<String>,
    #[serde(default)]
    pub auto_restart: bool,
    /// Cœurs CPU sur lesquels le serveur a le droit de tourner.
    #[serde(default)]
    pub cpu: CpuAllocation,
    /// Rotation et sauvegarde à l'arrêt.
    #[serde(default)]
    pub backup: BackupPolicy,
    /// Tâches planifiées (redémarrages, sauvegardes, commandes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedule: Vec<crate::schedule::Task>,
}

/// Politique de sauvegarde d'un serveur (`[backup]` dans `mcsm.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupPolicy {
    /// Sauvegardes gardées, les plus récentes (0 = toutes). Appliquée après chaque sauvegarde.
    pub keep: u32,
    /// Sauvegarde après chaque arrêt propre demandé (pas après un crash, ni à la fermeture
    /// de MCSM).
    pub on_stop: bool,
}

impl Default for BackupPolicy {
    fn default() -> Self {
        Self {
            keep: 10,
            on_stop: false,
        }
    }
}

/// Ce que remet une restauration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreScope {
    /// Monde, configuration et mods, tels qu'au moment de la sauvegarde.
    #[default]
    All,
    /// Seulement les dossiers du monde (ex. annuler un grief sans défaire les mods).
    World,
}

/// Cœurs alloués à un serveur.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CpuAllocation {
    /// Tous les cœurs de la machine (le noyau répartit).
    #[default]
    All,
    /// Épinglé sur ces processeurs logiques (via `taskset`).
    Cores { cores: Vec<u32> },
}

impl CpuAllocation {
    /// Construit une allocation : liste vide = tous les cœurs ; triée, sans doublons.
    #[must_use]
    pub fn from_cores(mut cores: Vec<u32>) -> Self {
        cores.sort_unstable();
        cores.dedup();
        if cores.is_empty() {
            Self::All
        } else {
            Self::Cores { cores }
        }
    }

    /// Cœurs explicitement choisis (`None` = tous).
    #[must_use]
    pub fn cores(&self) -> Option<&[u32]> {
        match self {
            Self::All => None,
            Self::Cores { cores } => Some(cores).filter(|c| !c.is_empty()).map(Vec::as_slice),
        }
    }
}

/// Cycle de vie d'un processus serveur.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RunState {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    Crashed {
        code: Option<i32>,
    },
}

impl RunState {
    /// Un processus Java est-il vivant ?
    #[must_use]
    pub const fn is_alive(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Stopping)
    }

    /// Libellé court.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Stopped => tr!("Arrêté", "Stopped"),
            Self::Starting => tr!("Démarrage…", "Starting…"),
            Self::Running => tr!("En ligne", "Online"),
            Self::Stopping => tr!("Arrêt…", "Stopping…"),
            Self::Crashed { .. } => tr!("Planté", "Crashed"),
        }
    }
}

/// Résumé exposé à la GUI et à Claude.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSummary {
    pub id: ServerId,
    pub name: String,
    pub mc_version: String,
    pub flavor: FlavorKind,
    pub loader_version: Option<String>,
    pub state: RunState,
    pub players: Vec<String>,
    pub port: Option<u16>,
    pub dir: PathBuf,
}

/// Origine d'une ligne de console.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Out,
    Err,
    /// Message de MCSM lui-même.
    Mcsm,
}

/// Une ligne de console horodatée par un numéro de séquence monotone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub seq: u64,
    pub stream: Stream,
    pub text: String,
}

/// Élément du dossier `mods/` ou `plugins/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentItem {
    /// Nom du fichier sans le suffixe `.disabled`.
    pub file: String,
    pub enabled: bool,
    pub size_bytes: u64,
    /// Une copie du mod précédant sa dernière mise à jour est disponible sur l'hôte.
    #[serde(default)]
    pub can_rollback: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_bounds() {
        assert!(Memory::new(1024, 4096).is_ok());
        assert!(Memory::new(1024, 511).is_err());
        assert!(Memory::new(63, 1024).is_err());
        assert!(Memory::new(2048, 1024).is_err());
        assert!(Memory::new(1024, Memory::MAX_MB.saturating_add(1)).is_err());
        assert!(Memory::new(64, Memory::MAX_MB).is_ok());
    }

    #[test]
    fn memory_is_repaired_when_loaded() {
        #[derive(Deserialize)]
        struct W {
            memory: Memory,
        }
        let read = |min: u32, max: u32| {
            toml::from_str::<W>(&format!("[memory]\nmin_mb = {min}\nmax_mb = {max}\n"))
                .unwrap()
                .memory
        };
        // Valeurs absurdes écrites à la main : ramenées dans les bornes, le serveur reste listé.
        let m = read(0, 4_000_000_000);
        assert_eq!(
            (m.min_mb(), m.max_mb()),
            (Memory::MIN_MIN_MB, Memory::MAX_MB)
        );
        let m = read(4096, 128);
        assert_eq!((m.min_mb(), m.max_mb()), (512, 512));
    }
}
