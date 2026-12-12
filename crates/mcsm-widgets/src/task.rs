//! Calcul de fond avec réveil de l'interface à la fin.
use egui::Context;
use std::sync::{Arc, Mutex, PoisonError};

type Slot<T, E> = Arc<Mutex<Option<Result<T, E>>>>;

/// Calcul en cours dans un thread (ou rien).
pub struct Task<T, E = String>(Option<Slot<T, E>>);

impl<T, E> Default for Task<T, E> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Send + 'static, E: Send + 'static> Task<T, E> {
    /// Aucune tâche en cours.
    #[must_use]
    pub const fn idle() -> Self {
        Self(None)
    }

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
    #[must_use]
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
