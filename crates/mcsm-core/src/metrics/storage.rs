//! Occupation disque d'un serveur (mondes Minecraft et Hytale, mods, journaux…).

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::now_unix;

/// Occupation disque d'un serveur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Storage {
    pub total_bytes: u64,
    /// Mondes (Minecraft : dossiers contenant `level.dat` ; Hytale : `universe/worlds/*`).
    pub worlds: Vec<(String, u64)>,
    pub mods_bytes: u64,
    pub logs_bytes: u64,
    /// Bibliothèques et jars du serveur (régénérables).
    pub runtime_bytes: u64,
    pub other_bytes: u64,
    pub backups_bytes: u64,
    /// Espace libre sur la partition.
    pub disk_free_bytes: Option<u64>,
    pub computed_at: u64,
}

pub fn dir_size(path: &Path) -> u64 {
    std::fs::symlink_metadata(path).map_or(0, |m| {
        if m.is_dir() {
            std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .fold(0_u64, |acc, e| acc.saturating_add(dir_size(&e.path())))
        } else if m.is_file() {
            m.len()
        } else {
            0
        }
    })
}

/// Espace libre (octets) sur le système de fichiers de `path`.
#[must_use]
pub fn disk_free(path: &Path) -> Option<u64> {
    let out = Command::new("df")
        .args(["-B1", "--output=avail"])
        .arg(path)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .nth(1)?
        .trim()
        .parse()
        .ok()
}

/// Mesure l'occupation disque (parcours complet : à appeler hors du thread d'interface).
#[must_use]
pub fn storage(dir: &Path, backups: &Path) -> Storage {
    let mut s = Storage {
        total_bytes: 0,
        worlds: Vec::new(),
        mods_bytes: 0,
        logs_bytes: 0,
        runtime_bytes: 0,
        other_bytes: 0,
        backups_bytes: dir_size(backups),
        disk_free_bytes: disk_free(dir),
        computed_at: now_unix(),
    };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let size = dir_size(&path);
        s.total_bytes = s.total_bytes.saturating_add(size);
        let lower = name.to_ascii_lowercase();
        let hytale_worlds = path.join("worlds");
        let slot = if path.join("level.dat").is_file() {
            s.worlds.push((name, size));
            continue;
        } else if lower == "universe" && hytale_worlds.is_dir() {
            let worlds: Vec<(String, u64)> = std::fs::read_dir(&hytale_worlds)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|w| w.path().is_dir())
                .map(|w| {
                    (
                        w.file_name().to_string_lossy().into_owned(),
                        dir_size(&w.path()),
                    )
                })
                .collect();
            let in_worlds = worlds
                .iter()
                .fold(0_u64, |acc, (_, b)| acc.saturating_add(*b));
            s.worlds.extend(worlds);
            s.other_bytes = s.other_bytes.saturating_add(size.saturating_sub(in_worlds));
            continue;
        } else if lower == "hytale-backups" {
            &mut s.backups_bytes
        } else if matches!(
            lower.as_str(),
            "mods" | "plugins" | "config" | "kubejs" | "defaultconfigs"
        ) {
            &mut s.mods_bytes
        } else if matches!(lower.as_str(), "logs" | "crash-reports" | "debug") {
            &mut s.logs_bytes
        } else if matches!(
            lower.as_str(),
            "libraries"
                | "versions"
                | ".fabric"
                | "cache"
                | ".cache"
                | "assets.zip"
                | "hytaleserver.aot"
        ) || Path::new(&lower).extension().is_some_and(|x| x == "jar")
        {
            &mut s.runtime_bytes
        } else {
            &mut s.other_bytes
        };
        *slot = slot.saturating_add(size);
    }
    s.worlds.sort_by_key(|w| std::cmp::Reverse(w.1));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_hytale_storage() {
        let dir = std::env::temp_dir().join(format!("mcsm-storage-{}", std::process::id()));
        let world = |w: &str| dir.join("universe").join("worlds").join(w);
        for (path, size) in [
            (world("arena").join("chunks.bin"), 3000),
            (world("default").join("chunks.bin"), 1000),
            (dir.join("universe").join("players.json"), 50),
            (dir.join("Assets.zip"), 700),
            (dir.join("hytale-backups").join("b.zip"), 400),
            (dir.join("mods").join("m.zip"), 20),
        ] {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("dossier");
            }
            std::fs::write(&path, vec![0_u8; size]).expect("écriture");
        }
        let st = storage(&dir, &dir.join("absent"));
        std::fs::remove_dir_all(&dir).expect("nettoyage");
        assert_eq!(
            st.worlds,
            [("arena".to_owned(), 3000), ("default".to_owned(), 1000)]
        );
        assert_eq!(
            (
                st.other_bytes,
                st.runtime_bytes,
                st.backups_bytes,
                st.mods_bytes
            ),
            (50, 700, 400, 20)
        );
        assert_eq!(st.total_bytes, 5170);
    }
}
