//! Lecture/écriture de `server.properties` en préservant l'ordre et les commentaires.
//!
//! Le format suit `java.util.Properties` : une ligne terminée par un nombre impair de `\`
//! continue sur la suivante, et `\\`, `\t`, `\n`, `\uXXXX`… sont des échappements. Les lignes
//! qu'on ne modifie pas sont réécrites exactement comme elles étaient ; une valeur modifiée
//! est échappée, pour qu'un `\` final n'avale jamais la ligne suivante.

use std::fmt::Write as _;

/// Une ligne logique du fichier.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    /// Commentaire, ligne vide ou ligne sans clé : conservée telle quelle.
    Raw(String),
    Entry {
        /// Clé et valeur déséchappées (telles que Java les lit).
        key: String,
        value: String,
        /// Texte exact du fichier (lignes de continuation comprises) ; `None` après une
        /// modification : la ligne est alors réécrite échappée.
        raw: Option<String>,
    },
}

/// Document `server.properties`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Properties {
    lines: Vec<Line>,
}

/// La ligne se termine-t-elle par un `\` non échappé (continuation) ?
fn continues(line: &str) -> bool {
    line.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1
}

/// Désechappe une clé ou une valeur (`\t`, `\n`, `\r`, `\f`, `\uXXXX`, `\x` → `x`).
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\u{c}'),
            Some('u') => match hex4(&chars) {
                Some(unit) => {
                    chars.nth(3);
                    out.push(utf16_char(unit, &mut chars));
                }
                None => out.push('u'),
            },
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Quatre chiffres hexadécimaux à venir (sans les consommer).
fn hex4(chars: &std::str::Chars<'_>) -> Option<u32> {
    let hex: String = chars.clone().take(4).collect();
    (hex.len() == 4 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(&hex, 16).ok())
        .flatten()
}

/// Caractère d'une unité UTF-16 lue après `\u`. Java écrit un caractère hors du plan de base
/// (emoji) en deux moitiés `\uD83D\uDE00` : la seconde est lue ici. Une moitié isolée
/// devient U+FFFD plutôt que de disparaître.
fn utf16_char(unit: u32, chars: &mut std::str::Chars<'_>) -> char {
    let Ok(high) = u16::try_from(unit) else {
        return '\u{fffd}';
    };
    let mut ahead = chars.clone();
    let low = (ahead.next() == Some('\\') && ahead.next() == Some('u'))
        .then(|| hex4(&ahead))
        .flatten()
        .and_then(|l| u16::try_from(l).ok());
    if let Some(low) = low
        && let Some(Ok(c)) = char::decode_utf16([high, low]).next()
        && u32::from(c) > 0xFFFF
    {
        chars.nth(5);
        return c;
    }
    char::decode_utf16([high])
        .next()
        .and_then(Result::ok)
        .unwrap_or('\u{fffd}')
}

/// Échappe une valeur comme `java.util.Properties.store` (sauf les caractères non ASCII,
/// gardés en UTF-8 comme les écrit Minecraft).
fn escape_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for (i, c) in value.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            // Java ignore les espaces en tête de valeur.
            ' ' if i == 0 => out.push_str("\\ "),
            c => out.push(c),
        }
    }
    out
}

/// Clé utilisable telle quelle dans un `.properties` : pas d'espace ni de `=`, `:`, `#`,
/// `!`, `\` ou caractère de contrôle (qui ont un sens particulier pour Java).
#[must_use]
pub fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && !key
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "=:#!\\".contains(c))
}

/// Sépare une ligne logique en clé et valeur selon les règles de Java : la clé s'arrête au
/// premier `=`, `:` ou blanc non échappé, suivi d'au plus un `=`/`:` entouré de blancs.
fn split_entry(logical: &str) -> (String, String) {
    let text = logical.trim_start();
    let mut escaped = false;
    let end = text
        .char_indices()
        .find(|(_, c)| {
            let stop = !escaped && (*c == '=' || *c == ':' || c.is_whitespace());
            escaped = !escaped && *c == '\\';
            stop
        })
        .map_or(text.len(), |(i, _)| i);
    let (key, rest) = text.split_at(end);
    let rest = rest.trim_start_matches([' ', '\t', '\u{c}']);
    let rest = rest
        .strip_prefix(['=', ':'])
        .unwrap_or(rest)
        .trim_start_matches([' ', '\t', '\u{c}']);
    (unescape(key), unescape(rest))
}

/// Lecture ligne par ligne, sans construire de document pour les consultations.
/// Java accepte LF, CRLF et CR seul.
fn parse_lines(text: &str) -> impl Iterator<Item = Line> + '_ {
    let mut physical = text.lines().flat_map(|line| line.split('\r'));
    std::iter::from_fn(move || {
        let first = physical.next()?;
        let trimmed = first.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(['#', '!']) {
            return Some(Line::Raw(first.to_owned()));
        }
        let mut raw = first.to_owned();
        let mut logical = std::borrow::Cow::Borrowed(first);
        // Les lignes déjà jointes finissent par un nombre pair de barres inverses.
        // Seule la dernière ligne physique détermine si la valeur continue.
        let mut continued = continues(first);
        while continued {
            logical.to_mut().pop();
            let Some(next) = physical.next() else {
                // Barre seule en fin de fichier : ignorée par Java, elle avalerait la clé
                // ajoutée ensuite sur la ligne suivante.
                raw.pop();
                break;
            };
            continued = continues(next);
            raw.push('\n');
            raw.push_str(next);
            logical.to_mut().push_str(next.trim_start());
        }
        let (key, value) = split_entry(&logical);
        Some(if key.is_empty() {
            Line::Raw(raw)
        } else {
            Line::Entry {
                key,
                value,
                raw: Some(raw),
            }
        })
    })
}

pub(crate) fn read_entries(text: &str) -> impl Iterator<Item = (String, String)> + '_ {
    parse_lines(text).filter_map(|line| match line {
        Line::Entry { key, value, .. } => Some((key, value)),
        Line::Raw(_) => None,
    })
}

/// Masque toutes les occurrences sensibles, doublons et continuations compris.
/// Ne jamais réémettre le texte brut d'une valeur masquée.
pub(crate) fn mask_values(
    text: &str,
    mask: &str,
    sensitive: impl Fn(&str, &str) -> bool,
) -> String {
    let mut out = String::with_capacity(text.len());
    for line in parse_lines(text) {
        match line {
            Line::Entry { key, value, .. } if sensitive(&key, &value) => {
                if is_valid_key(&key) {
                    out.push_str(&key);
                    out.push('=');
                }
                out.push_str(mask);
            }
            Line::Raw(raw) | Line::Entry { raw: Some(raw), .. } => out.push_str(&raw),
            Line::Entry { raw: None, .. } => out.push_str(mask),
        }
        out.push('\n');
    }
    out
}

impl Properties {
    /// Analyse le texte d'un fichier `.properties`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        Self {
            lines: parse_lines(text).collect(),
        }
    }

    /// Comme Java, retenir la dernière occurrence d'une clé dupliquée.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines.iter().rev().find_map(|line| match line {
            Line::Entry { key: k, value, .. } if k == key => Some(value.as_str()),
            Line::Entry { .. } | Line::Raw(_) => None,
        })
    }

    /// Définit (ou ajoute) une clé ; la valeur sera échappée à l'écriture.
    pub fn set(&mut self, key: &str, value: &str) {
        let existing = self.lines.iter_mut().rev().find_map(|line| match line {
            Line::Entry {
                key: k, value, raw, ..
            } if k == key => Some((value, raw)),
            Line::Entry { .. } | Line::Raw(_) => None,
        });
        match existing {
            // Valeur inchangée : la ligne d'origine est gardée telle quelle.
            Some((current, _)) if current == value => {}
            Some((current, raw)) => {
                value.clone_into(current);
                *raw = None;
            }
            None => self.lines.push(Line::Entry {
                key: key.to_owned(),
                value: value.to_owned(),
                raw: None,
            }),
        }
    }

    /// Toutes les paires clé/valeur, dans l'ordre du fichier.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.lines.iter().filter_map(|line| match line {
            Line::Entry { key, value, .. } => Some((key.as_str(), value.as_str())),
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
                Line::Raw(raw) | Line::Entry { raw: Some(raw), .. } => writeln!(out, "{raw}"),
                Line::Entry {
                    key,
                    value,
                    raw: None,
                } => writeln!(out, "{key}={}", escape_value(value)),
            };
            out
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_surrogate_pairs_decode_to_one_character() {
        // `Properties.store` écrit un emoji en deux moitiés UTF-16 : `\uD83D\uDE00`.
        let props = Properties::parse("motd=\\uD83D\\uDE00 Salut \\u00e9\nlevel-name=world\n");
        assert_eq!(props.get("motd"), Some("😀 Salut é"));
        assert_eq!(props.get("level-name"), Some("world"));
        // Moitié isolée : gardée lisible plutôt que perdue.
        let lone = Properties::parse("motd=a\\uD83Db\n");
        assert_eq!(lone.get("motd"), Some("a\u{fffd}b"));
    }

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

    #[test]
    fn trailing_backslash_never_swallows_the_next_line() {
        let mut props = Properties::parse("motd=Hello\nwhite-list=true\n");
        props.set("motd", "Salut\\");
        let text = props.render();
        assert_eq!(text, "motd=Salut\\\\\nwhite-list=true\n");
        // Relu comme Java le lirait : white-list reste une clé à part.
        let again = Properties::parse(&text);
        assert_eq!(again.get("motd"), Some("Salut\\"));
        assert_eq!(again.get("white-list"), Some("true"));
    }

    #[test]
    fn last_duplicate_controls_the_port_even_after_an_edit() {
        let mut props = Properties::parse("server-port=25565\nserver\\u002dport: 25566\n");
        assert_eq!(props.port(), Some(25566));
        props.set("server-port", "25567");
        assert_eq!(props.render(), "server-port=25565\nserver-port=25567\n");
    }

    #[test]
    fn many_continuations_keep_one_escaped_backslash_per_line() {
        let runs = 100_000;
        let text = format!("value={}end\nnext=yes", "\\\\\\\n".repeat(runs));
        let props = Properties::parse(&text);
        let expected = format!("{}end", "\\".repeat(runs));
        assert_eq!(props.get("value"), Some(expected.as_str()));
        assert_eq!(props.get("next"), Some("yes"));
    }

    #[test]
    fn java_line_endings_separate_keys_and_preserve_continuations() {
        let props = Properties::parse("motd=ok\rserver-port=23456\r\nvalue=one\\\r\n two\rnext=3");
        assert_eq!(props.get("motd"), Some("ok"));
        assert_eq!(props.port(), Some(23456));
        assert_eq!(props.get("value"), Some("onetwo"));
        assert_eq!(props.get("next"), Some("3"));
    }

    #[test]
    fn reads_like_java() {
        let src = "motd=\\u00A7cRouge \\\\ ok\nlevel-seed : abc\nlong=un \\\n    deux\n\
                   spaced = x\n  # commentaire\nwhite-list=true\n";
        let props = Properties::parse(src);
        assert_eq!(props.get("motd"), Some("§cRouge \\ ok"));
        assert_eq!(props.get("level-seed"), Some("abc"));
        assert_eq!(props.get("long"), Some("un deux"));
        assert_eq!(props.get("spaced"), Some("x"));
        assert_eq!(props.get("white-list"), Some("true"));
        // Rien de modifié : le fichier est réécrit à l'identique.
        assert_eq!(props.render(), src);
        let mut same = props;
        same.set("motd", "§cRouge \\ ok");
        assert_eq!(same.render(), src);
    }

    #[test]
    fn escapes_values_and_validates_keys() {
        assert_eq!(escape_value(" a\\b\tc"), "\\ a\\\\b\\tc");
        for key in ["motd", "white-list", "rcon.password", "max-players"] {
            assert!(is_valid_key(key), "{key}");
        }
        for key in ["", "a b", "a:b", "a=b", "#a", "!a", "a\\", "a\u{7}"] {
            assert!(!is_valid_key(key), "{key:?}");
        }
    }

    #[test]
    fn a_key_added_after_a_dangling_backslash_is_not_swallowed() {
        let mut props = Properties::parse("motd=salut\nlevel-name=world\\");
        props.set("server-port", "25570");
        let saved = Properties::parse(&props.render());
        assert_eq!(saved.get("server-port"), Some("25570"));
        assert_eq!(saved.get("level-name"), Some("world"));
    }
}
