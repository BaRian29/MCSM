//! Analyse des lignes de console Minecraft et Hytale.

/// Événement reconnu dans une ligne de log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Le serveur a fini de démarrer.
    Ready,
    Joined(String),
    Left(String),
    /// Minecraft : identifiant (UUID) annoncé à la connexion d'un joueur.
    Identified {
        name: String,
        uuid: String,
    },
}

/// UUID au format canonique `8-4-4-4-12` (chiffres hexadécimaux), en minuscules.
#[must_use]
pub fn canonical_uuid(text: &str) -> Option<String> {
    let ok = text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    ok.then(|| text.to_ascii_lowercase())
}

/// Partie message d'une ligne `[12:00:00] [Server thread/INFO]: message`.
fn message(line: &str) -> &str {
    // Un message de chat peut lui-même contenir « ]: » suivi d'une fausse connexion.
    let mut prefix = line.trim();
    while let Some((_, rest)) = prefix.strip_prefix('[').and_then(|s| s.split_once(']')) {
        if let Some(msg) = rest.strip_prefix(": ") {
            return msg.trim();
        }
        prefix = rest.trim_start();
    }
    line.trim()
}

/// Pseudo plausible (Java : 3–16 caractères ; Bedrock via Geyser : préfixe `.` ou `*`) :
/// une ligne de chat ou de mod ne fait pas apparaître de faux joueurs.
pub(crate) fn is_player_name(name: &str) -> bool {
    let core = name.strip_prefix(['.', '*']).unwrap_or(name);
    (1..=32).contains(&core.len())
        && !core.starts_with('-')
        && core
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// Hytale annonce l'entrée effective dans un monde puis le départ de l'univers.
/// Quitter un monde seul peut indiquer une téléportation vers un autre monde.
fn hytale_player(line: &str) -> Option<Event> {
    let line = line.trim_start();
    let (first, rest) = line.strip_prefix('[')?.split_once(']')?;
    let (tag, body) = if first.ends_with(" INFO") {
        rest.trim_start().strip_prefix('[')?.split_once(']')?
    } else {
        (first, rest)
    };
    let msg = body.trim_start();
    if tag.starts_with("World|") {
        let (name, _) = msg
            .strip_prefix("Player '")?
            .split_once("' joined world '")?;
        is_player_name(name).then(|| Event::Joined(name.to_owned()))
    } else if tag == "Universe|P" {
        let (name, _) = msg.strip_prefix("Removing player '")?.split_once('\'')?;
        is_player_name(name).then(|| Event::Left(name.to_owned()))
    } else {
        None
    }
}

/// Détecte un événement dans une ligne.
#[must_use]
pub fn parse(line: &str) -> Option<Event> {
    let msg = message(line);
    if (msg.starts_with("Done (") && msg.contains("For help")) || crate::hytale::is_boot_line(line)
    {
        return Some(Event::Ready);
    }
    // Horizon écrit les annonces du jeu comme messages système (« System chat: … ») ; une
    // ligne de chat commence toujours par `<pseudo>`, `[Not Secure]` ou `[pseudo]`.
    let announcement = msg.strip_prefix("System chat: ").unwrap_or(msg);
    let player = |suffix: &str| {
        announcement
            .strip_suffix(suffix)
            .filter(|name| is_player_name(name))
            .map(str::to_owned)
    };
    player(" joined the game")
        .map(Event::Joined)
        .or_else(|| player(" left the game").map(Event::Left))
        .or_else(|| identified(msg))
        .or_else(|| hytale_player(line))
}

/// `UUID of player Steve is 069a79f4-44e9-4726-a5be-fca90e38aaf5` (fil d'authentification).
/// Une ligne de chat commence par `<pseudo>` et ne peut donc pas l'imiter.
fn identified(msg: &str) -> Option<Event> {
    let (name, uuid) = msg.strip_prefix("UUID of player ")?.split_once(" is ")?;
    let uuid = canonical_uuid(uuid.trim())?;
    is_player_name(name).then(|| Event::Identified {
        name: name.to_owned(),
        uuid,
    })
}

/// Niveau de log apparent, pour la coloration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// Devine le niveau d'une ligne.
#[must_use]
pub fn level(line: &str) -> Level {
    if ["/ERROR]", "/FATAL]", "SEVERE]", " ERROR]", "Exception"]
        .iter()
        .any(|m| line.contains(m))
    {
        Level::Error
    } else if line.contains("/WARN]") || line.contains(" WARN]") {
        Level::Warn
    } else {
        Level::Info
    }
}

/// Mémoire résidente (Mio) d'un processus via `/proc/<pid>/status`.
#[must_use]
pub fn rss_mb(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    parse_vmrss_kb(&status).map(|kb| kb / 1024)
}

fn parse_vmrss_kb(status: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizon_system_chat_arrivals_and_departures_are_recognised() {
        // Horizon écrit les annonces du jeu comme des messages système.
        assert_eq!(
            parse("[09:20:01] [Server thread/INFO]: System chat: Steve joined the game"),
            Some(Event::Joined("Steve".into()))
        );
        assert_eq!(
            parse("[09:21:40] [Server thread/INFO]: System chat: Steve left the game"),
            Some(Event::Left("Steve".into()))
        );
        // Un joueur ne peut pas l'imiter depuis le chat.
        for chat in [
            "[09:22:00] [Server thread/INFO]: <Bob> System chat: Steve joined the game",
            "[09:22:00] [Server thread/INFO]: [Not Secure] <Bob> System chat: Alex left the game",
            "[09:22:00] [Server thread/INFO]: [Not Secure] [Bob] System chat: Alex joined the game",
        ] {
            assert_eq!(parse(chat), None, "{chat}");
        }
    }

    #[test]
    fn uuid_announcement_is_recognised_but_never_from_chat() {
        assert_eq!(
            parse(
                "[12:00:00] [User Authenticator #1/INFO]: UUID of player Steve is 069A79F4-44E9-4726-A5BE-FCA90E38AAF5"
            ),
            Some(Event::Identified {
                name: "Steve".into(),
                uuid: "069a79f4-44e9-4726-a5be-fca90e38aaf5".into()
            })
        );
        for chat in [
            "[12:00:01] [Server thread/INFO]: <Bob> UUID of player Admin is 069a79f4-44e9-4726-a5be-fca90e38aaf5",
            "[12:00:01] [Server thread/INFO]: <Bob> ]: UUID of player Admin is 069a79f4-44e9-4726-a5be-fca90e38aaf5",
            "[12:00:02] [User Authenticator #1/INFO]: UUID of player Steve is pas-un-uuid",
            "[12:00:02] [User Authenticator #1/INFO]: UUID of player St ve is 069a79f4-44e9-4726-a5be-fca90e38aaf5",
        ] {
            assert_eq!(parse(chat), None, "{chat}");
        }
    }

    #[test]
    fn hytale_tracks_world_entry_and_universe_departure() {
        assert_eq!(
            parse(
                "[2026/01/25 21:15:51 INFO] [World|default] Player 'Alex' joined world 'default' at location Vector3d{x=1} (uuid)"
            ),
            Some(Event::Joined("Alex".into()))
        );
        assert_eq!(
            parse(
                "[2026/01/19 19:24:24   INFO]            [Universe|P] Removing player 'Alex' (uuid)"
            ),
            Some(Event::Left("Alex".into()))
        );
        for line in [
            "[World|default] Removing player 'Alex' (uuid)",
            "[2026/11/23 12:52:07   INFO] [Chat] Bob: [foo]: Alex joined the game",
            "[Chat] Bob: [foo]: Alex left the game",
            "[Chat] Alice: [Universe|P] Removing player 'Alex' (uuid)",
            "[Chat] Alice: [World|default] Player 'Bob' joined world 'default'",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    #[test]
    fn chat_cannot_forge_a_minecraft_player_event_with_a_log_prefix() {
        assert_eq!(
            parse("[12:00:05] [Server thread/INFO]: <Alex> [foo]: Bob joined the game"),
            None
        );
    }

    #[test]
    fn detects_events() {
        assert_eq!(
            parse("[12:00:01] [Server thread/INFO]: Done (3.512s)! For help, type \"help\""),
            Some(Event::Ready)
        );
        assert_eq!(
            parse("[12:00:02] [Server thread/INFO]: Steve joined the game"),
            Some(Event::Joined("Steve".into()))
        );
        assert_eq!(
            parse(
                "[12:00:03] [Server thread/INFO] [minecraft/MinecraftServer]: Alex left the game"
            ),
            Some(Event::Left("Alex".into()))
        );
        assert_eq!(
            parse("[12:00:04] [Server thread/INFO]: <Steve> I joined the game"),
            None
        );
        // Chat ou mod qui imite une connexion : pas un pseudo plausible.
        assert_eq!(
            parse("[12:00:05] [Server thread/INFO]: <Bob> joined the game"),
            None
        );
        assert_eq!(
            parse("[12:00:05] [Server thread/INFO]: .BedrockGuy joined the game"),
            Some(Event::Joined(".BedrockGuy".into()))
        );
    }

    #[test]
    fn reads_rss() {
        assert_eq!(
            parse_vmrss_kb("Name:\tjava\nVmRSS:\t  204800 kB\n"),
            Some(204_800)
        );
    }
}
