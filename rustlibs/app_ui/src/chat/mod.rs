mod composer;
mod config;
#[cfg(any(test, feature = "fixtures"))]
mod fixture_view;
#[cfg(any(test, feature = "fixtures"))]
pub use fixture_view::{Action, ChatView};
mod live_rows;
mod markdown;
pub use markdown::{markdown_labels, MarkdownLabel};
pub use live_rows::{LiveRows, MessageAction};
mod panels;
mod requests;
mod review;
mod rows;
mod state;
mod work;
pub use state::working;
pub(crate) use state::working_detail;

pub use composer::{Composer, Edit as ComposerAction};
pub use config::{Config as ChatConfig, ConfigAction};
pub use panels::{inspector, live_goal_header, Goal, GoalAction, Inspection, Panel};
use pxui::{Flags, Handle, Label, Point, Ui, ui::context_clicked};

const CONTEXT_HIT: Flags = Flags::CLICKABLE.or(Flags::CAPTURE_UNCLAIMED).or(Flags::HOVER_FREE);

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
    let ui = pxui::doc::frames(2, &mut |ui| context_meter(ui, "25% context", Some(0.25)));
    assert!(pxui::testing::find(&ui, pxui::Role::Progress, "25% context").is_some());
}
pub use requests::{Answer, Dock, RequestAction, Value};
pub use review::{Review, ReviewAction};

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
