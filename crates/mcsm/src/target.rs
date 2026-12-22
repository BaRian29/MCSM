//! Cible des actions : ce PC (gestionnaire local) ou un hôte distant (TLS).

use mcsm_core::tr;
use std::path::PathBuf;
use std::sync::Arc;

use mcsm_core::audit::{self, Origin};
use mcsm_core::backup::BackupInfo;
use mcsm_core::control::{self, Request};
use mcsm_core::java::JavaInstall;
use mcsm_core::manager::ScheduleView;
use mcsm_core::manager::{JobInfo, ServerDetail, ServerMetrics, Settings};
use mcsm_core::model::{BackupPolicy, ContentItem, LogLine, ServerSummary};
use mcsm_core::model::{CpuAllocation, Memory};
use mcsm_core::modrinth::Hit;
use mcsm_core::remote::Link;
use mcsm_core::schedule::Task;
use mcsm_core::topology::{self, CpuInfo};
use mcsm_core::{Error, Manager, Result};
use serde_json::Value;

/// Action de l'interface sur ce PC, notée dans le journal des actions si elle change
/// quelque chose. `req` est la requête équivalente, envoyée telle quelle à un hôte distant.
fn audited<T>(m: &Manager, req: &Request, action: impl FnOnce() -> Result<T>) -> Result<T> {
    let described = audit::describe_on(m, req);
    let result = action();
    if let Some(d) = described {
        audit::record(m.paths(), &d.entry(Origin::Local, &result));
    }
    result
}

/// Où s'exécutent les actions de l'interface.
#[derive(Debug, Clone)]
pub enum Target {
    Local(Arc<Manager>),
    Remote(Arc<Link>),
}

impl Target {
    /// Hôte distant ?
    pub const fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    /// Nom affiché.
    pub fn label(&self) -> String {
        match self {
            Self::Local(_) => tr!("Ce PC", "This PC").to_owned(),
            Self::Remote(link) => link.profile.name.clone(),
        }
    }

    /// Opération longue suivie côté hôte (liste des tâches), succès comme échec. Seule une
    /// demande qui n'a pas pu lui parvenir est une erreur ici : aucune tâche ne la montrerait.
    pub fn run_job(&self, req: Request) -> Result<()> {
        match self.call_long(req) {
            Err(
                e @ (Error::Remote(_)
                | Error::AuthRejected(_)
                | Error::AuthDeferred(_)
                | Error::Json { .. }),
            ) if self.is_remote() => Err(e),
            _ => Ok(()),
        }
    }

    /// Une opération longue dispose de sa propre connexion réseau.
    pub fn call_long(&self, req: Request) -> Result<Value> {
        match self {
            Self::Local(m) => control::handle_from(m, req, Origin::Local),
            Self::Remote(link) => link.call_dedicated(&req),
        }
    }

    /// Exécute une requête courte et renvoie sa réponse brute.
    pub fn call(&self, req: Request) -> Result<Value> {
        match self {
            Self::Local(m) => control::handle_from(m, req, Origin::Local),
            Self::Remote(link) => link.call(&req),
        }
    }

    pub fn list(&self) -> Result<Vec<ServerSummary>> {
        match self {
            Self::Local(m) => Ok(m.list()),
            Self::Remote(l) => l.call_typed(&Request::ListServers),
        }
    }

    pub fn detail(&self, server: &str) -> Result<ServerDetail> {
        match self {
            Self::Local(m) => m.detail(server),
            Self::Remote(l) => l.call_typed(&Request::ServerInfo {
                server: server.to_owned(),
            }),
        }
    }

    pub fn logs(&self, server: &str, since: u64, max: usize) -> Result<Vec<LogLine>> {
        match self {
            Self::Local(m) => m.logs(server, since, max),
            Self::Remote(l) => l.call_typed(&Request::GetLogs {
                server: server.to_owned(),
                lines: Some(max),
                since: Some(since),
            }),
        }
    }

    pub fn start(&self, server: &str) -> Result<()> {
        let req = Request::StartServer {
            server: server.to_owned(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.start(server)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn stop(&self, server: &str) -> Result<()> {
        let req = Request::StopServer {
            server: server.to_owned(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.stop(server)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn kill(&self, server: &str) -> Result<()> {
        let req = Request::KillServer {
            server: server.to_owned(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.kill(server)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn send_command(&self, server: &str, command: &str) -> Result<()> {
        let req = Request::SendCommand {
            server: server.to_owned(),
            command: command.to_owned(),
            no_wait: true,
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.send_command(server, command)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn properties(&self, server: &str) -> Result<Vec<(String, String)>> {
        match self {
            Self::Local(m) => m.properties(server),
            Self::Remote(l) => {
                let map: std::collections::BTreeMap<String, String> =
                    l.call_typed(&Request::GetProperties {
                        server: server.to_owned(),
                    })?;
                Ok(map.into_iter().collect())
            }
        }
    }

    pub fn set_properties(&self, server: &str, changes: &[(String, String)]) -> Result<()> {
        let req = Request::SetProperties {
            server: server.to_owned(),
            properties: changes.iter().cloned().collect(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.set_properties(server, changes)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    /// Enregistre seulement ce qui diffère de `before` (les réglages lus avant l'édition) :
    /// un autre réglage changé ailleurs entre-temps est gardé.
    pub fn update_settings(&self, server: &str, before: &Settings, after: Settings) -> Result<()> {
        let memory = (after.memory != before.memory).then_some(after.memory);
        let req = Request::UpdateSettings {
            server: server.to_owned(),
            min_memory_mb: memory.map(Memory::min_mb),
            max_memory_mb: memory.map(Memory::max_mb),
            // Chemin vide = Java automatique.
            java_path: (after.java_path != before.java_path)
                .then(|| after.java_path.clone().unwrap_or_default()),
            jvm_args: (after.jvm_args != before.jvm_args).then(|| after.jvm_args.clone()),
            auto_restart: (after.auto_restart != before.auto_restart).then_some(after.auto_restart),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.change_settings(server, before, after)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn accept_eula(&self, server: &str) -> Result<()> {
        let req = Request::AcceptEula {
            server: server.to_owned(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.accept_eula(server)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn delete(&self, server: &str, delete_files: bool) -> Result<()> {
        let req = Request::DeleteServer {
            server: server.to_owned(),
            delete_files,
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.delete(server, delete_files)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn delete_backup(&self, server: &str, file: &str) -> Result<()> {
        let req = Request::DeleteBackup {
            server: server.to_owned(),
            file: file.to_owned(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.delete_backup(server, file)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn pin_backup(&self, server: &str, file: &str, pinned: bool) -> Result<()> {
        let req = Request::PinBackup {
            server: server.to_owned(),
            file: file.to_owned(),
            pinned,
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.pin_backup(server, file, pinned)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn schedule(&self, server: &str) -> Result<ScheduleView> {
        match self {
            Self::Local(m) => m.schedule(server),
            Self::Remote(l) => l.call_typed(&Request::ListSchedule {
                server: server.to_owned(),
            }),
        }
    }

    /// `seen` : le planning d'où viennent ces tâches ; refusé s'il a changé depuis.
    pub fn set_schedule(&self, server: &str, tasks: Vec<Task>, seen: &[Task]) -> Result<()> {
        let req = Request::SetSchedule {
            server: server.to_owned(),
            tasks: tasks.clone(),
            expected: Some(seen.to_vec()),
        };
        match self {
            Self::Local(m) => audited(m, &req, || {
                m.replace_schedule(server, tasks, Some(seen)).map(drop)
            }),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn run_task(&self, server: &str, task: &str) -> Result<()> {
        let req = Request::RunTask {
            server: server.to_owned(),
            task: task.to_owned(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.run_task_now(server, task)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn set_backup_policy(&self, server: &str, policy: BackupPolicy) -> Result<()> {
        let req = Request::SetBackupPolicy {
            server: server.to_owned(),
            keep: Some(policy.keep),
            on_stop: Some(policy.on_stop),
        };
        match self {
            Self::Local(m) => audited(m, &req, || {
                m.set_backup_policy(server, Some(policy.keep), Some(policy.on_stop))
                    .map(drop)
            }),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn player_overview(&self, server: &str) -> Result<mcsm_core::players::PlayerOverview> {
        match self {
            Self::Local(m) => m.player_overview(server),
            Self::Remote(link) => link.call_typed(&Request::PlayerOverview {
                server: server.to_owned(),
            }),
        }
    }

    pub fn player_history(&self, server: &str) -> Result<Vec<mcsm_core::players::PlayerEvent>> {
        match self {
            Self::Local(m) => m.player_history(server),
            Self::Remote(link) => link.call_typed(&Request::PlayerHistory {
                server: server.to_owned(),
            }),
        }
    }

    pub fn content(&self, server: &str) -> Result<Vec<ContentItem>> {
        match self {
            Self::Local(m) => m.content(server),
            Self::Remote(l) => l.call_typed(&Request::ListContent {
                server: server.to_owned(),
            }),
        }
    }

    pub fn set_content_enabled(&self, server: &str, file: &str, enabled: bool) -> Result<()> {
        let req = Request::SetContentEnabled {
            server: server.to_owned(),
            file: file.to_owned(),
            enabled,
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.set_content_enabled(server, file, enabled)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn remove_content(&self, server: &str, file: &str) -> Result<()> {
        let req = Request::RemoveContent {
            server: server.to_owned(),
            file: file.to_owned(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || m.remove_content(server, file)),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    pub fn search_content(&self, server: &str, query: &str) -> Result<Vec<Hit>> {
        match self {
            Self::Local(m) => m.search_content(server, query),
            Self::Remote(l) => l.call_typed(&Request::SearchContent {
                server: server.to_owned(),
                query: query.to_owned(),
            }),
        }
    }

    pub fn worlds(&self, server: &str) -> Result<Vec<mcsm_core::manager::WorldInfo>> {
        match self {
            Self::Local(m) => m.list_worlds(server),
            Self::Remote(l) => l.call_typed(&Request::ListWorlds {
                server: server.to_owned(),
            }),
        }
    }

    pub fn backups(&self, server: &str) -> Result<Vec<BackupInfo>> {
        match self {
            Self::Local(m) => m.backups(server),
            Self::Remote(l) => l.call_typed(&Request::ListBackups {
                server: server.to_owned(),
            }),
        }
    }

    pub fn javas(&self) -> Vec<JavaInstall> {
        match self {
            Self::Local(m) => m.javas(),
            Self::Remote(l) => l.call_typed(&Request::ListJava).unwrap_or_default(),
        }
    }

    pub fn jobs(&self) -> Vec<JobInfo> {
        match self {
            Self::Local(m) => m.jobs(),
            Self::Remote(l) => l.call_typed(&Request::ListJobs).unwrap_or_default(),
        }
    }

    /// Efface les tâches terminées.
    ///
    /// # Errors
    /// Hôte distant injoignable.
    pub fn clear_jobs(&self) -> Result<()> {
        match self {
            Self::Local(m) => {
                m.clear_finished_jobs();
                Ok(())
            }
            Self::Remote(l) => l.call(&Request::ClearJobs).map(drop),
        }
    }

    /// Relit les serveurs et les JVM.
    ///
    /// # Errors
    /// Hôte distant injoignable.
    pub fn rescan(&self) -> Result<()> {
        match self {
            Self::Local(m) => {
                m.rescan();
                Ok(())
            }
            Self::Remote(l) => l.call(&Request::Rescan).map(drop),
        }
    }

    pub fn metrics(&self, server: &str) -> Result<ServerMetrics> {
        match self {
            Self::Local(m) => m.metrics(server),
            Self::Remote(l) => l.call_typed(&Request::GetMetrics {
                server: server.to_owned(),
                detailed: true,
            }),
        }
    }

    pub fn topology(&self) -> Result<Vec<CpuInfo>> {
        match self {
            Self::Local(_) => Ok(topology::detect()),
            Self::Remote(l) => l.call_typed(&Request::CpuTopology),
        }
    }

    pub fn set_cpu(&self, server: &str, cores: Vec<u32>) -> Result<()> {
        let req = Request::SetCpuCores {
            server: server.to_owned(),
            cores: cores.clone(),
        };
        match self {
            Self::Local(m) => audited(m, &req, || {
                m.set_cpu(server, CpuAllocation::from_cores(cores))
            }),
            Self::Remote(l) => l.call(&req).map(drop),
        }
    }

    /// Importe un serveur existant (local uniquement : le chemin désigne ce PC).
    pub fn import_existing(
        &self,
        path: &std::path::Path,
        name: Option<&str>,
    ) -> Result<ServerSummary> {
        match self {
            Self::Local(m) => {
                let req = Request::ImportExisting {
                    path: path.to_path_buf(),
                    name: name.map(str::to_owned),
                };
                audited(m, &req, || m.import_existing(path, name))
            }
            Self::Remote(_) => Err(Error::Invalid(
                tr!(
                    "l'import d'un dossier existant se fait depuis l'hôte lui-même",
                    "importing an existing folder is done from the host itself"
                )
                .into(),
            )),
        }
    }

    /// Dossier local des sauvegardes (`None` à distance).
    pub fn local_backups_dir(&self, server: &str) -> Option<PathBuf> {
        match self {
            Self::Local(m) => Some(m.paths().backups_dir.join(server)),
            Self::Remote(_) => None,
        }
    }
}
