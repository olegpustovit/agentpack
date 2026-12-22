//! The web's ledger (`ui/src/features/system/{ledger.css,row.tsx}`): group heads in the margin, each state before its name, each action after
//! its subject. Narrow pages keep the heads above and the controls at the end. Also the forms its sheets share.
use crate::kit::{self, *};
use pxui::geom::{Edges, Rect};
use pxui::theme::{ColorToken, Look, States};
use pxui::ui::{Align, Justify, Node, Size};
use pxui::{A11yStates, Fill, Flags, Handle, Key, Label, Pressable, Response, Role, Ui};
use std::fmt;

const HEAD_W: f32 = 136.0;
const STATE_W: f32 = 96.0;
const NAME_W: f32 = 300.0;
const SLOT_W: f32 = 120.0;
/// Where a word's text starts in its 28 px box; a baseline-aligned name starts there too.
const WORD_Y: f32 = 4.58;
/// The same beside a switch, whose square carries the baseline.
const SWITCH_Y: f32 = 6.0;
const SMALL_INK: States = States::of(Look::NONE.fill(ink(TEXT))).hover(Look::NONE.fill(ink(TEXT)).opacity(0.85)).disabled(Look::NONE.fill(ink(TEXT)).opacity(0.4));
const SMALL_EDGE: States = States::of(Look::NONE.border(ink(TEXT), 2.0)).hover(Look::NONE.fill(ink(PRESS)).border(ink(TEXT), 2.0)).disabled(Look::NONE.border(ink(TEXT), 2.0).opacity(0.4));
const FILLED: States = States::of(Look::NONE.fill(ink(SURFACE))).disabled(Look::NONE.fill(ink(SURFACE)).opacity(0.4));

/// A row's name.
pub(super) fn name_style() -> Label { BODY.line_height(if phone() { 23.375 } else { 19.25 }) }

/// A small grey line under a name.
pub(super) type Note<'a> = Option<&'a dyn fmt::Display>;

/// How a group's head lines up with the first row of its body.
#[derive(Clone, Copy)]
pub(super) enum First {
    Switch,
    Word,
    /// Plain words: a state that isn't yours to change.
    Text,
    Heading,
}

/// The words after a row's name.
#[derive(Clone, Copy)]
pub(super) enum Slot<'a> {
    /// No action column at all.
    None,
    /// A row with a menu and no everyday action.
    Empty,
    /// The everyday action, shown while the row is hovered or focused.
    Hover(&'a str),
    Shown(&'a str),
}

#[derive(Default)]
pub(super) struct Hit {
    pub word: bool,
    pub more: Option<Rect>,
}

#[derive(Clone, Copy)]
pub(super) struct Ledger {
    pub wide: bool,
}

impl Ledger {
    /// A titled group; `action` is drawn after the title. Returns it, to scroll to.
    pub fn group(self, ui: &mut Ui, title: &str, first: First, mut action: impl FnMut(&mut Ui), mut body: impl FnMut(&mut Ui)) -> Handle {
        let (head_y, body_y) = match first { First::Switch => (SWITCH_Y, 0.0), First::Word => (WORD_Y, 0.0), First::Text => (0.0, 0.0), First::Heading => (0.0, S[2]) };
        let (axis, head_y, body_y) = if self.wide { (Node::row(), head_y, body_y) } else { (Node::column(), 0.0, 0.0) };
        let node = axis.w(Size::Grow).gap(if self.wide { S[5] } else { 0.0 }).padding(Edges::ZERO.t(S[7]));
        let group = ui.node(pxui::ui::key_of(0, title), node.role(Role::Group));
        ui.a11y_name(&group, title);
        ui.within(&group, &mut |ui| {
            let head = if self.wide { kit::pinned(HEAD_W, head_y) } else { Node::column().w(Size::Grow) };
            ui.column(head, |ui| { ui.row(Node::row().w(Size::Grow).min_h(if self.wide { *CTL } else { 0.0 }).gap(S[3]).align(Align::Center), |ui| {
                ui.label(title, if self.wide { HEAD.line_height(28.0) } else { *GROUP }.role(Role::Heading));
                if !self.wide { ui.row(Node::row().w(Size::Grow), |_| {}); }
                action(ui);
            }); });
            ui.column(Node::column().w(Size::Grow).margin(Edges::ZERO.t(body_y)), |ui| body(ui));
        });
        group
    }

    /// A state and what it governs: `control` is a switch when `first` says so, else a word.
    pub fn lead(self, ui: &mut Ui, name: &str, note: Note<'_>, indent: bool, first: First, mut control: impl FnMut(&mut Ui)) {
        if !self.wide {
            return self.touch(ui, name, note, indent, control);
        }
        ui.row(Node::row().w(Size::Grow).pad_y(S[2]).gap(S[3]), |ui| {
            let (h, top) = match first { First::Text => (20.3, 0.5), First::Switch => (*CTL, SWITCH_Y), _ => (*CTL, WORD_Y) };
            ui.row(Node::row().w_px(STATE_W).min_h(h), |ui| control(ui));
            subject_words(ui, name, note, Edges::new(if indent { S[5] } else { 0.0 }, top, 0.0, 0.0), name_style(), Size::Grow);
        });
    }

    fn touch(self, ui: &mut Ui, name: &str, note: Note<'_>, indent: bool, mut control: impl FnMut(&mut Ui)) {
        ui.row(Node::row().w(Size::Grow).min_h(*ROW_LIST).gap(S[3]).align(Align::Center), |ui| {
            subject_words(ui, name, note, Edges::new(if indent { S[4] } else { 0.0 }, S[1], 0.0, S[1]), name_style(), Size::Grow);
            control(ui);
        });
    }

    /// A name with its words right after it, in the column of the leads' names.
    pub fn plain(self, ui: &mut Ui, name: &str, mut words: impl FnMut(&mut Ui)) -> Handle {
        ui.row(Node::row().w(Size::Grow).pad_y(S[2]).gap(S[3]).min_h(if self.wide { 0.0 } else { *ROW_LIST }).align(Align::Center), |ui| {
            if self.wide { ui.row(Node::row().w_px(STATE_W), |_| {}); }
            if !name.is_empty() { ui.label(name, if self.wide { name_style() } else { name_style().grow() }); }
            words(ui);
        })
    }

    /// What a lead opens, under its name.
    pub fn inset(self, ui: &mut Ui, mut f: impl FnMut(&mut Ui)) {
        ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(if self.wide { STATE_W + S[3] } else { 0.0 })), |ui| f(ui));
    }

    /// A subject, then its actions; `more` names the ⋯ button.
    pub fn row<K: Into<Key>>(self, ui: &mut Ui, key: K, name: &str, note: Note<'_>, slot: Slot<'_>, more: &str) -> Hit {
        self.subject(ui, key, name, note, slot, more, false)
    }

    /// A row whose name is typeset like the web's `.set-item`.
    pub fn item<K: Into<Key>>(self, ui: &mut Ui, key: K, name: &str, note: Note<'_>, slot: Slot<'_>, more: &str) -> Hit {
        self.subject(ui, key, name, note, slot, more, true)
    }

    fn subject<K: Into<Key>>(self, ui: &mut Ui, key: K, name: &str, note: Note<'_>, slot: Slot<'_>, more: &str, item: bool) -> Hit {
        let style = if item { *BODY } else { name_style() };
        let mut hit = Hit::default();
        let top = match slot {
            _ if !self.wide => if item { 0.0 } else { S[1] },
            Slot::None => 0.0,
            Slot::Empty if item => 0.0,
            _ => if item { 3.85 } else { WORD_Y },
        };
        let node = Node::row().w(Size::Grow).gap(S[3]);
        let node = if self.wide { node.pad_y(S[2]) } else { node.min_h(*ROW_LIST).align(Align::Center) };
        let row = ui.node(key, node.flags(Flags::CLICKABLE));
        ui.within(&row, &mut |ui| {
            let width = if self.wide { Size::Px(NAME_W) } else { Size::Grow };
            let bottom = if self.wide { 0.0 } else { top };
            subject_words(ui, name, note, Edges::new(0.0, top, 0.0, bottom), style, width);
            let mut act = |ui: &mut Ui, text: &str, hover: bool| {
                let lit = !hover || ui.hovered(&row, true) || ["word", "more"].iter().any(|key| ui.box_of_key(*key).is_some_and(|part| ui.focused(&part)));
                let node = FIT.h_px(*CTL).min_w(*CTL).align(Align::Center);
                let press = press(ui, "word", text, node, &Pressable::DEFAULT.look(&WASH), |ui, _| if lit { ui.label(text, SMALL.weight(700)); });
                hit.word = press.clicked;
            };
            match slot {
                Slot::None => return,
                Slot::Empty | Slot::Hover(_) if !self.wide => {}
                Slot::Empty => { ui.row(Node::row().w_px(SLOT_W).h_px(*CTL), |_| {}); }
                Slot::Hover(text) => { ui.row(Node::row().w_px(SLOT_W), |ui| act(ui, text, true)); }
                Slot::Shown(text) if self.wide => { ui.row(Node::row().w_px(SLOT_W), |ui| act(ui, text, false)); }
                Slot::Shown(text) => act(ui, text, false),
            }
            if !more.is_empty() {
                hit.more = more_button(ui, "more", more, true);
            }
        });
        hit
    }

    /// The small grey line under a row.
    pub fn detail(self, ui: &mut Ui, text: fmt::Arguments<'_>) { long(ui, text, META.grow().wrap()); }

    /// A part head inside a group.
    pub fn part(self, ui: &mut Ui, title: &str) { ui.label(title, GROUP.weight(if self.wide { 600 } else { 400 }).role(Role::Heading)); }
}

/// Formats a line of up to 1 KB without an allocation; `Ui::label_fmt` takes 128 bytes.
fn line(text: fmt::Arguments<'_>, f: impl FnOnce(&str)) {
    struct Line { bytes: [u8; 1024], len: usize }
    impl fmt::Write for Line {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            let end = text.floor_char_boundary(text.len().min(self.bytes.len() - self.len));
            self.bytes[self.len..self.len + end].copy_from_slice(&text.as_bytes()[..end]);
            self.len += end;
            Ok(())
        }
    }
    let mut line = Line { bytes: [0; 1024], len: 0 };
    let _ = fmt::Write::write_fmt(&mut line, text);
    f(std::str::from_utf8(&line.bytes[..line.len]).unwrap_or_default());
}

pub(super) fn long(ui: &mut Ui, text: fmt::Arguments<'_>, style: Label) { line(text, |text| { ui.label(text, style); }); }

fn subject_words(ui: &mut Ui, name: &str, note: Note<'_>, padding: Edges, style: Label, width: Size) {
    ui.column(Node::column().w(width).padding(padding), |ui| {
        ui.label(name, style.grow().wrap());
        if let Some(note) = note { long(ui, format_args!("{note}"), META.grow().wrap()); }
    });
}

static MORE: Fit<f32> = Fit(28.0, 32.0);

/// The ⋯ button of a row; returns its box when pressed.
pub(crate) fn more_button(ui: &mut Ui, key: &'static str, name: &str, seen: bool) -> Option<Rect> {
    let press = press(ui, key, name, Node::row().w_px(*MORE).h_px(*MORE), &Pressable::DEFAULT.look(&WASH), |_, _| {});
    let scale = if phone() { 17.0 } else { 14.0 } / 24.0;
    if seen { ui.canvas_over(&press.handle, move |paint, rect| {
        for x in [-7.0, 0.0, 7.0] {
            paint.circle((rect.x + rect.w / 2.0 + x * scale, rect.y + rect.h / 2.0), 2.0 * scale, Some(Fill::new(ink(TEXT))), None);
        }
    }); }
    press.clicked.then(|| ui.rect(&press.handle))
}

/// The ledger's square switch with its word, before a name on wide pages and after it on narrow ones. Without `enabled` it is plain text.
/// Returns whether it was pressed.
pub(super) fn toggle(ui: &mut Ui, ledger: Ledger, key: &'static str, name: &str, on: bool, enabled: bool) -> bool {
    let text = if on { "On" } else { "Off" };
    if !enabled {
        ui.label(text, BODY.color(TEXT2));
        return false;
    }
    let press = ui.pressable(key, FIT.h_px(*CTL).gap(S[3]).align(Align::Center), &Pressable::DEFAULT.look(&WASH), |ui, _| {
        if ledger.wide { square(ui, on); }
        ui.row(Node::row().w_px(24.0).justify(if ledger.wide { Justify::Start } else { Justify::End }), |ui| { ui.label(text, SMALL.weight(700).role(Role::Unknown)); });
        if !ledger.wide { square(ui, on); }
    });
    ui.set_role(&press.handle, Role::Toggle, if on { A11yStates::CHECKABLE.with(A11yStates::CHECKED) } else { A11yStates::CHECKABLE });
    ui.a11y_name(&press.handle, name);
    if press.clicked { ui.request_frame(); }
    press.clicked
}

fn square(ui: &mut Ui, on: bool) {
    let node = ui.node("square", Node::DEFAULT.w_px(28.0).h_px(16.0));
    ui.canvas(&node, move |paint, rect| {
        paint.fill(rect, Fill::new(ink(TEXT)));
        if !on { paint.fill(Rect::new(rect.x + 2.0, rect.y + 2.0, 24.0, 12.0), Fill::new(ink(BG))); }
        let (x, fill) = if on { (15.0, BG) } else { (3.0, TEXT) };
        paint.fill(Rect::new(rect.x + x, rect.y + 3.0, 10.0, 10.0), Fill::new(ink(fill)));
    });
}

/// A failed read inside a group: what, why, its trace and Retry.
pub(super) fn load_error(ui: &mut Ui, what: &str, error: &app_core::client::Error) -> bool {
    let mut retry = false;
    ui.row(Node::row().w(Size::Grow).gap(S[4]).align(Align::Center).wrap(), |ui| {
        ui.label_fmt(format_args!("Couldn't load {what}: {}", reason(error)), *BODY);
        if let Some(trace) = &error.trace { ui.label(trace, *META); }
        retry = word(ui, "retry", "Retry").clicked;
    });
    retry
}

/// The sentence for a failed request.
pub(super) fn reason(error: &app_core::client::Error) -> &'static str {
    use app_core::client::ErrorKind::*;
    match error.kind {
        Unreachable => "The gateway can't be reached.",
        NeedsUpdate => "The gateway needs an update.",
        Status(403) => "Only the gateway owner can do this.",
        InvalidResponse | Status(400) => "The gateway refused these values.",
        Status(409) => "It already exists.",
        _ => "The request failed.",
    }
}

/// A sheet's title and the grey sentence 4 px under it.
pub(super) fn sheet_head(ui: &mut Ui, title: &str, sentence: &str) {
    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
        ui.label(title, TITLE.grow().wrap().role(Role::Heading));
        if !sentence.is_empty() { ui.label(sentence, META.grow().wrap()); }
    });
}

/// A sheet's refusal, with its trace. `what` failed.
pub(super) fn refusal(ui: &mut Ui, what: &str, error: &app_core::client::Error) {
    long(ui, format_args!("{what} {} {}", reason(error), error.trace.as_deref().unwrap_or("")), META.color(DANGER).grow().wrap());
}

/// A sheet's footer: Cancel, the primary action, grey while its request runs, and Retry after a refusal, before it or `retry_last`. Returns whether to close and whether to send.
pub(super) fn sheet_foot(ui: &mut Ui, open: &super::Open, cancel: &str, primary: &str, ready: bool, retry_last: bool) -> (bool, bool) {
    let mut pressed = (false, false);
    // The footer reaches into the sheet's padding: 16 px over and under its buttons.
    let (node, w) = if phone() { (Node::column(), ui.content_rect().w - 2.0 * *MARGIN) } else { (Node::row().justify(Justify::End), 80.0) };
    let foot = ui.node("foot", node.w(Size::Grow).gap(S[2]).padding(Edges::ZERO.t(S[5] + S[1])).margin(Edges::ZERO.b(S[5] - *MARGIN)));
    ui.within(&foot, &mut |ui| {
        pressed.0 = button_sized(ui, "cancel", cancel, Level::Edge, if phone() { w } else { 0.0 }, false).clicked;
        for retry in [!retry_last, retry_last] {
            if retry && open.error.is_some() { pressed.1 |= button_sized(ui, "retry", "Retry", Level::Ghost, w, !ready).clicked; }
            if !retry && !primary.is_empty() { pressed.1 |= pending(ui, open.busy, *CTL, |ui| button_sized(ui, "primary", primary, Level::Primary, w, !ready).clicked); }
        }
    });
    pressed
}

/// A grey sentence.
pub(super) fn note(ui: &mut Ui, text: fmt::Arguments<'_>) { long(ui, text, META.grow().wrap()); }

/// Draws `f`, a button `h` high, paler while its request runs, and then ignores its press.
pub(super) fn pending(ui: &mut Ui, busy: bool, h: f32, mut f: impl FnMut(&mut Ui) -> bool) -> bool {
    let mut pressed = false;
    ui.row(FIT.h_px(h), |ui| {
        // Rebuilt every frame: only its opacity is the view's.
        let view = ui.view_of("pending", &ui.now().to_bits(), |ui| pressed = f(ui));
        fade(ui, &view, busy);
    });
    pressed && !busy
}

/// The web's look of what waits for an answer.
pub(super) fn fade(ui: &mut Ui, view: &Handle, busy: bool) { ui.set_view(view, &pxui::ui::ViewTransform::DEFAULT.opacity(if busy { 0.6 } else { 1.0 })); }

/// The height of a small button: `size="sm"`.
pub(super) static SMALL_CTL: kit::Fit<f32> = kit::Fit(24.0, 44.0);

/// A button `SMALL_CTL` high.
pub(super) fn small<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, level: Level, disabled: bool) -> Response { small_with(ui, key, text, level, disabled, |_| {}) }

/// The same with a mark before its word.
pub(super) fn small_with<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, level: Level, disabled: bool, mut mark: impl FnMut(&mut Ui)) -> Response {
    let (looks, color, pad): (&States, _, _) = match level {
        Level::Primary => (&SMALL_INK, BG, S[3]),
        Level::Edge => (&SMALL_EDGE, TEXT, S[3] + 2.0),
        _ => (&WASH, TEXT, S[3]),
    };
    press(ui, key, text, FIT.h_px(*SMALL_CTL).pad_x(pad).gap(S[2]).align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(looks).disabled(disabled), |ui, _| {
        mark(ui);
        ui.label(text, META.weight(600).color(color));
    })
}

/// A labelled field of a sheet, 4 px under its grey label. Whether Enter was pressed in it.
pub(super) fn form_field(ui: &mut Ui, key: &'static str, value: &mut String, options: &Field<'_>) -> bool {
    let mut enter = false;
    labelled(ui, options.name, |ui| {
        let input = kit::field(ui, key, value, options);
        if let Some(text) = input.changed { *value = text; }
        enter = input.focused && ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE);
    });
    enter
}

pub(super) fn labelled(ui: &mut Ui, name: &str, mut control: impl FnMut(&mut Ui)) {
    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
        ui.label(name, *META);
        control(ui);
    });
}

/// A rejection under the field or form it belongs to.
pub(super) fn problem(ui: &mut Ui, text: &str) { ui.label(text, META.color(DANGER).grow().wrap()); }

/// An edged small button that opens a menu: its word, then a chevron.
pub(crate) fn popup_small(ui: &mut Ui, key: &'static str, text: &str, disabled: bool) -> Response { popup_word(ui, key, text, &SMALL_EDGE, S[3] + 2.0, TEXT, disabled) }

/// The same without the edge.
pub(crate) fn popup_ghost(ui: &mut Ui, key: &'static str, text: &str, color: ColorToken) -> Response { popup_word(ui, key, text, &WASH, S[3], color, false) }

fn popup_word(ui: &mut Ui, key: &'static str, text: &str, looks: &States, pad: f32, color: ColorToken, disabled: bool) -> Response {
    press(ui, key, text, FIT.h_px(*SMALL_CTL).pad_x(pad).gap(S[2]).align(Align::Center), &Pressable::DEFAULT.look(looks).disabled(disabled), |ui, _| {
        ui.label(text, META.weight(600).color(color));
        strokes(ui, "chevron", 12.0, color, &[&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]]);
    })
}

/// An underlined value that opens its choices. Returns its box when pressed.
pub(super) fn value(ui: &mut Ui, key: &'static str, name: &str, text: &str) -> Option<Rect> {
    let press = kit::value(ui, key, text, SMALL.weight(700), *CTL);
    ui.set_role(&press.handle, Role::ComboBox, A11yStates::NONE);
    line(format_args!("{name}: {text}"), |name| { ui.a11y_name(&press.handle, name); });
    press.clicked.then(|| ui.rect(&press.handle))
}

/// A value that opens its choices: filled, its text and a chevron. Returns its box when pressed.
pub(super) fn popup<K: Into<Key>>(ui: &mut Ui, key: K, name: &str, value: &str, width: Size, color: ColorToken) -> Option<Rect> {
    let press = ui.pressable(key, Node::row().w(width).h_px(*CTL).padding(Edges::new(S[3], 0.0, S[2], 0.0)).gap(S[2]).align(Align::Center), &Pressable::DEFAULT.look(&FILLED), |ui, _| {
        ui.label(value, if matches!(width, Size::Fit) { BODY.color(color) } else { BODY.color(color).grow().ellipsis() });
        let mark = ui.node("chevron", Node::DEFAULT.w_px(12.0).h_px(12.0));
        ui.canvas(&mark, |paint, rect| {
            let (x, y) = (rect.x + 6.0, rect.y + 7.5);
            let line = pxui::Stroke::new(ink(TEXT2));
            paint.line((x - 3.0, y - 3.0), (x, y), line);
            paint.line((x, y), (x + 3.0, y - 3.0), line);
        });
    });
    ui.set_role(&press.handle, Role::ComboBox, A11yStates::NONE);
    line(format_args!("{name}: {value}"), |name| { ui.a11y_name(&press.handle, name); });
    press.clicked.then(|| ui.rect(&press.handle))
}

/// A multi-line field, `rows` lines high.
pub(super) fn area(ui: &mut Ui, key: &'static str, value: &mut String, name: &str, placeholder: &str, rows: f32, grab: bool) {
    let node = Node::column().w(Size::Grow).h_px(rows * 20.3 + 2.0 * S[1] + 1.0).pad_x(S[2] + 1.0).pad_y(S[1] + 1.0).look(Look::NONE.fill(ink(SURFACE)).text(ink(TEXT)).caret(ink(TEXT)).selection(ink(SIGNAL)));
    let options = pxui::ProseArea { body: *BODY, name, placeholder, placeholder_ink: ink(TEXT2), focus: grab.then_some(true), ..pxui::ProseArea::DEFAULT };
    let area = ui.text_area_prose(key, value, node, &options).expect("a text area is laid out");
    let (edited, response) = (area.changed.map(str::to_owned), area.response);
    if response.focused { ui.canvas_over(&response.handle, |paint, rect| paint.stroke(Rect::new(rect.x - 2.0, rect.y - 2.0, rect.w + 4.0, rect.h + 4.0), pxui::Stroke::new(ink(PRESS)).width(2.0))); }
    if let Some(text) = edited { *value = text; }
}

/// The head of a headed list of form rows.
pub(super) fn form_title(ui: &mut Ui, title: &str) {
    ui.column(Node::column().h_px(*CTL).justify(Justify::End), |ui| { ui.label(title, TITLE.role(Role::Heading)); });
}

/// Name and description, then the control: at the row's end in a sheet, after the 300 px name column in a wide ledger.
pub(super) fn form_row(ui: &mut Ui, ledger: Option<Ledger>, name: &str, note: Note<'_>, control: impl FnMut(&mut Ui)) {
    form_line(ui, ledger.unwrap_or(Ledger { wide: false }), |ui| subject_words(ui, name, note, Edges::ZERO, *BODY, Size::Grow), control);
}

/// `form_row` with its words drawn by the caller.
pub(super) fn form_line(ui: &mut Ui, ledger: Ledger, mut words: impl FnMut(&mut Ui), mut control: impl FnMut(&mut Ui)) {
    ui.row(Node::row().w(Size::Grow).min_h(*ROW_LIST).pad_y(S[2]).gap(S[4]).align(Align::Center), |ui| {
        ui.column(Node::column().w(Size::Grow).max_w(if ledger.wide { NAME_W } else { f32::INFINITY }), |ui| words(ui));
        ui.row(FIT.gap(S[2]).align(Align::Center), |ui| control(ui));
    });
}

/// The browser's `<summary>`: a triangle, then its word.
pub(crate) fn disclosure(ui: &mut Ui, key: &'static str, text: &str, open: bool) -> bool {
    let press = ui.pressable(key, FIT.h_px(17.4).gap(S[2]).align(Align::Center), &Pressable::DEFAULT, |ui, _| {
        let mark = ui.node("mark", Node::DEFAULT.w_px(7.0).h_px(8.0));
        ui.canvas(&mark, move |paint, at| {
            let end = if open { (at.x, at.y + 1.0, at.x + 3.5, at.y + 7.0, at.x + 7.0, at.y + 1.0) } else { (at.x, at.y, at.x, at.y + 8.0, at.x + 6.5, at.y + 4.0) };
            paint.triangle((end.0, end.1), (end.2, end.3), (end.4, end.5), Fill::new(ink(TEXT2)));
        });
        ui.label(text, *META);
    });
    ui.set_role(&press.handle, Role::Button, if open { A11yStates::EXPANDED } else { A11yStates::NONE });
    ui.a11y_name(&press.handle, text);
    press.clicked
}

fn strokes(ui: &mut Ui, key: &'static str, size: f32, color: ColorToken, runs: &'static [&'static [(f32, f32)]]) {
    let node = ui.node(key, Node::DEFAULT.w_px(size).h_px(size));
    ui.canvas(&node, move |paint, rect| for run in runs {
        for pair in run.windows(2) {
            let [a, b] = [pair[0], pair[1]].map(|(x, y)| (rect.x + x * size / 24.0, rect.y + y * size / 24.0));
            paint.line(a, b, pxui::Stroke::new(ink(color)).width(size / 12.0));
        }
    });
}

const CROSS: &[&[(f32, f32)]] = &[&[(18.0, 6.0), (6.0, 18.0)], &[(6.0, 6.0), (18.0, 18.0)]];

/// The plus of "Add variable".
pub(super) fn plus(ui: &mut Ui) { strokes(ui, "plus", 14.0, TEXT, &[&[(4.0, 12.0), (20.0, 12.0)], &[(12.0, 4.0), (12.0, 20.0)]]); }

/// A square button with a cross.
pub(super) fn cross(ui: &mut Ui, key: &'static str, name: &str) -> bool {
    press(ui, key, name, Node::row().w_px(*CTL).h_px(*CTL).align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(&WASH), |ui, _| strokes(ui, "cross", 16.0, TEXT, CROSS)).clicked
}

const TICK: &[&[(f32, f32)]] = &[&[(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)]];

/// A quiet sentence after a tick.
pub(super) fn done(ui: &mut Ui, text: fmt::Arguments<'_>) {
    ui.row(FIT.gap(S[1]).align(Align::Center), |ui| {
        strokes(ui, "mark", 16.0, TEXT2, TICK);
        long(ui, text, *META);
    });
}

/// Passed or failed.
pub(super) fn mark(ui: &mut Ui, ok: bool) { if ok { strokes(ui, "mark", 14.0, TEXT, TICK) } else { strokes(ui, "mark", 14.0, DANGER, CROSS) } }

/// The kit's menu under `anchor`; `gap` is the height of a separator, an item with empty text.
pub(super) fn menu(ui: &mut Ui, key: &'static str, anchor: Rect, end: bool, name: &str, items: &[pxui::MenuItem<'_>], gap: f32) -> pxui::Chosen {
    if gap == S[1] { return menu_under(ui, key, anchor, end, name, items); }
    let opening = ui.box_of_key(key).is_none();
    let w = menu_width(ui, items);
    let context = pxui::MenuContext { group_gap: gap, margin: 5.0, clearance: 5.0, input_from: if opening { usize::MAX } else { 0 }, ..pxui::MenuContext::DEFAULT };
    let x = if end { anchor.x + anchor.w - w } else { anchor.x };
    ui.menu(key, pxui::Point::new(x, anchor.y + anchor.h + 4.0), items, &pxui::Menu::DEFAULT.name(name).w_px(w).row_h(*CTL).padding(2.0).context(context))
}
