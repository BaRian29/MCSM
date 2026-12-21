//! Côté hôte : écoute TLS, authentification et sessions.

use crate::{tr, trf};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt as _;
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
    failures: Mutex<HashMap<IpAddr, Strikes>>,
    /// Refus notés au journal des actions par code, dans l'heure en cours.
    refusals: Mutex<HashMap<String, (u32, Instant)>>,
    /// Nouvelles connexions par adresse dans la minute en cours.
    rate: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    /// Dernier nettoyage des deux tables ci-dessus (au plus une fois par seconde).
    pruned: Mutex<Option<Instant>>,
    sessions: Table,
    pending: Table,
}

/// Échecs d'une adresse : blocage de 15 min, puis double à chaque récidive (jusqu'à 24 h).
#[derive(Debug, Clone, Copy)]
struct Strikes {
    /// Échecs depuis `since` (fenêtre de 15 min).
    count: u32,
    since: Instant,
    /// Blocages déjà subis (mémoire de 24 h).
    lockouts: u32,
    until: Option<Instant>,
}

/// Durée du blocage après `lockouts` blocages : 15 min, 30 min, 1 h… plafonnée à 24 h.
fn lockout_duration(lockouts: u32) -> Duration {
    let factor = 1_u32 << lockouts.saturating_sub(1).min(7);
    FAILURE_WINDOW.saturating_mul(factor).min(MAX_LOCKOUT)
}

/// Blocage le plus long, et durée pendant laquelle une récidive est retenue.
const MAX_LOCKOUT: Duration = Duration::from_hours(24);

/// Nouvelles connexions acceptées par adresse et par minute (avant même TLS) : un client
/// légitime en ouvre quelques-unes, un scanner ou une inondation bien plus.
const MAX_CONNECTIONS_PER_MINUTE: u32 = 20;

/// Adresses (ou préfixes /64) suivies au plus par table : un attaquant qui dispose de
/// nombreux préfixes IPv6 ne peut pas faire grossir la mémoire ni ralentir l'acceptation.
const MAX_TRACKED: usize = 50_000;

/// Refus d'un même code notés au journal des actions, par heure.
const REFUSALS_LOGGED: u32 = 20;

impl Limits {
    /// Faut-il noter ce refus du code `code` au journal des actions ?
    fn log_refusal(&self, code: &str) -> bool {
        let mut table = lock(&self.refusals);
        table.retain(|_, (_, since)| since.elapsed() < Duration::from_hours(1));
        let (count, _) = table
            .entry(code.to_owned())
            .or_insert_with(|| (0, Instant::now()));
        *count = count.saturating_add(1);
        let logged = *count <= REFUSALS_LOGGED;
        drop(table);
        logged
    }

    /// Nettoyage des entrées périmées, au plus une fois par seconde : le parcourir à chaque
    /// connexion coûterait cher avec des tables pleines.
    fn prune(&self) {
        let mut pruned = lock(&self.pruned);
        if pruned.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        *pruned = Some(Instant::now());
        drop(pruned);
        let now = Instant::now();
        lock(&self.failures)
            .retain(|_, s| s.since.elapsed() < MAX_LOCKOUT || s.until.is_some_and(|u| u > now));
        lock(&self.rate).retain(|_, (_, since)| since.elapsed() < Duration::from_mins(1));
    }

    fn locked_out(&self, ip: IpAddr) -> bool {
        self.prune();
        let map = lock(&self.failures);
        map.get(&failure_key(ip))
            .and_then(|s| s.until)
            .is_some_and(|until| until > Instant::now())
    }

    /// Compte un échec ; renvoie la durée du blocage s'il vient d'être déclenché.
    fn record_failure(&self, ip: IpAddr) -> Option<Duration> {
        let now = Instant::now();
        let key = failure_key(ip);
        let mut map = lock(&self.failures);
        if map.len() >= MAX_TRACKED && !map.contains_key(&key) {
            // Table pleine : seuls les blocages en cours sont gardés.
            map.retain(|_, s| s.until.is_some_and(|u| u > now));
            if map.len() >= MAX_TRACKED {
                return None;
            }
        }
        let s = map.entry(key).or_insert(Strikes {
            count: 0,
            since: now,
            lockouts: 0,
            until: None,
        });
        if s.since.elapsed() >= FAILURE_WINDOW {
            s.count = 0;
            s.since = now;
        }
        s.count = s.count.saturating_add(1);
        let blocked = (s.count >= MAX_FAILURES).then(|| {
            s.lockouts = s.lockouts.saturating_add(1);
            s.count = 0;
            let duration = lockout_duration(s.lockouts);
            s.until = now.checked_add(duration);
            duration
        });
        drop(map);
        blocked
    }

    /// Nouvelle connexion de `ip` : `false` au-delà du plafond par minute.
    fn connection_allowed(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        self.prune();
        let mut map = lock(&self.rate);
        let key = failure_key(ip);
        // Inondation depuis un très grand nombre d'adresses : les nouvelles sont refusées.
        if map.len() >= MAX_TRACKED && !map.contains_key(&key) {
            return false;
        }
        let entry = map.entry(key).or_insert((0, now));
        // Minute écoulée (entrée pas encore nettoyée) : nouvelle fenêtre.
        if entry.1.elapsed() >= Duration::from_mins(1) {
            *entry = (0, now);
        }
        entry.0 = entry.0.saturating_add(1);
        let allowed = entry.0 <= MAX_CONNECTIONS_PER_MINUTE;
        drop(map);
        allowed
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
    // Si les droits ne sont plus vérifiables, refuser la connexion plutôt que de
    // réutiliser des autorisations en cache. Par défaut, aucun code n'est actif.
    crate::registry::GlobalConfig::load(m.paths())
        .unwrap_or_default()
        .remote
}

/// Code Admin accepté depuis cette adresse ? Hors du réseau local ou d'un VPN, seulement si
/// l'hôte l'autorise explicitement.
fn admin_allowed(settings: &HostSettings, role: Role, ip: IpAddr) -> bool {
    role != Role::Admin || settings.admin_from_internet || super::is_local_network(ip)
}

fn admin_refusal() -> &'static str {
    tr!(
        "les codes Admin ne sont acceptés que depuis le réseau local ou un VPN (Tailscale, WireGuard) ; l'hôte peut les autoriser depuis Internet dans Paramètres → Ce PC comme hôte",
        "Admin codes are only accepted from the local network or a VPN (Tailscale, WireGuard); the host can allow them from the Internet in Settings → This PC as host"
    )
}

/// Code valide : accepté d'ici ? (Code Admin depuis Internet sans autorisation : refusé.)
/// La connexion est notée dans le journal dans les deux cas.
fn admit(
    stream: &mut BufReader<TlsServer>,
    settings: &HostSettings,
    grant: &Grant,
    ip: IpAddr,
    journal: &Journal,
) -> bool {
    if !admin_allowed(settings, grant.role, ip) {
        journal.refused(
            ip,
            Some(grant),
            &trf!(
                "code Admin « {} » refusé : utilisé depuis Internet",
                "Admin code “{}” refused: used from the Internet",
                grant.label
            ),
        );
        // Au mieux : le refus vaut avec ou sans message.
        let _ = send_line(stream, &json!({"ok": false, "error": admin_refusal()}));
        return false;
    }
    journal.signed_in(
        ip,
        grant,
        &trf!(
            "connexion avec le code « {} » ({})",
            "signed in with code “{}” ({})",
            grant.label,
            grant.role.label()
        ),
    );
    true
}

/// Journal des connexions distantes (`remote-access.log`, privé), lisible dans les Paramètres :
/// connexions, échecs, blocages, refus. Limité à 1 Mio (l'ancien est gardé en `.1`).
#[derive(Debug, Clone)]
pub struct Journal {
    path: std::path::PathBuf,
    paths: crate::paths::Paths,
}

/// Taille au-delà de laquelle le journal est renouvelé.
const JOURNAL_MAX: u64 = 1024 * 1024;

impl Journal {
    fn new(m: &Manager) -> Self {
        Self {
            path: journal_path(m.paths()),
            paths: m.paths().clone(),
        }
    }

    /// Connexion acceptée avec ce code.
    fn signed_in(&self, ip: IpAddr, grant: &Grant, event: &str) {
        self.audit(ip, Some(grant), event, true);
        self.write(ip, event);
    }

    /// Échec, refus ou blocage.
    fn refused(&self, ip: IpAddr, grant: Option<&Grant>, event: &str) {
        self.audit(ip, grant, event, false);
        self.write(ip, event);
    }

    /// Aussi dans le journal des actions, avec les actions faites pendant la session.
    fn audit(&self, ip: IpAddr, grant: Option<&Grant>, event: &str, ok: bool) {
        let origin = crate::audit::Origin::Remote {
            code: grant.map(|g| g.label.clone()),
            role: grant.map(|g| g.role),
            ip: ip.to_string(),
        };
        let mut entry = crate::audit::Entry::now(origin, "connection", None, "");
        if ok {
            event.clone_into(&mut entry.detail);
        } else {
            entry.ok = false;
            entry.error = Some(event.to_owned());
        }
        crate::audit::record(&self.paths, &entry);
    }

    fn write(&self, ip: IpAddr, event: &str) {
        use std::io::Write as _;
        if std::fs::metadata(&self.path).is_ok_and(|meta| meta.len() > JOURNAL_MAX) {
            // Au mieux : sans renommage, le journal continue simplement de grandir un peu.
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
        }
        let line = format!(
            "{}  {:<39}  {event}\n",
            crate::TimestampFormat::Journal.now(),
            ip
        );
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&self.path);
        // Au mieux : un journal impossible à écrire ne doit pas empêcher la connexion.
        if let Ok(mut f) = file {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn blocked(&self, ip: IpAddr, duration: Duration) {
        let minutes = duration.as_secs() / 60;
        self.refused(
            ip,
            None,
            &trf!(
                "adresse bloquée {minutes} min (échecs répétés)",
                "address blocked for {minutes} min (repeated failures)"
            ),
        );
    }
}

/// Emplacement du journal des connexions distantes.
#[must_use]
pub fn journal_path(paths: &crate::paths::Paths) -> std::path::PathBuf {
    paths.data_dir.join("remote-access.log")
}

/// Dernières lignes du journal des connexions (les plus récentes en dernier).
#[must_use]
pub fn journal_tail(paths: &crate::paths::Paths, lines: usize) -> Vec<String> {
    let text = std::fs::read_to_string(journal_path(paths)).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all.get(all.len().saturating_sub(lines)..)
        .unwrap_or_default()
        .iter()
        .map(|l| (*l).to_owned())
        .collect()
}

/// Une seule commande, sans accès au compte Hytale pour les opérateurs.
fn refused_command(command: &str, role: Role) -> Option<&'static str> {
    if command.chars().any(crate::manager::is_forbidden_in_command) {
        Some(tr!(
            "une commande console tient sur une seule ligne, sans caractère de contrôle",
            "a console command fits on a single line, without control characters"
        ))
    } else if role != Role::Admin
        && crate::manager::console_command(command)
            .to_ascii_lowercase()
            .starts_with("auth")
    {
        Some(tr!(
            "les commandes « auth » (compte Hytale du serveur) sont réservées aux codes Admin",
            "“auth” commands (the server's Hytale account) are reserved to Admin codes"
        ))
    } else {
        None
    }
}

fn backup_too_soon() -> &'static str {
    tr!(
        "une sauvegarde de ce serveur date de moins de 10 minutes : réessaie plus tard (sans limite pour les codes Admin)",
        "this server was backed up less than 10 minutes ago: try again later (no limit for Admin codes)"
    )
}

fn migration_refused() -> &'static str {
    tr!(
        "l’hôte n’autorise pas le transfert de serveurs (Paramètres → Ce PC comme hôte)",
        "the host does not allow server transfers (Settings → This PC as host)"
    )
}

/// Liste exhaustive : toute nouvelle requête doit être examinée pour l'accès distant. Les
/// cas particuliers sont traités dans [`refused_remotely`] ; les autres n'ont pas de refus propre.
const fn examined(req: &Request) {
    match req {
        Request::ListServers
        | Request::ServerInfo { .. }
        | Request::StartServer { .. }
        | Request::StopServer { .. }
        | Request::RestartServer { .. }
        | Request::KillServer { .. }
        | Request::WaitUntilReady { .. }
        | Request::GetLogs { .. }
        | Request::ReadLogFile { .. }
        | Request::CreateServer(_)
        | Request::ImportModpack { .. }
        | Request::AcceptEula { .. }
        | Request::GetProperties { .. }
        | Request::SetProperties { .. }
        | Request::UpdateSettings { .. }
        | Request::PlayerHistory { .. }
        | Request::PlayerOverview { .. }
        | Request::PlayerAction { .. }
        | Request::ContentUpdates { .. }
        | Request::UpdateContent { .. }
        | Request::UpdateAllContent { .. }
        | Request::RollbackContent { .. }
        | Request::ListContent { .. }
        | Request::SearchContent { .. }
        | Request::InstallContent { .. }
        | Request::SetContentEnabled { .. }
        | Request::RemoveContent { .. }
        | Request::Backup { .. }
        | Request::ListBackups { .. }
        | Request::RestoreBackup { .. }
        | Request::DeleteBackup { .. }
        | Request::ListSchedule { .. }
        | Request::SetSchedule { .. }
        | Request::RunTask { .. }
        | Request::PinBackup { .. }
        | Request::SetBackupPolicy { .. }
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
        | Request::DuplicateServer { .. }
        | Request::ImportMrpackData { .. }
        | Request::AddContentFile { .. }
        | Request::PrepareMigration { .. }
        | Request::ReadMigration { .. }
        | Request::ReleaseMigration { .. }
        | Request::HytaleLogin { .. }
        | Request::ConfigureHytale { .. }
        | Request::UpdateHytale { .. }
        | Request::UpdateHorizon { .. }
        | Request::ClearJobs
        | Request::Rescan
        | Request::InstallJava { .. }
        | Request::WhoAmI
        | Request::Identify { .. }
        | Request::ActionLog { .. }
        | Request::CrashDiagnosis { .. }
        | Request::CrashReport { .. }
        | Request::ListWorlds { .. }
        | Request::CreateWorld { .. }
        | Request::SwitchWorld { .. }
        | Request::DeleteWorld { .. }
        | Request::UploadBegin { .. }
        | Request::UploadChunk { .. }
        | Request::ImportWorld { .. }
        | Request::ExportWorld { .. }
        | Request::ReadWorldExport { .. }
        | Request::ReleaseWorldExport { .. }
        | Request::ImportExisting { .. }
        | Request::ImportWorldFile { .. }
        | Request::SendCommand { .. } => {}
    }
}

/// Motif de refus d'une requête distante, le cas échéant.
fn refused_remotely(
    m: &Manager,
    settings: &HostSettings,
    req: &Request,
    role: Role,
) -> Option<&'static str> {
    examined(req);
    match req {
        Request::ImportExisting { .. } | Request::ImportWorldFile { .. } => Some(tr!(
            "opération réservée à l'hôte",
            "operation reserved to the host"
        )),
        Request::SendCommand { command, .. } => refused_command(command, role),
        // Un code Opérateur divulgué pourrait sinon enchaîner les sauvegardes jusqu'à remplir
        // le disque (la limite des 2 Gio libres protège le système, pas le reste du disque).
        // Même limite pour une sauvegarde planifiée lancée à la main.
        Request::Backup { server } | Request::RunTask { server, .. }
            if role != Role::Admin && makes_backup(m, req) && recent_backup(m, server) =>
        {
            Some(backup_too_soon())
        }
        Request::PrepareMigration { .. }
        | Request::ReadMigration { .. }
        | Request::ReleaseMigration { .. }
            if !settings.allow_migration =>
        {
            Some(migration_refused())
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
        _ => None,
    }
}

/// La requête crée-t-elle une sauvegarde ? (`backup`, ou une tâche planifiée de sauvegarde)
fn makes_backup(m: &Manager, req: &Request) -> bool {
    match req {
        Request::Backup { .. } => true,
        Request::RunTask { server, task } => m.detail(server).is_ok_and(|d| {
            d.config
                .schedule
                .iter()
                .any(|t| &t.id == task && t.action == crate::schedule::Action::Backup)
        }),
        _ => false,
    }
}

/// Délai minimal entre deux sauvegardes d'un même serveur demandées par un code non Admin.
const REMOTE_BACKUP_INTERVAL: Duration = Duration::from_mins(10);

fn recent_backup(m: &Manager, server: &str) -> bool {
    m.backups(server).is_ok_and(|all| {
        all.iter().any(|b| {
            std::fs::metadata(&b.file)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < REMOTE_BACKUP_INTERVAL)
        })
    })
}

/// Cadence d'une session : au plus `max` requêtes par fenêtre de `per`.
#[derive(Debug)]
struct Pace {
    since: Instant,
    count: u32,
    max: u32,
    per: Duration,
}

impl Pace {
    fn new(max: u32, per: Duration) -> Self {
        Self {
            since: Instant::now(),
            count: 0,
            max,
            per,
        }
    }

    fn allow(&mut self) -> bool {
        if self.since.elapsed() >= self.per {
            self.since = Instant::now();
            self.count = 0;
        }
        self.count = self.count.saturating_add(1);
        self.count <= self.max
    }
}

/// Requêtes qui font appel à un service en ligne (Modrinth, Mojang…) depuis l'hôte : un code
/// divulgué pourrait sinon faire bannir l'adresse de l'hôte par ces services.
const fn calls_online_service(req: &Request) -> bool {
    matches!(
        req,
        Request::SearchContent { .. }
            | Request::ContentUpdates { .. }
            | Request::SearchModpacks { .. }
            | Request::ListVersions { .. }
    )
}

/// Ajout d'un joueur dans une liste d'un serveur arrêté : l'UUID peut venir de Mojang.
fn asks_mojang(m: &Manager, req: &Request) -> bool {
    matches!(req, Request::PlayerAction { server, action, .. }
        if action.adds_entry() && m.detail(server).is_ok_and(|d| !d.summary.state.is_alive()))
}

fn too_many_requests() -> Value {
    json!({"ok": false, "error": tr!(
        "trop de requêtes : ralentis un peu",
        "too many requests: slow down a little"
    )})
}

type TlsServer = StreamOwned<ServerConnection, TcpStream>;

fn send_line(stream: &mut BufReader<TlsServer>, value: &Value) -> std::io::Result<()> {
    control::write_json_line(stream.get_mut(), value)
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
/// `deadline` (compté comme un échec d'authentification). Envoyer `()` sur la valeur renvoyée
/// (ligne d'authentification reçue) lève la garde ; la lâcher sans cela (fin de session)
/// l'arrête aussi, et compte un échec si la connexion a duré plus d'un cinquième du délai.
/// `None` si la garde ne peut pas être posée (la connexion est alors refusée).
fn auth_deadline(
    tcp: &TcpStream,
    ip: IpAddr,
    deadline: Duration,
    limits: Arc<Limits>,
    journal: Option<Journal>,
) -> Option<mpsc::Sender<()>> {
    let watch = tcp.try_clone().ok()?;
    let (disarm, armed) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("mcsm-auth-deadline".into())
        .spawn(move || {
            let opened = Instant::now();
            let reason = match armed.recv_timeout(deadline) {
                // Ligne d'authentification reçue : `authenticate` juge (et compte) le code.
                Ok(()) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => tr!(
                    "délai d'authentification dépassé",
                    "authentication deadline exceeded"
                ),
                // Fermée vite (vérification d'empreinte) : pas un échec. Fermée tard, juste
                // avant le délai, elle compte : sinon quelques adresses occuperaient toutes
                // les places « en attente » sans jamais être bloquées.
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if opened.elapsed() < deadline.checked_div(5).unwrap_or_default() {
                        return;
                    }
                    tr!(
                        "connexion fermée sans authentification",
                        "connection closed without authenticating"
                    )
                }
            };
            // Compté comme un échec : à force, l'adresse est bloquée dès l'acceptation.
            let blocked = limits.record_failure(ip);
            if let Some(journal) = &journal {
                journal.refused(ip, None, reason);
                if let Some(d) = blocked {
                    journal.blocked(ip, d);
                }
            }
            // Ignoré volontairement : le client a pu fermer la connexion de lui-même.
            let _ = watch.shutdown(Shutdown::Both);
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
    journal: &Journal,
    deadline: &mpsc::Sender<()>,
) -> Option<Grant> {
    // Pas de ligne d'authentification (simple vérification d'empreinte) : pas un échec, sauf
    // si elle a traîné (voir `auth_deadline`).
    let auth_line = read_line(stream, MAX_AUTH_LINE)?;
    // Ligne reçue : la garde est levée, le code est jugé (et compté s'il est faux) ici.
    // Ignoré volontairement : la garde a pu déjà couper la connexion.
    let _ = deadline.send(());
    if limits.locked_out(ip) {
        // Au mieux : le refus vaut avec ou sans message (le client a pu déjà partir).
        let _ = send_line(
            stream,
            &json!({"ok": false, "error": tr!("trop de tentatives depuis cette adresse — réessaie plus tard", "too many attempts from this address — try again later")}),
        );
        return None;
    }
    let grant = serde_json::from_str::<Auth>(&auth_line)
        .ok()
        .and_then(|a| from_hex(&a.token).ok())
        .and_then(|token| settings.grant_for(&token));
    if grant.is_none() {
        journal.refused(
            ip,
            None,
            tr!(
                "échec d'authentification (code invalide ou révoqué)",
                "authentication failed (invalid or revoked code)"
            ),
        );
        if let Some(d) = limits.record_failure(ip) {
            journal.blocked(ip, d);
        }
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
        .and_then(|()| tcp.set_write_timeout(Some(Duration::from_mins(1))));
    if timeouts.is_err() {
        return;
    }
    // Coupe la connexion si elle n'est pas authentifiée à temps, quel que soit le rythme
    // auquel le client envoie ses octets (poignée de main TLS comprise).
    let Some(m) = manager.upgrade() else { return };
    let settings = current_settings(&m);
    if !settings.enabled {
        return;
    }
    let journal = Journal::new(&m);
    drop(m);
    let Some(deadline) = auth_deadline(
        &tcp,
        ip,
        AUTH_DEADLINE,
        Arc::clone(&limits),
        Some(journal.clone()),
    ) else {
        return;
    };
    let Ok(conn) = ServerConnection::new(config) else {
        return;
    };
    let mut stream = BufReader::new(StreamOwned::new(conn, tcp));
    // Avant authentification, rien qui identifie la machine ou la version de MCSM : le
    // sel suffit au client. Les champs restent présents et non vides pour les clients
    // existants (dont l'appli Android), qui les exigent.
    let hello = json!({"mcsm": "", "salt": settings.salt, "host": "mcsm"});
    if send_line(&mut stream, &hello).is_err() {
        return;
    }
    let Some(grant) = authenticate(&mut stream, ip, &settings, &limits, &journal, &deadline) else {
        return;
    };
    if !admit(&mut stream, &settings, &grant, ip, &journal) {
        return;
    }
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
        .set_read_timeout(Some(Duration::from_mins(30)));
    let mut role = grant.role;
    // Largement au-dessus de ce qu'envoie un client (rafraîchissements de l'interface).
    let mut pace = Pace::new(200, Duration::from_secs(10));
    let mut online = Pace::new(10, Duration::from_mins(1));
    while let Some(line) = read_line(&mut stream, request_limit(role)) {
        if !pace.allow() {
            std::thread::sleep(Duration::from_millis(500));
            if send_line(&mut stream, &too_many_requests()).is_err() {
                return;
            }
            continue;
        }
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
        // Code passé en Admin pendant la session : même règle qu'à la connexion.
        if !admin_allowed(&current, role, ip) {
            // Au mieux : la session est fermée dans tous les cas.
            let _ = send_line(&mut stream, &json!({"ok": false, "error": admin_refusal()}));
            return;
        }
        let response = answer(&m, &current, &grant, ip, &line, &mut online, &limits);
        drop(m);
        if send_line(&mut stream, &response).is_err() {
            return;
        }
    }
}

/// Réponse à une requête d'une session authentifiée (rôle, refus propres à l'accès distant,
/// cadence des appels aux services en ligne, masquage des secrets).
fn answer(
    m: &Manager,
    current: &HostSettings,
    grant: &Grant,
    ip: IpAddr,
    line: &str,
    online: &mut Pace,
    limits: &Limits,
) -> Value {
    let origin = || crate::audit::Origin::Remote {
        code: Some(grant.label.clone()),
        role: Some(grant.role),
        ip: ip.to_string(),
    };
    // Refus noté dans le journal des actions, avec l'opération demandée.
    // Au plus `REFUSALS_LOGGED` par code et par heure : sinon un code Lecture qui répète une
    // opération refusée pousserait hors du journal (plafonné) tout l'historique réel.
    let refused = |req: &Request, why: &str| {
        if !limits.log_refusal(&grant.id) {
            return;
        }
        if let Some(d) = crate::audit::describe_on(m, req) {
            let refusal: crate::Result<()> = Err(crate::Error::Invalid(why.to_owned()));
            crate::audit::record(m.paths(), &d.entry(origin(), &refusal));
        }
    };
    match control::parse_request(line) {
        Ok(Request::WhoAmI) => json!({"ok": true, "data": crate::remote::Session {
            grant: grant.clone(),
            features: crate::remote::FEATURES.iter().copied()
                .filter(|&f| f != "migration" || (current.allow_files && current.allow_migration && grant.role == Role::Admin))
                .map(str::to_owned).collect(),
        }}),
        Ok(req) if !grant.role.allows(&req) => {
            let why = trf!(
                "ton code « {} » ({}) ne permet pas « {} » — demande un code {} à l'hôte",
                "your code “{}” ({}) does not allow “{}” — ask the host for an {} code",
                grant.label,
                grant.role.label(),
                op_name(&req).unwrap_or_default(),
                if Role::Operator.allows(&req) {
                    Role::Operator
                } else {
                    Role::Admin
                }
                .label()
            );
            refused(&req, &why);
            json!({"ok": false, "error": why})
        }
        Ok(req)
            if grant.role != Role::Admin
                && (calls_online_service(&req) || asks_mojang(m, &req))
                && !online.allow() =>
        {
            too_many_requests()
        }
        Ok(req) => {
            if let Some(why) = refused_remotely(m, current, &req, grant.role) {
                refused(&req, why);
                return json!({"ok": false, "error": why});
            }
            let redaction =
                (grant.role != Role::Admin).then(|| super::redact::Redaction::for_request(&req));
            // Exécuter exactement la requête qui vient d'être autorisée.
            let mut response = control::response(control::handle_from(m, req, origin()));
            if let Some(redaction) = redaction {
                redaction.apply(&mut response);
            }
            response
        }
        Err(e) => control::response(Err(e)),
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
                    // En écoute sur `[::]`, une connexion IPv4 arrive sous la forme
                    // `::ffff:a.b.c.d` : on la ramène à `a.b.c.d` (blocages, journal).
                    let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
                    // Adresse bloquée (échecs répétés, délais d'authentification dépassés) ou
                    // trop de connexions ouvertes : fermeture immédiate, avant même TLS.
                    if limits.locked_out(peer.ip()) || !limits.connection_allowed(peer.ip()) {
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
    use std::io::Write as _;

    use crate::remote::{Client, Profile, Session, verifier_of};

    #[test]
    fn operators_cannot_reach_hytale_auth_through_spaces_or_slashes() {
        for command in [
            "auth logout",
            "/auth logout",
            "/ auth logout",
            " // AUTH status",
        ] {
            assert!(
                refused_command(command, Role::Operator).is_some(),
                "{command}"
            );
            assert!(refused_command(command, Role::Admin).is_none(), "{command}");
        }
        assert!(refused_command("say authors", Role::Operator).is_none());
    }

    /// Adresse d'un client de test.
    const LOCAL: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    fn admin_client(m: &Arc<Manager>) -> (Listener, Client) {
        m.update_global(|g| {
            g.remote.enabled = true;
            g.remote.bind = "127.0.0.1:0".into();
            g.remote.verifier = verifier_of(&[1; 32]);
        })
        .unwrap();
        let listener = serve(m).unwrap();
        let profile = Profile {
            name: "test".into(),
            address: listener.addr.to_string(),
            fingerprint: listener.fingerprint.clone(),
            token: "01".repeat(32),
            role: None,
        };
        let client = Client::connect(&profile, Some(Duration::from_secs(5))).unwrap();
        (listener, client)
    }

    #[test]
    fn a_big_world_crosses_a_remote_link_without_hitting_the_connection_limit() {
        use crate::control::Request;
        let (root, m, dir) = crate::manager::tests::test_server();
        std::fs::create_dir_all(dir.join("world/region")).unwrap();
        std::fs::write(
            dir.join("world/level.dat"),
            crate::nbt::tests::level_dat("world", "1.21", 1, 1),
        )
        .unwrap();
        // Données incompressibles : plus de morceaux que de connexions permises par minute.
        let chunks = usize::try_from(MAX_CONNECTIONS_PER_MINUTE).unwrap() + 3;
        let mut bytes = vec![0u8; chunks * crate::transfer::CHUNK_SIZE];
        getrandom::fill(&mut bytes).unwrap();
        std::fs::write(dir.join("world/region/r.0.0.mca"), &bytes).unwrap();
        m.update_global(|g| g.remote.allow_files = true).unwrap();
        let (listener, _client) = admin_client(&m);
        let link = crate::remote::Link::new(Profile {
            name: "test".into(),
            address: listener.addr.to_string(),
            fingerprint: listener.fingerprint.clone(),
            token: "01".repeat(32),
            role: None,
        });
        // Comme le PC et la ligne de commande : chaque appel passe par `call_dedicated`.
        let call = |req: &Request| link.call_dedicated(req);
        let dest = root.path().join("export.zip");
        crate::transfer::download_world(&call, "test", "world", &dest, &|_, _| {}).unwrap();
        let upload = crate::transfer::upload_file(&call, &dest, &|_, _| {}).unwrap();
        let back: crate::manager::WorldInfo = serde_json::from_value(
            call(&Request::ImportWorld {
                server: "test".into(),
                upload,
                name: Some("retour".into()),
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(back.name, "retour");
        assert_eq!(
            std::fs::read(dir.join("retour/region/r.0.0.mca")).unwrap(),
            bytes
        );
    }

    #[test]
    fn remote_actions_and_refusals_are_logged_with_the_code_and_address() {
        use crate::audit::{Origin, Query};
        let (_root, m, _) = crate::manager::tests::test_server();
        m.update_global(|g| {
            g.remote.codes.push(crate::remote::AccessCode {
                id: "v1".into(),
                label: "téléphone".into(),
                role: Role::Viewer,
                verifier: verifier_of(&[2; 32]),
                created: String::new(),
            });
        })
        .unwrap();
        let (listener, mut admin) = admin_client(&m);
        let props = Request::SetProperties {
            server: "test".into(),
            properties: [("motd".to_owned(), "salut".to_owned())].into(),
        };
        admin.call(&props).unwrap();
        admin.call(&Request::ListServers).unwrap();
        let viewer = Profile {
            name: "viewer".into(),
            address: listener.addr.to_string(),
            fingerprint: listener.fingerprint.clone(),
            token: "02".repeat(32),
            role: None,
        };
        let mut viewer = Client::connect(&viewer, Some(Duration::from_secs(5))).unwrap();
        let stop = Request::StopServer {
            server: "test".into(),
        };
        assert!(viewer.call(&stop).is_err());

        let log = crate::audit::read(m.paths(), &Query::default());
        assert!(log.iter().all(|e| e.op != "list_servers"), "{log:?}");
        let set = log.iter().find(|e| e.op == "set_properties").unwrap();
        assert!(set.ok && set.detail.contains("motd") && !set.detail.contains("salut"));
        assert!(matches!(
            &set.origin,
            Origin::Remote { role: Some(Role::Admin), ip, .. } if ip == "127.0.0.1"
        ));
        let refused = log.iter().find(|e| e.op == "stop_server").unwrap();
        assert!(!refused.ok);
        assert!(matches!(
            &refused.origin,
            Origin::Remote { code: Some(code), role: Some(Role::Viewer), .. } if code == "téléphone"
        ));
        let signed_in = log.iter().filter(|e| e.op == "connection" && e.ok).count();
        assert_eq!(signed_in, 2, "{log:?}");
    }

    #[test]
    fn upgrading_an_existing_host_does_not_enable_whole_server_exports() {
        let (_root, m, _) = crate::manager::tests::test_server();
        let (_listener, mut client) = admin_client(&m);
        let prepare = Request::PrepareMigration {
            server: "test".into(),
        };
        let result = client.call(&prepare);
        assert!(
            result.is_err(),
            "un code Admin existant peut exporter toutes les données"
        );
        let wire = client.call(&Request::WhoAmI).unwrap();
        assert!(
            !serde_json::from_value::<Session>(wire)
                .unwrap()
                .supports("migration")
        );
    }

    #[test]
    fn migration_requires_admin_and_live_file_access_for_every_chunk() {
        let (_root, m, _) = crate::manager::tests::test_server();
        m.update_global(|g| g.remote.allow_migration = true)
            .unwrap();
        let (_listener, mut client) = admin_client(&m);
        let advertised = |client: &mut Client| {
            serde_json::from_value::<Session>(client.call(&Request::WhoAmI).unwrap())
                .unwrap()
                .supports("migration")
        };
        assert!(advertised(&mut client));
        let prepare = Request::PrepareMigration {
            server: "test".into(),
        };
        let manifest: crate::transfer::Manifest =
            serde_json::from_value(client.call(&prepare).unwrap()).unwrap();
        let read = Request::ReadMigration {
            server: "test".into(),
            sha256: manifest.sha256.clone(),
            offset: 0,
        };
        let release = Request::ReleaseMigration {
            server: "test".into(),
            sha256: manifest.sha256,
        };
        for (role, files, migration) in [
            (Role::Admin, true, false),
            (Role::Admin, false, true),
            (Role::Viewer, true, true),
            (Role::Operator, true, true),
        ] {
            m.update_global(|g| {
                g.remote.set_role("initial", role);
                g.remote.allow_files = files;
                g.remote.allow_migration = migration;
            })
            .unwrap();
            assert!(!advertised(&mut client));
            for req in [&prepare, &read, &release] {
                assert!(client.call(req).is_err());
            }
        }
        m.update_global(|g| g.remote.set_role("initial", Role::Admin))
            .unwrap();
        assert!(client.call(&read).unwrap().is_string());
        assert!(client.call(&release).unwrap().is_null());
        assert!(client.call(&read).is_err());
    }

    #[test]
    fn repeated_refusals_cannot_flush_the_action_log() {
        let (_root, m, _) = crate::manager::tests::test_server();
        let viewer = Grant {
            id: "c1".into(),
            label: "téléphone".into(),
            role: Role::Viewer,
        };
        let settings = HostSettings::default();
        let limits = Limits::default();
        let mut pace = Pace::new(1000, Duration::from_mins(1));
        let delete = r#"{"op":"delete_server","server":"test"}"#;
        for _ in 0..100 {
            assert_eq!(
                answer(&m, &settings, &viewer, LOCAL, delete, &mut pace, &limits)["ok"],
                false
            );
        }
        let logged = crate::audit::read(m.paths(), &crate::audit::Query::default())
            .iter()
            .filter(|e| e.op == "delete_server")
            .count();
        assert_eq!(logged, usize::try_from(REFUSALS_LOGGED).unwrap());
    }

    #[test]
    fn mod_update_checks_share_the_online_service_budget() {
        let (_root, manager, _) = crate::manager::tests::test_server();
        let viewer = Grant {
            id: "c1".into(),
            label: "test".into(),
            role: Role::Viewer,
        };
        let settings = HostSettings::default();
        let mut pace = Pace::new(0, Duration::from_mins(1));
        let check = r#"{"op":"content_updates","server":"test"}"#;
        assert_eq!(
            answer(
                &manager,
                &settings,
                &viewer,
                LOCAL,
                check,
                &mut pace,
                &Limits::default()
            ),
            too_many_requests()
        );
        let history = r#"{"op":"player_history","server":"test"}"#;
        assert_eq!(
            answer(
                &manager,
                &settings,
                &viewer,
                LOCAL,
                history,
                &mut pace,
                &Limits::default()
            )["ok"],
            true
        );
    }

    #[test]
    fn operators_cannot_chain_backups_through_scheduled_tasks() {
        use crate::schedule::{Action, Task, When};
        let root = tempfile::tempdir().unwrap();
        let paths = crate::Paths::rooted(root.path());
        let dir = paths.servers_dir.join("srv");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.jar"), []).unwrap();
        let m = Manager::open(paths).unwrap();
        m.import_existing(&dir, None).unwrap();
        let every = When::Every { hours: 6 };
        let task = |action| Task {
            id: String::new(),
            when: every.clone(),
            action,
            enabled: true,
        };
        m.set_schedule(
            "srv",
            vec![
                task(Action::Backup),
                task(Action::Command {
                    command: "say hop".into(),
                }),
            ],
        )
        .unwrap();
        let settings = HostSettings::default();
        let run = |id: &str| Request::RunTask {
            server: "srv".into(),
            task: id.into(),
        };
        // Pas de sauvegarde récente : permis.
        assert_eq!(
            refused_remotely(&m, &settings, &run("t1"), Role::Operator),
            None
        );
        m.backup("srv", &|_| {}).unwrap();
        // Sauvegarde de moins de 10 minutes : refusé à l'Opérateur, pas à l'Admin ni pour une
        // tâche qui n'est pas une sauvegarde.
        assert!(refused_remotely(&m, &settings, &run("t1"), Role::Operator).is_some());
        assert!(
            refused_remotely(
                &m,
                &settings,
                &Request::Backup {
                    server: "srv".into()
                },
                Role::Operator
            )
            .is_some()
        );
        assert_eq!(
            refused_remotely(&m, &settings, &run("t1"), Role::Admin),
            None
        );
        assert_eq!(
            refused_remotely(&m, &settings, &run("t2"), Role::Operator),
            None
        );
        // Modifier le planning reste réservé à l'Admin (rôle vérifié avant ce filtre).
        let set = Request::SetSchedule {
            server: "srv".into(),
            tasks: Vec::new(),
            expected: None,
        };
        assert!(!Role::Operator.allows(&set) && Role::Admin.allows(&set));
    }

    #[test]
    fn open_session_checks_permissions_on_disk_and_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let m = Manager::open(crate::Paths::rooted(root.path())).unwrap();
        let (_listener, mut client) = admin_client(&m);
        client.call(&Request::ClearJobs).unwrap();
        m.update_global(|g| g.remote.set_role("initial", Role::Viewer))
            .unwrap();
        assert!(client.call(&Request::ClearJobs).is_err());
        assert_eq!(client.call(&Request::ListServers).unwrap(), json!([]));
        std::fs::write(m.paths().config_file(), "[remote").unwrap();
        assert!(client.call(&Request::ListServers).is_err());
    }

    #[test]
    fn both_property_read_routes_mask_logical_java_values() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let text = "motd=ok\nrcon.password first\nrcon.pass\\u0077ord=second\\\n  part\n";
        std::fs::write(dir.join("server.properties"), text).unwrap();
        let settings = HostSettings::default();
        let grant = Grant {
            id: "a".into(),
            label: "test".into(),
            role: Role::Viewer,
        };
        let mut pace = Pace::new(10, Duration::from_mins(1));
        for req in [
            Request::GetProperties {
                server: "test".into(),
            },
            Request::ReadFile {
                server: "test".into(),
                path: "server.properties".into(),
            },
        ] {
            let line = serde_json::to_string(&req).unwrap();
            let reply = answer(
                &m,
                &settings,
                &grant,
                LOCAL,
                &line,
                &mut pace,
                &Limits::default(),
            );
            assert_eq!(reply["ok"], true);
            let visible = reply["data"].to_string();
            assert!(visible.contains("motd") && visible.contains("ok"));
            for value in ["first", "second", "part"] {
                assert!(!visible.contains(value), "{visible}");
            }
        }
    }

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
    fn tables_stay_bounded() {
        let limits = Limits::default();
        for i in 0..u32::try_from(MAX_TRACKED + 10).expect("taille") {
            let ip = IpAddr::V4(std::net::Ipv4Addr::from(i));
            limits.record_failure(ip);
            limits.connection_allowed(ip);
        }
        assert!(lock(&limits.failures).len() <= MAX_TRACKED);
        assert!(lock(&limits.rate).len() <= MAX_TRACKED);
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
            None,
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
        let count = lock(&limits.failures).get(&test_ip).map_or(0, |s| s.count);
        assert_eq!(count, 1);

        // Client authentifié à temps : la garde levée ne coupe rien.
        let mut quick = TcpStream::connect(addr).expect("connexion");
        let (server_side, _) = listener.accept().expect("accept");
        drop(auth_deadline(
            &server_side,
            test_ip,
            Duration::from_millis(200),
            Arc::clone(&limits),
            None,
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
    fn closing_before_the_deadline_without_authenticating_counts_as_a_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("écoute");
        let addr = listener.local_addr().expect("adresse");
        let test_ip: IpAddr = "192.0.2.78".parse().expect("ip");
        let limits = Arc::new(Limits::default());
        let count = || lock(&limits.failures).get(&test_ip).map_or(0, |s| s.count);
        let guard_for = |limits: &Arc<Limits>| {
            let _client = TcpStream::connect(addr).expect("connexion");
            let (server_side, _) = listener.accept().expect("accept");
            auth_deadline(
                &server_side,
                test_ip,
                Duration::from_secs(1),
                Arc::clone(limits),
                None,
            )
            .expect("garde")
        };
        // Sinon, des connexions fermées juste avant le délai occupent toutes les places
        // « en attente » sans jamais bloquer l'adresse.
        let guard = guard_for(&limits);
        std::thread::sleep(Duration::from_millis(500));
        drop(guard);
        assert!(wait_until(|| count() == 1), "fermeture tardive non comptée");
        // Une ligne d'authentification reçue à temps lève la garde : rien de compté ici
        // (le code lui-même est jugé, et compté s'il est faux, par `authenticate`).
        let guard = guard_for(&limits);
        std::thread::sleep(Duration::from_millis(500));
        guard.send(()).expect("garde active");
        drop(guard);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(count(), 1);
    }

    fn wait_until(what: impl Fn() -> bool) -> bool {
        (0..50).any(|_| {
            let ok = what();
            if !ok {
                std::thread::sleep(Duration::from_millis(50));
            }
            ok
        })
    }

    #[test]
    fn internet_exposure_rules() {
        // Réseau local, machine, VPN (Tailscale : 100.64/10, fd7a::/16) : codes Admin acceptés.
        for local in [
            "127.0.0.1",
            "192.168.1.20",
            "10.0.0.5",
            "172.16.3.4",
            "100.101.102.103",
            "169.254.1.1",
            "::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(
                super::super::is_local_network(local.parse().expect("ip")),
                "{local}"
            );
        }
        for public in [
            "203.0.113.7",
            "8.8.8.8",
            "100.128.0.1",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(
                !super::super::is_local_network(public.parse().expect("ip")),
                "{public}"
            );
        }
        let mut settings = HostSettings::default();
        let internet: IpAddr = "203.0.113.7".parse().expect("ip");
        let home: IpAddr = "192.168.1.20".parse().expect("ip");
        assert!(!admin_allowed(&settings, Role::Admin, internet));
        assert!(admin_allowed(&settings, Role::Admin, home));
        assert!(admin_allowed(&settings, Role::Operator, internet));
        settings.admin_from_internet = true;
        assert!(admin_allowed(&settings, Role::Admin, internet));
    }

    #[test]
    fn lockouts_grow_and_connections_are_rate_limited() {
        assert_eq!(lockout_duration(1), Duration::from_mins(15));
        assert_eq!(lockout_duration(2), Duration::from_mins(30));
        assert_eq!(lockout_duration(3), Duration::from_hours(1));
        assert_eq!(lockout_duration(30), MAX_LOCKOUT);
        let limits = Limits::default();
        let ip: IpAddr = "198.51.100.9".parse().expect("ip");
        let accepted = (0..30).filter(|_| limits.connection_allowed(ip)).count();
        assert_eq!(
            accepted,
            usize::try_from(MAX_CONNECTIONS_PER_MINUTE).expect("u32")
        );
        // Un blocage déclenché renvoie sa durée.
        let blocked: Vec<_> = (0..MAX_FAILURES)
            .filter_map(|_| limits.record_failure(ip))
            .collect();
        assert_eq!(blocked, [Duration::from_mins(15)]);
    }

    #[test]
    fn lockout_after_repeated_failures_is_per_instance() {
        let limits = Limits::default();
        let ip: IpAddr = "192.0.2.10".parse().expect("ip");
        for _ in 0..MAX_FAILURES {
            let _blocked = limits.record_failure(ip);
        }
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

    fn link_to(listener: &Listener) -> crate::remote::Link {
        crate::remote::Link::new(Profile {
            name: "test".into(),
            address: listener.addr.to_string(),
            fingerprint: listener.fingerprint.clone(),
            token: "01".repeat(32),
            role: None,
        })
    }

    #[test]
    fn following_logs_remotely_does_not_exhaust_the_connection_limit() {
        let (_root, m, _) = crate::manager::tests::test_server();
        let (listener, _client) = admin_client(&m);
        let link = link_to(&listener);
        let follow = Request::GetLogs {
            server: "test".into(),
            lines: Some(500),
            since: Some(0),
        };
        for i in 0..MAX_CONNECTIONS_PER_MINUTE * 2 {
            assert!(link.call_dedicated(&follow).is_ok(), "lecture {i}");
        }
    }
}
