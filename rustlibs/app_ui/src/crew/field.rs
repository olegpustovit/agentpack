//! Crew's text fields (web crew/builder.tsx): surface fill over a 2 px ink rule.
use crate::chat::composer::{fragment, gateway_command, referenced, Reference};
use app_core::conversation::Command;
use std::borrow::Cow;
use crate::kit::{self, CTL, S, TEXT};
use pxui::theme::{Look, Shadow, States};
use pxui::ui::{Align, Edges, Flags, Node, Size};
use pxui::{Fill, Handle, KeyCode, Label, Mods, Overlay, Point, Pressable, ProseArea, Rect, Ui};

fn rule(ui: &mut Ui, node: &Handle, focused: bool) {
    let h = if focused { 3.0 } else { 2.0 };
    ui.canvas_over(node, move |paint, rect| paint.fill(Rect::new(rect.x, rect.y + rect.h - h, rect.w, h), Fill::new(kit::ink(TEXT))));
}

/// One line `w` wide. Returns whether Enter was pressed in it.
pub(super) fn line(ui: &mut Ui, key: &'static str, name: &str, placeholder: &str, value: &mut String, w: Size, grab: bool) -> bool {
    let mut focused = false;
    let node = Node::row().w(w).h_px(*CTL).pad_x(S[3]).align(Align::End).look(Look::NONE.fill(kit::ink(kit::SURFACE)));
    let line = ui.row(node, |ui| {
        let field = kit::field(ui, key, value, &kit::Field { name, placeholder, underlined: true, grab, h: Some(*CTL + 2.0), ..Default::default() });
        if let Some(text) = field.changed { *value = text; }
        focused = field.focused;
    });
    rule(ui, &line, focused);
    focused && ui.key_pressed(KeyCode::Enter, Mods::NONE)
}

/// A field of several lines: as high as its text between `min` and `max`, `pad` above and below it.
pub(crate) struct Area<'a> {
    pub name: &'a str,
    pub placeholder: &'a str,
    pub body: Label,
    pub line: f32,
    pub min: f32,
    pub max: f32,
    pub pad: f32,
    pub grab: bool,
    /// Leaves Enter to the caller; Shift+Enter still breaks the line.
    pub enter: bool,
    /// The names offered after an @, under this title.
    pub names: &'a [&'a str],
    pub title: &'a str,
    /// The agents and sessions offered over them.
    pub references: &'a [Reference],
    /// The commands offered after a slash.
    pub commands: &'a [Command],
}

/// The @ or / word at the caret of an `Area` with names or commands.
#[derive(Default)]
pub(crate) struct Tag {
    caret: usize,
    at: usize,
    closed: bool,
    /// Puts the caret where a picked name left it.
    place: bool,
    /// The list was up a frame ago: the Tab that takes a name has already moved the keyboard on.
    shown: bool,
}

/// One row of the list. "word" is what it writes, marker included.
struct Offer<'a> {
    group: &'a str,
    word: Cow<'a, str>,
    label: Option<&'a str>,
    argument: &'a str,
    text: &'a str,
}

/// What finishes the / or @ word before `caret`, and where it starts. A finished name offers nothing, so Enter sends.
fn offered<'a>(text: &str, caret: usize, options: &Area<'a>) -> Option<(usize, Vec<Offer<'a>>)> {
    let before = &text[..text.floor_char_boundary(caret.min(text.len()))];
    let (start, found): (_, Vec<_>) = if let Some((start, query)) = fragment(before, '/') {
        let query = query.to_lowercase();
        (start, options.commands.iter().filter(|command| !gateway_command(&command.name) && command.name[1..].to_lowercase().contains(&query))
            .take(50).map(|command| Offer { group: "Commands", word: Cow::Borrowed(&*command.name), label: None, argument: &command.argument, text: &command.text }).collect())
    } else {
        let (start, query) = fragment(before, '@')?;
        let query = query.to_lowercase();
        let known = referenced(options.references, &query).into_iter()
            .map(|row| Offer { group: if row.detail.is_empty() { "Agents" } else { "Sessions" }, word: Cow::Borrowed(&*row.value), label: Some(&row.label), argument: "", text: &row.detail });
        (start, known.chain(options.names.iter().filter(|name| { let name = name.to_lowercase(); name.contains(&query) && name != query })
            .take(8).map(|name| Offer { group: options.title, word: Cow::Owned(format!("@{name}")), label: None, argument: "", text: "" })).collect())
    };
    (!found.is_empty()).then_some((start, found))
}

impl Area<'_> {
    pub const DEFAULT: Self = Self { name: "", placeholder: "", body: Label::BODY, line: 20.3, min: 0.0, max: f32::MAX, pad: S[1], grab: false, enter: false, names: &[], title: "Agents", references: &[], commands: &[] };
}

/// Draws an `Area`. Returns whether Enter was pressed in it, when it leaves Enter to the caller.
pub(crate) fn area(ui: &mut Ui, key: &'static str, value: &mut String, options: &Area<'_>) -> bool { tagged_area(ui, key, value, options, &mut Tag::default()) }

/// `area` that offers `options.names` after an @.
pub(crate) fn tagged_area(ui: &mut Ui, key: &'static str, value: &mut String, options: &Area<'_>, tag: &mut Tag) -> bool {
    let mut enter = false;
    let field = ui.node(key, Node::column().w(Size::Grow));
    let w = ui.rect(&field).w;
    let text = if value.is_empty() { "x" } else { value.as_str() };
    // The last line break has no line of its own in a measure.
    let tail = if text.ends_with('\n') { options.line } else { 0.0 };
    let lines = ui.text_service().measure(text, options.body.wrap(), (w > 0.0).then_some(w - 2.0 * S[3])).map_or(options.line, |size| size.height) + tail;
    let h = (lines + 2.0 * options.pad + 2.0).clamp(options.min, options.max.max(options.min));
    // The keyboard comes a frame after the field is laid out; it is asked for a few frames, then left to the person.
    let tries = if options.grab { 4 } else { ui.state(&field, 0) };
    ui.within(&field, &mut |ui| {
        let hints = if tag.closed { None } else { offered(value, tag.caret, options) };
        let count = hints.as_ref().map_or(0, |(_, names)| names.len());
        let pressed = |code| ui.key_pressed(code, Mods::NONE);
        let sends = options.enter && pressed(KeyCode::Enter);
        let step = if pressed(KeyCode::ArrowDown) { 1 } else if pressed(KeyCode::ArrowUp) { count.max(1) - 1 } else { 0 };
        let mut picked = (pressed(KeyCode::Tab) || pressed(KeyCode::Enter)).then_some(tag.at);
        let closes = pressed(KeyCode::Escape);
        let takes = count > 0 && (step > 0 || picked.is_some() || closes);
        let prose = ProseArea {
            selection: std::mem::take(&mut tag.place).then_some([tag.caret; 2]),
            body: options.body, name: options.name, placeholder: options.placeholder, placeholder_ink: kit::ink(kit::TEXT2), menu_input: sends || takes,
            caret_ink: kit::ink(TEXT), focus: (tries > 0).then_some(true), selection_inks: [kit::ink(kit::SIGNAL), kit::ink(kit::SIGNAL), kit::ink(kit::ON_SIGNAL)],
            ..ProseArea::DEFAULT
        };
        let node = Node::column().w(Size::Grow).h_px(h).pad_x(S[3]).padding(Edges::new(S[3], options.pad, S[3], options.pad + 2.0)).look(Look::NONE.fill(kit::ink(kit::SURFACE)));
        let area = ui.text_area_prose("text", value, node, &prose).expect("the field is laid out");
        let (changed, focused, handle) = (area.changed.map(str::to_owned), area.response.focused, area.response.handle);
        let area_caret = area.selection[1];
        tag.caret = area_caret;
        if let Some(text) = changed { *value = text; (tag.at, tag.closed) = (0, false); ui.request_frame(); }
        rule(ui, &handle, focused);
        if tries > 0 {
            ui.set_state(&field, if focused { 0 } else { tries - 1 });
            ui.request_frame();
        }
        let Some((start, names)) = hints.filter(|_| focused || tag.shown && takes) else {
            tag.shown = false;
            enter = sends && focused;
            return;
        };
        tag.at = (tag.at + step) % count;
        tag.closed = closes;
        tag.shown = !closes;
        picked = draw_names(ui, &handle, &names, tag.at).or(picked);
        if let Some(name) = picked.and_then(|at| names.get(at)).map(|offer| &*offer.word) {
            let end = tag.caret + usize::from(value[tag.caret..].starts_with(' '));
            value.replace_range(start..end, &format!("{name} "));
            (tag.caret, tag.at, tag.place) = (start + name.len() + 1, 0, true);
            ui.set_state(&field, 4);
        }
        if takes || picked.is_some() { ui.request_frame(); }
    });
    // Its height follows the width it was given.
    if ui.rect(&field).w != w { ui.request_frame(); }
    enter
}

/// An open list: the page's paper in a 2 px ink ring.
const RING: Look = Look::NONE.fill(kit::ink(kit::BG)).shadow(Shadow { color: kit::ink(TEXT), spread: 2.0, ..Shadow::NONE });

// The names under the field; the one a key would take is filled.
fn draw_names(ui: &mut Ui, field: &Handle, names: &[Offer<'_>], at: usize) -> Option<usize> {
    const HERE: States = States::of(Look::NONE.fill(kit::ink(kit::PRESS)));
    let mut picked = None;
    let rect = ui.rect(field);
    let overlay = Overlay::DEFAULT.name(names[0].group).w_px(rect.w.min(448.0)).max_h_px(320.0).padding(0.0).at(Point::new(rect.x, rect.y + rect.h + S[1]));
    ui.anchored("names", rect, &overlay, |ui| {
        ui.column(Node::column().w(Size::Grow).max_h(320.0).pad(S[0]).look(RING).flags(Flags::SCROLL.or(Flags::CLIP).or(Flags::OVER_THUMB)), |ui| {
            for (index, Offer { group, word, label, argument, text }) in names.iter().enumerate() {
                if index == 0 || names[index - 1].group != *group { ui.id(index as u64, |ui| { ui.row(kit::FIT.pad_x(S[2]).pad_y(S[0]), |ui| { ui.label(group, *kit::META); }); }); }
                let name = label.unwrap_or(word);
                let looks = if index == at { &HERE } else { &kit::WASH };
                let row = kit::press(ui, index as u64, name.trim_start_matches('@'), Node::column().w(Size::Grow).pad_x(S[2]).pad_y(S[1]).gap(S[0]), &Pressable::DEFAULT.look(looks).selected(index == at).focus_on_click(false), |ui, _| {
                    let mono = kit::META.font(kit::MONO).color(TEXT);
                    ui.row(Node::row().w(Size::Grow).gap(S[2]), |ui| {
                        ui.label(name, if argument.is_empty() { mono.wrap().grow() } else { mono });
                        if !argument.is_empty() { ui.label_fmt(format_args!("<{argument}>"), mono.color(kit::TEXT2).grow().ellipsis()); }
                    });
                    if !text.is_empty() { ui.label(text, kit::META.wrap().grow()); }
                });
                if row.clicked { picked = Some(index); }
            }
        });
    });
    picked
}

/// What a field needs before its form can go out.
pub(super) fn error(ui: &mut Ui, text: &str) {
    ui.row(kit::FIT.padding(Edges::ZERO.t(S[0])), |ui| { ui.label(text, kit::SMALL.color(kit::DANGER)); });
}

#[cfg(test)]
#[test]
fn crew_names_finish_the_at_word_before_the_caret() {
    let command = |name: &str| Command { name: name.into(), argument: "".into(), text: "".into() };
    let options = Area { names: &["Pip", "Honey"], commands: &[command("/review"), command("/goal")], ..Area::DEFAULT };
    let words = |text: &str, caret| offered(text, caret, &options).map(|(start, found)| (start, found.into_iter().map(|offer| offer.word.into_owned()).collect::<Vec<_>>()));
    assert_eq!(words("ask @ho about it", 7), Some((4, vec!["@Honey".into()])));
    assert_eq!(words("ask @", 5), Some((4, vec!["@Pip".into(), "@Honey".into()])));
    assert_eq!(words("ask @honey", 10), None);
    assert_eq!(words("ask@ho", 6), None);
    assert_eq!(words("then /", 6), Some((5, vec!["/review".into()])));
    let known = [Reference { value: "[Fix login](/sessions/n/session-1)".into(), label: "Fix login".into(), detail: "agentpack".into() }];
    let options = Area { names: &["login.rs"], title: "Project files", references: &known, ..Area::DEFAULT };
    let found = offered("see @log", 8, &options).unwrap().1;
    assert_eq!(found.iter().map(|offer| (offer.group, &*offer.word)).collect::<Vec<_>>(), [("Sessions", "[Fix login](/sessions/n/session-1)"), ("Project files", "@login.rs")]);
}

#[cfg(test)]
#[test]
fn crew_tab_takes_the_offered_name_and_stays_in_the_field() {
    use pxui::{Event, FrameIn};
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    let (mut value, mut tag) = (String::from("hi @"), Tag { caret: 4, place: true, ..Tag::default() });
    let mut frame = |events: &[Event], grab: bool| {
        ui.frame(&FrameIn::new(600.0, 400.0).events(events), &mut |ui| {
            tagged_area(ui, "message", &mut value, &Area { names: &["Pip"], grab, ..Area::DEFAULT }, &mut tag);
            kit::word(ui, "next", "Next");
        }).unwrap();
        (value.clone(), ui.text_input_focused())
    };
    for _ in 0..3 { frame(&[], true); }
    for kind in [Event::KEY_PRESSED, Event::KEY_RELEASED] { frame(&[Event::key(kind, input::Key::Tab.code())], false); }
    for _ in 0..3 { frame(&[], false); }
    assert_eq!(frame(&[], false), ("hi @Pip ".into(), true));
}
