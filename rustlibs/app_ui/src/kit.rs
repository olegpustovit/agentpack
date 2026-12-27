//! Galley, the shared kit: type roles, buttons, words, fields, rows, menus and dialogs with the web's exact metrics
//! (web `ui/src/index.css`, `ui/src/components`). Screens compose these; they never style a pxui widget themselves.
use pxui::bodies::{BodyConfig, MenuRowConfig, PickerConfig, PickerFieldConfig, SearchFieldConfig, TextFieldConfig};
use pxui::geom::{Edges, Rect, Rgba};
use pxui::theme::{ColorToken, Font, Look, State, States};
use pxui::ui::{Align, Justify, Node, Size};
use pxui::{
    Capitalize, Chosen, Fill, Flags, Handle, Key, Keyframes, Label, Menu, MenuContext, MenuPlacement, MenuItem, Overlay, OverlayResponse, Part, Point, Presentation,
    Pressable, Repeat, Response, SearchField, TextField, Ui,
};

use crate::motion::{self, Move};
pub use crate::theme::*;

/// The web's spacing steps `--s1`..`--s9`.
pub const S: [f32; 9] = [2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 20.0, 24.0, 32.0];
/// `--list-w`: the left column.
pub const LIST_W: f32 = 288.0;

thread_local!(static PHONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Sets the size of this frame's kit from the window: the web's phone rules hold up to 760 px. The shell and the gateway screens
/// call it first in every frame.
pub fn fit(ui: &Ui) { PHONE.set(ui.content_rect().w <= 760.0); }

/// Whether this frame uses the phone layout. Hash it into a `view_of` that shows kit sizes.
pub fn phone() -> bool { PHONE.get() }

/// A value the phone changes. `*BODY` and `*CTL` are this frame's; builders apply directly (`BODY.weight(600)`).
#[derive(Clone, Copy, Debug)]
pub struct Fit<T>(pub T, pub T);

impl<T> std::ops::Deref for Fit<T> {
    type Target = T;
    fn deref(&self) -> &T { if phone() { &self.1 } else { &self.0 } }
}

/// `--row-list`: a two-line list row.
pub static ROW_LIST: Fit<f32> = Fit(44.0, 64.0);
/// `--row-h`: a one-line row.
pub static ROW: Fit<f32> = Fit(32.0, 44.0);
/// `--ctl`: a control.
pub static CTL: Fit<f32> = Fit(28.0, 44.0);
/// `--margin`: the inset of banners, menus' owners and source rows.
pub static MARGIN: Fit<f32> = Fit(24.0, 20.0);
/// The inset of the list column: `--s5`, on a phone `--margin`.
pub static LIST_PAD: Fit<f32> = Fit(12.0, 20.0);
/// `--origin`: the inset of a page's column.
pub static ORIGIN: Fit<f32> = Fit(48.0, 20.0);
/// `--measure`: a page's column, all of a phone.
pub static MEASURE: Fit<f32> = Fit(760.0, 760.0);

/// A row as wide as what it holds. A plain `Node::row()` takes all the width there is.
pub const FIT: Node = Node::row().w(Size::Fit);

/// A type role: size, weight and CSS line height, ink, as wide as its text. The font has no "tnum": its figures are already one width,
/// and asking for them allocates once per shaped word.
const fn style(size: f32, weight: u16, line: f32) -> Label {
    Label::BODY.size(size).weight(weight).line_height(line).color(TEXT).w(Size::Fit).pad(0.0)
}
/// `.page-title`: one per screen.
pub static HERO: Fit<Label> = Fit(style(24.0, 700, 32.0).tracking(-0.03), style(28.0, 700, 32.0).tracking(-0.03));
/// `.section-title`.
pub static HEAD: Fit<Label> = Fit(style(16.0, 650, 24.0).tracking(-0.01), style(20.0, 650, 24.0).tracking(-0.01));
/// `h2` and dialog titles.
pub static TITLE: Fit<Label> = Fit(style(16.0, 650, 20.0).tracking(-0.015), style(20.0, 650, 25.0).tracking(-0.015));
/// `--t-body`.
pub static BODY: Fit<Label> = Fit(style(14.0, 400, 20.3), style(17.0, 400, 25.5));
/// `--t-chat`.
pub static CHAT: Fit<Label> = Fit(style(15.0, 400, 21.75), style(17.0, 400, 25.5));
/// `--t-small`.
pub static SMALL: Fit<Label> = Fit(style(13.0, 400, 18.85), style(14.0, 400, 21.0));
/// `--t-meta` in quiet ink.
pub static META: Fit<Label> = Fit(style(12.0, 400, 17.4).color(TEXT2), style(14.0, 400, 21.0).color(TEXT2));
/// A small grey heading over a group of rows.
pub static GROUP: Fit<Label> = Fit(style(12.0, 600, 20.0).color(TEXT2), style(14.0, 600, 20.0).color(TEXT2));

/// The colour `token` for looks and painting.
pub const fn ink(token: ColorToken) -> Rgba { Rgba::token(token) }

const PLAIN: Look = Look::NONE;
const PRESSED: Look = PLAIN.fill(ink(PRESS));
/// Bare until hovered, then the press wash: words, rows, headings.
pub const WASH: States = States::of(PLAIN).hover(PRESSED).pressed(PRESSED);

/// The level of a button (web `components/ui/button.tsx`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Ink fill, one per view.
    Primary,
    /// A 2 px edge.
    Edge,
    /// A word at button size.
    Ghost,
    /// A 2 px red edge.
    Destructive,
    /// Red fill: the confirm button of an irreversible action.
    Danger,
}

const PRIMARY: States = States::of(PLAIN.fill(ink(TEXT))).hover(PLAIN.fill(ink(TEXT)).opacity(0.85)).disabled(PLAIN.fill(ink(TEXT)).opacity(0.4));
pub const EDGE: States = States::of(PLAIN.border(ink(TEXT), 2.0)).hover(PRESSED.border(ink(TEXT), 2.0)).pressed(PRESSED.border(ink(TEXT), 2.0)).disabled(PLAIN.border(ink(TEXT), 2.0).opacity(0.4));
const RED_EDGE: States = States::of(PLAIN.border(ink(DANGER), 2.0)).hover(PRESSED.border(ink(DANGER), 2.0)).pressed(PRESSED.border(ink(DANGER), 2.0)).disabled(PLAIN.border(ink(DANGER), 2.0).opacity(0.4));
const RED: States = States::of(PLAIN.fill(ink(DANGER))).disabled(PLAIN.fill(ink(DANGER)).opacity(0.4));

/// A pressable announced as the button `name`. pxui gives a plain `pressable` no role.
pub fn press<K: Into<Key>>(ui: &mut Ui, key: K, name: &str, node: Node, options: &Pressable<'_>, f: impl FnMut(&mut Ui, State)) -> Response {
    let press = ui.pressable(key, node.role(pxui::Role::Button), options, f);
    ui.a11y_name(&press.handle, name);
    // What a press changes may have been drawn already.
    if press.clicked { ui.request_frame(); }
    press
}

/// A button of `level`: 28 px high, 16 px padding, 14/600. `min_w` is a dialog footer's 80, else 0.
pub fn button_sized<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, level: Level, min_w: f32, disabled: bool) -> Response {
    draw_button(ui, key.into(), text, level, FIT.h_px(*CTL).min_w(min_w).pad_x(16.0), *BODY, disabled)
}

/// The web's `size="sm"` button: 24 px high, 8 px padding, 12/600.
pub fn button_small<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, level: Level, disabled: bool) -> Response {
    draw_button(ui, key.into(), text, level, FIT.h_px(if phone() { *CTL } else { 24.0 }).pad_x(8.0), *META, disabled)
}

fn draw_button(ui: &mut Ui, key: Key, text: &str, level: Level, mut node: Node, label: Label, disabled: bool) -> Response {
    let (looks, color, edge) = match level {
        Level::Primary => (&PRIMARY, BG, 0.0),
        Level::Edge => (&EDGE, TEXT, 2.0),
        Level::Ghost => (&WASH, TEXT, 0.0),
        Level::Destructive => (&RED_EDGE, DANGER, 2.0),
        Level::Danger => (&RED, BG, 2.0),
    };
    (node.padding.l, node.padding.r) = (node.padding.l + edge, node.padding.r + edge);
    press(ui, key, text, node.align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(looks).disabled(disabled), |ui, _| {
        ui.label(text, label.weight(600).color(color));
    })
}

pub fn button<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, level: Level) -> Response { button_sized(ui, key, text, level, 0.0, false) }

/// The one filled button of a page (web galley `primary`): 12 px padding, 14/650.
pub fn primary<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, disabled: bool) -> Response {
    press(ui, key, text, FIT.h_px(*CTL).pad_x(S[4]).align(Align::Center), &Pressable::DEFAULT.look(&PRIMARY).disabled(disabled), |ui, _| { ui.label(text, BODY.weight(650).color(BG)); })
}

/// Text that is pressed: `label` at rest, `hover` ink under the pointer, on the press wash when `wash`. The word's box is its text
/// wide and `h` high.
pub fn text_button<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, label: Label, hover: ColorToken, h: f32, wash: bool) -> Response {
    let looks = if wash { &WASH } else { const { &States::of(PLAIN) } };
    let press = press(ui, key, text, FIT.h_px(h).align(Align::Center), &Pressable::DEFAULT.look(looks), |ui, state| {
        ui.label(text, if state.hovered { label.color(hover) } else { label });
    });
    press
}

/// A bold ink word that acts (13/700).
pub fn word<K: Into<Key>>(ui: &mut Ui, key: K, text: &str) -> Response { text_button(ui, key, text, SMALL.weight(700), TEXT, *CTL, true) }

/// A grey word that acts (13/500), ink on hover.
pub fn quiet<K: Into<Key>>(ui: &mut Ui, key: K, text: &str) -> Response { text_button(ui, key, text, SMALL.weight(500).color(TEXT2), TEXT, *CTL, true) }

/// A changeable value: underlined `label` text, the underline 2 px thick and 4 px under the baseline.
pub fn value<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, label: Label, h: f32) -> Response {
    let press = press(ui, key, text, FIT.h_px(h).align(Align::Center), &Pressable::DEFAULT.look(&WASH), |ui, _| {
        let text = ui.label(text, label);
        underline(ui, &text, label);
    });
    press
}

/// A link among sentences: `label` text with a 1 px underline, its line high.
pub fn link<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, label: Label) -> Response {
    let press = press(ui, key, text, FIT, &Pressable::DEFAULT, |ui, _| {
        let text = ui.label(text, label);
        rule_under(ui, &text, label, 1.0);
    });
    press
}

/// Draws the web's `underline decoration-2 underline-offset-4` under a one-line label.
pub fn underline(ui: &mut Ui, text: &Handle, label: Label) { rule_under(ui, text, label, 2.0); }

fn rule_under(ui: &mut Ui, text: &Handle, label: Label, h: f32) {
    let baseline = ui.text_service().measure("x", label, None).map_or(0.0, |metrics| metrics.baseline);
    let color = label.fields().color.unwrap_or(TEXT);
    ui.canvas_over(text, move |paint, rect| {
        paint.fill(Rect::new(rect.x, (rect.y + baseline).round() + 4.0, rect.w, h), Fill::new(ink(color)));
    });
}

/// `text` cut after a whole word to fit `lines` lines of `w`, as the web's `line-clamp` cuts; a single long word is left to the label.
pub fn whole_words<'a>(ui: &mut Ui, text: &'a str, label: Label, w: f32, lines: u32) -> std::borrow::Cow<'a, str> {
    let mut service = ui.text_service();
    let mut fits = |text: &str| {
        if lines == 1 { return service.width(text, label, None).map_or(true, |width| width <= w); }
        service.measure(text, label.wrap(), Some(w)).map_or(true, |metrics| metrics.lines <= lines)
    };
    if fits(text) { return text.into(); }
    let cuts: Vec<usize> = text.match_indices(' ').map(|(at, _)| at).collect();
    let cut = cuts.partition_point(|&at| fits(&format!("{}…", &text[..at])));
    if cut == 0 { text.into() } else { format!("{}…", &text[..cuts[cut - 1]]).into() }
}

/// Words of which one is current (bold ink, the rest quiet), 16 px apart; returns the word pressed.
pub fn words<K: Into<Key>>(ui: &mut Ui, key: K, name: &str, items: &[&str], current: Option<usize>, label: Label) -> Option<usize> { words_in(ui, key, name, items, current, label, FIT) }

/// `words` in a row of the caller's: one with a width wraps them.
pub fn words_in<K: Into<Key>>(ui: &mut Ui, key: K, name: &str, items: &[&str], current: Option<usize>, label: Label, row: Node) -> Option<usize> {
    let mut chosen = None;
    // A wrapped row's lines touch: each word brings the gap under it, and the last line's is taken back.
    let under = if row.w.is_grow() { S[5] } else { 0.0 };
    ui.id(key, |ui| {
        let row = ui.row(row.gap(S[5]).margin(Edges::ZERO.b(-under)).align(Align::Center).role(pxui::Role::TabList), |ui| {
            for (index, text) in items.iter().enumerate() {
                let on = current == Some(index);
                let style = if on { label.weight(700).color(TEXT) } else { label.color(TEXT2) };
                let node = FIT.h_px(*CTL).min_w(*CTL).margin(Edges::ZERO.b(under)).align(Align::Center).justify(Justify::Center);
                let press = press(ui, index as i64, text, node, &Pressable::DEFAULT.selected(on), |ui, state| {
                    let style = if state.hovered { style.color(TEXT) } else { style };
                    if on && name == "System" { chosen_word(ui, text, style); } else { ui.label(text, style); }
                });
                if press.clicked { chosen = Some(index); }
            }
        });
        ui.a11y_name(&row, name);
    });
    chosen
}

/// The chosen word is set again.
pub fn chosen_word(ui: &mut Ui, text: &str, style: Label) { motion::arrive(ui, "chosen", Move::Fill, 0.0, |ui| { ui.label(text, style); }); }

/// A page's title, typeset as the page arrives; with `grow` it takes the room of its row.
pub fn headline(ui: &mut Ui, text: &str, grow: bool) {
    let row = if grow { Node::row().w(Size::Grow) } else { FIT };
    ui.row(row, |ui| { motion::part(ui, "headline", 0, Move::Set, |ui| { ui.label(text, if grow { HERO.grow() } else { *HERO }.role(pxui::Role::Heading)); }); });
}

/// A switch is a word, On or Off, 28 px square at least, its text at the end.
pub fn switch<K: Into<Key>>(ui: &mut Ui, key: K, name: &str, on: bool) -> Response {
    let node = FIT.h_px(*CTL).min_w(*CTL).align(Align::Center).justify(Justify::End);
    let press = press(ui, key, name, node, &Pressable::DEFAULT, |ui, _| {
        if on { ui.label("On", BODY.weight(700)); } else { ui.label("Off", BODY.color(TEXT2)); }
    });
    ui.set_role(&press.handle, pxui::Role::Toggle, if on { pxui::A11yStates::CHECKABLE.with(pxui::A11yStates::CHECKED) } else { pxui::A11yStates::CHECKABLE });
    press
}

/// Announces a button that opens or closes what it heads.
pub fn expandable(ui: &mut Ui, button: &Handle, open: bool) {
    let states = pxui::A11yStates::EXPANDABLE;
    ui.set_role(button, pxui::Role::Button, if open { states.with(pxui::A11yStates::EXPANDED) } else { states });
}

/// How `field` draws and behaves; the default is a filled 28 px field.
#[derive(Clone, Copy, Debug, Default)]
pub struct Field<'a> {
    pub name: &'a str,
    pub placeholder: &'a str,
    /// Bare with a 2 px ink rule under it, in place of the fill.
    pub underlined: bool,
    /// A focused underlined field can keep Tab for a choice it can complete.
    pub keep_tab: bool,
    pub secure: bool,
    pub email: bool,
    /// Typed exactly: no capitals or corrections. An email is.
    pub literal: bool,
    /// Its text was refused: a red edge.
    pub invalid: bool,
    /// A setting's value beside its name: quiet ink.
    pub quiet: bool,
    /// The width of a quiet field whose text ends at its right edge: a number.
    pub number: Option<f32>,
    /// Takes the keyboard this frame.
    pub grab: bool,
    /// With `grab`: selects the text, which typing then replaces.
    pub select: bool,
    /// A page's search row: its text starts 8 px in.
    pub near: bool,
    /// Its height in place of a control's: an edit in a line of text.
    pub h: Option<f32>,
}

/// What `field` reports: the new text, when it changed, and whether it holds the keyboard.
pub struct FieldResponse {
    pub changed: Option<String>,
    pub focused: bool,
    pub handle: Handle,
}

/// `field` under its small grey name, with what was refused below it.
pub fn labelled_field<K: Into<Key>>(ui: &mut Ui, key: K, value: &str, field: &Field<'_>, error: Option<&str>) -> FieldResponse {
    let (key, mut out) = (key.into(), None);
    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
        ui.label(field.name, META.role(pxui::Role::Unknown));
        out = Some(self::field(ui, key, value, &Field { invalid: error.is_some(), ..*field }));
        if let Some(error) = error { ui.label(error, META.color(DANGER).grow().wrap()); }
    });
    out.expect("a column runs its content")
}

/// A one-line text field as wide as its parent. Enter is the caller's (`ui.key_pressed` while `focused`).
pub fn field<K: Into<Key>>(ui: &mut Ui, key: K, value: &str, field: &Field<'_>) -> FieldResponse {
    // The editor only starts text at the left, so a number's starts where it ends at the right: the points go in the variant.
    let lead = field.number.map_or(0, |w| (w - 2.0 * S[4] - 4.0 - ui.text_service().width(value, *BODY, None).unwrap_or(0.0)).max(0.0) as u16);
    let mut options = TextField::DEFAULT.name(field.name).secure(field.secure).email_keyboard(field.email).variant(if field.underlined { if field.keep_tab { RULED_TAB } else { 1 } } else if field.near { NEAR } else if field.invalid { 2 } else if field.quiet { QUIET + lead } else { 0 });
    if field.email || field.literal { options = options.autocorrect(false).capitalization(Capitalize::None); }
    if field.grab { options = options.grab(field.select); }
    let mut out = None;
    let key = key.into();
    let handle = ui.stack(Node::stack().w(Size::Grow).h_px(field.h.unwrap_or(*CTL)), |ui| {
        let mut result = {
            let text = ui.text_field(key, value, &options);
            FieldResponse { changed: text.changed.map(str::to_owned), focused: text.response.focused, handle: text.response.handle }
        };
        if value.is_empty() && !result.changed.as_ref().is_some_and(|text| !text.is_empty()) && !field.placeholder.is_empty() {
            let pad = if field.underlined { 0.0 } else if field.near { S[3] } else { S[4] + 2.0 };
            ui.row(Node::row().w(Size::Grow).h(Size::Grow).padding(Edges::xy(pad, 0.0).b(if field.underlined { 2.0 } else { 0.0 })).align(Align::Center), |ui| {
                ui.label(field.placeholder, BODY.color(TEXT2).grow().ellipsis().role(pxui::Role::Unknown));
            });
        }
        result.focused |= ui.focused(&result.handle);
        out = Some(result);
    });
    let _ = handle;
    out.expect("a stack runs its content")
}

static FIELD_TEXT: Fit<Look> = {
    const LOOK: Look = PLAIN.text(ink(TEXT)).selection(ink(SIGNAL)).caret(ink(TEXT));
    Fit(LOOK.font(Font::BODY), LOOK.font(Font::BODY.size(17.0)))
};
const FILLED: States = States::of(PLAIN.fill(ink(SURFACE))).focus(PLAIN.fill(ink(SURFACE)).border(ink(TEXT), 2.0));
const REFUSED: States = States::of(PLAIN.fill(ink(SURFACE)).border(ink(DANGER), 2.0)).focus(PLAIN.fill(ink(SURFACE)).border(ink(TEXT), 2.0));
const RULED: States = States::of(PLAIN.border(ink(TEXT), 2.0).sides(pxui::draw::flags::rect::BOTTOM));

// The editor paints its text 2 px in from its own edge and centres it by its size alone; CSS centres the line, which is 4 px less to
// centre in at body and title size.
const EDIT_LIFT: f32 = 4.0;

// The variant of a quiet field, plus how far in its text starts.
const QUIET: u16 = 4;
const NEAR: u16 = 3;
const RULED_TAB: u16 = u16::MAX;

fn editor(ui: &mut Ui, row: &Handle, variant: u16, state: State, lift: f32) -> Handle {
    let keep_tab = variant == RULED_TAB;
    let variant = if keep_tab { 1 } else { variant };
    let ruled = variant == 1;
    let pad = if ruled { 0.0 } else if variant == NEAR { S[3] - 2.0 } else { S[4] };
    ui.set_node_layout(row, &Node::row().w(Size::Grow).h(Size::Grow).padding(Edges::xy(pad, 0.0)));
    ui.style(row, match variant { 1 => &RULED, 2 => &REFUSED, _ => &FILLED }, State::default().focused(state.focused));
    let margin = if ruled { Edges::ZERO.l(-2.0).b(lift + 2.0) } else { Edges::ZERO.l(f32::from(variant.saturating_sub(QUIET))).b(lift) };
    let look = if variant >= QUIET { FIELD_TEXT.text(ink(TEXT2)) } else { *FIELD_TEXT };
    ui.part(Part::EDITOR, Node::DEFAULT.flags(if keep_tab { Flags::KEEP_TAB } else { Flags::NONE }).w(Size::Grow).h(Size::Grow).margin(margin).inset(Edges::ZERO.l(2.0)).look(look))
}

fn text_field_body(ui: &mut Ui, config: &TextFieldConfig) {
    let state = State::from(config.state);
    let part = editor(ui, &config.row, config.variant, state, EDIT_LIFT);
    if !state.focused { ui.text(&part, config.text_of(&config.value)); }
}

fn search_field_body(ui: &mut Ui, config: &SearchFieldConfig) {
    ui.set_node_layout(&config.line, &Node::row().w(Size::Grow).h_px(*CTL));
    let part = editor(ui, &config.well, config.variant, State::from(config.state), EDIT_LIFT + 4.0);
    if !ui.slot(config.editor) { ui.style(&part, &States::of(FIELD_TEXT.text(ink(TEXT2))), State::default()); }
}

// Commit hints still identify the version on a phone, where keyboard shortcuts are hidden.
fn show_hint(hint: &str) -> bool {
    !hint.is_empty() && (!phone() || hint.len() == 7 && hint.bytes().all(|b| b.is_ascii_hexdigit()))
}

// A menu's row: 12 px in, the shortcut in quiet 12 px at the end, inked while highlighted.
fn menu_row_body(ui: &mut Ui, config: &MenuRowConfig) {
    let state = State::from(config.state);
    let danger = config.danger != 0;
    let lit = state.hovered && !state.disabled;
    let fill = if danger { DANGER } else { TEXT };
    ui.set_node_layout(&config.row, &Node::row().w(Size::Grow).h_px(config.row_h).pad_x(S[4]).align(Align::Center).gap(S[3]));
    let look = if state.disabled { PLAIN.opacity(0.4) } else if lit { PLAIN.fill(ink(fill)) } else { PLAIN };
    ui.style(&config.row, &States::of(look), State::default());
    let row = config.row;
    ui.within(&row, &mut |ui| {
        ui.label(config.text_of(&config.text), BODY.weight(if state.checked { 700 } else { 400 }).color(if lit { BG } else if danger { DANGER } else { TEXT }).grow().ellipsis());
        if config.selected != 0 {
            ui.label("✓", BODY.color(if lit { BG } else { TEXT }).role(pxui::Role::Unknown));
        } else if config.has_shortcut != 0 && show_hint(config.text_of(&config.shortcut)) {
            ui.row(FIT.padding(Edges::ZERO.l(S[5])), |ui| {
                ui.label(config.text_of(&config.shortcut), META.color(if lit { BG } else { TEXT2 }));
            });
        }
    });
}

/// Keys and technical words (12 px in the code face).
pub static KEYS: Fit<Label> = Fit(style(12.0, 400, 17.4).color(TEXT2).font(MONO), style(14.0, 400, 21.0).color(TEXT2).font(MONO));

thread_local!(static PICKER_PAD: std::cell::Cell<f32> = const { std::cell::Cell::new(12.0) });

/// The inset of a `ui.picker` built inside `f`: a palette's 24 px, 12 elsewhere.
pub fn picker_pad<T>(pad: f32, f: impl FnOnce() -> T) -> T {
    let old = PICKER_PAD.replace(pad);
    let out = f();
    PICKER_PAD.set(old);
    out
}

// A picker's row: the label, a detail that starts with "·" dim behind it, any other (a key) at the end in the code face. The row the
// keyboard is on is inked.
fn picker_row_body(ui: &mut Ui, config: &PickerConfig) {
    let pad = PICKER_PAD.get();
    if let Some(head) = config.head() {
        let (size, line) = if phone() { (14.0, 21.0) } else { (12.0, 17.4) };
        let top = S[3] + if config.index == 0 { 0.0 } else { S[1] };
        ui.set_node_layout(&head, &Node::row().w(Size::Grow).h_px(line + S[0]).margin(Edges::new(pad, top - 4.0, pad, 4.0)));
        ui.style(&head, &States::of(PLAIN.text(ink(TEXT2)).font(Font::BODY.size(size))), State::default());
    }
    let (state, on) = (State::from(config.state), config.current != 0);
    ui.set_node_layout(&config.row, &Node::row().w(Size::Grow).h_px(*CTL).pad_x(pad).gap(S[3]).align(Align::Center));
    let look = if config.unavailable != 0 { PLAIN.opacity(0.4) } else if on { PLAIN.fill(ink(TEXT)) } else if state.hovered { PRESSED } else { PLAIN };
    ui.style(&config.row, &States::of(look), State::default());
    let detail = config.text_of(&config.detail);
    ui.within(&config.row, &mut |ui| {
        let (label, dim) = if on { (BODY.color(BG), BG) } else { (*BODY, TEXT2) };
        if detail.starts_with('·') {
            ui.row(Node::row().w(Size::Grow).gap(S[1]), |ui| {
                ui.label(config.text_of(&config.label), label.ellipsis());
                ui.label(detail, label.color(dim).grow().ellipsis());
            });
            return;
        }
        ui.label(config.text_of(&config.label), label.grow().ellipsis());
        if !detail.is_empty() && !phone() { ui.label(detail, KEYS.color(dim)); }
    });
}

// A picker's search: a 55 px band in title type over the results.
fn picker_field_body(ui: &mut Ui, config: &PickerFieldConfig) {
    let pad = PICKER_PAD.get();
    let (size, line) = if phone() { (17.0, 25.5) } else { (16.0, 23.2) };
    let font = Font::BODY.size(size).weight(600).tracking(-0.02);
    ui.set_node_layout(&config.search, &Node::stack().w(Size::Grow).h_px(line + 2.0 * S[5]).pad_x(pad));
    ui.style(&config.search, &States::of(PLAIN.fill(ink(SURFACE))), State::default());
    ui.part(Part::EDITOR, Node::DEFAULT.w(Size::Grow).h(Size::Grow).margin(Edges::ZERO.l(-2.0).b(EDIT_LIFT)).inset(Edges::ZERO.l(2.0)).look(FIELD_TEXT.font(font)));
    if config.empty != 0 {
        ui.row(Node::row().w(Size::Grow).h(Size::Grow).padding(Edges::ZERO.b(2.0)).align(Align::Center), |ui| {
            ui.label(config.text_of(&config.placeholder), style(size, 600, line).tracking(-0.02).color(TEXT2).role(pxui::Role::Unknown));
        });
    }
    let limit = 480f32.min((ui.content_rect().h * 0.6).round());
    // A list that scrolls is cut at the edge; only one that fits ends in its padding.
    let end = ui.node("list-end", Node::DEFAULT.w_px(0.0).h_px(0.0));
    let pad = ui.state(&end, S[4] as i64);
    let next = if ui.rect(&config.list).h - pad as f32 + S[4] >= limit { 0 } else { S[4] as i64 };
    if next != pad {
        ui.set_state(&end, next);
        ui.request_frame();
    }
    ui.set_node_layout(&config.list, &Node::column().w(Size::Grow).h(Size::Fit).padding(Edges::xy(0.0, S[3]).b(next as f32)).max_h(limit));
}

pub(crate) fn register(ui: &mut Ui) -> Result<(), pxui::Error> {
    ui.register_text_field_body("galley", text_field_body)?;
    ui.register_search_field_body("galley", search_field_body)?;
    ui.register_menu_row_body("galley", menu_row_body)?;
    ui.register_picker_body("galley", picker_row_body)?;
    ui.register_picker_field_body("galley", picker_field_body)?;
    Ok(())
}

/// A filled search field with a prompt; Escape clears it.
pub const fn search<'a>(name: &'a str, placeholder: &'a str) -> SearchField<'a> { SearchField::DEFAULT.name(name).placeholder(placeholder) }

/// The width of a menu of `items`: its longest row, 192 at least.
pub fn menu_width(ui: &mut Ui, items: &[MenuItem<'_>]) -> f32 {
    let mut text = ui.text_service();
    items.iter().fold(192.0f32, |w, item| {
        let label = text.width(item.text, *BODY, None).unwrap_or(0.0);
        let key = if !show_hint(item.shortcut) { 0.0 } else { text.width(item.shortcut, *META, None).unwrap_or(0.0) + S[3] + S[5] };
        w.max((label + key + 28.0).ceil())
    }).min(512.0)
}

/// A menu with its top left at `at`, kept in the window; an item with empty text is the 4 px gap between groups. Arrows, Home, End,
/// Enter and Escape work; build it every frame until it reports `chosen` or `dismissed`. As a context menu it starts on its first
/// item, except under a finger.
pub fn menu<K: Into<Key>>(ui: &mut Ui, key: K, at: Point, name: &str, items: &[MenuItem<'_>]) -> Chosen {
    menu_at(ui, key.into(), at, name, items, MenuContext { group_gap: S[1], by_key: !phone(), ..MenuContext::DEFAULT })
}

thread_local! {
    static MENU_OPENED: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
    static MENU_LEAVING: std::cell::RefCell<Option<Leaving>> = const { std::cell::RefCell::new(None) };
}

/// A menu just closed, which fades where it was.
struct Leaving {
    at: Point,
    /// Each row's label and shortcut, and whether it is enabled, dangerous, selected or checked.
    items: Vec<(Box<str>, Box<str>, [bool; 3], Option<bool>)>,
    context: MenuContext,
}

/// The menu a row was chosen from stays open: nothing of it fades out.
pub(crate) fn menu_stays() { MENU_LEAVING.set(None); }

/// Draws the menu that just closed, while it fades. Call it once, after everything else.
pub fn leaving_menu(ui: &mut Ui) {
    MENU_LEAVING.with_borrow_mut(|leaving| {
        let Some(menu) = leaving else { return };
        if menu.context.closed_at.is_none_or(|at| ui.now() - at >= menu.context.leave) { *leaving = None; return; }
        let items: Vec<_> = menu.items.iter().map(|(text, shortcut, [enabled, danger, selected], checked)| {
            let mut item = MenuItem::new(text).shortcut(shortcut).disabled(!enabled).selected(*selected);
            item.checked = *checked;
            if *danger { item.danger() } else { item }
        }).collect();
        let w = menu_width(ui, &items);
        ui.menu("leaving-menu", menu.at, &items, &Menu::DEFAULT.w_px(w).row_h(*CTL).padding(2.0).context(menu.context));
    });
}

fn menu_at(ui: &mut Ui, key: Key, at: Point, name: &str, items: &[MenuItem<'_>], context: MenuContext) -> Chosen {
    let w = menu_width(ui, items);
    let opening = ui.box_of_key(key).is_none();
    if opening { MENU_OPENED.set(ui.now()); }
    // The press that opened it is still in this frame's events.
    let context = MenuContext { opened_at: motion::moving(ui).then(|| MENU_OPENED.get()), enter: motion::DUR[1].into(), shift: S[1], margin: 5.0, clearance: 5.0, input_from: if opening { usize::MAX } else { 0 }, ..context };
    let answer = ui.menu(key, at, items, &Menu::DEFAULT.name(name).w_px(w).row_h(*CTL).padding(2.0).context(context));
    if (answer.dismissed || answer.chosen.is_some()) && motion::moving(ui) {
        let items = items.iter().map(|item| (item.text.into(), item.shortcut.into(), [item.enabled, item.danger, item.selected], item.checked)).collect();
        let context = MenuContext { closed_at: Some(ui.now()), leave: motion::DUR[0].into(), by_key: false, input_from: 0, ..context };
        MENU_LEAVING.set(Some(Leaving { at, items, context }));
    }
    answer
}

/// A menu 4 px under `anchor`, or over it where the window ends, starting at its left edge or, with `end`, ending at its right.
pub fn menu_under<K: Into<Key>>(ui: &mut Ui, key: K, anchor: Rect, end: bool, name: &str, items: &[MenuItem<'_>]) -> Chosen {
    menu_grouped(ui, key, anchor, end, name, items, S[1])
}

/// `menu_under` with its groups `group_gap` apart.
pub fn menu_grouped<K: Into<Key>>(ui: &mut Ui, key: K, anchor: Rect, end: bool, name: &str, items: &[MenuItem<'_>], group_gap: f32) -> Chosen {
    let x = if end { anchor.x + anchor.w - menu_width(ui, items) } else { anchor.x };
    let h: f32 = items.iter().map(|item| if item.text.is_empty() { group_gap } else { *CTL }).sum();
    let view = ui.content_rect();
    let under = anchor.y + anchor.h + 4.0;
    let above = under + h + 4.0 > view.y + view.h - 5.0;
    let (y, placement) = if above { (anchor.y - 4.0, MenuPlacement::Above) } else { (under, MenuPlacement::Below) };
    menu_at(ui, key.into(), Point::new(x, y), name, items, MenuContext { group_gap, placement, ..MenuContext::DEFAULT })
}

/// `ui.modal`, arriving soft.
pub fn modal<K: Into<Key>>(ui: &mut Ui, key: K, overlay: &Overlay<'_>, mut f: impl FnMut(&mut Ui)) -> OverlayResponse {
    let mut body = None;
    let response = ui.modal(key, overlay, |ui| body = Some(motion::group(ui, "arriving", &mut f)));
    arrive_over(ui, &response, body, Move::Sheet);
    response
}

/// `ui.popup`, coming out of its word: from over it with `up`.
pub fn popup<K: Into<Key>>(ui: &mut Ui, key: K, overlay: &Overlay<'_>, up: bool, mut f: impl FnMut(&mut Ui)) -> OverlayResponse {
    let mut body = None;
    let response = ui.popup(key, overlay, |ui| body = Some(motion::group(ui, "arriving", &mut f)));
    arrive_over(ui, &response, body, if up { Move::Over } else { Move::Drop });
    response
}

/// The sheet's own paint and what it holds move as one.
fn arrive_over(ui: &mut Ui, response: &OverlayResponse, body: Option<Handle>, how: Move) {
    let Some(body) = body.filter(|_| response.open) else { return };
    if ui.state(&body, 0) != 0 { return; }
    motion::once(ui, &body, 1, how, 0.0);
    motion::play(ui, &response.handle, how, 0.0);
}

/// A dialog 12 % from the top over the scrim, on a phone a sheet on the bottom edge; 24 px padded, its parts 16 px apart. Returns
/// whether it is still open.
pub fn sheet<K: Into<Key>>(ui: &mut Ui, key: K, name: &str, w: f32, mut f: impl FnMut(&mut Ui)) -> bool {
    let view = ui.content_rect();
    let overlay = Overlay::DEFAULT.name(name);
    let overlay = if phone() {
        overlay.w_px(view.w).max_h_px(view.h - 8.0).present(Presentation::Bottom)
    } else {
        overlay.w_px(w.min(view.w - 48.0)).max_h_px(view.h * 0.76).at(Point::new(0.0, (view.h * 0.12).round())).present(Presentation::Top)
    };
    modal(ui, key, &overlay, |ui| {
        let body = ui.column(Node::column().w(Size::Grow).pad(S[7] - 1.0).gap(S[5]), |ui| f(ui));
        settle(ui, &body);
    }).open
}

/// Draws once more when `body` changed height: what is placed by it, centred or on the bottom edge, knows that a frame late.
fn settle(ui: &mut Ui, body: &Handle) {
    let height = ui.rect(body).h.to_bits() as i64;
    if ui.state(body, -1) != height {
        ui.set_state(body, height);
        ui.request_frame();
    }
}

/// The end of a `sheet`: Cancel, then what it does; one under the other on a phone.
pub fn sheet_actions(ui: &mut Ui, action: &str, disabled: bool) -> Answer {
    let mut answer = Answer::Open;
    let node = Node::DEFAULT.w(Size::Grow).gap(S[2]).padding(Edges::ZERO.t(S[1] + S[5])).margin(Edges::ZERO.b(S[5] - S[7]));
    let mut buttons = |ui: &mut Ui| {
        if button_sized(ui, "cancel", "Cancel", Level::Edge, 0.0, false).clicked { answer = Answer::Cancelled; }
        if button_sized(ui, "action", action, Level::Primary, 80.0, disabled).clicked { answer = Answer::Confirmed; }
    };
    if phone() { ui.column(node.align(Align::Stretch), &mut buttons); } else { ui.row(node.justify(Justify::End), &mut buttons); }
    answer
}

/// The answer to `confirm` and `sheet_actions`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Open,
    Cancelled,
    Confirmed,
}

/// The centred alert of an irreversible action: title, sentence, Cancel, then the action.
pub fn confirm<K: Into<Key>>(ui: &mut Ui, key: K, title: &str, body: &str, action: &str, danger: bool) -> Answer {
    confirm_with(ui, key, title, body, action, danger, |_| {})
}

/// `confirm` with `detail` under its sentence, such as what will stop.
pub fn confirm_with<K: Into<Key>>(ui: &mut Ui, key: K, title: &str, body: &str, action: &str, danger: bool, mut detail: impl FnMut(&mut Ui)) -> Answer {
    let mut answer = Answer::Open;
    let w = if phone() { 320.0 } else { 384.0 };
    let open = modal(ui, key, &Overlay::DEFAULT.name(title).w_px(w), |ui| {
        let body = ui.column(Node::column().w(Size::Grow).pad(S[7] - 1.0).gap(S[2]), |ui| {
            let title = whole_words(ui, title, *TITLE, w - 2.0 * S[7], 2);
            ui.label(&title, TITLE.grow().wrap().role(pxui::Role::Heading));
            ui.label(body, BODY.color(TEXT2).grow().wrap());
            detail(ui);
            ui.row(Node::row().w(Size::Grow).justify(Justify::End).gap(S[4]).padding(Edges::ZERO.t(S[4])), |ui| {
                let cancel = button(ui, "cancel", "Cancel", Level::Edge);
                ui.focus_default(&cancel.handle);
                if cancel.clicked { answer = Answer::Cancelled; }
                if button(ui, "confirm", action, if danger { Level::Danger } else { Level::Primary }).clicked { answer = Answer::Confirmed; }
            });
        });
        settle(ui, &body);
    }).open;
    if !open && answer == Answer::Open { Answer::Cancelled } else { answer }
}

/// A scrolling pane laid out by `node` to the pixel: pxui's own pads its content by 1.
pub fn scroll<K: Into<Key>>(ui: &mut Ui, key: K, mut node: Node, f: impl FnMut(&mut Ui)) -> Handle {
    let pad = &mut node.padding;
    *pad = Edges::new(pad.l - 1.0, pad.t - 1.0, pad.r - 1.0, pad.b - 1.0);
    ui.scroll_view(key, node, f)
}

/// The margin title of a wide group, `y` under the group's top. It stays 12 px under the page's top while the group scrolls by.
pub fn pinned(w: f32, y: f32) -> Node {
    Node::column().w_px(w).flags(Flags::STICKY).margin(Edges::ZERO.t(y - S[4])).padding(Edges::ZERO.t(S[4]))
}

/// A page: one scrolling pane with the centred 760 px column every work screen shares, 24 px from the top.
pub fn page<K: Into<Key>>(ui: &mut Ui, key: K, mut f: impl FnMut(&mut Ui)) -> Handle {
    page_of_parts(ui, key, |ui| { motion::part(ui, "pane", 0, Move::Feed, &mut f); })
}

/// A `page` whose groups arrive one after the other.
pub fn page_of_parts<K: Into<Key>>(ui: &mut Ui, key: K, mut f: impl FnMut(&mut Ui)) -> Handle {
    motion::first();
    scroll(ui, key, Node::column().w(Size::Grow).h(Size::Grow).align(Align::Center).flags(Flags::OVER_THUMB), |ui| {
        ui.column(Node::column().w(Size::Grow).max_w(*MEASURE + 2.0 * *ORIGIN).padding(Edges::new(*ORIGIN, S[7], *ORIGIN, S[8])), |ui| f(ui));
    })
}

/// The one line over a chat, thread or detail page: `f` in the page column, 40 px high. On a phone it is 44 px over a 1 px rule and
/// begins with `‹`; returns whether that was pressed. `back` names where it goes ("Back to Build"), empty for none.
pub fn sticky_head<K: Into<Key>>(ui: &mut Ui, key: K, back: &str, mut f: impl FnMut(&mut Ui)) -> bool {
    let (key, mut pressed, phone) = (key.into(), false, phone());
    // The rule takes a point of its own.
    let head = ui.row(Node::row().w(Size::Grow).justify(Justify::Center).padding(Edges::new(*ORIGIN, 0.0, *ORIGIN, if phone { 1.0 } else { 0.0 })), |ui| {
        ui.id(key, |ui| { ui.row(Node::row().w(Size::Grow).max_w(*MEASURE).min_h(if phone { 44.0 } else { 40.0 }).align(Align::Center).gap(S[4]), |ui| {
            if phone && !back.is_empty() {
                let word = press(ui, "back", back, FIT.h_px(*CTL).min_w(24.0).align(Align::Center), &Pressable::DEFAULT.look(&WASH), |ui, _| { ui.label("‹", HEAD.weight(700)); });
                pressed = word.clicked;
            }
            motion::part(ui, "head", 0, Move::Fade, |ui| { ui.row(Node::row().w(Size::Grow).min_h(if phone { 44.0 } else { 40.0 }).align(Align::Center).gap(S[4]), &mut f); });
        }); });
    });
    if phone { rule(ui, &head, false); }
    pressed
}

/// A 1 px ink rule along the top or bottom edge of `node`.
pub fn rule(ui: &mut Ui, node: &Handle, top: bool) {
    ui.canvas_over(node, move |paint, rect| paint.fill(Rect::new(rect.x, if top { rect.y } else { rect.y + rect.h - 1.0 }, rect.w, 1.0), Fill::new(ink(TEXT))));
}

/// A one-line navigation row, 32 px, the current one bold beside a 3 px ink bar.
pub fn nav_row<K: Into<Key>>(ui: &mut Ui, key: K, text: &str, selected: bool, pad: f32) -> Response {
    let press = press(ui, key, text, Node::row().w(Size::Grow).h_px(*ROW).pad_x(pad).align(Align::Center), &Pressable::DEFAULT.look(&WASH).selected(selected), |ui, _| {
        let style = BODY.weight(if selected { 600 } else { 400 }).grow().ellipsis();
        if selected { chosen_word(ui, text, style); } else { ui.label(text, style); }
    });
    if selected { left_bar(ui, &press.handle, 3.0, TEXT, 0.0); }
    press
}

/// A bar down the left edge of `row`: 3 px ink on the current row, 6 px lime where a chat needs the person.
pub fn left_bar(ui: &mut Ui, row: &Handle, w: f32, color: ColorToken, inset: f32) {
    ui.canvas_over(row, move |paint, rect| paint.fill(Rect::new(rect.x, rect.y + inset, w, rect.h - 2.0 * inset), Fill::new(ink(color))));
}

/// The 24 px progress line of work under way.
pub fn working_line(ui: &mut Ui) {
    ui.row(Node::row().w_px(24.0).h_px(2.0).flags(Flags::CLIP), |ui| running_ink(ui, 24.0));
}

/// The moving ink inside a clipped progress line of the given width.
pub fn running_ink(ui: &mut Ui, width: f32) {
    let still = ui.tokens().reduced_motion;
    let length = if still { width } else { width * 0.4 };
    let bar = ui.view_of("progress", &length.to_bits(), |ui| { ui.node("bar", Node::DEFAULT.w_px(length).h_px(2.0).look(PLAIN.fill(ink(TEXT)))); });
    if !still {
        let ease = pxui::theme::Curve::Bezier { duration: 1.2, points: [0.1, 0.9, 0.2, 1.0] };
        ui.animate_keys(&bar, &[pxui::ui::Keyframe::offset(0.0, -length, 0.0), pxui::ui::Keyframe::offset(1.2, width, 0.0).curve(ease)], &Keyframes::DEFAULT.repeat(Repeat::Forever));
    }
}

/// A limit bar: `h` px high on the surface, filled to `fraction` in `color`.
pub fn meter<K: Into<Key>>(ui: &mut Ui, key: K, fraction: f32, h: f32, color: ColorToken) -> Handle {
    let node = ui.node(key, Node::DEFAULT.w(Size::Grow).h_px(h));
    ui.within(&node, &mut |ui| { motion::arrive(ui, "bar", Move::Meter, motion::DUR[0], |ui| {
        let bar = ui.node("fill", Node::DEFAULT.w(Size::Grow).h_px(h).look(PLAIN.fill(ink(SURFACE))));
        ui.canvas(&bar, move |paint, rect| paint.fill(Rect::new(rect.x, rect.y, rect.w * fraction.clamp(0.0, 1.0), rect.h), Fill::new(ink(color))));
    }); });
    node
}

/// The tone of a banner's sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Warn,
    Danger,
}

/// A sentence and its action: no box, no icon, 24 px margins.
pub fn banner<K: Into<Key>>(ui: &mut Ui, key: K, tone: Tone, text: &str, action: &str) -> bool {
    let mut pressed = false;
    ui.id(key, |ui| { motion::arrive(ui, "line", Move::Set, 0.0, |ui| {
        let role = if tone == Tone::Info { pxui::Role::StatusBar } else { pxui::Role::Label };
        let row = ui.row(Node::row().w(Size::Grow).pad_x(*MARGIN).pad_y(S[2]).gap(S[4]).align(Align::Center).role(role), |ui| {
            let (weight, color) = match tone { Tone::Info => (400, TEXT2), Tone::Warn => (600, TEXT), Tone::Danger => (600, DANGER) };
            ui.label(text, BODY.weight(weight).color(color).wrap());
            pressed = !action.is_empty() && button(ui, "action", action, Level::Ghost).clicked;
        });
        ui.a11y_name(&row, text);
    }); });
    pressed
}

/// A failed read and its retry, with the gateway's trace when available.
pub(crate) fn read_failure(ui: &mut Ui, key: &'static str, title: &str, error: &app_core::client::Error) -> bool {
    use app_core::client::ErrorKind;
    let cause = match error.kind {
        ErrorKind::Status(status) => text!("HTTP {status}"),
        ErrorKind::InvalidResponse => "Invalid response from the gateway".into(),
        ErrorKind::Unreachable => "Couldn't reach the gateway".into(),
        ErrorKind::SignedOut => "Signed out".into(),
        ErrorKind::NeedsUpdate => "Needs update".into(),
        _ => "Request failed".into(),
    };
    let message = text!("{title}: {cause}");
    let mut retry = false;
    ui.id(key, |ui| {
        retry = banner(ui, "failure", Tone::Danger, &message, "Retry");
        if let Some(trace) = error.trace.as_deref() { ui.label_fmt(format_args!("Trace {trace}"), META.grow().wrap()); }
        crate::shell::copy_trace(ui, error.trace.as_deref());
    });
    retry
}

#[cfg(test)]
#[test]
fn a_word_washes_under_the_pointer_and_work_shows_its_line() {
    use pxui::{Event, FrameIn};
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    crate::Theme::open(false).unwrap().apply(&mut ui).unwrap();
    let mut colors = Vec::new();
    for time in 0..4 {
        ui.frame(&FrameIn::new(300.0, 200.0).time(f64::from(time) * 0.2).events(&[Event::pointer(Event::POINTER_MOVED, 0, 20.0, 10.0)]), &mut |ui| {
            word(ui, "word", "A long word");
            working_line(ui);
        }).unwrap();
        colors = ui.layers().flat_map(|layer| layer.instances.iter()).map(|instance| instance.color).collect();
    }
    assert!(colors.contains(&[230, 230, 227, 255]));
    assert!(colors.contains(&[10, 10, 10, 255]));
}

#[cfg(test)]
#[test]
fn a_closed_menu_fades_where_it_was_and_is_gone() {
    use pxui::{Event, FrameIn};
    motion::test_on(true);
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    let mut open = true;
    let mut drawn = |ui: &mut Ui, time: f64, events: &[Event]| {
        ui.frame(&FrameIn::new(400.0, 300.0).time(time).events(events), &mut |ui| {
            if open && menu(ui, "menu", Point::new(10.0, 10.0), "Actions", &[MenuItem::new("Personal").checked(true)]).dismissed { open = false; }
            leaving_menu(ui);
        }).unwrap();
        ui.layers().map(|layer| layer.instances.len()).sum::<usize>()
    };
    drawn(&mut ui, 1.0, &[]);
    assert!(drawn(&mut ui, 2.0, &[]) > 0);
    drawn(&mut ui, 2.1, &[Event::key(Event::KEY_PRESSED, input::Key::Escape.code())]);
    assert!(drawn(&mut ui, 2.15, &[]) > 0, "it is still fading");
    MENU_LEAVING.with_borrow(|menu| assert_eq!(menu.as_ref().unwrap().items[0].3, Some(true)));
    assert_eq!(drawn(&mut ui, 2.3, &[]), 0);
    motion::test_on(false);
}
