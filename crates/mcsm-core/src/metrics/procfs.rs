//! Analyse des fichiers `/proc` (fonctions pures).

use std::collections::BTreeMap;

use crate::topology::parse_cpu_list;

/// Ticks CPU cumulés (`utime + stime`) et dernier processeur utilisé, depuis une ligne `stat`.
#[must_use]
pub fn parse_task_stat(text: &str) -> Option<(u64, Option<u32>)> {
    // Le nom (champ 2) peut contenir des espaces : on repart après la dernière parenthèse.
    let (_, rest) = text.rsplit_once(')')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    let processor = fields.get(36).and_then(|p| p.parse().ok());
    Some((utime.saturating_add(stime), processor))
}

/// Informations de `/proc/<pid>/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub rss_kb: u64,
    pub threads: u32,
    pub cpus_allowed: Vec<u32>,
}

/// Analyse `/proc/<pid>/status`.
#[must_use]
pub fn parse_status(text: &str) -> Status {
    text.lines().fold(Status::default(), |mut s, line| {
        let value = |prefix: &str| line.strip_prefix(prefix).map(str::trim);
        if let Some(v) = value("VmRSS:") {
            s.rss_kb = v
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        } else if let Some(v) = value("Threads:") {
            s.threads = v.parse().unwrap_or(0);
        } else if let Some(v) = value("Cpus_allowed_list:") {
            s.cpus_allowed = parse_cpu_list(v);
        }
        s
    })
}

/// Octets lus/écrits sur disque (`/proc/<pid>/io`).
#[must_use]
pub fn parse_io(text: &str) -> (u64, u64) {
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    };
    (get("read_bytes:"), get("write_bytes:"))
}

/// Temps d'un processeur logique (`/proc/stat`) : (occupé, total) en ticks.
#[must_use]
pub fn parse_proc_stat(text: &str) -> BTreeMap<u32, (u64, u64)> {
    text.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("cpu")?;
            let (id, values) = rest.split_once(' ')?;
            let cpu: u32 = id.parse().ok()?;
            let nums: Vec<u64> = values
                .split_whitespace()
                .filter_map(|v| v.parse().ok())
                .collect();
            let total = nums.iter().take(8).fold(0_u64, |a, b| a.saturating_add(*b));
            let idle = nums
                .get(3)
                .copied()
                .unwrap_or(0)
                .saturating_add(nums.get(4).copied().unwrap_or(0));
            Some((cpu, (total.saturating_sub(idle), total)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_files() {
        let stat = "1234 (Server thread) S 1 2 3 4 5 6 7 8 9 10 250 50 0 0 20 0 45 0 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7 0";
        assert_eq!(parse_task_stat(stat), Some((300, Some(7))));
        let status = "Name:\tjava\nThreads:\t45\nVmRSS:\t 2048000 kB\nCpus_allowed_list:\t2-5,8\n";
        let s = parse_status(status);
        assert_eq!((s.rss_kb, s.threads), (2_048_000, 45));
        assert_eq!(s.cpus_allowed, [2, 3, 4, 5, 8]);
        assert_eq!(
            parse_io("rchar: 1\nread_bytes: 4096\nwrite_bytes: 8192\n"),
            (4096, 8192)
        );
        let ps = parse_proc_stat("cpu  10 0 10 80 0 0 0 0\ncpu0 5 0 5 40 10 0 0 0 0 0\n");
        assert_eq!(ps.get(&0), Some(&(10, 60)));
        assert!(!ps.contains_key(&u32::MAX));
    }
}
