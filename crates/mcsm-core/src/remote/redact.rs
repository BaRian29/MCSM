//! Ce que l'hôte masque aux codes Lecture et Opérateur : secrets des fichiers de
//! configuration, fichiers qui ne contiennent qu'un secret, et code d'autorisation Hytale.

use std::borrow::Cow;
use std::path::Path;

use serde_json::{Value, json};

use crate::control::Request;

/// Masque utilisé à la place des secrets.
pub const MASK: &str = "••••••";

/// Mots qui, n'importe où dans une clé, la rendent sensible.
const SECRET_WORDS: [&str; 10] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "webhook",
    "credential",
    "privatekey",
    "private_key",
];

/// Derniers mots de clé sensibles (`api.key`, `rcon.pass`, `licenseKey`, `db-pwd`…).
const SECRET_TAILS: [&str; 4] = ["key", "pass", "pwd", "auth"];

/// Adresses qui sont en elles-mêmes un secret (quiconque les connaît peut poster).
const SECRET_URLS: [&str; 4] = [
    "discord.com/api/webhooks",
    "discordapp.com/api/webhooks",
    "hooks.slack.com",
    "api.telegram.org/bot",
];

/// Mots d'une clé : séparateurs (`.`, `-`, `_`, espaces) et passages minuscule → majuscule.
fn key_words(key: &str) -> Vec<String> {
    let mut words: Vec<String> = vec![String::new()];
    let mut prev_lower = false;
    for c in key.chars() {
        if !c.is_alphanumeric() {
            words.push(String::new());
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower {
            words.push(String::new());
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        if let Some(w) = words.last_mut() {
            w.extend(c.to_lowercase());
        }
    }
    words.retain(|w| !w.is_empty());
    words
}

/// Clé de configuration sensible (mot de passe RCON, secret, jeton de bot, clé d'API…) ?
#[must_use]
pub fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase().replace(['-', ' '], "_");
    SECRET_WORDS.iter().any(|w| k.contains(w) || k.replace('_', "").contains(w))
        || key_words(key)
            .last()
            .is_some_and(|w| SECRET_TAILS.contains(&w.as_str()))
}

/// Valeur qui est un secret à elle seule (URL de webhook…).
#[must_use]
pub fn is_secret_value(value: &str) -> bool {
    let v = value.to_ascii_lowercase();
    SECRET_URLS.iter().any(|u| v.contains(u))
}

/// Fichier qui, en entier, est un secret (`forwarding.secret` de Velocity, clés, keystores,
/// `.env`…).
#[must_use]
pub fn is_secret_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    name == ".env"
        || name.starts_with(".env.")
        || ["secret", "token", "credential"]
            .iter()
            .any(|w| name.contains(w))
        || [
            "secret", "key", "pem", "p12", "pfx", "jks", "keystore",
        ]
        .contains(&ext.as_str())
}

/// Masque la valeur des lignes `clé = valeur` / `clé: valeur` sensibles.
#[must_use]
pub fn redact_text(text: &str) -> String {
    text.lines()
        .map(|line| {
            let sep = line.find(['=', ':']);
            match sep.and_then(|i| line.get(..i).map(|k| (i, k))) {
                Some((i, key)) if is_secret_key(key) || line.get(i..).is_some_and(is_secret_value) => {
                    let (head, _) = line.split_at(i.saturating_add(1));
                    format!("{head} {MASK}")
                }
                _ if is_secret_value(line) => MASK.to_owned(),
                _ => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Marqueurs suivis d'un code d'autorisation « device » (Hytale, téléchargeur).
const CODE_MARKERS: [&str; 3] = ["user_code=", "enter code:", "user code:"];

/// Remplace les codes d'autorisation « device » d'un texte par le masque.
#[must_use]
pub fn mask_device_codes(text: &str) -> Cow<'_, str> {
    let lower = text.to_ascii_lowercase();
    if !CODE_MARKERS.iter().any(|m| lower.contains(m)) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        // Positions identiques dans `rest` et sa version minuscule (ASCII seulement modifié).
        let lower = rest.to_ascii_lowercase();
        let next = CODE_MARKERS
            .iter()
            .filter_map(|m| lower.find(m).map(|at| at.saturating_add(m.len())))
            .min();
        let Some((head, tail)) = next.and_then(|end| rest.split_at_checked(end)) else {
            out.push_str(rest);
            return Cow::Owned(out);
        };
        out.push_str(head);
        let code = tail.trim_start();
        let (spaces, _) = tail.split_at(tail.len().saturating_sub(code.len()));
        out.push_str(spaces);
        let len = code
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(code.len());
        if len > 0 {
            out.push_str(MASK);
        }
        rest = code.get(len..).unwrap_or_default();
    }
}

/// Retire le lien d'autorisation (`auth_url`) et masque les codes « device » partout dans
/// une réponse : console, journaux, tâches, détail du serveur.
fn hide_device_codes(value: &mut Value) {
    match value {
        Value::String(s) => {
            if let Cow::Owned(masked) = mask_device_codes(s) {
                *s = masked;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(hide_device_codes),
        Value::Object(map) => {
            if let Some(url) = map.get_mut("auth_url") {
                *url = Value::Null;
            }
            map.values_mut().for_each(hide_device_codes);
        }
        _ => {}
    }
}

/// Codes Lecture et Opérateur :
/// - mots de passe, jetons et webhooks des fichiers de configuration masqués (sinon un code
///   Lecture donnerait par exemple l'accès RCON) ;
/// - fichiers qui ne sont qu'un secret remplacés par le masque ;
/// - code d'autorisation Hytale retiré : approuvé le premier par un autre compte, il lierait
///   le serveur à ce compte.
pub fn for_limited_role(req: &Request, response: &mut Value) {
    if let Some(data) = response.get_mut("data") {
        match req {
            Request::GetProperties { .. } => {
                if let Some(map) = data.as_object_mut() {
                    map.iter_mut()
                        .filter(|(k, v)| {
                            v.as_str().is_some_and(|s| {
                                !s.is_empty() && (is_secret_key(k) || is_secret_value(s))
                            })
                        })
                        .for_each(|(_, v)| *v = json!(MASK));
                }
            }
            Request::ReadFile { path, .. } => {
                let whole = is_secret_file(Path::new(path));
                if let Some(content) = data.get_mut("content") {
                    let redacted = content.as_str().map(|text| {
                        if whole {
                            format!("{MASK} (fichier secret masqué pour ce code)")
                        } else {
                            redact_text(text)
                        }
                    });
                    if let Some(text) = redacted {
                        *content = json!(text);
                    }
                }
            }
            _ => {}
        }
    }
    hide_device_codes(response);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_secrets_for_limited_roles() {
        let text = "motd=Salut\nrcon.password=hunter2\n  \"Password\": \"abc\",\ntoken: xoxb-123\n\
                    max-players=20\napi.key=K1\nrcon.pass: P2\nlicenseKey = L3\n\
                    url: https://discord.com/api/webhooks/1/abc\nkeepalive=30";
        let out = redact_text(text);
        for secret in ["hunter2", "abc", "xoxb", "K1", "P2", "L3", "webhooks/1"] {
            assert!(!out.contains(secret), "{secret} visible : {out}");
        }
        assert!(out.contains("motd=Salut") && out.contains("max-players=20"));
        assert!(out.contains("keepalive=30"));
        let mut resp = json!({"ok": true, "data": {
            "rcon.password": "x", "motd": "m", "Password": "", "hook": "https://hooks.slack.com/T/1"
        }});
        for_limited_role(&Request::GetProperties { server: "a".into() }, &mut resp);
        assert_eq!(resp["data"]["rcon.password"], MASK);
        assert_eq!(resp["data"]["hook"], MASK);
        assert_eq!(resp["data"]["motd"], "m");
        assert_eq!(resp["data"]["Password"], "");
    }

    #[test]
    fn masks_secret_files() {
        for name in ["forwarding.secret", "config/bot-token.txt", ".env", "ssl/server.pem", "a.jks"] {
            assert!(is_secret_file(Path::new(name)), "{name}");
        }
        for name in ["server.properties", "config.json", "mods/keys.toml.disabled"] {
            assert!(!is_secret_file(Path::new(name)), "{name}");
        }
        let mut resp = json!({"ok": true, "data": {"content": "a1b2c3"}});
        let req = Request::ReadFile {
            server: "a".into(),
            path: "forwarding.secret".into(),
        };
        for_limited_role(&req, &mut resp);
        assert!(!resp.to_string().contains("a1b2c3"));
    }

    #[test]
    fn hides_device_codes() {
        assert_eq!(
            mask_device_codes("Or visit: https://x.hytale.com/v?user_code=UXVjwuHD then"),
            format!("Or visit: https://x.hytale.com/v?user_code={MASK} then")
        );
        assert_eq!(
            mask_device_codes("Enter code: ABCD-1234 / USER CODE:XY9"),
            format!("Enter code: {MASK} / USER CODE:{MASK}")
        );
        assert!(matches!(mask_device_codes("exit code: 1"), Cow::Borrowed(_)));
        let mut resp = json!({"ok": true, "data": {
            "auth_url": "https://x.hytale.com/v?user_code=Q",
            "logs": [{"seq": 1, "text": "Or visit: https://x.hytale.com/v?user_code=Q"}],
            "jobs": [{"step": "Enter code: QQ-1"}]
        }});
        for_limited_role(&Request::ListServers, &mut resp);
        assert_eq!(resp["data"]["auth_url"], Value::Null);
        let text = resp.to_string();
        assert!(!text.contains("=Q\"") && !text.contains("QQ-1"), "{text}");
    }
}
