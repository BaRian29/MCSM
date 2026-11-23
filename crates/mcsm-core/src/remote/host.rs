//! Côté hôte : écoute TLS, authentification et sessions.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

fn locked_out(ip: IpAddr) -> bool {
    let mut map = failures().lock().unwrap_or_else(PoisonError::into_inner);
    map.retain(|_, (_, since)| since.elapsed() < FAILURE_WINDOW);
    map.get(&ip).is_some_and(|(n, _)| *n >= MAX_FAILURES)
}

fn record_failure(ip: IpAddr) {
    let mut map = failures().lock().unwrap_or_else(PoisonError::into_inner);
    let entry = map.entry(ip).or_insert_with(|| (0, Instant::now()));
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
fn refused_remotely(m: &Manager, settings: &HostSettings, req: &Request) -> Option<&'static str> {
    match req {
        Request::ImportExisting { .. } => Some("opération réservée à l'hôte"),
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

type TlsServer = StreamOwned<ServerConnection, TcpStream>;

fn send_line(stream: &mut BufReader<TlsServer>, value: &Value) -> std::io::Result<()> {
    let w = stream.get_mut();
    writeln!(w, "{value}")?;
    w.flush()
}

/// Taille maximale de la ligne d'authentification (avant authentification).
const MAX_AUTH_LINE: u64 = 4 * 1024;
/// Taille maximale d'une requête authentifiée (fichiers de mods envoyés en base64).
const MAX_REQUEST_LINE: u64 = 160 * 1024 * 1024;
/// Connexions simultanées au plus (protège des connexions laissées ouvertes).
const MAX_SESSIONS: usize = 64;

static SESSIONS: AtomicUsize = AtomicUsize::new(0);

/// Compte une session ouverte tant qu'il existe.
struct SessionSlot;

impl SessionSlot {
    fn acquire() -> Option<Self> {
        SESSIONS
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < MAX_SESSIONS).then(|| n.saturating_add(1))
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for SessionSlot {
    fn drop(&mut self) {
        let _ = SESSIONS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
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
    while let Some(line) = read_line(&mut stream, MAX_REQUEST_LINE) {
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
            Ok(req) => refused_remotely(&m, &current, &req).map_or_else(
                || control::respond_value(&m, &line),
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
                    let Some(slot) = SessionSlot::acquire() else {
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
