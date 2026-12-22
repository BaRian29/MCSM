//! MCSM — Minecraft & Hytale Server Manager pour Linux.

mod claude;
mod cli;
mod mcp;
mod signals;
mod target;
mod ui;

use anyhow::Context as _;
use clap::{Arg, ArgAction, ArgMatches, Command};
use mcsm_core::control::{self, Request};
use mcsm_core::model::RestoreScope;
use mcsm_core::{Lang, Manager, Paths, i18n, remote, tr, trf};

// Note : l'API « builder » de clap est utilisée plutôt que les dérivations, car ces dernières
// génèrent un `#[allow(clippy::restriction)]` incompatible avec `forbid(undocumented_unsafe_blocks)`.
/// Option booléenne `--nom`.
fn flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(clap::ArgAction::SetTrue)
        .help(help)
}

fn cli() -> Command {
    let server = || {
        Arg::new("server")
            .required(true)
            .help(tr!("Identifiant ou nom du serveur", "Server id or name"))
    };
    let remote = || {
        Arg::new("remote")
            .long("remote")
            .value_name(tr!("HÔTE", "HOST"))
            .help(tr!("Hôte distant appairé", "Paired remote host"))
    };
    Command::new("mcsm")
        .version(env!("CARGO_PKG_VERSION"))
        .about(tr!("Gestionnaire de serveurs Minecraft (vanilla & moddés) et Hytale avec intégration Claude Code", "Minecraft (vanilla & modded) and Hytale server manager with Claude Code integration"))
        .arg(remote().global(true))
        .subcommand(Command::new("gui").about(tr!("Ouvre l'interface graphique (défaut)", "Open the graphical interface (default)")))
        .subcommand(
            Command::new("headless")
                .about(tr!("Héberge les serveurs sans interface (ex. service systemd utilisateur)", "Host the servers without an interface (e.g. systemd user service)")),
        )
        .subcommand(
            Command::new("mcp")
                .about(
                    tr!("Serveur MCP stdio pour Claude Code (`--remote` pour viser un hôte distant)", "Stdio MCP server for Claude Code (`--remote` to target a remote host)"),
                )
                .args([
                    flag("redact", tr!("Masque les secrets dans les réponses (onglet Claude de l'interface)", "Mask secrets in responses (Claude tab of the interface)")),
                    flag("lock-config", tr!("Refuse les changements de configuration et l'écriture des fichiers de configuration et de code (propriétés, op, mods…)", "Refuse configuration changes and writing configuration and code files (properties, op, mods…)")),
                    flag("lock-console", tr!("Refuse les commandes console et l'arrêt des serveurs", "Refuse console commands and stopping servers")),
                    flag("lock-files", tr!("Refuse l'écriture, la création et la suppression de fichiers", "Refuse writing, creating and deleting files")),
                ]),
        )
        .subcommand(
            Command::new("register-claude")
                .about(tr!("Enregistre MCSM comme serveur MCP dans Claude Code (portée utilisateur)", "Register MCSM as an MCP server in Claude Code (user scope)"))
                .arg(
                    Arg::new("safe")
                        .long("safe")
                        .action(clap::ArgAction::SetTrue)
                        .help(tr!("Version protégée : secrets masqués, pas de configuration, de code, de console ni d'arrêt", "Protected version: masked secrets, no configuration, code, console or stopping")),
                ),
        )
        .subcommand(Command::new("list").about(tr!("Liste les serveurs", "List servers")))
        .subcommand(
            Command::new("start")
                .about(tr!("Démarre un serveur", "Start a server"))
                .arg(server()),
        )
        .subcommand(
            Command::new("stop")
                .about(tr!("Arrête proprement un serveur", "Stop a server cleanly"))
                .arg(server()),
        )
        .subcommand(
            Command::new("restart")
                .about(tr!("Redémarre un serveur", "Restart a server"))
                .arg(server()),
        )
        .subcommand(
            Command::new("cmd")
                .about(tr!("Envoie une commande console", "Send a console command"))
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
                .about(tr!("Affiche la console", "Show the console"))
                .arg(server())
                .arg(
                    Arg::new("follow")
                        .short('f')
                        .long("follow")
                        .action(ArgAction::SetTrue)
                        .help(tr!("Suivre en continu", "Follow continuously")),
                ),
        )
        .subcommand(
            Command::new("call")
                .about(tr!("Requête JSON brute du protocole de contrôle", "Raw JSON request of the control protocol"))
                .arg(Arg::new("json").required(true)),
        )
        .subcommands([backup_cmd(&server), schedule_cmd(&server), remote_cmd(), host_cmd(), log_cmd(), duplicate_cmd(&server), crash_cmd(&server), cli::world::command(&server)])
}

fn duplicate_cmd(server: &impl Fn() -> Arg) -> Command {
    Command::new("duplicate")
        .about(tr!(
            "Copie un serveur sur ce PC (nouveau nom, port libre), même s'il tourne",
            "Copy a server on this PC (new name, free port), even while it runs"
        ))
        .arg(server())
        .arg(
            Arg::new("name")
                .required(true)
                .help(tr!("Nom de la copie", "Name of the copy")),
        )
        .arg(
            Arg::new("fresh-world")
                .long("fresh-world")
                .action(ArgAction::SetTrue)
                .help(tr!(
                    "Sans le monde : la copie en génère un nouveau",
                    "Without the world: the copy generates a new one"
                )),
        )
}

fn crash_cmd(server: &impl Fn() -> Arg) -> Command {
    Command::new("crash")
        .about(tr!(
            "Explique le dernier plantage d'un serveur",
            "Explain a server's last crash"
        ))
        .arg(server())
        .arg(
            Arg::new("report")
                .long("report")
                .action(ArgAction::SetTrue)
                .help(tr!(
                    "Afficher le rapport de plantage brut",
                    "Show the raw crash report"
                )),
        )
}

fn log_cmd() -> Command {
    Command::new("log")
        .about(tr!(
            "Journal des actions : qui a fait quoi, d'où et quand",
            "Action log: who did what, from where and when"
        ))
        .arg(
            Arg::new("server")
                .long("server")
                .help(tr!("Un seul serveur", "One server only")),
        )
        .arg(
            Arg::new("since")
                .long("since")
                .help(tr!("Depuis : 30m, 12h, 7d…", "Since: 30m, 12h, 7d…")),
        )
        .arg(
            Arg::new("origin")
                .long("origin")
                .value_parser(["local", "cli", "claude", "schedule", "remote"]),
        )
        .arg(
            Arg::new("limit")
                .long("limit")
                .value_parser(clap::value_parser!(usize))
                .default_value("50"),
        )
}

fn schedule_cmd(server: &impl Fn() -> Arg) -> Command {
    let id = || {
        Arg::new("task").required(true).help(tr!(
            "Identifiant de la tâche (t1, t2…)",
            "Task id (t1, t2…)"
        ))
    };
    let flag = |name: &'static str, help: &'static str| {
        Arg::new(name)
            .long(name)
            .action(ArgAction::SetTrue)
            .help(help)
    };
    Command::new("schedule")
        .about(tr!(
            "Tâches planifiées d'un serveur",
            "Scheduled tasks of a server"
        ))
        .subcommand_required(true)
        .subcommand(
            Command::new("list")
                .about(tr!(
                    "Tâches, prochaines exécutions et historique",
                    "Tasks, next runs and history"
                ))
                .arg(server()),
        )
        .subcommand(
            Command::new("add")
                .about(tr!(
                    "Ajoute une tâche (heure de l'hôte)",
                    "Add a task (host time)"
                ))
                .arg(server())
                .arg(
                    Arg::new("at")
                        .long("at")
                        .help(tr!("Chaque jour à HH:MM", "Every day at HH:MM")),
                )
                .arg(Arg::new("days").long("days").help(tr!(
                    "Jours : mon,tue,wed,thu,fri,sat,sun (avec --at)",
                    "Days: mon,tue,wed,thu,fri,sat,sun (with --at)"
                )))
                .arg(
                    Arg::new("every")
                        .long("every")
                        .value_parser(clap::value_parser!(u32))
                        .help(tr!(
                            "Toutes les N heures depuis minuit",
                            "Every N hours from midnight"
                        )),
                )
                .arg(flag(
                    "restart",
                    tr!(
                        "Redémarrer (joueurs prévenus 15, 5, 1 min avant)",
                        "Restart (players warned 15, 5, 1 min ahead)"
                    ),
                ))
                .arg(flag("stop", tr!("Arrêter", "Stop")))
                .arg(flag("start", tr!("Démarrer", "Start")))
                .arg(flag("backup", tr!("Sauvegarder", "Back up")))
                .arg(
                    Arg::new("command")
                        .long("command")
                        .help(tr!("Commande console", "Console command")),
                )
                .group(
                    clap::ArgGroup::new("action")
                        .args(["restart", "stop", "start", "backup", "command"])
                        .required(true),
                )
                .group(
                    clap::ArgGroup::new("moment")
                        .args(["at", "every"])
                        .required(true),
                ),
        )
        .subcommand(
            Command::new("remove")
                .about(tr!("Supprime une tâche", "Remove a task"))
                .arg(server())
                .arg(id()),
        )
        .subcommand(
            Command::new("run")
                .about(tr!(
                    "Lance une tâche maintenant, sans avertissement",
                    "Run a task now, without warning"
                ))
                .arg(server())
                .arg(id()),
        )
}

/// `mcsm remote …`
fn remote(paths: &Paths, m: &ArgMatches) -> anyhow::Result<()> {
    match m.subcommand() {
        Some(("pair", p)) => cli::remote_pair(
            paths,
            &arg(p, "address"),
            &arg(p, "code"),
            p.get_one::<String>("name").map(String::as_str),
            p.get_one::<String>("fingerprint").map(String::as_str),
        ),
        Some(("forget", p)) => cli::remote_forget(paths, &arg(p, "name")),
        Some(("transfer", p)) => cli::remote_transfer(
            paths,
            &cli::Transfer {
                host: arg(p, "host"),
                server: arg(p, "server"),
                name: p.get_one::<String>("name").cloned(),
                restart: p.get_flag("restart"),
                remove_source: p.get_flag("move"),
                delete_files: p.get_flag("delete-files"),
            },
        ),
        _ => cli::remote_list(paths),
    }
}

/// `mcsm schedule …`
fn schedule(target: &cli::Target, m: &ArgMatches) -> anyhow::Result<()> {
    use mcsm_core::schedule::{Action, Day, Task, When};
    match m.subcommand() {
        Some(("list", s)) => cli::schedule(target, &arg(s, "server")),
        Some(("add", s)) => {
            let when = if let Some(hours) = s.get_one::<u32>("every") {
                When::Every { hours: *hours }
            } else {
                let mut days = Vec::new();
                for d in arg(s, "days")
                    .split(',')
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                {
                    let day: Day =
                        serde_json::from_value(serde_json::Value::String(d.to_lowercase()))
                            .map_err(|_| {
                                anyhow::anyhow!(trf!("jour inconnu : {d}", "unknown day: {d}"))
                            })?;
                    days.push(day);
                }
                When::Daily {
                    time: arg(s, "at"),
                    days,
                }
            };
            let action = if s.get_flag("restart") {
                Action::Restart
            } else if s.get_flag("stop") {
                Action::Stop
            } else if s.get_flag("start") {
                Action::Start
            } else if s.get_flag("backup") {
                Action::Backup
            } else {
                Action::Command {
                    command: arg(s, "command"),
                }
            };
            let server = arg(s, "server");
            let expected = cli::current_tasks(target, &server)?;
            let mut tasks = expected.clone();
            tasks.push(Task {
                id: String::new(),
                when,
                action,
                enabled: true,
            });
            cli::simple(
                target,
                &Request::SetSchedule {
                    server,
                    tasks,
                    expected: Some(expected),
                },
            )
        }
        Some(("remove", s)) => {
            let (server, id) = (arg(s, "server"), arg(s, "task"));
            let expected = cli::current_tasks(target, &server)?;
            let mut tasks = expected.clone();
            tasks.retain(|t| t.id != id);
            if tasks.len() == expected.len() {
                anyhow::bail!(trf!("tâche inconnue : {id}", "unknown task: {id}"));
            }
            cli::simple(
                target,
                &Request::SetSchedule {
                    server,
                    tasks,
                    expected: Some(expected),
                },
            )
        }
        Some(("run", s)) => cli::simple(
            target,
            &Request::RunTask {
                server: arg(s, "server"),
                task: arg(s, "task"),
            },
        ),
        _ => Err(anyhow::anyhow!(tr!(
            "sous-commande requise",
            "subcommand required"
        ))),
    }
}

fn backup_cmd(server: &impl Fn() -> Arg) -> Command {
    let file = || {
        Arg::new("file").required(true).help(tr!(
            "Nom du fichier de sauvegarde (voir `mcsm backup list`)",
            "Backup file name (see `mcsm backup list`)"
        ))
    };
    Command::new("backup")
        .about(tr!("Sauvegardes d'un serveur", "Server backups"))
        .subcommand_required(true)
        .subcommand(
            Command::new("create")
                .about(tr!("Sauvegarde maintenant", "Back up now"))
                .arg(server()),
        )
        .subcommand(
            Command::new("list")
                .about(tr!("Liste les sauvegardes", "List backups"))
                .arg(server()),
        )
        .subcommand(
            Command::new("restore")
                .about(tr!(
                    "Restaure une sauvegarde (serveur arrêté ; l'état actuel est d'abord sauvegardé)",
                    "Restore a backup (server stopped; the current state is backed up first)"
                ))
                .arg(server())
                .arg(file())
                .arg(
                    Arg::new("world")
                        .long("world")
                        .action(ArgAction::SetTrue)
                        .help(tr!(
                            "Monde seulement (garde les mods et la configuration actuels)",
                            "World only (keeps the current mods and configuration)"
                        )),
                ),
        )
        .subcommand(
            Command::new("delete")
                .about(tr!("Supprime une sauvegarde", "Delete a backup"))
                .arg(server())
                .arg(file()),
        )
        .subcommand(
            Command::new("pin")
                .about(tr!(
                    "Épingle une sauvegarde : la rotation ne la supprime jamais",
                    "Pin a backup: rotation never deletes it"
                ))
                .arg(server())
                .arg(file())
                .arg(
                    Arg::new("off")
                        .long("off")
                        .action(ArgAction::SetTrue)
                        .help(tr!("Désépingler", "Unpin")),
                ),
        )
        .subcommand(
            Command::new("policy")
                .about(tr!(
                    "Rotation et sauvegarde à l'arrêt",
                    "Rotation and backup on stop"
                ))
                .arg(server())
                .arg(
                    Arg::new("keep")
                        .long("keep")
                        .value_parser(clap::value_parser!(u32))
                        .help(tr!(
                            "Sauvegardes gardées (0 = toutes)",
                            "Backups kept (0 = all)"
                        )),
                )
                .arg(
                    Arg::new("on-stop")
                        .long("on-stop")
                        .value_parser(clap::value_parser!(bool))
                        .help(tr!(
                            "Sauvegarder à chaque arrêt (true/false)",
                            "Back up on every stop (true/false)"
                        )),
                ),
        )
}

/// `mcsm backup …`
fn backup(target: &cli::Target, m: &ArgMatches) -> anyhow::Result<()> {
    match m.subcommand() {
        Some(("create", b)) => cli::simple(
            target,
            &Request::Backup {
                server: arg(b, "server"),
            },
        ),
        Some(("list", b)) => cli::backups(target, &arg(b, "server")),
        Some(("restore", b)) => cli::simple(
            target,
            &Request::RestoreBackup {
                server: arg(b, "server"),
                file: arg(b, "file"),
                scope: if b.get_flag("world") {
                    RestoreScope::World
                } else {
                    RestoreScope::All
                },
            },
        ),
        Some(("delete", b)) => cli::delete_backup(target, &arg(b, "server"), &arg(b, "file")),
        Some(("pin", b)) => cli::simple(
            target,
            &Request::PinBackup {
                server: arg(b, "server"),
                file: arg(b, "file"),
                pinned: !b.get_flag("off"),
            },
        ),
        Some(("policy", b)) => cli::simple(
            target,
            &Request::SetBackupPolicy {
                server: arg(b, "server"),
                keep: b.get_one::<u32>("keep").copied(),
                on_stop: b.get_one::<bool>("on-stop").copied(),
            },
        ),
        _ => Err(anyhow::anyhow!(tr!(
            "sous-commande requise",
            "subcommand required"
        ))),
    }
}

fn remote_cmd() -> Command {
    Command::new("remote")
        .about(tr!("Hôtes distants (ce PC en client)", "Remote hosts (this PC as client)"))
        .subcommand_required(true)
        .subcommand(
            Command::new("transfer")
                .about(tr!(
                    "Copie un serveur arrêté d'un hôte appairé vers ce PC (reprend une copie interrompue)",
                    "Copy a stopped server from a paired host to this PC (resumes an interrupted copy)"
                ))
                .arg(Arg::new("host").required(true).help(tr!("Hôte appairé (voir `mcsm remote list`)", "Paired host (see `mcsm remote list`)")))
                .arg(Arg::new("server").required(true).help(tr!("Serveur sur l'hôte", "Server on the host")))
                .arg(Arg::new("name").long("name").help(tr!("Nom de la copie locale", "Name of the local copy")))
                .arg(
                    Arg::new("restart")
                        .long("restart")
                        .action(ArgAction::SetTrue)
                        .help(tr!("Recommencer depuis zéro au lieu de reprendre", "Start over instead of resuming")),
                )
                .arg(
                    Arg::new("move")
                        .long("move")
                        .action(ArgAction::SetTrue)
                        .help(tr!(
                            "Ensuite, retirer l'original de MCSM sur l'hôte (fichiers gardés)",
                            "Then remove the original from MCSM on the host (files kept)"
                        )),
                )
                .arg(
                    Arg::new("delete-files")
                        .long("delete-files")
                        .action(ArgAction::SetTrue)
                        .requires("move")
                        .help(tr!(
                            "Avec --move : supprimer aussi les fichiers de l'original (irréversible)",
                            "With --move: also delete the original's files (irreversible)"
                        )),
                ),
        )
        .subcommand(
            Command::new("pair")
                .about(tr!("Appaire un hôte avec son code de connexion", "Pair a host with its access code"))
                .arg(
                    Arg::new("address")
                        .required(true)
                        .help(tr!("ip[:port] ou nom d'hôte", "ip[:port] or host name")),
                )
                .arg(Arg::new("code").required(true).help("XXXX-XXXX-XXXX-XXXX"))
                .arg(Arg::new("name").long("name").help(tr!("Nom local de l'hôte", "Local name of the host")))
                .arg(
                    Arg::new("fingerprint")
                        .long("fingerprint")
                        .help(tr!("Empreinte TLS attendue (affichée par `mcsm host status` sur l'hôte) ; sinon elle est demandée", "Expected TLS fingerprint (shown by `mcsm host status` on the host); asked otherwise")),
                ),
        )
        .subcommand(Command::new("list").about(tr!("Liste les hôtes appairés", "List paired hosts")))
        .subcommand(
            Command::new("forget")
                .about(tr!("Oublie un hôte", "Forget a host"))
                .arg(Arg::new("name").required(true)),
        )
}

fn host_cmd() -> Command {
    let role = || {
        Arg::new("role").long("role").required(true).help(tr!(
            "viewer (lecture), operator (démarrer/arrêter, console, sauvegardes) ou admin (tout)",
            "viewer (read-only), operator (start/stop, console, backups) or admin (everything)"
        ))
    };
    Command::new("host")
        .about(tr!(
            "Accès distant à ce PC (ce PC en hôte)",
            "Remote access to this PC (this PC as host)"
        ))
        .subcommand_required(true)
        .subcommand(
            Command::new("code")
                .about(tr!(
                    "Ajoute un code d'accès avec un rôle et active l'accès",
                    "Add an access code with a role and enable access"
                ))
                .arg(Arg::new("label").long("label").required(true).help(tr!(
                    "Nom du code, ex. \"PC de Léo\"",
                    "Code name, e.g. \"Leo's PC\""
                )))
                .arg(role()),
        )
        .subcommand(Command::new("codes").about(tr!("Liste les codes actifs", "List active codes")))
        .subcommand(
            Command::new("revoke")
                .about(tr!(
                    "Révoque un code (ou tous avec --all)",
                    "Revoke a code (or all with --all)"
                ))
                .arg(Arg::new("id").required_unless_present("all"))
                .arg(Arg::new("all").long("all").action(ArgAction::SetTrue)),
        )
        .subcommand(
            Command::new("role")
                .about(tr!("Change le rôle d'un code", "Change a code's role"))
                .arg(Arg::new("id").required(true))
                .arg(Arg::new("role").required(true)),
        )
        .subcommand(
            Command::new("enable")
                .about(tr!("Active l'accès distant", "Enable remote access"))
                .arg(Arg::new("bind").long("bind").help(tr!(
                    "Adresse d'écoute, ex. 0.0.0.0:47820",
                    "Listen address, e.g. 0.0.0.0:47820"
                ))),
        )
        .subcommand(
            Command::new("disable")
                .about(tr!("Désactive l'accès distant", "Disable remote access")),
        )
        .subcommand(Command::new("status").about(tr!(
            "État, adresse d'écoute et empreinte TLS",
            "Status, listen address and TLS fingerprint"
        )))
}

fn arg(m: &ArgMatches, name: &str) -> String {
    m.get_one::<String>(name).cloned().unwrap_or_default()
}

fn headless(paths: Paths) -> anyhow::Result<()> {
    let manager = Manager::open(paths)?;
    signals::stop_servers_on_signal(&manager);
    control::serve(&manager)?;
    manager.start_scheduler();
    eprintln!(
        "MCSM headless — socket {}",
        manager.paths().socket.display()
    );
    // Garder l'écouteur vivant pendant toute la durée du processus.
    let _listener = if manager.global().remote.enabled {
        let listener = remote::serve(&manager)?;
        eprintln!(
            "{}",
            trf!(
                "Accès distant sur {} — empreinte {}",
                "Remote access on {} — fingerprint {}",
                listener.addr,
                listener.fingerprint
            )
        );
        Some(listener)
    } else {
        None
    };
    eprintln!("{}", tr!("Ctrl+C pour quitter", "Ctrl+C to quit"));
    loop {
        std::thread::park();
    }
}

/// Langue enregistrée, sinon celle du système (premier lancement, ou configuration illisible :
/// l'erreur est signalée plus tard par le gestionnaire).
fn apply_language(paths: Option<&Paths>) {
    let saved = paths
        .and_then(|p| mcsm_core::registry::GlobalConfig::load(p).ok())
        .and_then(|g| g.language);
    i18n::set(saved.unwrap_or_else(Lang::from_env));
}

/// `mcsm register-claude` : ajoute MCSM aux serveurs MCP de Claude Code.
fn register_claude(remote: Option<&str>, safe: bool) -> anyhow::Result<()> {
    let binary = claude::find_binary().ok_or_else(|| {
        anyhow::anyhow!(tr!(
            "`claude` introuvable dans le PATH",
            "`claude` not found in PATH"
        ))
    })?;
    let exe = std::env::current_exe().context(tr!("chemin de mcsm", "mcsm path"))?;
    println!(
        "{}",
        claude::register_mcp(&binary, &exe, remote, safe).context(tr!(
            "enregistrement dans Claude Code",
            "registration in Claude Code"
        ))?
    );
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let discovered = Paths::discover();
    apply_language(discovered.as_ref().ok());
    let matches = cli().get_matches();
    let paths = discovered.context(tr!("dossiers de MCSM", "MCSM folders"))?;
    let remote_name = matches.get_one::<String>("remote").cloned();
    let target = || cli::Target::new(&paths, remote_name.as_deref());
    match matches.subcommand() {
        None | Some(("gui", _)) => ui::run(paths),
        Some(("headless", _)) => headless(paths),
        Some(("mcp", m)) => mcp::run(
            remote_name.as_deref(),
            mcp::Locks {
                redact: m.get_flag("redact"),
                config: m.get_flag("lock-config"),
                console: m.get_flag("lock-console"),
                files: m.get_flag("lock-files"),
            },
        ),
        Some(("register-claude", m)) => register_claude(remote_name.as_deref(), m.get_flag("safe")),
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
        Some(("backup", m)) => backup(&target()?, m),
        Some(("schedule", m)) => schedule(&target()?, m),
        Some(("call", m)) => cli::raw(&target()?, &arg(m, "json")),
        Some(("duplicate", m)) => cli::duplicate(
            &target()?,
            &arg(m, "server"),
            &arg(m, "name"),
            m.get_flag("fresh-world"),
        ),
        Some(("crash", m)) => cli::crash(&target()?, &arg(m, "server"), m.get_flag("report")),
        Some(("world", m)) => cli::world::run(&target()?, m),
        Some(("log", m)) => cli::action_log(
            &target()?,
            m.get_one::<String>("server").cloned(),
            m.get_one::<String>("since").map(String::as_str),
            m.get_one::<String>("origin").cloned(),
            m.get_one::<usize>("limit").copied().unwrap_or(50),
        ),
        Some(("remote", m)) => remote(&paths, m),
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
        Some((other, _)) => Err(anyhow::anyhow!(trf!(
            "sous-commande inconnue : {other}",
            "unknown subcommand: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_access_code_needs_an_explicit_role() {
        let parse = |args: &[&str]| cli().try_get_matches_from(args);
        assert!(parse(&["mcsm", "host", "code", "--label", "PC"]).is_err());
        assert!(parse(&["mcsm", "host", "code", "--label", "PC", "--role", "viewer"]).is_ok());
    }
}
