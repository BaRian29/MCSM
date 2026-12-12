//! Onglet Joueurs. Les commandes et les lectures réseau ne bloquent pas le dessin.

use std::time::Duration;

use eframe::egui;
use mcsm_core::model::ServerSummary;
use mcsm_core::players::PlayerEvent;
use mcsm_core::tr;

use super::Refresh;
use crate::target::Target;
use crate::ui::App;
use mcsm_widgets::Task;

#[derive(Default)]
pub(super) struct State {
    panel: mcsm_widgets::Players,
    history: Refresh<Vec<PlayerEvent>>,
    overview: Refresh<mcsm_core::players::PlayerOverview>,
    command: Task<()>,
}

pub(super) fn show(app: &mut App, ui: &mut egui::Ui, server: &ServerSummary) {
    let supported = app.supports("players");
    let can_manage = supported && app.can("player_action");
    if let Some(result) = app.server_view.players.command.take() {
        match result {
            Ok(()) => app.toast(tr!("Commande envoyée", "Command sent")),
            Err(error) => app.toast_error(error),
        }
        // Listes relues après une action (fichiers modifiés serveur arrêté).
        app.server_view.players.overview = Refresh::default();
    }
    let (view, source) = app.server_reads(&server.id);
    let state = &mut view.players;
    if supported {
        state
            .history
            .update(&source, Duration::from_secs(5), Target::player_history);
        state
            .overview
            .update(&source, Duration::from_secs(5), Target::player_overview);
        if state.history.value.is_none() {
            if state.history.is_loading() {
                ui.spinner();
            } else {
                ui.label(tr!("Historique indisponible.", "History unavailable."));
            }
        }
    } else {
        ui.label(tr!(
            "Mets à jour MCSM sur l’hôte pour gérer les joueurs et voir l’historique.",
            "Update MCSM on the host for player actions and history."
        ));
    }
    if let Some(request) = state.panel.show(
        ui,
        server,
        can_manage && !state.command.is_running(),
        state.history.value.as_deref(),
        state.overview.value.as_ref(),
    ) {
        let target = app.target.clone();
        app.server_view.players.command = Task::spawn(ui.ctx(), move || {
            target.call(request).map(drop).map_err(|e| e.to_string())
        });
    }
}
