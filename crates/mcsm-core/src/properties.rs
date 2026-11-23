//! Lecture/écriture de `server.properties` en préservant l'ordre et les commentaires.

use std::fmt::Write as _;

/// Une ligne du fichier.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Raw(String),
    Entry { key: String, value: String },
}

/// Document `server.properties`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Properties {
    lines: Vec<Line>,
}

impl Properties {
    /// Analyse le texte d'un fichier `.properties`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let lines = text
            .lines()
            .map(|line| {
                let trimmed = line.trim_start();
                if trimmed.starts_with('#') || trimmed.starts_with('!') {
                    return Line::Raw(line.to_owned());
                }
                line.split_once('=').map_or_else(
                    || Line::Raw(line.to_owned()),
                    |(k, v)| Line::Entry {
                        key: k.trim().to_owned(),
                        value: v.trim_start().to_owned(),
                    },
                )
            })
            .collect();
        Self { lines }
    }

    /// Valeur d'une clé.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines.iter().find_map(|line| match line {
            Line::Entry { key: k, value } if k == key => Some(value.as_str()),
            Line::Entry { .. } | Line::Raw(_) => None,
        })
    }

    /// Définit (ou ajoute) une clé.
    pub fn set(&mut self, key: &str, value: &str) {
        let existing = self.lines.iter_mut().find_map(|line| match line {
            Line::Entry { key: k, value } if k == key => Some(value),
            Line::Entry { .. } | Line::Raw(_) => None,
        });
        match existing {
            Some(slot) => value.clone_into(slot),
            None => self.lines.push(Line::Entry {
                key: key.to_owned(),
                value: value.to_owned(),
            }),
        }
    }

    /// Toutes les paires clé/valeur, dans l'ordre du fichier.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.lines.iter().filter_map(|line| match line {
            Line::Entry { key, value } => Some((key.as_str(), value.as_str())),
            Line::Raw(_) => None,
        })
    }

    /// Port du serveur.
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.get("server-port").and_then(|p| p.trim().parse().ok())
    }

    /// Sérialise le document.
    #[must_use]
    pub fn render(&self) -> String {
        self.lines.iter().fold(String::new(), |mut out, line| {
            // L'écriture dans une String ne peut pas échouer.
            let _ = match line {
                Line::Raw(raw) => writeln!(out, "{raw}"),
                Line::Entry { key, value } => writeln!(out, "{key}={value}"),
            };
            out
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_comments_and_order() {
        let src = "#Minecraft server properties\nmotd=Hello\nserver-port=25565\n";
        let mut props = Properties::parse(src);
        assert_eq!(props.port(), Some(25565));
        props.set("motd", "Salut");
        props.set("pvp", "false");
        assert_eq!(
            props.render(),
            "#Minecraft server properties\nmotd=Salut\nserver-port=25565\npvp=false\n"
        );
        assert_eq!(props.entries().count(), 3);
    }
}
