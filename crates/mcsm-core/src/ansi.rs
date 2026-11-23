//! Nettoyage des sorties de console : séquences d'échappement ANSI (couleurs, curseur) et
//! caractères de contrôle.
//!
//! Le serveur Hytale (comme beaucoup de serveurs Java) colore sa console : chaque ligne se
//! termine par `ESC [ m`. Ces octets n'apparaissent pas dans les fichiers de log mais bien
//! dans le flux lu par MCSM ; laissés en place, ils se collaient au code d'autorisation.

use std::borrow::Cow;

const ESC: char = '\u{1b}';
const BEL: char = '\u{7}';

/// Nettoie une ligne de console : séquences d'échappement et caractères de contrôle.
///
/// Séquences retirées : CSI `ESC [ … lettre`, OSC `ESC ] … BEL/ESC \`, et séquences à deux
/// caractères. La tabulation est conservée.
#[must_use]
pub fn strip(text: &str) -> Cow<'_, str> {
    clean(text, false)
}

/// Retire seulement les séquences d'échappement (couleurs…) : retours à la ligne et autres
/// caractères de contrôle sont conservés. Pour un fichier entier (journaux sur disque).
#[must_use]
pub fn strip_escapes(text: &str) -> Cow<'_, str> {
    clean(text, true)
}

fn clean(text: &str, keep_controls: bool) -> Cow<'_, str> {
    let dirty = if keep_controls {
        text.contains(ESC)
    } else {
        text.chars().any(|c| c.is_control() && c != '\t')
    };
    if !dirty {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ESC => match chars.next() {
                // CSI : paramètres et intermédiaires (0x20–0x3F) puis un octet final (0x40–0x7E).
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC (titre de fenêtre, liens) : jusqu'à BEL ou ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == BEL {
                            break;
                        }
                        if c == ESC {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                // Jeu de caractères (`ESC ( B`…) : un caractère de plus.
                Some('(' | ')' | '*' | '+' | '-' | '.' | '/') => {
                    chars.next();
                }
                // Séquence à deux caractères (`ESC c`, `ESC 7`…) : déjà avalée.
                _ => {}
            },
            '\t' => out.push(c),
            c if c.is_control() && !keep_controls => {}
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escape_sequences() {
        assert!(matches!(strip("texte simple\tok"), Cow::Borrowed(_)));
        assert_eq!(
            strip(
                "Or visit: https://oauth.accounts.hytale.com/oauth2/device/verify?user_code=UXVjwuHD\u{1b}[m"
            ),
            "Or visit: https://oauth.accounts.hytale.com/oauth2/device/verify?user_code=UXVjwuHD"
        );
        assert_eq!(
            strip("\u{1b}[0;32m[INFO]\u{1b}[0m Démarré \u{1b}[1;38;5;208mok\u{1b}[m"),
            "[INFO] Démarré ok"
        );
        assert_eq!(
            strip("\u{1b}]0;titre\u{7}a\u{1b}]8;;https://x\u{1b}\\b"),
            "ab"
        );
        assert_eq!(strip("a\u{1b}(Bb\rc\u{0}"), "abc");
        assert_eq!(strip("fin coupée \u{1b}["), "fin coupée ");
        assert_eq!(strip_escapes("a\u{1b}[1mb\u{1b}[m\nc\r\n"), "ab\nc\r\n");
        assert!(matches!(strip_escapes("x\ny"), Cow::Borrowed(_)));
    }
}
