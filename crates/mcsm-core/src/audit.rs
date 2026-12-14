//! Journal des actions : qui a fait quoi, d'où et quand (`actions.jsonl`, privé).
//!
//! Une ligne JSON par action qui change quelque chose, quelle qu'en soit l'origine : ce PC,
//! la ligne de commande, Claude, le planning ou un accès distant. Les lectures ne sont pas
//! notées, ni le contenu des fichiers, ni les secrets. Le fichier est écrit en ajout, ligne
//! par ligne, par chaque processus (interface, `mcsm headless`, `mcsm call`) : aucun verrou.
//! Il garde 90 jours, dans la limite de 10 Mo.

use std::io::{BufRead as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::control::Request;
use crate::paths::Paths;
use crate::remote::Role;
use crate::tr;

/// Nom du fichier, dans le dossier de données.
pub const FILE: &str = "actions.jsonl";
/// Au-delà, les entrées les plus anciennes sont retirées…
const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// … jusqu'à revenir sous cette taille.
const KEEP_BYTES: u64 = 8 * 1024 * 1024;
/// Âge maximal d'une entrée.
const MAX_AGE_SECS: i64 = 90 * 24 * 3600;
/// Intervalle minimal entre deux nettoyages par âge, dans un même processus.
const PRUNE_EVERY_SECS: i64 = 24 * 3600;
/// Longueur maximale du résumé des paramètres et d'un message d'erreur.
const DETAIL_MAX: usize = 200;
/// Longueur maximale d'une valeur dans le résumé.
const VALUE_MAX: usize = 60;
/// Entrées renvoyées au plus par une lecture.
pub const PAGE_MAX: usize = 1000;

/// Dernier nettoyage par âge (secondes Unix) dans ce processus.
static LAST_PRUNE: AtomicI64 = AtomicI64::new(0);

/// D'où vient une action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    /// L'interface de ce PC.
    Local,
    /// La ligne de commande (`mcsm start`, `mcsm call`…).
    Cli,
    /// Claude, par le serveur MCP.
    Claude,
    /// Une tâche planifiée.
    Schedule,
    /// Un accès distant. Code et rôle absents si la connexion a échoué avant.
    Remote {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<Role>,
        ip: String,
    },
}

impl Origin {
    /// Nom court du type d'origine, pour filtrer (`local`, `cli`, `claude`, `schedule`,
    /// `remote`).
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Cli => "cli",
            Self::Claude => "claude",
            Self::Schedule => "schedule",
            Self::Remote { .. } => "remote",
        }
    }

    /// Texte affiché : « Ce PC », « « Paul » (Opérateur) — 192.168.1.20 »…
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Local => tr!("Ce PC", "This PC").to_owned(),
            Self::Cli => tr!("Ligne de commande", "Command line").to_owned(),
            Self::Claude => "Claude".to_owned(),
            Self::Schedule => tr!("Planning", "Schedule").to_owned(),
            Self::Remote {
                code: Some(code),
                role: Some(role),
                ip,
            } => format!("« {code} » ({}) — {ip}", role.label()),
            Self::Remote {
                code: Some(code),
                ip,
                ..
            } => format!("« {code} » — {ip}"),
            Self::Remote { ip, .. } => ip.clone(),
        }
    }
}

/// Client du socket local qui se présente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
    Cli,
    Claude,
}

impl Caller {
    /// Origine notée pour ses actions.
    #[must_use]
    pub const fn origin(self) -> Origin {
        match self {
            Self::Cli => Origin::Cli,
            Self::Claude => Origin::Claude,
        }
    }
}

/// Une action notée.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Secondes Unix.
    pub at: i64,
    pub origin: Origin,
    /// Nom de l'opération (`stop_server`…).
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Résumé des paramètres, sans secret ni contenu de fichier.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Entry {
    /// Entrée datée de maintenant.
    #[must_use]
    pub fn now(origin: Origin, op: &str, server: Option<&str>, detail: &str) -> Self {
        Self {
            at: jiff::Timestamp::now().as_second(),
            origin,
            op: op.to_owned(),
            server: server.map(str::to_owned),
            detail: clip(detail, DETAIL_MAX),
            ok: true,
            error: None,
        }
    }

    /// Avec le résultat de l'action.
    #[must_use]
    pub fn result<T>(mut self, result: &crate::Result<T>) -> Self {
        if let Err(e) = result {
            self.ok = false;
            self.error = Some(clip(&e.to_string(), DETAIL_MAX));
        }
        self
    }
}

/// Requête décrite pour le journal, avant son exécution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    pub op: String,
    pub server: Option<String>,
    pub detail: String,
}

impl Described {
    /// Entrée complète, une fois l'action faite.
    #[must_use]
    pub fn entry<T>(&self, origin: Origin, result: &crate::Result<T>) -> Entry {
        Entry::now(origin, &self.op, self.server.as_deref(), &self.detail).result(result)
    }
}

/// L'opération est-elle notée ?
///
/// Jamais : les lectures (rôle Lecture), la lecture du journal lui-même, les morceaux d'une
/// migration (seuls sa préparation et sa fin le sont), la présentation et le ménage sans
/// conséquence (liste des tâches terminées, nouvelle lecture des dossiers).
#[must_use]
pub fn is_logged(op: &str) -> bool {
    !Role::Viewer.allows_op(op)
        && !matches!(
            op,
            "read_migration"
                | "identify"
                | "action_log"
                | "crash_report"
                | "upload_begin"
                | "upload_chunk"
                | "read_world_export"
                | "release_world_export"
                | "clear_jobs"
                | "rescan"
        )
}

/// Décrit une requête à noter, ou `None` pour une lecture. Les envois de fichiers ne sont
/// jamais recopiés : seuls leur nom et leur taille sont gardés.
#[must_use]
pub fn describe(req: &Request) -> Option<Described> {
    let described = match req {
        Request::WriteFile {
            server,
            path,
            content,
        } => special("write_file", Some(server), &sized(path, content.len())),
        Request::EditFile { server, path, .. } => special("edit_file", Some(server), path),
        Request::AddContentFile {
            server,
            file,
            data_b64,
        } => special(
            "add_content_file",
            Some(server),
            &sized(file, decoded_len(data_b64)),
        ),
        Request::ImportMrpackData {
            file_name,
            data_b64,
            ..
        } => special(
            "import_mrpack_data",
            None,
            &sized(file_name, decoded_len(data_b64)),
        ),
        // Une commande console peut contenir un mot de passe (`/login`…) : le verbe seul.
        Request::SendCommand {
            server, command, ..
        } => special(
            "send_command",
            Some(server),
            command.split_whitespace().next().unwrap_or_default(),
        ),
        // Morceaux d'un envoi : jamais notés, ni recopiés pour rien.
        Request::UploadChunk { .. } => return None,
        other => generic(other)?,
    };
    is_logged(&described.op).then_some(described)
}

/// Comme [`describe`], le serveur noté par son identifiant même s'il a été désigné par son
/// nom : le filtre par serveur retrouve ainsi toutes ses actions.
#[must_use]
pub fn describe_on(m: &crate::Manager, req: &Request) -> Option<Described> {
    let mut described = describe(req)?;
    if let Some(id) = described.server.as_deref().and_then(|s| m.server_id(s)) {
        described.server = Some(id);
    }
    Some(described)
}

fn special(op: &str, server: Option<&String>, detail: &str) -> Described {
    Described {
        op: op.to_owned(),
        server: server.cloned(),
        detail: clip(detail, DETAIL_MAX),
    }
}

/// Taille approximative des données encodées en base64.
const fn decoded_len(b64: &str) -> usize {
    (b64.len() / 4).saturating_mul(3)
}

fn sized(name: &str, bytes: usize) -> String {
    format!("{name} ({bytes} o)")
}

/// Résumé tiré de la forme JSON de la requête : valeurs courtes, clés seules pour les
/// tableaux de réglages, rien pour les clés sensibles.
fn generic(req: &Request) -> Option<Described> {
    let Value::Object(map) = serde_json::to_value(req).ok()? else {
        return None;
    };
    let op = map.get("op")?.as_str()?.to_owned();
    let server = map.get("server").and_then(Value::as_str).map(str::to_owned);
    let parts: Vec<String> = map
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "op" | "server"))
        .filter_map(|(k, v)| summarize(k, v))
        .collect();
    Some(Described {
        op,
        server,
        detail: clip(&parts.join(", "), DETAIL_MAX),
    })
}

fn summarize(key: &str, value: &Value) -> Option<String> {
    let secret = crate::remote::redact::is_secret_key(key);
    Some(match value {
        Value::Null => return None,
        _ if secret => format!("{key}=•••"),
        Value::String(s) if crate::remote::redact::is_secret_value(s) => format!("{key}=•••"),
        Value::String(s) => format!("{key}={}", clip(s, VALUE_MAX)),
        Value::Bool(b) => format!("{key}={b}"),
        Value::Number(n) => format!("{key}={n}"),
        Value::Array(items) => format!("{key}[{}]", items.len()),
        Value::Object(fields) => {
            let keys: Vec<&str> = fields.keys().map(String::as_str).collect();
            format!("{key}{{{}}}", clip(&keys.join(","), VALUE_MAX))
        }
    })
}

/// Noms des réglages qui diffèrent entre deux états (premier niveau), sans leurs valeurs :
/// « `language`, `claude_config` ».
#[must_use]
pub fn changed_keys<T: Serialize>(before: &T, after: &T) -> String {
    let (Ok(Value::Object(a)), Ok(Value::Object(b))) =
        (serde_json::to_value(before), serde_json::to_value(after))
    else {
        return String::new();
    };
    let mut keys: Vec<&str> = a
        .iter()
        .filter(|(k, v)| b.get(*k) != Some(*v))
        .map(|(k, _)| k.as_str())
        .chain(b.keys().filter(|k| !a.contains_key(*k)).map(String::as_str))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    clip(&keys.join(", "), DETAIL_MAX)
}

/// Coupe un texte à `max` caractères, sur une seule ligne.
fn clip(text: &str, max: usize) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if one_line.chars().nth(max).is_none() {
        return one_line;
    }
    let mut cut: String = one_line.chars().take(max).collect();
    cut.push('…');
    cut
}

/// Emplacement du journal.
#[must_use]
pub fn path(paths: &Paths) -> PathBuf {
    paths.data_dir.join(FILE)
}

/// Note une action. Au mieux : un journal impossible à écrire (disque plein, droits) ne
/// doit jamais empêcher l'action elle-même.
pub fn record(paths: &Paths, entry: &Entry) {
    record_at(&path(paths), entry);
}

fn record_at(file: &Path, entry: &Entry) {
    let Ok(mut line) = serde_json::to_vec(entry) else {
        return;
    };
    line.push(b'\n');
    let now = jiff::Timestamp::now().as_second();
    let too_big = std::fs::metadata(file).is_ok_and(|m| m.len() > MAX_BYTES);
    let last = LAST_PRUNE.load(Ordering::Relaxed);
    if too_big || now.saturating_sub(last) > PRUNE_EVERY_SECS {
        LAST_PRUNE.store(now, Ordering::Relaxed);
        prune(file, now);
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(file)
    else {
        return;
    };
    // Le nettoyage réécrit le fichier sous verrou exclusif : attendre qu'il ait fini.
    if f.lock_shared().is_err() {
        return;
    }
    // Une seule écriture : en mode ajout, les lignes de plusieurs processus ne se
    // mélangent pas.
    let _ = f.write_all(&line);
}

/// Retire les entrées de plus de 90 jours, puis les plus anciennes tant que le fichier
/// dépasse la limite. Réécriture sur place sous verrou exclusif : les écritures (verrou
/// partagé, voir `record_at`) attendent et ajoutent ensuite au même fichier, rien n'est perdu.
fn prune(file: &Path, now: i64) {
    use std::io::{Seek as _, SeekFrom};
    let Ok(mut opened) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(file)
    else {
        return;
    };
    if opened.lock().is_err() {
        return;
    }
    let oldest = now.saturating_sub(MAX_AGE_SECS);
    let lines: Vec<String> = std::io::BufReader::new(&opened)
        .lines()
        .map_while(Result::ok)
        .collect();
    let read = lines.len();
    let mut kept: Vec<String> = lines
        .into_iter()
        .filter(|line| {
            // Une ligne illisible (fichier modifié à la main) est gardée telle quelle :
            // seul l'âge des entrées lisibles décide.
            serde_json::from_str::<Entry>(line).map_or(true, |e| e.at >= oldest)
        })
        .collect();
    // Taille d'une ligne, saut de ligne compris.
    let size = |line: &String| {
        u64::try_from(line.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1)
    };
    let mut total = kept.iter().map(size).fold(0u64, u64::saturating_add);
    let drop = kept
        .iter()
        .take_while(|line| {
            let over = total > KEEP_BYTES;
            if over {
                total = total.saturating_sub(size(line));
            }
            over
        })
        .count();
    kept.drain(..drop);
    if kept.len() == read {
        return;
    }
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    // Au mieux : un journal qui ne peut pas être réduit continue simplement de grandir.
    let _ = opened
        .set_len(0)
        .and_then(|()| opened.seek(SeekFrom::Start(0)))
        .and_then(|_| opened.write_all(text.as_bytes()));
}

/// Filtre d'une lecture du journal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    /// Serveur (identifiant ou nom tel que noté).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Type d'origine : `local`, `cli`, `claude`, `schedule`, `remote`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Entrées à partir de cette date (secondes Unix).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// Entrées à sauter (pagination, depuis la plus récente).
    #[serde(default)]
    pub offset: usize,
    /// Entrées au plus (200 par défaut, 1000 au plus).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// Lit le journal, de la plus récente à la plus ancienne. Les lignes illisibles sont
/// ignorées.
#[must_use]
pub fn read(paths: &Paths, query: &Query) -> Vec<Entry> {
    read_at(&path(paths), query)
}

fn read_at(file: &Path, query: &Query) -> Vec<Entry> {
    let Ok(opened) = std::fs::File::open(file) else {
        return Vec::new();
    };
    let limit = query.limit.unwrap_or(200).clamp(1, PAGE_MAX);
    let mut entries: Vec<Entry> = std::io::BufReader::new(opened)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<Entry>(&line).ok())
        .filter(|e| query.since.is_none_or(|since| e.at >= since))
        .filter(|e| {
            query
                .server
                .as_deref()
                .is_none_or(|s| e.server.as_deref() == Some(s))
        })
        .filter(|e| query.origin.as_deref().is_none_or(|o| e.origin.kind() == o))
        .collect();
    entries.reverse();
    entries.into_iter().skip(query.offset).take(limit).collect()
}

/// Libellé d'une opération pour l'affichage (« Arrêt du serveur »…). Le nom brut sinon.
#[must_use]
pub fn op_label(op: &str) -> String {
    let label = match op {
        "start_server" => tr!("Démarrage", "Start"),
        "stop_server" => tr!("Arrêt", "Stop"),
        "restart_server" => tr!("Redémarrage", "Restart"),
        "kill_server" => tr!("Arrêt forcé", "Kill"),
        "send_command" => tr!("Commande console", "Console command"),
        "player_action" => tr!("Action sur un joueur", "Player action"),
        "backup" => tr!("Sauvegarde", "Backup"),
        "restore_backup" => tr!("Restauration", "Restore"),
        "delete_backup" => tr!("Sauvegarde supprimée", "Backup deleted"),
        "create_server" => tr!("Création de serveur", "Server created"),
        "delete_server" => tr!("Serveur supprimé", "Server deleted"),
        "set_properties" => tr!("Propriétés modifiées", "Properties changed"),
        "update_settings" => tr!("Réglages modifiés", "Settings changed"),
        "install_content" => tr!("Mod installé", "Mod installed"),
        "remove_content" => tr!("Mod retiré", "Mod removed"),
        "update_content" | "update_all_content" => tr!("Mise à jour de mods", "Mod update"),
        "write_file" | "edit_file" => tr!("Fichier modifié", "File changed"),
        "delete_file" => tr!("Fichier supprimé", "File deleted"),
        "set_schedule" => tr!("Planning modifié", "Schedule changed"),
        "import_existing" => tr!("Serveur importé", "Server imported"),
        "duplicate_server" => tr!("Serveur dupliqué", "Server duplicated"),
        "create_world" => tr!("Nouveau monde", "New world"),
        "switch_world" => tr!("Monde changé", "World switched"),
        "delete_world" => tr!("Monde supprimé", "World deleted"),
        "import_world" | "import_world_file" => tr!("Monde importé", "World imported"),
        "export_world" => tr!("Monde exporté", "World exported"),
        "import_modpack" | "import_mrpack_data" => {
            tr!("Modpack importé", "Modpack imported")
        }
        "accept_eula" => tr!("EULA acceptée", "EULA accepted"),
        "pin_backup" => tr!("Sauvegarde épinglée", "Backup pinned"),
        "set_backup_policy" => tr!("Rotation des sauvegardes", "Backup rotation"),
        "run_task" => tr!("Tâche planifiée lancée", "Scheduled task run"),
        "set_content_enabled" => tr!("Mod activé ou désactivé", "Mod turned on or off"),
        "add_content_file" => tr!("Mod ajouté", "Mod added"),
        "rollback_content" => tr!("Mod remis à sa version d'avant", "Mod rolled back"),
        "set_cpu_cores" => tr!("Cœurs du processeur", "CPU cores"),
        "install_java" => tr!("Java installé", "Java installed"),
        "configure_hytale" | "hytale_login" => tr!("Réglage Hytale", "Hytale setting"),
        "update_hytale" | "update_horizon" => tr!("Mise à jour du jeu", "Game update"),
        "prepare_migration" => tr!("Copie vers un autre PC", "Copy to another PC"),
        "release_migration" => tr!("Fin de copie vers un autre PC", "Copy to another PC done"),
        "connection" => tr!("Connexion distante", "Remote connection"),
        "new_code" => tr!("Code d'accès créé", "Access code created"),
        "revoke_code" => tr!("Code d'accès révoqué", "Access code revoked"),
        "set_code_role" => tr!("Rôle d'un code changé", "Code role changed"),
        "host_settings" => tr!("Accès à distance modifié", "Remote access changed"),
        "global_settings" => tr!("Paramètres de MCSM modifiés", "MCSM settings changed"),
        _ => return op.to_owned(),
    };
    label.to_owned()
}

/// Résumé lisible d'une entrée, pour la CLI : « 2026-12-14 21:04  Ce PC  Arrêt  survie ».
#[must_use]
pub fn line(entry: &Entry) -> String {
    let when = crate::players::local_time(entry.at);
    let result = entry
        .error
        .as_ref()
        .map_or_else(String::new, |e| format!("  ✖ {e}"));
    format!(
        "{when}  {}  {}  {}  {}{result}",
        entry.origin.label(),
        op_label(&entry.op),
        entry.server.as_deref().unwrap_or("—"),
        entry.detail
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        (dir, file)
    }

    fn remote() -> Origin {
        Origin::Remote {
            code: Some("téléphone de Paul".into()),
            role: Some(Role::Operator),
            ip: "192.168.1.20".into(),
        }
    }

    #[test]
    fn an_action_is_written_with_its_origin_and_read_back_newest_first() {
        let (_dir, file) = temp();
        let first = Entry::now(Origin::Local, "start_server", Some("survie"), "");
        let mut second = Entry::now(remote(), "stop_server", Some("survie"), "");
        second.at = first.at + 1;
        record_at(&file, &first);
        record_at(&file, &second);
        let read = read_at(&file, &Query::default());
        assert_eq!(read, vec![second, first]);
    }

    #[test]
    fn reads_are_not_logged_but_changes_are() {
        let read = Request::ListServers;
        assert!(describe(&read).is_none());
        let stop = Request::StopServer {
            server: "survie".into(),
        };
        let d = describe(&stop).unwrap();
        assert_eq!(
            (d.op.as_str(), d.server.as_deref()),
            ("stop_server", Some("survie"))
        );
    }

    #[test]
    fn no_secret_or_file_content_reaches_the_log() {
        let props = Request::SetProperties {
            server: "s".into(),
            properties: [("rcon.password".to_owned(), "hunter2".to_owned())].into(),
        };
        let command = Request::SendCommand {
            server: "s".into(),
            command: "login motdepasse".into(),
            no_wait: false,
        };
        let file = Request::WriteFile {
            server: "s".into(),
            path: "config/bot.toml".into(),
            content: "token = \"abc\"".into(),
        };
        for req in [props, command, file] {
            let text = serde_json::to_string(&describe(&req).unwrap().entry(Origin::Cli, &Ok(())))
                .unwrap();
            for secret in ["hunter2", "motdepasse", "abc"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }

    #[test]
    fn changed_settings_are_named_without_their_values() {
        let before = serde_json::json!({"language": "fr", "token": "abc", "port": 1});
        let after = serde_json::json!({"language": "en", "token": "xyz", "port": 1, "new": true});
        assert_eq!(changed_keys(&before, &after), "language, new, token");
    }

    #[test]
    fn a_webhook_url_given_as_a_value_is_masked() {
        let d = summarize(
            "url",
            &Value::String("https://discord.com/api/webhooks/1/x".into()),
        );
        assert_eq!(d.as_deref(), Some("url=•••"));
    }

    #[test]
    fn a_failed_action_keeps_its_error_on_one_line() {
        let entry = Entry::now(Origin::Claude, "start_server", Some("s"), "")
            .result::<()>(&Err(crate::Error::Invalid("port pris\nligne 2".into())));
        assert!(!entry.ok);
        assert!(!entry.error.unwrap().contains('\n'));
    }

    #[test]
    fn lines_written_from_many_threads_never_mix() {
        let (_dir, file) = temp();
        // Pas de nettoyage pendant le test : il réécrit le fichier.
        LAST_PRUNE.store(jiff::Timestamp::now().as_second(), Ordering::Relaxed);
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let file = file.clone();
                std::thread::spawn(move || {
                    for i in 0..50 {
                        let detail = format!("{t}-{i}-{}", "x".repeat(150));
                        record_at(
                            &file,
                            &Entry::now(Origin::Cli, "backup", Some("s"), &detail),
                        );
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().count(), 400);
        assert!(
            text.lines()
                .all(|l| serde_json::from_str::<Entry>(l).is_ok())
        );
    }

    #[test]
    fn no_line_is_lost_while_the_log_is_being_pruned() {
        let (_dir, file) = temp();
        LAST_PRUNE.store(jiff::Timestamp::now().as_second(), Ordering::Relaxed);
        record_at(&file, &Entry::now(Origin::Cli, "backup", None, "départ"));
        let start = std::sync::Arc::new(std::sync::Barrier::new(9));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pruner = {
            let (file, stop, start) = (
                file.clone(),
                std::sync::Arc::clone(&stop),
                std::sync::Arc::clone(&start),
            );
            std::thread::spawn(move || {
                start.wait();
                while !stop.load(Ordering::Relaxed) {
                    prune(&file, jiff::Timestamp::now().as_second());
                }
            })
        };
        let writers: Vec<_> = (0..8)
            .map(|t| {
                let (file, start) = (file.clone(), std::sync::Arc::clone(&start));
                std::thread::spawn(move || {
                    start.wait();
                    for i in 0..300 {
                        record_at(
                            &file,
                            &Entry::now(Origin::Cli, "backup", None, &format!("{t}-{i}")),
                        );
                        std::thread::sleep(std::time::Duration::from_micros(100));
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        pruner.join().unwrap();
        let count = std::fs::read_to_string(&file).unwrap().lines().count();
        assert_eq!(count, 2401, "lignes perdues pendant le nettoyage");
    }

    #[test]
    fn old_entries_are_dropped_and_size_stays_capped() {
        let (_dir, file) = temp();
        let now = jiff::Timestamp::now().as_second();
        let mut old = Entry::now(Origin::Local, "backup", None, "");
        old.at = now - MAX_AGE_SECS - 10;
        let recent = Entry::now(Origin::Local, "stop_server", None, "");
        let mut text = String::new();
        for e in [&old, &recent] {
            text.push_str(&serde_json::to_string(e).unwrap());
            text.push('\n');
        }
        std::fs::write(&file, text).unwrap();
        prune(&file, now);
        assert_eq!(read_at(&file, &Query::default()), vec![recent]);

        let big = Entry::now(Origin::Local, "backup", None, &"y".repeat(DETAIL_MAX));
        let line = serde_json::to_string(&big).unwrap() + "\n";
        let count = usize::try_from(MAX_BYTES).unwrap() / line.len() + 10;
        std::fs::write(&file, line.repeat(count)).unwrap();
        prune(&file, now);
        let size = std::fs::metadata(&file).unwrap().len();
        assert!(size <= KEEP_BYTES, "{size}");
        assert!(size > KEEP_BYTES - 1024, "{size}");
    }

    #[test]
    fn a_hand_edited_file_still_shows_its_readable_lines() {
        let (_dir, file) = temp();
        let good = Entry::now(Origin::Schedule, "restart_server", Some("s"), "");
        let text = format!(
            "pas du json\n{}\n{{\"at\":\"x\"}}\n",
            serde_json::to_string(&good).unwrap()
        );
        std::fs::write(&file, text).unwrap();
        assert_eq!(read_at(&file, &Query::default()), vec![good]);
    }

    #[test]
    fn filters_and_pages_apply() {
        let (_dir, file) = temp();
        for i in 0..5 {
            let mut e = Entry::now(Origin::Local, "backup", Some("a"), &i.to_string());
            e.at += i;
            record_at(&file, &e);
            let mut r = Entry::now(remote(), "stop_server", Some("b"), "");
            r.at += i;
            record_at(&file, &r);
        }
        let only_a = Query {
            server: Some("a".into()),
            ..Query::default()
        };
        assert_eq!(read_at(&file, &only_a).len(), 5);
        let remote_only = Query {
            origin: Some("remote".into()),
            ..Query::default()
        };
        assert!(
            read_at(&file, &remote_only)
                .iter()
                .all(|e| e.op == "stop_server")
        );
        let page = Query {
            server: Some("a".into()),
            offset: 1,
            limit: Some(2),
            ..Query::default()
        };
        let details: Vec<String> = read_at(&file, &page)
            .into_iter()
            .map(|e| e.detail)
            .collect();
        assert_eq!(details, ["3", "2"]);
    }
}
