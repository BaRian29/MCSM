//! Mises à jour et retour à la version précédente des mods et plugins Modrinth.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead as _, BufReader, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha512};

use crate::error::{Error, IoContext, Result};
use crate::http;
use crate::modrinth::{API, Version, VersionFile};
use crate::{tr, trf};

/// Proposition de mise à jour. L'hôte résout lui-même l'URL de téléchargement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentUpdate {
    /// Nom local, sans le suffixe `.disabled`.
    pub file: String,
    /// Numéro de version publié par l'auteur.
    pub version: String,
    pub version_id: String,
    /// Empreinte du fichier au moment de la recherche.
    pub current_sha512: String,
}

/// Résultat d'une recherche : mises à jour proposées et fichiers inconnus de Modrinth.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReport {
    pub updates: Vec<ContentUpdate>,
    /// Mods ou plugins que Modrinth ne connaît pas (installés à la main, autre site…) :
    /// MCSM ne peut pas les mettre à jour.
    #[serde(default)]
    pub unknown: Vec<String>,
    /// Instant de la recherche (secondes Unix) : un résultat récent peut venir du cache.
    #[serde(default)]
    pub checked_at: i64,
}

#[derive(Serialize)]
struct KnownQuery<'a> {
    hashes: Vec<&'a str>,
    algorithm: &'static str,
}

#[derive(Serialize)]
struct Query<'a> {
    hashes: Vec<&'a str>,
    algorithm: &'static str,
    loaders: &'a [&'a str],
    game_versions: [&'a str; 1],
    version_types: [&'static str; 1],
}

/// Le nom sur le disque ne suffit pas pour identifier un projet ou sa version.
struct Installed {
    enabled: bool,
    sha512: String,
}

fn fingerprint(path: &Path) -> Result<String> {
    copy_and_hash(path, &mut std::io::sink())
}

pub(crate) fn copy_and_hash(path: &Path, out: &mut impl Write) -> Result<String> {
    let meta = path.symlink_metadata().at(path)?;
    if !meta.is_file() || meta.len() > http::MAX_DOWNLOAD {
        return Err(Error::UnsafePath(path.display().to_string()));
    }
    let mut reader = BufReader::with_capacity(64 * 1024, fs::File::open(path).at(path)?);
    let mut hash = Sha512::new();
    loop {
        let chunk = reader.fill_buf().at(path)?;
        if chunk.is_empty() {
            return Ok(http::to_hex(&hash.finalize()));
        }
        hash.update(chunk);
        out.write_all(chunk).at(path)?;
        let n = chunk.len();
        reader.consume(n);
    }
}

fn inventory(directory: &Path, size: Option<u64>) -> Result<BTreeMap<String, Installed>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(directory).at(directory)? {
        let item = entry.at(directory)?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        let base = name.strip_suffix(".disabled").unwrap_or(&name);
        if base.starts_with('.')
            || base.contains('\\')
            || !is_jar(base)
            || !item.file_type().at(&item.path())?.is_file()
        {
            continue;
        }
        // Pendant une installation, ne lire que les fichiers de la taille annoncée.
        if let Some(size) = size
            && item.metadata().at(&item.path())?.len() != size
        {
            continue;
        }
        let installed = Installed {
            enabled: base == name,
            sha512: fingerprint(&item.path())?,
        };
        if files.insert(base.to_owned(), installed).is_some() {
            return Err(Error::Invalid(trf!(
                "« {base} » existe à la fois en version active et désactivée",
                "“{base}” exists both enabled and disabled"
            )));
        }
    }
    Ok(files)
}

/// Fichier présent d'un projet Modrinth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Present {
    pub name: String,
    pub enabled: bool,
}

/// Projets Modrinth déjà dans le dossier, reconnus à l'empreinte de leurs fichiers quels que
/// soient leur version et leur nom. Un dossier que MCSM ne sait pas inventorier (un mod à la
/// fois actif et désactivé…) ne bloque pas l'installation d'un autre mod : rien n'est reconnu.
pub(crate) fn installed_projects(
    dir: &Path,
    lookup: impl FnOnce(&serde_json::Value) -> Result<HashMap<String, Version>>,
) -> Result<BTreeMap<String, Present>> {
    let files = inventory(dir, None).unwrap_or_default();
    if files.is_empty() {
        return Ok(BTreeMap::new());
    }
    let hashes: Vec<&str> = files.values().map(|f| f.sha512.as_str()).collect();
    let versions = lookup(&serde_json::json!({"algorithm": "sha512", "hashes": hashes}))?;
    let mut projects = BTreeMap::new();
    for (name, file) in files {
        if let Some(version) = versions.get(&file.sha512) {
            let enabled = file.enabled;
            // Une ancienne version désactivée à côté de la version active : le mod est actif.
            projects
                .entry(version.project_id.clone())
                .and_modify(|known: &mut Present| {
                    if enabled && !known.enabled {
                        name.clone_into(&mut known.name);
                        known.enabled = true;
                    }
                })
                .or_insert_with(|| Present {
                    name: name.clone(),
                    enabled,
                });
        }
    }
    Ok(projects)
}

pub(crate) fn installed_on_modrinth(dir: &Path) -> Result<BTreeMap<String, Present>> {
    installed_projects(dir, |query| {
        http::post_json(&format!("{API}/version_files"), query)
    })
}

// La mise à jour conserve le nom local. Une dépendance demandée sous son nom
// publié peut donc déjà être présente, voire avoir été désactivée.
pub(crate) fn already_installed(dir: &Path, file: &VersionFile) -> Result<bool> {
    let dest = dir.join(&file.filename);
    let mut disabled = dir
        .join(format!("{}.disabled", file.filename))
        .exists()
        .then_some(file.filename.as_str());
    let candidates;
    if let Some(sha512) = &file.hashes.sha512 {
        candidates = inventory(dir, file.size)?;
        for (name, installed) in &candidates {
            if installed.sha512.eq_ignore_ascii_case(sha512) {
                if installed.enabled {
                    return Ok(true);
                }
                disabled = Some(name);
            }
        }
    } else if dest.is_file() && !dest.is_symlink() {
        return Ok(true);
    }
    if let Some(name) = disabled {
        return Err(Error::Invalid(trf!(
            "Active d'abord « {name} »",
            "Enable “{name}” first"
        )));
    }
    if dest.exists() || dest.is_symlink() {
        return Err(Error::Invalid(trf!(
            "Un fichier différent porte déjà le nom « {} »",
            "A different file already exists under the name “{}”",
            file.filename
        )));
    }
    Ok(false)
}

fn is_jar(file: &str) -> bool {
    Path::new(file)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
}

/// L'API peut retourner la version déjà installée, y compris via un fichier secondaire.
fn candidate<'a>(
    version: &'a Version,
    current: &str,
    loaders: &[&str],
    game: &str,
) -> Option<&'a VersionFile> {
    let file = version.primary_file()?;
    let hash = file.hashes.sha512.as_deref()?;
    (version.version_type == "release"
        && !matches!(
            version.environment.as_deref(),
            Some("client_only" | "singleplayer_only")
        )
        && version.game_versions.iter().any(|v| v == game)
        && version
            .loaders
            .iter()
            .any(|v| loaders.contains(&v.as_str()))
        && is_jar(&file.filename)
        && hash.len() == 128
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && file.url.starts_with("https://cdn.modrinth.com/")
        && !version.files.iter().any(|f| {
            f.hashes
                .sha512
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(current))
        }))
    .then_some(file)
}

fn discover(
    directory: &Path,
    loaders: &[&str],
    game: &str,
    lookup: impl FnOnce(Query<'_>) -> Result<HashMap<String, Version>>,
) -> Result<Vec<ContentUpdate>> {
    if loaders.is_empty() || game.is_empty() || game == "?" {
        return Err(Error::Invalid(
            tr!(
                "Version de Minecraft ou chargeur inconnu",
                "Unknown Minecraft version or loader"
            )
            .into(),
        ));
    }
    let files = inventory(directory, None)?;
    discover_in(files, loaders, game, lookup)
}

fn discover_in(
    files: BTreeMap<String, Installed>,
    loaders: &[&str],
    game: &str,
    lookup: impl FnOnce(Query<'_>) -> Result<HashMap<String, Version>>,
) -> Result<Vec<ContentUpdate>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let mut hashes: Vec<_> = files.values().map(|m| m.sha512.as_str()).collect();
    hashes.sort_unstable();
    hashes.dedup();
    let versions = lookup(Query {
        hashes,
        algorithm: "sha512",
        loaders,
        game_versions: [game],
        version_types: ["release"],
    })?;
    Ok(files
        .into_iter()
        .filter_map(|(file, installed)| {
            let version = versions.get(&installed.sha512)?;
            candidate(version, &installed.sha512, loaders, game)?;
            Some(ContentUpdate {
                file,
                version: version.version_number.clone(),
                version_id: version.id.clone(),
                current_sha512: installed.sha512,
            })
        })
        .collect())
}

/// Mises à jour et fichiers inconnus, en deux requêtes groupées et un seul calcul d'empreintes.
fn report(
    directory: &Path,
    loaders: &[&str],
    game: &str,
    lookup: impl FnOnce(Query<'_>) -> Result<HashMap<String, Version>>,
    known: impl FnOnce(KnownQuery<'_>) -> Result<HashMap<String, serde_json::Value>>,
) -> Result<UpdateReport> {
    if loaders.is_empty() || game.is_empty() || game == "?" {
        return discover(directory, loaders, game, lookup).map(|updates| UpdateReport {
            updates,
            ..UpdateReport::default()
        });
    }
    let files = inventory(directory, None)?;
    let unknown = if files.is_empty() {
        Vec::new()
    } else {
        let mut hashes: Vec<_> = files.values().map(|m| m.sha512.as_str()).collect();
        hashes.sort_unstable();
        hashes.dedup();
        let known = known(KnownQuery {
            hashes,
            algorithm: "sha512",
        })?;
        files
            .iter()
            .filter(|(_, installed)| !known.contains_key(&installed.sha512))
            .map(|(name, _)| name.clone())
            .collect()
    };
    Ok(UpdateReport {
        updates: discover_in(files, loaders, game, lookup)?,
        unknown,
        checked_at: jiff::Timestamp::now().as_second(),
    })
}

pub(crate) fn check(directory: &Path, loaders: &[&str], game: &str) -> Result<UpdateReport> {
    report(
        directory,
        loaders,
        game,
        |query| http::post_json(&format!("{API}/version_files/update"), query),
        |query| http::post_json(&format!("{API}/version_files"), query),
    )
}

/// Empreinte bon marché du contenu d'un dossier (noms, tailles, dates) : un mod ajouté,
/// retiré ou remplacé, même à la main, rend le cache des mises à jour caduc.
pub(crate) fn listing_key(directory: &Path) -> Result<String> {
    let mut items = Vec::new();
    for entry in fs::read_dir(directory).at(directory)? {
        let entry = entry.at(directory)?;
        let meta = entry.metadata().at(&entry.path())?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        items.push(format!(
            "{}\0{}\0{modified}",
            entry.file_name().to_string_lossy(),
            meta.len()
        ));
    }
    items.sort_unstable();
    Ok(http::to_hex(&sha2::Sha256::digest(
        items.join("\n").as_bytes(),
    )))
}

fn verified_file<'a>(
    update: &ContentUpdate,
    current: &Version,
    next: &'a Version,
    loaders: &[&str],
    game: &str,
) -> Result<&'a VersionFile> {
    // Les numéros de version sont libres sur Modrinth (pas nécessairement SemVer).
    let published = |v: &Version| {
        v.date_published
            .parse::<jiff::Timestamp>()
            .map_err(|_| stale())
    };
    let matches_selection = update.version_id == next.id && update.version == next.version_number;
    if !matches_selection
        || current.project_id != next.project_id
        || current.id == next.id
        || published(current)? >= published(next)?
    {
        return Err(stale());
    }
    candidate(next, &update.current_sha512, loaders, game).ok_or_else(stale)
}

fn targets(dep: &crate::modrinth::Dependency, version: &Version) -> bool {
    (dep.project_id.is_some() || dep.version_id.is_some())
        && dep
            .project_id
            .as_ref()
            .is_none_or(|id| id == &version.project_id)
        && dep.version_id.as_ref().is_none_or(|id| id == &version.id)
}

/// Vérifie les dépendances de la nouvelle version. Renvoie les projets obligatoires absents,
/// à installer avec la mise à jour. Un projet déjà présent dans une autre version que celle
/// exigée, ou une dépendance sans projet identifié, reste un refus : MCSM ne remplace pas
/// un autre mod de lui-même.
fn check_dependencies(
    current: &Version,
    next: &Version,
    installed: &HashMap<String, Version>,
) -> Result<Vec<String>> {
    let mut missing = Vec::new();
    for dep in &next.dependencies {
        let Some(id) = dep.version_id.as_ref().or(dep.project_id.as_ref()) else {
            // Une simple indication de nom de fichier n'identifie aucun projet.
            continue;
        };
        let matches = installed.values().any(|v| targets(dep, v));
        if matches && dep.dependency_type == "incompatible" {
            return Err(Error::Invalid(trf!(
                "Mise à jour incompatible avec « {id} »",
                "Update conflicts with “{id}”"
            )));
        }
        if !matches && dep.dependency_type == "required" {
            let absent = dep
                .project_id
                .as_ref()
                .filter(|project| !installed.values().any(|v| &v.project_id == *project));
            let Some(project) = absent else {
                return Err(Error::Invalid(trf!(
                    "Mets d'abord à jour la dépendance Modrinth « {id} » vers la version demandée",
                    "First update the Modrinth dependency “{id}” to the required version"
                )));
            };
            if !missing.contains(project) {
                missing.push(project.clone());
            }
        }
    }
    // Même si la nouvelle version n'a aucune dépendance, un autre mod peut
    // exiger précisément la version courante ou interdire la nouvelle.
    for consumer in installed.values() {
        if consumer
            .dependencies
            .iter()
            .any(|dep| match dep.dependency_type.as_str() {
                "required" => targets(dep, current) && !targets(dep, next),
                "incompatible" => targets(dep, next),
                _ => false,
            })
        {
            return Err(Error::Invalid(trf!(
                "Mise à jour incompatible avec « {} »",
                "Update conflicts with “{}”",
                consumer.name
            )));
        }
    }
    Ok(missing)
}

fn lookup_hashes(directory: &Path, update: &ContentUpdate) -> Result<Vec<String>> {
    let files = inventory(directory, None)?;
    let selected = files.get(&update.file).ok_or_else(stale)?;
    if selected.sha512 != update.current_sha512 {
        return Err(stale());
    }
    Ok(files
        .into_iter()
        .filter(|(name, m)| m.enabled || name == &update.file)
        .map(|(_, m)| m.sha512)
        .collect())
}

pub(crate) fn download(
    directory: &Path,
    update: &ContentUpdate,
    loaders: &[&str],
    game: &str,
    dest: &Path,
    step: &dyn Fn(&str),
) -> Result<(String, Vec<String>)> {
    // L'appelant distant propose un identifiant. Seul l'hôte choisit l'URL et l'empreinte.
    if update.version_id.is_empty()
        || update.version_id.len() > 64
        || !update.version_id.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(stale());
    }
    step(tr!(
        "Vérification des versions installées",
        "Checking installed versions"
    ));
    let next: Version = http::get_json(&format!("{API}/version/{}", update.version_id))?;
    let hashes = lookup_hashes(directory, update)?;
    let mut installed: HashMap<String, Version> = http::post_json(
        &format!("{API}/version_files"),
        serde_json::json!({"algorithm": "sha512", "hashes": hashes}),
    )?;
    let current = installed.remove(&update.current_sha512).ok_or_else(stale)?;
    let file = verified_file(update, &current, &next, loaders, game)?;
    let missing = check_dependencies(&current, &next, &installed)?;
    let expected = file.hashes.sha512.as_ref().ok_or_else(stale)?;
    step(&trf!(
        "Téléchargement de {}",
        "Downloading {}",
        file.filename
    ));
    http::download(&file.url, dest, Some(&file.hashes.best()), &|_, _| {})?;
    // Dépendances ajoutées en dernier : toutes vérifiées avant d'être publiées, et retirées
    // par l'appelant si le remplacement du mod échoue ensuite.
    let added = if missing.is_empty() {
        Vec::new()
    } else {
        crate::modrinth::install_dependencies(
            directory,
            &next.project_id,
            &missing,
            loaders,
            game,
            step,
        )?
    };
    Ok((expected.to_ascii_lowercase(), added))
}

pub(crate) fn stale() -> Error {
    Error::Invalid(
        tr!(
            "Mise à jour incompatible ou périmée. Relance la recherche.",
            "Incompatible or outdated update. Check for updates again."
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn digest(bytes: &[u8]) -> String {
        crate::http::to_hex(&Sha512::digest(bytes))
    }

    fn version(body: &[u8]) -> Version {
        serde_json::from_value(json!({
            "id": "next", "project_id": "project", "name": "new mod",
            "version_number": "2.0", "version_type": "release",
            "game_versions": ["1.21"], "loaders": ["fabric"],
            "date_published": "2026-01-01T10:00:00Z",
            "files": [{
                "filename": "new.jar", "url": "https://cdn.modrinth.com/data/new.jar",
                "hashes": { "sha512": digest(body), "sha1": "unused" }
            }]
        }))
        .unwrap()
    }

    #[test]
    fn report_lists_unknown_files_and_listing_key_tracks_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("connu.jar"), b"old").unwrap();
        std::fs::write(root.join("maison.jar"), b"fait main").unwrap();
        std::fs::write(root.join("notes.txt"), b"pas un mod").unwrap();
        let known_hash = digest(b"old");
        let report = report(
            root,
            &["fabric"],
            "1.21",
            |_| Ok(HashMap::new()),
            |query| {
                assert_eq!(query.hashes.len(), 2);
                Ok(HashMap::from([(known_hash.clone(), json!({}))]))
            },
        )
        .unwrap();
        assert_eq!(report.unknown, ["maison.jar"]);
        assert!(report.updates.is_empty() && report.checked_at > 0);

        let before = listing_key(root).unwrap();
        assert_eq!(listing_key(root).unwrap(), before);
        std::fs::write(root.join("ajout.jar"), b"x").unwrap();
        assert_ne!(listing_key(root).unwrap(), before);
    }

    #[test]
    fn one_query_covers_enabled_and_disabled_jars_and_skips_unknown_or_current_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (file, contents) in [
            ("first.jar", "old"),
            ("second.jar.disabled", "recent"),
            ("duplicate.jar", "recent"),
            ("private.jar", "unknown"),
            ("notes.txt", "secret"),
            ("pack.zip", "zip"),
        ] {
            std::fs::write(root.join(file), contents).unwrap();
        }
        std::os::unix::fs::symlink(root.join("notes.txt"), root.join("linked.jar")).unwrap();
        let updates = discover(root, &["fabric"], "1.21", |query| {
            let mut hashes = vec![digest(b"old"), digest(b"recent"), digest(b"unknown")];
            hashes.sort();
            assert_eq!(
                serde_json::to_value(query).unwrap(),
                json!({
                    "hashes": hashes, "algorithm": "sha512", "loaders": ["fabric"],
                    "game_versions": ["1.21"], "version_types": ["release"],
                })
            );
            Ok(HashMap::from([
                (digest(b"old"), version(b"old")),
                (digest(b"recent"), version(b"latest")),
            ]))
        })
        .unwrap();
        let files: Vec<_> = updates.iter().map(|u| u.file.as_str()).collect();
        assert_eq!(files, ["duplicate.jar", "second.jar"]);
        assert_eq!(updates[0].version, "2.0");
        assert_eq!(updates[0].current_sha512, digest(b"recent"));
    }

    #[test]
    fn remote_selection_cannot_switch_projects_or_downgrade() {
        let update = ContentUpdate {
            file: "mod.jar".into(),
            current_sha512: digest(b"old"),
            version: "2.0".into(),
            version_id: "next".into(),
        };
        let mut current = version(b"old");
        current.id = "installed".into();
        current.date_published = "2024-12-31T23:59:59Z".into();
        let mut next = version(b"new");
        let accepts =
            |v: &Version| verified_file(&update, &current, v, &["fabric"], "1.21").is_ok();
        assert!(accepts(&next));
        next.project_id = "another".into();
        assert!(!accepts(&next));
        next = version(b"new");
        next.date_published = "2025-01-01T00:00:00+02:00".into();
        assert!(!accepts(&next));
        next = version(b"new");
        next.loaders = vec!["forge".into()];
        assert!(!accepts(&next));
        next = version(b"new");
        next.game_versions = vec!["1.20".into()];
        assert!(!accepts(&next));
        next = version(b"new");
        next.files[0].url = "https://example.org/mod.jar".into();
        assert!(!accepts(&next));
        next = version(b"new");
        next.files.push(version(b"old").files.remove(0));
        assert!(!accepts(&next));
        next = version(b"new");
        next.environment = Some("client_only".into());
        assert!(!accepts(&next));
    }

    #[test]
    fn reverse_dependencies_protect_pins_and_reject_new_conflicts() {
        let mut current = version(b"old");
        current.id = "installed".into();
        let next = version(b"new");
        let root = tempfile::tempdir().unwrap();
        for (name, data) in [
            ("mod.jar", "old"),
            ("consumer.jar", "consumer"),
            ("inactive.jar.disabled", "inactive"),
        ] {
            std::fs::write(root.path().join(name), data).unwrap();
        }
        let update = ContentUpdate {
            file: "mod.jar".into(),
            current_sha512: digest(b"old"),
            version: next.version_number.clone(),
            version_id: next.id.clone(),
        };
        let hashes = lookup_hashes(root.path(), &update).unwrap();
        assert_eq!(hashes, [digest(b"consumer"), digest(b"old")]);
        let mut consumer = version(b"consumer");
        consumer.project_id = "consumer".into();
        consumer.id = "consumer-v1".into();
        consumer.dependencies.push(crate::modrinth::Dependency {
            project_id: Some(current.project_id.clone()),
            version_id: Some(current.id.clone()),
            dependency_type: "required".into(),
        });
        let mut known = HashMap::from([(digest(b"consumer"), consumer)]);
        assert!(check_dependencies(&current, &next, &known).is_err());
        known.values_mut().next().unwrap().dependencies[0].version_id = None;
        assert!(check_dependencies(&current, &next, &known).is_ok());
        let dep = &mut known.values_mut().next().unwrap().dependencies[0];
        dep.dependency_type = "incompatible".into();
        dep.version_id = Some(next.id.clone());
        dep.project_id = None;
        assert!(check_dependencies(&current, &next, &known).is_err());
    }

    #[test]
    fn a_missing_required_dependency_is_installed_but_another_version_is_never_replaced() {
        let current = version(b"old");
        let mut next = version(b"new");
        next.dependencies.push(crate::modrinth::Dependency {
            project_id: Some("library".into()),
            version_id: Some("pin".into()),
            dependency_type: "required".into(),
        });
        let mut known = HashMap::new();
        // Absente : à installer avec la mise à jour.
        assert_eq!(
            check_dependencies(&current, &next, &known).unwrap(),
            ["library"]
        );
        // Présente dans une autre version que celle exigée : jamais remplacée d'office.
        let mut library = version(b"lib");
        library.project_id = "library".into();
        known.insert(digest(b"lib"), library.clone());
        assert!(check_dependencies(&current, &next, &known).is_err());
        library.id = "pin".into();
        known.insert(digest(b"lib"), library);
        assert_eq!(
            check_dependencies(&current, &next, &known).unwrap(),
            Vec::<String>::new()
        );
        // Sans projet identifié : rien à installer de façon sûre.
        next.dependencies[0].project_id = None;
        assert!(check_dependencies(&current, &next, &HashMap::new()).is_err());
        next.dependencies[0].project_id = Some("library".into());
        next.dependencies[0].dependency_type = "optional".into();
        assert!(check_dependencies(&current, &next, &HashMap::new()).is_ok());
        next.dependencies[0].dependency_type = "incompatible".into();
        assert!(check_dependencies(&current, &next, &known).is_err());
        next.dependencies[0].version_id = Some("old".into());
        assert!(check_dependencies(&current, &next, &known).is_ok());
    }

    /// Une version désactivée à côté de la version active faisait croire le mod désactivé.
    #[test]
    fn an_enabled_version_wins_over_a_disabled_one() {
        use sha2::{Digest as _, Sha512};
        for (active, disabled) in [("lib-1", "lib-2"), ("lib-2", "lib-1")] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join(format!("{active}.jar")), active).unwrap();
            let off = root.path().join(format!("{disabled}.jar.disabled"));
            std::fs::write(off, disabled).unwrap();
            let present = installed_projects(root.path(), |_| {
                Ok([active, disabled]
                    .map(|name| {
                        let version = serde_json::from_value(serde_json::json!({
                            "id": name, "project_id": "lib", "name": "Lib",
                            "version_number": name, "dependencies": [], "files": []
                        }))
                        .unwrap();
                        (http::to_hex(&Sha512::digest(name)), version)
                    })
                    .into())
            })
            .unwrap();
            let lib = &present["lib"];
            assert!(lib.enabled, "{active} actif");
            assert!(lib.name.starts_with(active), "{}", lib.name);
        }
    }
}
