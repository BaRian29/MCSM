//! Linux : `/proc/<pid>/{stat,status,io,task/*}` et `/proc/stat`.

use std::collections::BTreeMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;

use super::{Process, Task};
use crate::metrics::procfs::{parse_io, parse_proc_stat, parse_status, parse_task_stat};

fn proc_path(pid: u32, rel: &str) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}/{rel}"))
}

fn read(pid: u32, rel: &str) -> Option<String> {
    std::fs::read_to_string(proc_path(pid, rel)).ok()
}

pub(in crate::metrics) fn process(pid: u32) -> Option<Process> {
    let (ticks, _) = parse_task_stat(&read(pid, "stat")?)?;
    let status = parse_status(&read(pid, "status")?);
    Some(Process { ticks, status })
}

pub(in crate::metrics) fn tasks(pid: u32) -> Option<Vec<Task>> {
    Some(
        std::fs::read_dir(proc_path(pid, "task"))
            .ok()?
            .flatten()
            .filter_map(|e| {
                let tid: u32 = e.file_name().to_string_lossy().parse().ok()?;
                let (ticks, cpu) =
                    parse_task_stat(&std::fs::read_to_string(e.path().join("stat")).ok()?)?;
                let comm = std::fs::read_to_string(e.path().join("comm"))
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                Some(Task {
                    tid,
                    ticks,
                    cpu,
                    comm,
                })
            })
            .collect(),
    )
}

pub(in crate::metrics) fn io(pid: u32) -> Option<(u64, u64)> {
    read(pid, "io").map(|t| parse_io(&t))
}

pub(in crate::metrics) fn cores() -> BTreeMap<u32, (u64, u64)> {
    std::fs::read_to_string("/proc/stat")
        .map(|t| parse_proc_stat(&t))
        .unwrap_or_default()
}

/// `/tmp` est partagé : seul un fichier `hsperfdata` appartenant au propriétaire du processus
/// est lu (un autre compte pourrait y déposer de fausses mesures ou un fichier énorme).
pub(in crate::metrics) fn hsperf_owner(pid: u32) -> Option<impl Fn(&Metadata) -> bool> {
    let owner = std::fs::metadata(proc_path(pid, "")).ok()?.uid();
    Some(move |m: &Metadata| m.uid() == owner)
}

/// Mémoire résidente (Kio) d'un processus.
#[must_use]
pub fn rss_kb(pid: u32) -> Option<u64> {
    read(pid, "status").map(|t| parse_status(&t).rss_kb)
}
