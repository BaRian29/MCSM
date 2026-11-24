//! Analyse des lignes de console Minecraft.

/// Événement reconnu dans une ligne de log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Le serveur a fini de démarrer.
    Ready,
    Joined(String),
    Left(String),
}

/// Partie message d'une ligne `[12:00:00] [Server thread/INFO]: message`.
fn message(line: &str) -> &str {
    line.rsplit_once("]: ").map_or(line, |(_, msg)| msg).trim()
}

/// Détecte un événement dans une ligne.
#[must_use]
pub fn parse(line: &str) -> Option<Event> {
    let msg = message(line);
    if (msg.starts_with("Done (") && msg.contains("For help")) || crate::hytale::is_boot_line(line)
    {
        return Some(Event::Ready);
    }
    let player = |suffix: &str| {
        msg.strip_suffix(suffix)
            .filter(|name| !name.contains(' ') && !name.is_empty())
            .map(str::to_owned)
    };
    player(" joined the game")
        .map(Event::Joined)
        .or_else(|| player(" left the game").map(Event::Left))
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

/// Mémoire résidente (Mio) d'un processus (`/proc/<pid>/status`, mémoire de travail Windows).
#[must_use]
pub fn rss_mb(pid: u32) -> Option<u64> {
    crate::metrics::rss_kb(pid).map(|kb| kb / 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn reads_own_rss() {
        assert!(rss_mb(std::process::id()).is_some());
    }
}
