//! Échantillonnage des ressources et allocation CPU.

use crate::trf;
use std::collections::HashMap;
use std::process::Command;
use std::sync::Weak;
use std::time::{Duration, Instant};

use super::{Manager, Runtime, ServerMetrics, lock};
use crate::error::{Error, Result};
use crate::metrics;
use crate::model::{CpuAllocation, Stream};
use crate::registry;
use crate::topology;

/// La date et la mesure disparaissent ensemble quand le serveur est retiré.
pub(super) struct StorageSample {
    at: Instant,
    usage: metrics::Storage,
}

/// Processus dont MCSM mesure et épingle les ressources. `horizon-server run` n'est qu'un
/// superviseur : le jeu tourne dans son processus enfant (`horizon-client`).
pub(super) fn measured_pid(config: &crate::model::ServerConfig, pid: u32) -> u32 {
    if !matches!(config.flavor, crate::model::Flavor::Horizon { .. }) {
        return pid;
    }
    let children =
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    let children: Vec<u32> = children
        .split_whitespace()
        .filter_map(|c| c.parse().ok())
        .collect();
    let comm = |p: u32| std::fs::read_to_string(format!("/proc/{p}/comm")).unwrap_or_default();
    children
        .iter()
        .copied()
        .find(|c| comm(*c).trim() == "horizon-client")
        .or_else(|| children.first().copied())
        .unwrap_or(pid)
}

impl Manager {
    /// Thread d'échantillonnage des ressources (toutes les 2 s ; stockage toutes les 2 min).
    pub(super) fn spawn_sampler(&self) {
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            loop {
                let Some(m) = me.upgrade() else { return };
                m.sample_all();
                m.sample_storage();
                drop(m);
                std::thread::sleep(metrics::SAMPLE_INTERVAL);
            }
        });
    }

    fn sample_storage(&self) {
        let due = {
            let registry = lock(&self.registry);
            let storage = lock(&self.storage);
            registry
                .iter()
                .find(|(id, _)| {
                    storage
                        .get(*id)
                        .is_none_or(|sample| sample.at.elapsed() > Duration::from_secs(120))
                })
                .map(|(id, entry)| (id.clone(), entry.dir.clone()))
        };
        let Some((id, dir)) = due else { return };
        // Le parcours du disque peut être long. Relâcher les verrous, puis vérifier
        // que le serveur n'a pas été retiré ou remplacé entre-temps.
        let usage = metrics::storage(&dir, &self.backup_dir(&id));
        let registry = lock(&self.registry);
        if registry
            .resolve(&id.0)
            .is_ok_and(|(key, entry)| key == &id && entry.dir == dir)
        {
            lock(&self.storage).insert(
                id,
                StorageSample {
                    at: Instant::now(),
                    usage,
                },
            );
        }
        drop(registry);
    }

    pub(super) fn sample_all(&self) {
        let running: HashMap<_, _> = {
            lock(&self.registry)
                .iter()
                .filter_map(|(id, e)| {
                    let pid = measured_pid(&e.config, self.read_runtime(id, Runtime::pid)?);
                    // Le chemin Java ne sert qu'à créer un nouveau suivi (jcmd).
                    let known = lock(&self.trackers).get(id).is_some_and(|t| t.pid() == pid);
                    let java = if known {
                        None
                    } else {
                        self.java_for(&e.config).ok()
                    };
                    Some((id.clone(), (pid, java)))
                })
                .collect()
        };
        let mut trackers = lock(&self.trackers);
        trackers.retain(|id, t| running.get(id).is_some_and(|(pid, _)| *pid == t.pid()));
        let fresh: HashMap<_, _> = running
            .into_iter()
            .filter_map(|(id, (pid, java))| {
                let tracker = trackers
                    .entry(id.clone())
                    .or_insert_with(|| metrics::Tracker::new(pid, java));
                tracker.sample().map(|sample| (id, sample))
            })
            .collect();
        drop(trackers);
        *lock(&self.live) = fresh;
        self.notify();
    }

    /// Ressources allouées et consommées par un serveur.
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn metrics(&self, key: &str) -> Result<ServerMetrics> {
        let (id, entry) = self.entry(key)?;
        let live = lock(&self.live).get(&id).cloned();
        let started = self.read_runtime(&id, |rt| rt.started_at);
        let findings = live.as_ref().map_or_else(Vec::new, |l| {
            metrics::diagnose(
                l,
                entry.config.flavor.kind().game(),
                entry.config.memory.max_mb(),
                started.map(|s| s.elapsed().as_secs()),
            )
        });
        let storage = lock(&self.storage).get(&id).map(|s| s.usage.clone());
        Ok(ServerMetrics {
            live,
            storage,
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
        self.ensure_not_restoring(&id)?;
        entry.config.cpu = cpu;
        registry::save_config(&entry.dir, &entry.config)?;
        if let Some(e) = lock(&self.registry).get_mut(&id) {
            e.config.cpu = entry.config.cpu.clone();
        }
        if let Some(pid) = self
            .read_runtime(&id, Runtime::pid)
            .map(|pid| measured_pid(&entry.config, pid))
        {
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

#[cfg(test)]
mod tests {

    #[test]
    fn reused_server_id_gets_a_fresh_storage_sample() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        m.sample_storage();
        let before = m.metrics("test").unwrap().storage.unwrap().total_bytes;
        m.delete("test", false).unwrap();
        std::fs::write(dir.join("data"), [1_u8; 1024]).unwrap();
        m.import_existing(&dir, None).unwrap();
        m.sample_storage();
        let after = m.metrics("test").unwrap().storage;
        assert_eq!(
            after.map(|s| s.total_bytes),
            Some(before.saturating_add(1024))
        );
    }
}
