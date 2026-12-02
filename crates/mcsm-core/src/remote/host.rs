//! Côté hôte : écoute TLS, authentification et sessions.

use crate::{tr, trf};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant};

use rustls::{ServerConnection, StreamOwned};
use serde_json::{Value, json};

use super::{
    Auth, FAILURE_WINDOW, Grant, HostSettings, Identity, MAX_FAILURES, Role, from_hex, op_name,
};
use crate::control::{self, Request};
use crate::error::{Error, Result};
use crate::manager::Manager;
use crate::sync::lock;

/// Compteur de connexions, au total et par adresse.
type Table = Mutex<(usize, HashMap<IpAddr, usize>)>;

/// État anti-abus de l'accès distant : échecs d'authentification et places occupées.
///
/// Possédé par le gestionnaire (et non par des `static`) : il survit aux redémarrages de
/// l'écoute — couper puis rétablir l'accès distant ne lève pas un blocage — et chaque test
/// dispose du sien.
#[derive(Debug, Default)]
pub struct Limits {
    failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    sessions: Table,
    pending: Table,
}

impl Limits {
    fn locked_out(&self, ip: IpAddr) -> bool {
        let mut map = lock(&self.failures);
        map.retain(|_, (_, since)| since.elapsed() < FAILURE_WINDOW);
        map.get(&failure_key(ip))
            .is_some_and(|(n, _)| *n >= MAX_FAILURES)
    }

    fn record_failure(&self, ip: IpAddr) {
        let mut map = lock(&self.failures);
        let entry = map
            .entry(failure_key(ip))
            .or_insert_with(|| (0, Instant::now()));
        entry.0 = entry.0.saturating_add(1);
        drop(map);
    }

    const fn table(&self, pool: Pool) -> &Table {
        match pool {
            Pool::Sessions => &self.sessions,
            Pool::Pending => &self.pending,
        }
    }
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

/// Nom de la machine, communiqué seulement après authentification.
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
        Request::ImportExisting { .. } => Some(tr!(
            "opération réservée à l'hôte",
            "operation reserved to the host"
        )),
        // Une seule ligne : un retour à la ligne glisserait une commande derrière une autre
        // (`say x` puis `auth login device`). Refusé aussi par le gestionnaire.
        Request::SendCommand { command, .. }
            if command.chars().any(crate::manager::is_forbidden_in_command) =>
        {
            Some(tr!(
                "une commande console tient sur une seule ligne, sans caractère de contrôle",
                "a console command fits on a single line, without control characters"
            ))
        }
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
            Some(tr!(
                "les commandes « auth » (compte Hytale du serveur) sont réservées aux codes Admin",
                "“auth” commands (the server's Hytale account) are reserved to Admin codes"
            ))
        }
        r if r.is_file_op() && !settings.allow_files => Some(tr!(
            "l'hôte n'autorise pas l'accès aux fichiers à distance (Paramètres → Ce PC comme hôte)",
            "the host does not allow remote file access (Settings → This PC as host)"
        )),
        // Un chemin Java arbitraire permettrait d'exécuter n'importe quel programme sur l'hôte.
        Request::UpdateSettings {
            java_path: Some(p), ..
        } if !p.as_os_str().is_empty() && !m.javas().iter().any(|j| &j.path == p) => Some(tr!(
            "à distance, java_path doit être une JVM détectée sur l'hôte (voir list_java)",
            "remotely, java_path must be a JVM detected on the host (see list_java)"
        )),
        // Liste exhaustive : toute nouvelle requête doit être examinée pour l'accès distant.
        Request::ListServers
        | Request::ServerInfo { .. }
        | Request::StartServer { .. }
        | Request::StopServer { .. }
        | Request::RestartServer { .. }
        | Request::KillServer { .. }
        | Request::WaitUntilReady { .. }
        | Request::SendCommand { .. }
        | Request::GetLogs { .. }
        | Request::ReadLogFile { .. }
        | Request::CreateServer(_)
        | Request::ImportModpack { .. }
        | Request::AcceptEula { .. }
        | Request::GetProperties { .. }
        | Request::SetProperties { .. }
        | Request::UpdateSettings { .. }
        | Request::ListContent { .. }
        | Request::SearchContent { .. }
        | Request::InstallContent { .. }
        | Request::SetContentEnabled { .. }
        | Request::RemoveContent { .. }
        | Request::Backup { .. }
        | Request::ListBackups { .. }
        | Request::ListVersions { .. }
        | Request::SearchModpacks { .. }
        | Request::ListJava
        | Request::ListJobs
        | Request::ListFiles { .. }
        | Request::ReadFile { .. }
        | Request::WriteFile { .. }
        | Request::EditFile { .. }
        | Request::DeleteFile { .. }
        | Request::GetMetrics { .. }
        | Request::SetCpuCores { .. }
        | Request::CpuTopology
        | Request::DeleteServer { .. }
        | Request::ImportMrpackData { .. }
        | Request::AddContentFile { .. }
        | Request::HytaleLogin { .. }
        | Request::ConfigureHytale { .. }
        | Request::UpdateHytale { .. }
        | Request::ClearJobs
        | Request::Rescan
        | Request::InstallJava { .. }
        | Request::WhoAmI => None,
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

/// Connexions encore non authentifiées au plus : les sessions authentifiées gardent toujours
/// au moins `MAX_SESSIONS - MAX_PENDING` places, même si un attaquant se reconnecte sans cesse
/// depuis plusieurs adresses.
const MAX_PENDING: usize = 16;

/// Connexions non authentifiées au plus par adresse (ou préfixe /64). Quatre plutôt que deux :
/// l'interface d'un PC client ouvre parfois quelques connexions à la fois.
const MAX_PENDING_PER_IP: usize = 4;

/// Compteur concerné par une place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pool {
    /// Toutes les connexions ouvertes.
    Sessions,
    /// Connexions pas encore authentifiées.
    Pending,
}

/// Une place dans un compteur, rendue quand la valeur est lâchée.
struct Slot {
    limits: Arc<Limits>,
    pool: Pool,
    key: IpAddr,
}

impl Slot {
    fn acquire(
        limits: &Arc<Limits>,
        pool: Pool,
        ip: IpAddr,
        (max_total, max_per_ip): (usize, usize),
    ) -> Option<Self> {
        let key = failure_key(ip);
        let mut guard = lock(limits.table(pool));
        let (total, per_ip) = &mut *guard;
        let mine = per_ip.get(&key).copied().unwrap_or(0);
        if *total >= max_total || mine >= max_per_ip {
            return None;
        }
        *total = total.saturating_add(1);
        per_ip.insert(key, mine.saturating_add(1));
        drop(guard);
        Some(Self {
            limits: Arc::clone(limits),
            pool,
            key,
        })
    }

    /// Place de connexion (authentifiée ou non).
    fn session(limits: &Arc<Limits>, ip: IpAddr) -> Option<Self> {
        Self::acquire(
            limits,
            Pool::Sessions,
            ip,
            (MAX_SESSIONS, MAX_SESSIONS_PER_IP),
        )
    }

    /// Place réservée aux connexions en cours d'authentification.
    fn pending(limits: &Arc<Limits>, ip: IpAddr) -> Option<Self> {
        Self::acquire(limits, Pool::Pending, ip, (MAX_PENDING, MAX_PENDING_PER_IP))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut guard = lock(self.limits.table(self.pool));
        let (total, per_ip) = &mut *guard;
        *total = total.saturating_sub(1);
        let left = per_ip
            .get(&self.key)
            .copied()
            .unwrap_or(0)
            .saturating_sub(1);
        if left == 0 {
            per_ip.remove(&self.key);
        } else {
            per_ip.insert(self.key, left);
        }
        drop(guard);
    }
}

/// Temps total accordé avant l'authentification (poignée de main TLS + ligne d'auth).
///
/// Le délai de lecture s'applique à chaque appel : un client qui envoie un octet toutes les
/// 19 s garderait sinon sa place indéfiniment (« slowloris »).
const AUTH_DEADLINE: Duration = Duration::from_secs(10);

/// Garde d'authentification : coupe le socket si la session n'est pas authentifiée avant
/// `deadline` (compté comme un échec d'authentification). Lâcher la valeur renvoyée (authentification réussie ou fin de session) arrête
/// aussitôt la garde, qui ne retient donc pas la connexion au-delà de la session.
/// `None` si la garde ne peut pas être posée (la connexion est alors refusée).
fn auth_deadline(
    tcp: &TcpStream,
    ip: IpAddr,
    deadline: Duration,
    limits: Arc<Limits>,
) -> Option<mpsc::Sender<()>> {
    let watch = tcp.try_clone().ok()?;
    let (disarm, armed) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("mcsm-auth-deadline".into())
        .spawn(move || {
            if matches!(
                armed.recv_timeout(deadline),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                // Compté comme un échec : à force, l'adresse est bloquée dès l'acceptation.
                limits.record_failure(ip);
                // Ignoré volontairement : le client a pu fermer la connexion de lui-même.
                let _ = watch.shutdown(Shutdown::Both);
            }
        })
        .ok()?;
    Some(disarm)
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

/// Lit la ligne d'authentification et vérifie le jeton. Échec : compté (blocage de
/// l'adresse après plusieurs), ralenti d'1 s et signalé au client.
fn authenticate(
    stream: &mut BufReader<TlsServer>,
    ip: IpAddr,
    settings: &HostSettings,
    limits: &Limits,
) -> Option<Grant> {
    // Pas de ligne d'authentification (simple vérification d'empreinte) : pas un échec.
    let auth_line = read_line(stream, MAX_AUTH_LINE)?;
    if limits.locked_out(ip) {
        // Au mieux : le refus vaut avec ou sans message (le client a pu déjà partir).
        let _ = send_line(
            stream,
            &json!({"ok": false, "error": tr!("trop de tentatives depuis cette adresse — réessaie dans 15 minutes", "too many attempts from this address — try again in 15 minutes")}),
        );
        return None;
    }
    let grant = serde_json::from_str::<Auth>(&auth_line)
        .ok()
        .and_then(|a| from_hex(&a.token).ok())
        .and_then(|token| settings.grant_for(&token));
    if grant.is_none() {
        limits.record_failure(ip);
        std::thread::sleep(Duration::from_secs(1));
        // Au mieux : le refus vaut avec ou sans message.
        let _ = send_line(
            stream,
            &json!({"ok": false, "error": tr!("code de connexion invalide ou révoqué", "invalid or revoked access code")}),
        );
    }
    grant
}

fn session(
    manager: &Weak<Manager>,
    tcp: TcpStream,
    peer: SocketAddr,
    config: Arc<rustls::ServerConfig>,
    pending: Slot,
) {
    let limits = Arc::clone(&pending.limits);
    let ip = peer.ip();
    // Délais obligatoires : sans eux, un client muet ou qui ne lit jamais ses réponses
    // bloquerait un fil indéfiniment. Impossible à poser : connexion refusée.
    let timeouts = tcp
        .set_read_timeout(Some(Duration::from_secs(20)))
        .and_then(|()| tcp.set_write_timeout(Some(Duration::from_secs(60))));
    if timeouts.is_err() {
        return;
    }
    // Coupe la connexion si elle n'est pas authentifiée à temps, quel que soit le rythme
    // auquel le client envoie ses octets (poignée de main TLS comprise).
    let Some(deadline) = auth_deadline(&tcp, ip, AUTH_DEADLINE, Arc::clone(&limits)) else {
        return;
    };
    let Ok(conn) = ServerConnection::new(config) else {
        return;
    };
    let mut stream = BufReader::new(StreamOwned::new(conn, tcp));
    let Some(m) = manager.upgrade() else { return };
    let settings = current_settings(&m);
    drop(m);
    // Avant authentification, rien qui identifie la machine ou la version de MCSM : le
    // sel suffit au client. Les champs restent présents et non vides pour les clients
    // existants (dont l'appli Android), qui les exigent.
    let hello = json!({"mcsm": "", "salt": settings.salt, "host": "mcsm"});
    if send_line(&mut stream, &hello).is_err() {
        return;
    }
    let Some(grant) = authenticate(&mut stream, ip, &settings, &limits) else {
        return;
    };
    // Version et nom de machine : seulement pour un client authentifié (champs ignorés par
    // les anciens clients).
    let welcome = json!({
        "ok": true,
        "data": grant,
        "mcsm": env!("CARGO_PKG_VERSION"),
        "host": hostname(),
    });
    if send_line(&mut stream, &welcome).is_err() {
        return;
    }
    drop(deadline);
    // Authentifiée : la place « en attente » est libérée pour les suivants.
    drop(pending);
    // Session authentifiée : délai d'inactivité plus long (en cas d'échec, le délai court
    // déjà posé reste en place, ce qui est le choix sûr).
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
            // Au mieux : la session est fermée dans tous les cas.
            let _ = send_line(
                &mut stream,
                &json!({"ok": false, "error": tr!("accès révoqué par l'hôte", "access revoked by the host")}),
            );
            return;
        };
        role = grant.role;
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(Request::WhoAmI) => json!({"ok": true, "data": grant}),
            Ok(req) if !grant.role.allows(&req) => json!({
                "ok": false,
                "error": trf!(
                    "ton code « {} » ({}) ne permet pas « {} » — demande un code {} à l'hôte", "your code “{}” ({}) does not allow “{}” — ask the host for an {} code",
                    grant.label,
                    grant.role.label(),
                    op_name(&req).unwrap_or_default(),
                    if Role::Operator.allows(&req) { Role::Operator } else { Role::Admin }.label()
                )
            }),
            Ok(req) => refused_remotely(&m, &current, &req, grant.role).map_or_else(
                || {
                    let mut response = control::respond_value(&m, &line);
                    if grant.role != Role::Admin {
                        super::redact::for_limited_role(&req, &mut response);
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
        return Err(Error::Invalid(
            tr!(
                "génère d'abord un code de connexion",
                "generate an access code first"
            )
            .into(),
        ));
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
        .ok_or_else(|| {
            Error::Remote(trf!(
                "{} : port déjà utilisé",
                "{}: port already in use",
                settings.bind
            ))
        })?;
    let addr = listener
        .local_addr()
        .map_err(|e| Error::Remote(e.to_string()))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| Error::Remote(e.to_string()))?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let weak = Arc::downgrade(manager);
    let limits = manager.remote_limits();
    std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((tcp, peer)) => {
                    // Adresse bloquée (échecs répétés, délais d'authentification dépassés) ou
                    // trop de connexions ouvertes : fermeture immédiate, avant même TLS.
                    if limits.locked_out(peer.ip()) {
                        continue;
                    }
                    let Some(slot) = Slot::session(&limits, peer.ip()) else {
                        continue;
                    };
                    let Some(pending) = Slot::pending(&limits, peer.ip()) else {
                        continue;
                    };
                    // Le socket d'écoute est non bloquant ; la session doit être bloquante.
                    if tcp.set_nonblocking(false).is_err() {
                        continue;
                    }
                    let (weak, config) = (Weak::clone(&weak), Arc::clone(&config));
                    std::thread::spawn(move || {
                        session(&weak, tcp, peer, config, pending);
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
        let limits = Arc::new(Limits::default());
        let ip: IpAddr = "203.0.113.7".parse().expect("ip");
        let slots: Vec<Slot> = (0..MAX_SESSIONS_PER_IP)
            .map(|_| Slot::session(&limits, ip).expect("place libre"))
            .collect();
        assert!(Slot::session(&limits, ip).is_none());
        let other: IpAddr = "203.0.113.8".parse().expect("ip");
        assert!(Slot::session(&limits, other).is_some());
        drop(slots);
        assert!(Slot::session(&limits, ip).is_some());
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
    fn auth_deadline_cuts_slow_clients() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("écoute");
        let addr = listener.local_addr().expect("adresse");
        // Client lent : n'envoie rien. La garde coupe au bout du délai.
        let mut slow = TcpStream::connect(addr).expect("connexion");
        let (server_side, _) = listener.accept().expect("accept");
        let test_ip: IpAddr = "192.0.2.77".parse().expect("ip");
        let limits = Arc::new(Limits::default());
        let guard = auth_deadline(
            &server_side,
            test_ip,
            Duration::from_millis(200),
            Arc::clone(&limits),
        );
        assert!(guard.is_some());
        slow.set_read_timeout(Some(Duration::from_secs(5)))
            .expect("délai");
        let start = Instant::now();
        let mut buf = [0_u8; 1];
        let closed = matches!(slow.read(&mut buf), Ok(0) | Err(_));
        assert!(closed && start.elapsed() < Duration::from_secs(3));
        drop(guard);
        // Le délai dépassé compte comme un échec pour l'adresse.
        let count = lock(&limits.failures).get(&test_ip).map_or(0, |(n, _)| *n);
        assert_eq!(count, 1);

        // Client authentifié à temps : la garde levée ne coupe rien.
        let mut quick = TcpStream::connect(addr).expect("connexion");
        let (server_side, _) = listener.accept().expect("accept");
        drop(auth_deadline(
            &server_side,
            test_ip,
            Duration::from_millis(200),
            Arc::clone(&limits),
        ));
        std::thread::sleep(Duration::from_millis(400));
        (&server_side).write_all(b"ok\n").expect("écriture");
        quick
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("délai");
        let mut got = [0_u8; 3];
        quick.read_exact(&mut got).expect("toujours connecté");
        assert_eq!(&got, b"ok\n");
    }

    #[test]
    fn lockout_after_repeated_failures_is_per_instance() {
        let limits = Limits::default();
        let ip: IpAddr = "192.0.2.10".parse().expect("ip");
        (0..MAX_FAILURES).for_each(|_| limits.record_failure(ip));
        assert!(limits.locked_out(ip));
        // Un autre état (autre gestionnaire, autre test) n'est pas touché.
        assert!(!Limits::default().locked_out(ip));
    }

    #[test]
    fn pending_connections_are_capped() {
        let limits = Arc::new(Limits::default());
        let ip: IpAddr = "198.51.100.9".parse().expect("ip");
        let mine: Vec<Slot> = (0..MAX_PENDING_PER_IP)
            .map(|_| Slot::pending(&limits, ip).expect("place libre"))
            .collect();
        assert!(Slot::pending(&limits, ip).is_none());
        // Les autres adresses se partagent le reste, jamais plus de MAX_PENDING au total.
        let others: Vec<Slot> = (1..=255_u8)
            .filter_map(|n| Slot::pending(&limits, IpAddr::from([198, 51, 101, n])))
            .collect();
        assert_eq!(mine.len().saturating_add(others.len()), MAX_PENDING);
        drop(others);
        drop(mine);
        assert!(Slot::pending(&limits, ip).is_some());
    }
}
