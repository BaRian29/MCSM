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
pub(super) fn updates(dir: &Path) -> Result<UpdateReport> {
    let index = horizon_mods::index()?;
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
