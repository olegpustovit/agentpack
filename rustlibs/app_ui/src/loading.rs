//! The hairline that holds the place of a first read or an asked-for page, once it is slow.
use pxui::ui::{Keyframe, Look, Node, Role, Size};
use pxui::{Keyframes, Ui};

#[derive(Default)]
pub struct LoadingRows(Option<f64>);

impl LoadingRows {
    pub fn draw(&mut self, ui: &mut Ui, pending: bool, label: &'static str) -> bool { self.lines(ui, pending, label, 1) }

    /// As `draw`, for the place of `lines` stacked rows.
    pub fn lines(&mut self, ui: &mut Ui, pending: bool, label: &'static str, lines: usize) -> bool {
        if !pending {
            self.0 = None;
            return false;
        }
        let now = ui.now();
        let show_at = *self.0.get_or_insert(now + 0.3);
        if now < show_at {
            ui.repaint_after(show_at - now);
            return false;
        }
        let line = ui.node("loading", Node::DEFAULT.w(Size::Grow).h_px(2.0 * lines as f32).role(Role::StatusBar).look(Look::NONE.fill(ui.tokens().foreground.with_alpha(51))));
        let shown = (now - show_at) as f32;
        if shown < 0.2 && !ui.tokens().reduced_motion { ui.animate_keys(&line, &[Keyframe::opacity(0.0, 0.0), Keyframe::opacity(0.2, 1.0)], &Keyframes::DEFAULT.offset(shown)); }
        ui.a11y_name(&line, label);
        true
    }
}

#[cfg(test)]
#[test]
fn the_line_waits_for_slow_reads_and_clears_on_settle() {
    use pxui::{FrameIn, doc, testing};
    let mut loading = LoadingRows::default();
    let mut ui = doc::frames(1, &mut |_| {});
    for (time, pending, visible) in [
        (1.0, true, false),
        (1.29, true, false),
        (1.31, true, true),
        (1.6, false, false),
        (2.0, true, false),
        (2.1, false, false),
        (2.5, false, false),
    ] {
        ui.frame(&FrameIn::new(320.0, 240.0).time(time), &mut |ui| {
            ui.label("Conversation", pxui::Label::TITLE);
            assert_eq!(loading.draw(ui, pending, "Loading history"), visible, "frame at {time}");
        })
        .unwrap();
        assert_eq!(
            testing::find(&ui, Role::StatusBar, "Loading history").is_some(),
            visible,
            "accessibility frame at {time}"
        );
    }
    assert!(ui.repaint_at().is_none());
}
