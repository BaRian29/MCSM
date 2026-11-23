//! Côté hôte : écoute TLS, authentification et sessions.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use rustls::{ServerConnection, StreamOwned};
use serde_json::{Value, json};

use super::{Auth, FAILURE_WINDOW, HostSettings, Identity, MAX_FAILURES, Role, from_hex, op_name};
use crate::control::{self, Request};
use crate::error::{Error, Result};
use crate::manager::Manager;

fn failures() -> &'static Mutex<HashMap<IpAddr, (u32, Instant)>> {
    static FAILURES: OnceLock<Mutex<HashMap<IpAddr, (u32, Instant)>>> = OnceLock::new();
    FAILURES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clé de blocage : l'adresse IPv4, ou le préfixe /64 en IPv6 (un attaquant dispose en
/// général de tout un /64 et pourrait sinon changer d'adresse à chaque essai).
fn failure_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            let mut segments = v6.segments();
            segments.iter_mut().skip(4).for_each(|s| *s = 0);
            IpAddr::V6(segments.into())
        }
    }
}

fn locked_out(ip: IpAddr) -> bool {
    let mut map = failures().lock().unwrap_or_else(PoisonError::into_inner);
    map.retain(|_, (_, since)| since.elapsed() < FAILURE_WINDOW);
    map.get(&failure_key(ip))
        .is_some_and(|(n, _)| *n >= MAX_FAILURES)
}

fn record_failure(ip: IpAddr) {
    let mut map = failures().lock().unwrap_or_else(PoisonError::into_inner);
    let entry = map
        .entry(failure_key(ip))
        .or_insert_with(|| (0, Instant::now()));
    entry.0 = entry.0.saturating_add(1);
    drop(map);
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|h| h.trim().to_owned())
        .ok()
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "mcsm".to_owned())
}

/// Réglages relus sur disque : un code régénéré par une autre instance (`mcsm host code`)
/// révoque aussitôt les sessions de l'hôte en cours d'exécution.
fn current_settings(m: &Manager) -> HostSettings {
    crate::registry::GlobalConfig::load(m.paths()).map_or_else(|_| m.global().remote, |g| g.remote)
}

/// Motif de refus d'une requête distante, le cas échéant.
fn refused_remotely(
    m: &Manager,
    settings: &HostSettings,
    req: &Request,
    role: Role,
) -> Option<&'static str> {
    match req {
        Request::ImportExisting { .. } => Some("opération réservée à l'hôte"),
        // La console Hytale gère aussi le compte lié au serveur (`auth login`, `auth logout`…) :
        // un Opérateur pourrait sinon le rattacher à son propre compte.
        Request::SendCommand { command, .. }
            if role != Role::Admin
                && command
                    .trim()
                    .trim_start_matches('/')
                    .to_ascii_lowercase()
                    .starts_with("auth") =>
        {
            Some("les commandes « auth » (compte Hytale du serveur) sont réservées aux codes Admin")
        }
        r if r.is_file_op() && !settings.allow_files => Some(
            "l'hôte n'autorise pas l'accès aux fichiers à distance (Paramètres → Ce PC comme hôte)",
        ),
        // Un chemin Java arbitraire permettrait d'exécuter n'importe quel programme sur l'hôte.
        Request::UpdateSettings {
            java_path: Some(p), ..
        } if !p.as_os_str().is_empty() && !m.javas().iter().any(|j| &j.path == p) => {
            Some("à distance, java_path doit être une JVM détectée sur l'hôte (voir list_java)")
        }
        _ => None,
    }
}

/// Masque utilisé à la place des secrets.
const MASK: &str = "••••••";

/// Clé de configuration sensible (mot de passe RCON, secret, jeton de bot…) ?
fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    [
        "password", "secret", "token", "apikey", "api_key", "api-key",
    ]
    .iter()
    .any(|w| k.contains(w))
}

/// Masque la valeur des lignes `clé = valeur` / `clé: valeur` dont la clé est sensible.
fn redact_text(text: &str) -> String {
    text.lines()
        .map(|line| {
            let sep = line.find(['=', ':']);
            match sep.and_then(|i| line.get(..i).map(|k| (i, k))) {
                Some((i, key)) if is_secret_key(key) => {
                    let (head, _) = line.split_at(i.saturating_add(1));
                    format!("{head} {MASK}")
                }
                _ => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Rôles Lecture et Opérateur : les mots de passe et jetons des fichiers de configuration
/// (`rcon.password`, `Password` Hytale, jetons de bots Discord dans les configs de mods…)
/// sont masqués, sinon un simple code Lecture donnerait par exemple l'accès RCON.
fn redact_secrets(req: &Request, response: &mut Value) {
    let Some(data) = response.get_mut("data") else {
        return;
    };
    match req {
        Request::GetProperties { .. } => {
            if let Some(map) = data.as_object_mut() {
                map.iter_mut()
                    .filter(|(k, v)| is_secret_key(k) && v.as_str().is_some_and(|s| !s.is_empty()))
                    .for_each(|(_, v)| *v = json!(MASK));
            }
        }
        Request::ReadFile { .. } => {
            if let Some(content) = data.get_mut("content") {
                let redacted = content.as_str().map(redact_text);
                if let Some(text) = redacted {
                    *content = json!(text);
                }
            }
        }
        _ => {}
    }
}

type TlsServer = StreamOwned<ServerConnection, TcpStream>;

fn send_line(stream: &mut BufReader<TlsServer>, value: &Value) -> std::io::Result<()> {
    let w = stream.get_mut();
    writeln!(w, "{value}")?;
    w.flush()
}

/// Taille maximale de la ligne d'authentification (avant authentification).
const MAX_AUTH_LINE: u64 = 4 * 1024;
/// Taille maximale d'une requête Admin (fichiers de mods envoyés en base64).
const MAX_REQUEST_LINE: u64 = 160 * 1024 * 1024;
/// Taille maximale d'une requête Lecture / Opérateur (aucune ne transporte de fichier) :
/// la ligne est lue avant de savoir si l'opération est permise.
const MAX_LIMITED_LINE: u64 = 1024 * 1024;

const fn request_limit(role: Role) -> u64 {
    match role {
        Role::Admin => MAX_REQUEST_LINE,
        Role::Viewer | Role::Operator => MAX_LIMITED_LINE,
    }
}
/// Connexions simultanées au plus (protège des connexions laissées ouvertes).
const MAX_SESSIONS: usize = 64;

/// Connexions simultanées au plus depuis une même adresse (ou préfixe /64) : un seul
/// attaquant ne peut pas occuper toutes les places et bloquer les PC légitimes.
const MAX_SESSIONS_PER_IP: usize = 8;

/// Sessions ouvertes, au total et par adresse.
fn sessions() -> &'static Mutex<(usize, HashMap<IpAddr, usize>)> {
    static SESSIONS: OnceLock<Mutex<(usize, HashMap<IpAddr, usize>)>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new((0, HashMap::new())))
}

/// Compte une session ouverte tant qu'il existe.
struct SessionSlot(IpAddr);

impl SessionSlot {
    fn acquire(ip: IpAddr) -> Option<Self> {
        let key = failure_key(ip);
        let mut guard = sessions().lock().unwrap_or_else(PoisonError::into_inner);
        let (total, per_ip) = &mut *guard;
        let mine = per_ip.get(&key).copied().unwrap_or(0);
        if *total >= MAX_SESSIONS || mine >= MAX_SESSIONS_PER_IP {
            return None;
        }
        *total = total.saturating_add(1);
        per_ip.insert(key, mine.saturating_add(1));
        drop(guard);
        Some(Self(key))
    }
}

impl Drop for SessionSlot {
    fn drop(&mut self) {
        let mut guard = sessions().lock().unwrap_or_else(PoisonError::into_inner);
        let (total, per_ip) = &mut *guard;
        *total = total.saturating_sub(1);
        let left = per_ip.get(&self.0).copied().unwrap_or(0).saturating_sub(1);
        if left == 0 {
            per_ip.remove(&self.0);
        } else {
            per_ip.insert(self.0, left);
        }
        drop(guard);
    }
}

/// Lit une ligne complète d'au plus `limit` octets ; `None` si la connexion se ferme ou si
/// la ligne est trop longue (la session est alors abandonnée).
fn read_line(stream: &mut BufReader<TlsServer>, limit: u64) -> Option<String> {
    let mut line = String::new();
    match stream.by_ref().take(limit).read_line(&mut line) {
        Ok(n) if n > 0 && line.ends_with('\n') => Some(line),
        _ => None,
    }
}

fn session(
    manager: &Weak<Manager>,
    tcp: TcpStream,
    peer: SocketAddr,
    config: Arc<rustls::ServerConfig>,
) {
    let ip = peer.ip();
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(20)));
    // Un client qui ne lit jamais ses réponses ne doit pas bloquer un fil indéfiniment.
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(60)));
    let Ok(conn) = ServerConnection::new(config) else {
        return;
    };
    let mut stream = BufReader::new(StreamOwned::new(conn, tcp));
    let Some(m) = manager.upgrade() else { return };
    let settings = current_settings(&m);
    drop(m);
    let hello =
        json!({"mcsm": env!("CARGO_PKG_VERSION"), "salt": settings.salt, "host": hostname()});
    if send_line(&mut stream, &hello).is_err() {
        return;
    }
    // Pas de ligne d'authentification (simple vérification d'empreinte) : pas un échec.
    let Some(auth_line) = read_line(&mut stream, MAX_AUTH_LINE) else {
        return;
    };
    if locked_out(ip) {
        let _ = send_line(
            &mut stream,
            &json!({"ok": false, "error": "trop de tentatives depuis cette adresse — réessaie dans 15 minutes"}),
        );
        return;
    }
    let token = serde_json::from_str::<Auth>(&auth_line)
        .ok()
        .and_then(|a| from_hex(&a.token).ok());
    let grant = token.and_then(|t| settings.grant_for(&t));
    let valid = grant.is_some();
    if !valid {
        record_failure(ip);
        std::thread::sleep(Duration::from_secs(1));
        let _ = send_line(
            &mut stream,
            &json!({"ok": false, "error": "code de connexion invalide ou révoqué"}),
        );
        return;
    }
    let Some(grant) = grant else { return };
    if send_line(&mut stream, &json!({"ok": true, "data": grant})).is_err() {
        return;
    }
    // Session authentifiée : délai d'inactivité plus long.
    let _ = stream
        .get_ref()
        .sock
        .set_read_timeout(Some(Duration::from_secs(30 * 60)));
    let mut role = grant.role;
    while let Some(line) = read_line(&mut stream, request_limit(role)) {
        let Some(m) = manager.upgrade() else { return };
        // Code révoqué ou accès coupé : la session tombe. Le rôle est relu à chaque requête.
        let current = current_settings(&m);
        let Some(grant) = current.current_grant(&grant.id).filter(|_| current.enabled) else {
            let _ = send_line(
                &mut stream,
                &json!({"ok": false, "error": "accès révoqué par l'hôte"}),
            );
            return;
        };
        role = grant.role;
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(Request::WhoAmI) => json!({"ok": true, "data": grant}),
            Ok(req) if !grant.role.allows(&req) => json!({
                "ok": false,
                "error": format!(
                    "ton code « {} » ({}) ne permet pas « {} » — demande un code {} à l'hôte",
                    grant.label,
                    grant.role.label(),
                    op_name(&req).unwrap_or_default(),
                    if Role::Operator.allows(&req) { "Opérateur" } else { "Admin" }
                )
            }),
            Ok(req) => refused_remotely(&m, &current, &req, grant.role).map_or_else(
                || {
                    let mut response = control::respond_value(&m, &line);
                    if grant.role != Role::Admin {
                        redact_secrets(&req, &mut response);
                    }
                    response
                },
                |why| json!({"ok": false, "error": why}),
            ),
            Err(_) => control::respond_value(&m, &line),
        };
        drop(m);
        if send_line(&mut stream, &response).is_err() {
            return;
        }
    }
}

/// Écouteur distant en cours ; s'arrête avec [`Listener::stop`] ou à sa destruction.
#[derive(Debug)]
pub struct Listener {
    pub addr: SocketAddr,
    pub fingerprint: String,
    stop: Arc<AtomicBool>,
}

impl Listener {
    /// Arrête d'accepter de nouvelles connexions.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Démarre l'écoute TLS selon les réglages de l'hôte.
///
/// # Errors
/// Pas de code généré, adresse invalide, port occupé, erreur TLS.
pub fn serve(manager: &Arc<Manager>) -> Result<Listener> {
    let settings = manager.global().remote;
    if !settings.has_code() {
        return Err(Error::Invalid("génère d'abord un code de connexion".into()));
    }
    let identity = Identity::load_or_create(manager.paths())?;
    let config = identity.server_config()?;
    // L'écouteur précédent peut mettre jusqu'à 200 ms à libérer le port.
    let listener = (0..10)
        .map(|attempt| {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(150));
            }
            TcpListener::bind(&settings.bind)
        })
        .find_map(std::result::Result::ok)
        .ok_or_else(|| Error::Remote(format!("{} : port déjà utilisé", settings.bind)))?;
    let addr = listener
        .local_addr()
        .map_err(|e| Error::Remote(e.to_string()))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| Error::Remote(e.to_string()))?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let weak = Arc::downgrade(manager);
    std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((tcp, peer)) => {
                    // Trop de connexions ouvertes : on refuse simplement (fermeture).
                    let Some(slot) = SessionSlot::acquire(peer.ip()) else {
                        continue;
                    };
                    let _ = tcp.set_nonblocking(false);
                    let (weak, config) = (Weak::clone(&weak), Arc::clone(&config));
                    std::thread::spawn(move || {
                        session(&weak, tcp, peer, config);
                        drop(slot);
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    });
    Ok(Listener {
        addr,
        fingerprint: identity.fingerprint(),
        stop,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_capped_per_address() {
        let ip: IpAddr = "203.0.113.7".parse().expect("ip");
        let slots: Vec<SessionSlot> = (0..MAX_SESSIONS_PER_IP)
            .map(|_| SessionSlot::acquire(ip).expect("place libre"))
            .collect();
        assert!(SessionSlot::acquire(ip).is_none());
        let other: IpAddr = "203.0.113.8".parse().expect("ip");
        assert!(SessionSlot::acquire(other).is_some());
        drop(slots);
        assert!(SessionSlot::acquire(ip).is_some());
    }

    #[test]
    fn ipv6_lockout_uses_prefix() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().expect("ip");
        let b: IpAddr = "2001:db8:1:2:bbbb::9".parse().expect("ip");
        assert_eq!(failure_key(a), failure_key(b));
        let v4: IpAddr = "192.168.1.5".parse().expect("ip");
        assert_eq!(failure_key(v4), v4);
    }

    #[test]
    fn masks_secrets_for_limited_roles() {
        let text = "motd=Salut\nrcon.password=hunter2\n  \"Password\": \"abc\",\ntoken: xoxb-123\nmax-players=20";
        let out = redact_text(text);
        assert!(!out.contains("hunter2") && !out.contains("abc") && !out.contains("xoxb"));
        assert!(out.contains("motd=Salut") && out.contains("max-players=20"));
        let mut resp =
            json!({"ok": true, "data": {"rcon.password": "x", "motd": "m", "Password": ""}});
        redact_secrets(&Request::GetProperties { server: "a".into() }, &mut resp);
        assert_eq!(resp["data"]["rcon.password"], MASK);
        assert_eq!(resp["data"]["motd"], "m");
        assert_eq!(resp["data"]["Password"], "");
    }
}
