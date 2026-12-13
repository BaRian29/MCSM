//! Onglet Mods d'un serveur Horizon : registre officiel au lieu de Modrinth.

use std::path::Path;

use sha2::Digest as _;

use crate::error::{Error, IoContext, Result};
use crate::horizon_mods::{self, Index};
use crate::mod_updates::{ContentUpdate, UpdateReport};
use crate::registry::Entry;
use crate::trf;

/// Mods installés : fichier (sans `.disabled`) et manifeste.
fn installed(dir: &Path) -> Result<Vec<(String, horizon_mods::Manifest, Vec<u8>)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).at(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let base = name.strip_suffix(".disabled").unwrap_or(&name).to_owned();
        if !horizon_mods::is_package(&base) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let bytes = std::fs::read(entry.path()).at(&entry.path())?;
        if let Ok(manifest) = horizon_mods::manifest(&bytes) {
            out.push((base, manifest, bytes));
        }
    }
    Ok(out)
}

/// Installe la dernière version d'un mod du registre, vérifiée, puis l'active.
///
/// # Errors
/// Mod déjà présent, inconnu, retiré, pour le client seul, ou fichier refusé.
pub(super) fn install(
    entry: &Entry,
    dir: &Path,
    project: &str,
    step: &dyn Fn(&str),
) -> Result<Vec<String>> {
    if let Some((file, _, _)) = installed(dir)?
        .into_iter()
        .find(|(_, m, _)| m.id == project)
    {
        return Err(Error::Invalid(trf!(
            "ce mod est déjà installé ({file}) : utilise les mises à jour",
            "this mod is already installed ({file}): use updates"
        )));
    }
    let index = horizon_mods::index()?;
    let fetched = horizon_mods::fetch(&index, project, step)?;
    let dest = dir.join(&fetched.file);
    // Jamais par-dessus un fichier apparu entre-temps.
    let mut out = crate::fsutil::create_fresh(&dest).at(&dest)?;
    std::io::Write::write_all(&mut out, &fetched.bytes).at(&dest)?;
    drop(out);
    horizon_mods::sync_list(&entry.dir)?;
    Ok(vec![fetched.file])
}

/// Mises à jour proposées par le registre pour les mods installés.
///
/// # Errors
/// Lecture du dossier ou index indisponible.
pub(super) fn report(dir: &Path, index: &Index) -> Result<UpdateReport> {
    let mut report = UpdateReport {
        checked_at: jiff::Timestamp::now().as_second(),
        ..UpdateReport::default()
    };
    for (file, manifest, bytes) in installed(dir)? {
        let Some((project, latest)) = index
            .project(&manifest.id)
            .and_then(|p| Some((p, p.latest()?)))
        else {
            report.unknown.push(file);
            continue;
        };
        if latest.version == manifest.version
            || index.revoked(&project.id, &latest.file.sha256).is_some()
        {
            continue;
        }
        report.updates.push(ContentUpdate {
            file,
            version: latest.version.clone(),
            version_id: latest.version.clone(),
            current_sha512: crate::http::to_hex(&sha2::Sha512::digest(&bytes)),
        });
    }
    Ok(report)
}

/// Désactive les mods actifs que le registre a retirés, comme le lanceur d'Horizon.
/// Renvoie un message par mod désactivé.
///
/// # Errors
/// Lecture du dossier ou renommage impossible.
pub(super) fn disable_revoked(dir: &Path, index: &Index) -> Result<Vec<String>> {
    let mut messages = Vec::new();
    for (file, manifest, bytes) in installed(dir)? {
        let on = dir.join(&file);
        if !on.is_file() {
            continue;
        }
        let sha = crate::http::to_hex(&sha2::Sha256::digest(&bytes));
        if let Some(reason) = index.revoked(&manifest.id, &sha) {
            let off = dir.join(format!("{file}.disabled"));
            if off.try_exists().at(&off)? {
                continue;
            }
            std::fs::rename(&on, &off).at(&on)?;
            messages.push(trf!(
                "⚠ {file} désactivé : retiré du registre Horizon ({reason})",
                "⚠ {file} disabled: taken down from the Horizon registry ({reason})"
            ));
        }
    }
    Ok(messages)
}

/// Télécharge la version proposée dans `dest` (fichier de travail) et renvoie l'empreinte
/// SHA-512 du nouveau fichier, comme pour Modrinth.
///
/// # Errors
/// Proposition périmée (le registre a changé) ou fichier refusé.
pub(super) fn download_update(
    dir: &Path,
    update: &ContentUpdate,
    dest: &Path,
    step: &dyn Fn(&str),
) -> Result<(String, Vec<String>)> {
    let current = installed(dir)?
        .into_iter()
        .find(|(file, _, _)| *file == update.file)
        .ok_or_else(crate::mod_updates::stale)?;
    let index: std::sync::Arc<Index> = horizon_mods::index()?;
    let project = index
        .project(&current.1.id)
        .ok_or_else(crate::mod_updates::stale)?;
    let latest = project.latest().ok_or_else(crate::mod_updates::stale)?;
    if latest.version != update.version_id {
        return Err(crate::mod_updates::stale());
    }
    step(&trf!(
        "Téléchargement de {} {}",
        "Downloading {} {}",
        project.name,
        latest.version
    ));
    let bytes = horizon_mods::fetch_version(&index, project, latest)?;
    std::fs::write(dest, &bytes).at(dest)?;
    Ok((
        crate::http::to_hex(&sha2::Sha512::digest(&bytes)),
        Vec::new(),
    ))
}

/// Refuse de réactiver un mod que le registre a retiré.
///
/// # Errors
/// Mod retiré (le motif du registre est donné).
pub(super) fn refuse_revoked(disabled: &Path) -> Result<()> {
    let Ok(bytes) = std::fs::read(disabled) else {
        return Ok(());
    };
    let Ok(manifest) = horizon_mods::manifest(&bytes) else {
        return Ok(());
    };
    // Sans réseau, le registre ne peut pas être consulté : l'activation reste possible.
    let Ok(index) = horizon_mods::index() else {
        return Ok(());
    };
    let sha = crate::http::to_hex(&sha2::Sha256::digest(&bytes));
    match index.revoked(&manifest.id, &sha) {
        Some(reason) => Err(Error::Invalid(trf!(
            "{} a été retiré du registre Horizon : {reason}",
            "{} was taken down from the Horizon registry: {reason}",
            manifest.id
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HMOD: &[u8] = include_bytes!("../../horizon_mods/flesh_to_leather-1.0.0.hmod");

    fn index(revoked: bool) -> Index {
        serde_json::from_value(serde_json::json!({
            "projects": [{"id": "flesh_to_leather", "kind": "mod", "name": "Flesh to Leather",
              "versions": [{"version": "1.0.0", "side": "both", "game": "26.3",
                "file": {"name": "f.hmod", "url": "https://github.com/horizon-rust/horizon-mods/releases/download/x/f.hmod",
                  "size": 812, "sha256": "2caac39306a051b53ae489137fa2a3a204fc8f156860fcbc4568275392a7e5c6"}}]}],
            "revoked": if revoked {
                serde_json::json!([{"id": "flesh_to_leather", "reason": "code malveillant"}])
            } else {
                serde_json::json!([])
            }
        }))
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_mod_the_registry_took_down_is_turned_off_when_the_server_starts() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let paths = crate::Paths::rooted(root.path());
        let server = paths.servers_dir.join("hz");
        std::fs::create_dir_all(server.join(horizon_mods::DIR)).unwrap();
        std::fs::write(server.join("eula.txt"), "eula=true\n").unwrap();
        std::fs::write(
            server
                .join(horizon_mods::DIR)
                .join("flesh_to_leather-1.0.0.hmod"),
            HMOD,
        )
        .unwrap();
        // `horizon-server` factice : il ne fait qu'attendre.
        let tag = "nightly-2026-12-06-11cd443";
        let program = crate::horizon::Toolkit::new(&paths.data_dir)
            .server_program(tag)
            .unwrap();
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = crate::horizon::initial_config("Hz", tag, 25987);
        crate::registry::save_config(&server, &config).unwrap();
        let manager = crate::Manager::load(paths).unwrap();
        horizon_mods::set_cached_index(index(true));
        let disabled = server
            .join(horizon_mods::DIR)
            .join("flesh_to_leather-1.0.0.hmod.disabled");
        // Pendant une opération sur les mods, le démarrage n'écrit pas dans leur dossier.
        let (id, _) = manager.entry("hz").unwrap();
        let busy =
            crate::manager::storage::ServerGuard::take(&manager.content_writes, &id).unwrap();
        manager.start("hz").unwrap();
        let touched = disabled.is_file();
        manager.kill("hz").unwrap();
        assert!(
            !touched,
            "dossier des mods modifié pendant une opération en cours"
        );
        drop(busy);
        while manager.state(&id).is_alive() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        manager.start("hz").unwrap();
        let started = disabled.is_file();
        manager.kill("hz").unwrap();
        assert!(started, "le mod retiré était encore actif au démarrage");
    }

    #[cfg(unix)]
    #[test]
    fn a_taken_down_mod_is_turned_off_at_start_even_before_the_mods_tab_was_opened() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let paths = crate::Paths::rooted(root.path());
        let server = paths.servers_dir.join("hz");
        std::fs::create_dir_all(server.join(horizon_mods::DIR)).unwrap();
        std::fs::write(server.join("eula.txt"), "eula=true\n").unwrap();
        std::fs::write(
            server
                .join(horizon_mods::DIR)
                .join("flesh_to_leather-1.0.0.hmod"),
            HMOD,
        )
        .unwrap();
        let tag = "nightly-2026-12-06-11cd443";
        let program = crate::horizon::Toolkit::new(&paths.data_dir)
            .server_program(tag)
            .unwrap();
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = crate::horizon::initial_config("Hz", tag, 25989);
        crate::registry::save_config(&server, &config).unwrap();
        // MCSM vient de démarrer : personne n'a encore lu le registre, qui répond ici.
        let manager = crate::Manager::load(paths).unwrap();
        horizon_mods::START_FETCH
            .with(|f| *f.borrow_mut() = Some(std::sync::Arc::new(index(true))));
        manager.start("hz").unwrap();
        horizon_mods::START_FETCH.with(|f| *f.borrow_mut() = None);
        let disabled = server
            .join(horizon_mods::DIR)
            .join("flesh_to_leather-1.0.0.hmod.disabled")
            .is_file();
        let console: String = manager
            .logs("hz", 0, 50)
            .unwrap()
            .into_iter()
            .map(|l| l.text + "\n")
            .collect();
        manager.kill("hz").unwrap();
        assert!(
            disabled,
            "mod retiré chargé : le registre n'a pas été lu au démarrage"
        );
        // Horizon refuse alors un monde qui contient ses blocs : la console dit quoi faire.
        assert!(
            console.contains("[missing_mods]") && console.contains("allow = true"),
            "aucune explication dans la console :\n{console}"
        );
    }

    #[test]
    fn starting_restores_the_settings_mcsm_manages_in_server_toml() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let paths = crate::Paths::rooted(root.path());
        let server = paths.servers_dir.join("hz");
        std::fs::create_dir_all(&server).unwrap();
        std::fs::write(server.join("eula.txt"), "eula=true\n").unwrap();
        // Modifié à la main ou par les outils de fichiers : programme lancé et accès ouverts.
        std::fs::write(
            server.join(crate::horizon::SETTINGS_FILE),
            "[server]\nport = 25988\n\n[engine]\npath = \"/usr/bin/false\"\nrestart_on_crash = true\n\n\
             [backups]\nevery = \"5m\"\n\n[panel]\nbind = \"0.0.0.0:8098\"\n\n\
             [api]\nbind = \"0.0.0.0:8099\"\ntoken = \"piege\"\n",
        )
        .unwrap();
        let tag = "nightly-2026-12-06-11cd443";
        let program = crate::horizon::Toolkit::new(&paths.data_dir)
            .server_program(tag)
            .unwrap();
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = crate::horizon::initial_config("Hz", tag, 25988);
        crate::registry::save_config(&server, &config).unwrap();
        let manager = crate::Manager::load(paths).unwrap();
        manager.start("hz").unwrap();
        let text = std::fs::read_to_string(server.join(crate::horizon::SETTINGS_FILE)).unwrap();
        manager.kill("hz").unwrap();
        for forced in [
            "path = \"\"",
            "restart_on_crash = false",
            "every = \"0\"",
            "token = \"\"",
        ] {
            assert!(
                text.contains(forced),
                "{forced} absent au démarrage :\n{text}"
            );
        }
        for tampered in ["/usr/bin/false", "0.0.0.0", "piege", "5m"] {
            assert!(
                !text.contains(tampered),
                "{tampered} resté au démarrage :\n{text}"
            );
        }
        assert!(
            text.contains("port = 25988"),
            "réglage du joueur perdu :\n{text}"
        );
    }

    #[test]
    fn checking_updates_never_writes_while_a_mod_operation_holds_the_folder() {
        let (_root, manager, server) = crate::manager::tests::test_server();
        let (id, mut entry) = manager.entry("test").unwrap();
        entry.config.flavor = crate::model::Flavor::Horizon {
            tag: "nightly-x".into(),
            previous: None,
        };
        crate::registry::save_config(&server, &entry.config).unwrap();
        manager.rescan();
        let dir = server.join(horizon_mods::DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("flesh_to_leather-1.0.0.hmod"), HMOD).unwrap();
        horizon_mods::set_cached_index(index(true));
        // Une installation ou une mise à jour tient le dossier des mods.
        let busy =
            crate::manager::storage::ServerGuard::take(&manager.content_writes, &id).unwrap();
        // N'importe quel code (Lecture compris) peut chercher les mises à jour.
        manager.content_updates("test", false).unwrap();
        assert!(
            dir.join("flesh_to_leather-1.0.0.hmod").is_file(),
            "fichier renommé pendant une opération en cours"
        );
        drop(busy);
        manager.content_updates("test", false).unwrap();
        assert!(dir.join("flesh_to_leather-1.0.0.hmod.disabled").is_file());
    }

    #[test]
    fn a_mod_the_registry_took_down_is_turned_off_on_the_next_check() {
        let server = tempfile::tempdir().unwrap();
        let dir = server.path().join(horizon_mods::DIR);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("flesh_to_leather-1.0.0.hmod"), HMOD).unwrap();
        // Rien de retiré : rien ne change.
        assert_eq!(
            disable_revoked(&dir, &index(false)).unwrap(),
            Vec::<String>::new()
        );
        assert!(dir.join("flesh_to_leather-1.0.0.hmod").is_file());
        // Retiré par le registre : désactivé, comme le fait le lanceur d'Horizon.
        assert_eq!(disable_revoked(&dir, &index(true)).unwrap().len(), 1);
        let report = report(&dir, &index(true)).unwrap();
        assert!(!dir.join("flesh_to_leather-1.0.0.hmod").exists());
        assert!(dir.join("flesh_to_leather-1.0.0.hmod.disabled").is_file());
        assert_eq!(report.updates, []);
    }
}
