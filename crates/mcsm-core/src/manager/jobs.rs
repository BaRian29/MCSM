//! Tâches de fond visibles dans l'interface.

use std::sync::Weak;
use std::sync::atomic::Ordering;

use super::{JobInfo, JobStatus, Manager, lock};
use crate::error::Result;

/// Tâches terminées conservées au plus.
const MAX_FINISHED_JOBS: usize = 20;

impl Manager {
    // ---------------------------------------------------------------- tâches

    pub(super) fn set_job(&self, id: u64, status: JobStatus) {
        let finished = !matches!(status, JobStatus::Running { .. });
        let mut jobs = lock(&self.jobs);
        if let Some(job) = jobs.iter_mut().find(|j| j.id == id) {
            job.status = status;
        }
        if finished {
            prune_finished(&mut jobs);
        }
        drop(jobs);
        self.notify();
    }

    pub(super) fn new_job(&self, title: String) -> u64 {
        let id = self.next_job.fetch_add(1, Ordering::Relaxed);
        lock(&self.jobs).push(JobInfo {
            id,
            title,
            status: JobStatus::Running {
                step: "En attente".into(),
            },
        });
        self.notify();
        id
    }

    /// Exécute `f` dans un thread en publiant sa progression comme tâche.
    pub fn spawn_job<F>(&self, title: impl Into<String>, f: F) -> u64
    where
        F: FnOnce(&Self, &dyn Fn(&str)) -> Result<String> + Send + 'static,
    {
        let id = self.new_job(title.into());
        let me = Weak::clone(&self.me);
        std::thread::spawn(move || {
            let Some(manager) = me.upgrade() else { return };
            let step = |s: &str| manager.set_job(id, JobStatus::Running { step: s.to_owned() });
            let status = match f(&manager, &step) {
                Ok(message) => JobStatus::Done { message },
                Err(e) => JobStatus::Failed {
                    error: e.to_string(),
                },
            };
            manager.set_job(id, status);
        });
        id
    }

    /// Exécute `f` dans le thread courant en la publiant comme tâche (appels de Claude).
    ///
    /// # Errors
    /// Celles de `f`.
    pub fn tracked<T>(
        &self,
        title: impl Into<String>,
        f: impl FnOnce(&dyn Fn(&str)) -> Result<T>,
    ) -> Result<T> {
        let id = self.new_job(title.into());
        let step = |s: &str| self.set_job(id, JobStatus::Running { step: s.to_owned() });
        let result = f(&step);
        self.set_job(
            id,
            match &result {
                Ok(_) => JobStatus::Done {
                    message: "Terminé".into(),
                },
                Err(e) => JobStatus::Failed {
                    error: e.to_string(),
                },
            },
        );
        result
    }

    /// Tâches connues.
    #[must_use]
    pub fn jobs(&self) -> Vec<JobInfo> {
        lock(&self.jobs).clone()
    }

    /// Oublie les tâches terminées.
    pub fn clear_finished_jobs(&self) {
        lock(&self.jobs).retain(|j| matches!(j.status, JobStatus::Running { .. }));
    }
}

/// Ne garde que les [`MAX_FINISHED_JOBS`] dernières tâches terminées (les appels de Claude
/// en créent une par outil long).
fn prune_finished(jobs: &mut Vec<JobInfo>) {
    let is_done = |j: &JobInfo| !matches!(j.status, JobStatus::Running { .. });
    let mut excess = jobs
        .iter()
        .filter(|j| is_done(j))
        .count()
        .saturating_sub(MAX_FINISHED_JOBS);
    jobs.retain(|j| {
        let drop_it = excess > 0 && is_done(j);
        excess = excess.saturating_sub(usize::from(drop_it));
        !drop_it
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_running_and_latest_finished_jobs() {
        let job = |id: u64, running: bool| JobInfo {
            id,
            title: String::new(),
            status: if running {
                JobStatus::Running {
                    step: String::new(),
                }
            } else {
                JobStatus::Done {
                    message: String::new(),
                }
            },
        };
        let mut jobs: Vec<JobInfo> = (0..30).map(|i| job(i, i == 3)).collect();
        prune_finished(&mut jobs);
        assert_eq!(jobs.len(), MAX_FINISHED_JOBS + 1);
        assert!(jobs.iter().any(|j| j.id == 3));
        assert_eq!(jobs.last().map(|j| j.id), Some(29));
    }
}
