//! The ledger (web `ui/src/features/system/{row.tsx,ledger.css}`): section heads in the margin, each value or action after its subject.
//! Settings, a machine, Memory and Problems are typeset the same way. A narrow pane stacks the head over its rows.
use crate::kit::{self, BODY, CTL, GROUP, HEAD, MEASURE, META, S};
use pxui::geom::Edges;
use pxui::ui::{key_of, Align, Justify, Node, Size};
use pxui::{Handle, Role, Ui};

/// The column of a row's subject; its value or action starts 8 px after it.
pub(crate) const SUBJECT: f32 = 300.0;
const MARGIN_HEAD: f32 = 136.0;

pub(crate) fn wide() -> bool { !kit::phone() }

/// `kit::page` on the web's column: the thumb of a pxui scroll view takes 10 px, a browser's floats.
pub(crate) fn page(ui: &mut Ui, key: &'static str, mut f: impl FnMut(&mut Ui)) -> Handle {
    kit::page(ui, key, |ui| {
        ui.column(Node::column().w(Size::Grow).align(Align::Center).margin(Edges::new(0.0, 0.0, -10.0, 0.0)), |ui| {
            ui.column(Node::column().w(Size::Grow).max_w(*MEASURE), |ui| f(ui));
        });
    })
}

/// Rows under one head. Returns the head, to scroll to.
pub(crate) fn group(ui: &mut Ui, title: &str, f: impl FnMut(&mut Ui)) -> Handle { group_with(ui, title, |_| {}, f) }

/// `group` with an action under its head.
pub(crate) fn group_with(ui: &mut Ui, title: &str, mut action: impl FnMut(&mut Ui), mut f: impl FnMut(&mut Ui)) -> Handle {
    let wide = wide();
    let mut head = None;
    let node = if wide { Node::row().gap(S[5]).align(Align::Baseline) } else { Node::column() };
    ui.id(key_of(0, title), |ui| {
        let section = ui.node("group", node.w(Size::Grow).max_w(*MEASURE).padding(Edges::ZERO.t(S[7])).role(Role::Group));
        ui.within(&section, &mut |ui| {
            let style = if wide { HEAD.line_height(*CTL).w_px(MARGIN_HEAD) } else { *GROUP };
            ui.column(if wide { Node::column().w_px(MARGIN_HEAD) } else { Node::column() }, |ui| {
                head = Some(ui.label(title, style.role(Role::Heading)));
                action(ui);
            });
            ui.column(Node::column().w(Size::Grow), |ui| f(ui));
        });
        ui.a11y_name(&section, title);
    });
    head.expect("a row runs its content")
}

/// One line: the subject with an optional quiet note under it, then its value or actions.
pub(crate) fn row(ui: &mut Ui, label: &str, note: &str, mut f: impl FnMut(&mut Ui)) {
    let wide = wide();
    let node = if wide { Node::row().align(Align::Baseline).pad_y(S[2]) } else { Node::row().align(Align::Center).min_h(*kit::ROW_LIST) };
    ui.row(node.w(Size::Grow).gap(S[3]), |ui| {
        let subject = if wide { Node::column().w_px(SUBJECT) } else { Node::column().w(Size::Grow).pad_y(S[1]) };
        ui.column(subject, |ui| {
            ui.label(label, BODY.line_height(19.25).grow().wrap());
            if !note.is_empty() { ui.label(note, META.grow().wrap()); }
        });
        let controls = Node::row().gap(if wide { S[3] } else { S[2] }).align(Align::Baseline);
        ui.row(if wide { controls.w(Size::Grow) } else { controls.justify(Justify::End) }, |ui| f(ui));
    });
}

/// A line that states a fact.
pub(crate) fn fact(ui: &mut Ui, label: &str, value: &str) {
    row(ui, label, "", |ui| { ui.label(value, BODY.color(kit::TEXT2).grow().wrap()); });
}

/// A dangerous word: red, the last on its line.
pub(crate) fn danger_word(ui: &mut Ui, key: &'static str, text: &str) -> bool {
    kit::text_button(ui, key, text, kit::SMALL.weight(700).color(kit::DANGER), kit::DANGER, *CTL, true).clicked
}
