//! Travail en arrière-plan : le réseau ne bloque jamais l'interface.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::Context;

type Slot<T, E> = Arc<Mutex<Option<Result<T, E>>>>;

/// Calcul en cours dans un thread (ou rien).
pub struct Task<T, E = String>(Option<Slot<T, E>>);

impl<T, E> Default for Task<T, E> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Send + 'static, E: Send + 'static> Task<T, E> {
    /// Lance `f` dans un thread ; l'interface est redessinée dès qu'il se termine.
    pub fn spawn(ctx: &Context, f: impl FnOnce() -> Result<T, E> + Send + 'static) -> Self {
        let slot: Slot<T, E> = Arc::new(Mutex::new(None));
        let out = Arc::clone(&slot);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = f();
            *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
            ctx.request_repaint();
        });
        Self(Some(slot))
    }

    /// Un calcul est-il en cours ?
    pub const fn is_running(&self) -> bool {
        self.0.is_some()
    }

    /// Résultat, s'il est arrivé (la tâche redevient vide).
    pub fn take(&mut self) -> Option<Result<T, E>> {
        let result = self
            .0
            .as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).take());
        if result.is_some() {
            self.0 = None;
        }
        result
    }
}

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
    /// Rechargée toutes les `period`.
    pub const fn every(period: Duration) -> Self {
        Self {
            value: None,
            error: None,
            fetch: Task(None),
            fetched: None,
            period: Some(period),
        }
    }

    /// Chargée à la demande.
    pub const fn once() -> Self {
        Self {
            value: None,
            error: None,
            fetch: Task(None),
            fetched: None,
            period: None,
        }
    }

    /// Récupère le dernier résultat et relance le chargement s'il est dû.
    pub fn tick(&mut self, ctx: &Context, f: impl FnOnce() -> Result<T, E> + Send + 'static) {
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
        if due {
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
