//! Échantillonnage des ressources et allocation CPU.

use crate::trf;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Weak;
use std::time::{Duration, Instant};

use super::{Manager, ServerMetrics, lock};
use crate::error::{Error, Result};
use crate::metrics;
use crate::model::{CpuAllocation, ServerId, Stream};
use crate::registry;
use crate::topology;

impl Manager {
    /// Thread d'échantillonnage des ressources (toutes les 2 s ; stockage toutes les 2 min).
    pub(super) fn spawn_sampler(&self) {
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let mut storage_at: HashMap<ServerId, Instant> = HashMap::new();
            loop {
                let Some(m) = me.upgrade() else { return };
                m.sample_all();
                let due = lock(&m.registry)
                    .iter()
                    .find(|(id, _)| {
                        storage_at
                            .get(*id)
                            .is_none_or(|t| t.elapsed() > Duration::from_secs(120))
                    })
                    .map(|(id, e)| (id.clone(), e.dir.clone()));
                if let Some((id, dir)) = due {
                    let usage = metrics::storage(&dir, &m.backup_dir(&id));
                    lock(&m.storage).insert(id.clone(), usage);
                    storage_at.insert(id, Instant::now());
                }
                drop(m);
                std::thread::sleep(metrics::SAMPLE_INTERVAL);
            }
        });
    }

    pub(super) fn sample_all(&self) {
        let running: Vec<(ServerId, u32, Option<PathBuf>)> = {
            lock(&self.registry)
                .iter()
                .filter_map(|(id, e)| {
                    let pid = self.snapshot(id).pid?;
                    // Le chemin Java ne sert qu'à créer un nouveau suivi (jcmd).
                    let known = lock(&self.trackers).get(id).is_some_and(|t| t.pid() == pid);
                    Some((
                        id.clone(),
                        pid,
                        (!known).then(|| self.java_for(&e.config).ok()).flatten(),
                    ))
                })
                .collect()
        };
        let mut trackers = lock(&self.trackers);
        trackers.retain(|id, t| {
            running
                .iter()
                .any(|(rid, pid, _)| rid == id && *pid == t.pid())
        });
        let fresh: Vec<(ServerId, Option<metrics::Live>)> = running
            .into_iter()
            .map(|(id, pid, java)| {
                let tracker = trackers
                    .entry(id.clone())
                    .or_insert_with(|| metrics::Tracker::new(pid, java));
                (id, tracker.sample())
            })
            .collect();
        drop(trackers);
        let mut live = lock(&self.live);
        live.clear();
        live.extend(fresh.into_iter().filter_map(|(id, l)| l.map(|l| (id, l))));
        drop(live);
        self.notify();
    }

    /// Ressources allouées et consommées par un serveur.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn metrics(&self, key: &str) -> Result<ServerMetrics> {
        let (id, entry) = self.entry(key)?;
        let live = lock(&self.live).get(&id).cloned();
        let started = self.snapshot(&id).started_at;
        let findings = live.as_ref().map_or_else(Vec::new, |l| {
            metrics::diagnose(
                l,
                entry.config.flavor.kind().game(),
                entry.config.memory.max_mb(),
                started.map(|s| s.elapsed().as_secs()),
            )
        });
        Ok(ServerMetrics {
            live,
            storage: lock(&self.storage).get(&id).cloned(),
            findings,
            memory: entry.config.memory,
            cpu: entry.config.cpu,
            online_cpus: topology::online(),
        })
    }

    /// Change les cœurs alloués ; appliqué immédiatement si le serveur tourne.
    ///
    /// # Errors
    /// Cœur inexistant, serveur inconnu ou échec de `taskset`.
    pub fn set_cpu(&self, key: &str, cpu: CpuAllocation) -> Result<()> {
        let online = topology::online();
        if let Some(bad) = cpu
            .cores()
            .and_then(|c| c.iter().find(|x| !online.contains(x)))
        {
            return Err(Error::Invalid(trf!(
                "le processeur {bad} n'existe pas (disponibles : {})",
                "processor {bad} does not exist (available: {})",
                topology::format_cpu_list(&online)
            )));
        }
        let (id, mut entry) = self.entry(key)?;
        entry.config.cpu = cpu;
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config.cpu = entry.config.cpu.clone();
        }
        if let Some(pid) = self.snapshot(&id).pid {
            let list = topology::format_cpu_list(entry.config.cpu.cores().unwrap_or(&online));
            let out = Command::new("taskset")
                .args(["-a", "-p", "-c", &list, &pid.to_string()])
                .output()
                .map_err(|e| Error::Invalid(format!("taskset : {e}")))?;
            if !out.status.success() {
                return Err(Error::Invalid(format!(
                    "taskset : {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            lock(&self.runtime(&id)).push(
                Stream::Mcsm,
                trf!("⚙ Cœurs alloués : {list}", "⚙ Allocated cores: {list}"),
            );
        }
        self.notify();
        Ok(())
    }
}
