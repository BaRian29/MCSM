//! Client HTTP minimal (bloquant) avec téléchargements vérifiés.

use crate::trf;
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
    Sha512(String),
}

/// Calcul de l'empreinte attendue, au fil du téléchargement.
enum Hasher {
    None,
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
}

impl Hasher {
    fn new(checksum: Option<&Checksum>) -> Self {
        match checksum {
            None => Self::None,
            Some(Checksum::Sha1(_)) => Self::Sha1(sha1::Sha1::new()),
            Some(Checksum::Sha256(_)) => Self::Sha256(sha2::Sha256::new()),
            Some(Checksum::Sha512(_)) => Self::Sha512(sha2::Sha512::new()),
        }
    }

    fn update(&mut self, chunk: &[u8]) {
        match self {
            Self::None => {}
            Self::Sha1(h) => h.update(chunk),
            Self::Sha256(h) => h.update(chunk),
            Self::Sha512(h) => h.update(chunk),
        }
    }

    fn matches(self, checksum: Option<&Checksum>) -> bool {
        let actual = match self {
            Self::None => return true,
            Self::Sha1(h) => to_hex(&h.finalize()),
            Self::Sha256(h) => to_hex(&h.finalize()),
            Self::Sha512(h) => to_hex(&h.finalize()),
        };
        checksum.is_some_and(|c| match c {
            Checksum::Sha1(hex) | Checksum::Sha256(hex) | Checksum::Sha512(hex) => {
                actual.eq_ignore_ascii_case(hex)
            }
        })
    }
}

/// Certificats racines : ceux du système, sauf sur Android où le vérificateur du système
/// demande un composant Java absent de l'APK (`NativeActivity`). Le téléphone utilise alors
/// les racines de Mozilla livrées avec l'application.
const fn root_certs() -> ureq::tls::RootCerts {
    if cfg!(target_os = "android") {
        ureq::tls::RootCerts::WebPki
    } else {
        ureq::tls::RootCerts::PlatformVerifier
    }
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .user_agent(USER_AGENT)
            // Jamais de HTTP en clair, y compris après une redirection.
            .https_only(true)
            .timeout_resolve(Some(Duration::from_secs(15)))
            .timeout_connect(Some(Duration::from_secs(15)))
            // Serveur muet (ou malveillant) : sans ces délais, un téléchargement resterait
            // bloqué indéfiniment, avec sa tâche. Délai par lecture : un gros fichier lent
            // mais qui avance n'est jamais coupé.
            .timeout_recv_response(Some(Duration::from_mins(1)))
            .timeout_per_read(Some(Duration::from_mins(1)))
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(root_certs())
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

/// Même limite de réponse que `get_text` pour les recherches groupées.
pub(crate) fn post_json<T: DeserializeOwned>(url: &str, data: impl serde::Serialize) -> Result<T> {
    agent()
        .post(url)
        .send_json(data)
        .map_err(|e| http_err(url, &e))?
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_json()
        .map_err(|e| http_err(url, &e))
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

/// Taille maximale d'un fichier téléchargé (jars, mods, modpacks, téléchargeur Hytale).
pub const MAX_DOWNLOAD: u64 = 4 * 1024 * 1024 * 1024;

/// Télécharge en mémoire une réponse d'au plus `max` octets (lien saisi sur le téléphone).
///
/// # Errors
/// Adresse non HTTPS, erreur réseau, réponse plus grosse que `max`.
pub fn get_capped(url: &str, max: u64) -> Result<Vec<u8>> {
    let too_big = || {
        Error::Invalid(trf!(
            "téléchargement refusé : plus de {} Mio",
            "download refused: more than {} MiB",
            max / 1024 / 1024
        ))
    };
    let mut response = agent().get(url).call().map_err(|e| http_err(url, &e))?;
    if response.body().content_length().is_some_and(|t| t > max) {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    // Un octet de plus que la limite suffit à savoir qu'elle est dépassée.
    response
        .body_mut()
        .as_reader()
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| Error::Invalid(trf!("{url} : {e}", "{url}: {e}")))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max {
        return Err(too_big());
    }
    Ok(bytes)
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
    let too_big = || {
        Error::Invalid(trf!(
            "téléchargement refusé : {url} dépasse {} Gio",
            "download refused: {url} exceeds {} GiB",
            MAX_DOWNLOAD / 1024 / 1024 / 1024
        ))
    };
    if total.is_some_and(|t| t > MAX_DOWNLOAD) {
        return Err(too_big());
    }
    let part = dest.with_extension("part");
    let received = receive(
        &mut response.body_mut().as_reader(),
        &part,
        checksum,
        &|got| progress(got, total),
    )
    .and_then(|state| match state {
        Received::Complete => std::fs::rename(&part, dest).at(dest),
        Received::TooBig => Err(too_big()),
        Received::Corrupt => Err(Error::Checksum(url.to_owned())),
    });
    // Réseau coupé, disque plein, fichier refusé : le morceau reçu ne sert plus à rien.
    if received.is_err() {
        crate::fsutil::remove_leftover(&part);
    }
    received
}

/// Résultat d'une réception menée au bout.
enum Received {
    Complete,
    TooBig,
    Corrupt,
}

/// Écrit la réponse dans `part` en calculant son empreinte.
fn receive(
    reader: &mut dyn Read,
    part: &Path,
    checksum: Option<&Checksum>,
    progress: &dyn Fn(u64),
) -> Result<Received> {
    // Jamais à travers un lien : un `.part` remplacé par un lien symbolique (vers
    // `~/.bashrc`…) ferait écrire le téléchargement ailleurs que dans le dossier prévu.
    let mut file = crate::fsutil::create_fresh(part).at(part)?;
    let mut hasher = Hasher::new(checksum);
    let mut buf = vec![0_u8; 64 * 1024];
    let mut received: u64 = 0;
    loop {
        let n = reader.read(&mut buf).at(part)?;
        let Some(chunk) = buf.get(..n) else { break };
        if chunk.is_empty() {
            break;
        }
        file.write_all(chunk).at(part)?;
        hasher.update(chunk);
        received = received.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        if received > MAX_DOWNLOAD {
            return Ok(Received::TooBig);
        }
        progress(received);
    }
    file.flush().at(part)?;
    Ok(if hasher.matches(checksum) {
        Received::Complete
    } else {
        Received::Corrupt
    })
}

/// Hexadécimal minuscule.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        // Écrire dans une `String` ne peut pas échouer.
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
            // Écrire dans une `String` ne peut pas échouer.
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

/// Formate un nombre d'octets.
#[must_use]
pub fn human_bytes(bytes: u64) -> String {
    const FR: [&str; 4] = ["o", "Kio", "Mio", "Gio"];
    const EN: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let units = if crate::i18n::is_english() { EN } else { FR };
    let (value, unit) = units.iter().skip(1).fold(
        (bytes, units.first().copied().unwrap_or("o")),
        |(v, u), next| if v >= 1024 { (v / 1024, *next) } else { (v, u) },
    );
    format!("{value} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_download_is_an_error_and_a_wrong_hash_is_seen() {
        struct Cut(bool);
        impl Read for Cut {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if std::mem::replace(&mut self.0, true) {
                    return Err(std::io::ErrorKind::ConnectionReset.into());
                }
                buf[..3].copy_from_slice(b"abc");
                Ok(3)
            }
        }
        let root = tempfile::tempdir().unwrap();
        let part = root.path().join("mod.part");
        assert!(receive(&mut Cut(false), &part, None, &|_| {}).is_err());
        let wrong = Checksum::Sha1("00".into());
        let state = receive(&mut &b"abc"[..], &part, Some(&wrong), &|_| {}).unwrap();
        assert!(matches!(state, Received::Corrupt));
    }

    #[test]
    fn downloads_reject_an_untrusted_host_without_a_global_tls_provider() {
        let root = tempfile::tempdir().unwrap();
        let host = crate::Manager::open(crate::Paths::rooted(root.path())).unwrap();
        host.update_global(|g| {
            g.remote.enabled = true;
            g.remote.bind = "127.0.0.1:0".into();
            g.remote.verifier = crate::remote::verifier_of(&[1; 32]);
        })
        .unwrap();
        let listener = crate::remote::serve(&host).unwrap();

        // Utiliser les paramètres TLS des téléchargements, sans le proxy de la machine.
        let config = agent().config();
        assert!(config.https_only());
        let client = ureq::Agent::config_builder()
            .proxy(None)
            .tls_config(config.tls_config().clone())
            .timeout_global(Some(Duration::from_secs(5)))
            .build()
            .new_agent();
        let err = client
            .get(format!("https://{}", listener.addr))
            .call()
            .unwrap_err();
        let cause = match &err {
            ureq::Error::Rustls(e) => Some(e),
            ureq::Error::Io(e) => e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()),
            _ => None,
        };
        assert!(
            matches!(cause, Some(rustls::Error::InvalidCertificate(_))),
            "{err:?}"
        );
    }

    /// Vecteurs connus (« abc ») : une mise à jour de `sha1`/`sha2` ne doit jamais changer les
    /// empreintes (vérification des téléchargements, codes d'accès, empreinte TLS).
    #[test]
    fn hashes_match_known_vectors() {
        let check = |sum: Checksum| {
            let mut h = Hasher::new(Some(&sum));
            h.update(b"abc");
            assert!(h.matches(Some(&sum)), "{sum:?}");
        };
        check(Checksum::Sha1(
            "a9993e364706816aba3e25717850c26c9cd0d89d".into(),
        ));
        check(Checksum::Sha256(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        ));
        check(Checksum::Sha512(
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f".into(),
        ));
        assert_eq!(
            to_hex(&<sha2::Sha256 as sha2::Digest>::digest(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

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
