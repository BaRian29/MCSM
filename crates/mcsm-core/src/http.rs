//! Client HTTP minimal (bloquant) avec téléchargements vérifiés.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde::de::DeserializeOwned;
use sha1::Digest as _;

use crate::error::{Error, IoContext, Result};

const USER_AGENT: &str = concat!(
    "mcsm/",
    env!("CARGO_PKG_VERSION"),
    " (Minecraft Server Manager; Arch Linux)"
);

/// Somme de contrôle attendue pour un téléchargement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checksum {
    Sha1(String),
    Sha256(String),
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            .timeout_connect(Some(Duration::from_secs(15)))
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into()
    })
}

fn http_err(url: &str, err: &ureq::Error) -> Error {
    Error::Http {
        url: url.to_owned(),
        message: err.to_string(),
    }
}

/// GET + désérialisation JSON.
///
/// # Errors
/// Erreur réseau, statut HTTP ≥ 400 ou JSON invalide.
pub fn get_json<T: DeserializeOwned>(url: &str) -> Result<T> {
    let text = get_text(url)?;
    serde_json::from_str(&text).map_err(|source| Error::Json {
        context: url.to_owned(),
        source,
    })
}

/// GET texte (limité à 32 Mio).
///
/// # Errors
/// Erreur réseau ou statut HTTP ≥ 400.
pub fn get_text(url: &str) -> Result<String> {
    agent()
        .get(url)
        .call()
        .map_err(|e| http_err(url, &e))?
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| http_err(url, &e))
}

/// Télécharge `url` vers `dest` (écriture atomique via un `.part`),
/// en vérifiant éventuellement la somme de contrôle.
/// `progress` reçoit (octets reçus, taille totale si connue).
///
/// # Errors
/// Erreur réseau, d'écriture, ou somme de contrôle différente.
pub fn download(
    url: &str,
    dest: &Path,
    checksum: Option<&Checksum>,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).at(parent)?;
    }
    let mut response = agent().get(url).call().map_err(|e| http_err(url, &e))?;
    let total = response.body().content_length();
    let mut reader = response.body_mut().as_reader();
    let part = dest.with_extension("part");
    let mut file = std::fs::File::create(&part).at(&part)?;
    let mut sha1 = sha1::Sha1::new();
    let mut sha256 = sha2::Sha256::new();
    let mut buf = vec![0_u8; 64 * 1024];
    let mut received: u64 = 0;
    loop {
        let n = reader.read(&mut buf).at(&part)?;
        let Some(chunk) = buf.get(..n) else { break };
        if chunk.is_empty() {
            break;
        }
        file.write_all(chunk).at(&part)?;
        sha1.update(chunk);
        sha256.update(chunk);
        received = received.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        progress(received, total);
    }
    file.flush().at(&part)?;
    drop(file);
    let ok = match checksum {
        None => true,
        Some(Checksum::Sha1(hex)) => to_hex(&sha1.finalize()).eq_ignore_ascii_case(hex),
        Some(Checksum::Sha256(hex)) => to_hex(&sha256.finalize()).eq_ignore_ascii_case(hex),
    };
    if !ok {
        let _ = std::fs::remove_file(&part);
        return Err(Error::Checksum(url.to_owned()));
    }
    std::fs::rename(&part, dest).at(dest)
}

/// Hexadécimal minuscule.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Encode une valeur pour une query string.
#[must_use]
pub fn urlencode(raw: &str) -> String {
    raw.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

/// Formate un nombre d'octets.
#[must_use]
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["o", "Kio", "Mio", "Gio"];
    let (value, unit) = UNITS.iter().skip(1).fold(
        (bytes, UNITS.first().copied().unwrap_or("o")),
        |(v, u), next| if v >= 1024 { (v / 1024, *next) } else { (v, u) },
    );
    format!("{value} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_query() {
        assert_eq!(urlencode("[\"a b\"]"), "%5B%22a%20b%22%5D");
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(human_bytes(512), "512 o");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5 Mio");
    }
}
