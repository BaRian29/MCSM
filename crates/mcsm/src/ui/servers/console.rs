//! Onglet Console.

use mcsm_core::tr;
use std::time::Duration;

use eframe::egui::{self, RichText, Stroke};
use mcsm_core::logparse::{self, Level};
use mcsm_core::model::{Game, ServerSummary, Stream};

use super::{MAX_CONSOLE, ServerView};
use crate::ui::hytale::{self};
use crate::ui::{App, poller::ServerReads, theme};

pub(super) fn console(app: &mut App, ui: &mut egui::Ui, s: &ServerSummary) {
    if s.flavor.game() == Game::Hytale {
        hytale::auth_banner(app, ui, s);
    }
    let hint = match s.flavor.game() {
        Game::Minecraft | Game::Horizon => tr!(
            "Commande — ex. say Bonjour, op Steve, gamerule keepInventory true",
            "Command — e.g. say Hello, op Steve, gamerule keepInventory true"
        ),
        Game::Hytale => tr!(
            "Commande — ex. auth status, help, op add <joueur>, stop",
            "Command — e.g. auth status, help, op add <player>, stop"
        ),
    };
    let can_send = app.can("send_command");
    let (view, source) = app.server_reads(&s.id);
    poll_logs(view, &source, ui.ctx());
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
                    RichText::new(empty_console_hint(s.state.is_alive()))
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

fn empty_console_hint(alive: bool) -> &'static str {
    if alive {
        tr!(
            "En attente de la sortie du serveur…",
            "Waiting for server output…"
        )
    } else {
        tr!(
            "Console vide — démarre le serveur pour voir sa sortie ici.",
            "Empty console — start the server to see its output here."
        )
    }
}

fn poll_logs(view: &mut ServerView, source: &ServerReads<'_>, ctx: &egui::Context) {
    let period = if source.is_remote() {
        ctx.request_repaint_after(Duration::from_millis(300));
        Duration::from_millis(250)
    } else {
        Duration::ZERO
    };
    let since = view.console.last_seq();
    view.logs
        .update(source, period, move |t, id| t.logs(id, since, MAX_CONSOLE));
    if let Some(lines) = view.logs.value.take() {
        view.console.extend(lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{target::Target, ui::poller::Poller};
    use mcsm_core::remote::{Link, Profile};
    use std::{
        net::TcpListener,
        sync::{Arc, mpsc},
        thread,
    };

    #[test]
    fn running_server_with_no_logs_waits_for_output() {
        assert_eq!(
            empty_console_hint(true),
            tr!(
                "En attente de la sortie du serveur…",
                "Waiting for server output…"
            )
        );
    }

    #[test]
    fn failed_log_read_counts_as_a_poll() {
        let target = Target::Remote(Arc::new(Link::new(Profile {
            name: "test".into(),
            address: "127.0.0.1:invalid".into(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        })));
        let mut view = ServerView::default();
        let ctx = egui::Context::default();
        let poller = Poller::start(target.clone(), ctx.clone(), Duration::from_secs(60));
        let source = ServerReads::new(&target, Some(&poller), "test");
        poll_logs(&mut view, &source, &ctx);
        assert!(view.logs.is_loading());
        let start = std::time::Instant::now();
        while view.logs.is_loading() {
            assert!(start.elapsed() < Duration::from_secs(2));
            thread::yield_now();
            poll_logs(&mut view, &source, &ctx);
        }
        poll_logs(&mut view, &source, &ctx);
        assert!(
            !view.logs.is_loading(),
            "nouvelle tentative dès l’image suivante"
        );
    }

    #[test]
    fn silent_host_does_not_block_console_refresh() {
        // Le port accepte les connexions, mais ne répond jamais au client TLS.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = Target::Remote(Arc::new(Link::new(Profile {
            name: "test".into(),
            address: listener.local_addr().unwrap().to_string(),
            fingerprint: String::new(),
            token: String::new(),
            role: None,
        })));
        let (done, returned) = mpsc::channel();
        let ui = thread::spawn(move || {
            let ctx = egui::Context::default();
            let mut view = ServerView::default();
            let poller = Poller::start(target.clone(), ctx.clone(), Duration::from_secs(60));
            let source = ServerReads::new(&target, Some(&poller), "test");
            poll_logs(&mut view, &source, &ctx);
            assert!(view.logs.is_loading());
            done.send(()).unwrap();
        });
        let result = returned.recv_timeout(Duration::from_secs(2));
        drop(listener);
        ui.join().unwrap();
        result.expect("la console attend la réponse TLS sur le fil de l’interface");
    }
}
