//! Import de modpacks Modrinth (`.mrpack`) en serveur.

use crate::{tr, trf};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, IoContext, Result};
use crate::http;
use crate::install::{self, CreateSpec, FlavorRequest};
use crate::java::JavaInstall;
use crate::model::ServerConfig;
use crate::modrinth;
use crate::paths::Paths;

#[derive(Debug, Deserialize)]
struct Index {
    name: String,
    #[serde(rename = "versionId", default)]
    version_id: String,
    files: Vec<PackFile>,
    dependencies: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct PackFile {
    path: String,
    hashes: modrinth::Hashes,
    #[serde(default)]
    env: Option<Env>,
    downloads: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Env {
    server: String,
}

/// Options d'import d'un modpack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PackOptions {
    /// Acceptation de l'EULA Minecraft (<https://aka.ms/MinecraftEULA>).
    pub accept_eula: bool,
    /// Télécharger depuis Adoptium la version de Java requise si elle manque.
    pub install_java: bool,
}

/// Résumé d'un modpack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackInfo {
    pub name: String,
    pub version: String,
    pub mc_version: String,
    pub flavor: FlavorRequest,
    pub server_files: usize,
}

/// Joint un chemin relatif d'archive en refusant toute sortie du dossier.
///
/// # Errors
/// [`Error::UnsafePath`] pour les chemins absolus ou contenant `..`.
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if crate::fsutil::is_contained(rel_path) && !rel.is_empty() {
        Ok(root.join(rel_path))
    } else {
        Err(Error::UnsafePath(rel.to_owned()))
    }
}

fn open(path: &Path) -> Result<zip::ZipArchive<std::fs::File>> {
    let file = std::fs::File::open(path).at(path)?;
    Ok(zip::ZipArchive::new(file)?)
}

/// Taille maximale de `modrinth.index.json` décompressé : les vrais index font quelques
/// centaines de Kio, une archive piégée pourrait en annoncer des Gio.
const MAX_INDEX: u64 = 8 * 1024 * 1024;

fn read_index<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> Result<Index> {
    let mut text = String::new();
    archive
        .by_name("modrinth.index.json")?
        .take(MAX_INDEX.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|e| {
            Error::Invalid(trf!(
                "modrinth.index.json illisible : {e}",
                "unreadable modrinth.index.json: {e}"
            ))
        })?;
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > MAX_INDEX {
        return Err(Error::Invalid(trf!(
            "modrinth.index.json trop gros (plus de {} Mio)",
            "modrinth.index.json too large (more than {} MiB)",
            MAX_INDEX / 1024 / 1024
        )));
    }
    serde_json::from_str(&text).map_err(|source| Error::Json {
        context: "modrinth.index.json".into(),
        source,
    })
}

fn flavor_of(deps: &BTreeMap<String, String>) -> Result<FlavorRequest> {
    if deps.contains_key("quilt-loader") {
        return Err(Error::Invalid(
            tr!(
                "les modpacks Quilt ne sont pas encore supportés",
                "Quilt modpacks are not supported yet"
            )
            .into(),
        ));
    }
    let get = |key: &str| deps.get(key).cloned();
    Ok(get("fabric-loader")
        .map(|v| FlavorRequest::Fabric { loader: Some(v) })
        .or_else(|| get("neoforge").map(|v| FlavorRequest::NeoForge { version: Some(v) }))
        .or_else(|| get("forge").map(|v| FlavorRequest::Forge { version: Some(v) }))
        .unwrap_or(FlavorRequest::Vanilla))
}

fn wanted_on_server(file: &PackFile) -> bool {
    file.env
        .as_ref()
        .is_none_or(|env| env.server != "unsupported")
}

/// Lit les métadonnées d'un `.mrpack`.
///
/// # Errors
/// Archive invalide.
pub fn inspect(path: &Path) -> Result<PackInfo> {
    info_of(read_index(&mut open(path)?)?)
}

/// Comme [`inspect`], pour un `.mrpack` déjà en mémoire (reçu ou téléchargé par le téléphone).
///
/// # Errors
/// Archive invalide, index absent ou chargeur non pris en charge.
pub fn inspect_bytes(bytes: &[u8]) -> Result<PackInfo> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    info_of(read_index(&mut archive)?)
}

fn info_of(index: Index) -> Result<PackInfo> {
    Ok(PackInfo {
        mc_version: index
            .dependencies
            .get("minecraft")
            .cloned()
            .ok_or_else(|| {
                Error::Invalid(
                    tr!(
                        "modpack sans version de Minecraft",
                        "modpack without a Minecraft version"
                    )
                    .into(),
                )
            })?,
        flavor: flavor_of(&index.dependencies)?,
        server_files: index.files.iter().filter(|f| wanted_on_server(f)).count(),
        name: index.name,
        version: index.version_id,
    })
}

/// Crée un serveur à partir d'un `.mrpack`.
///
/// # Errors
/// Archive invalide, erreur réseau, checksum ou installation du chargeur.
pub fn import(
    paths: &Paths,
    javas: &[JavaInstall],
    pack: &Path,
    name: Option<&str>,
    memory_mb: Option<u32>,
    accept_eula: bool,
    step: &dyn Fn(&str),
) -> Result<(PathBuf, ServerConfig)> {
    let mut archive = open(pack)?;
    let index = read_index(&mut archive)?;
    // Vérifié avant de créer quoi que ce soit : un fichier mal placé annule l'import.
    index
        .files
        .iter()
        .filter(|f| wanted_on_server(f))
        .try_for_each(|f| check_pack_file(&f.path))?;
    let info = inspect(pack)?;
    let spec = CreateSpec {
        name: name.map_or_else(|| index.name.clone(), str::to_owned),
        mc_version: info.mc_version,
        flavor: info.flavor,
        memory_mb,
        port: None,
        accept_eula,
        install_java: false,
    };
    let (dir, config) = install::create(&paths.servers_dir, &paths.cache_dir, javas, &spec, step)?;
    // Mods ou overrides refusés (chemin interdit, trop volumineux, téléchargement échoué) :
    // le serveur à moitié créé est retiré, sinon il apparaîtrait dans la liste.
    let filled = fill(&mut archive, &index, &dir, step);
    if filled.is_err() {
        crate::fsutil::remove_leftover_dir(&dir);
    }
    filled.map(|()| (dir, config))
}

/// Mods téléchargés puis `overrides` extraits dans le dossier du serveur.
fn fill(
    archive: &mut zip::ZipArchive<std::fs::File>,
    index: &Index,
    dir: &Path,
    step: &dyn Fn(&str),
) -> Result<()> {
    let files: Vec<&PackFile> = index.files.iter().filter(|f| wanted_on_server(f)).collect();
    let total = files.len();
    files.iter().enumerate().try_for_each(|(i, file)| {
        check_pack_file(&file.path)?;
        let dest = safe_join(dir, &file.path)?;
        let url = file
            .downloads
            .iter()
            .find(|u| modrinth::allowed_download(u))
            .ok_or_else(|| {
                Error::Invalid(trf!(
                    "{} : aucune URL autorisée (https vers cdn.modrinth.com, github.com, raw.githubusercontent.com ou gitlab.com)", "{}: no allowed URL (https to cdn.modrinth.com, github.com, raw.githubusercontent.com or gitlab.com)",
                    file.path
                ))
            })?;
        step(&trf!(
            "Mod {}/{total} : {}", "Mod {}/{total}: {}",
            i.saturating_add(1),
            file.path
        ));
        http::download(url, &dest, Some(&file.hashes.best()), &|_, _| {})
    })?;
    step(tr!("Application des overrides", "Applying overrides"));
    extract_overrides(archive, dir)
}

/// Taille totale maximale des `overrides` d'un modpack (protège d'une « zip bomb »).
const MAX_OVERRIDES_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Nombre maximal de fichiers dans les `overrides`.
const MAX_OVERRIDES_FILES: usize = 100_000;

/// Fichier qu'un modpack ne doit pas fournir.
///
/// Configuration MCSM (Java, arguments JVM), bibliothèques de lancement (fichier d'arguments
/// Forge), EULA (acceptée par l'utilisateur seulement), identifiants Hytale et fichiers
/// temporaires de MCSM.
#[must_use]
pub fn is_protected_override(rel: &str) -> bool {
    let path = Path::new(rel);
    let parts: Vec<String> = crate::fsutil::normal_parts(path)
        .into_iter()
        .map(|p| p.to_ascii_lowercase())
        .collect();
    let name = parts.last().map(String::as_str).unwrap_or_default();
    parts.first().is_some_and(|first| first == "libraries")
        || (parts.len() == 1 && matches!(name, "mcsm.toml" | "eula.txt"))
        || crate::files::is_secret(path)
        || name.ends_with(".mcsm-part")
        || name.ends_with(".mcsm-tmp")
}

/// Dossiers où un modpack peut déposer les fichiers listés dans `modrinth.index.json`.
const PACK_FILE_DIRS: [&str; 11] = [
    "mods",
    "plugins",
    "config",
    "defaultconfigs",
    "kubejs",
    "scripts",
    "resourcepacks",
    "shaderpacks",
    "datapacks",
    "global_packs",
    "openloader",
];

/// Vérifie un fichier de `files[]` : dossier de contenu ([`PACK_FILE_DIRS`]), jamais protégé.
///
/// Sinon, un modpack pourrait télécharger son propre `mcsm.toml` (Java arbitraire),
/// `eula.txt` ou `libraries/…/unix_args.txt` en contournant le filtre des `overrides`.
///
/// # Errors
/// Chemin protégé ou hors des dossiers de contenu.
pub fn check_pack_file(rel: &str) -> Result<()> {
    let path = Path::new(rel);
    // Casse respectée : seuls les vrais dossiers de contenu (`mods/`, pas `Mods/`).
    let parts = crate::fsutil::normal_parts(path);
    let in_content_dir = parts
        .first()
        .is_some_and(|first| PACK_FILE_DIRS.contains(&first.as_str()));
    if is_protected_override(rel)
        || !crate::fsutil::is_contained(path)
        || parts.len() < 2
        || !in_content_dir
    {
        return Err(Error::UnsafePath(trf!(
            "{rel} (un modpack ne peut déposer des fichiers que dans {})",
            "{rel} (a modpack can only place files in {})",
            PACK_FILE_DIRS.join("/, ")
        )));
    }
    Ok(())
}

fn extract_overrides(archive: &mut zip::ZipArchive<std::fs::File>, dir: &Path) -> Result<()> {
    let too_big = || {
        Error::Invalid(trf!(
            "overrides du modpack trop volumineux (plus de {} Gio ou {MAX_OVERRIDES_FILES} fichiers)",
            "modpack overrides too large (more than {} GiB or {MAX_OVERRIDES_FILES} files)",
            MAX_OVERRIDES_BYTES / 1024 / 1024 / 1024
        ))
    };
    let mut written: u64 = 0;
    let mut files: usize = 0;
    // `overrides/` puis `server-overrides/` (prioritaire), comme le spécifie Modrinth.
    for prefix in ["overrides/", "server-overrides/"] {
        for i in 0..archive.len() {
            let entry = archive.by_index(i)?;
            let name = entry.name()?.into_owned();
            let Some(rel) = name.strip_prefix(prefix) else {
                continue;
            };
            if rel.is_empty() || is_protected_override(rel) {
                continue;
            }
            let dest = safe_join(dir, rel)?;
            if entry.is_dir() {
                std::fs::create_dir_all(&dest).at(&dest)?;
                continue;
            }
            files = files.saturating_add(1);
            if files > MAX_OVERRIDES_FILES {
                return Err(too_big());
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).at(parent)?;
            }
            // Taille réelle limitée pendant la copie (l'en-tête du zip peut mentir).
            let left = MAX_OVERRIDES_BYTES.saturating_sub(written);
            let mut out = crate::fsutil::create_fresh(&dest).at(&dest)?;
            let copied =
                std::io::copy(&mut entry.take(left.saturating_add(1)), &mut out).at(&dest)?;
            if copied > left {
                drop(out);
                crate::fsutil::remove_leftover(&dest);
                return Err(too_big());
            }
            written = written.saturating_add(copied);
        }
    }
    Ok(())
}

/// Télécharge la dernière version d'un modpack Modrinth (optionnellement pour une version de jeu).
///
/// # Errors
/// Projet introuvable ou erreur réseau.
pub fn download_from_modrinth(
    project: &str,
    mc: Option<&str>,
    cache: &Path,
    step: &dyn Fn(&str),
) -> Result<PathBuf> {
    let version = modrinth::best_version(project, &[], mc)?;
    let file = version
        .primary_file()
        .ok_or_else(|| Error::NoVersion(trf!("{} : aucun fichier", "{}: no file", version.name)))?;
    let dest = safe_join(cache, &file.filename)?;
    step(&trf!(
        "Téléchargement du modpack {}",
        "Downloading modpack {}",
        file.filename
    ));
    http::download(&file.url, &dest, Some(&file.hashes.best()), &|_, _| {})?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oversized_index_is_refused_without_reading_it_whole() {
        use std::io::Write as _;
        // Index valide, gonflé d'espaces : quelques Kio compressés, plus de 20 Mio décompressés.
        let mut index = String::from(
            r#"{"formatVersion":1,"game":"minecraft","versionId":"1","name":"Bombe","files":[],"dependencies":{"minecraft":"1.21.1","fabric-loader":"0.16.5"}"#,
        );
        index.push_str(&" ".repeat(20 * 1024 * 1024));
        index.push('}');
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(
            "modrinth.index.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(index.as_bytes()).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert!(bytes.len() < 1024 * 1024, "{}", bytes.len());
        assert!(inspect_bytes(&bytes).is_err());
    }

    #[test]
    fn rejects_path_traversal() {
        let root = Path::new("/srv/mc");
        assert!(safe_join(root, "mods/a.jar").is_ok());
        assert!(safe_join(root, "../etc/passwd").is_err());
        assert!(safe_join(root, "/etc/passwd").is_err());
        assert!(safe_join(root, "mods/../../x").is_err());
    }

    #[test]
    fn detects_loader() {
        let deps: BTreeMap<String, String> = [
            ("minecraft".to_owned(), "1.21.1".to_owned()),
            ("fabric-loader".to_owned(), "0.16.9".to_owned()),
        ]
        .into();
        assert_eq!(
            flavor_of(&deps).ok(),
            Some(FlavorRequest::Fabric {
                loader: Some("0.16.9".into())
            })
        );
    }

    #[test]
    fn protects_sensitive_overrides() {
        for rel in [
            "mcsm.toml",
            "./mcsm.toml",
            "eula.txt",
            "libraries/net/minecraftforge/forge/unix_args.txt",
            "auth.enc",
            "world/region.mcsm-part",
        ] {
            assert!(is_protected_override(rel), "{rel}");
        }
        for rel in [
            "config/mod.toml",
            "mods/a.jar",
            "server.properties",
            "world/eula.txt",
        ] {
            assert!(!is_protected_override(rel), "{rel}");
        }
    }

    #[test]
    fn restricts_pack_files() {
        for ok in [
            "mods/sodium.jar",
            "./mods/a.jar",
            "config/x/y.toml",
            "plugins/p.jar",
        ] {
            assert!(check_pack_file(ok).is_ok(), "{ok}");
        }
        for bad in [
            "mcsm.toml",
            "eula.txt",
            "libraries/net/minecraftforge/forge/1/unix_args.txt",
            "server.jar",
            "mods",
            "world/level.dat",
            "config/auth.enc",
            "../mods/a.jar",
            "/mods/a.jar",
            "Mods/a.jar",
        ] {
            assert!(check_pack_file(bad).is_err(), "{bad}");
        }
    }
}
