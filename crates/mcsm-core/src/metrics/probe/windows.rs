//! Windows : temps CPU (processus, threads, cœurs), mémoire de travail, E/S et affinité par
//! l'API Win32. Les temps Win32 (unités de 100 ns) sont ramenés en ticks de 10 ms.

use std::collections::BTreeMap;
use std::fs::Metadata;
use std::mem::size_of;

use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessorPerformanceInformation,
};
use windows_sys::Win32::Foundation::{FILETIME, LocalFree};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    GetProcessAffinityMask, GetProcessIoCounters, GetProcessTimes, GetThreadDescription,
    GetThreadTimes, IO_COUNTERS, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION;

use super::{Process, Task};
use crate::metrics::procfs::Status;
use crate::platform::windows::Handle;

/// Unités de 100 ns par tick de 10 ms.
const PER_TICK: u64 = 100_000;
/// Longueur maximale lue d'un nom de thread.
const MAX_NAME: usize = 256;
/// Processeurs logiques interrogés au plus (un groupe Windows en compte 64).
const MAX_CPUS: usize = 256;

const fn zero_time() -> FILETIME {
    FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }
}

fn hundred_ns(ft: FILETIME) -> u64 {
    u64::from(ft.dwHighDateTime).checked_shl(32).unwrap_or(0) | u64::from(ft.dwLowDateTime)
}

fn ticks(kernel: FILETIME, user: FILETIME) -> u64 {
    hundred_ns(kernel)
        .saturating_add(hundred_ns(user))
        .checked_div(PER_TICK)
        .unwrap_or(0)
}

fn open(pid: u32) -> Option<Handle> {
    Handle::process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
}

fn process_ticks(h: &Handle) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) =
        (zero_time(), zero_time(), zero_time(), zero_time());
    // SAFETY: poignée valide (droit de lecture des informations limitées) ; les quatre
    // pointeurs désignent des `FILETIME` locaux valides.
    let ok = unsafe {
        GetProcessTimes(
            h.raw(),
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    };
    (ok != 0).then(|| ticks(kernel, user))
}

fn working_set_kb(h: &Handle) -> Option<u64> {
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: poignée valide ; `counters` est une structure locale de `size` octets.
    let ok = unsafe { K32GetProcessMemoryInfo(h.raw(), &raw mut counters, size) };
    (ok != 0).then(|| u64::try_from(counters.WorkingSetSize).unwrap_or(0) / 1024)
}

fn allowed_cpus(h: &Handle) -> Vec<u32> {
    let (mut process, mut system) = (0_usize, 0_usize);
    // SAFETY: poignée valide ; deux entiers locaux en sortie.
    let ok = unsafe { GetProcessAffinityMask(h.raw(), &raw mut process, &raw mut system) };
    if ok == 0 {
        return Vec::new();
    }
    (0..usize::BITS)
        .filter(|bit| process.checked_shr(*bit).is_some_and(|v| v & 1 == 1))
        .collect()
}

/// Identifiants des threads de `pid` (instantané Toolhelp).
fn thread_ids(pid: u32) -> Option<Vec<u32>> {
    // SAFETY: aucun prérequis ; le résultat (`INVALID_HANDLE_VALUE` en cas d'échec) est vérifié.
    let snapshot = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
    let size = u32::try_from(size_of::<THREADENTRY32>()).ok()?;
    let mut entry = THREADENTRY32 {
        dwSize: size,
        ..Default::default()
    };
    let mut ids = Vec::new();
    // SAFETY: instantané valide ; `entry` est initialisée avec sa taille (`dwSize`).
    let mut more = unsafe { Thread32First(snapshot.raw(), &raw mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            ids.push(entry.th32ThreadID);
        }
        entry.dwSize = size;
        // SAFETY: comme ci-dessus.
        more = unsafe { Thread32Next(snapshot.raw(), &raw mut entry) } != 0;
    }
    Some(ids)
}

fn thread_ticks(h: &Handle) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) =
        (zero_time(), zero_time(), zero_time(), zero_time());
    // SAFETY: poignée de thread valide ; quatre `FILETIME` locaux en sortie.
    let ok = unsafe {
        GetThreadTimes(
            h.raw(),
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    };
    (ok != 0).then(|| ticks(kernel, user))
}

/// Nom du thread (`SetThreadDescription`), vide s'il n'en a pas.
fn description(h: &Handle) -> String {
    let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: poignée de thread valide ; `text` reçoit une chaîne allouée par le système.
    let status = unsafe { GetThreadDescription(h.raw(), &raw mut text) };
    if status < 0 || text.is_null() {
        return String::new();
    }
    let len = (0..MAX_NAME)
        // SAFETY: chaîne large terminée par un zéro : la lecture s'arrête au premier zéro,
        // et au plus à `MAX_NAME` caractères.
        .find(|&i| unsafe { *text.add(i) } == 0)
        .unwrap_or(MAX_NAME);
    // SAFETY: les `len` premiers caractères ont été lus ci-dessus sans dépasser la fin.
    let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: mémoire allouée par `GetThreadDescription`, à libérer par `LocalFree`, une fois.
    unsafe {
        LocalFree(text.cast());
    }
    name
}

pub(in crate::metrics) fn process(pid: u32) -> Option<Process> {
    let h = open(pid)?;
    Some(Process {
        ticks: process_ticks(&h)?,
        status: Status {
            rss_kb: working_set_kb(&h).unwrap_or(0),
            // Compté à partir des threads énumérés.
            threads: 0,
            cpus_allowed: allowed_cpus(&h),
        },
    })
}

pub(in crate::metrics) fn tasks(pid: u32) -> Option<Vec<Task>> {
    Some(
        thread_ids(pid)?
            .into_iter()
            .filter_map(|tid| {
                let h = Handle::thread(tid)?;
                Some(Task {
                    tid,
                    ticks: thread_ticks(&h)?,
                    cpu: None,
                    comm: description(&h),
                })
            })
            .collect(),
    )
}

/// Octets lus / écrits par le processus (toutes E/S : fichiers, mais aussi réseau et
/// périphériques, faute de compteur propre au disque).
pub(in crate::metrics) fn io(pid: u32) -> Option<(u64, u64)> {
    let h = open(pid)?;
    let mut counters = IO_COUNTERS::default();
    // SAFETY: poignée valide ; structure locale en sortie.
    let ok = unsafe { GetProcessIoCounters(h.raw(), &raw mut counters) };
    (ok != 0).then_some((counters.ReadTransferCount, counters.WriteTransferCount))
}

/// Temps (occupé, total) de chaque processeur logique du groupe courant.
pub(in crate::metrics) fn cores() -> BTreeMap<u32, (u64, u64)> {
    let mut info = vec![SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); MAX_CPUS];
    let Ok(bytes) = u32::try_from(
        size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>().saturating_mul(MAX_CPUS),
    ) else {
        return BTreeMap::new();
    };
    let mut written = 0_u32;
    // SAFETY: `info` offre `bytes` octets inscriptibles ; `written` est un entier local.
    let status = unsafe {
        NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            info.as_mut_ptr().cast(),
            bytes,
            &raw mut written,
        )
    };
    if status < 0 {
        return BTreeMap::new();
    }
    let count = usize::try_from(written)
        .unwrap_or(0)
        .checked_div(size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>())
        .unwrap_or(0);
    info.iter()
        .take(count)
        .enumerate()
        .filter_map(|(i, p)| {
            let cpu = u32::try_from(i).ok()?;
            // `KernelTime` inclut le temps d'inactivité.
            let total = u64::try_from(p.KernelTime)
                .unwrap_or(0)
                .saturating_add(u64::try_from(p.UserTime).unwrap_or(0));
            let busy = total.saturating_sub(u64::try_from(p.IdleTime).unwrap_or(0));
            Some((cpu, (busy, total)))
        })
        .collect()
}

/// `%TEMP%` est propre au compte (profil privé) : tout fichier `hsperfdata` qui s'y trouve
/// vient d'un processus de l'utilisateur.
pub(in crate::metrics) fn hsperf_owner(pid: u32) -> Option<impl Fn(&Metadata) -> bool> {
    open(pid).map(|_| |_: &Metadata| true)
}

/// Mémoire de travail (Kio) d'un processus.
#[must_use]
pub fn rss_kb(pid: u32) -> Option<u64> {
    working_set_kb(&open(pid)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_filetimes_to_ticks() {
        let ft = |v: u64| FILETIME {
            dwLowDateTime: u32::try_from(v & 0xFFFF_FFFF).unwrap_or(0),
            dwHighDateTime: u32::try_from(v >> 32).unwrap_or(0),
        };
        // 1 s noyau + 2 s utilisateur = 300 ticks de 10 ms.
        assert_eq!(ticks(ft(10_000_000), ft(20_000_000)), 300);
        assert_eq!(hundred_ns(ft(1 << 40)), 1 << 40);
    }
}
