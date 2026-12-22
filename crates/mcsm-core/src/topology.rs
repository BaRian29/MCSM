//! Topologie CPU de la machine (cœurs physiques, SMT, groupes de cache L3, cœurs P/E).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Nature d'un processeur logique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreKind {
    Standard,
    /// Cœur performance (Intel hybride).
    Performance,
    /// Cœur efficacité (Intel hybride) : à éviter pour le thread principal.
    Efficiency,
    /// CCD avec 3D V-Cache (AMD X3D) : idéal pour Minecraft.
    VCache,
}

impl CoreKind {
    /// Libellé court.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "",
            Self::Performance => "P",
            Self::Efficiency => "E",
            Self::VCache => "3D",
        }
    }
}

/// Un processeur logique (ce que voit `taskset`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuInfo {
    pub cpu: u32,
    pub core_id: u32,
    pub package: u32,
    /// Processeurs logiques partageant le même cœur physique (SMT).
    pub siblings: Vec<u32>,
    /// Plus petit processeur partageant le même cache L3 (identifie un CCD / cluster).
    pub l3_group: Option<u32>,
    pub l3_kb: Option<u64>,
    pub max_mhz: Option<u32>,
    pub kind: CoreKind,
}

/// Analyse une liste de processeurs Linux (`0-3,8,10-11`).
#[must_use]
pub fn parse_cpu_list(text: &str) -> Vec<u32> {
    let mut out: Vec<u32> = text
        .trim()
        .split(',')
        .filter(|p| !p.is_empty())
        .flat_map(|part| {
            let (a, b) = part.split_once('-').unwrap_or((part, part));
            match (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                (Ok(a), Ok(b)) if a <= b && b.saturating_sub(a) < 4096 => (a..=b).collect(),
                _ => Vec::new(),
            }
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Formate une liste de processeurs de façon compacte (`0-3,8`).
#[must_use]
pub fn format_cpu_list(cpus: &[u32]) -> String {
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for c in sorted {
        match ranges.last_mut() {
            Some((_, end)) if end.checked_add(1) == Some(c) => *end = c,
            _ => ranges.push((c, c)),
        }
    }
    ranges
        .iter()
        .map(|(a, b)| {
            if a == b {
                a.to_string()
            } else {
                format!("{a}-{b}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Taille d'un cache sysfs (`32768K`, `96M`) en Kio.
#[must_use]
pub fn parse_cache_size(text: &str) -> Option<u64> {
    let t = text.trim();
    let (num, mult) = t
        .strip_suffix('K')
        .map(|n| (n, 1_u64))
        .or_else(|| t.strip_suffix('M').map(|n| (n, 1024)))
        .unwrap_or((t, 1));
    num.parse::<u64>().ok().and_then(|n| n.checked_mul(mult))
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn read_u32(path: &Path) -> Option<u32> {
    read(path)?.trim().parse().ok()
}

/// Processeurs logiques en ligne.
#[must_use]
pub fn online() -> Vec<u32> {
    read(Path::new("/sys/devices/system/cpu/online"))
        .map(|t| parse_cpu_list(&t))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| {
            let n = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
            (0..u32::try_from(n).unwrap_or(1)).collect()
        })
}

/// Processeurs par cache L3 (CCD / cluster), dans l'ordre de la topologie. Chaque groupe
/// n'apparaît qu'une fois, même quand ses numéros ne se suivent pas (0-7 et 16-23).
#[must_use]
pub fn l3_groups(topo: &[CpuInfo]) -> Vec<(Option<u32>, Vec<&CpuInfo>)> {
    let mut groups: Vec<(Option<u32>, Vec<&CpuInfo>)> = Vec::new();
    for cpu in topo {
        if let Some((_, members)) = groups.iter_mut().find(|(g, _)| *g == cpu.l3_group) {
            members.push(cpu);
        } else {
            groups.push((cpu.l3_group, vec![cpu]));
        }
    }
    groups
}

/// Détecte la topologie.
#[must_use]
pub fn detect() -> Vec<CpuInfo> {
    let base = Path::new("/sys/devices/system/cpu");
    let p_cores = read(Path::new("/sys/devices/cpu_core/cpus")).map(|t| parse_cpu_list(&t));
    let e_cores = read(Path::new("/sys/devices/cpu_atom/cpus")).map(|t| parse_cpu_list(&t));
    online()
        .into_iter()
        .map(|cpu| {
            let dir = base.join(format!("cpu{cpu}"));
            let l3_list =
                read(&dir.join("cache/index3/shared_cpu_list")).map(|t| parse_cpu_list(&t));
            let l3_kb = read(&dir.join("cache/index3/size")).and_then(|t| parse_cache_size(&t));
            let kind = if e_cores.as_ref().is_some_and(|l| l.contains(&cpu)) {
                CoreKind::Efficiency
            } else if p_cores.as_ref().is_some_and(|l| l.contains(&cpu)) {
                CoreKind::Performance
            } else if l3_kb.is_some_and(|kb| kb >= 64 * 1024) {
                CoreKind::VCache
            } else {
                CoreKind::Standard
            };
            CpuInfo {
                cpu,
                core_id: read_u32(&dir.join("topology/core_id")).unwrap_or(cpu),
                package: read_u32(&dir.join("topology/physical_package_id")).unwrap_or(0),
                siblings: read(&dir.join("topology/thread_siblings_list"))
                    .map_or_else(|| vec![cpu], |t| parse_cpu_list(&t)),
                l3_group: l3_list.and_then(|l| l.first().copied()),
                l3_kb,
                max_mhz: read_u32(&dir.join("cpufreq/cpuinfo_max_freq")).map(|khz| khz / 1000),
                kind,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_lists_round_trip() {
        assert_eq!(parse_cpu_list("0-3,8,10-11\n"), [0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(parse_cpu_list("5"), [5]);
        assert_eq!(parse_cpu_list("3-1"), Vec::<u32>::new());
        assert_eq!(format_cpu_list(&[11, 0, 1, 2, 3, 8, 10]), "0-3,8,10-11");
        assert_eq!(format_cpu_list(&[]), "");
    }

    #[test]
    fn cache_sizes() {
        assert_eq!(parse_cache_size("32768K"), Some(32768));
        assert_eq!(parse_cache_size("96M\n"), Some(98304));
    }

    #[test]
    fn a_cache_group_split_by_smt_numbering_is_listed_once() {
        let topo: Vec<CpuInfo> = [0, 1, 0, 1]
            .into_iter()
            .zip(0..)
            .map(|(group, cpu)| CpuInfo {
                l3_group: Some(group),
                cpu,
                ..detect().swap_remove(0)
            })
            .collect();
        let groups: Vec<(Option<u32>, Vec<u32>)> = l3_groups(&topo)
            .into_iter()
            .map(|(g, cpus)| (g, cpus.iter().map(|c| c.cpu).collect()))
            .collect();
        assert_eq!(groups, [(Some(0), vec![0, 2]), (Some(1), vec![1, 3])]);
    }
}
