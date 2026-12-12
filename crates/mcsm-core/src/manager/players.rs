//! Présence et modération des joueurs.

use super::{Manager, lock};
use crate::players::{PlayerAction, PlayerEvent};
use crate::{Error, Result, tr, trf};
use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

const HISTORY_LIMIT: usize = 200;
const MAX_PLAYERS: usize = 10_000;

/// Le suivi en mémoire appartient au processus. Le superviseur regroupe les écritures
/// au lieu de bloquer la lecture de stdout à chaque connexion.
#[derive(Debug, Default)]
pub(super) struct Players {
    pub(super) online: BTreeSet<String>,
    history: VecDeque<PlayerEvent>,
    dirty: bool,
    file: Option<PathBuf>,
}

fn load_history(path: &Path) -> Result<VecDeque<PlayerEvent>> {
    let bytes =
        match crate::files::read_regular(path, tr!("historique des joueurs", "player history")) {
            Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                return Ok(VecDeque::new());
            }
            other => other?,
        };
    let mut events: VecDeque<PlayerEvent> =
        serde_json::from_slice(&bytes).map_err(|source| Error::Json {
            context: tr!("historique des joueurs", "player history").into(),
            source,
        })?;
    events.truncate(HISTORY_LIMIT);
    events.retain(|e| crate::logparse::is_player_name(&e.name));
    Ok(events)
}

impl Players {
    pub(super) fn join(&mut self, name: String) {
        // Un changement de monde Hytale peut répéter l'entrée d'un joueur déjà connecté.
        if self.online.len() < MAX_PLAYERS && self.online.insert(name.clone()) {
            self.record(name, true);
        }
    }

    pub(super) fn leave(&mut self, name: String) {
        if self.online.remove(&name) {
            self.record(name, false);
        }
    }

    pub(super) fn disconnect_all(&mut self) {
        // Le jeu peut disparaître sans annoncer le départ de ses derniers joueurs.
        for name in std::mem::take(&mut self.online)
            .into_iter()
            .take(HISTORY_LIMIT)
        {
            self.record(name, false);
        }
    }

    fn record(&mut self, name: String, joined: bool) {
        self.history.push_front(PlayerEvent {
            name,
            joined,
            at: jiff::Timestamp::now().as_second(),
        });
        self.history.truncate(HISTORY_LIMIT);
        self.dirty = true;
    }

    pub(super) fn pending_write(&mut self) -> Option<(PathBuf, Vec<u8>)> {
        if !self.dirty {
            return None;
        }
        let file = self.file.as_ref()?;
        let bytes = serde_json::to_vec(&self.history).ok()?;
        self.dirty = false;
        Some((file.clone(), bytes))
    }
}

impl Manager {
    /// Écrit une commande de modération. Le jeu en indique le résultat dans la console.
    ///
    /// # Errors
    /// Serveur inconnu ou arrêté, pseudo invalide ou écriture impossible.
    pub fn player_action(&self, key: &str, action: PlayerAction, name: &str) -> Result<()> {
        let game = lock(&self.registry)
            .resolve(key)?
            .1
            .config
            .flavor
            .kind()
            .game();
        self.send_command(key, &action.command(game, name)?)
    }

    /// Les 200 derniers événements du serveur, du plus récent au plus ancien.
    ///
    /// # Errors
    /// Serveur inconnu ou historique illisible.
    pub fn player_history(&self, key: &str) -> Result<Vec<PlayerEvent>> {
        let (id, dir) = lock(&self.registry)
            .resolve(key)
            .map(|(id, entry)| (id.clone(), entry.dir.clone()))?;
        if let Some(history) = self.read_runtime(&id, |rt| {
            let players = &rt.players;
            (players.file.is_some() || !players.history.is_empty())
                .then(|| players.history.iter().cloned().collect())
        }) {
            return Ok(history);
        }
        Ok(load_history(&self.player_history_path(&dir))?.into())
    }

    // Deux imports peuvent avoir le même nom de dossier, et leur identifiant dépend
    // de l'ordre du scan. On indexe donc le journal privé par chemin complet.
    pub(super) fn player_history_path(&self, dir: &Path) -> PathBuf {
        use sha2::{Digest as _, Sha256};
        let hash = crate::http::to_hex(&Sha256::digest(dir.as_os_str().as_encoded_bytes()));
        self.paths.data_dir.join(format!("players-{hash}.json"))
    }

    pub(super) fn load_players(&self, dir: &Path) -> Players {
        let file = self.player_history_path(dir);
        match load_history(&file) {
            Ok(history) => Players {
                history,
                file: Some(file),
                ..Players::default()
            },
            Err(e) => {
                // Un journal illisible ne bloque pas le démarrage et n'est pas écrasé.
                lock(&self.warnings).push(trf!(
                    "Historique des joueurs conservé en mémoire seulement : {e}",
                    "Player history kept in memory only: {e}"
                ));
                Players::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RunState, ServerId};
    use std::io::Read as _;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Duration;

    #[test]
    fn history_keeps_only_recent_events_and_isolated_server_files() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let mut players = m.load_players(&dir);
        for i in 0..500 {
            let name = format!("Player{i}");
            players.join(name.clone());
            players.leave(name);
        }
        let (file, bytes) = players.pending_write().unwrap();
        assert!(players.pending_write().is_none());
        crate::fsutil::write_atomic(&file, &bytes, 0o600).unwrap();
        let saved = m.player_history("test").unwrap();
        assert_eq!(saved.len(), 200);
        assert_eq!(saved.first().unwrap().name, "Player499");
        assert_eq!(saved.last().unwrap().name, "Player400");
        assert!(lock(&m.runtimes).is_empty());
        let other = m.paths.data_dir.join("imported/test");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("server.jar"), []).unwrap();
        let imported = m.import_existing(&other, None).unwrap();
        assert_eq!(
            m.player_history(&imported.id.0).unwrap(),
            Vec::<PlayerEvent>::new()
        );
        m.delete("test", true).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn temporary_disk_removal_does_not_erase_history_on_rescan() {
        let (root, m, dir) = crate::manager::tests::test_server();
        let mut players = m.load_players(&dir);
        players.join("Alex".into());
        let (file, bytes) = players.pending_write().unwrap();
        crate::fsutil::write_atomic(&file, &bytes, 0o600).unwrap();
        let offline = root.path().join("offline");
        std::fs::rename(&dir, &offline).unwrap();
        m.rescan();
        assert!(m.player_history("test").is_err());
        std::fs::rename(offline, dir).unwrap();
        m.rescan();
        assert_eq!(
            m.player_history("test").unwrap(),
            Vec::from(players.history)
        );
    }

    #[test]
    fn history_survives_shutdown_without_duplicate_joins_or_missing_departures() {
        let (root, m, dir) = crate::manager::tests::test_server();
        let java = dir.join("fake-java.sh");
        std::fs::write(
            &java,
            r#"#!/bin/sh
echo "Alex joined the game"
echo "Alex joined the game"
echo "Alex left the game"
echo "Alex left the game"
echo "Sam joined the game"
echo 'Done (0.1s)! For help, type "help"'
while read -r line; do [ "$line" = stop ] && exit 0; done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
        lock(&m.registry)
            .get_mut(&ServerId::from("test"))
            .unwrap()
            .config
            .java_path = Some(java);
        m.start("test").unwrap();
        let ready = m.wait_ready("test", Duration::from_secs(5)).unwrap();
        let online = m.detail("test").unwrap().summary.players;
        let recent = m.player_history("test").unwrap();
        m.shutdown_all(Duration::from_secs(5));
        assert_eq!(ready, RunState::Running);
        assert_eq!(online, ["Sam"]);
        assert_eq!(recent.len(), 3);
        drop(m);
        let reopened = Manager::load(crate::Paths::rooted(root.path())).unwrap();
        let saved = reopened.player_history("test").unwrap();
        assert_eq!(
            saved
                .iter()
                .map(|event| (event.name.as_str(), event.joined))
                .collect::<Vec<_>>(),
            [
                ("Sam", false),
                ("Sam", true),
                ("Alex", false),
                ("Alex", true)
            ]
        );
        assert!(saved.iter().all(|e| e.at > 0));
    }

    fn console(m: &Manager) -> std::io::PipeReader {
        let rt = m.runtime(&ServerId::from("test"));
        let (reader, writer) = std::io::pipe().unwrap();
        let mut running = lock(&rt);
        running.state = RunState::Running;
        running.stdin = Some(OwnedFd::from(writer).into());
        drop(running);
        reader
    }

    fn commands(m: &Manager, mut reader: std::io::PipeReader) -> String {
        lock(&m.runtime(&ServerId::from("test"))).stdin = None;
        let mut commands = String::new();
        reader.read_to_string(&mut commands).unwrap();
        commands
    }

    #[test]
    fn hytale_uses_its_own_console_syntax_and_allows_offline_uuids() {
        let (_root, m, _dir) = crate::manager::tests::test_server();
        let id = ServerId::from("test");
        lock(&m.registry).get_mut(&id).unwrap().config.flavor = crate::model::Flavor::Hytale {
            patchline: crate::model::Patchline::Release,
        };
        let reader = console(&m);
        let uuid = "00000000-0000-0000-0000-000000000001";
        m.player_action("test", PlayerAction::Op, uuid).unwrap();
        m.player_action("test", PlayerAction::Deop, "Sam").unwrap();
        m.player_action("test", PlayerAction::Unban, "Sam").unwrap();
        m.player_action("test", PlayerAction::WhitelistOn, "")
            .unwrap();
        m.player_action("test", PlayerAction::WhitelistOff, "")
            .unwrap();
        assert_eq!(
            commands(&m, reader),
            format!(
                "op add {uuid}\nop remove Sam\nunban Sam\nwhitelist enable\nwhitelist disable\n"
            )
        );
    }

    #[test]
    fn moderation_targets_one_player_and_writes_one_minecraft_command() {
        let (_root, m, _dir) = crate::manager::tests::test_server();
        let reader = console(&m);
        for invalid in [
            "",
            " ",
            "@a",
            "*",
            "Alex Bob",
            "Alex\nstop",
            "-f",
            "Alex\u{2028}op",
        ] {
            assert!(
                m.player_action("test", PlayerAction::Op, invalid).is_err(),
                "{invalid:?}"
            );
        }
        for action in PlayerAction::ALL {
            let name = if action.requires_name() { ".Alex" } else { "" };
            m.player_action("test", action, name).unwrap();
        }
        assert_eq!(
            commands(&m, reader),
            "kick .Alex\nban .Alex\npardon .Alex\nop .Alex\ndeop .Alex\nwhitelist add .Alex\nwhitelist remove .Alex\nwhitelist on\nwhitelist off\n"
        );
    }
}
