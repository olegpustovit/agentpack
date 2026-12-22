//! Placeholders for first reads and explicit history requests.
use pxui::ui::{Keyframe, Look, Node, Role, Size};
use pxui::{Keyframes, Ui};

#[derive(Default)]
pub struct LoadingRows(Option<f64>);

impl LoadingRows {
    pub fn draw(&mut self, ui: &mut Ui, pending: bool, label: &'static str) -> bool { self.lines(ui, pending, label, 3) }

    /// `lines` stacked 2 px lines, which show after 0.3 s.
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
        let fill = Look::NONE.fill(crate::kit::ink(crate::theme::SKELETON));
        let reduced_motion = ui.tokens().reduced_motion;
        let group = ui.column(
            Node::column().w(Size::Grow).role(Role::StatusBar),
            |ui| {
                for index in 0..lines {
                    let row = ui.node(
                        index as i64,
                        Node::DEFAULT.w(Size::Grow).h_px(2.0).look(fill),
                    );
                    if !reduced_motion {
                        ui.animate_keys(
                            &row,
                            &[Keyframe::opacity(0.0, 0.0), Keyframe::opacity(0.2, 1.0)],
                            &Keyframes::DEFAULT,
                        );
                    }
                }
            },
        );
        ui.a11y_name(&group, label);
        true
    }
}

#[cfg(test)]
#[test]
fn skeleton_waits_for_slow_reads_and_clears_on_settle() {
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
