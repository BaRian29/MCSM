//! Ce que l'hôte masque aux codes Lecture et Opérateur : secrets des fichiers de
//! configuration, fichiers qui ne contiennent qu'un secret, et code d'autorisation Hytale.

use crate::trf;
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
    let compact = k.replace('_', "");
    SECRET_WORDS
        .iter()
        .any(|w| k.contains(w) || compact.contains(w))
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
        // Clés SSH, identifiants de connexion enregistrés.
        || ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", ".netrc", ".pgpass", ".git-credentials"]
            .iter()
            .any(|n| name == *n || name.strip_prefix(n).is_some_and(|r| r.starts_with('.')))
        || ["secret", "token", "credential"]
            .iter()
            .any(|w| name.contains(w))
        || ["secret", "key", "pem", "p12", "p8", "pfx", "jks", "keystore", "kdbx"]
            .contains(&ext.as_str())
}

/// Suite, sur les lignes suivantes, d'une valeur secrète.
enum Rest {
    /// Jusqu'à la ligne qui contient ce délimiteur (chaîne TOML, liste).
    Until(&'static str),
    /// Tant que les lignes sont plus décalées que la clé (bloc YAML, chaîne non fermée).
    Deeper(usize),
    /// Valeur vide : comme `Deeper`, sauf les sous-clés, jugées sur leur propre nom.
    Children(usize),
}

fn indent(line: &str) -> usize {
    line.len().saturating_sub(line.trim_start().len())
}

impl Rest {
    /// Ce qui suit une ligne dont la clé est sensible et la valeur `value`.
    fn after(line: &str, value: &str) -> Option<Self> {
        let value = value.trim();
        for quotes in ["\"\"\"", "'''"] {
            if let Some(open) = value.strip_prefix(quotes) {
                return (!open.contains(quotes)).then_some(Self::Until(quotes));
            }
        }
        if value.starts_with('[') {
            return (!value.contains(']')).then_some(Self::Until("]"));
        }
        if value.is_empty() {
            return Some(Self::Children(indent(line)));
        }
        let open_quote = ['"', '\'']
            .into_iter()
            .any(|q| value.starts_with(q) && value.matches(q).count() == 1);
        (value.starts_with(['|', '>']) || open_quote).then(|| Self::Deeper(indent(line)))
    }

    /// `line` fait-elle partie de la valeur ? Second booléen : la valeur continue-t-elle ?
    fn covers(&self, line: &str) -> (bool, bool) {
        let text = line.trim();
        match self {
            Self::Until(end) => (true, !line.contains(end)),
            Self::Deeper(key) => {
                let inside = text.is_empty() || indent(line) > *key;
                (inside, inside)
            }
            Self::Children(key) => {
                let item = indent(line) == *key && text.starts_with("- ");
                let inside = text.is_empty() || indent(line) > *key || item;
                let sub_key = text.contains(": ") || text.ends_with(':') || text.contains(" = ");
                (inside && !sub_key, inside)
            }
        }
    }
}

/// Masque la valeur des lignes `clé = valeur` / `clé: valeur` sensibles, y compris quand elle
/// continue sur les lignes suivantes.
#[must_use]
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest: Option<Rest> = None;
    for (index, line) in text.lines().enumerate() {
        if index != 0 {
            out.push('\n');
        }
        if let Some(open) = &rest {
            let (hidden, continues) = open.covers(line);
            if !continues {
                rest = None;
            }
            if hidden {
                if !line.trim().is_empty() {
                    out.push_str(MASK);
                }
                continue;
            }
        }
        if let Some(i) = line.find(['=', ':']) {
            let (key, value) = line.split_at(i);
            if is_secret_key(key) || is_secret_value(value) {
                let (head, _) = line.split_at(i.saturating_add(1));
                out.push_str(head);
                out.push(' ');
                out.push_str(MASK);
                rest = Rest::after(line, value.get(1..).unwrap_or_default());
                continue;
            }
        }
        out.push_str(if is_secret_value(line) { MASK } else { line });
    }
    out
}

/// Marqueurs suivis d'un code d'autorisation « device » (Hytale, téléchargeur ; connexion
/// Microsoft du lanceur Horizon, et sa traduction par MCSM).
const CODE_MARKERS: [&str; 5] = [
    "user_code=",
    "enter code:",
    "user code:",
    "enter the code ",
    "entre le code ",
];

/// Remplace les codes d'autorisation « device » d'un texte par le masque.
///
/// Linéaire : la version minuscule est calculée une fois, puis un indice avance (un texte
/// rempli de `user_code=` par un joueur ne doit pas occuper l'hôte).
#[must_use]
pub fn mask_device_codes(text: &str) -> Cow<'_, str> {
    let lower = text.to_ascii_lowercase();
    // Prochaine fin de marqueur à partir de `from`, pour chaque marqueur.
    let mut next = CODE_MARKERS.map(|m| lower.find(m).map(|i| i.saturating_add(m.len())));
    if next.iter().all(Option::is_none) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(end) = next.iter().flatten().copied().min() {
        // Mêmes positions dans `text` et `lower` : seuls des octets ASCII changent de casse.
        out.push_str(text.get(at..end).unwrap_or_default());
        let tail = text.get(end..).unwrap_or_default();
        let code = tail.trim_start();
        let code_at = end.saturating_add(tail.len().saturating_sub(code.len()));
        out.push_str(text.get(end..code_at).unwrap_or_default());
        let len = code
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(code.len());
        if len > 0 {
            out.push_str(MASK);
        }
        at = code_at.saturating_add(len).max(end);
        // Chaque marqueur repart après la position courante (jamais en arrière).
        for (slot, m) in next.iter_mut().zip(CODE_MARKERS) {
            if slot.is_some_and(|e| e <= at) {
                *slot = lower
                    .get(at..)
                    .and_then(|r| r.find(m))
                    .map(|i| at.saturating_add(i).saturating_add(m.len()));
            }
        }
    }
    out.push_str(text.get(at..).unwrap_or_default());
    Cow::Owned(out)
}

/// Mots qui annoncent un secret dans un texte libre (`token: abc`, `password=xyz`).
const INLINE_WORDS: [&str; 8] = [
    "password", "passwd", "secret", "token", "apikey", "api_key", "api-key", "webhook",
];

/// Longueur maximale examinée pour une valeur secrète (au-delà, la fin reste visible).
const MAX_SECRET_LEN: usize = 1024;
/// Longueur maximale de la fin d'un nom de clé (`token_discord_bot"`) avant `:` ou `=`.
const MAX_KEY_TAIL: usize = 64;
/// Longueur maximale examinée avant une URL de webhook pour en trouver le début.
const MAX_URL_HEAD: usize = 64;

/// Zones (début, fin) d'un texte libre à masquer : valeur qui suit un mot sensible et son
/// séparateur (`token: abc`, `"apiKey": "…"`), et URL de webhooks.
fn inline_spans(text: &str) -> Vec<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    // Fenêtre bornée autour de `at` (alignée sur des caractères) : chaque occurrence coûte
    // un temps constant, le total reste linéaire même pour un texte hostile.
    let window = |from: usize, len: usize| {
        let mut to = from.saturating_add(len).min(lower.len());
        while !lower.is_char_boundary(to) {
            to = to.saturating_sub(1);
        }
        lower.get(from..to).unwrap_or_default()
    };
    let value_end = |from: usize| {
        let w = window(from, MAX_SECRET_LEN);
        w.find(|c: char| c.is_whitespace() || "\"',;}]".contains(c))
            .map_or_else(|| from.saturating_add(w.len()), |n| from.saturating_add(n))
    };
    let after_key = INLINE_WORDS.iter().flat_map(|w| {
        lower.match_indices(w).filter_map(|(at, _)| {
            let key_at = at.saturating_add(w.len());
            let rest = window(key_at, MAX_KEY_TAIL);
            // Suite du nom de clé (`token_id`, `apiKey"`), puis espaces, puis `:` ou `=`.
            let key = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_.-\"'".contains(c)))
                .unwrap_or(rest.len());
            let rest2 = rest.get(key..)?;
            let sep = rest2.trim_start();
            if !sep.starts_with([':', '=']) {
                return None;
            }
            let value = sep.get(1..)?;
            let skip = value
                .len()
                .saturating_sub(value.trim_start_matches([' ', '"', '\'']).len());
            // `value` est une fin de `rest`, qui commence à `key_at`.
            let start = key_at
                .saturating_add(rest.len().saturating_sub(value.len()))
                .saturating_add(skip);
            let end = value_end(start);
            (end > start).then_some((start, end))
        })
    });
    let urls = SECRET_URLS.iter().flat_map(|u| {
        lower.match_indices(u).map(|(at, _)| {
            let mut from = at.saturating_sub(MAX_URL_HEAD);
            while !lower.is_char_boundary(from) {
                from = from.saturating_add(1);
            }
            let start = lower
                .get(from..at)
                .and_then(|h| h.rfind(|c: char| c.is_whitespace() || "\"'=(".contains(c)))
                .map_or(from, |n| from.saturating_add(n).saturating_add(1));
            (start, value_end(at))
        })
    });
    let mut spans: Vec<(usize, usize)> = after_key
        .chain(urls)
        .chain(url_credentials(&lower))
        .chain(bearer_values(&lower))
        .chain(shaped_tokens(text))
        .collect();
    spans.sort_unstable();
    spans
}

/// Mot de passe d'une URL `schéma://utilisateur:mot_de_passe@hôte` (`MySQL` de `LuckPerms`,
/// `MongoDB`, `Redis`…).
fn url_credentials(lower: &str) -> Vec<(usize, usize)> {
    // Une URL sans @ ne contient pas de couple utilisateur/mot de passe.
    if !lower.contains('@') {
        return Vec::new();
    }
    lower
        .match_indices("://")
        .filter_map(|(at, _)| {
            let start = at.saturating_add(3);
            // Fenêtre bornée : le coût par occurrence reste constant (texte hostile).
            let rest = bounded(lower, start, MAX_SECRET_LEN);
            let end = rest
                .find(|c: char| c.is_whitespace() || "/\"'<>".contains(c))
                .unwrap_or(rest.len());
            let userinfo = rest.get(..end)?.rfind('@')?;
            let colon = rest.get(..userinfo)?.find(':')?;
            Some((
                start.saturating_add(colon).saturating_add(1),
                start.saturating_add(userinfo),
            ))
        })
        .filter(|(a, b)| b > a)
        .collect()
}

/// `text[from..from + len]`, ramené sur des limites de caractères.
fn bounded(text: &str, from: usize, len: usize) -> &str {
    let mut to = from.saturating_add(len).min(text.len());
    while !text.is_char_boundary(to) {
        to = to.saturating_sub(1);
    }
    text.get(from..to).unwrap_or_default()
}

/// Valeur d'un en-tête `Authorization: Bearer …` / `Basic …`.
fn bearer_values(lower: &str) -> Vec<(usize, usize)> {
    ["bearer ", "basic "]
        .iter()
        .flat_map(|w| {
            lower.match_indices(w).filter_map(|(at, _)| {
                let start = at.saturating_add(w.len());
                let rest = bounded(lower, start, MAX_SECRET_LEN);
                let len = rest
                    .find(|c: char| c.is_whitespace() || "\"',;".contains(c))
                    .unwrap_or(rest.len());
                (len >= 8).then_some((start, start.saturating_add(len)))
            })
        })
        .collect()
}

/// Jetons reconnaissables à leur forme, sans clé devant : GitHub, Slack, AWS, `OpenAI`,
/// bot Discord (`MTIz….GaBcDe.…`).
fn shaped_tokens(text: &str) -> Vec<(usize, usize)> {
    let is_delim = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\''
                    | '`'
                    | '='
                    | ':'
                    | ','
                    | ';'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
            )
    };
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        match (start, is_delim(c)) {
            (None, false) => start = Some(i),
            (Some(s), true) => {
                if text.get(s..i).is_some_and(looks_like_token) {
                    spans.push((s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    spans
}

fn looks_like_token(word: &str) -> bool {
    // Un journal contient surtout des mots courts. Le format le plus court
    // reconnu ici fait 20 octets, préfixe compris.
    const MIN_LEN: usize = 20;
    if word.len() < MIN_LEN {
        return false;
    }
    let prefixed = [
        ("ghp_", 30),
        ("gho_", 30),
        ("ghu_", 30),
        ("ghs_", 30),
        ("ghr_", 30),
        ("github_pat_", 30),
        ("xoxb-", MIN_LEN),
        ("xoxp-", MIN_LEN),
        ("xoxa-", MIN_LEN),
        ("sk-", 32),
        ("akia", MIN_LEN),
    ];
    if prefixed.iter().any(|(p, min)| {
        word.len() >= *min
            && word
                .get(..p.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(p))
    }) {
        return true;
    }
    // Jeton de bot Discord : trois parties base64url séparées par des points.
    let base64url = |p: &str| {
        p.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    let mut parts = word.split('.');
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(a), Some(b), Some(c), None)
        if a.len() >= 23 && (6..=7).contains(&b.len()) && c.len() >= 27
            && [a, b, c].into_iter().all(base64url))
}

/// Masque les secrets d'un texte libre (journaux, sortie de commande).
#[must_use]
pub fn mask_inline_secrets(text: &str) -> Cow<'_, str> {
    let spans = inline_spans(text);
    if spans.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in spans {
        if end <= at {
            continue;
        }
        let start = start.max(at);
        out.push_str(text.get(at..start).unwrap_or_default());
        out.push_str(MASK);
        at = end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    Cow::Owned(out)
}

/// Applique `f` à chaque texte d'une réponse JSON.
fn each_string(value: &mut Value, f: &dyn Fn(&str) -> Option<String>) {
    match value {
        Value::String(s) => {
            if let Some(new) = f(s) {
                *s = new;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| each_string(v, f)),
        Value::Object(map) => map.values_mut().for_each(|v| each_string(v, f)),
        _ => {}
    }
}

/// Retire le lien d'autorisation (`auth_url`) d'une réponse, à toute profondeur.
fn drop_auth_urls(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(drop_auth_urls),
        Value::Object(map) => {
            if let Some(url) = map.get_mut("auth_url") {
                *url = Value::Null;
            }
            map.values_mut().for_each(drop_auth_urls);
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
    Redaction::for_request(req).apply(response);
}

/// Ce dont le masquage a besoin après que le gestionnaire a consommé la requête.
pub(super) enum Redaction {
    Generic,
    Properties,
    File,
    SecretFile,
    PropertiesFile,
    /// Adresses IP bannies : masquées hors code Admin.
    PlayerLists,
}

impl Redaction {
    pub(super) fn for_request(req: &Request) -> Self {
        match req {
            Request::GetProperties { .. } => Self::Properties,
            Request::PlayerOverview { .. } => Self::PlayerLists,
            Request::ReadFile { path, .. } => match crate::files::check_relative(path) {
                Ok(rel) if is_secret_file(&rel) => Self::SecretFile,
                Ok(rel)
                    if rel
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("properties")) =>
                {
                    Self::PropertiesFile
                }
                Ok(_) => Self::File,
                Err(_) => Self::SecretFile,
            },
            // Réponses sans secret structuré : seul le masquage générique ci-dessous s'applique.
            // Liste exhaustive : une nouvelle requête doit dire si sa réponse en contient.
            Request::ListServers
            | Request::ServerInfo { .. }
            | Request::StartServer { .. }
            | Request::StopServer { .. }
            | Request::RestartServer { .. }
            | Request::KillServer { .. }
            | Request::WaitUntilReady { .. }
            | Request::SendCommand { .. }
            | Request::GetLogs { .. }
            | Request::ReadLogFile { .. }
            | Request::CreateServer(_)
            | Request::ImportModpack { .. }
            | Request::ImportExisting { .. }
            | Request::AcceptEula { .. }
            | Request::SetProperties { .. }
            | Request::UpdateSettings { .. }
            | Request::PlayerHistory { .. }
            | Request::PlayerAction { .. }
            | Request::ContentUpdates { .. }
            | Request::UpdateContent { .. }
            | Request::UpdateAllContent { .. }
            | Request::RollbackContent { .. }
            | Request::ListContent { .. }
            | Request::SearchContent { .. }
            | Request::InstallContent { .. }
            | Request::SetContentEnabled { .. }
            | Request::RemoveContent { .. }
            | Request::Backup { .. }
            | Request::ListBackups { .. }
            | Request::RestoreBackup { .. }
            | Request::DeleteBackup { .. }
            | Request::ListSchedule { .. }
            | Request::SetSchedule { .. }
            | Request::RunTask { .. }
            | Request::PinBackup { .. }
            | Request::SetBackupPolicy { .. }
            | Request::ListVersions { .. }
            | Request::SearchModpacks { .. }
            | Request::ListJava
            | Request::ListJobs
            | Request::ListFiles { .. }
            | Request::WriteFile { .. }
            | Request::EditFile { .. }
            | Request::DeleteFile { .. }
            | Request::GetMetrics { .. }
            | Request::SetCpuCores { .. }
            | Request::CpuTopology
            | Request::DeleteServer { .. }
            | Request::DuplicateServer { .. }
            | Request::ImportMrpackData { .. }
            | Request::AddContentFile { .. }
            | Request::PrepareMigration { .. }
            | Request::ReadMigration { .. }
            | Request::ReleaseMigration { .. }
            | Request::HytaleLogin { .. }
            | Request::ConfigureHytale { .. }
            | Request::UpdateHytale { .. }
            | Request::UpdateHorizon { .. }
            | Request::ClearJobs
            | Request::Rescan
            | Request::InstallJava { .. }
            | Request::WhoAmI
            | Request::Identify { .. }
            | Request::ActionLog { .. }
            | Request::CrashDiagnosis { .. }
            | Request::CrashReport { .. }
            | Request::ListWorlds { .. }
            | Request::CreateWorld { .. }
            | Request::SwitchWorld { .. }
            | Request::DeleteWorld { .. }
            | Request::UploadBegin { .. }
            | Request::UploadChunk { .. }
            | Request::ImportWorld { .. }
            | Request::ExportWorld { .. }
            | Request::ReadWorldExport { .. }
            | Request::ReleaseWorldExport { .. }
            | Request::ImportWorldFile { .. } => Self::Generic,
        }
    }

    pub(super) fn apply(self, response: &mut Value) {
        // Couleurs ANSI retirées d'abord (journaux lus sur disque) : `user_code=\x1b[1mABCD`
        // échapperait sinon au masquage. Les retours à la ligne des fichiers sont conservés.
        each_string(response, &|s| match crate::ansi::strip_escapes(s) {
            Cow::Owned(clean) => Some(clean),
            Cow::Borrowed(_) => None,
        });
        if let Some(data) = response.get_mut("data") {
            match self {
                Self::Properties => {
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
                Self::File | Self::SecretFile | Self::PropertiesFile => {
                    if let Some(Value::String(text)) = data.get_mut("content") {
                        *text = if matches!(self, Self::SecretFile) {
                            trf!(
                                "{MASK} (fichier secret masqué pour ce code)",
                                "{MASK} (secret file masked for this code)"
                            )
                        } else if matches!(self, Self::PropertiesFile) {
                            // Décoder les clés et joindre les continuations avant le masquage.
                            let masked = crate::properties::mask_values(text, MASK, |k, v| {
                                is_secret_key(k) || is_secret_value(v)
                            });
                            redact_text(&masked)
                        } else {
                            redact_text(text)
                        };
                    }
                }
                Self::PlayerLists => {
                    if let Some(Value::Array(ips)) = data.pointer_mut("/lists/banned_ips") {
                        for entry in ips {
                            if let Some(name) = entry.get_mut("name") {
                                *name = json!(MASK);
                            }
                        }
                    }
                }
                Self::Generic => {}
            }
        }
        drop_auth_urls(response);
        // Codes « device » et secrets écrits dans les journaux (jeton affiché par un mod…).
        each_string(response, &|s| {
            let codes = mask_device_codes(s);
            match mask_inline_secrets(&codes) {
                Cow::Owned(masked) => Some(masked),
                Cow::Borrowed(_) => matches!(codes, Cow::Owned(_)).then(|| codes.into_owned()),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banned_addresses_are_masked_for_non_admin_codes() {
        let req = Request::PlayerOverview { server: "s".into() };
        let mut response = json!({"ok": true, "data": {"stats": [], "lists": {
            "supported": true,
            "banned": [{"name": "Griefer", "uuid": "", "detail": "spam"}],
            "banned_ips": [{"name": "203.0.113.7", "uuid": "", "detail": "spam"}]
        }}});
        Redaction::for_request(&req).apply(&mut response);
        assert_eq!(response["data"]["lists"]["banned_ips"][0]["name"], MASK);
        assert_eq!(response["data"]["lists"]["banned_ips"][0]["detail"], "spam");
        assert_eq!(response["data"]["lists"]["banned"][0]["name"], "Griefer");
    }

    #[test]
    fn url_and_token_masking_stays_linear() {
        for unit in ["://", "a://b", "bearer x", "a.b.c"] {
            let hostile = unit.repeat(4 * 1024 * 1024 / unit.len());
            let t = std::time::Instant::now();
            drop(mask_inline_secrets(&hostile));
            assert!(
                t.elapsed() < std::time::Duration::from_secs(3),
                "{unit}: {:?}",
                t.elapsed()
            );
        }
    }

    #[test]
    fn masks_urls_bearers_and_token_shapes() {
        for (line, secret) in [
            (
                "url: jdbc:mysql://minecraft:hunter2@db.local/luckperms",
                "hunter2",
            ),
            (
                "uri = \"mongodb+srv://admin:S3cr3tPw@cluster0.example.net\"",
                "S3cr3tPw",
            ),
            ("Authorization: Bearer abcdef123456", "abcdef123456"),
            (
                "Connected with bot MTIzNDU2Nzg5MDEyMzQ1Njc4.GaBcDe.abcdefghijklmnopqrstuvwxyz12345",
                "GaBcDe",
            ),
            ("github = ghp_abcdefghijklmnopqrstuvwxyz0123456789", "ghp_"),
            ("aws AKIAIOSFODNN7EXAMPLE", "AKIAIOSFODNN7EXAMPLE"),
        ] {
            let out = mask_inline_secrets(line);
            assert!(!out.contains(secret), "{line} → {out}");
        }
        // Rien à masquer : URL sans identifiants, version de mod à points.
        for line in [
            "see https://modrinth.com/mod/sodium",
            "Loading mod sodium-0.5.11+mc1.21.1.jar",
        ] {
            assert_eq!(mask_inline_secrets(line), line);
        }
        for f in ["id_rsa", "id_ed25519.pub", ".netrc", "x.p8"] {
            assert!(is_secret_file(Path::new(f)), "{f}");
        }
    }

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
        for name in [
            "forwarding.secret",
            "config/bot-token.txt",
            ".env",
            "ssl/server.pem",
            "a.jks",
        ] {
            assert!(is_secret_file(Path::new(name)), "{name}");
        }
        for name in [
            "server.properties",
            "config.json",
            "mods/keys.toml.disabled",
        ] {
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
    fn file_masking_uses_the_same_path_as_the_reader() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".env"), "private-value").unwrap();
        for path in [".env", "./.env", " .env "] {
            let file = crate::files::read(root.path(), path).unwrap();
            let req = Request::ReadFile {
                server: "test".into(),
                path: path.into(),
            };
            let mut response = json!({"ok": true, "data": file});
            for_limited_role(&req, &mut response);
            assert!(!response.to_string().contains("private-value"));
        }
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
        assert!(matches!(
            mask_device_codes("exit code: 1"),
            Cow::Borrowed(_)
        ));
        let mut resp = json!({"ok": true, "data": {
            "auth_url": "https://x.hytale.com/v?user_code=Q",
            "logs": [{"seq": 1, "text": "Or visit: https://x.hytale.com/v?user_code=Q"}],
            "jobs": [{"step": "Enter code: QQ-1"}]
        }});
        for_limited_role(&Request::ListServers, &mut resp);
        assert_eq!(resp["data"]["auth_url"], Value::Null);
        let text = resp.to_string();
        assert!(!text.contains("=Q\"") && !text.contains("QQ-1"), "{text}");

        // Journal brut lu sur disque, avec couleurs autour du code.
        let mut log = json!({"ok": true, "data": {"lines": [
            "Or visit: https://x.hytale.com/v?user_code=\u{1b}[1mABCD\u{1b}[m",
            "Enter code: \u{1b}[32mWXYZ-99\u{1b}[0m"
        ]}});
        for_limited_role(&Request::ListServers, &mut log);
        let text = log.to_string();
        assert!(!text.contains("ABCD") && !text.contains("WXYZ"), "{text}");
    }

    #[test]
    fn horizon_settings_file_secrets_are_masked_for_limited_codes() {
        let content = "[server]\nmotd = \"Salut\"\n\n[api]\nbind = \"\"\ntoken = \"s3cr3t-api-token-123456\"   # 16 characters or more\n\n[discord]\nenabled = true\nwebhook = \"https://discord.com/api/webhooks/123/abcDEF\"\n\n[properties]\nrcon.password = \"hunter2hunter2\"\nmanagement-server-secret = \"XYZXYZXYZXYZXYZXYZXYZXYZXYZXYZXYZXYZXYZX\"\n";
        let mut resp =
            json!({"ok": true, "data": {"path": "server.toml", "size": 1, "content": content}});
        for_limited_role(
            &Request::ReadFile {
                server: "hz".into(),
                path: "server.toml".into(),
            },
            &mut resp,
        );
        let text = resp["data"]["content"].as_str().unwrap();
        for secret in ["s3cr3t-api-token", "abcDEF", "hunter2", "XYZXYZ"] {
            assert!(!text.contains(secret), "{secret} : {text}");
        }
        assert!(text.contains("motd = \"Salut\""), "{text}");
    }

    #[test]
    fn microsoft_sign_in_codes_are_hidden_from_limited_codes() {
        // Celui qui saisit le premier le code lie son compte Microsoft au lanceur Horizon de
        // l'hôte : comme pour Hytale, seuls les codes Admin le voient.
        let mut resp = json!({"ok": true, "data": [
            {"title": "Création", "status": {"status": "running",
              "step": "🔑 Connecte-toi à Microsoft : ouvre https://www.microsoft.com/link et entre le code P94UHLDC"}},
            {"title": "Update", "status": {"status": "running",
              "step": "🔑 Sign in to Microsoft: open https://www.microsoft.com/link and enter the code LS76UL2C"}},
            {"title": "Échec", "status": {"status": "failed",
              "error": "To sign in, open https://www.microsoft.com/link in a browser and enter the code D7D25S3U"}}
        ]});
        for_limited_role(&Request::ListJobs, &mut resp);
        let text = resp.to_string();
        for code in ["P94UHLDC", "LS76UL2C", "D7D25S3U"] {
            assert!(!text.contains(code), "{code} : {text}");
        }
        // Le reste du texte reste lisible.
        assert!(text.contains("microsoft.com/link"), "{text}");
        assert!(matches!(
            mask_device_codes("le code de connexion a expiré"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn masks_secrets_in_logs() {
        let line = "[12:00:01 INFO] [DiscordBot]: Bot token: MTA4.xyz.abc loaded; \
                    \"apiKey\": \"K-123\", password=hunter2 hook https://discord.com/api/webhooks/1/zz ok";
        let out = mask_inline_secrets(line);
        for secret in ["MTA4", "K-123", "hunter2", "webhooks/1"] {
            assert!(!out.contains(secret), "{secret} visible : {out}");
        }
        assert!(
            out.contains("[12:00:01 INFO]") && out.ends_with(" ok"),
            "{out}"
        );
        assert!(matches!(
            mask_inline_secrets("Token bucket refilled, 20 TPS"),
            Cow::Borrowed(_)
        ));
        // Fichier : retours à la ligne conservés après le nettoyage des couleurs.
        let mut file = json!({"ok": true, "data": {"content": "a=1\n\u{1b}[1mb\u{1b}[m=2\n"}});
        let req = Request::ReadFile {
            server: "s".into(),
            path: "c.properties".into(),
        };
        for_limited_role(&req, &mut file);
        assert_eq!(file["data"]["content"], "a=1\nb=2");
    }

    #[test]
    fn masking_stays_linear_on_hostile_text() {
        // 4 Mio de `user_code=` et de `token:` répétés (chat rempli par un joueur).
        let hostile =
            "user_code=AB token:token:password=x discord.com/api/webhooks ".repeat(70_000);
        let start = std::time::Instant::now();
        let codes = mask_device_codes(&hostile);
        let masked = mask_inline_secrets(&codes);
        assert!(!masked.contains("=AB"));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "masquage trop lent : {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn secrets_written_on_the_following_lines_are_masked_too() {
        for text in [
            "password: |\n  hunter2\n  suite2\nmotd: salut\n",
            "db:\n  password: >-\n\n    hunter2\n  host: salut\n",
            "password = \"\"\"\nhunter2\n\"\"\"\nmotd = \"salut\"\n",
            "token = '''\nhunter2'''\nmotd = \"salut\"\n",
            "password:\n  hunter2\nmotd: salut\n",
            "tokens = [\n  \"hunter2\",\n]\nmotd = \"salut\"\n",
            "\"password\":\n  \"hunter2\",\n\"motd\": \"salut\"\n",
        ] {
            let masked = redact_text(text);
            assert!(!masked.contains("hunter2"), "{text} -> {masked}");
            assert!(masked.contains("salut"), "{text} -> {masked}");
        }
    }
}
