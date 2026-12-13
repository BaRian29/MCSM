//! Modpack `.mrpack` venu du téléphone : fichier ouvert avec MCSM, ou lien téléchargé.
//!
//! Le téléphone vérifie seulement que c'est bien un modpack Modrinth lisible, pour l'afficher.
//! L'hôte refait toutes les vérifications à l'import (chemins, téléchargements, chargeur).

use std::sync::Arc;

use base64::Engine as _;
use mcsm_core::control::Request;
use mcsm_core::mrpack::PackInfo;
use mcsm_core::{tr, trf};

/// Taille maximale : le contenu part encodé en base64 dans une seule requête Admin (≤ 160 Mio).
pub const MAX_PACK: u64 = 100 * 1024 * 1024;

#[derive(Clone)]
pub struct PackFile {
    pub file_name: String,
    pub info: PackInfo,
    bytes: Arc<Vec<u8>>,
}

impl std::fmt::Debug for PackFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackFile")
            .field("file_name", &self.file_name)
            .field("size", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Nom de fichier affichable et sûr : dernier élément, sans caractère de contrôle.
fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut clean: String = last.chars().filter(|c| !c.is_control()).take(100).collect();
    if !clean.to_ascii_lowercase().ends_with(".mrpack") {
        clean.push_str(".mrpack");
    }
    if clean.starts_with('.') {
        clean.insert_str(0, "modpack");
    }
    clean
}

impl PackFile {
    /// # Errors
    /// Fichier trop gros, ou qui n'est pas un modpack Modrinth pris en charge.
    pub fn new(file_name: &str, bytes: Vec<u8>) -> Result<Self, String> {
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_PACK {
            return Err(trf!(
                "fichier trop gros (plus de {} Mio)",
                "file too large (more than {} MiB)",
                MAX_PACK / 1024 / 1024
            ));
        }
        let info = mcsm_core::mrpack::inspect_bytes(&bytes).map_err(|e| {
            trf!(
                "ce n'est pas un modpack Modrinth (.mrpack) lisible : {e}",
                "not a readable Modrinth modpack (.mrpack): {e}"
            )
        })?;
        Ok(Self {
            file_name: clean_name(file_name),
            info,
            bytes: Arc::new(bytes),
        })
    }

    /// Le téléphone télécharge lui-même le lien (l'hôte ne va jamais chercher une adresse
    /// saisie à distance).
    ///
    /// # Errors
    /// Adresse non HTTPS, erreur réseau, fichier trop gros ou illisible.
    pub fn download(url: &str) -> Result<Self, String> {
        let url = url.trim();
        if !url.starts_with("https://") || url.chars().any(char::is_whitespace) {
            return Err(tr!(
                "adresse https:// attendue",
                "an https:// address is expected"
            )
            .to_owned());
        }
        let bytes = mcsm_core::http::get_capped(url, MAX_PACK).map_err(|e| e.to_string())?;
        let path = url.split(['?', '#']).next().unwrap_or(url);
        Self::new(path, bytes)
    }

    pub fn size_label(&self) -> String {
        let bytes = self.bytes.len();
        match bytes {
            0..1024 => trf!("{bytes} o", "{bytes} B"),
            1024..1_048_576 => trf!("{} Kio", "{} KiB", bytes / 1024),
            _ => trf!("{} Mio", "{} MiB", bytes / 1_048_576),
        }
    }

    pub fn request(
        &self,
        name: Option<String>,
        memory_mb: u32,
        accept_eula: bool,
        install_java: bool,
    ) -> Request {
        Request::ImportMrpackData {
            file_name: self.file_name.clone(),
            data_b64: base64::engine::general_purpose::STANDARD.encode(self.bytes.as_slice()),
            name,
            memory_mb: Some(memory_mb),
            accept_eula,
            install_java,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write as _;

    /// Petit `.mrpack` valide (Fabric, sans fichier à télécharger).
    pub fn sample() -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(
            "modrinth.index.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(
            br#"{"formatVersion":1,"game":"minecraft","versionId":"1.2","name":"Petit pack","files":[],"dependencies":{"minecraft":"1.21.1","fabric-loader":"0.16.5"}}"#,
        )
        .unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_received_pack_is_checked_and_sent_as_an_admin_import() {
        let pack = PackFile::new("content://downloads/../Petit pack", sample()).unwrap();
        assert_eq!(pack.file_name, "Petit pack.mrpack");
        assert_eq!(pack.info.name, "Petit pack");
        assert_eq!(pack.info.mc_version, "1.21.1");
        let Request::ImportMrpackData {
            file_name,
            data_b64,
            accept_eula,
            ..
        } = pack.request(None, 4096, true, true)
        else {
            panic!("requête inattendue");
        };
        assert_eq!(file_name, "Petit pack.mrpack");
        assert!(accept_eula);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(data_b64)
                .unwrap(),
            sample()
        );
    }

    #[test]
    fn anything_else_is_refused_before_reaching_the_host() {
        assert!(PackFile::new("photo.jpg", b"\xFF\xD8\xFF".to_vec()).is_err());
        assert!(PackFile::download("http://example.com/a.mrpack").is_err());
        assert!(PackFile::download("file:///sdcard/a.mrpack").is_err());
        assert_eq!(clean_name(".mrpack"), "modpack.mrpack");
        assert_eq!(clean_name("a\nb"), "ab.mrpack");
    }
}
