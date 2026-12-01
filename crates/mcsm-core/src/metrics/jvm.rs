//! Mesures JVM : compteurs `hsperfdata` (lecture passive) et `jcmd` (heap, vidage de
//! threads), avec délai maximal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{i64_to_f64, proc_path};

/// Valeur d'un compteur hsperf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Counter {
    Long(i64),
    Text(String),
}

fn read_i32(bytes: &[u8], at: usize, little: bool) -> Option<i32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if little {
        i32::from_le_bytes(raw)
    } else {
        i32::from_be_bytes(raw)
    })
}

fn read_i64(bytes: &[u8], at: usize, little: bool) -> Option<i64> {
    let raw: [u8; 8] = bytes.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(if little {
        i64::from_le_bytes(raw)
    } else {
        i64::from_be_bytes(raw)
    })
}

fn idx(v: i32) -> Option<usize> {
    usize::try_from(v).ok()
}

/// Analyse un fichier `hsperfdata` (format `PerfData` v2 de `HotSpot`).
#[must_use]
pub fn parse_hsperf(bytes: &[u8]) -> BTreeMap<String, Counter> {
    let mut out = BTreeMap::new();
    if bytes.get(..4) != Some(&[0xca, 0xfe, 0xc0, 0xc0]) {
        return out;
    }
    let little = bytes.get(4) == Some(&1);
    let (Some(mut at), Some(count)) = (
        read_i32(bytes, 24, little).and_then(idx),
        read_i32(bytes, 28, little).and_then(idx),
    ) else {
        return out;
    };
    for _ in 0..count {
        let entry = || -> Option<(usize, String, Counter)> {
            let len = read_i32(bytes, at, little).and_then(idx)?;
            let name_off = read_i32(bytes, at.checked_add(4)?, little).and_then(idx)?;
            let vector_len = read_i32(bytes, at.checked_add(8)?, little)?;
            let data_type = *bytes.get(at.checked_add(12)?)?;
            let data_off = read_i32(bytes, at.checked_add(16)?, little).and_then(idx)?;
            let name_start = at.checked_add(name_off)?;
            let name_end = bytes
                .get(name_start..)?
                .iter()
                .position(|b| *b == 0)?
                .checked_add(name_start)?;
            let name = String::from_utf8_lossy(bytes.get(name_start..name_end)?).into_owned();
            let data_at = at.checked_add(data_off)?;
            let value = match (data_type, vector_len) {
                (b'J', 0) => Counter::Long(read_i64(bytes, data_at, little)?),
                (b'B', n) if n > 0 => {
                    let raw = bytes.get(data_at..data_at.checked_add(idx(n)?)?)?;
                    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
                    Counter::Text(String::from_utf8_lossy(raw.get(..end)?).into_owned())
                }
                _ => Counter::Text(String::new()),
            };
            Some((len, name, value))
        };
        let Some((len, name, value)) = entry() else {
            break;
        };
        if len == 0 {
            break;
        }
        out.insert(name, value);
        let Some(next) = at.checked_add(len) else {
            break;
        };
        at = next;
    }
    out
}

/// État du heap Java.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heap {
    pub used_mb: u64,
    pub committed_mb: u64,
    pub max_mb: Option<u64>,
    /// `hsperf` ou `jcmd`.
    pub source: String,
}

fn long(map: &BTreeMap<String, Counter>, key: &str) -> Option<i64> {
    match map.get(key) {
        Some(Counter::Long(v)) => Some(*v),
        _ => None,
    }
}

fn sum_matching(map: &BTreeMap<String, Counter>, pred: impl Fn(&str) -> bool) -> Option<i64> {
    let values: Vec<i64> = map
        .iter()
        .filter(|(k, _)| pred(k))
        .filter_map(|(_, v)| match v {
            Counter::Long(n) => Some(*n),
            Counter::Text(_) => None,
        })
        .collect();
    (!values.is_empty()).then(|| values.iter().fold(0_i64, |a, b| a.saturating_add(*b)))
}

fn max_matching(map: &BTreeMap<String, Counter>, pred: impl Fn(&str) -> bool) -> Option<i64> {
    map.iter()
        .filter(|(k, _)| pred(k))
        .filter_map(|(_, v)| match v {
            Counter::Long(n) => Some(*n),
            Counter::Text(_) => None,
        })
        .max()
}

fn mb(bytes: i64) -> u64 {
    u64::try_from(bytes).unwrap_or(0) / (1024 * 1024)
}

/// Heap depuis les compteurs hsperf (G1, Parallel, Serial).
#[must_use]
pub fn heap_from_hsperf(map: &BTreeMap<String, Counter>) -> Option<Heap> {
    let is_gen = |k: &str| k.starts_with("sun.gc.generation.");
    let used = sum_matching(map, |k| {
        is_gen(k) && k.contains(".space.") && k.rsplit('.').next() == Some("used")
    })?;
    let committed = sum_matching(map, |k| {
        is_gen(k) && !k.contains(".space.") && k.rsplit('.').next() == Some("capacity")
    });
    // G1 annonce le maximum du heap entier pour chaque génération : on ne l'additionne pas.
    let g1 = matches!(map.get("sun.gc.policy.name"), Some(Counter::Text(t)) if t.contains("Garbage") || t.contains("G1"));
    let gens_max = |k: &str| {
        is_gen(k) && !k.contains(".space.") && k.rsplit('.').next() == Some("maxCapacity")
    };
    let max = if g1 {
        max_matching(map, gens_max)
    } else {
        sum_matching(map, gens_max)
    };
    Some(Heap {
        used_mb: mb(used),
        committed_mb: committed.map_or(0, mb),
        max_mb: max.map(mb).filter(|m| *m > 0),
        source: "hsperf".into(),
    })
}

/// Temps GC cumulé en secondes (tous collecteurs).
#[must_use]
pub fn gc_seconds(map: &BTreeMap<String, Counter>) -> Option<f64> {
    let freq = long(map, "sun.os.hrt.frequency").filter(|f| *f > 0)?;
    let ticks = sum_matching(map, |k| {
        k.starts_with("sun.gc.collector.") && k.rsplit('.').next() == Some("time")
    })?;
    Some(i64_to_f64(ticks) / i64_to_f64(freq))
}

/// Lit `/tmp/hsperfdata_*/<pid>`.
pub(super) fn read_hsperf(pid: u32) -> Option<BTreeMap<String, Counter>> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;
    /// Un fichier hsperfdata fait quelques dizaines de Kio.
    const MAX_HSPERF: u64 = 1024 * 1024;
    // /tmp est partagé : seul le fichier appartenant au propriétaire du processus est lu
    // (un autre compte pourrait y déposer de fausses mesures ou un fichier énorme).
    let owner = std::fs::metadata(proc_path(pid, "")).ok()?.uid();
    let name = pid.to_string();
    std::fs::read_dir(std::env::temp_dir())
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("hsperfdata_"))
        .map(|e| e.path().join(&name))
        .find(|path| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|m| m.is_file() && m.uid() == owner && m.len() <= MAX_HSPERF)
        })
        .and_then(|path| {
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|f| f.take(MAX_HSPERF).read_to_end(&mut bytes))
                .ok()
                .map(|_| bytes)
        })
        .map(|bytes| parse_hsperf(&bytes))
        .filter(|m| !m.is_empty())
}

/// Analyse la sortie de `jcmd <pid> GC.heap_info` (G1 : `total 4194304K, used 1234567K`,
/// ZGC : `used 512M, capacity 1024M, max capacity 4096M`).
#[must_use]
pub fn parse_jcmd_heap(text: &str) -> Option<Heap> {
    let to_mb = |token: &str| -> Option<u64> {
        let t = token.trim().trim_end_matches(',');
        let (num, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit())?);
        let n: u64 = num.parse().ok()?;
        match unit {
            "K" => Some(n / 1024),
            "M" => Some(n),
            "G" => n.checked_mul(1024),
            _ => None,
        }
    };
    let after = |line: &str, key: &str| {
        line.split(key)
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(to_mb)
    };
    let line = text
        .lines()
        .find(|l| l.contains("heap") || l.contains("ZHeap"))?;
    let used = after(line, "used ")?;
    let committed = after(line, "total ")
        .or_else(|| after(line, "capacity "))
        .unwrap_or(used);
    Some(Heap {
        used_mb: used,
        committed_mb: committed,
        max_mb: after(line, "max capacity "),
        source: "jcmd".into(),
    })
}

/// Délai maximal d'une commande `jcmd` (JVM figée, attachement bloqué…).
const JCMD_TIMEOUT: Duration = Duration::from_secs(5);
/// Sortie `jcmd` maximale lue (un vidage de threads fait rarement plus de quelques Mo).
const JCMD_MAX_OUTPUT: u64 = 16 * 1024 * 1024;

/// Lance `jcmd <pid> <commande>` (celui du JDK du serveur si présent) avec délai maximal.
pub(super) fn run_jcmd(java: &Path, pid: u32, command: &str) -> Option<String> {
    use std::io::Read as _;
    let local = java.with_file_name("jcmd");
    let mut child = Command::new(if local.is_file() {
        local
    } else {
        PathBuf::from("jcmd")
    })
    .arg(pid.to_string())
    .arg(command)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .ok()?;
    let stdout = child.stdout.take()?;
    // Lecture dans un thread : un tube plein bloquerait `jcmd` avant sa fin.
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        stdout
            .take(JCMD_MAX_OUTPUT)
            .read_to_end(&mut buf)
            .ok()
            .map(|_| buf)
    });
    let deadline = Instant::now().checked_add(JCMD_TIMEOUT)?;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                // Ignorés volontairement : `jcmd` a pu se terminer entre-temps, et l'absence de
                // réponse est déjà le résultat renvoyé.
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let bytes = reader.join().ok()??;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn heap_from_jcmd(java: &Path, pid: u32) -> Option<Heap> {
    parse_jcmd_heap(&run_jcmd(java, pid, "GC.heap_info")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jcmd() {
        let g1 = " garbage-first heap   total 4194304K, used 1048576K [0x0000000700000000, 0x0000000800000000)\n";
        assert_eq!(
            parse_jcmd_heap(g1).map(|h| (h.used_mb, h.committed_mb)),
            Some((1024, 4096))
        );
        let z = " ZHeap           used 512M, capacity 1024M, max capacity 4096M\n";
        assert_eq!(
            parse_jcmd_heap(z).map(|h| (h.used_mb, h.max_mb)),
            Some((512, Some(4096)))
        );
    }

    #[test]
    fn parses_hsperf_bytes() {
        // En-tête minimal little-endian + une entrée longue « sun.os.hrt.frequency » = 1e9.
        let mut b = vec![0xca, 0xfe, 0xc0, 0xc0, 1, 2, 0, 1];
        b.extend_from_slice(&[0; 16]);
        b.extend_from_slice(&32_i32.to_le_bytes()); // entry_offset
        b.extend_from_slice(&1_i32.to_le_bytes()); // num_entries
        let name = b"sun.os.hrt.frequency\0";
        let name_off = 20_i32;
        let data_off = name_off + i32::try_from(name.len()).expect("taille") + 3; // aligné sur 8
        let len = data_off + 8;
        b.extend_from_slice(&len.to_le_bytes());
        b.extend_from_slice(&name_off.to_le_bytes());
        b.extend_from_slice(&0_i32.to_le_bytes());
        b.extend_from_slice(&[b'J', 0, 0, 0]);
        b.extend_from_slice(&data_off.to_le_bytes());
        b.extend_from_slice(name);
        b.extend_from_slice(&[0, 0, 0]);
        b.extend_from_slice(&1_000_000_000_i64.to_le_bytes());
        let map = parse_hsperf(&b);
        assert_eq!(
            map.get("sun.os.hrt.frequency"),
            Some(&Counter::Long(1_000_000_000))
        );
    }
}
