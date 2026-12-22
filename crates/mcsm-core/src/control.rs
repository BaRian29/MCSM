//! Protocole de contrôle (JSON par ligne sur socket Unix) partagé par la GUI, la CLI et le serveur MCP.

use crate::mrpack::PackOptions;
use crate::{tr, trf};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{Error, IoContext, Result};
use crate::install::{self, CreateSpec};
use crate::manager::{Manager, Settings};
use crate::model::{FlavorKind, HytaleAuth, Memory, RestoreScope};
use crate::modrinth;

/// Une requête. Le nom de l'opération sert aussi de nom d'outil MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    ListServers,
    ServerInfo {
        server: String,
    },
    StartServer {
        server: String,
    },
    StopServer {
        server: String,
    },
    RestartServer {
        server: String,
    },
    KillServer {
        server: String,
    },
    WaitUntilReady {
        server: String,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    SendCommand {
        server: String,
        command: String,
        /// Ne pas attendre la sortie de la commande (interface graphique).
        #[serde(default)]
        no_wait: bool,
    },
    GetLogs {
        server: String,
        #[serde(default)]
        lines: Option<usize>,
        #[serde(default)]
        since: Option<u64>,
    },
    ReadLogFile {
        server: String,
        #[serde(default)]
        lines: Option<usize>,
    },
    CreateServer(CreateSpec),
    ImportModpack {
        project: String,
        #[serde(default)]
        mc_version: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        memory_mb: Option<u32>,
        #[serde(default)]
        accept_eula: bool,
        /// Télécharger depuis Adoptium la version de Java requise si elle manque.
        #[serde(default)]
        install_java: bool,
    },
    ImportExisting {
        path: PathBuf,
        #[serde(default)]
        name: Option<String>,
    },
    AcceptEula {
        server: String,
    },
    GetProperties {
        server: String,
    },
    SetProperties {
        server: String,
        properties: BTreeMap<String, String>,
    },
    UpdateSettings {
        server: String,
        #[serde(default)]
        min_memory_mb: Option<u32>,
        #[serde(default)]
        max_memory_mb: Option<u32>,
        #[serde(default)]
        java_path: Option<PathBuf>,
        #[serde(default)]
        jvm_args: Option<Vec<String>>,
        #[serde(default)]
        auto_restart: Option<bool>,
    },
    /// Historique des connexions, du plus récent au plus ancien.
    PlayerHistory {
        server: String,
    },
    PlayerAction {
        server: String,
        action: crate::players::PlayerAction,
        #[serde(default)]
        name: String,
    },
    /// Bilans des joueurs et listes du serveur (liste blanche, opérateurs, bannis).
    PlayerOverview {
        server: String,
    },
    ContentUpdates {
        server: String,
        /// Ignorer le résultat gardé une heure par l'hôte.
        #[serde(default)]
        refresh: bool,
    },
    UpdateContent {
        server: String,
        update: crate::mod_updates::ContentUpdate,
        /// Sauvegarde complète du serveur avant la mise à jour.
        #[serde(default)]
        backup: bool,
    },
    /// Plusieurs mises à jour après une seule sauvegarde ; un échec n'arrête pas les autres.
    UpdateAllContent {
        server: String,
        updates: Vec<crate::mod_updates::ContentUpdate>,
        #[serde(default)]
        backup: bool,
    },
    RollbackContent {
        server: String,
        file: String,
    },
    ListContent {
        server: String,
    },
    SearchContent {
        server: String,
        query: String,
    },
    InstallContent {
        server: String,
        project: String,
    },
    SetContentEnabled {
        server: String,
        file: String,
        enabled: bool,
    },
    RemoveContent {
        server: String,
        file: String,
    },
    Backup {
        server: String,
    },
    ListBackups {
        server: String,
    },
    /// Restaure une sauvegarde (serveur arrêté). L'état actuel est d'abord sauvegardé
    /// (`…-pre-restore.zip`), ce qui permet d'annuler.
    RestoreBackup {
        server: String,
        /// Nom du fichier, tel que renvoyé par `list_backups`.
        file: String,
        #[serde(default)]
        scope: RestoreScope,
    },
    /// Supprime une sauvegarde.
    DeleteBackup {
        server: String,
        file: String,
    },
    /// Épingle une sauvegarde (jamais supprimée par la rotation) ou la désépingle.
    PinBackup {
        server: String,
        file: String,
        pinned: bool,
    },
    /// Tâches planifiées, prochaines exécutions et historique.
    ListSchedule {
        server: String,
    },
    /// Remplace les tâches planifiées (identifiants attribués si vides).
    SetSchedule {
        server: String,
        tasks: Vec<crate::schedule::Task>,
        /// Planning lu avant la modification : refusé s'il a changé entre-temps, pour ne pas
        /// effacer la tâche ajoutée par un autre appareil. Absent = remplacement sans contrôle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected: Option<Vec<crate::schedule::Task>>,
    },
    /// Lance une tâche planifiée tout de suite, sans avertissement.
    RunTask {
        server: String,
        task: String,
    },
    /// Rotation (sauvegardes gardées, 0 = toutes) et sauvegarde à l'arrêt.
    SetBackupPolicy {
        server: String,
        #[serde(default)]
        keep: Option<u32>,
        #[serde(default)]
        on_stop: Option<bool>,
    },
    ListVersions {
        flavor: FlavorKind,
        #[serde(default)]
        mc_version: Option<String>,
        #[serde(default)]
        snapshots: bool,
    },
    SearchModpacks {
        query: String,
        #[serde(default)]
        mc_version: Option<String>,
    },
    ListJava,
    ListJobs,
    ListFiles {
        server: String,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        recursive: bool,
    },
    ReadFile {
        server: String,
        path: String,
    },
    WriteFile {
        server: String,
        path: String,
        content: String,
    },
    EditFile {
        server: String,
        path: String,
        old_text: String,
        new_text: String,
    },
    DeleteFile {
        server: String,
        path: String,
    },
    GetMetrics {
        server: String,
        /// Historique complet et tous les threads (interface) ; sinon résumé (Claude).
        #[serde(default)]
        detailed: bool,
    },
    SetCpuCores {
        server: String,
        /// Processeurs logiques ; vide = tous.
        #[serde(default)]
        cores: Vec<u32>,
    },
    CpuTopology,
    // --- Réservé à l'interface (non exposé à Claude) ---
    DeleteServer {
        server: String,
        #[serde(default)]
        delete_files: bool,
    },
    /// Copie un serveur sur ce PC (nouveau nom, port libre), même s'il tourne.
    DuplicateServer {
        server: String,
        name: String,
        /// Sans le monde : la copie en génère un nouveau à son premier démarrage.
        #[serde(default)]
        fresh_world: bool,
    },
    ImportMrpackData {
        file_name: String,
        data_b64: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        memory_mb: Option<u32>,
        #[serde(default)]
        accept_eula: bool,
        /// Télécharger depuis Adoptium la version de Java requise si elle manque.
        #[serde(default)]
        install_java: bool,
    },
    /// Dépose un fichier de mod/plugin (`.jar`, `.zip`) encodé en base64.
    AddContentFile {
        server: String,
        file: String,
        data_b64: String,
    },
    /// Fige un serveur arrêté dans le cache de l'hôte et renvoie son manifeste.
    PrepareMigration {
        server: String,
    },
    /// Un morceau en base64, à partir de l'octet `offset` de l'archive.
    ReadMigration {
        server: String,
        sha256: String,
        offset: u64,
    },
    /// Supprime uniquement l'instantané portant cette empreinte.
    ReleaseMigration {
        server: String,
        sha256: String,
    },
    /// Hytale : `/auth persistence Encrypted` puis `/auth login device` (serveur démarré).
    HytaleLogin {
        server: String,
    },
    /// Hytale : options de lancement.
    ConfigureHytale {
        server: String,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        auth_mode: Option<HytaleAuth>,
        /// 0 = désactive les sauvegardes intégrées.
        #[serde(default)]
        backup_minutes: Option<u32>,
    },
    /// Hytale : télécharge la dernière version du canal (serveur arrêté).
    UpdateHytale {
        server: String,
    },
    /// Horizon : dernière Nightly signée, ou retour à la version d'avant (serveur arrêté).
    UpdateHorizon {
        server: String,
        #[serde(default)]
        rollback: bool,
    },
    ClearJobs,
    Rescan,
    /// Télécharge (ou met à jour) un JDK Temurin depuis Adoptium dans le dossier de MCSM.
    InstallJava {
        major: u32,
    },
    /// Droits de la session courante.
    WhoAmI,
    /// Présente le client du socket local (ligne de commande ou Claude), pour le journal
    /// des actions. Sans effet ailleurs.
    Identify {
        client: crate::audit::Caller,
    },
    /// Explication du dernier plantage (causes reconnues, correctifs proposés).
    CrashDiagnosis {
        server: String,
    },
    /// Texte brut d'un rapport de plantage (le plus récent si `file` est absent).
    CrashReport {
        server: String,
        #[serde(default)]
        file: Option<String>,
    },
    /// Mondes d'un serveur Minecraft Java.
    ListWorlds {
        server: String,
    },
    /// Prépare un nouveau monde (serveur arrêté), généré au prochain démarrage.
    CreateWorld {
        server: String,
        name: String,
        #[serde(default)]
        seed: Option<String>,
        #[serde(default)]
        level_type: Option<crate::manager::LevelType>,
        #[serde(default)]
        structures: Option<bool>,
    },
    /// Monde chargé au démarrage (serveur arrêté).
    SwitchWorld {
        server: String,
        name: String,
    },
    /// Supprime un monde qui n'est pas actif, après une sauvegarde complète.
    DeleteWorld {
        server: String,
        name: String,
    },
    /// Ouvre l'envoi d'un fichier par morceaux (monde à importer).
    UploadBegin {
        size: u64,
    },
    /// Morceau d'un envoi, à l'octet `offset`.
    UploadChunk {
        id: String,
        offset: u64,
        data_b64: String,
    },
    /// Importe le monde d'un envoi terminé.
    ImportWorld {
        server: String,
        upload: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// Importe un monde depuis un zip ou un dossier de l'hôte (jamais à distance).
    ImportWorldFile {
        server: String,
        path: PathBuf,
        #[serde(default)]
        name: Option<String>,
    },
    /// Archive un monde au format solo et renvoie son manifeste.
    ExportWorld {
        server: String,
        name: String,
    },
    /// Morceau d'un monde exporté (base64).
    ReadWorldExport {
        server: String,
        sha256: String,
        offset: u64,
    },
    /// Libère un monde exporté.
    ReleaseWorldExport {
        server: String,
        sha256: String,
    },
    /// Journal des actions, du plus récent au plus ancien.
    ActionLog {
        #[serde(default)]
        server: Option<String>,
        /// `local`, `cli`, `claude`, `schedule` ou `remote`.
        #[serde(default)]
        origin: Option<String>,
        /// Secondes Unix.
        #[serde(default)]
        since: Option<i64>,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        limit: Option<usize>,
    },
}

impl Request {
    // Correspondances exhaustives (pas de `_`) : une nouvelle requête doit être classée
    // explicitement, sans quoi elle échapperait aux filtres de l'accès distant et du MCP.

    /// Opération sur les fichiers d'un serveur ?
    #[must_use]
    pub const fn is_file_op(&self) -> bool {
        match self {
            Self::ListFiles { .. }
            | Self::ReadFile { .. }
            | Self::WriteFile { .. }
            | Self::EditFile { .. }
            | Self::DeleteFile { .. }
            | Self::PrepareMigration { .. }
            | Self::ReadMigration { .. }
            | Self::ReleaseMigration { .. }
            // Un monde entier entre ou sort de l'hôte.
            | Self::UploadBegin { .. }
            | Self::UploadChunk { .. }
            | Self::ImportWorld { .. }
            | Self::ImportWorldFile { .. }
            | Self::ExportWorld { .. }
            | Self::ReadWorldExport { .. }
            | Self::ReleaseWorldExport { .. }
            // Un .jar déposé dans mods/ est du code exécuté par le serveur.
            | Self::AddContentFile { .. } => true,
            Self::ListServers
            | Self::ServerInfo { .. }
            | Self::StartServer { .. }
            | Self::StopServer { .. }
            | Self::RestartServer { .. }
            | Self::KillServer { .. }
            | Self::WaitUntilReady { .. }
            | Self::SendCommand { .. }
            | Self::GetLogs { .. }
            | Self::ReadLogFile { .. }
            | Self::CreateServer(_)
            | Self::ImportModpack { .. }
            | Self::ImportExisting { .. }
            | Self::AcceptEula { .. }
            | Self::GetProperties { .. }
            | Self::SetProperties { .. }
            | Self::UpdateSettings { .. }
            | Self::PlayerHistory { .. }
            | Self::PlayerOverview { .. }
            | Self::PlayerAction { .. }
            | Self::ContentUpdates { .. }
            | Self::UpdateContent { .. }
            | Self::UpdateAllContent { .. }
            | Self::RollbackContent { .. }
            | Self::ListContent { .. }
            | Self::SearchContent { .. }
            | Self::InstallContent { .. }
            | Self::SetContentEnabled { .. }
            | Self::RemoveContent { .. }
            | Self::Backup { .. }
            | Self::ListBackups { .. }
            | Self::RestoreBackup { .. }
            | Self::DeleteBackup { .. }
            | Self::ListSchedule { .. }
            | Self::SetSchedule { .. }
            | Self::RunTask { .. }
            | Self::PinBackup { .. }
            | Self::SetBackupPolicy { .. }
            | Self::ListVersions { .. }
            | Self::SearchModpacks { .. }
            | Self::ListJava
            | Self::ListJobs
            | Self::GetMetrics { .. }
            | Self::SetCpuCores { .. }
            | Self::CpuTopology
            | Self::DeleteServer { .. }
            | Self::DuplicateServer { .. }
            | Self::ImportMrpackData { .. }
            | Self::HytaleLogin { .. }
            | Self::ConfigureHytale { .. }
            | Self::UpdateHytale { .. }
            | Self::UpdateHorizon { .. }
            | Self::ClearJobs
            | Self::Rescan
            | Self::InstallJava { .. }
            | Self::WhoAmI
            | Self::Identify { .. }
            | Self::ActionLog { .. }
            | Self::CrashDiagnosis { .. }
            | Self::CrashReport { .. }
            | Self::ListWorlds { .. }
            | Self::CreateWorld { .. }
            | Self::SwitchWorld { .. }
            | Self::DeleteWorld { .. } => false,
        }
    }

    /// L'opération agit-elle sur un processus vivant (donc doit passer par l'hôte) ?
    #[must_use]
    pub const fn needs_host(&self) -> bool {
        match self {
            Self::StartServer { .. }
            | Self::StopServer { .. }
            | Self::RestartServer { .. }
            | Self::KillServer { .. }
            | Self::WaitUntilReady { .. }
            | Self::SendCommand { .. }
            | Self::PlayerAction { .. }
            | Self::GetLogs { .. }
            | Self::HytaleLogin { .. }
            // Seul l'hôte publie et sert les instantanés de ses serveurs.
            | Self::PrepareMigration { .. }
            | Self::ReadMigration { .. }
            | Self::ReleaseMigration { .. }
            // Exécutée par le processus qui fait tourner les serveurs.
            | Self::RunTask { .. } => true,
            Self::ListServers
            | Self::ServerInfo { .. }
            | Self::ReadLogFile { .. }
            | Self::CreateServer(_)
            | Self::ImportModpack { .. }
            | Self::ImportExisting { .. }
            | Self::AcceptEula { .. }
            | Self::GetProperties { .. }
            | Self::SetProperties { .. }
            | Self::UpdateSettings { .. }
            | Self::PlayerHistory { .. }
            | Self::PlayerOverview { .. }
            | Self::ContentUpdates { .. }
            | Self::UpdateContent { .. }
            | Self::UpdateAllContent { .. }
            | Self::RollbackContent { .. }
            | Self::ListContent { .. }
            | Self::SearchContent { .. }
            | Self::InstallContent { .. }
            | Self::SetContentEnabled { .. }
            | Self::RemoveContent { .. }
            | Self::Backup { .. }
            | Self::ListBackups { .. }
            // Sûr sans l'hôte : `restore_backup` refuse si un processus tourne dans le dossier.
            | Self::RestoreBackup { .. }
            | Self::DeleteBackup { .. }
            | Self::ListSchedule { .. }
            | Self::SetSchedule { .. }
            | Self::PinBackup { .. }
            | Self::SetBackupPolicy { .. }
            | Self::ListVersions { .. }
            | Self::SearchModpacks { .. }
            | Self::ListJava
            | Self::ListJobs
            | Self::ListFiles { .. }
            | Self::ReadFile { .. }
            | Self::WriteFile { .. }
            | Self::EditFile { .. }
            | Self::DeleteFile { .. }
            | Self::GetMetrics { .. }
            | Self::SetCpuCores { .. }
            | Self::CpuTopology
            | Self::DeleteServer { .. }
            | Self::DuplicateServer { .. }
            | Self::ImportMrpackData { .. }
            | Self::AddContentFile { .. }
            | Self::ConfigureHytale { .. }
            | Self::UpdateHytale { .. }
            | Self::UpdateHorizon { .. }
            | Self::ClearJobs
            | Self::Rescan
            | Self::InstallJava { .. }
            | Self::WhoAmI
            | Self::Identify { .. }
            | Self::ActionLog { .. }
            | Self::CrashDiagnosis { .. }
            | Self::CrashReport { .. }
            | Self::ListWorlds { .. }
            | Self::CreateWorld { .. }
            | Self::SwitchWorld { .. }
            | Self::DeleteWorld { .. }
            | Self::UploadBegin { .. }
            | Self::UploadChunk { .. }
            | Self::ImportWorld { .. }
            | Self::ImportWorldFile { .. }
            | Self::ExportWorld { .. }
            | Self::ReadWorldExport { .. }
            | Self::ReleaseWorldExport { .. } => false,
        }
    }

    /// L'opération peut-elle durer (téléchargement, copie de fichiers, attente d'un serveur) ?
    /// À distance, elle passe alors par sa propre connexion, sans le délai des requêtes courtes.
    #[must_use]
    pub const fn is_long(&self) -> bool {
        match self {
            Self::RestartServer { .. }
            | Self::WaitUntilReady { .. }
            | Self::PrepareMigration { .. }
            | Self::CreateServer(_)
            | Self::ImportModpack { .. }
            | Self::ImportExisting { .. }
            | Self::ContentUpdates { .. }
            | Self::UpdateContent { .. }
            | Self::UpdateAllContent { .. }
            | Self::RollbackContent { .. }
            | Self::InstallContent { .. }
            | Self::Backup { .. }
            | Self::RestoreBackup { .. }
            | Self::DeleteServer { .. }
            | Self::DuplicateServer { .. }
            | Self::ImportMrpackData { .. }
            | Self::AddContentFile { .. }
            | Self::UpdateHytale { .. }
            | Self::UpdateHorizon { .. }
            | Self::InstallJava { .. }
            | Self::DeleteWorld { .. }
            | Self::ImportWorld { .. }
            | Self::ImportWorldFile { .. }
            | Self::ExportWorld { .. } => true,
            Self::StartServer { .. }
            | Self::StopServer { .. }
            | Self::KillServer { .. }
            | Self::SendCommand { .. }
            | Self::PlayerAction { .. }
            | Self::GetLogs { .. }
            | Self::HytaleLogin { .. }
            | Self::ReadMigration { .. }
            | Self::ReleaseMigration { .. }
            | Self::RunTask { .. }
            | Self::ListServers
            | Self::ServerInfo { .. }
            | Self::ReadLogFile { .. }
            | Self::AcceptEula { .. }
            | Self::GetProperties { .. }
            | Self::SetProperties { .. }
            | Self::UpdateSettings { .. }
            | Self::PlayerHistory { .. }
            | Self::PlayerOverview { .. }
            | Self::ListContent { .. }
            | Self::SearchContent { .. }
            | Self::SetContentEnabled { .. }
            | Self::RemoveContent { .. }
            | Self::ListBackups { .. }
            | Self::DeleteBackup { .. }
            | Self::ListSchedule { .. }
            | Self::SetSchedule { .. }
            | Self::PinBackup { .. }
            | Self::SetBackupPolicy { .. }
            | Self::ListVersions { .. }
            | Self::SearchModpacks { .. }
            | Self::ListJava
            | Self::ListJobs
            | Self::ListFiles { .. }
            | Self::ReadFile { .. }
            | Self::WriteFile { .. }
            | Self::EditFile { .. }
            | Self::DeleteFile { .. }
            | Self::GetMetrics { .. }
            | Self::SetCpuCores { .. }
            | Self::CpuTopology
            | Self::ConfigureHytale { .. }
            | Self::ClearJobs
            | Self::Rescan
            | Self::WhoAmI
            | Self::Identify { .. }
            | Self::ActionLog { .. }
            | Self::CrashDiagnosis { .. }
            | Self::CrashReport { .. }
            | Self::ListWorlds { .. }
            | Self::CreateWorld { .. }
            | Self::SwitchWorld { .. }
            | Self::UploadBegin { .. }
            | Self::UploadChunk { .. }
            | Self::ReadWorldExport { .. }
            | Self::ReleaseWorldExport { .. } => false,
        }
    }

    /// Textes que la requête écrirait (contenu, remplacement, valeurs de propriétés).
    #[must_use]
    pub fn written_texts(&self) -> Vec<&str> {
        match self {
            Self::WriteFile { content, .. } => vec![content.as_str()],
            Self::EditFile { new_text, .. } => vec![new_text.as_str()],
            Self::SetProperties { properties, .. } => {
                properties.values().map(String::as_str).collect()
            }
            Self::UpdateSettings {
                java_path,
                jvm_args,
                ..
            } => java_path
                .iter()
                .filter_map(|p| p.to_str())
                .chain(jvm_args.iter().flatten().map(String::as_str))
                .collect(),
            Self::ListServers
            | Self::ServerInfo { .. }
            | Self::StartServer { .. }
            | Self::StopServer { .. }
            | Self::RestartServer { .. }
            | Self::KillServer { .. }
            | Self::WaitUntilReady { .. }
            | Self::SendCommand { .. }
            | Self::GetLogs { .. }
            | Self::ReadLogFile { .. }
            | Self::CreateServer(_)
            | Self::ImportModpack { .. }
            | Self::ImportExisting { .. }
            | Self::AcceptEula { .. }
            | Self::GetProperties { .. }
            | Self::PlayerHistory { .. }
            | Self::PlayerOverview { .. }
            | Self::PlayerAction { .. }
            | Self::ContentUpdates { .. }
            | Self::UpdateContent { .. }
            | Self::UpdateAllContent { .. }
            | Self::RollbackContent { .. }
            | Self::ListContent { .. }
            | Self::SearchContent { .. }
            | Self::InstallContent { .. }
            | Self::SetContentEnabled { .. }
            | Self::RemoveContent { .. }
            | Self::Backup { .. }
            | Self::ListBackups { .. }
            | Self::RestoreBackup { .. }
            | Self::DeleteBackup { .. }
            | Self::ListSchedule { .. }
            | Self::SetSchedule { .. }
            | Self::RunTask { .. }
            | Self::PinBackup { .. }
            | Self::SetBackupPolicy { .. }
            | Self::ListVersions { .. }
            | Self::SearchModpacks { .. }
            | Self::ListJava
            | Self::ListJobs
            | Self::ListFiles { .. }
            | Self::ReadFile { .. }
            | Self::DeleteFile { .. }
            | Self::GetMetrics { .. }
            | Self::SetCpuCores { .. }
            | Self::CpuTopology
            | Self::DeleteServer { .. }
            | Self::DuplicateServer { .. }
            | Self::ImportMrpackData { .. }
            | Self::AddContentFile { .. }
            | Self::HytaleLogin { .. }
            | Self::ConfigureHytale { .. }
            | Self::UpdateHytale { .. }
            | Self::UpdateHorizon { .. }
            | Self::ClearJobs
            | Self::Rescan
            | Self::InstallJava { .. }
            | Self::PrepareMigration { .. }
            | Self::ReadMigration { .. }
            | Self::ReleaseMigration { .. }
            | Self::WhoAmI
            | Self::Identify { .. }
            | Self::ActionLog { .. }
            | Self::CrashDiagnosis { .. }
            | Self::CrashReport { .. }
            | Self::ListWorlds { .. }
            | Self::CreateWorld { .. }
            | Self::SwitchWorld { .. }
            | Self::DeleteWorld { .. }
            | Self::UploadBegin { .. }
            | Self::UploadChunk { .. }
            | Self::ImportWorld { .. }
            | Self::ImportWorldFile { .. }
            | Self::ExportWorld { .. }
            | Self::ReadWorldExport { .. }
            | Self::ReleaseWorldExport { .. } => Vec::new(),
        }
    }

    /// Fichier du serveur modifié ou supprimé par la requête (chemin relatif).
    #[must_use]
    pub const fn modified_file(&self) -> Option<&String> {
        match self {
            Self::WriteFile { path, .. }
            | Self::EditFile { path, .. }
            | Self::DeleteFile { path, .. } => Some(path),
            Self::ListServers
            | Self::ServerInfo { .. }
            | Self::StartServer { .. }
            | Self::StopServer { .. }
            | Self::RestartServer { .. }
            | Self::KillServer { .. }
            | Self::WaitUntilReady { .. }
            | Self::SendCommand { .. }
            | Self::GetLogs { .. }
            | Self::ReadLogFile { .. }
            | Self::CreateServer(_)
            | Self::ImportModpack { .. }
            | Self::ImportExisting { .. }
            | Self::AcceptEula { .. }
            | Self::GetProperties { .. }
            | Self::SetProperties { .. }
            | Self::UpdateSettings { .. }
            | Self::PlayerHistory { .. }
            | Self::PlayerOverview { .. }
            | Self::PlayerAction { .. }
            | Self::ContentUpdates { .. }
            | Self::UpdateContent { .. }
            | Self::UpdateAllContent { .. }
            | Self::RollbackContent { .. }
            | Self::ListContent { .. }
            | Self::SearchContent { .. }
            | Self::InstallContent { .. }
            | Self::SetContentEnabled { .. }
            | Self::RemoveContent { .. }
            | Self::Backup { .. }
            | Self::ListBackups { .. }
            | Self::RestoreBackup { .. }
            | Self::DeleteBackup { .. }
            | Self::ListSchedule { .. }
            | Self::SetSchedule { .. }
            | Self::RunTask { .. }
            | Self::PinBackup { .. }
            | Self::SetBackupPolicy { .. }
            | Self::ListVersions { .. }
            | Self::SearchModpacks { .. }
            | Self::ListJava
            | Self::ListJobs
            | Self::ListFiles { .. }
            | Self::ReadFile { .. }
            | Self::GetMetrics { .. }
            | Self::SetCpuCores { .. }
            | Self::CpuTopology
            | Self::DeleteServer { .. }
            | Self::DuplicateServer { .. }
            | Self::ImportMrpackData { .. }
            | Self::AddContentFile { .. }
            | Self::HytaleLogin { .. }
            | Self::ConfigureHytale { .. }
            | Self::UpdateHytale { .. }
            | Self::UpdateHorizon { .. }
            | Self::ClearJobs
            | Self::Rescan
            | Self::InstallJava { .. }
            | Self::PrepareMigration { .. }
            | Self::ReadMigration { .. }
            | Self::ReleaseMigration { .. }
            | Self::WhoAmI
            | Self::Identify { .. }
            | Self::ActionLog { .. }
            | Self::CrashDiagnosis { .. }
            | Self::CrashReport { .. }
            | Self::ListWorlds { .. }
            | Self::CreateWorld { .. }
            | Self::SwitchWorld { .. }
            | Self::DeleteWorld { .. }
            | Self::UploadBegin { .. }
            | Self::UploadChunk { .. }
            | Self::ImportWorld { .. }
            | Self::ImportWorldFile { .. }
            | Self::ExportWorld { .. }
            | Self::ReadWorldExport { .. }
            | Self::ReleaseWorldExport { .. } => None,
        }
    }
}

fn to_value<T: Serialize>(v: &T) -> Result<Value> {
    serde_json::to_value(v).map_err(|source| Error::Json {
        context: tr!("réponse", "response").into(),
        source,
    })
}

/// Décode un fichier envoyé en base64.
fn decode_b64(data: &str, what: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| Error::Invalid(trf!("{what} mal encodé : {e}", "{what} badly encoded: {e}")))
}

/// Exécute une requête sur le gestionnaire.
///
/// # Errors
/// Celles de l'opération demandée.
#[expect(
    clippy::too_many_lines,
    reason = "un bras par requête du protocole : les découper masquerait la correspondance 1:1"
)]
pub fn handle(m: &Manager, req: Request) -> Result<Value> {
    match req {
        Request::ListServers => to_value(&m.list()),
        Request::ServerInfo { server } => to_value(&m.detail(&server)?),
        Request::StartServer { server } => {
            m.start(&server)?;
            Ok(
                json!({"started": server, "hint": tr!("utilise wait_until_ready pour attendre la fin du démarrage", "use wait_until_ready to wait for startup to finish")}),
            )
        }
        Request::StopServer { server } => m.stop(&server).map(|()| json!({"stopping": server})),
        Request::RestartServer { server } => {
            m.tracked(
                trf!("Redémarrage de {server}", "Restarting {server}"),
                |_| m.restart(&server),
            )?;
            Ok(json!({"restarted": server}))
        }
        Request::KillServer { server } => m.kill(&server).map(|()| json!({"killed": server})),
        Request::WaitUntilReady {
            server,
            timeout_secs,
        } => {
            let timeout = Duration::from_secs(timeout_secs.unwrap_or(180).min(900));
            let state = m.wait_ready(&server, timeout)?;
            to_value(&state)
        }
        Request::SendCommand {
            server,
            command,
            no_wait,
        } => {
            let before = m.logs(&server, 0, 1)?.last().map_or(0, |l| l.seq);
            m.send_command(&server, &command)?;
            if no_wait {
                return Ok(json!({"sent": command}));
            }
            std::thread::sleep(Duration::from_millis(800));
            let output: Vec<String> = m
                .logs(&server, before, 50)?
                .into_iter()
                .map(|l| l.text)
                .collect();
            Ok(json!({"sent": command, "output": output}))
        }
        Request::GetLogs {
            server,
            lines,
            since,
        } => to_value(&m.logs(&server, since.unwrap_or(0), lines.unwrap_or(100).min(2000))?),
        Request::ReadLogFile { server, lines } => {
            to_value(&m.latest_log_file(&server, lines.unwrap_or(200).min(5000))?)
        }
        Request::CreateServer(spec) => {
            let title = match &spec.flavor {
                install::FlavorRequest::Hytale { patchline } => {
                    trf!(
                        "Création de {} (Hytale {})",
                        "Creating {} (Hytale {})",
                        spec.name,
                        patchline.label()
                    )
                }
                other => trf!(
                    "Création de {} ({} {})",
                    "Creating {} ({} {})",
                    spec.name,
                    other.kind(),
                    spec.mc_version
                ),
            };
            to_value(&m.tracked(title, |step| m.create(&spec, step))?)
        }
        Request::ImportModpack {
            project,
            mc_version,
            name,
            memory_mb,
            accept_eula,
            install_java,
        } => {
            let opts = PackOptions {
                accept_eula,
                install_java,
            };
            let summary = m.tracked(
                trf!("Import du modpack {project}", "Importing modpack {project}"),
                |step| {
                    m.import_modrinth_pack(
                        &project,
                        mc_version.as_deref(),
                        name.as_deref(),
                        memory_mb,
                        opts,
                        step,
                    )
                },
            )?;
            to_value(&summary)
        }
        Request::ImportExisting { path, name } => {
            to_value(&m.import_existing(&path, name.as_deref())?)
        }
        Request::AcceptEula { server } => m
            .accept_eula(&server)
            .map(|()| json!({"eula": tr!("acceptée", "accepted")})),
        Request::GetProperties { server } => {
            let map: BTreeMap<String, String> = m.properties(&server)?.into_iter().collect();
            to_value(&map)
        }
        Request::SetProperties { server, properties } => {
            let changes: Vec<(String, String)> = properties.into_iter().collect();
            m.set_properties(&server, &changes)?;
            Ok(
                json!({"updated": changes.len(), "note": tr!("redémarre le serveur pour appliquer", "restart the server to apply")}),
            )
        }
        Request::UpdateSettings {
            server,
            min_memory_mb,
            max_memory_mb,
            java_path,
            jvm_args,
            auto_restart,
        } => {
            let current = m.detail(&server)?.config;
            // Venant de Claude ou d'un PC distant, Java doit être une JVM détectée (sinon
            // n'importe quel programme pourrait être lancé à la place).
            if let Some(path) = java_path
                .as_ref()
                .filter(|p| !p.as_os_str().is_empty() && current.java_path.as_ref() != Some(*p))
                && !m.javas().iter().any(|j| &j.path == path)
            {
                return Err(Error::Invalid(trf!(
                    "{} n'est pas une JVM détectée (voir list_java)",
                    "{} is not a detected JVM (see list_java)",
                    path.display()
                )));
            }
            if let Some(args) = &jvm_args {
                let refused = crate::jvmargs::rejected(args, &current.jvm_args);
                if !refused.is_empty() {
                    return Err(Error::Invalid(trf!(
                        "arguments JVM refusés par sécurité (ils peuvent exécuter du code sur l'hôte) : {} — ils ne peuvent être ajoutés que depuis l'interface de l'hôte",
                        "JVM arguments refused for security (they can run code on the host): {} — they can only be added from the host's interface",
                        refused.join(" ")
                    )));
                }
            }
            let memory = Memory::new(
                min_memory_mb.unwrap_or_else(|| current.memory.min_mb()),
                max_memory_mb.unwrap_or_else(|| current.memory.max_mb()),
            )
            .map_err(Error::Invalid)?;
            // Seuls les réglages demandés sont écrits : un autre client a pu changer le reste.
            let before = Settings {
                memory: current.memory,
                java_path: current.java_path,
                jvm_args: current.jvm_args,
                auto_restart: current.auto_restart,
            };
            let after = Settings {
                memory,
                java_path: java_path.or_else(|| before.java_path.clone()),
                jvm_args: jvm_args.unwrap_or_else(|| before.jvm_args.clone()),
                auto_restart: auto_restart.unwrap_or(before.auto_restart),
            };
            m.change_settings(&server, &before, after)?;
            to_value(&m.detail(&server)?.config)
        }
        Request::PlayerHistory { server } => to_value(&m.player_history(&server)?),
        Request::PlayerOverview { server } => to_value(&m.player_overview(&server)?),
        Request::PlayerAction {
            server,
            action,
            name,
        } => {
            m.player_action(&server, action, &name)?;
            Ok(json!({"sent": true}))
        }
        Request::ContentUpdates { server, refresh } => {
            to_value(&m.content_updates(&server, refresh)?)
        }
        Request::UpdateContent {
            server,
            update,
            backup,
        } => {
            m.tracked(
                trf!("Mise à jour de {}", "Updating {}", update.file),
                |step| m.update_content(&server, &update, backup, step),
            )?;
            Ok(json!({"updated": update.file}))
        }
        Request::UpdateAllContent {
            server,
            updates,
            backup,
        } => {
            let report = m.tracked(
                trf!(
                    "Mise à jour de {} mod(s) de {server}",
                    "Updating {} mod(s) of {server}",
                    updates.len()
                ),
                |step| m.update_all_content(&server, &updates, backup, step),
            )?;
            to_value(&report)
        }
        Request::RollbackContent { server, file } => {
            m.tracked(
                trf!(
                    "Retour à la version précédente de {file}",
                    "Rolling back {file}"
                ),
                |_| m.rollback_content(&server, &file),
            )?;
            Ok(json!({"restored": file}))
        }
        Request::ListContent { server } => to_value(&m.content(&server)?),
        Request::SearchContent { server, query } => to_value(&m.search_content(&server, &query)?),
        Request::InstallContent { server, project } => {
            let files = m.tracked(
                trf!(
                    "Installation de {project} sur {server}",
                    "Installing {project} on {server}"
                ),
                |step| m.install_content(&server, &project, step),
            )?;
            Ok(
                json!({"installed": files, "note": tr!("redémarre le serveur pour charger les nouveaux mods", "restart the server to load the new mods")}),
            )
        }
        Request::SetContentEnabled {
            server,
            file,
            enabled,
        } => m
            .set_content_enabled(&server, &file, enabled)
            .map(|()| json!({"file": file, "enabled": enabled})),
        Request::RemoveContent { server, file } => m
            .remove_content(&server, &file)
            .map(|()| json!({"removed": file})),
        Request::Backup { server } => {
            let file = m.tracked(
                trf!("Sauvegarde de {server}", "Backing up {server}"),
                |step| m.backup(&server, step),
            )?;
            Ok(json!({"backup": file}))
        }
        Request::ListBackups { server } => to_value(&m.backups(&server)?),
        Request::RestoreBackup {
            server,
            file,
            scope,
        } => {
            let safety = m.tracked(
                trf!("Restauration de {server}", "Restoring {server}"),
                |step| m.restore_backup(&server, &file, scope, step),
            )?;
            let safety = safety.file_name().map(|n| n.to_string_lossy().into_owned());
            Ok(json!({"restored": file, "scope": scope, "previous_state": safety}))
        }
        Request::DeleteBackup { server, file } => m
            .delete_backup(&server, &file)
            .map(|()| json!({"deleted": file})),
        Request::PinBackup {
            server,
            file,
            pinned,
        } => m
            .pin_backup(&server, &file, pinned)
            .map(|()| json!({"file": file, "pinned": pinned})),
        Request::SetBackupPolicy {
            server,
            keep,
            on_stop,
        } => to_value(&m.set_backup_policy(&server, keep, on_stop)?),
        Request::ListSchedule { server } => to_value(&m.schedule(&server)?),
        Request::SetSchedule {
            server,
            tasks,
            expected,
        } => to_value(&m.replace_schedule(&server, tasks, expected.as_deref())?),
        Request::RunTask { server, task } => m
            .run_task_now(&server, &task)
            .map(|()| json!({"started": task})),
        Request::InstallJava { major } => {
            crate::adoptium::check_major(major)?;
            let installed = m.tracked(
                trf!("Installation de Java {major}", "Installing Java {major}"),
                |step| m.install_java(major, step),
            )?;
            to_value(&installed)
        }
        Request::ListVersions {
            flavor,
            mc_version,
            snapshots,
        } => match mc_version {
            Some(mc) => to_value(&json!({
                "minecraft": mc,
                "loader_versions": install::loader_versions(flavor, &mc)?.into_iter().take(30).collect::<Vec<_>>()
            })),
            None => to_value(
                &install::game_versions(flavor, snapshots)?
                    .into_iter()
                    .take(60)
                    .collect::<Vec<_>>(),
            ),
        },
        Request::SearchModpacks { query, mc_version } => to_value(&modrinth::search(
            &query,
            "modpack",
            &[],
            mc_version.as_deref(),
            15,
        )?),
        Request::ListJava => to_value(&m.javas()),
        Request::ListJobs => to_value(&m.jobs()),
        Request::ListFiles {
            server,
            path,
            recursive,
        } => to_value(&m.list_files(&server, path.as_deref(), recursive)?),
        Request::ReadFile { server, path } => to_value(&m.read_file(&server, &path)?),
        Request::WriteFile {
            server,
            path,
            content,
        } => {
            let w = m.write_file(&server, &path, &content)?;
            Ok(
                json!({"written": w, "note": tr!("les fichiers de config sont relus au redémarrage du serveur", "config files are re-read when the server restarts")}),
            )
        }
        Request::EditFile {
            server,
            path,
            old_text,
            new_text,
        } => to_value(&m.edit_file(&server, &path, &old_text, &new_text)?),
        Request::DeleteFile { server, path } => {
            let saved = m.delete_file(&server, &path)?;
            Ok(json!({"deleted": path, "previous_saved_to": saved}))
        }
        Request::GetMetrics { server, detailed } => {
            let mut metrics = m.metrics(&server)?;
            if !detailed && let Some(live) = metrics.live.as_mut() {
                let skip = live.history.len().saturating_sub(15);
                live.history.drain(..skip);
                live.threads.truncate(15);
            }
            to_value(&metrics)
        }
        Request::SetCpuCores { server, cores } => {
            m.set_cpu(&server, crate::model::CpuAllocation::from_cores(cores))?;
            Ok(json!({"cpu": m.metrics(&server)?.cpu}))
        }
        Request::CpuTopology => to_value(&crate::topology::detect()),
        Request::DeleteServer {
            server,
            delete_files,
        } => m
            .delete(&server, delete_files)
            .map(|()| json!({"deleted": server})),
        Request::DuplicateServer {
            server,
            name,
            fresh_world,
        } => {
            let copy = m.tracked(trf!("Copie de {server}", "Copying {server}"), |step| {
                m.duplicate(&server, &name, fresh_world, step)
            })?;
            to_value(&copy)
        }
        Request::ImportMrpackData {
            file_name,
            data_b64,
            name,
            memory_mb,
            accept_eula,
            install_java,
        } => {
            let opts = PackOptions {
                accept_eula,
                install_java,
            };
            let bytes = decode_b64(&data_b64, "modpack")?;
            let safe: String = file_name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                .collect();
            // Nom unique, effacé dans tous les cas (y compris une écriture interrompue par un
            // disque plein) ; un arrêt brutal est rattrapé au démarrage suivant.
            let cache = &m.paths().cache_dir;
            let mut file = tempfile::Builder::new()
                .prefix(&format!("upload-{}-", crate::TimestampFormat::Upload.now()))
                .suffix(&format!("-{safe}"))
                .tempfile_in(cache)
                .at(cache)?;
            file.write_all(&bytes).at(file.path())?;
            let result = m.tracked(
                trf!("Import de {file_name}", "Importing {file_name}"),
                |step| m.import_mrpack(file.path(), name.as_deref(), memory_mb, opts, step),
            );
            drop(file);
            to_value(&result?)
        }
        Request::AddContentFile {
            server,
            file,
            data_b64,
        } => {
            let added = m.tracked(
                trf!("Ajout de {file} sur {server}", "Adding {file} to {server}"),
                |step| {
                    step(tr!("Décodage", "Decoding"));
                    let bytes = decode_b64(&data_b64, "fichier")?;
                    step(tr!("Écriture", "Writing"));
                    m.add_content_file(&server, &file, &bytes)
                },
            )?;
            Ok(json!({"added": added}))
        }
        Request::PrepareMigration { server } => {
            let manifest = m.tracked(
                trf!(
                    "Préparation de la copie de {server}",
                    "Preparing a copy of {server}"
                ),
                |step| m.prepare_migration(&server, step),
            )?;
            to_value(&manifest)
        }
        Request::ReadMigration {
            server,
            sha256,
            offset,
        } => m
            .read_migration(&server, &sha256, offset)
            .map(Value::String),
        Request::ReleaseMigration { server, sha256 } => {
            m.release_migration(&server, &sha256)?;
            Ok(Value::Null)
        }
        Request::HytaleLogin { server } => {
            m.hytale_login(&server)?;
            Ok(json!({
                "requested": server,
                "hint": tr!("l'URL d'autorisation apparaît dans les logs et dans server_info.auth_url (valable 15 min)", "the authorization URL appears in the logs and in server_info.auth_url (valid 15 min)")
            }))
        }
        Request::ConfigureHytale {
            server,
            port,
            auth_mode,
            backup_minutes,
        } => to_value(&m.configure_hytale(&server, port, auth_mode, backup_minutes)?),
        Request::UpdateHytale { server } => {
            let message = m.tracked(
                trf!(
                    "Mise à jour Hytale de {server}",
                    "Updating Hytale on {server}"
                ),
                |step| m.update_hytale(&server, step),
            )?;
            Ok(json!({"updated": message}))
        }
        Request::UpdateHorizon { server, rollback } => {
            let title = if rollback {
                trf!(
                    "Retour à la version précédente d'Horizon sur {server}",
                    "Going back to the previous Horizon on {server}"
                )
            } else {
                trf!(
                    "Mise à jour Horizon de {server}",
                    "Updating Horizon on {server}"
                )
            };
            let message = m.tracked(title, |step| m.update_horizon(&server, rollback, step))?;
            Ok(json!({"updated": message}))
        }
        Request::ClearJobs => {
            m.clear_finished_jobs();
            Ok(json!({"cleared": true}))
        }
        Request::WhoAmI => to_value(&crate::remote::Session::local()),
        Request::Identify { .. } => Ok(Value::Null),
        Request::ListWorlds { server } => to_value(&m.list_worlds(&server)?),
        Request::CreateWorld {
            server,
            name,
            seed,
            level_type,
            structures,
        } => {
            let spec = crate::manager::NewWorld {
                name,
                seed,
                level_type,
                structures,
            };
            m.create_world(&server, &spec)?;
            Ok(json!({"created": spec.name}))
        }
        Request::SwitchWorld { server, name } => {
            m.switch_world(&server, &name)?;
            Ok(json!({"active": name}))
        }
        Request::DeleteWorld { server, name } => {
            let backup = m.tracked(
                trf!("Suppression du monde {name}", "Deleting world {name}"),
                |step| m.delete_world(&server, &name, step),
            )?;
            Ok(json!({"deleted": name, "backup": backup}))
        }
        Request::UploadBegin { size } => Ok(json!({"id": m.upload_begin(size)?})),
        Request::UploadChunk {
            id,
            offset,
            data_b64,
        } => to_value(&m.upload_chunk(&id, offset, &data_b64)?),
        Request::ImportWorld {
            server,
            upload,
            name,
        } => to_value(&m.tracked(
            trf!(
                "Import d'un monde dans {server}",
                "Importing a world into {server}"
            ),
            |step| m.import_world_upload(&server, &upload, name.as_deref(), step),
        )?),
        Request::ImportWorldFile { server, path, name } => to_value(&m.tracked(
            trf!(
                "Import d'un monde dans {server}",
                "Importing a world into {server}"
            ),
            |step| m.import_world_file(&server, &path, name.as_deref(), step),
        )?),
        Request::ExportWorld { server, name } => to_value(&m.tracked(
            trf!("Export du monde {name}", "Exporting world {name}"),
            |step| m.export_world(&server, &name, step),
        )?),
        Request::ReadWorldExport {
            server,
            sha256,
            offset,
        } => Ok(json!({"data": m.read_world_export(&server, &sha256, offset)?})),
        Request::ReleaseWorldExport { server, sha256 } => {
            m.release_world_export(&server, &sha256)?;
            Ok(json!({"released": sha256}))
        }
        Request::CrashDiagnosis { server } => to_value(&m.diagnose_crash(&server)?),
        Request::CrashReport { server, file } => {
            Ok(json!({"report": m.crash_report(&server, file.as_deref())?}))
        }
        Request::ActionLog {
            server,
            origin,
            since,
            offset,
            limit,
        } => to_value(&crate::audit::read(
            m.paths(),
            &crate::audit::Query {
                server,
                origin,
                since,
                offset,
                limit,
            },
        )),
        Request::Rescan => {
            m.rescan();
            Ok(json!({"rescanned": true}))
        }
    }
}

#[derive(Debug, Deserialize)]
struct Wire {
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
}

pub(crate) fn parse_request(line: &str) -> Result<Request> {
    serde_json::from_str(line)
        .map_err(|e| Error::Invalid(trf!("requête invalide : {e}", "invalid request: {e}")))
}

/// Enveloppe commune aux deux transports. Déplacer les données dans la réponse sans
/// sérialiser une deuxième fois tout l'arbre JSON (journaux, mesures détaillées…).
pub(crate) fn response(result: Result<Value>) -> Value {
    let (ok, field, value) = match result {
        Ok(data) => (true, "data", data),
        Err(e) => (false, "error", Value::String(e.to_string())),
    };
    Value::Object(
        [("ok".into(), Value::Bool(ok)), (field.into(), value)]
            .into_iter()
            .collect(),
    )
}

/// Traite une requête et la note dans le journal des actions si elle change quelque chose.
///
/// # Errors
/// Celles de [`handle`].
pub fn handle_from(m: &Manager, req: Request, origin: crate::audit::Origin) -> Result<Value> {
    let described = crate::audit::describe_on(m, &req);
    let result = handle(m, req);
    if let Some(d) = described {
        crate::audit::record(m.paths(), &d.entry(origin, &result));
    }
    result
}

/// Traite une ligne de requête et renvoie la réponse JSON (`{"ok":…}`).
#[must_use]
pub fn respond_value(manager: &Manager, line: &str) -> Value {
    response(parse_request(line).and_then(|req| handle(manager, req)))
}

/// Interprète une ligne de réponse.
///
/// # Errors
/// Réponse illisible ou erreur renvoyée par l'hôte.
pub fn parse_wire(line: &str) -> Result<Value> {
    let wire: Wire = serde_json::from_str(line).map_err(|source| Error::Json {
        context: tr!("réponse de l'hôte", "host response").into(),
        source,
    })?;
    if wire.ok {
        Ok(wire.data.unwrap_or(Value::Null))
    } else {
        Err(Error::Invalid(wire.error.unwrap_or_else(|| {
            tr!("erreur inconnue", "unknown error").into()
        })))
    }
}

/// Regroupe les petits fragments JSON avant de les confier à TLS ou au socket Unix.
/// Même un gros envoi en base64 ne nécessite pas une deuxième copie du message.
pub(crate) fn write_json_line(w: &mut impl Write, value: &impl Serialize) -> std::io::Result<()> {
    let mut writer = std::io::BufWriter::new(w);
    serde_json::to_writer(&mut writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Publie le gestionnaire sur le socket Unix (thread en arrière-plan).
///
/// # Errors
/// Une autre instance écoute déjà, ou le socket ne peut pas être créé.
pub fn serve(manager: &Arc<Manager>) -> Result<()> {
    let path = manager.paths().socket.clone();
    if UnixStream::connect(&path).is_ok() {
        return Err(Error::HostAlreadyRunning(path));
    }
    // Socket orphelin d'une instance arrêtée brutalement (aucune instance ne répond, vérifié
    // ci-dessus) ; s'il ne peut pas être retiré, `bind` le signale juste après.
    crate::fsutil::remove_leftover(&path);
    let listener = UnixListener::bind(&path).at(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).at(&path)?;
    let manager = Arc::downgrade(manager);
    std::thread::spawn(move || {
        listener.incoming().flatten().for_each(|stream| {
            let manager = std::sync::Weak::clone(&manager);
            std::thread::spawn(move || {
                let Ok(read_half) = stream.try_clone() else {
                    return;
                };
                let mut writer = stream;
                // Ligne de commande tant que le client ne s'est pas présenté (Claude).
                let mut origin = crate::audit::Origin::Cli;
                BufReader::new(read_half)
                    .lines()
                    .map_while(std::result::Result::ok)
                    .filter(|l| !l.trim().is_empty())
                    .try_for_each(|line| {
                        let Some(m) = manager.upgrade() else {
                            return Err(());
                        };
                        let reply = match parse_request(&line) {
                            Ok(Request::Identify { client }) => {
                                origin = client.origin();
                                Ok(Value::Null)
                            }
                            Ok(req) => handle_from(&m, req, origin.clone()),
                            Err(e) => Err(e),
                        };
                        write_json_line(&mut writer, &response(reply)).map_err(drop)
                    })
                    // Fin normale : client déconnecté ou application en cours d'arrêt.
                    .ok();
            });
        });
    });
    Ok(())
}

/// Client du socket de contrôle.
#[derive(Debug)]
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    /// Se connecte à l'instance hôte.
    ///
    /// # Errors
    /// [`Error::NeedsHost`] si aucune instance n'écoute ; erreur d'E/S sinon (droits…).
    pub fn connect(socket: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                Error::NeedsHost
            }
            _ => Error::Io {
                path: socket.to_path_buf(),
                source: e,
            },
        })?;
        let reader = BufReader::new(stream.try_clone().at(socket)?);
        Ok(Self {
            reader,
            writer: stream,
        })
    }

    /// Se connecte en se présentant (Claude…), pour que le journal des actions note la
    /// bonne origine. Un hôte plus ancien ignore la présentation.
    ///
    /// # Errors
    /// Celles de [`Client::connect`].
    pub fn connect_as(socket: &Path, client: crate::audit::Caller) -> Result<Self> {
        let mut c = Self::connect(socket)?;
        match c.call(&Request::Identify { client }) {
            Ok(_) | Err(Error::Invalid(_) | Error::Json { .. }) => Ok(c),
            Err(e) => Err(e),
        }
    }

    /// Envoie une requête et attend la réponse.
    ///
    /// # Errors
    /// Erreur de transport ou erreur renvoyée par l'hôte.
    pub fn call(&mut self, req: &Request) -> Result<Value> {
        let text = serde_json::to_string(req).map_err(|source| Error::Json {
            context: tr!("requête", "request").into(),
            source,
        })?;
        // Connexion rompue en cours d'échange : l'hôte s'est arrêté, quelle qu'en soit la cause.
        writeln!(self.writer, "{text}").map_err(|_| Error::NeedsHost)?;
        let mut line = String::new();
        self.reader
            .read_line(&mut line)
            .map_err(|_| Error::NeedsHost)?;
        parse_wire(&line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le téléphone annonçait un échec après 20 s pour les actions absentes de sa liste.
    #[test]
    fn actions_that_can_last_are_known_as_long() {
        for json in [
            r#"{"op":"update_horizon","server":"s"}"#,
            r#"{"op":"delete_world","server":"s","name":"w"}"#,
            r#"{"op":"rollback_content","server":"s","file":"a.jar"}"#,
            r#"{"op":"import_mrpack_data","file_name":"a.mrpack","data_b64":""}"#,
            r#"{"op":"delete_server","server":"s","delete_files":true}"#,
            r#"{"op":"restart_server","server":"s"}"#,
        ] {
            assert!(parse_request(json).unwrap().is_long(), "{json}");
        }
        for json in [
            r#"{"op":"list_servers"}"#,
            r#"{"op":"get_logs","server":"s"}"#,
            r#"{"op":"stop_server","server":"s"}"#,
        ] {
            assert!(!parse_request(json).unwrap().is_long(), "{json}");
        }
    }

    #[test]
    fn short_response_is_sent_as_one_complete_json_line() {
        #[derive(Default)]
        struct Frames {
            bytes: Vec<u8>,
            writes: usize,
            flushed: bool,
        }

        impl Write for Frames {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.bytes.extend_from_slice(buf);
                self.writes = self.writes.saturating_add(1);
                Ok(buf.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                self.flushed = true;
                Ok(())
            }
        }

        let mut frames = Frames::default();
        let reply = json!({"ok":true,"data":["log 1","log 2\nescaped"]});
        write_json_line(&mut frames, &reply).unwrap();
        assert_eq!(frames.bytes, format!("{reply}\n").as_bytes());
        assert!(frames.flushed);
        assert_eq!(frames.writes, 1);
    }

    #[test]
    fn the_local_socket_logs_claude_and_the_command_line_apart() {
        use crate::audit::{Caller, Origin, Query};
        let (_root, m, _) = crate::manager::tests::test_server();
        serve(&m).unwrap();
        let socket = m.paths().socket.clone();
        let props = |motd: &str| Request::SetProperties {
            server: "test".into(),
            properties: [("motd".to_owned(), motd.to_owned())].into(),
        };
        Client::connect_as(&socket, Caller::Claude)
            .unwrap()
            .call(&props("a"))
            .unwrap();
        let mut cli = Client::connect(&socket).unwrap();
        cli.call(&props("b")).unwrap();
        cli.call(&Request::ListServers).unwrap();
        let log = crate::audit::read(m.paths(), &Query::default());
        let origins: Vec<&Origin> = log.iter().map(|e| &e.origin).collect();
        assert_eq!(origins, [&Origin::Cli, &Origin::Claude], "{log:?}");
    }

    #[test]
    fn classifies_writes_and_file_ops() {
        let write = Request::WriteFile {
            server: "s".into(),
            path: "config/a.toml".into(),
            content: "x=1".into(),
        };
        assert!(write.is_file_op());
        assert_eq!(write.written_texts(), ["x=1"]);
        assert_eq!(
            write.modified_file().map(String::as_str),
            Some("config/a.toml")
        );
        let props = Request::SetProperties {
            server: "s".into(),
            properties: [("motd".to_owned(), "salut".to_owned())].into(),
        };
        assert!(!props.is_file_op());
        assert_eq!(props.written_texts(), ["salut"]);
        assert_eq!(props.modified_file(), None);
        let list = Request::ListServers;
        assert!(!list.is_file_op() && !list.needs_host());
        assert_eq!(list.written_texts(), Vec::<&str>::new());
        assert!(Request::StartServer { server: "s".into() }.needs_host());
    }

    #[test]
    fn jvm_args_and_java_path_count_as_written_texts() {
        // Sinon, en mode masqué, Claude recopierait `-Dbot.token=••••••` lu dans server_info
        // et le masque remplacerait le vrai secret.
        let settings = Request::UpdateSettings {
            server: "s".into(),
            min_memory_mb: None,
            max_memory_mb: None,
            java_path: Some("/opt/java/bin/java".into()),
            jvm_args: Some(vec!["-Dbot.token=xyz".into(), "-Xss2M".into()]),
            auto_restart: None,
        };
        assert_eq!(
            settings.written_texts(),
            ["/opt/java/bin/java", "-Dbot.token=xyz", "-Xss2M"]
        );
    }

    #[test]
    fn request_from_tool_arguments() {
        let req: Request = serde_json::from_value(json!({
            "op": "create_server", "name": "Test", "mc_version": "1.21.1",
            "flavor": {"type": "neoforge"}, "accept_eula": true
        }))
        .expect("requête valide");
        assert!(matches!(req, Request::CreateServer(ref s) if s.name == "Test"));
        assert!(!req.needs_host());
        let logs: Request =
            serde_json::from_value(json!({"op": "get_logs", "server": "a"})).expect("ok");
        assert!(logs.needs_host());
    }
}
