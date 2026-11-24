//! Lecture brute des compteurs du système : `/proc` sous Linux, API Win32 sous Windows.
//!
//! Les temps CPU sont exprimés en *ticks* de 10 ms (`USER_HZ` = 100, l'unité de `/proc`).

#[cfg(not(windows))]
mod linux;
#[cfg(not(windows))]
use linux as imp;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

pub use imp::rss_kb;
pub(super) use imp::{cores, hsperf_owner, io, process, tasks};

use super::procfs::Status;

/// Compteurs d'un processus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Process {
    /// Temps CPU cumulé (utilisateur + système), en ticks.
    pub ticks: u64,
    pub status: Status,
}

/// Compteurs d'un thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Task {
    pub tid: u32,
    /// Temps CPU cumulé, en ticks.
    pub ticks: u64,
    /// Dernier processeur logique utilisé (inconnu sous Windows).
    pub cpu: Option<u32>,
    /// Nom vu par le système (`comm` sous Linux, description du thread sous Windows) ;
    /// vide s'il est inconnu (le vrai nom vient alors du vidage `jcmd Thread.print`).
    pub comm: String,
}
