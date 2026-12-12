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
