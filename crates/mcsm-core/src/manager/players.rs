//! Présence et modération des joueurs.

use super::{Manager, is_hytale, lock, player_lists};
use crate::players::{PlayerAction, PlayerEvent, PlayerOverview, PlayerStats};
use crate::{Error, Result, tr, trf};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

const HISTORY_LIMIT: usize = 200;
const MAX_PLAYERS: usize = 10_000;
/// Bilans gardés par serveur : au-delà, les joueurs venus le moins récemment sont oubliés.
const STATS_LIMIT: usize = 5_000;

/// Le suivi en mémoire appartient au processus. Le superviseur regroupe les écritures
/// au lieu de bloquer la lecture de stdout à chaque connexion.
#[derive(Debug, Default)]
pub(super) struct Players {
    pub(super) online: BTreeSet<String>,
    history: VecDeque<PlayerEvent>,
    dirty: bool,
    file: Option<PathBuf>,
    /// Bilans par pseudo en minuscules.
    stats: BTreeMap<String, PlayerStats>,
    /// Début de la session en cours, par pseudo connecté.
    since: HashMap<String, i64>,
    stats_dirty: bool,
    stats_file: Option<PathBuf>,
}

fn load_stats(path: &Path) -> Result<BTreeMap<String, PlayerStats>> {
    let label = tr!("bilan des joueurs", "player summary");
    let bytes = match crate::files::read_regular(path, label) {
        Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BTreeMap::new());
        }
        other => other?,
    };
    let list: Vec<PlayerStats> = serde_json::from_slice(&bytes).map_err(|source| Error::Json {
        context: label.into(),
        source,
    })?;
    Ok(list
        .into_iter()
        .filter(|s| crate::logparse::is_player_name(&s.name))
        .take(STATS_LIMIT)
        .map(|s| (s.name.to_ascii_lowercase(), s))
        .collect())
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
            let now = jiff::Timestamp::now().as_second();
            self.since.insert(name.clone(), now);
            let stats = self.stats_for(&name, now);
            stats.sessions = stats.sessions.saturating_add(1);
            stats.last = now;
            self.record(name, true);
        }
    }

    pub(super) fn leave(&mut self, name: String) {
        if self.online.remove(&name) {
            self.close_session(&name);
            self.record(name, false);
        }
    }

    /// Minecraft annonce l'UUID d'un joueur juste avant son arrivée.
    pub(super) fn identify(&mut self, name: &str, uuid: String) {
        let now = jiff::Timestamp::now().as_second();
        let stats = self.stats_for(name, now);
        if stats.uuid != uuid {
            stats.uuid = uuid;
            self.stats_dirty = true;
        }
    }

    /// Bilan d'un joueur, créé au besoin (le moins récent est oublié au-delà de la limite).
    fn stats_for(&mut self, name: &str, now: i64) -> &mut PlayerStats {
        let key = name.to_ascii_lowercase();
        if !self.stats.contains_key(&key) && self.stats.len() >= STATS_LIMIT {
            let oldest = self
                .stats
                .iter()
                .min_by_key(|(_, s)| s.last)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                self.stats.remove(&oldest);
            }
        }
        self.stats_dirty = true;
        let stats = self.stats.entry(key).or_insert_with(|| PlayerStats {
            name: name.to_owned(),
            first: now,
            last: now,
            ..PlayerStats::default()
        });
        // Garder la casse de la dernière connexion.
        name.clone_into(&mut stats.name);
        stats
    }

    fn close_session(&mut self, name: &str) {
        let now = jiff::Timestamp::now().as_second();
        let start = self.since.remove(name).unwrap_or(now);
        let played = u64::try_from(now.saturating_sub(start)).unwrap_or(0);
        let stats = self.stats_for(name, now);
        stats.total_secs = stats.total_secs.saturating_add(played);
        stats.last = now;
    }

    /// Bilans, plus récents d'abord.
    pub(super) fn summary(&self) -> Vec<PlayerStats> {
        let mut list: Vec<PlayerStats> = self.stats.values().cloned().collect();
        list.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.name.cmp(&b.name)));
        list
    }

    /// Pseudo exact et UUID d'un joueur déjà vu (pseudo comparé sans la casse).
    pub(super) fn known(&self, name: &str) -> Option<(String, String)> {
        self.stats
            .get(&name.to_ascii_lowercase())
            .filter(|s| !s.uuid.is_empty())
            .map(|s| (s.name.clone(), s.uuid.clone()))
    }

    pub(super) fn disconnect_all(&mut self) {
        // Le jeu peut disparaître sans annoncer le départ de ses derniers joueurs.
        for name in std::mem::take(&mut self.online)
            .into_iter()
            .take(HISTORY_LIMIT)
        {
            self.close_session(&name);
            self.record(name, false);
        }
        self.since.clear();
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

    /// Fichiers à écrire : historique et bilans, chacun s'il a changé.
    pub(super) fn pending_write(&mut self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        if self.dirty
            && let Some(file) = &self.file
            && let Ok(bytes) = serde_json::to_vec(&self.history)
        {
            out.push((file.clone(), bytes));
            self.dirty = false;
        }
        if self.stats_dirty
            && let Some(file) = &self.stats_file
            && let Ok(bytes) = serde_json::to_vec(&self.summary())
        {
            out.push((file.clone(), bytes));
            self.stats_dirty = false;
        }
        out
    }
}

impl Manager {
    /// Écrit une commande de modération. Le jeu en indique le résultat dans la console.
    ///
    /// # Errors
    /// Serveur inconnu ou arrêté, pseudo invalide ou écriture impossible.
    pub fn player_action(&self, key: &str, action: PlayerAction, name: &str) -> Result<()> {
        let (id, entry) = self.entry(key)?;
        if !self.state(&id).is_alive() {
            return self.offline_player_action(&id, &entry, action, name);
        }
        let game = entry.config.flavor.kind().game();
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
        let stats_file = self.player_stats_path(dir);
        let mut players = Players::default();
        // Un fichier illisible ne bloque pas le démarrage et n'est pas écrasé.
        match load_history(&file) {
            Ok(history) => {
                players.history = history;
                players.file = Some(file);
            }
            Err(e) => lock(&self.warnings).push(trf!(
                "Historique des joueurs conservé en mémoire seulement : {e}",
                "Player history kept in memory only: {e}"
            )),
        }
        match load_stats(&stats_file) {
            Ok(stats) => {
                players.stats = stats;
                players.stats_file = Some(stats_file);
            }
            Err(e) => lock(&self.warnings).push(trf!(
                "Bilan des joueurs conservé en mémoire seulement : {e}",
                "Player summary kept in memory only: {e}"
            )),
        }
        players
    }

    pub(super) fn player_stats_path(&self, dir: &Path) -> PathBuf {
        let history = self.player_history_path(dir);
        let name = history
            .file_name()
            .map(|n| {
                n.to_string_lossy()
                    .replacen("players-", "players-stats-", 1)
            })
            .unwrap_or_default();
        history.with_file_name(name)
    }

    /// Bilans des joueurs et listes du serveur (Minecraft).
    ///
    /// # Errors
    /// Serveur inconnu.
    pub fn player_overview(&self, key: &str) -> Result<PlayerOverview> {
        let (id, entry) = self.entry(key)?;
        let stats = self
            .read_runtime(&id, |rt| {
                (rt.players.stats_file.is_some() || !rt.players.stats.is_empty())
                    .then(|| rt.players.summary())
            })
            .map_or_else(
                || {
                    load_stats(&self.player_stats_path(&entry.dir)).map(|s| {
                        Players {
                            stats: s,
                            ..Players::default()
                        }
                        .summary()
                    })
                },
                Ok,
            )
            .unwrap_or_default();
        let (lists, lists_error) = if is_hytale(&entry) {
            (crate::players::PlayerLists::default(), None)
        } else {
            match player_lists::read(&entry.dir) {
                Ok(mut lists) => {
                    // Horizon réécrit `server.properties` à partir de `server.toml`.
                    if matches!(entry.config.flavor, crate::model::Flavor::Horizon { .. }) {
                        lists.whitelist_enabled =
                            super::config::read_config(&entry.dir, crate::horizon::SETTINGS_FILE)
                                .ok()
                                .and_then(|t| crate::horizon::read_settings_file(&t).ok())
                                .and_then(|m| m.get("server")?.get("whitelist")?.as_bool());
                    }
                    (lists, None)
                }
                Err(e) => (crate::players::PlayerLists::default(), Some(e.to_string())),
            }
        };
        Ok(PlayerOverview {
            stats,
            lists,
            lists_error,
        })
    }

    /// Serveur Minecraft arrêté : modifie directement ses fichiers de listes. L'UUID d'un
    /// joueur à ajouter vient de son bilan, sinon de Mojang (serveur en mode en ligne).
    fn offline_player_action(
        &self,
        id: &crate::model::ServerId,
        entry: &crate::registry::Entry,
        action: PlayerAction,
        name: &str,
    ) -> Result<()> {
        if is_hytale(entry) {
            return Err(Error::Invalid(
                tr!(
                    "Hytale : démarre le serveur pour gérer les joueurs",
                    "Hytale: start the server to manage players"
                )
                .into(),
            ));
        }
        self.ensure_not_restoring(id)?;
        if action.requires_name() && !crate::logparse::is_player_name(name) {
            return Err(Error::Invalid(
                tr!("Pseudo de joueur invalide.", "Invalid player name.").into(),
            ));
        }
        if let crate::model::Flavor::Horizon { tag, .. } = &entry.config.flavor {
            // Horizon modifie lui-même ses fichiers (et `server.toml` pour la liste blanche),
            // avec sa propre recherche de compte chez Mojang.
            let args: Vec<&str> = match action {
                PlayerAction::Kick => {
                    return Err(Error::Invalid(
                        tr!(
                            "le serveur est arrêté : personne à expulser",
                            "the server is stopped: nobody to kick"
                        )
                        .into(),
                    ));
                }
                PlayerAction::Op => vec!["op", name],
                PlayerAction::Deop => vec!["deop", name],
                PlayerAction::WhitelistAdd => vec!["whitelist", "add", name],
                PlayerAction::WhitelistRemove => vec!["whitelist", "remove", name],
                PlayerAction::WhitelistOn => vec!["whitelist", "on"],
                PlayerAction::WhitelistOff => vec!["whitelist", "off"],
                PlayerAction::Ban => vec!["ban", name],
                PlayerAction::Unban => vec!["pardon", name],
            };
            crate::horizon::Toolkit::new(&self.paths.data_dir).server(tag, &entry.dir, &args)?;
            self.notify();
            return Ok(());
        }
        let (name, uuid) = if player_lists::needs_uuid(action) {
            self.player_uuid(id, entry, name)?
        } else {
            (name.to_owned(), String::new())
        };
        // Une écriture à la fois : deux joueurs ajoutés ensemble sont gardés tous les deux.
        let turn = lock(&self.config_writes);
        player_lists::apply(&entry.dir, action, &name, &uuid)?;
        drop(turn);
        self.notify();
        Ok(())
    }

    /// Pseudo exact et UUID : bilan du joueur, sinon API Mojang si le serveur vérifie les
    /// comptes (`online-mode`). Un serveur hors ligne calcule ses UUID autrement.
    fn player_uuid(
        &self,
        id: &crate::model::ServerId,
        entry: &crate::registry::Entry,
        name: &str,
    ) -> Result<(String, String)> {
        let known = self
            .read_runtime(id, |rt| rt.players.known(name))
            .or_else(|| {
                let stats = load_stats(&self.player_stats_path(&entry.dir)).ok()?;
                Players {
                    stats,
                    ..Players::default()
                }
                .known(name)
            });
        if let Some(known) = known {
            return Ok(known);
        }
        let props = crate::properties::Properties::parse(
            &super::config::read_config(&entry.dir, "server.properties").unwrap_or_default(),
        );
        if props
            .get("online-mode")
            .is_some_and(|v| v.trim() == "false")
        {
            return Err(Error::Invalid(trf!(
                "« {name} » ne s'est jamais connecté et le serveur est en mode hors ligne : démarre-le pour l'ajouter",
                "“{name}” has never joined and the server is in offline mode: start it to add them"
            )));
        }
        mojang_profile(name)
    }
}

/// Profil Mojang d'un pseudo : pseudo exact et UUID au format canonique.
fn mojang_profile(name: &str) -> Result<(String, String)> {
    #[derive(serde::Deserialize)]
    struct Profile {
        id: String,
        name: String,
    }
    let unknown = || {
        Error::Invalid(trf!(
            "« {name} » est introuvable chez Mojang",
            "“{name}” was not found at Mojang"
        ))
    };
    let url = format!(
        "https://api.mojang.com/users/profiles/minecraft/{}",
        crate::http::urlencode(name)
    );
    let profile: Profile = crate::http::get_json(&url).map_err(|e| match e {
        // Panne de réseau ou de Mojang : le dire, au lieu d'accuser le nom.
        Error::Http { ref message, .. } if !message.contains("404") => e,
        _ => unknown(),
    })?;
    let hex = profile.id.to_ascii_lowercase();
    let dashed = match (
        hex.get(0..8),
        hex.get(8..12),
        hex.get(12..16),
        hex.get(16..20),
        hex.get(20..32),
    ) {
        (Some(time_low), Some(time_mid), Some(version), Some(variant), Some(node))
            if hex.len() == 32 =>
        {
            format!("{time_low}-{time_mid}-{version}-{variant}-{node}")
        }
        _ => return Err(unknown()),
    };
    let uuid = crate::logparse::canonical_uuid(&dashed).ok_or_else(unknown)?;
    if !crate::logparse::is_player_name(&profile.name) {
        return Err(unknown());
    }
    Ok((profile.name, uuid))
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
    fn summaries_count_sessions_and_time_and_survive_a_restart() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let mut players = m.load_players(&dir);
        players.identify("Alex", "069a79f4-44e9-4726-a5be-fca90e38aaf5".into());
        players.join("Alex".into());
        // Session simulée d'une heure.
        players
            .since
            .insert("Alex".into(), jiff::Timestamp::now().as_second() - 3600);
        players.leave("Alex".into());
        players.join("alex".into());
        players.disconnect_all();
        for (file, bytes) in players.pending_write() {
            crate::fsutil::write_atomic(&file, &bytes, 0o600).unwrap();
        }
        let overview = m.player_overview("test").unwrap();
        let alex = &overview.stats[0];
        assert_eq!((alex.name.as_str(), alex.sessions), ("alex", 2));
        assert!((3600..3700).contains(&alex.total_secs), "{alex:?}");
        assert_eq!(alex.uuid, "069a79f4-44e9-4726-a5be-fca90e38aaf5");
        assert_eq!(alex.total_label(), "1 h 00");
        assert!(overview.lists.supported);
    }

    #[test]
    fn stopped_minecraft_server_lists_are_edited_with_known_uuids() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let mut players = m.load_players(&dir);
        players.identify("Alex", "069a79f4-44e9-4726-a5be-fca90e38aaf5".into());
        players.join("Alex".into());
        players.disconnect_all();
        for (file, bytes) in players.pending_write() {
            crate::fsutil::write_atomic(&file, &bytes, 0o600).unwrap();
        }
        std::fs::write(dir.join("server.properties"), "online-mode=false\n").unwrap();
        // Pseudo comparé sans la casse : la casse enregistrée est conservée.
        m.player_action("test", PlayerAction::WhitelistAdd, "ALEX")
            .unwrap();
        m.player_action("test", PlayerAction::Op, "alex").unwrap();
        m.player_action("test", PlayerAction::WhitelistOn, "")
            .unwrap();
        let lists = m.player_overview("test").unwrap().lists;
        assert_eq!(lists.whitelist[0].name, "Alex");
        assert_eq!(
            lists.whitelist[0].uuid,
            "069a79f4-44e9-4726-a5be-fca90e38aaf5"
        );
        assert_eq!(lists.ops[0].name, "Alex");
        assert_eq!(lists.whitelist_enabled, Some(true));
        // Jamais vu et serveur hors ligne : pas d'UUID inventé, rien d'écrit.
        assert!(
            m.player_action("test", PlayerAction::Ban, "Inconnu")
                .is_err()
        );
        assert_eq!(m.player_overview("test").unwrap().lists.banned, []);
        assert!(
            m.player_action("test", PlayerAction::WhitelistAdd, "a b")
                .is_err()
        );
        m.player_action("test", PlayerAction::WhitelistRemove, "alex")
            .unwrap();
        assert_eq!(m.player_overview("test").unwrap().lists.whitelist, []);
    }

    #[test]
    fn stopped_hytale_server_is_not_edited_offline() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        lock(&m.registry)
            .get_mut(&ServerId::from("test"))
            .unwrap()
            .config
            .flavor = crate::model::Flavor::Hytale {
            patchline: crate::model::Patchline::Release,
        };
        assert!(
            m.player_action("test", PlayerAction::WhitelistOff, "")
                .is_err()
        );
        let overview = m.player_overview("test").unwrap();
        assert!(!overview.lists.supported);
        assert!(
            !dir.join("server.properties").exists()
                || !std::fs::read_to_string(dir.join("server.properties"))
                    .unwrap()
                    .contains("white-list")
        );
    }

    #[test]
    fn history_keeps_only_recent_events_and_isolated_server_files() {
        let (_root, m, dir) = crate::manager::tests::test_server();
        let mut players = m.load_players(&dir);
        for i in 0..500 {
            let name = format!("Player{i}");
            players.join(name.clone());
            players.leave(name);
        }
        let (file, bytes) = players.pending_write().into_iter().next().unwrap();
        assert_eq!(players.pending_write(), []);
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
        let (file, bytes) = players.pending_write().into_iter().next().unwrap();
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
