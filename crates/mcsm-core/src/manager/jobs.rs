//! Tâches de fond visibles dans l'interface.

use std::sync::Weak;
use std::sync::atomic::Ordering;

use super::{JobInfo, JobStatus, Manager, lock};
use crate::error::Result;

impl Manager {
    // ---------------------------------------------------------------- tâches

    pub(super) fn set_job(&self, id: u64, status: JobStatus) {
        if let Some(job) = lock(&self.jobs).iter_mut().find(|j| j.id == id) {
            job.status = status;
        }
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
