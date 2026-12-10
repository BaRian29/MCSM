//! Onglet Console.

use mcsm_core::tr;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Stroke};
use mcsm_core::logparse::{self, Level};
use mcsm_core::model::{Game, ServerSummary, Stream};

use super::MAX_CONSOLE;
use crate::ui::hytale::{self};
use crate::ui::{App, theme};

pub(super) fn console(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    let hytale_detail = app
        .server_view
        .detail
        .as_ref()
        .filter(|_| s.flavor.game() == Game::Hytale)
        .map(|(_, d)| d.clone());
    if let Some(d) = hytale_detail {
        hytale::auth_banner(app, ui, s, &d);
    }
    let hint = match s.flavor.game() {
        Game::Minecraft => tr!(
            "Commande — ex. say Bonjour, op Steve, gamerule keepInventory true",
            "Command — e.g. say Hello, op Steve, gamerule keepInventory true"
        ),
        Game::Hytale => tr!(
            "Commande — ex. auth status, help, op add <joueur>, stop",
            "Command — e.g. auth status, help, op add <player>, stop"
        ),
    };
    let can_send = app.can("send_command");
    poll_logs(app, ui.ctx(), s);
    let view = &mut app.server_view;
    let lines = view.console.lines();
    let input_height = 58.0;
    let height = (ui.available_height() - input_height).max(120.0);
    egui::Frame::new()
        .fill(theme::BG_DEEP)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_height(height);
            ui.set_width(ui.available_width());
            if lines.is_empty() {
                ui.label(
                    RichText::new(tr!(
                        "Console vide — démarre le serveur pour voir sa sortie ici.",
                        "Empty console — start the server to see its output here."
                    ))
                    .color(theme::MUTED)
                    .monospace(),
                );
                return;
            }
            let row = ui.text_style_height(&egui::TextStyle::Monospace);
            egui::ScrollArea::both()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show_rows(ui, row, lines.len(), |ui, range| {
                    for line in lines.iter().skip(range.start).take(range.len()) {
                        let color = match (line.stream, logparse::level(&line.text)) {
                            (Stream::Mcsm, _) => theme::ACCENT,
                            (_, Level::Error) => theme::ERR,
                            (_, Level::Warn) => theme::WARN,
                            (Stream::Err, Level::Info) => theme::MUTED,
                            (Stream::Out, Level::Info) => theme::TEXT,
                        };
                        ui.add(
                            egui::Label::new(RichText::new(&line.text).monospace().color(color))
                                .extend(),
                        );
                    }
                });
        });
    let mut to_send = None;
    ui.horizontal(|ui| {
        let alive = s.state.is_alive() && can_send;
        let edit = ui.add_enabled(
            alive,
            egui::TextEdit::singleline(&mut view.input)
                .hint_text(hint)
                .font(egui::TextStyle::Monospace)
                .desired_width(ui.available_width() - 110.0),
        );
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let send = ui
            .add_enabled(alive, theme::primary(tr!("Envoyer", "Send")))
            .clicked();
        if (enter || send) && !view.input.trim().is_empty() {
            to_send = Some(std::mem::take(&mut view.input));
            edit.request_focus();
        }
    });
    if let Some(cmd) = to_send
        && let Err(e) = app.target.send_command(&s.id.0, &cmd)
    {
        app.toast_error(e.to_string());
    }
}

fn poll_logs(app: &mut App, ctx: &egui::Context, s: &ServerSummary) {
    let view = &mut app.server_view;
    // À distance, on interroge la console 4 fois par seconde au plus.
    let due = !app.target.is_remote()
        || view
            .logs_at
            .is_none_or(|t| t.elapsed() > Duration::from_millis(250));
    if app.target.is_remote() {
        ctx.request_repaint_after(Duration::from_millis(300));
    }
    if due
        && let Ok(lines) = app
            .target
            .logs(&s.id.0, view.console.last_seq(), MAX_CONSOLE)
    {
        view.logs_at = Some(Instant::now());
        view.console.extend(lines);
    }
}
