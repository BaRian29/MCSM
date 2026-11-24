//! MCSM — Minecraft Server Manager pour `CachyOS` / Arch Linux.

mod claude;
mod cli;
mod mcp;
mod target;
mod ui;

use clap::{Arg, ArgAction, ArgMatches, Command};
use mcsm_core::control::{self, Request};
use mcsm_core::{Manager, Paths, remote};

/// Sous-commande `gui` (`--tray` : démarrage dans la zone de notification).
fn gui_command() -> Command {
    Command::new("gui")
                .about("Ouvre l'interface graphique (défaut)")
                .arg(
                    Arg::new("tray")
                        .long("tray")
                        .action(ArgAction::SetTrue)
                        .help("Démarre dans la zone de notification, fenêtre fermée (lancement avec la session)"),
                )
}

// Note : l'API « builder » de clap est utilisée plutôt que les dérivations, car ces dernières
// génèrent un `#[allow(clippy::restriction)]` incompatible avec `forbid(undocumented_unsafe_blocks)`.
fn cli() -> Command {
    let server = || {
        Arg::new("server")
            .required(true)
            .help("Identifiant ou nom du serveur")
    };
    let remote = || {
        Arg::new("remote")
            .long("remote")
            .value_name("HÔTE")
            .help("Hôte distant appairé")
    };
    Command::new("mcsm")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Gestionnaire de serveurs Minecraft (vanilla & moddés) et Hytale avec intégration Claude Code")
        .arg(remote().global(true))
        .subcommand(gui_command())
        .subcommand(
            Command::new("headless")
                .about("Héberge les serveurs sans interface (service systemd utilisateur, tâche planifiée Windows…)"),
        )
        .subcommand(
            Command::new("mcp")
                .about(
                    "Serveur MCP stdio pour Claude Code (`--remote` pour viser un hôte distant)",
                )
                .arg(
                    Arg::new("redact")
                        .long("redact")
                        .action(clap::ArgAction::SetTrue)
                        .help("Masque les secrets dans les réponses (onglet Claude de l'interface)"),
                )
                .arg(
                    Arg::new("lock-config")
                        .long("lock-config")
                        .action(clap::ArgAction::SetTrue)
                        .help("Refuse les changements de configuration et l'écriture des fichiers de configuration et de code (propriétés, op, mods…)"),
                )
                .arg(
                    Arg::new("lock-console")
                        .long("lock-console")
                        .action(clap::ArgAction::SetTrue)
                        .help("Refuse les commandes console et l'arrêt des serveurs"),
                ),
        )
        .subcommand(
            Command::new("register-claude")
                .about("Enregistre MCSM comme serveur MCP dans Claude Code (portée utilisateur)")
                .arg(
                    Arg::new("safe")
                        .long("safe")
                        .action(clap::ArgAction::SetTrue)
                        .help("Version protégée : secrets masqués, pas de configuration, de code, de console ni d'arrêt"),
                ),
        )
        .subcommand(Command::new("list").about("Liste les serveurs"))
        .subcommand(
            Command::new("start")
                .about("Démarre un serveur")
                .arg(server()),
        )
        .subcommand(
            Command::new("stop")
                .about("Arrête proprement un serveur")
                .arg(server()),
        )
        .subcommand(
            Command::new("restart")
                .about("Redémarre un serveur")
                .arg(server()),
        )
        .subcommand(
            Command::new("cmd")
                .about("Envoie une commande console")
                .arg(server())
                .arg(
                    Arg::new("command")
                        .required(true)
                        .num_args(1..)
                        .trailing_var_arg(true),
                ),
        )
        .subcommand(
            Command::new("logs")
                .about("Affiche la console")
                .arg(server())
                .arg(
                    Arg::new("follow")
                        .short('f')
                        .long("follow")
                        .action(ArgAction::SetTrue)
                        .help("Suivre en continu"),
                ),
        )
        .subcommand(
            Command::new("call")
                .about("Requête JSON brute du protocole de contrôle")
                .arg(Arg::new("json").required(true)),
        )
        .subcommand(remote_cmd())
        .subcommand(host_cmd())
}

fn remote_cmd() -> Command {
    Command::new("remote")
        .about("Hôtes distants (ce PC en client)")
        .subcommand_required(true)
        .subcommand(
            Command::new("pair")
                .about("Appaire un hôte avec son code de connexion")
                .arg(
                    Arg::new("address")
                        .required(true)
                        .help("ip[:port] ou nom d'hôte"),
                )
                .arg(Arg::new("code").required(true).help("XXXX-XXXX-XXXX-XXXX"))
                .arg(Arg::new("name").long("name").help("Nom local de l'hôte"))
                .arg(
                    Arg::new("fingerprint")
                        .long("fingerprint")
                        .help("Empreinte TLS attendue (affichée par `mcsm host status` sur l'hôte) ; sinon elle est demandée"),
                ),
        )
        .subcommand(Command::new("list").about("Liste les hôtes appairés"))
        .subcommand(
            Command::new("forget")
                .about("Oublie un hôte")
                .arg(Arg::new("name").required(true)),
        )
}

fn host_cmd() -> Command {
    let role = || {
        Arg::new("role").long("role").default_value("admin").help(
            "viewer (lecture), operator (démarrer/arrêter, console, sauvegardes) ou admin (tout)",
        )
    };
    Command::new("host")
        .about("Accès distant à ce PC (ce PC en hôte)")
        .subcommand_required(true)
        .subcommand(
            Command::new("code")
                .about("Ajoute un code d'accès avec un rôle et active l'accès")
                .arg(
                    Arg::new("label")
                        .long("label")
                        .required(true)
                        .help("Nom du code, ex. \"PC de Léo\""),
                )
                .arg(role()),
        )
        .subcommand(Command::new("codes").about("Liste les codes actifs"))
        .subcommand(
            Command::new("revoke")
                .about("Révoque un code (ou tous avec --all)")
                .arg(Arg::new("id").required_unless_present("all"))
                .arg(Arg::new("all").long("all").action(ArgAction::SetTrue)),
        )
        .subcommand(
            Command::new("role")
                .about("Change le rôle d'un code")
                .arg(Arg::new("id").required(true))
                .arg(Arg::new("role").required(true)),
        )
        .subcommand(
            Command::new("enable").about("Active l'accès distant").arg(
                Arg::new("bind")
                    .long("bind")
                    .help("Adresse d'écoute, ex. 0.0.0.0:47820"),
            ),
        )
        .subcommand(Command::new("disable").about("Désactive l'accès distant"))
        .subcommand(Command::new("status").about("État, adresse d'écoute et empreinte TLS"))
}

fn arg(m: &ArgMatches, name: &str) -> String {
    m.get_one::<String>(name).cloned().unwrap_or_default()
}

fn headless(paths: Paths) -> anyhow::Result<()> {
    let manager = Manager::open(paths)?;
    control::serve(&manager)?;
    eprintln!(
        "MCSM headless — socket {}",
        manager.paths().socket.display()
    );
    // Garder l'écouteur vivant pendant toute la durée du processus.
    let _listener = if manager.global().remote.enabled {
        let listener = remote::serve(&manager)?;
        eprintln!(
            "Accès distant sur {} — empreinte {}",
            listener.addr, listener.fingerprint
        );
        Some(listener)
    } else {
        None
    };
    eprintln!("Ctrl+C pour quitter");
    loop {
        std::thread::park();
    }
}

fn main() -> anyhow::Result<()> {
    let matches = cli().get_matches();
    let paths = Paths::discover()?;
    let remote_name = matches.get_one::<String>("remote").cloned();
    let target = || cli::Target::new(&paths, remote_name.as_deref());
    match matches.subcommand() {
        None => ui::run(paths, false),
        Some(("gui", m)) => ui::run(paths, m.get_flag("tray")),
        Some(("headless", _)) => headless(paths),
        Some(("mcp", m)) => mcp::run(
            remote_name.as_deref(),
            mcp::Locks {
                redact: m.get_flag("redact"),
                config: m.get_flag("lock-config"),
                console: m.get_flag("lock-console"),
            },
        ),
        Some(("register-claude", m)) => {
            let binary = claude::find_binary()
                .ok_or_else(|| anyhow::anyhow!("`claude` introuvable dans le PATH"))?;
            let exe = std::env::current_exe()?;
            println!(
                "{}",
                claude::register_mcp(&binary, &exe, remote_name.as_deref(), m.get_flag("safe"))?
            );
            Ok(())
        }
        Some(("list", _)) => cli::list(&target()?),
        Some(("start", m)) => cli::simple(
            &target()?,
            &Request::StartServer {
                server: arg(m, "server"),
            },
        ),
        Some(("stop", m)) => cli::simple(
            &target()?,
            &Request::StopServer {
                server: arg(m, "server"),
            },
        ),
        Some(("restart", m)) => cli::simple(
            &target()?,
            &Request::RestartServer {
                server: arg(m, "server"),
            },
        ),
        Some(("cmd", m)) => {
            let command: Vec<String> = m
                .get_many::<String>("command")
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            cli::simple(
                &target()?,
                &Request::SendCommand {
                    server: arg(m, "server"),
                    command: command.join(" "),
                    no_wait: false,
                },
            )
        }
        Some(("logs", m)) => cli::logs(&target()?, &arg(m, "server"), m.get_flag("follow")),
        Some(("call", m)) => cli::raw(&target()?, &arg(m, "json")),
        Some(("remote", m)) => match m.subcommand() {
            Some(("pair", p)) => cli::remote_pair(
                &paths,
                &arg(p, "address"),
                &arg(p, "code"),
                p.get_one::<String>("name").map(String::as_str),
                p.get_one::<String>("fingerprint").map(String::as_str),
            ),
            Some(("forget", p)) => cli::remote_forget(&paths, &arg(p, "name")),
            _ => cli::remote_list(&paths),
        },
        Some(("host", m)) => match m.subcommand() {
            Some(("code", p)) => {
                cli::host_code(&paths, &arg(p, "label"), cli::parse_role(&arg(p, "role"))?)
            }
            Some(("codes", _)) => cli::host_codes(&paths),
            Some(("revoke", p)) => cli::host_revoke(
                &paths,
                (!p.get_flag("all")).then(|| arg(p, "id")).as_deref(),
            ),
            Some(("role", p)) => {
                cli::host_role(&paths, &arg(p, "id"), cli::parse_role(&arg(p, "role"))?)
            }
            Some(("enable", p)) => cli::host_toggle(
                &paths,
                true,
                p.get_one::<String>("bind").map(String::as_str),
            ),
            Some(("disable", _)) => cli::host_toggle(&paths, false, None),
            _ => cli::host_status(&paths),
        },
        Some((other, _)) => Err(anyhow::anyhow!("sous-commande inconnue : {other}")),
    }
}
