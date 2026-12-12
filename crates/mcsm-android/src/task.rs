//! Travail en arrière-plan : le réseau ne bloque jamais l'interface.

pub use mcsm_widgets::Task;
use std::time::{Duration, Instant};

use egui::Context;

/// Donnée de l'hôte gardée à l'écran pendant qu'on la recharge.
pub struct Live<T, E = String> {
    value: Option<T>,
    error: Option<E>,
    fetch: Task<T, E>,
    fetched: Option<Instant>,
    /// `None` : chargée une fois, puis seulement après [`Live::invalidate`].
    period: Option<Duration>,
}

impl<T: Send + 'static, E: Send + 'static> Live<T, E> {
    /// Simule une réponse déjà reçue de l'hôte pour les tests d'interface.
    #[cfg(test)]
    pub fn loaded(value: T) -> Self {
        Self {
            value: Some(value),
            fetched: Some(Instant::now()),
            ..Self::once()
        }
    }

    /// Rechargée toutes les `period`.
    pub const fn every(period: Duration) -> Self {
        Self {
            value: None,
            error: None,
            fetch: Task::idle(),
            fetched: None,
            period: Some(period),
        }
    }

    /// Chargée à la demande.
    pub const fn once() -> Self {
        Self {
            value: None,
            error: None,
            fetch: Task::idle(),
            fetched: None,
            period: None,
        }
    }

    /// Récupère le dernier résultat et relance le chargement s'il est dû.
    pub fn tick(&mut self, ctx: &Context, f: impl FnOnce() -> Result<T, E> + Send + 'static) {
        self.tick_lazy(ctx, || Some(f));
    }

    /// Ne construit la requête que si elle est due. Si la connexion est occupée,
    /// la prochaine image réévaluera la sélection courante sans mettre de fil en attente.
    pub fn tick_lazy<F>(&mut self, ctx: &Context, build: impl FnOnce() -> Option<F>)
    where
        F: FnOnce() -> Result<T, E> + Send + 'static,
    {
        match self.fetch.take() {
            Some(Ok(v)) => {
                self.value = Some(v);
                self.error = None;
            }
            Some(Err(e)) => self.error = Some(e),
            None => {}
        }
        let due = !self.fetch.is_running()
            && self
                .fetched
                .is_none_or(|t| self.period.is_some_and(|p| t.elapsed() >= p));
        if due && let Some(f) = build() {
            self.fetched = Some(Instant::now());
            self.fetch = Task::spawn(ctx, f);
        }
        if let Some(p) = self.period {
            ctx.request_repaint_after(p);
        }
    }

    /// Force un rechargement au prochain [`Live::tick`].
    pub const fn invalidate(&mut self) {
        self.fetched = None;
    }

    pub const fn value(&self) -> Option<&T> {
        self.value.as_ref()
    }

    pub const fn error(&self) -> Option<&E> {
        self.error.as_ref()
    }

    pub const fn is_loading(&self) -> bool {
        self.fetch.is_running()
    }
}
