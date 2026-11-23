//! Outils de synchronisation partagés.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Verrouille un mutex en ignorant l'empoisonnement : un fil qui a paniqué en tenant le
/// verrou laisse un état cohérent ligne à ligne, et un serveur ne doit pas devenir
/// inutilisable pour autant.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
