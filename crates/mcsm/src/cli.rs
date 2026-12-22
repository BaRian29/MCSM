//! Commandes en ligne : pilotage de ce PC (via l'instance ouverte) ou d'un hôte distant.

use mcsm_core::{tr, trf};
use std::time::Duration;

pub mod world;

use mcsm_core::audit::{self, Entry, Origin};
use mcsm_core::backup::BackupInfo;
use mcsm_core::control::{Client, Request};
use mcsm_core::manager::ScheduleView;
use mcsm_core::model::{LogLine, ServerSummary};
use mcsm_core::remote::{self, Identity, Link, Profiles, Role};
use mcsm_core::{Manager, Paths, control};
use serde_json::Value;

/// Destination des commandes.
pub enum Target {
    /// Instance locale (socket), avec repli hors ligne pour les lectures.
    Local(Paths),
    Remote(Box<Link>),
}

impl Target {
    /// `--remote <nom>` ou ce PC.
    ///
    /// # Errors
    /// Profil distant inconnu.
    pub fn new(paths: &Paths, remote: Option<&str>) -> anyhow::Result<Self> {
        Ok(match remote {
            None => Self::Local(paths.clone()),
            Some(name) => {
                let profile = Profiles::load(paths)?.get(name).cloned().ok_or_else(|| {
                    anyhow::anyhow!(trf!(
                        "hôte distant inconnu : {name} (voir `mcsm remote list`)",
                        "unknown remote host: {name} (see `mcsm remote list`)"
                    ))
                })?;
                Self::Remote(Box::new(Link::new(profile)))
            }
        })
    }

    fn call(&self, req: &Request) -> anyhow::Result<Value> {
        Ok(match self {
            Self::Local(paths) => match Client::connect(&paths.socket) {
                Ok(mut c) => c.call(req)?,
                Err(e) if req.needs_host() => return Err(e.into()),
                Err(_) => {
                    let manager = Manager::open(paths.clone())?;
                    control::handle_from(&manager, req.clone(), Origin::Cli)?
                }
            },
            Self::Remote(link) => link.call_dedicated(req)?,
        })
    }
}

/// `mcsm list`
///
/// # Errors
/// Erreur de connexion ou de lecture.
pub fn list(target: &Target) -> anyhow::Result<()> {
    let servers: Vec<ServerSummary> = serde_json::from_value(target.call(&Request::ListServers)?)?;
    if servers.is_empty() {
        println!(
            "{}",
            tr!(
                "Aucun serveur. Lance `mcsm` pour en créer un.",
                "No server. Run `mcsm` to create one."
            )
        );
    }
    for s in servers {
        println!(
            "{}",
            trf!(
                "{:<24} {:<10} {:<9} {:<8} {:>2} joueur(s)  {}",
                "{:<24} {:<10} {:<9} {:<8} {:>2} player(s)  {}",
                terminal_safe(&s.id.0),
                s.state.label(),
                s.flavor.label(),
                terminal_safe(&s.mc_version),
                s.players.len(),
                terminal_safe(&s.dir.display().to_string())
            )
        );
    }
    Ok(())
}

/// `mcsm backup list <serveur>`
///
/// # Errors
/// Erreur de connexion ou serveur inconnu.
pub fn backups(target: &Target, server: &str) -> anyhow::Result<()> {
    let list: Vec<BackupInfo> = serde_json::from_value(target.call(&Request::ListBackups {
        server: server.to_owned(),
    })?)?;
    if list.is_empty() {
        println!("{}", tr!("Aucune sauvegarde.", "No backup."));
    }
    for b in list {
        let name = if b.name.is_empty() {
            b.file.display().to_string()
        } else {
            b.name
        };
        let mut tag = String::new();
        if b.pinned {
            tag.push_str(tr!("  📌 épinglée", "  📌 pinned"));
        }
        if b.pre_restore {
            tag.push_str(tr!("  (avant restauration)", "  (before restore)"));
        }
        println!(
            "{:<48} {:>10}{tag}",
            terminal_safe(&name),
            mcsm_core::http::human_bytes(b.size_bytes)
        );
    }
    Ok(())
}

/// `mcsm backup delete <serveur> <fichier>`
///
/// # Errors
/// Erreur de connexion, serveur ou sauvegarde inconnus, sauvegarde épinglée.
pub fn delete_backup(target: &Target, server: &str, file: &str) -> anyhow::Result<()> {
    // Aucune confirmation ici, contrairement aux interfaces : l'épingle doit suffire à protéger.
    let list: Vec<BackupInfo> = serde_json::from_value(target.call(&Request::ListBackups {
        server: server.to_owned(),
    })?)?;
    if list.iter().any(|b| b.pinned && b.name == file) {
        anyhow::bail!(trf!(
            "{file} est épinglée : retire d'abord l'épingle avec `mcsm backup pin {server} {file} --off`",
            "{file} is pinned: unpin it first with `mcsm backup pin {server} {file} --off`"
        ));
    }
    simple(
        target,
        &Request::DeleteBackup {
            server: server.to_owned(),
            file: file.to_owned(),
        },
    )
}

/// Tâches planifiées actuelles d'un serveur.
///
/// # Errors
/// Erreur de connexion ou serveur inconnu.
pub fn current_tasks(
    target: &Target,
    server: &str,
) -> anyhow::Result<Vec<mcsm_core::schedule::Task>> {
    let view: ScheduleView = serde_json::from_value(target.call(&Request::ListSchedule {
        server: server.to_owned(),
    })?)?;
    Ok(view.tasks.into_iter().map(|t| t.task).collect())
}

/// `mcsm schedule list <serveur>`
///
/// # Errors
/// Erreur de connexion ou serveur inconnu.
pub fn schedule(target: &Target, server: &str) -> anyhow::Result<()> {
    let view: ScheduleView = serde_json::from_value(target.call(&Request::ListSchedule {
        server: server.to_owned(),
    })?)?;
    println!(
        "{}",
        trf!(
            "Heures de l'hôte : {}",
            "Host time: {}",
            terminal_safe(&view.timezone)
        )
    );
    if view.tasks.is_empty() {
        println!("{}", tr!("Aucune tâche planifiée.", "No scheduled task."));
    }
    for t in &view.tasks {
        let next = t
            .next
            .clone()
            .unwrap_or_else(|| tr!("désactivée", "disabled").into());
        println!(
            "{:<4} {:<28} {:<36} {}",
            terminal_safe(&t.task.id),
            terminal_safe(&t.when_label),
            terminal_safe(&t.action_label),
            terminal_safe(&next)
        );
    }
    if !view.history.is_empty() {
        println!("\n{}", tr!("Historique :", "History:"));
    }
    for e in view.history.iter().take(10) {
        println!(
            "  {} {:<8} {:?} {}",
            terminal_safe(&e.local),
            terminal_safe(&e.task),
            e.outcome,
            terminal_safe(&format!("{} {}", e.label, e.detail))
        );
    }
    Ok(())
}

/// Requête simple avec affichage JSON.
///
/// # Errors
/// Erreur de connexion ou renvoyée par l'hôte.
pub fn simple(target: &Target, req: &Request) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(&target.call(req)?)?);
    Ok(())
}

/// Requête JSON brute (`mcsm call '{"op":"list_servers"}'`).
///
/// # Errors
/// JSON invalide ou erreur renvoyée.
pub fn raw(target: &Target, json: &str) -> anyhow::Result<()> {
    let req: Request = serde_json::from_str(json)?;
    simple(target, &req)
}

/// `mcsm logs <serveur> [-f]`
///
/// # Errors
/// Erreur de connexion.
pub fn logs(target: &Target, server: &str, follow: bool) -> anyhow::Result<()> {
    let mut since = 0;
    loop {
        let value = target.call(&Request::GetLogs {
            server: server.to_owned(),
            lines: Some(500),
            since: Some(since),
        })?;
        let lines: Vec<LogLine> = serde_json::from_value(value)?;
        for line in &lines {
            println!("{}", terminal_safe(&line.text));
        }
        since = lines.last().map_or(since, |l| l.seq);
        if !follow {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// `mcsm crash <serveur> [--report]`
///
/// # Errors
/// Serveur inconnu, aucun rapport (`--report`), erreur de connexion.
pub fn crash(target: &Target, server: &str, report: bool) -> anyhow::Result<()> {
    if report {
        let value = target.call(&Request::CrashReport {
            server: server.to_owned(),
            file: None,
        })?;
        let text = value
            .get("report")
            .and_then(Value::as_str)
            .unwrap_or_default();
        for line in text.lines() {
            println!("{}", terminal_safe(line));
        }
        return Ok(());
    }
    let value = target.call(&Request::CrashDiagnosis {
        server: server.to_owned(),
    })?;
    let diagnosis: mcsm_core::crash::Diagnosis = serde_json::from_value(value)?;
    println!("{}", terminal_safe(&diagnosis.headline()));
    for cause in diagnosis.causes.iter().skip(1) {
        println!(
            "  · {} — {}",
            terminal_safe(&cause.title),
            terminal_safe(&cause.detail)
        );
    }
    for cause in &diagnosis.causes {
        for fix in &cause.fixes {
            println!("  → {}", terminal_safe(&mcsm_core::crash::fix_label(fix)));
        }
    }
    if let Some(name) = &diagnosis.report {
        println!(
            "{}",
            trf!(
                "Rapport : crash-reports/{name} (`mcsm crash {server} --report`)",
                "Report: crash-reports/{name} (`mcsm crash {server} --report`)"
            )
        );
    }
    Ok(())
}

/// `mcsm duplicate <serveur> <nom> [--fresh-world]`
///
/// # Errors
/// Serveur inconnu, place insuffisante, code sans le rôle Admin…
pub fn duplicate(
    target: &Target,
    server: &str,
    name: &str,
    fresh_world: bool,
) -> anyhow::Result<()> {
    let value = target.call(&Request::DuplicateServer {
        server: server.to_owned(),
        name: name.to_owned(),
        fresh_world,
    })?;
    let copy: ServerSummary = serde_json::from_value(value)?;
    let port = copy.port.map_or_else(|| "—".to_owned(), |p| p.to_string());
    println!(
        "{}",
        terminal_safe(&trf!(
            "Copie créée : « {} » ({}) — port {port}, arrêtée, planning coupé",
            "Copy created: “{}” ({}) — port {port}, stopped, schedule off",
            copy.name,
            copy.id.0
        ))
    );
    Ok(())
}

/// `mcsm log [--server] [--since 7d] [--origin] [--limit]` : les plus récentes en dernier.
///
/// # Errors
/// Durée illisible, erreur de connexion ou code sans le rôle Admin.
pub fn action_log(
    target: &Target,
    server: Option<String>,
    since: Option<&str>,
    origin: Option<String>,
    limit: usize,
) -> anyhow::Result<()> {
    let since = since
        .map(|text| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
            parse_age(text).map(|secs| now.saturating_sub(secs))
        })
        .transpose()?;
    let value = target.call(&Request::ActionLog {
        server,
        origin,
        since,
        offset: 0,
        limit: Some(limit),
    })?;
    let entries: Vec<audit::Entry> = serde_json::from_value(value)?;
    if entries.is_empty() {
        println!("{}", tr!("Aucune action notée.", "No action logged."));
    }
    for entry in entries.iter().rev() {
        println!("{}", terminal_safe(&audit::line(entry)));
    }
    Ok(())
}

/// Durée « 30m », « 12h », « 7d » en secondes.
fn parse_age(text: &str) -> anyhow::Result<i64> {
    let text = text.trim();
    let cut = text.char_indices().last().map_or(0, |(i, _)| i);
    let (number, unit) = text.split_at(cut);
    let factor = match unit {
        "m" => 60,
        "h" => 3600,
        "d" | "j" => 86_400,
        _ => 0,
    };
    match number.parse::<i64>() {
        Ok(n) if factor > 0 && n >= 0 => Ok(n.saturating_mul(factor)),
        _ => Err(anyhow::anyhow!(trf!(
            "durée illisible : {text} (exemples : 30m, 12h, 7d)",
            "unreadable duration: {text} (examples: 30m, 12h, 7d)"
        ))),
    }
}

/// `mcsm remote pair <adresse> <code> [--name]`
///
/// # Errors
/// Hôte injoignable ou code invalide.
pub fn remote_pair(
    paths: &Paths,
    address: &str,
    code: &str,
    name: Option<&str>,
    fingerprint: Option<&str>,
) -> anyhow::Result<()> {
    let (host, fp) = remote::Client::probe(address)?;
    if let Some(expected) = fingerprint {
        // Empreinte fournie : elle doit correspondre exactement.
        if normalize_fingerprint(expected) != normalize_fingerprint(&fp) {
            anyhow::bail!(trf!(
                "empreinte différente de celle attendue — possible usurpation (reçue : {fp})",
                "fingerprint differs from the expected one — possible impersonation (received: {fp})"
            ));
        }
    } else {
        // Sinon, l'utilisateur la compare avant que le moindre secret ne parte.
        println!(
            "{}",
            trf!(
                "Hôte « {} » — empreinte TLS :\n  {fp}\nCompare-la avec celle affichée sur l'hôte (`mcsm host status`).",
                "Host “{}” — TLS fingerprint:\n  {fp}\nCompare it with the one shown on the host (`mcsm host status`).",
                terminal_safe(&host)
            )
        );
        if !confirm(tr!(
            "Elle est identique ? Tape « oui » pour appairer : ",
            "Is it identical? Type “yes” to pair: "
        ))? {
            anyhow::bail!(tr!(
                "appairage annulé (empreinte non confirmée)",
                "pairing cancelled (fingerprint not confirmed)"
            ));
        }
    }
    let profile = remote::Client::pair(name.unwrap_or_default(), address, code, Some(&fp))?;
    let mut profiles = Profiles::load(paths)?;
    let saved = profiles.upsert(profile);
    profiles.save(paths)?;
    let role = profiles
        .get(&saved)
        .and_then(|p| p.role)
        .map_or("?", Role::label);
    println!(
        "{}",
        trf!(
            "✔ Appairé sous le nom « {saved} » avec le rôle {role}. Le code n'est pas conservé (jeton Argon2id uniquement).",
            "✔ Paired as “{saved}” with the {role} role. The code is not kept (Argon2id token only)."
        )
    );
    println!(
        "{}",
        trf!(
            "  Exemple : mcsm --remote \"{saved}\" list",
            "  Example: mcsm --remote \"{saved}\" list"
        )
    );
    Ok(())
}

/// `mcsm remote list`
///
/// # Errors
/// Fichier de profils illisible.
pub fn remote_list(paths: &Paths) -> anyhow::Result<()> {
    let profiles = Profiles::load(paths)?;
    if profiles.hosts.is_empty() {
        println!(
            "{}",
            tr!(
                "Aucun hôte. Utilise `mcsm remote pair <adresse> <code>`.",
                "No host. Use `mcsm remote pair <address> <code>`."
            )
        );
    }
    for p in profiles.hosts {
        println!("{:<20} {:<28} {}", p.name, p.address, p.fingerprint);
    }
    Ok(())
}

/// Options de `mcsm remote transfer`.
pub struct Transfer {
    pub host: String,
    pub server: String,
    pub name: Option<String>,
    pub restart: bool,
    pub remove_source: bool,
    pub delete_files: bool,
}

/// `mcsm remote transfer <hôte> <serveur>` : même chemin que « Copier sur ce PC ».
///
/// # Errors
/// Hôte inconnu, MCSM ouvert sur ce PC, coupure, refus de l'hôte ou import impossible.
pub fn remote_transfer(paths: &Paths, t: &Transfer) -> anyhow::Result<()> {
    // L'application ouverte tient le registre des serveurs : deux processus ne doivent pas
    // enregistrer la copie en même temps.
    if Client::connect(&paths.socket).is_ok() {
        anyhow::bail!(tr!(
            "MCSM est ouvert sur ce PC : lance la copie depuis l'interface (Copier sur ce PC), ou ferme-le d'abord",
            "MCSM is running on this PC: start the copy from the interface (Copy to this PC), or quit it first"
        ));
    }
    let profile = Profiles::load(paths)?
        .get(&t.host)
        .cloned()
        .ok_or_else(|| {
            anyhow::anyhow!(trf!(
                "hôte distant inconnu : {} (voir `mcsm remote list`)",
                "unknown remote host: {} (see `mcsm remote list`)",
                t.host
            ))
        })?;
    let manager = Manager::open(paths.clone())?;
    let incoming = remote::migration::Incoming::new(&manager, &profile, &t.server);
    if incoming.pending() && !t.restart {
        println!(
            "{}",
            tr!(
                "Reprise de la copie interrompue…",
                "Resuming the interrupted copy…"
            )
        );
    }
    let name = t.name.clone().unwrap_or_default();
    let progress = |step: &str| eprintln!("{}", terminal_safe(step));
    let copy = incoming.copy(&name, t.restart, &progress)?;
    println!(
        "{}",
        trf!(
            "« {} » est prêt sur ce PC ({}). Vérifie Java, le port et les réglages réseau avant de le démarrer.",
            "“{}” is ready on this PC ({}). Review Java, port and network settings before starting it.",
            terminal_safe(&copy.name),
            terminal_safe(&copy.id.0)
        )
    );
    if t.remove_source {
        incoming.remove_source(t.delete_files).map_err(|e| {
            anyhow::anyhow!(trf!(
                "copie réussie, mais l'original n'a pas pu être retiré : {e}",
                "copy done, but the original could not be removed: {e}"
            ))
        })?;
        println!(
            "{}",
            tr!(
                "Original retiré de l'hôte.",
                "Original removed from the host."
            )
        );
    }
    Ok(())
}

/// `mcsm remote forget <nom>`
///
/// # Errors
/// Fichier de profils illisible.
pub fn remote_forget(paths: &Paths, name: &str) -> anyhow::Result<()> {
    let mut profiles = Profiles::load(paths)?;
    let known = profiles.remove(name);
    profiles.save(paths)?;
    println!(
        "{}",
        if known {
            tr!("Hôte oublié.", "Host forgotten.")
        } else {
            tr!("Hôte inconnu.", "Unknown host.")
        }
    );
    Ok(())
}

/// Lit un rôle en ligne de commande.
///
/// # Errors
/// Rôle inconnu.
pub fn parse_role(text: &str) -> anyhow::Result<Role> {
    match text.trim().to_ascii_lowercase().as_str() {
        "viewer" | "lecture" | "read" => Ok(Role::Viewer),
        "operator" | "operateur" | "opérateur" | "op" => Ok(Role::Operator),
        "admin" => Ok(Role::Admin),
        other => Err(anyhow::anyhow!(trf!(
            "rôle inconnu : {other} (viewer, operator ou admin)",
            "unknown role: {other} (viewer, operator or admin)"
        ))),
    }
}

/// Note dans le journal des actions un réglage de l'accès distant fait en ligne de commande.
fn note(paths: &Paths, op: &str, detail: &str) {
    audit::record(paths, &Entry::now(Origin::Cli, op, None, detail));
}

/// `mcsm host code --label <nom> --role <rôle>` : ajoute un code (affiché une seule fois).
///
/// # Errors
/// Configuration illisible ou libellé vide.
pub fn host_code(paths: &Paths, label: &str, role: Role) -> anyhow::Result<()> {
    let manager = Manager::open(paths.clone())?;
    let code = manager.add_access_code(label, role, true)?;
    note(paths, "new_code", &format!("{label} ({})", role.label()));
    let identity = Identity::load_or_create(paths)?;
    println!(
        "{}",
        trf!(
            "Code « {label} » — rôle {} ({}) — affiché une seule fois :\n\n    {code}\n",
            "Code “{label}” — role {} ({}) — shown only once:\n\n    {code}\n",
            role.label(),
            role.description()
        )
    );
    println!(
        "{}",
        trf!(
            "Empreinte de cet hôte : {}",
            "Fingerprint of this host: {}",
            identity.fingerprint()
        )
    );
    println!(
        "{}",
        tr!(
            "Les autres codes restent valides. Révocation : `mcsm host revoke <id>`.",
            "Other codes remain valid. Revocation: `mcsm host revoke <id>`."
        )
    );
    Ok(())
}

/// `mcsm host codes`
///
/// # Errors
/// Configuration illisible.
pub fn host_codes(paths: &Paths) -> anyhow::Result<()> {
    let codes = Manager::open(paths.clone())?.global().remote.active_codes();
    if codes.is_empty() {
        println!(
            "{}",
            tr!(
                "Aucun code. `mcsm host code --label \"PC de Léo\" --role operator`",
                "No code. `mcsm host code --label \"Leo's PC\" --role operator`"
            )
        );
    }
    for c in codes {
        println!(
            "{:<9} {:<10} {:<24} {}",
            c.id,
            c.role.label(),
            c.label,
            c.created
        );
    }
    Ok(())
}

/// `mcsm host revoke <id>|--all`
///
/// # Errors
/// Configuration illisible.
pub fn host_revoke(paths: &Paths, id: Option<&str>) -> anyhow::Result<()> {
    let manager = Manager::open(paths.clone())?;
    // Sous le verrou de `config.toml`, sur la configuration relue.
    let mut done = false;
    manager.update_global(|g| {
        done = if let Some(id) = id {
            g.remote.revoke(id)
        } else {
            g.remote.revoke_all();
            true
        };
    })?;
    if done {
        note(
            paths,
            "revoke_code",
            id.unwrap_or_else(|| tr!("tous", "all")),
        );
    }
    println!(
        "{}",
        if done {
            tr!(
                "Révoqué — les sessions concernées sont coupées.",
                "Revoked — the affected sessions are closed."
            )
        } else {
            tr!(
                "Code inconnu (voir `mcsm host codes`).",
                "Unknown code (see `mcsm host codes`)."
            )
        }
    );
    Ok(())
}

/// `mcsm host role <id> <rôle>`
///
/// # Errors
/// Configuration illisible ou rôle inconnu.
pub fn host_role(paths: &Paths, id: &str, role: Role) -> anyhow::Result<()> {
    let manager = Manager::open(paths.clone())?;
    let mut known = false;
    manager.update_global(|g| {
        known = g.remote.active_codes().iter().any(|c| c.id == id);
        g.remote.set_role(id, role);
    })?;
    anyhow::ensure!(
        known,
        "{}",
        trf!("code inconnu : {id}", "unknown code: {id}")
    );
    note(paths, "set_code_role", &format!("{id} → {}", role.label()));
    host_codes(paths)
}

/// `mcsm host enable|disable [--bind]`
///
/// # Errors
/// Configuration illisible.
pub fn host_toggle(paths: &Paths, enabled: bool, bind: Option<&str>) -> anyhow::Result<()> {
    let manager = Manager::open(paths.clone())?;
    manager.update_global(|g| {
        g.remote.enabled = enabled;
        if let Some(b) = bind {
            b.clone_into(&mut g.remote.bind);
        }
    })?;
    let bind = bind.map(|b| format!(", bind={b}")).unwrap_or_default();
    note(paths, "host_settings", &format!("enabled={enabled}{bind}"));
    host_status(paths)
}

/// `mcsm host status`
///
/// # Errors
/// Configuration illisible.
pub fn host_status(paths: &Paths) -> anyhow::Result<()> {
    let settings = Manager::open(paths.clone())?.global().remote;
    let identity = Identity::load_or_create(paths)?;
    println!(
        "{}",
        trf!(
            "Accès distant : {}",
            "Remote access: {}",
            if settings.enabled {
                tr!("activé", "enabled")
            } else {
                tr!("désactivé", "disabled")
            }
        )
    );
    println!(
        "{}",
        trf!("Écoute       : {}", "Listen       : {}", settings.bind)
    );
    println!(
        "{}",
        trf!(
            "Code         : {}",
            "Code         : {}",
            if settings.has_code() {
                trf!(
                    "{} actif(s) (hachés) — `mcsm host codes`",
                    "{} active (hashed) — `mcsm host codes`",
                    settings.active_codes().len()
                )
            } else {
                tr!(
                    "aucun — `mcsm host code --label <nom> --role <rôle>`",
                    "none — `mcsm host code --label <name> --role <role>`"
                )
                .to_owned()
            }
        )
    );
    println!(
        "{}",
        trf!(
            "Empreinte    : {}",
            "Fingerprint  : {}",
            identity.fingerprint()
        )
    );
    println!(
        "{}",
        trf!(
            "Codes Admin  : {}",
            "Admin codes  : {}",
            if settings.admin_from_internet {
                tr!("acceptés depuis Internet", "accepted from the Internet")
            } else {
                tr!(
                    "réseau local et VPN seulement",
                    "local network and VPN only"
                )
            }
        )
    );
    let journal = mcsm_core::remote::journal_tail(paths, 10);
    if !journal.is_empty() {
        println!("\n{}", tr!("Dernières connexions :", "Recent connections:"));
        for line in journal {
            println!("  {}", terminal_safe(&line));
        }
    }
    Ok(())
}

/// Remplace les caractères de contrôle (séquences d'échappement du terminal) venant de
/// l'hôte ou des joueurs, qui pourraient sinon manipuler l'affichage du terminal.
#[must_use]
pub fn terminal_safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\t' {
                '�'
            } else {
                c
            }
        })
        .collect()
}

/// Empreinte comparable : hexadécimal majuscule sans séparateurs.
fn normalize_fingerprint(fp: &str) -> String {
    fp.chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Demande une confirmation sur le terminal (refus si l'entrée n'est pas interactive).
fn confirm(question: &str) -> anyhow::Result<bool> {
    use std::io::{IsTerminal as _, Write as _};
    if !std::io::stdin().is_terminal() {
        anyhow::bail!(tr!(
            "terminal non interactif : passe l'empreinte vérifiée avec --fingerprint \"XXXX XXXX …\"",
            "non-interactive terminal: pass the verified fingerprint with --fingerprint \"XXXX XXXX …\""
        ));
    }
    print!("{question}");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "oui" | "o" | "yes" | "y"
    ))
}

#[cfg(test)]
mod tests {

    #[test]
    fn log_ages_are_read_in_minutes_hours_and_days() {
        assert_eq!(super::parse_age("30m").unwrap(), 1800);
        assert_eq!(super::parse_age("12h").unwrap(), 43_200);
        assert_eq!(super::parse_age("7d").unwrap(), 604_800);
        for bad in ["", "7", "d", "-1d", "7w", "1é"] {
            assert!(super::parse_age(bad).is_err(), "{bad}");
        }
    }
    use super::*;

    #[test]
    fn sanitizes_terminal_output() {
        assert_eq!(terminal_safe("a\u{1b}[2Jb\tc"), "a�[2Jb\tc");
        assert_eq!(
            normalize_fingerprint("c39d 6010-11eb"),
            normalize_fingerprint("C39D601011EB")
        );
    }

    #[test]
    fn an_unknown_code_is_reported_when_changing_its_role() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(root.path());
        assert!(host_role(&paths, "inconnu", Role::Viewer).is_err());
    }

    #[test]
    fn a_pinned_backup_is_not_deleted_from_the_command_line() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::rooted(&root.path().join("mcsm"));
        let dir = root.path().join("survie");
        std::fs::create_dir_all(dir.join("world")).unwrap();
        std::fs::write(dir.join("server.jar"), "jar").unwrap();
        std::fs::write(dir.join("world/level.dat"), "monde").unwrap();
        let manager = Manager::open(paths.clone()).unwrap();
        let id = manager.import_existing(&dir, Some("Survie")).unwrap().id.0;
        manager.backup(&id, &|_| {}).unwrap();
        let file = manager.backups(&id).unwrap().remove(0).name;
        manager.pin_backup(&id, &file, true).unwrap();
        let target = Target::Local(paths);

        assert!(delete_backup(&target, &id, &file).is_err());
        assert_eq!(manager.backups(&id).unwrap().len(), 1);

        // Désépinglée, elle se supprime comme les autres.
        manager.pin_backup(&id, &file, false).unwrap();
        delete_backup(&target, &id, &file).unwrap();
        assert_eq!(manager.backups(&id).unwrap().len(), 0);
    }
}
