//! Onglet Claude : conversation avec Claude Code, qui agit sur MCSM via le serveur MCP.

use std::fmt::Write as _;
use std::path::PathBuf;

use eframe::egui::{self, RichText, Stroke};

use super::{App, theme};
use crate::claude::{self, Event, TOOL_PREFIX};

enum Item {
    User(String),
    Assistant(String),
    Tool {
        name: String,
        input: String,
        result: Option<(bool, String)>,
    },
    Info(String),
    Error(String),
}

/// État de l'onglet.
pub struct ClaudeTab {
    pub binary: Option<PathBuf>,
    items: Vec<Item>,
    input: String,
    session: Option<String>,
    run: Option<claude::Run>,
    include_server: bool,
    total_cost: f64,
}

impl ClaudeTab {
    /// Nouvelle conversation après un changement de cible.
    pub fn on_target_change(&mut self, label: &str) {
        self.session = None;
        if !self.items.is_empty() {
            self.items.push(Item::Info(format!(
                "Cible : {label} — nouvelle conversation."
            )));
        }
    }

    fn apply(&mut self, ev: Event) {
        match ev {
            Event::Session(id) => self.session = Some(id),
            Event::Text(t) => self.items.push(Item::Assistant(t)),
            Event::ToolUse { name, input } => self.items.push(Item::Tool {
                name: name.strip_prefix(TOOL_PREFIX).unwrap_or(&name).to_owned(),
                input,
                result: None,
            }),
            Event::ToolResult { is_error, text } => {
                let pending = self.items.iter_mut().rev().find_map(|item| match item {
                    Item::Tool { result, .. } if result.is_none() => Some(result),
                    Item::Tool { .. }
                    | Item::User(_)
                    | Item::Assistant(_)
                    | Item::Info(_)
                    | Item::Error(_) => None,
                });
                if let Some(slot) = pending {
                    *slot = Some((is_error, text));
                }
            }
            Event::Done { cost_usd, error } => {
                self.total_cost += cost_usd.unwrap_or(0.0);
                if let Some(e) = error {
                    self.items.push(Item::Error(e));
                }
            }
            Event::Stderr(line) => self.items.push(Item::Error(line)),
        }
    }

    pub fn new() -> Self {
        Self {
            binary: claude::find_binary(),
            items: Vec::new(),
            input: String::new(),
            session: None,
            run: None,
            include_server: true,
            total_cost: 0.0,
        }
    }

    fn drain(&mut self) {
        let Some(run) = &self.run else { return };
        let events: Vec<Event> = run.events.try_iter().collect();
        let finished = run.finished();
        for ev in events {
            self.apply(ev);
        }
        if finished
            && self
                .run
                .as_ref()
                .is_some_and(|r| r.events.try_recv().is_err())
        {
            self.run = None;
        }
    }
}

fn context_for(app: &App) -> String {
    // Nom et version sont choisis par des tiers (un PC distant peut nommer un serveur) : ils
    // vont dans le prompt système, donc tronqués et réduits à des caractères simples.
    let clean = |text: &str| -> String {
        text.chars()
            .filter(|c| c.is_alphanumeric() || " ._-()".contains(*c))
            .take(40)
            .collect()
    };
    app.selected_summary().map_or_else(String::new, |s| {
        format!(
            "Serveur actuellement sélectionné dans l'app : id={} nom=« {} » type={} version={} état={}.",
            clean(&s.id.0),
            clean(&s.name),
            s.flavor,
            clean(&s.mc_version),
            s.state.label()
        )
    })
}

fn send(app: &mut App, ctx: &egui::Context, prompt: String) {
    let Some(binary) = app.claude.binary.clone() else {
        return;
    };
    let global = app.manager.global();
    let paths = app.manager.paths().clone();
    let remote = app.target.is_remote().then(|| app.target.label());
    let mut context = if app.claude.include_server {
        context_for(app)
    } else {
        String::new()
    };
    if let Some(host) = &remote {
        // Écrire dans une `String` ne peut pas échouer.
        let _ = write!(
            context,
            " Les outils agissent sur l'hôte distant « {host} » (un autre PC), pas sur ce PC."
        );
    }
    let opts = claude::Options {
        binary,
        exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mcsm")),
        // Dossier vide et privé : Claude Code y chercherait CLAUDE.md et .claude/settings.json
        // (qui peuvent déclarer des commandes), donc jamais un dossier écrit par des tiers.
        workdir: claude_workdir(&paths),
        mcp_config: paths.data_dir.join("claude-mcp.json"),
        mcp_args: tab_mcp_args(
            remote.as_deref(),
            global.claude_config_access,
            global.claude_console_access,
        ),
        model: global.claude_model,
        // Les outils fichiers de MCSM fonctionnent aussi sur un hôte distant.
        file_access: global.claude_file_access,
        console_access: global.claude_console_access,
        config_access: global.claude_config_access,
        resume: app.claude.session.clone(),
        context,
    };
    let wake = ctx.clone();
    match claude::spawn(&opts, &prompt, move || wake.request_repaint()) {
        Ok(run) => {
            app.claude.items.push(Item::User(prompt));
            app.claude.run = Some(run);
        }
        Err(e) => app
            .claude
            .items
            .push(Item::Error(format!("Impossible de lancer claude : {e}"))),
    }
}

/// Affiche l'onglet.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    app.claude.drain();
    let ctx = ui.ctx().clone();
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::BG)
                .inner_margin(egui::Margin::same(18)),
        )
        .show(ui, |ui| {
            header(app, ui);
            ui.separator();
            if app.claude.binary.is_none() {
                missing(ui);
                return;
            }
            let input_h = 96.0;
            let height = (ui.available_height() - input_h).max(160.0);
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .max_height(height)
                .show(ui, |ui| {
                    if app.claude.items.is_empty()
                        && let Some(prompt) = suggestions(ui)
                    {
                        send(app, &ctx, prompt);
                    }
                    app.claude.items.iter().for_each(|item| bubble(ui, item));
                    if app.claude.run.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Claude travaille…").color(theme::MUTED));
                        });
                    }
                });
            composer(app, ui, &ctx);
        });
}

fn header(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("✦").size(22.0).color(theme::ACCENT));
        ui.heading("Claude");
        if let Some(b) = &app.claude.binary {
            ui.label(
                RichText::new(b.display().to_string())
                    .small()
                    .color(theme::MUTED),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if app.claude.total_cost > 0.0 {
                ui.label(
                    RichText::new(format!("≈ {:.3} $", app.claude.total_cost))
                        .small()
                        .color(theme::MUTED),
                );
            }
            if let Some(run) = &app.claude.run {
                if ui.add(theme::danger("■ Arrêter")).clicked() {
                    run.cancel();
                    app.claude.items.push(Item::Info("Interrompu.".into()));
                }
            } else if ui.button("Nouvelle conversation").clicked() {
                app.claude.items.clear();
                app.claude.session = None;
            }
            ui.checkbox(
                &mut app.claude.include_server,
                "Contexte : serveur sélectionné",
            );
        });
    });
}

fn missing(ui: &mut egui::Ui) {
    theme::card()
        .stroke(Stroke::new(1.0, theme::WARN))
        .show(ui, |ui| {
            ui.label(
                RichText::new("Claude Code n'est pas installé (commande `claude` introuvable).")
                    .color(theme::WARN),
            );
            ui.label("Installe-le, puis relance MCSM :");
            ui.label(RichText::new("curl -fsSL https://claude.ai/install.sh | bash").monospace());
            ui.label(RichText::new("ou : npm install -g @anthropic-ai/claude-code").monospace());
            ui.hyperlink_to(
                "Documentation Claude Code",
                "https://docs.claude.com/en/docs/claude-code/overview",
            );
        });
}

fn suggestions(ui: &mut egui::Ui) -> Option<String> {
    ui.add_space(20.0);
    ui.label(RichText::new("Demande à Claude de gérer tes serveurs :").color(theme::MUTED));
    [
        "Liste mes serveurs et leur état",
        "Crée un serveur Fabric pour la dernière version avec Fabric API, Lithium et Chunky (j'accepte l'EULA)",
        "Le serveur sélectionné a planté : analyse les logs et propose une correction",
        "Fais une sauvegarde de tous mes serveurs",
        "Passe le serveur sélectionné en difficulté hard, 20 joueurs max, et redémarre-le",
    ]
    .into_iter()
    .find(|s| ui.add(egui::Button::new(RichText::new(*s).color(theme::ACCENT_2))).clicked())
    .map(str::to_owned)
}

fn bubble(ui: &mut egui::Ui, item: &Item) {
    let (fill, stroke, who, color) = match item {
        Item::User(_) => (theme::SURFACE_HI, theme::ACCENT_2, "Toi", theme::ACCENT_2),
        Item::Assistant(_) => (theme::PANEL, theme::ACCENT, "Claude", theme::ACCENT),
        Item::Tool {
            result: Some((true, _)),
            ..
        }
        | Item::Error(_) => (theme::PANEL, theme::ERR, "", theme::ERR),
        Item::Tool { .. } | Item::Info(_) => (theme::BG_DEEP, theme::BORDER, "", theme::MUTED),
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke.gamma_multiply(0.6)))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !who.is_empty() {
                ui.label(RichText::new(who).small().strong().color(color));
            }
            match item {
                Item::User(t) | Item::Assistant(t) => {
                    ui.label(t);
                }
                Item::Info(t) => {
                    ui.label(RichText::new(t).color(theme::MUTED));
                }
                Item::Error(t) => {
                    ui.label(RichText::new(t).color(theme::ERR).monospace());
                }
                Item::Tool {
                    name,
                    input,
                    result,
                } => {
                    let status = match result {
                        None => "…",
                        Some((false, _)) => "✔",
                        Some((true, _)) => "✖",
                    };
                    egui::CollapsingHeader::new(
                        RichText::new(format!("{status} 🔧 {name}"))
                            .monospace()
                            .color(color),
                    )
                    .id_salt((name, input, result.is_some()))
                    .show(ui, |ui| {
                        ui.label(RichText::new(input).monospace().small().color(theme::MUTED));
                        if let Some((_, text)) = result {
                            let shown: String = text.chars().take(4000).collect();
                            ui.label(RichText::new(shown).monospace().small());
                        }
                    });
                }
            }
        });
}

fn composer(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    let busy = app.claude.run.is_some();
    let mut fire = false;
    ui.horizontal(|ui| {
        let edit = ui.add_enabled(
            !busy,
            egui::TextEdit::multiline(&mut app.claude.input)
                .hint_text("Écris à Claude… (Ctrl+Entrée pour envoyer)")
                .desired_rows(3)
                .desired_width(ui.available_width() - 110.0),
        );
        let ctrl_enter =
            edit.has_focus() && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter));
        fire = ctrl_enter || ui.add_enabled(!busy, theme::primary("Envoyer")).clicked();
    });
    if fire && !app.claude.input.trim().is_empty() {
        let prompt = std::mem::take(&mut app.claude.input).trim().to_owned();
        send(app, ctx, prompt);
    }
}

/// Dossier de travail de `claude` (`~/.cache/mcsm/claude`, créé vide en 0700).
fn claude_workdir(paths: &mcsm_core::paths::Paths) -> PathBuf {
    let dir = paths.cache_dir.join("claude");
    if std::fs::create_dir_all(&dir).is_ok() {
        use std::os::unix::fs::PermissionsExt as _;
        // Au mieux : le dossier parent (cache de MCSM) est déjà en 0700.
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir
}

/// Arguments de `mcsm mcp` pour l'onglet Claude : `--redact` (secrets masqués dans tout ce
/// que l'onglet lit) et, selon les cases, `--lock-config` (ni outils de configuration ni
/// écriture des propriétés, listes d'op, datapacks, mods… même avec « Fichiers ») et
/// `--lock-console`. Le serveur MCP applique ces verrous lui-même, en plus des outils
/// interdits passés à Claude.
fn tab_mcp_args(remote: Option<&str>, config_access: bool, console_access: bool) -> Vec<String> {
    let locks = crate::mcp::Locks {
        redact: true,
        config: !config_access,
        console: !console_access,
    };
    std::iter::once("mcp")
        .chain(locks.args())
        .map(str::to_owned)
        .chain(
            remote
                .into_iter()
                .flat_map(|host| ["--remote".to_owned(), host.to_owned()]),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_config_unless_allowed() {
        assert_eq!(
            tab_mcp_args(None, false, false),
            ["mcp", "--redact", "--lock-config", "--lock-console"]
        );
        assert_eq!(tab_mcp_args(None, true, true), ["mcp", "--redact"]);
        assert_eq!(
            tab_mcp_args(Some("salon"), false, true),
            ["mcp", "--redact", "--lock-config", "--remote", "salon"]
        );
    }
}
