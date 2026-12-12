//! Simulation des gestes pour les tests des deux clients.
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

pub fn frame(
    ctx: &Context,
    events: Vec<Event>,
    mut render: impl FnMut(&mut egui::Ui),
) -> Vec<(String, Pos2)> {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(360.0, 620.0))),
        events,
        ..RawInput::default()
    };
    let frame = ctx.run_ui(input, |ui| render(ui));
    let labels = frame
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some((
                t.galley.text().to_owned(),
                Rect::from_min_size(t.pos, t.galley.size()).center(),
            )),
            _ => None,
        })
        .collect();
    frame.drop_without_applying_deltas();
    labels
}

/// Simule un appui sur le texte visible.
///
/// # Panics
/// Échoue si le libellé est absent de la vue.
#[allow(clippy::panic)]
pub fn tap(ctx: &Context, label: &str, mut render: impl FnMut(&mut egui::Ui)) {
    let labels = frame(ctx, Vec::new(), &mut render);
    let pos = labels
        .iter()
        .find(|(t, _)| t == label)
        .unwrap_or_else(|| panic!("{label} absent de {labels:?}"))
        .1;
    let press = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(
        ctx,
        vec![Event::PointerMoved(pos), press(true)],
        &mut render,
    );
    frame(ctx, vec![press(false)], &mut render);
}
