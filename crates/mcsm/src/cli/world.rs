//! `mcsm world …` : mondes d'un serveur Minecraft Java.

use std::path::{Path, PathBuf};

use clap::{Arg, ArgAction, ArgMatches, Command};
use mcsm_core::control::Request;
use mcsm_core::manager::{LevelType, WorldInfo};
use mcsm_core::{tr, trf};

use super::{Target, terminal_safe};

/// Définition de la sous-commande.
pub fn command(server: &impl Fn() -> Arg) -> Command {
    let name = || {
        Arg::new("name")
            .required(true)
            .help(tr!("Nom du monde", "World name"))
    };
    Command::new("world")
        .about(tr!("Mondes d'un serveur", "Server worlds"))
        .subcommand_required(true)
        .subcommand(
            Command::new("list")
                .about(tr!("Liste les mondes", "List worlds"))
                .arg(server()),
        )
        .subcommand(
            Command::new("new")
                .about(tr!(
                    "Prépare un nouveau monde (serveur arrêté ; l'ancien est gardé)",
                    "Prepare a new world (server stopped; the old one is kept)"
                ))
                .arg(server())
                .arg(name())
                .arg(Arg::new("seed").long("seed").help(tr!("Graine", "Seed")))
                .arg(Arg::new("type").long("type").value_parser([
                    "normal",
                    "flat",
                    "amplified",
                    "large-biomes",
                ]))
                .arg(
                    Arg::new("no-structures")
                        .long("no-structures")
                        .action(ArgAction::SetTrue)
                        .help(tr!("Sans villages ni temples", "No villages or temples")),
                ),
        )
        .subcommand(
            Command::new("use")
                .about(tr!(
                    "Change de monde (serveur arrêté)",
                    "Switch world (server stopped)"
                ))
                .arg(server())
                .arg(name()),
        )
        .subcommand(
            Command::new("delete")
                .about(tr!(
                    "Supprime un monde inactif, après une sauvegarde",
                    "Delete an inactive world, after a backup"
                ))
                .arg(server())
                .arg(name()),
        )
        .subcommand(
            Command::new("import")
                .about(tr!(
                    "Importe un monde (zip ou dossier solo)",
                    "Import a world (zip or singleplayer folder)"
                ))
                .arg(server())
                .arg(Arg::new("source").required(true))
                .arg(
                    Arg::new("name")
                        .long("name")
                        .help(tr!("Nom du monde", "World name")),
                ),
        )
        .subcommand(
            Command::new("export")
                .about(tr!(
                    "Exporte un monde au format solo (zip)",
                    "Export a world in singleplayer format (zip)"
                ))
                .arg(server())
                .arg(name())
                .arg(
                    Arg::new("dest")
                        .required(true)
                        .help(tr!("Fichier zip à écrire", "Zip file to write")),
                ),
        )
}

fn arg(m: &ArgMatches, name: &str) -> String {
    m.get_one::<String>(name).cloned().unwrap_or_default()
}

/// Exécute la sous-commande.
///
/// # Errors
/// Celles de l'opération demandée.
pub fn run(target: &Target, m: &ArgMatches) -> anyhow::Result<()> {
    let call = |req: &Request| {
        target
            .call(req)
            .map_err(|e| mcsm_core::Error::Invalid(e.to_string()))
    };
    match m.subcommand() {
        Some(("list", w)) => list(target, &arg(w, "server")),
        Some(("new", w)) => {
            let level_type = w.get_one::<String>("type").map(|t| match t.as_str() {
                "flat" => LevelType::Flat,
                "amplified" => LevelType::Amplified,
                "large-biomes" => LevelType::LargeBiomes,
                _ => LevelType::Normal,
            });
            super::simple(
                target,
                &Request::CreateWorld {
                    server: arg(w, "server"),
                    name: arg(w, "name"),
                    seed: w.get_one::<String>("seed").cloned(),
                    level_type,
                    structures: Some(!w.get_flag("no-structures")),
                },
            )
        }
        Some(("use", w)) => super::simple(
            target,
            &Request::SwitchWorld {
                server: arg(w, "server"),
                name: arg(w, "name"),
            },
        ),
        Some(("delete", w)) => super::simple(
            target,
            &Request::DeleteWorld {
                server: arg(w, "server"),
                name: arg(w, "name"),
            },
        ),
        Some(("import", w)) => {
            let source = PathBuf::from(arg(w, "source"));
            let name = w.get_one::<String>("name").cloned();
            let info = import(target, &call, &arg(w, "server"), &source, name)?;
            println!(
                "{}",
                terminal_safe(&trf!(
                    "Monde importé : « {} » (choisis-le avec `mcsm world use`)",
                    "World imported: “{}” (pick it with `mcsm world use`)",
                    info.name
                ))
            );
            Ok(())
        }
        Some(("export", w)) => {
            let dest = PathBuf::from(arg(w, "dest"));
            mcsm_core::transfer::download_world(
                &call,
                &arg(w, "server"),
                &arg(w, "name"),
                &dest,
                &progress,
            )?;
            eprintln!();
            println!("{}", dest.display());
            Ok(())
        }
        _ => Ok(()),
    }
}

fn progress(done: u64, total: u64) {
    eprint!(
        "\r{} / {}",
        mcsm_core::http::human_bytes(done),
        mcsm_core::http::human_bytes(total)
    );
}

fn list(target: &Target, server: &str) -> anyhow::Result<()> {
    let worlds: Vec<WorldInfo> = serde_json::from_value(target.call(&Request::ListWorlds {
        server: server.to_owned(),
    })?)?;
    for w in worlds {
        println!(
            "{} {:<24} {:>10}  {}  {}",
            if w.active { "●" } else { " " },
            terminal_safe(&w.name),
            mcsm_core::http::human_bytes(w.size_bytes),
            w.version.as_deref().unwrap_or("?"),
            w.seed.map(|s| s.to_string()).unwrap_or_default()
        );
    }
    Ok(())
}

/// Ce PC : l'hôte lit le fichier ou le dossier lui-même. Hôte distant : envoi par morceaux
/// (un dossier est d'abord zippé).
fn import(
    target: &Target,
    call: mcsm_core::transfer::Call<'_>,
    server: &str,
    source: &Path,
    name: Option<String>,
) -> anyhow::Result<WorldInfo> {
    let value = if matches!(target, Target::Local(_)) {
        target.call(&Request::ImportWorldFile {
            server: server.to_owned(),
            path: std::path::absolute(source)?,
            name,
        })?
    } else {
        // Avant l'envoi, qui peut durer : l'hôte refuserait ce nom seulement à la fin.
        if let Some(name) = &name {
            mcsm_core::manager::checked_world_name(name)?;
        }
        let zipped;
        let file = if source.is_dir() {
            zipped = tempfile_zip(source)?;
            zipped.to_path_buf()
        } else {
            source.to_path_buf()
        };
        let upload = mcsm_core::transfer::upload_file(call, &file, &progress)?;
        eprintln!();
        target.call(&Request::ImportWorld {
            server: server.to_owned(),
            upload,
            name,
        })?
    };
    Ok(serde_json::from_value(value)?)
}

fn tempfile_zip(dir: &Path) -> anyhow::Result<tempfile::TempPath> {
    let tmp = tempfile::Builder::new()
        .suffix(".zip")
        .tempfile()?
        .into_temp_path();
    mcsm_core::transfer::zip_world_dir(dir, &tmp)?;
    Ok(tmp)
}
