pub(crate) mod composer;
mod config;
#[cfg(any(test, feature = "fixtures"))]
mod fixture_view;
#[cfg(any(test, feature = "fixtures"))]
pub use fixture_view::{Action, ChatView};
mod live_rows;
mod markdown;
pub use markdown::{markdown_labels, MarkdownLabel};
pub use live_rows::{helper_foot, helper_of, helper_running, helper_title, sent_message, Around, LiveRows, MessageAction};
mod panels;
pub(crate) mod popover;
mod requests;
mod review;
#[cfg(any(test, feature = "fixtures"))]
mod rows;
mod state;
mod work;
pub(crate) use state::seconds;
pub use state::working;

pub use composer::{Ask, Composer, Edit as ComposerAction, QueueEdit, Queued, Reference};
pub use config::{Config as ChatConfig, ConfigAction, ConfigView, Context};
pub use panels::{Changes, ChangesAction, Goal, GoalAction, Panel};
use crate::kit;
use pxui::{Flags, Handle, Label, Point, Ui, ui::context_clicked};

/// "f" in the 760 px page column, "pad" around it. The key keeps what "f" draws the same thing, keyboard focus included,
/// while other columns come and go above it: containers without one are known by their place.
pub fn column(ui: &mut Ui, key: &'static str, pad: pxui::ui::Edges, mut f: impl FnMut(&mut Ui)) {
    use pxui::ui::{Justify, Node, Size};
    let pad = pad.l(*kit::ORIGIN).r(*kit::ORIGIN);
    let row = ui.node(key, Node::row().w(Size::Grow).padding(pad).justify(Justify::Center));
    ui.within(&row, &mut |ui| { ui.column(Node::column().w(Size::Grow).max_w(*kit::MEASURE), |ui| f(ui)); });
}

/// A filled multi-line field "rows" lines high; returns the new text when it changed.
pub(crate) fn area(ui: &mut Ui, key: &'static str, name: &str, placeholder: &str, value: &str, rows: f32, focus: bool) -> Option<String> {
    let h = rows * if kit::phone() { 25.5 } else { 20.3 } + 10.0;
    let options = pxui::ProseArea { body: *kit::BODY, name, placeholder, placeholder_ink: kit::ink(kit::TEXT2), focus: focus.then_some(true), ..pxui::ProseArea::DEFAULT };
    let node = pxui::ui::Node::column().w(pxui::Size::Grow).h_px(h).pad_x(kit::S[2] + 1.0).pad_y(kit::S[1] + 1.0).look(pxui::ui::Look::NONE.fill(kit::ink(kit::SURFACE)));
    ringed_area(ui, key, value, node, &options, kit::ink(kit::PRESS), 2.0)
}

// A multi-line field that wears a ring outside its edge while it has the keyboard.
fn ringed_area(ui: &mut Ui, key: &'static str, value: &str, node: pxui::Node, options: &pxui::ProseArea<'_>, color: pxui::geom::Rgba, w: f32) -> Option<String> {
    let (mut changed, mut focused) = (None, false);
    // The field clips what it draws, so the ring belongs to the box around it.
    let edge = ui.column(pxui::ui::Node::column().w(pxui::Size::Grow), |ui| {
        let area = ui.text_area_prose(key, value, node, options).expect("the field is laid out");
        (changed, focused) = (area.changed.map(str::to_owned), area.response.focused);
    });
    if focused {
        ui.canvas_over(&edge, move |paint, rect| {
            let out = w / 2.0;
            paint.stroke(pxui::Rect::new(rect.x - out, rect.y - out, rect.w + w, rect.h + w), pxui::Stroke::new(color).width(w));
        });
    }
    changed
}


/// The web's `opacity` on one label; a look's opacity stops at its own node.
pub(crate) fn fade(ui: &mut Ui, label: &Handle, color: pxui::theme::ColorToken, opacity: f32) {
    use pxui::ui::{Look, State, States};
    ui.style(label, &States::of(Look::NONE.text(kit::ink(color)).opacity(opacity)), State::default());
}

/// The wash of what an open menu is about.
const HELD: pxui::theme::Look = pxui::theme::Look::NONE.fill(kit::ink(kit::PRESS));

pub(crate) const CONTEXT_HIT: Flags = Flags::CLICKABLE.or(Flags::CAPTURE_UNCLAIMED).or(Flags::HOVER_FREE);

fn context_point(ui: &Ui, handle: &Handle) -> Option<Point> {
    let signal = ui.signal(handle);
    context_clicked(&signal).then(|| Point::new(signal.release_point.0, signal.release_point.1))
}

#[cfg(test)]
fn context_click(ui: &mut Ui, rect: pxui::Rect, build: &mut dyn FnMut(&mut Ui)) {
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event::pointer(kind, 1, (rect.x + rect.w / 2.0).into(), (rect.y + rect.h / 2.0).into());
        pxui::testing::frame(ui, &[event], build);
    }
    pxui::testing::frame(ui, &[], build);
}

#[cfg(test)]
fn drag_read_only(ui: &mut Ui, start: pxui::Rect, end: pxui::Rect, build: &mut dyn FnMut(&mut Ui)) {
    use pxui::{Event, testing};
    let start = (f64::from(start.x + 1.0), f64::from(start.y + start.h / 2.0));
    let end = (f64::from(end.x + end.w - 1.0), f64::from(end.y + end.h / 2.0));
    testing::frame(ui, &[
        Event::pointer(Event::POINTER_PRESSED, 0, start.0, start.1),
        Event::pointer(Event::POINTER_MOVED, 0, end.0, end.1),
        Event::pointer(Event::POINTER_RELEASED, 0, end.0, end.1),
    ], build);
}

#[cfg(test)]
fn copy_read_only(ui: &mut Ui, build: &mut dyn FnMut(&mut Ui)) {
    use input::Key;
    use pxui::{Event, testing};
    let command = if cfg!(target_os = "macos") { Key::Meta } else { Key::Ctrl };
    testing::frame(ui, &[
        Event { kind: Event::KEY_PRESSED, code: command.code(), ..Default::default() },
        Event { kind: Event::KEY_PRESSED, code: Key::KeyChar('c').code(), ..Default::default() },
        Event { kind: Event::KEY_RELEASED, code: command.code(), ..Default::default() },
    ], build);
}

#[cfg(test)]
fn select_read_only(ui: &mut Ui, caption: &str, from: u32, to: u32, build: &mut dyn FnMut(&mut Ui)) {
    let node = ui.a11y_nodes().iter().find(|node| ui.a11y_name_of(node) == caption).unwrap();
    ui.inject_a11y(&[pxui::A11yAction { id: node.id, action_code: 64, payload: f64::from(from), end: to, ..Default::default() }]);
    pxui::testing::frame(ui, &[], build);
    let node = ui.a11y_nodes().iter().find(|node| ui.a11y_name_of(node) == caption).unwrap();
    assert_eq!(node.selection, [from, to]);
}

pub fn context_meter(ui: &mut pxui::Ui, label: &str, fraction: Option<f32>) {
    ui.progress("context", label, fraction, &pxui::Progress::DEFAULT);
}

#[test]
fn context_meter_renders_the_prepared_usage_label() {
    let ui = crate::doc::frames(2, &mut |ui| context_meter(ui, "25% context", Some(0.25)));
    assert!(pxui::testing::find(&ui, pxui::Role::Progress, "25% context").is_some());
}
pub use requests::{Answer, Asker, Dock, RequestAction, Value};
pub use review::{Review, ReviewAction, Reviewed};

/// Reply text, `.md` on the web: 15 px on 24, a phone's 17 on 27.2.
fn reply_text() -> Label { crate::kit::CHAT.line_height(if crate::kit::phone() { 27.2 } else { 24.0 }).wrap().grow() }

/// Code and tool output, 12 px on 19.2, a phone's 14 on 22.4.
fn code_text() -> Label { crate::kit::META.color(crate::theme::TEXT).font(crate::theme::MONO).line_height(if crate::kit::phone() { 22.4 } else { 19.2 }) }

const REPLY_LINE_HEIGHT: f32 = 16.8;
const ROW_PADDING_Y: f32 = 5.0;
pub const REPLY_TEXT: Label = Label::BODY
    .wrap()
    .grow()
    .pad(0.0)
    .line_height(REPLY_LINE_HEIGHT);

const ROW_ESTIMATE: f32 = REPLY_LINE_HEIGHT + 2.0 * ROW_PADDING_Y;
const END_LINE: f32 = 1.0;
const END_TOLERANCE: f32 = 8.0;
