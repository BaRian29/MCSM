//! Commandes en ligne : pilotage de ce PC (via l'instance ouverte) ou d'un hôte distant.

use std::time::Duration;

use mcsm_core::control::{Client, Request};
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
                    anyhow::anyhow!("hôte distant inconnu : {name} (voir `mcsm remote list`)")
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
                    control::handle(&manager, req.clone())?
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
        println!("Aucun serveur. Lance `mcsm` pour en créer un.");
    }
    for s in servers {
        println!(
            "{:<24} {:<10} {:<9} {:<8} {:>2} joueur(s)  {}",
            s.id.0,
            s.state.label(),
            s.flavor.label(),
            s.mc_version,
            s.players.len(),
            s.dir.display()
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
            println!("{}", line.text);
        }
        since = lines.last().map_or(since, |l| l.seq);
        if !follow {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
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
) -> anyhow::Result<()> {
    let (host, fp) = remote::Client::probe(address)?;
    println!(
        "Hôte « {host} » — empreinte TLS :\n  {fp}\nVérifie qu'elle correspond à celle affichée sur l'hôte (`mcsm host status`)."
    );
    let profile = remote::Client::pair(name.unwrap_or_default(), address, code, Some(&fp))?;
    let mut profiles = Profiles::load(paths)?;
    let saved = profile.name.clone();
    profiles.upsert(profile);
    profiles.save(paths)?;
    let role = profiles
        .get(&saved)
        .and_then(|p| p.role)
        .map_or("?", Role::label);
    println!(
        "✔ Appairé sous le nom « {saved} » avec le rôle {role}. Le code n'est pas conservé (jeton Argon2id uniquement)."
    );
    println!("  Exemple : mcsm --remote \"{saved}\" list");
    Ok(())
}

/// `mcsm remote list`
///
/// # Errors
/// Fichier de profils illisible.
pub fn remote_list(paths: &Paths) -> anyhow::Result<()> {
    let profiles = Profiles::load(paths)?;
    if profiles.hosts.is_empty() {
        println!("Aucun hôte. Utilise `mcsm remote pair <adresse> <code>`.");
    }
    for p in profiles.hosts {
        println!("{:<20} {:<28} {}", p.name, p.address, p.fingerprint);
    }
    Ok(())
}

/// `mcsm remote forget <nom>`
///
/// # Errors
/// Fichier de profils illisible.
pub fn remote_forget(paths: &Paths, name: &str) -> anyhow::Result<()> {
    let mut profiles = Profiles::load(paths)?;
    let before = profiles.hosts.len();
    profiles.hosts.retain(|p| p.name != name);
    profiles.save(paths)?;
    println!(
        "{}",
        if profiles.hosts.len() < before {
            "Hôte oublié."
        } else {
            "Hôte inconnu."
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
        other => Err(anyhow::anyhow!(
            "rôle inconnu : {other} (viewer, operator ou admin)"
        )),
    }
}

/// `mcsm host code --label <nom> --role <rôle>` : ajoute un code (affiché une seule fois).
///
/// # Errors
/// Configuration illisible ou libellé vide.
pub fn host_code(paths: &Paths, label: &str, role: Role) -> anyhow::Result<()> {
    let manager = Manager::open(paths.clone())?;
    let mut settings = manager.global().remote;
    let code = settings.add_code(label, role)?;
    settings.enabled = true;
    manager.update_global(|g| g.remote = settings)?;
    let identity = Identity::load_or_create(paths)?;
    println!(
        "Code « {label} » — rôle {} ({}) — affiché une seule fois :\n\n    {code}\n",
        role.label(),
        role.description()
    );
    println!("Empreinte de cet hôte : {}", identity.fingerprint());
    println!("Les autres codes restent valides. Révocation : `mcsm host revoke <id>`.");
    Ok(())
}

/// `mcsm host codes`
///
/// # Errors
/// Configuration illisible.
pub fn host_codes(paths: &Paths) -> anyhow::Result<()> {
    let codes = Manager::open(paths.clone())?.global().remote.active_codes();
    if codes.is_empty() {
        println!("Aucun code. `mcsm host code --label \"PC de Léo\" --role operator`");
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
    let mut settings = manager.global().remote;
    let done = if let Some(id) = id {
        settings.revoke(id)
    } else {
        settings.revoke_all();
        true
    };
    manager.update_global(|g| g.remote = settings)?;
    println!(
        "{}",
        if done {
            "Révoqué — les sessions concernées sont coupées."
        } else {
            "Code inconnu (voir `mcsm host codes`)."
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
    manager.update_global(|g| g.remote.set_role(id, role))?;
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
        "Accès distant : {}",
        if settings.enabled {
            "activé"
        } else {
            "désactivé"
        }
    );
    println!("Écoute       : {}", settings.bind);
    println!(
        "Code         : {}",
        if settings.has_code() {
            format!(
                "{} actif(s) (hachés) — `mcsm host codes`",
                settings.active_codes().len()
            )
        } else {
            "aucun — `mcsm host code --label <nom> --role <rôle>`".to_owned()
        }
    );
    println!("Empreinte    : {}", identity.fingerprint());
    Ok(())
}
