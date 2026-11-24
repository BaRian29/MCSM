//! Windows : API Win32 (affinité, espace disque), socket `AF_UNIX`, Explorateur.
//!
//! Les dossiers de MCSM (`%APPDATA%\mcsm`, `%LOCALAPPDATA%\mcsm`) héritent de l'ACL du profil,
//! accessible au seul compte (plus les administrateurs et `SYSTEM`) : c'est l'équivalent des
//! droits `0700` / `0600` appliqués sous Linux, d'où des fonctions de restriction sans effet.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub use uds_windows::{UnixListener, UnixStream};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, SetProcessAffinityMask, THREAD_QUERY_LIMITED_INFORMATION,
};

/// Poignée Win32 fermée à la destruction.
#[derive(Debug)]
pub struct Handle(HANDLE);

impl Handle {
    /// Prend possession d'une poignée (`None` si nulle ou invalide).
    #[must_use]
    pub fn new(raw: HANDLE) -> Option<Self> {
        (!raw.is_null() && raw != INVALID_HANDLE_VALUE).then_some(Self(raw))
    }

    /// Ouvre un processus pour lecture de ses compteurs (ou plus selon `access`).
    #[must_use]
    pub fn process(pid: u32, access: u32) -> Option<Self> {
        // SAFETY: `OpenProcess` n'a aucun prérequis mémoire ; le résultat (nul en cas d'échec)
        // est vérifié par `Handle::new`.
        Self::new(unsafe { OpenProcess(access, 0, pid) })
    }

    /// Ouvre un thread pour lecture de ses temps CPU et de son nom.
    #[must_use]
    pub fn thread(tid: u32) -> Option<Self> {
        // SAFETY: comme `OpenProcess`, sans prérequis ; résultat vérifié.
        Self::new(unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid) })
    }

    /// Poignée brute, valide tant que `self` vit.
    #[must_use]
    pub const fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: la poignée est valide (vérifiée à la construction) et possédée par `self`,
        // qui la ferme une seule fois.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Le profil de l'utilisateur est déjà privé : rien à resserrer.
///
/// # Errors
/// Jamais.
pub const fn restrict_dir(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Voir [`restrict_dir`].
///
/// # Errors
/// Jamais.
pub const fn restrict_file(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Options de création d'un fichier neuf (droits hérités du dossier parent).
#[must_use]
pub fn private_file_options(_mode: u32) -> OpenOptions {
    OpenOptions::new()
}

/// Les `.exe` sont exécutables d'office.
///
/// # Errors
/// Jamais.
pub const fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Ouvre un dossier dans l'Explorateur.
///
/// # Errors
/// `explorer.exe` introuvable.
pub fn open_in_file_manager(path: &Path) -> std::io::Result<Child> {
    Command::new("explorer").arg(path).spawn()
}

pub(super) fn hide_window(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

pub(super) fn launcher(java: &Path, _cores: Option<&[u32]>) -> Command {
    super::command(java)
}

/// Masque d'affinité (processeurs 0 à 63 du groupe principal).
fn mask(cpus: &[u32]) -> usize {
    cpus.iter()
        .filter_map(|c| 1_usize.checked_shl(*c))
        .fold(0, |acc, bit| acc | bit)
}

/// Fixe les cœurs d'un processus en marche (tous ses threads).
///
/// # Errors
/// Processus introuvable, accès refusé ou liste vide.
pub fn repin(pid: u32, cpus: &[u32]) -> Result<(), String> {
    let bits = mask(cpus);
    if bits == 0 {
        return Err("aucun processeur valide (0 à 63)".into());
    }
    let handle = Handle::process(
        pid,
        PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
    )
    .ok_or_else(|| format!("processus {pid} inaccessible"))?;
    // SAFETY: poignée valide ouverte avec `PROCESS_SET_INFORMATION`.
    let ok = unsafe { SetProcessAffinityMask(handle.raw(), bits) };
    if ok == 0 {
        Err(format!(
            "affinité refusée : {}",
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(())
    }
}

/// Épinglage juste après le lancement (Windows n'a pas d'équivalent de `taskset`).
///
/// # Errors
/// Voir [`repin`].
pub fn pin_after_spawn(pid: u32, cores: Option<&[u32]>) -> Result<(), String> {
    cores.map_or(Ok(()), |c| repin(pid, c))
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Espace libre (octets) pour l'utilisateur sur le volume de `path`.
#[must_use]
pub fn disk_free(path: &Path) -> Option<u64> {
    let name = wide(path.as_os_str());
    let mut free = 0_u64;
    // SAFETY: `name` est une chaîne large terminée par un zéro, vivante pendant l'appel ;
    // `free` est un `u64` valide ; les deux autres sorties sont facultatives (nulles).
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &raw mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

/// Éditeurs de JDK installés sous `Program Files` (Oracle, Temurin, Microsoft, Zulu…).
const VENDORS: [&str; 10] = [
    "Java",
    "Eclipse Adoptium",
    "Eclipse Foundation",
    "Microsoft",
    "Zulu",
    "Amazon Corretto",
    "BellSoft",
    "Semeru",
    "OpenJDK",
    "GraalVM",
];

/// Dossiers candidats contenant un JDK : `Program Files\<éditeur>\*`,
/// `%LOCALAPPDATA%\Programs\<éditeur>\*` et `%USERPROFILE%\.jdks\*` (`IntelliJ`).
#[must_use]
pub fn java_homes() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .chain(dirs::data_local_dir().map(|d| d.join("Programs")))
        .flat_map(|base| VENDORS.into_iter().map(move |v| base.join(v)))
        .chain(dirs::home_dir().map(|h| h.join(".jdks")))
        .collect();
    roots.sort();
    roots.dedup();
    roots
        .iter()
        .flat_map(|root| std::fs::read_dir(root).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .collect()
}

// ------------------------------------------------------------------ topologie

/// Relations renvoyées par `GetLogicalProcessorInformationEx`, lues octet par octet (disposition
/// x64 documentée) plutôt que par transtypage de structures à unions.
mod slpi {
    /// Relation « cœur physique ».
    pub const CORE: i32 = 0;
    /// Relation « cache ».
    pub const CACHE: i32 = 2;

    fn bytes<const N: usize>(rec: &[u8], at: usize) -> Option<[u8; N]> {
        rec.get(at..at.checked_add(N)?)?.try_into().ok()
    }

    /// `(relation, octets de l'enregistrement)` successifs.
    pub fn records(buf: &[u8]) -> Vec<(i32, &[u8])> {
        let mut out = Vec::new();
        let mut at = 0_usize;
        while let Some(kind) = bytes::<4>(buf, at).map(i32::from_ne_bytes) {
            let Some(size) = bytes::<4>(buf, at.saturating_add(4))
                .map(u32::from_ne_bytes)
                .and_then(|s| usize::try_from(s).ok())
                .filter(|s| *s >= 8)
            else {
                break;
            };
            let Some(rec) = buf.get(at..at.saturating_add(size)) else {
                break;
            };
            out.push((kind, rec));
            at = at.saturating_add(size);
        }
        out
    }

    /// Cœur : (masque des processeurs du groupe 0, classe d'efficacité).
    pub fn core(rec: &[u8]) -> Option<(u64, u8)> {
        let group = bytes::<2>(rec, 40).map(u16::from_ne_bytes)?;
        let mask = bytes::<8>(rec, 32).map(u64::from_ne_bytes)?;
        let efficiency = *rec.get(9)?;
        (group == 0).then_some((mask, efficiency))
    }

    /// Cache : (niveau, taille en octets, masque du groupe 0).
    pub fn cache(rec: &[u8]) -> Option<(u8, u32, u64)> {
        let level = *rec.get(8)?;
        let size = bytes::<4>(rec, 12).map(u32::from_ne_bytes)?;
        let mask = bytes::<8>(rec, 40).map(u64::from_ne_bytes)?;
        let group = bytes::<2>(rec, 48).map(u16::from_ne_bytes)?;
        (group == 0).then_some((level, size, mask))
    }
}

fn cpus_of(mask: u64) -> Vec<u32> {
    (0..u64::BITS)
        .filter(|bit| mask.checked_shr(*bit).is_some_and(|v| v & 1 == 1))
        .collect()
}

/// Topologie à partir des enregistrements bruts (fonction pure, testable).
fn topology_from(buf: &[u8]) -> Vec<crate::topology::CpuInfo> {
    use crate::topology::{CoreKind, CpuInfo};
    let records = slpi::records(buf);
    let cores: Vec<(u64, u8)> = records
        .iter()
        .filter(|(kind, _)| *kind == slpi::CORE)
        .filter_map(|(_, rec)| slpi::core(rec))
        .collect();
    let l3: Vec<(u32, u64)> = records
        .iter()
        .filter(|(kind, _)| *kind == slpi::CACHE)
        .filter_map(|(_, rec)| slpi::cache(rec))
        .filter(|(level, _, _)| *level == 3)
        .map(|(_, size, mask)| (size, mask))
        .collect();
    let best = cores.iter().map(|(_, e)| *e).max().unwrap_or(0);
    let hybrid = cores.iter().any(|(_, e)| *e != best);
    let mut out: Vec<CpuInfo> = cores
        .iter()
        .zip(0_u32..)
        .flat_map(|((mask, efficiency), core_id)| {
            let siblings = cpus_of(*mask);
            siblings
                .clone()
                .into_iter()
                .map(move |cpu| (cpu, core_id, *efficiency, siblings.clone()))
        })
        .map(|(cpu, core_id, efficiency, siblings)| {
            let bit = 1_u64.checked_shl(cpu).unwrap_or(0);
            let cache = l3.iter().find(|(_, mask)| mask & bit != 0);
            let l3_kb = cache.map(|(size, _)| u64::from(*size) / 1024);
            let kind = if hybrid {
                if efficiency == best {
                    CoreKind::Performance
                } else {
                    CoreKind::Efficiency
                }
            } else if l3_kb.is_some_and(|kb| kb >= 64 * 1024) {
                CoreKind::VCache
            } else {
                CoreKind::Standard
            };
            CpuInfo {
                cpu,
                core_id,
                package: 0,
                siblings,
                l3_group: cache.and_then(|(_, mask)| cpus_of(*mask).first().copied()),
                l3_kb,
                max_mhz: None,
                kind,
            }
        })
        .collect();
    out.sort_by_key(|c| c.cpu);
    out
}

/// Topologie CPU (cœurs physiques, SMT, caches L3, cœurs P/E) du groupe de processeurs 0.
#[must_use]
pub fn topology() -> Vec<crate::topology::CpuInfo> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationAll,
    };
    let mut len = 0_u32;
    // SAFETY: premier appel sans tampon, pour connaître la taille nécessaire (`len`).
    unsafe {
        GetLogicalProcessorInformationEx(RelationAll, std::ptr::null_mut(), &raw mut len);
    }
    let Some(words) = usize::try_from(len).ok().map(|n| n.div_ceil(8)) else {
        return Vec::new();
    };
    // Tampon de mots de 8 octets : alignement suffisant pour les enregistrements.
    let mut buf = vec![0_u64; words];
    // SAFETY: `buf` offre au moins `len` octets inscriptibles, alignés sur 8.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(RelationAll, buf.as_mut_ptr().cast(), &raw mut len)
    };
    if ok == 0 {
        return Vec::new();
    }
    let used = usize::try_from(len).unwrap_or(0);
    let bytes: Vec<u8> = buf
        .iter()
        .flat_map(|w| w.to_ne_bytes())
        .take(used)
        .collect();
    topology_from(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: i32, size: usize, fields: &[(usize, &[u8])]) -> Vec<u8> {
        let mut rec = vec![0_u8; size];
        rec.splice(0..4, kind.to_ne_bytes());
        rec.splice(4..8, u32::try_from(size).unwrap_or(0).to_ne_bytes());
        for (at, value) in fields {
            rec.splice(*at..at.saturating_add(value.len()), value.iter().copied());
        }
        rec
    }

    #[test]
    fn parses_hybrid_and_vcache_topologies() {
        // Deux cœurs SMT (CPU 0-1 et 2-3) partageant un L3 de 96 Mio : V-Cache.
        let core = |mask: u64| record(0, 48, &[(32, &mask.to_ne_bytes())]);
        let l3 = record(
            2,
            56,
            &[
                (8, &[3]),
                (12, &(96_u32 * 1024 * 1024).to_ne_bytes()),
                (40, &15_u64.to_ne_bytes()),
            ],
        );
        let buf: Vec<u8> = [core(0b11), core(0b1100), l3].concat();
        let topo = topology_from(&buf);
        assert_eq!(topo.len(), 4);
        assert!(
            topo.iter()
                .all(|c| c.kind == crate::topology::CoreKind::VCache)
        );
        assert_eq!(
            topo.get(3).map(|c| (c.core_id, c.siblings.clone())),
            Some((1, vec![2, 3]))
        );
        // Hybride : classe 1 = performance, classe 0 = efficacité.
        let p = record(0, 48, &[(9, &[1]), (32, &1_u64.to_ne_bytes())]);
        let e = record(0, 48, &[(32, &2_u64.to_ne_bytes())]);
        let kinds: Vec<_> = topology_from(&[p, e].concat())
            .iter()
            .map(|c| c.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                crate::topology::CoreKind::Performance,
                crate::topology::CoreKind::Efficiency
            ]
        );
        // Tampon tronqué : pas de lecture hors limites.
        assert!(topology_from(buf.get(..20).unwrap_or_default()).is_empty());
    }

    #[test]
    fn affinity_mask_bits() {
        assert_eq!(mask(&[0, 2, 3]), 0b1101);
        assert_eq!(mask(&[200]), 0);
    }
}
