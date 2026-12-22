//! Explication des plantages : à partir du rapport de plantage, de la fin de la console et
//! des métadonnées des mods, dire en clair ce qui s'est passé et quoi faire.
//!
//! L'analyse est une fonction pure ([`analyse`]) : chaque règle est testée sur un extrait de
//! rapport réel. Aucune action n'est faite ici ; les correctifs proposés ([`Fix`]) passent par
//! les opérations existantes, avec confirmation et le rôle de chacune.

use std::io::Read as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::FlavorKind;
use crate::{tr, trf};

/// Taille lue au plus dans un fichier de métadonnées d'un mod.
const META_MAX: u64 = 256 * 1024;
/// Causes retenues au plus.
const CAUSES_MAX: usize = 6;
/// Longueur maximale d'une ligne citée.
const LINE_MAX: usize = 240;

/// Chargeur qu'un mod déclare viser, d'après ses fichiers de métadonnées.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Loader {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
    /// `plugin.yml` ou `paper-plugin.yml`.
    Bukkit,
}

/// Un fichier du dossier des mods ou des plugins.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModFile {
    /// Nom du fichier, sans `.disabled`.
    pub file: String,
    pub enabled: bool,
    /// Identifiants déclarés (`sodium`, `fabric-api`…), en minuscules.
    pub ids: Vec<String>,
    pub name: Option<String>,
    pub loaders: Vec<Loader>,
    /// Une version précédente est gardée (retour arrière possible).
    pub can_rollback: bool,
}

/// Correctif proposé. Chacun correspond à une opération existante.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "fix", rename_all = "snake_case")]
pub enum Fix {
    /// Télécharger cette version de Java (puis la choisir dans la configuration).
    InstallJava {
        major: u32,
    },
    /// Revoir la mémoire allouée (onglet Configuration).
    Memory,
    /// Changer de port (onglet Configuration).
    Port,
    AcceptEula,
    /// Chercher la dépendance manquante sur Modrinth.
    SearchDependency {
        query: String,
    },
    DisableMod {
        file: String,
    },
    RollbackMod {
        file: String,
    },
    /// Restaurer une sauvegarde (onglet Sauvegardes).
    RestoreBackup,
    /// Ouvrir le diagnostic du lag (onglet Ressources).
    LagDiagnosis,
}

/// Libellé d'un correctif, pour un bouton ou la ligne de commande.
#[must_use]
pub fn fix_label(fix: &Fix) -> String {
    match fix {
        Fix::InstallJava { major } => {
            trf!("Installer Java {major}", "Install Java {major}")
        }
        Fix::Memory => tr!("Régler la mémoire", "Adjust memory").to_owned(),
        Fix::Port => tr!("Changer de port", "Change port").to_owned(),
        Fix::AcceptEula => tr!("Accepter l'EULA", "Accept the EULA").to_owned(),
        Fix::SearchDependency { query } => {
            trf!("Chercher « {query} »", "Search for “{query}”")
        }
        Fix::DisableMod { file } => trf!("Désactiver {file}", "Turn off {file}"),
        Fix::RollbackMod { file } => {
            trf!("Remettre la version d'avant de {file}", "Roll back {file}")
        }
        Fix::RestoreBackup => tr!("Restaurer une sauvegarde", "Restore a backup").to_owned(),
        Fix::LagDiagnosis => tr!("Voir le diagnostic du lag", "See the lag diagnosis").to_owned(),
    }
}

/// Une cause reconnue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause {
    /// Clé stable (`java:21`, `mod:sodium`…) : deux plantages de même clé sont « identiques ».
    pub key: String,
    pub title: String,
    pub detail: String,
    /// Fichiers de mods en cause.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub fixes: Vec<Fix>,
}

/// Résultat de l'analyse d'un plantage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnosis {
    /// Rapport lu (nom dans `crash-reports/`).
    #[serde(default)]
    pub report: Option<String>,
    #[serde(default)]
    pub causes: Vec<Cause>,
    /// Première ligne d'erreur repérée, quand aucune cause n'est reconnue.
    #[serde(default)]
    pub summary: Option<String>,
}

impl Diagnosis {
    /// Empreinte du plantage, pour repérer les plantages identiques à la suite.
    #[must_use]
    pub fn signature(&self) -> Option<String> {
        self.causes
            .first()
            .map(|c| c.key.clone())
            .or_else(|| self.summary.clone())
    }

    /// Une ligne pour la console : la cause principale, ou la ligne d'erreur.
    #[must_use]
    pub fn headline(&self) -> String {
        match (self.causes.first(), &self.summary) {
            (Some(cause), _) => trf!(
                "🔎 Cause probable : {} — {}",
                "🔎 Likely cause: {} — {}",
                cause.title,
                cause.detail
            ),
            (None, Some(summary)) => trf!(
                "🔎 Cause non reconnue. Erreur relevée : {summary}",
                "🔎 Unrecognised cause. Error found: {summary}"
            ),
            (None, None) => tr!(
                "🔎 Aucune cause trouvée dans la console ni dans un rapport de plantage",
                "🔎 No cause found in the console or a crash report"
            )
            .to_owned(),
        }
    }
}

/// Ce que l'analyse lit.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub flavor: FlavorKind,
    /// Rapport de plantage (`crash-reports/*.txt`) du dernier lancement.
    pub report: Option<&'a str>,
    /// Fin de la console (sorties standard et d'erreur).
    pub console: &'a str,
    pub mods: &'a [ModFile],
}

/// Analyse un plantage. Les causes sont rangées de la plus probable à la moins probable.
#[must_use]
pub fn analyse(input: &Input<'_>) -> Diagnosis {
    let text = format!("{}\n{}", input.report.unwrap_or_default(), input.console);
    let mut causes = Vec::new();
    environment(&text, &mut causes);
    dependencies(&text, input.mods, &mut causes);
    failed_mods(&text, input.mods, &mut causes);
    duplicates(input.mods, &mut causes);
    wrong_loader(input.flavor, input.mods, &mut causes);
    world(&text, &mut causes);
    let mut seen = std::collections::HashSet::new();
    causes.retain(|c: &Cause| seen.insert(c.key.clone()));
    causes.truncate(CAUSES_MAX);
    let summary = causes.is_empty().then(|| summary(&text)).flatten();
    Diagnosis {
        report: None,
        causes,
        summary,
    }
}

fn cause(
    key: String,
    title: &str,
    detail: impl Into<String>,
    files: Vec<String>,
    remedies: Vec<Fix>,
) -> Cause {
    let detail: String = detail.into();
    Cause {
        key,
        title: title.to_owned(),
        detail: clip(&mask_paths(&detail)),
        files,
        fixes: remedies,
    }
}

/// Java, mémoire, port, EULA, serveur bloqué.
fn environment(text: &str, causes: &mut Vec<Cause>) {
    if let Some(major) = required_java(text) {
        causes.push(cause(
            format!("java:{major}"),
            tr!("Mauvaise version de Java", "Wrong Java version"),
            trf!(
                "ce serveur ou un de ses mods demande Java {major} ou plus récent",
                "this server or one of its mods needs Java {major} or newer"
            ),
            Vec::new(),
            vec![Fix::InstallJava { major }],
        ));
    }
    if text.contains("java.lang.OutOfMemoryError") {
        causes.push(cause(
            "memory".into(),
            tr!("Mémoire insuffisante", "Out of memory"),
            tr!(
                "Java a manqué de mémoire : augmente la mémoire maximale ou retire des mods gourmands",
                "Java ran out of memory: raise the maximum memory or remove heavy mods"
            ),
            Vec::new(),
            vec![Fix::Memory],
        ));
    } else if text.contains("Could not reserve enough space for object heap") {
        causes.push(cause(
            "memory-host".into(),
            tr!("Mémoire demandée trop grande", "Too much memory requested"),
            tr!(
                "le PC ne peut pas réserver la mémoire maximale demandée : baisse-la",
                "the PC cannot reserve the requested maximum memory: lower it"
            ),
            Vec::new(),
            vec![Fix::Memory],
        ));
    }
    if text.contains("FAILED TO BIND TO PORT") || text.contains("Address already in use") {
        causes.push(cause(
            "port".into(),
            tr!("Port déjà utilisé", "Port already in use"),
            tr!(
                "un autre programme occupe le port du serveur",
                "another program is using the server's port"
            ),
            Vec::new(),
            vec![Fix::Port],
        ));
    }
    if text.contains("You need to agree to the EULA") {
        causes.push(cause(
            "eula".into(),
            tr!("EULA non acceptée", "EULA not accepted"),
            tr!(
                "le contrat d'utilisation de Minecraft doit être accepté",
                "the Minecraft end user licence must be accepted"
            ),
            Vec::new(),
            vec![Fix::AcceptEula],
        ));
    }
    if text.contains("A single server tick took") {
        causes.push(cause(
            "watchdog".into(),
            tr!("Serveur bloqué", "Server froze"),
            tr!(
                "un tick a duré plus d'une minute : le serveur s'est arrêté de lui-même",
                "one tick took over a minute: the server shut itself down"
            ),
            Vec::new(),
            vec![Fix::LagDiagnosis],
        ));
    }
}

/// `class file version 65.0` (Java 21) dans une `UnsupportedClassVersionError`.
fn required_java(text: &str) -> Option<u32> {
    text.lines()
        .filter(|l| l.contains("UnsupportedClassVersionError"))
        .filter_map(|l| {
            let (_, after) = l.split_once("class file version ")?;
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()?.checked_sub(44)
        })
        // Plusieurs mods refusés : une seule version convient à tous, la plus récente.
        .max()
}

/// Dépendances manquantes ou de mauvaise version (Fabric, Quilt, Forge, `NeoForge`).
fn dependencies(text: &str, mods: &[ModFile], causes: &mut Vec<Cause>) {
    for line in text.lines() {
        let Some(found) = fabric_dependency(line).or_else(|| forge_dependency(line)) else {
            continue;
        };
        let files = files_of(mods, &found.requester);
        if found.target == "minecraft" {
            causes.push(cause(
                format!("game:{}", found.requester),
                tr!(
                    "Mod prévu pour une autre version de Minecraft",
                    "Mod made for another Minecraft version"
                ),
                trf!(
                    "« {} » ne fonctionne pas avec cette version de Minecraft",
                    "“{}” does not work with this Minecraft version",
                    found.requester
                ),
                files.clone(),
                files
                    .into_iter()
                    .map(|file| Fix::DisableMod { file })
                    .collect(),
            ));
            continue;
        }
        let detail = if found.missing {
            trf!(
                "« {} » a besoin de « {} », qui n'est pas installé",
                "“{}” needs “{}”, which is not installed",
                found.requester,
                found.target
            )
        } else {
            trf!(
                "« {} » a besoin d'une autre version de « {} »",
                "“{}” needs another version of “{}”",
                found.requester,
                found.target
            )
        };
        let mut remedies = vec![Fix::SearchDependency {
            query: found.target.clone(),
        }];
        remedies.extend(
            files
                .iter()
                .map(|file| Fix::DisableMod { file: file.clone() }),
        );
        causes.push(cause(
            format!("dependency:{}:{}", found.requester, found.target),
            tr!("Dépendance manquante", "Missing dependency"),
            detail,
            files,
            remedies,
        ));
    }
}

struct Dependency {
    requester: String,
    /// Identifiant du mod requis.
    target: String,
    missing: bool,
}

/// Fabric : ` - Mod 'Iceberg' (iceberg) 1.3.3 requires any version of fabric-api, which is
/// missing!` ou `… requires version 1.20.4 of 'Minecraft' (minecraft), but only the wrong
/// version is present: 1.21.1!`.
fn fabric_dependency(line: &str) -> Option<Dependency> {
    let (_, after_mod) = line.split_once("Mod '")?;
    let (_, after_name) = after_mod.split_once("' (")?;
    let (requester, rest) = after_name.split_once(')')?;
    let (_, requirement) = rest.split_once(" requires ")?;
    let missing = requirement.contains("which is missing");
    let wrong = requirement.contains("but only the wrong version is present");
    if !missing && !wrong {
        return None;
    }
    let (_, target) = requirement.split_once(" of ")?;
    let target = target
        .split_once(", which is missing")
        .or_else(|| target.split_once(", but only the wrong version"))
        .map_or(target, |(t, _)| t);
    // `'Minecraft' (minecraft)` : l'identifiant entre parenthèses ; sinon le mot cité.
    let dependency = target
        .rsplit_once('(')
        .and_then(|(_, id)| id.split_once(')'))
        .map_or(target, |(id, _)| id);
    Some(Dependency {
        requester: id_text(requester),
        target: id_text(dependency),
        missing,
    })
}

/// Forge et `NeoForge` : `Mod ID: 'architectury', Requested by: 'rei', Expected range:
/// '[13,)', Actual version: '[MISSING]'`.
fn forge_dependency(line: &str) -> Option<Dependency> {
    let quoted = |after: &str| -> Option<String> {
        let (_, rest) = line.split_once(after)?;
        let (_, rest) = rest.split_once('\'')?;
        rest.split_once('\'').map(|(v, _)| id_text(v))
    };
    let dependency = quoted("Mod ID:")?;
    let requester = quoted("Requested by:")?;
    let missing = quoted("Actual version:").is_some_and(|v| v == "[missing]");
    Some(Dependency {
        requester,
        target: dependency,
        missing,
    })
}

fn id_text(text: &str) -> String {
    text.trim()
        .trim_matches(|c: char| c == '\'' || c == '"')
        .to_ascii_lowercase()
}

/// Mods nommés comme coupables : mixins, rapports Forge (`-- MOD x --`, `Mod File:`).
fn failed_mods(text: &str, mods: &[ModFile], causes: &mut Vec<Cause>) {
    let mut culprits: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines() {
        // `@Mixin target … was not found … from mod x` : simple avertissement d'un mod prévu pour
        // cohabiter avec un autre, écrit à chaque démarrage réussi.
        if line.contains("Mixin")
            && !line.contains("@Mixin target")
            && let Some(id) =
                word_after(line, "from mod ").or_else(|| word_after(line, "Mixin apply for mod "))
        {
            culprits.push((id.clone(), files_of(mods, &id)));
        }
        if let Some(id) = line
            .trim()
            .strip_prefix("-- MOD ")
            .and_then(|r| r.strip_suffix(" --"))
        {
            let id = id_text(id);
            culprits.push((id.clone(), files_of(mods, &id)));
        }
        if let Some((_, path)) = line.split_once("Mod File: ")
            && let Some(file) = Path::new(path.trim()).file_name()
        {
            let file = file.to_string_lossy().into_owned();
            let id = mods
                .iter()
                .find(|m| m.file == file)
                .and_then(|m| m.ids.first().cloned())
                .unwrap_or_else(|| file.clone());
            culprits.push((id, vec![file]));
        }
    }
    let failure = text.lines().find_map(|l| {
        l.split_once("Failure message: ")
            .map(|(_, m)| m.trim().to_owned())
    });
    for (id, files) in culprits {
        if id.is_empty() || matches!(id.as_str(), "minecraft" | "forge" | "neoforge") {
            continue;
        }
        let mut remedies: Vec<Fix> = Vec::new();
        for file in &files {
            if mods.iter().any(|m| &m.file == file && m.can_rollback) {
                remedies.push(Fix::RollbackMod { file: file.clone() });
            }
            remedies.push(Fix::DisableMod { file: file.clone() });
        }
        let detail = failure.clone().map_or_else(
            || {
                trf!(
                    "le mod « {id} » a provoqué l'erreur",
                    "the mod “{id}” caused the error"
                )
            },
            |why| trf!("« {id} » : {why}", "“{id}”: {why}"),
        );
        causes.push(cause(
            format!("mod:{id}"),
            tr!("Un mod a planté", "A mod crashed"),
            detail,
            files,
            remedies,
        ));
    }
}

/// Mot qui suit `marker` (identifiant de mod), sans ponctuation autour.
fn word_after(line: &str, marker: &str) -> Option<String> {
    let (_, rest) = line.split_once(marker)?;
    let word: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect();
    let word = word.trim_end_matches('.');
    (!word.is_empty()).then(|| word.to_ascii_lowercase())
}

/// Deux fichiers actifs pour le même mod.
fn duplicates(mods: &[ModFile], causes: &mut Vec<Cause>) {
    let active: Vec<&ModFile> = mods.iter().filter(|m| m.enabled).collect();
    for (index, first) in active.iter().enumerate() {
        for id in &first.ids {
            let others: Vec<&&ModFile> = active
                .iter()
                .skip(index.saturating_add(1))
                .filter(|m| m.ids.contains(id))
                .collect();
            if others.is_empty() {
                continue;
            }
            let files: Vec<String> = std::iter::once(first.file.clone())
                .chain(others.iter().map(|m| m.file.clone()))
                .collect();
            causes.push(cause(
                format!("duplicate:{id}"),
                tr!("Mod en double", "Duplicate mod"),
                trf!(
                    "« {id} » est installé plusieurs fois : {}",
                    "“{id}” is installed several times: {}",
                    files.join(", ")
                ),
                files.clone(),
                files
                    .into_iter()
                    .map(|file| Fix::DisableMod { file })
                    .collect(),
            ));
        }
    }
}

/// Mod ou plugin prévu pour un autre chargeur que celui du serveur.
fn wrong_loader(flavor: FlavorKind, mods: &[ModFile], causes: &mut Vec<Cause>) {
    let accepted: &[Loader] = match flavor {
        FlavorKind::Forge => &[Loader::Forge],
        FlavorKind::NeoForge => &[Loader::NeoForge, Loader::Forge],
        FlavorKind::Paper => &[Loader::Bukkit],
        // Fabric ignore les mods d'autres chargeurs sans planter.
        _ => return,
    };
    for m in mods.iter().filter(|m| m.enabled && !m.loaders.is_empty()) {
        if m.loaders.iter().any(|l| accepted.contains(l)) {
            continue;
        }
        causes.push(cause(
            format!("loader:{}", m.file),
            tr!("Mod pour un autre chargeur", "Mod for another loader"),
            trf!(
                "« {} » est prévu pour {}, pas pour ce serveur",
                "“{}” is made for {}, not for this server",
                m.file,
                m.loaders
                    .iter()
                    .map(|l| loader_name(*l))
                    .collect::<Vec<_>>()
                    .join("/")
            ),
            vec![m.file.clone()],
            vec![Fix::DisableMod {
                file: m.file.clone(),
            }],
        ));
    }
}

const fn loader_name(loader: Loader) -> &'static str {
    match loader {
        Loader::Fabric => "Fabric",
        Loader::Quilt => "Quilt",
        Loader::Forge => "Forge",
        Loader::NeoForge => "NeoForge",
        Loader::Bukkit => "Paper/Spigot",
    }
}

/// Monde illisible.
fn world(text: &str, causes: &mut Vec<Cause>) {
    let broken = text.lines().any(|l| {
        l.contains("Failed to load level")
            || l.contains("Couldn't load chunk")
            || (l.contains("Exception reading") && l.contains("region"))
            || (l.contains("level.dat") && (l.contains("Exception") || l.contains("rror")))
    });
    if broken {
        causes.push(cause(
            "world".into(),
            tr!("Monde abîmé", "Damaged world"),
            tr!(
                "une partie du monde ne peut pas être lue : restaure une sauvegarde",
                "part of the world cannot be read: restore a backup"
            ),
            Vec::new(),
            vec![Fix::RestoreBackup],
        ));
    }
}

/// Ligne d'erreur la plus parlante : `Description:` d'un rapport, sinon la dernière
/// exception (`Caused by:`, `Exception`, `Error`).
fn summary(text: &str) -> Option<String> {
    let description = text
        .lines()
        .find_map(|l| l.strip_prefix("Description: "))
        .map(str::trim);
    let exception = text.lines().rev().map(str::trim).find(|l| {
        l.starts_with("Caused by:")
            || l.starts_with("Exception")
            || l.contains("Exception:")
            || l.contains("Error:")
    });
    let line = match (description, exception) {
        (Some(d), Some(e)) => format!("{d} — {e}"),
        (Some(one), None) | (None, Some(one)) => one.to_owned(),
        (None, None) => return None,
    };
    Some(clip(&mask_paths(&line)))
}

/// Fichiers des mods qui déclarent cet identifiant (actifs d'abord).
fn files_of(mods: &[ModFile], id: &str) -> Vec<String> {
    let mut found: Vec<&ModFile> = mods
        .iter()
        .filter(|m| m.ids.iter().any(|i| i == id))
        .collect();
    found.sort_by_key(|m| !m.enabled);
    found.into_iter().map(|m| m.file.clone()).collect()
}

/// Remplace les chemins absolus par leur dernier élément (`…/sodium.jar`) : un rapport cite
/// le dossier personnel de l'hôte, que les clients distants n'ont pas à connaître.
#[must_use]
pub fn mask_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        out.push_str(&mask_word(word));
        word.clear();
    };
    for c in text.chars() {
        if c.is_whitespace() || matches!(c, '\'' | '"' | '(' | ')' | '[' | ']' | ',' | '=') {
            flush(&mut word, &mut out);
            out.push(c);
        } else {
            word.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Un mot : chemin absolu (`/home/…`, `C:\\…`), ou chemin derrière un préfixe d'URL Java
/// (`union:/…`, `jar:file:/…`, `file:///…`). Une adresse web (`https://hôte/…`) reste lisible.
fn mask_word(word: &str) -> String {
    if let Some((scheme, after)) = word.split_once(":/") {
        let web = after.starts_with('/') && !after.starts_with("//");
        let path = format!("/{after}");
        if !web && !scheme.is_empty() && is_absolute(&path) {
            return format!("{scheme}:{}", mask_absolute(&path));
        }
    }
    if is_absolute(word) || word.get(1..3) == Some(":\\") {
        return mask_absolute(word);
    }
    word.to_owned()
}

fn is_absolute(word: &str) -> bool {
    word.starts_with('/') && word.trim_start_matches('/').contains('/')
}

/// `…/nom` ; ce qui suit un `!` (chemin à l'intérieur d'une archive) est gardé.
fn mask_absolute(path: &str) -> String {
    let (host, inner) = path
        .split_once('!')
        .map_or((path, None), |(h, i)| (h, Some(i)));
    let last = host
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or_default();
    inner.map_or_else(|| format!("…/{last}"), |inner| format!("…/{last}!{inner}"))
}

fn clip(text: &str) -> String {
    if text.chars().nth(LINE_MAX).is_none() {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(LINE_MAX).collect();
    cut.push('…');
    cut
}

/// Lit les métadonnées d'un mod ou d'un plugin. Un fichier illisible ou piégé (zip invalide,
/// métadonnées énormes) donne simplement un mod sans identifiant.
#[must_use]
pub fn read_mod(path: &Path, file: &str, enabled: bool, can_rollback: bool) -> ModFile {
    let mut found = ModFile {
        file: file.to_owned(),
        enabled,
        can_rollback,
        ..ModFile::default()
    };
    let Ok(opened) = std::fs::File::open(path) else {
        return found;
    };
    let Ok(mut archive) = zip::ZipArchive::new(opened) else {
        return found;
    };
    let mut read = |name: &str| -> Option<String> {
        let entry = archive.by_name(name).ok()?;
        if entry.size() > META_MAX {
            return None;
        }
        let mut text = String::new();
        entry.take(META_MAX).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if let Some(text) = read("fabric.mod.json") {
        found.loaders.push(Loader::Fabric);
        json_ids(&text, &["id"], &mut found);
    }
    if let Some(text) = read("quilt.mod.json") {
        found.loaders.push(Loader::Quilt);
        json_ids(&text, &["quilt_loader", "id"], &mut found);
    }
    if let Some(text) = read("META-INF/neoforge.mods.toml") {
        found.loaders.push(Loader::NeoForge);
        toml_ids(&text, &mut found);
    }
    if let Some(text) = read("META-INF/mods.toml") {
        found.loaders.push(Loader::Forge);
        toml_ids(&text, &mut found);
    }
    for name in ["plugin.yml", "paper-plugin.yml"] {
        if let Some(text) = read(name) {
            found.loaders.push(Loader::Bukkit);
            if let Some(plugin) = text
                .lines()
                .find_map(|l| l.strip_prefix("name:"))
                .map(|v| v.trim().trim_matches(|c| c == '\'' || c == '"'))
            {
                found.ids.push(plugin.to_ascii_lowercase());
                found.name.get_or_insert_with(|| plugin.to_owned());
            }
        }
    }
    found.loaders.dedup();
    found.ids.dedup();
    found
}

fn json_ids(text: &str, path: &[&str], found: &mut ModFile) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };
    let id = path
        .iter()
        .try_fold(&value, |v, key| v.get(key))
        .and_then(serde_json::Value::as_str);
    if let Some(id) = id {
        found.ids.push(id.to_ascii_lowercase());
    }
    if let Some(name) = value.get("name").and_then(serde_json::Value::as_str) {
        found.name.get_or_insert_with(|| name.to_owned());
    }
}

fn toml_ids(text: &str, found: &mut ModFile) {
    let Ok(value) = text.parse::<toml::Table>() else {
        return;
    };
    let Some(mods) = value.get("mods").and_then(toml::Value::as_array) else {
        return;
    };
    for m in mods {
        if let Some(id) = m.get("modId").and_then(toml::Value::as_str) {
            found.ids.push(id.to_ascii_lowercase());
        }
        if let Some(name) = m.get("displayName").and_then(toml::Value::as_str) {
            found.name.get_or_insert_with(|| name.to_owned());
        }
    }
}

#[cfg(test)]
mod tests;
