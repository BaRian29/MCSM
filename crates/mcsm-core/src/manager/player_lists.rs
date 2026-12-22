//! Listes Minecraft (liste blanche, opérateurs, bannis) : lecture, et modification directe
//! des fichiers quand le serveur est arrêté (en marche, il les réécrit lui-même : on passe
//! alors par les commandes de la console).

use std::path::Path;

use serde_json::{Map, Value, json};

use super::config::{read_config, write_config};
use crate::error::{Error, Result};
use crate::players::{ListEntry, PlayerAction, PlayerLists};
use crate::properties::Properties;
use crate::{tr, trf};

pub(super) const WHITELIST: &str = "whitelist.json";
pub(super) const OPS: &str = "ops.json";
pub(super) const BANNED: &str = "banned-players.json";
pub(super) const BANNED_IPS: &str = "banned-ips.json";

/// Entrées d'un fichier de liste. Absent ou vide : aucune. Illisible : erreur, et le fichier
/// n'est jamais réécrit (le jeu ou l'utilisateur pourrait y tenir des données).
fn read_array(dir: &Path, file: &str) -> Result<Vec<Value>> {
    let text = read_config(dir, file)?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match serde_json::from_str(&text) {
        Ok(Value::Array(items)) => Ok(items),
        _ => Err(Error::Invalid(trf!(
            "{file} illisible : corrige-le ou supprime-le avant de le modifier",
            "{file} is unreadable: fix or delete it before changing it"
        ))),
    }
}

fn text(item: &Value, key: &str) -> String {
    item.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn entries(
    dir: &Path,
    file: &str,
    key: &str,
    detail: impl Fn(&Value) -> String,
) -> Result<Vec<ListEntry>> {
    Ok(read_array(dir, file)?
        .iter()
        .map(|item| ListEntry {
            name: text(item, key),
            uuid: text(item, "uuid"),
            detail: detail(item),
        })
        .collect())
}

/// Listes d'un serveur Minecraft.
pub(super) fn read(dir: &Path) -> Result<PlayerLists> {
    let props = Properties::parse(&read_config(dir, "server.properties")?);
    let reason = |item: &Value| text(item, "reason");
    Ok(PlayerLists {
        supported: true,
        whitelist_enabled: props.get("white-list").map(|v| v.trim() == "true"),
        whitelist: entries(dir, WHITELIST, "name", |_| String::new())?,
        ops: entries(dir, OPS, "name", |item| {
            item.get("level")
                .and_then(Value::as_u64)
                .map(|l| trf!("niveau {l}", "level {l}"))
                .unwrap_or_default()
        })?,
        banned: entries(dir, BANNED, "name", reason)?,
        banned_ips: entries(dir, BANNED_IPS, "ip", reason)?,
    })
}

/// L'action a-t-elle besoin de l'UUID du joueur (ajout dans une liste) ?
pub(super) const fn needs_uuid(action: PlayerAction) -> bool {
    action.adds_entry()
}

fn same_player(item: &Value, name: &str, uuid: &str) -> bool {
    text(item, "name").eq_ignore_ascii_case(name)
        || (!uuid.is_empty() && text(item, "uuid").eq_ignore_ascii_case(uuid))
}

fn write_array(dir: &Path, file: &str, items: &[Value]) -> Result<()> {
    let mut text = serde_json::to_string_pretty(items).map_err(|source| Error::Json {
        context: file.to_owned(),
        source,
    })?;
    text.push('\n');
    write_config(dir, file, &text)
}

fn add(dir: &Path, file: &str, name: &str, uuid: &str, entry: Value) -> Result<()> {
    let mut items = read_array(dir, file)?;
    if !items.iter().any(|item| same_player(item, name, uuid)) {
        items.push(entry);
        write_array(dir, file, &items)?;
    }
    Ok(())
}

fn remove(dir: &Path, file: &str, name: &str) -> Result<()> {
    let mut items = read_array(dir, file)?;
    let before = items.len();
    items.retain(|item| !same_player(item, name, ""));
    if items.len() == before {
        return Err(Error::Invalid(trf!(
            "« {name} » n'est pas dans {file}",
            "“{name}” is not in {file}"
        )));
    }
    write_array(dir, file, &items)
}

/// Modifie les fichiers d'un serveur Minecraft arrêté. `uuid` est requis pour un ajout
/// (voir [`needs_uuid`]) ; `name` est le pseudo exact.
pub(super) fn apply(dir: &Path, action: PlayerAction, name: &str, uuid: &str) -> Result<()> {
    let props = || Properties::parse(&read_config(dir, "server.properties").unwrap_or_default());
    match action {
        PlayerAction::Kick => Err(Error::Invalid(
            tr!(
                "le serveur est arrêté : personne à expulser",
                "the server is stopped: nobody to kick"
            )
            .into(),
        )),
        PlayerAction::WhitelistAdd => add(
            dir,
            WHITELIST,
            name,
            uuid,
            json!({"uuid": uuid, "name": name}),
        ),
        PlayerAction::WhitelistRemove => remove(dir, WHITELIST, name),
        PlayerAction::Op => {
            let level = props()
                .get("op-permission-level")
                .and_then(|l| l.trim().parse::<u8>().ok())
                .filter(|l| (1..=4).contains(l))
                .unwrap_or(4);
            add(
                dir,
                OPS,
                name,
                uuid,
                json!({"uuid": uuid, "name": name, "level": level, "bypassesPlayerLimit": false}),
            )
        }
        PlayerAction::Deop => remove(dir, OPS, name),
        PlayerAction::Ban => {
            let created = jiff::ZonedDateTime::now()
                .strftime("%Y-%m-%d %H:%M:%S %z")
                .to_string();
            let mut entry = Map::new();
            entry.insert("uuid".into(), uuid.into());
            entry.insert("name".into(), name.into());
            entry.insert("created".into(), created.into());
            entry.insert("source".into(), "MCSM".into());
            entry.insert("expires".into(), "forever".into());
            entry.insert("reason".into(), "Banned by an operator.".into());
            add(dir, BANNED, name, uuid, Value::Object(entry))
        }
        PlayerAction::Unban => remove(dir, BANNED, name),
        PlayerAction::WhitelistOn | PlayerAction::WhitelistOff => {
            // Un fichier illisible n'est pas remplacé par un fichier presque vide.
            let mut props = Properties::parse(&read_config(dir, "server.properties")?);
            let on = action == PlayerAction::WhitelistOn;
            props.set("white-list", if on { "true" } else { "false" });
            write_config(dir, "server.properties", &props.render())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "069a79f4-44e9-4726-a5be-fca90e38aaf5";

    fn names(entries: &[ListEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn offline_edits_keep_existing_entries_and_are_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(
            dir.join(WHITELIST),
            r#"[{"uuid":"11111111-2222-3333-4444-555555555555","name":"Alex","extra":1}]"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("server.properties"),
            "motd=salut\nop-permission-level=3\n",
        )
        .unwrap();
        apply(dir, PlayerAction::WhitelistAdd, "Notch", UUID).unwrap();
        apply(dir, PlayerAction::WhitelistAdd, "notch", UUID).unwrap();
        apply(dir, PlayerAction::Op, "Notch", UUID).unwrap();
        apply(dir, PlayerAction::Ban, "Griefer", UUID).unwrap();
        apply(dir, PlayerAction::WhitelistOn, "", "").unwrap();
        let lists = read(dir).unwrap();
        assert_eq!(names(&lists.whitelist), ["Alex", "Notch"]);
        assert_eq!(lists.ops[0].detail, trf!("niveau {}", "level {}", 3));
        assert_eq!(names(&lists.banned), ["Griefer"]);
        assert_eq!(lists.whitelist_enabled, Some(true));
        let raw = std::fs::read_to_string(dir.join(WHITELIST)).unwrap();
        assert!(raw.contains("\"extra\": 1"), "{raw}");
        assert!(
            std::fs::read_to_string(dir.join("server.properties"))
                .unwrap()
                .contains("motd=salut")
        );

        apply(dir, PlayerAction::WhitelistRemove, "NOTCH", "").unwrap();
        apply(dir, PlayerAction::Deop, "Notch", "").unwrap();
        apply(dir, PlayerAction::Unban, "griefer", "").unwrap();
        assert!(apply(dir, PlayerAction::Unban, "griefer", "").is_err());
        assert!(apply(dir, PlayerAction::Kick, "Alex", "").is_err());
        let lists = read(dir).unwrap();
        assert_eq!(names(&lists.whitelist), ["Alex"]);
        assert!(lists.ops.is_empty() && lists.banned.is_empty());
    }

    #[test]
    fn unreadable_or_linked_list_is_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join(OPS), "{ pas du json").unwrap();
        assert!(apply(dir, PlayerAction::Op, "Notch", UUID).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(OPS)).unwrap(),
            "{ pas du json"
        );
        assert!(read(dir).is_err());
        let outside = tmp.path().join("ailleurs.json");
        std::fs::write(&outside, "[]").unwrap();
        std::fs::remove_file(dir.join(OPS)).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join(BANNED)).unwrap();
        assert!(apply(dir, PlayerAction::Ban, "Notch", UUID).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "[]");
    }

    /// Un `server.properties` pas en UTF-8 était remplacé par la seule ligne `white-list`.
    #[test]
    fn whitelist_switch_never_replaces_unreadable_properties() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("server.properties");
        let old = b"motd=\xe9t\xe9\nserver-port=25570\n";
        std::fs::write(&file, old).unwrap();
        assert!(apply(tmp.path(), PlayerAction::WhitelistOn, "", "").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), old);
        std::fs::remove_file(&file).unwrap();
        apply(tmp.path(), PlayerAction::WhitelistOn, "", "").unwrap();
    }
}
