//! Format partagé des transferts de serveurs entre PC.

use std::io::{BufRead as _, BufReader};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::error::{IoContext, Result};

/// Taille maximale d'un morceau avant encodage en base64.
pub const CHUNK_SIZE: usize = 2 * 1024 * 1024;

/// Empreinte de l'instantané immuable et taille totale en octets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub sha256: String,
    pub size: u64,
}

/// Seul le format canonique produit par MCSM peut servir de nom de fichier.
pub(crate) fn valid_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// Calcul en flux, indépendant de la taille du monde.
pub(crate) fn file_sha256(path: &Path) -> Result<String> {
    let file = std::fs::File::open(path).at(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut digest = Sha256::new();
    loop {
        let chunk = reader.fill_buf().at(path)?;
        if chunk.is_empty() {
            return Ok(crate::http::to_hex(&digest.finalize()));
        }
        digest.update(chunk);
        let n = chunk.len();
        reader.consume(n);
    }
}

/// Cadence des morceaux : l'hôte accepte 200 requêtes par 10 s dans une session, que
/// l'interface partage avec ses rafraîchissements. Les transferts en gardent une marge.
struct Pacer {
    sent: std::collections::VecDeque<std::time::Instant>,
}

impl Pacer {
    const LIMIT: usize = 150;
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

    const fn new() -> Self {
        Self {
            sent: std::collections::VecDeque::new(),
        }
    }

    fn wait(&mut self) {
        let now = std::time::Instant::now();
        while self
            .sent
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= Self::WINDOW)
        {
            self.sent.pop_front();
        }
        if self.sent.len() >= Self::LIMIT
            && let Some(oldest) = self.sent.front()
        {
            std::thread::sleep(Self::WINDOW.saturating_sub(now.saturating_duration_since(*oldest)));
            self.sent.pop_front();
        }
        self.sent.push_back(std::time::Instant::now());
    }
}

/// Appel d'une opération sur l'hôte (ce PC ou un hôte distant).
pub type Call<'a> = &'a dyn Fn(&crate::control::Request) -> Result<serde_json::Value>;

/// Envoie un fichier à l'hôte par morceaux et renvoie l'identifiant de l'envoi.
/// `progress(reçu, total)` est appelé après chaque morceau.
///
/// # Errors
/// Fichier illisible, refus de l'hôte (place, rôle), coupure.
pub fn upload_file(call: Call<'_>, path: &Path, progress: &dyn Fn(u64, u64)) -> Result<String> {
    use crate::control::Request;
    use base64::Engine as _;
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).at(path)?;
    let size = file.metadata().at(path)?.len();
    let reply = call(&Request::UploadBegin { size })?;
    let id = reply
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| crate::Error::Invalid("upload".into()))?
        .to_owned();
    let mut offset = 0u64;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut pacer = Pacer::new();
    while offset < size {
        pacer.wait();
        let n = file.read(&mut buf).at(path)?;
        if n == 0 {
            break;
        }
        let data =
            base64::engine::general_purpose::STANDARD.encode(buf.get(..n).unwrap_or_default());
        call(&Request::UploadChunk {
            id: id.clone(),
            offset,
            data_b64: data,
        })?;
        offset = offset.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        progress(offset, size);
    }
    Ok(id)
}

/// Exporte un monde de l'hôte et l'écrit dans `dest` (zip au format solo), empreinte vérifiée.
///
/// # Errors
/// Refus de l'hôte, coupure, empreinte différente, erreur d'écriture.
pub fn download_world(
    call: Call<'_>,
    server: &str,
    name: &str,
    dest: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<()> {
    use crate::control::Request;
    use base64::Engine as _;
    use std::io::Write as _;
    let manifest: Manifest = serde_json::from_value(call(&Request::ExportWorld {
        server: server.to_owned(),
        name: name.to_owned(),
    })?)
    .map_err(|source| crate::Error::Json {
        context: "export".into(),
        source,
    })?;
    let part = dest.with_extension("zip.mcsm-part");
    let result = (|| {
        let mut out = std::fs::File::create(&part).at(&part)?;
        let mut digest = Sha256::new();
        let mut offset = 0u64;
        let mut pacer = Pacer::new();
        while offset < manifest.size {
            pacer.wait();
            let reply = call(&Request::ReadWorldExport {
                server: server.to_owned(),
                sha256: manifest.sha256.clone(),
                offset,
            })?;
            let data = reply
                .get("data")
                .and_then(serde_json::Value::as_str)
                .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
                .filter(|d| !d.is_empty())
                .ok_or_else(|| {
                    crate::Error::Invalid(
                        crate::tr!("morceau illisible", "unreadable chunk").into(),
                    )
                })?;
            digest.update(&data);
            out.write_all(&data).at(&part)?;
            offset = offset.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
            progress(offset, manifest.size);
        }
        out.flush().at(&part)?;
        if crate::http::to_hex(&digest.finalize()) != manifest.sha256 {
            return Err(crate::Error::Invalid(
                crate::tr!(
                    "le monde reçu ne correspond pas à l'export (empreinte différente)",
                    "the received world does not match the export (different digest)"
                )
                .into(),
            ));
        }
        std::fs::rename(&part, dest).at(dest)
    })();
    if result.is_err() {
        crate::fsutil::remove_leftover(&part);
    }
    // Au mieux : un export non libéré est remplacé au suivant.
    let _ = call(&Request::ReleaseWorldExport {
        server: server.to_owned(),
        sha256: manifest.sha256,
    });
    result
}

/// Zippe un dossier de monde à envoyer à un hôte distant, avec les dimensions séparées de Paper
/// rangées à côté (`world_nether`, `world_the_end`). Ni liens, ni verrou.
///
/// # Errors
/// Lien symbolique ou fichier spécial dans le dossier, erreur d'E/S.
pub fn zip_world_dir(src: &Path, dest: &Path) -> Result<()> {
    let src = src.canonicalize().at(src)?;
    let (Some(parent), Some(name)) = (src.parent(), src.file_name().and_then(|n| n.to_str()))
    else {
        return Err(crate::Error::UnsafePath(src.display().to_string()));
    };
    crate::manager::zip_world(parent, name, true, dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{self, Request};
    use crate::manager::tests::test_server;

    #[test]
    fn a_world_goes_up_and_comes_back_through_chunks() {
        let (root, m, dir) = test_server();
        let world = root.path().join("Solo");
        std::fs::create_dir_all(world.join("region")).unwrap();
        std::fs::write(
            world.join("level.dat"),
            crate::nbt::tests::level_dat("Solo", "1.20", 1, 1),
        )
        .unwrap();
        let mut big = vec![0u8; CHUNK_SIZE + 500];
        getrandom::fill(&mut big).unwrap();
        std::fs::write(world.join("region/r.0.0.mca"), &big).unwrap();
        std::fs::write(world.join("session.lock"), b"").unwrap();
        let zip = root.path().join("solo.zip");
        zip_world_dir(&world, &zip).unwrap();
        let call = |req: &Request| control::handle(&m, req.clone());
        let id = upload_file(&call, &zip, &|_, _| {}).unwrap();
        let imported: crate::manager::WorldInfo = serde_json::from_value(
            call(&Request::ImportWorld {
                server: "test".into(),
                upload: id,
                name: None,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(imported.name, "Solo");
        assert_eq!(
            std::fs::read(dir.join("Solo/region/r.0.0.mca")).unwrap(),
            big
        );
        assert!(!dir.join("Solo/session.lock").exists());
        let back = root.path().join("retour.zip");
        download_world(&call, "test", "Solo", &back, &|_, _| {}).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&back).unwrap()).unwrap();
        assert_eq!(
            archive.by_name("Solo/region/r.0.0.mca").unwrap().size(),
            u64::try_from(big.len()).unwrap()
        );
        assert!(!root.path().join("retour.zip.mcsm-part").exists());
    }

    /// Un monde Paper envoyé depuis son dossier arrivait sans son Nether ni son End.
    #[test]
    fn a_paper_world_folder_is_sent_with_its_dimensions() {
        let root = tempfile::tempdir().unwrap();
        for (path, data) in [
            ("world/level.dat", "niveau"),
            ("world/DIM-1/region/r.0.0.mca", "vieux"),
            ("world_nether/DIM-1/region/r.0.0.mca", "nether"),
            ("world_the_end/DIM1/region/r.0.0.mca", "end"),
        ] {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, data).unwrap();
        }
        let dest = root.path().join("envoi.zip");
        zip_world_dir(&root.path().join("world"), &dest).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        let mut read = |name: &str| {
            std::io::read_to_string(zip.by_name(&format!("world/{name}")).unwrap()).unwrap()
        };
        assert_eq!(read("level.dat"), "niveau");
        assert_eq!(read("DIM-1/region/r.0.0.mca"), "nether");
        assert_eq!(read("DIM1/region/r.0.0.mca"), "end");
    }
}
