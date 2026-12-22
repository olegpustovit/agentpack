//! The ledger (web `ui/src/features/system/{row.tsx,ledger.css}`): section heads in the margin, each value or action after its subject.
//! Settings, a machine, Memory and Problems are typeset the same way. A narrow pane stacks the head over its rows.
use crate::kit::{self, BODY, CTL, GROUP, HEAD, MEASURE, META, ORIGIN, S};
use pxui::geom::Edges;
use pxui::ui::{key_of, Align, Justify, Node, Size};
use pxui::{Handle, Role, Ui};

/// The column of a row's subject; its value or action starts 8 px after it.
pub(crate) const SUBJECT: f32 = 300.0;
const MARGIN_HEAD: f32 = 136.0;

/// A page column of 600 px or more, as the web's container query asks: a tablet window beside the list may have less, a phone on its
/// side more.
pub(crate) fn wide(ui: &Ui) -> bool {
    ui.content_rect().w - if kit::phone() { 0.0 } else { kit::LIST_W } - 2.0 * *ORIGIN >= 600.0
}

/// What a line holds after its subject. A wide line sets its parts on one baseline, which a container has none of here, so each kind
/// knows how far its subject drops, and a head how far it drops beside it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    /// Nothing: the subject says it all.
    Plain,
    /// Text.
    Fact,
    /// Words and values that act.
    Acts,
    /// A project's line: its state, its name, then its controls.
    Item,
}

impl Line {
    fn subject(self) -> f32 { match self { Self::Plain => 0.0, Self::Fact => 1.0, Self::Acts => 4.75, Self::Item => 3.85 } }
    fn head(self) -> f32 { match self { Self::Plain => 0.0, Self::Fact => 0.5, Self::Acts => 5.0, Self::Item => 9.0 } }
}

/// Lines under one head, the first of them of kind `first`. Returns the group, to scroll to.
pub(crate) fn group(ui: &mut Ui, title: &str, first: Line, f: impl FnMut(&mut Ui)) -> Handle { group_with(ui, title, first, |_| {}, f) }

/// `group` with an action beside its head.
pub(crate) fn group_with(ui: &mut Ui, title: &str, first: Line, mut action: impl FnMut(&mut Ui), mut f: impl FnMut(&mut Ui)) -> Handle {
    let wide = wide(ui);
    let mut group = None;
    let node = if wide { Node::row().gap(S[5]) } else { Node::column() };
    crate::motion::next(ui, key_of(0, title), |ui| {
        let section = ui.node("group", node.w(Size::Grow).max_w(*MEASURE).padding(Edges::ZERO.t(S[7])).role(Role::Group));
        ui.within(&section, &mut |ui| {
            let margin = if wide { kit::pinned(MARGIN_HEAD, first.head()) } else { Node::column().w(Size::Grow) };
            ui.column(margin, |ui| {
                ui.row(Node::row().w(Size::Grow).gap(S[3]).align(if wide { Align::Start } else { Align::Center }), |ui| {
                    let style = if wide { HEAD.line_height(*CTL) } else { GROUP.grow() };
                    ui.label(title, style.role(Role::Heading));
                    action(ui);
                });
            });
            ui.column(Node::column().w(Size::Grow), |ui| f(ui));
        });
        ui.a11y_name(&section, title);
        group = Some(section);
    });
    group.expect("an id scope runs its content")
}

/// One line: the subject with an optional quiet note under it, then what `line` says it holds.
pub(crate) fn row(ui: &mut Ui, label: &str, note: &str, line: Line, mut f: impl FnMut(&mut Ui)) {
    let wide = wide(ui);
    let node = if wide { Node::row().pad_y(S[2]) } else { Node::row().align(Align::Center).min_h(*kit::ROW_LIST) };
    ui.row(node.w(Size::Grow).gap(S[3]), |ui| {
        let subject = if wide { Node::column().w_px(SUBJECT).shrink(1.0).padding(Edges::ZERO.t(line.subject())) } else { Node::column().w(Size::Grow).pad_y(S[1]) };
        ui.column(subject, |ui| {
            ui.label(label, BODY.line_height(if kit::phone() { 23.375 } else { 19.25 }).grow().wrap());
            if !note.is_empty() { ui.label(note, META.grow().wrap()); }
        });
        if line == Line::Plain { return; }
        let controls = kit::FIT.gap(if wide { S[3] } else { S[2] });
        ui.row(if wide && line == Line::Acts { controls.w(Size::Grow) } else if wide { controls } else { controls.justify(Justify::End) }, |ui| f(ui));
    });
}

/// A line that states a fact.
pub(crate) fn fact(ui: &mut Ui, label: &str, value: &str) {
    row(ui, label, "", Line::Fact, |ui| { ui.label(value, BODY.color(kit::TEXT2)); });
}

/// A dangerous word: red, the last on its line.
pub(crate) fn danger_word(ui: &mut Ui, key: &'static str, text: &str) -> bool {
    kit::text_button(ui, key, text, kit::SMALL.weight(700).color(kit::DANGER), kit::DANGER, *CTL, true).clicked
}
