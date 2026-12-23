//! Reply markdown with the web's metrics (`.md` in ui/src/index.css and agent-message.tsx).
use app_core::highlight::{self, Mark};
use app_core::markdown::{Block, Link, Markdown, Span, BOLD, CODE, ITALIC, STRIKE};
use app_core::store::{SessionRow, Store};
use pxui::ui::{Align, MenuItem, Node, Size};
use pxui::ui::Justify;
use pxui::geom::Edges;
use pxui::theme::{ColorToken, Look, States};
use pxui::{Flags, Handle, Label, Point, Pressable, Rect, Rgba, Role, TextSpan, Ui};

use super::{code_text, reply_text};
use crate::kit::{self, ink, left_bar, phone, underline, FIT, WASH};
use crate::theme::{DANGER, SURFACE, TEXT, TEXT2};
use crate::{Route, SessionQuery};

pub(super) const SPANS: usize = 256;

#[derive(Clone, Copy, Hash)]
pub enum MarkdownLabel {
    Reply,
    Bold,
    Title,
    Code,
}

impl MarkdownLabel {
    pub fn style(self) -> Label {
        match self {
            Self::Reply => reply_text(),
            Self::Bold => reply_text().weight(600),
            Self::Title => kit::TITLE.weight(600).wrap().grow(),
            Self::Code => code_text(),
        }
    }
}

fn heading(level: u8) -> MarkdownLabel { match level { 2 => MarkdownLabel::Title, 1 | 3 => MarkdownLabel::Bold, _ => MarkdownLabel::Reply } }

/// Visit labels whose width is determined by the row, so its worker can prepare them before drawing.
pub fn markdown_labels(markdown: &Markdown, width: f32, mut visit: impl FnMut(&str, MarkdownLabel, f32, &[TextSpan])) {
    visit_blocks(&markdown.text, &markdown.blocks, width, &mut visit);
}

fn visit_blocks(text: &str, blocks: &[Block], width: f32, visit: &mut dyn FnMut(&str, MarkdownLabel, f32, &[TextSpan])) {
    if width <= 0.0 { return; }
    for block in blocks {
        let (spans, style) = match block {
            Block::Paragraph(spans) | Block::Image { alt: spans, .. } => (spans, MarkdownLabel::Reply),
            Block::Heading(level, spans) => (spans, heading(*level)),
            Block::Quote(children) => {
                visit_blocks(text, children, width - QUOTE_INSET, visit);
                continue;
            }
            Block::List(_, items) => {
                for item in items { visit_blocks(text, item, width - LIST_INSET, visit); }
                continue;
            }
            Block::Code { range, marks, .. } => {
                if let Some(code) = text.get(range.clone()) {
                    code_pieces(code, marks, &mut |_, piece, spans| visit(piece, MarkdownLabel::Code, 0.0, spans));
                }
                continue;
            }
            // A table's columns depend on each other's measured widths.
            _ => continue,
        };
        let mut styles = [TextSpan::new(0, 0); SPANS];
        if let Some((value, count)) = styled_text(text, spans, &mut styles) {
            visit(value, style, width, &styles[..count]);
        }
    }
}

const LIST_INSET: f32 = 20.0;
const QUOTE_INSET: f32 = 14.0;

#[derive(Default)]
pub(super) struct Links {
    pub route: Option<Route>,
    pub file: Option<Box<str>>,
    pub web: Option<Box<str>>,
    pub files: bool,
    pub copy: Option<CopyMenu>,
    pub row_selection: bool,
    /// Its text was clicked, not dragged over: selectable text keeps the click from what it sits in.
    pub clicked: bool,
    /// Where this text starts in its row's copied text.
    pub offset: usize,
    /// Set on a message newer than the chat's first picture: whether it is still being written, so that its next block fades in.
    pub fading: Option<bool>,
}

pub(super) struct CopyMenu {
    point: Point,
    label: &'static str,
    pub text: Box<str>,
    pub open: Option<OpenContent>,
}

#[derive(Clone, Copy)]
pub(super) enum OpenContent { Web, Session, File }

impl Links {
    pub fn untouched(&self) -> bool { self.route.is_none() && self.file.is_none() && self.web.is_none() }

    pub fn take(&mut self, inner: Links) {
        self.route = inner.route.or(self.route.take());
        self.file = inner.file.or(self.file.take());
        self.web = inner.web.or(self.web.take());
        self.copy = inner.copy.or(self.copy.take());
    }
}

impl CopyMenu {
    pub(super) fn new(point: Point, label: &'static str, text: &str) -> Self { Self { point, label, text: text.into(), open: None } }

    pub(super) fn draw(&self, ui: &mut Ui) -> Option<bool> {
        let items = [MenuItem::new(if matches!(self.open, Some(OpenContent::File)) { "Open file" } else { "Open link" }), MenuItem::new(self.label)];
        let first = usize::from(self.open.is_none());
        let selection = kit::menu(ui, "content-context", self.point, "Content actions", &items[first..]);
        let chosen = selection.chosen.map(|i| i + first);
        if chosen == Some(1) { let _ = ui.request_clipboard_write(&self.text); }
        chosen.map(|i| i == 0).or(selection.dismissed.then_some(false))
    }
}

pub(super) fn copy_label(ui: &mut Ui, text: &str, style: Label, label: &'static str) -> Option<CopyMenu> {
    copy_label_at(ui, text, style, label, None)
}

fn copy_label_at(ui: &mut Ui, text: &str, style: Label, label: &'static str, offset: Option<usize>) -> Option<CopyMenu> {
    let mut copy = None;
    let handle = ui.column(Node::column().flags(super::CONTEXT_HIT), |ui| {
        selectable_label(ui, text, style, offset, &mut copy);
    });
    copy.or_else(|| super::context_point(ui, &handle).map(|point| CopyMenu { point, label, text: text.into(), open: None }))
}

pub(super) fn selectable_label(ui: &mut Ui, text: &str, style: Label, offset: Option<usize>, copy: &mut Option<CopyMenu>) -> Handle {
    let handle = ui.label(text, style);
    select_text(ui, text, &handle, offset, copy);
    handle
}

pub(super) fn select_text(ui: &mut Ui, text: &str, handle: &Handle, offset: Option<usize>, copy: &mut Option<CopyMenu>) {
    let range = match offset {
        Some(offset) => ui.selectable_row_text(handle, offset),
        None => ui.selectable_text(handle),
    };
    let Some(selected) = range.and_then(|range| text.get(range)) else { return };
    if let Some(point) = super::context_point(ui, handle) {
        let text = if offset.is_some() { "" } else { selected };
        *copy = Some(CopyMenu { point, label: "Copy selection", text: text.into(), open: None });
    }
}

pub(super) fn copy_selected_rows(ui: &mut Ui, list: &Handle, count: usize, revision: u64, menu: &mut Option<CopyMenu>, provide: &mut dyn FnMut(usize, &mut dyn FnMut(&str))) {
    let pending = menu.as_mut().filter(|menu| menu.label == "Copy selection" && menu.text.is_empty());
    if let Some(text) = ui.copy_selected_rows(list, count, revision, pending.is_some(), provide) {
        if let Some(menu) = pending { menu.text = text.into_boxed_str(); }
    } else if pending.is_some() {
        *menu = None;
    }
}

/// What stays the same through one text's blocks.
#[derive(Clone, Copy)]
struct View<'a> {
    text: &'a str,
    store: &'a Store,
    card: &'a str,
    ink: ColorToken,
}

pub(super) fn draw(ui: &mut Ui, markdown: &Markdown, store: &Store, card: &str, ink: ColorToken, links: &mut Links) {
    let view = View { text: &markdown.text, store, card, ink };
    ui.column(Node::column().w(Size::Grow).gap(8.0), |ui| {
        for (i, block) in markdown.blocks.iter().enumerate() {
            // A table's own margin shows only where no gap already is.
            let table = matches!(block, Block::Table(_));
            let (top, bottom) = (table && i == 0, table && i + 1 == markdown.blocks.len());
            let edges = Edges::ZERO.t(if top { 8.0 } else { 0.0 }).b(if bottom { 8.0 } else { 0.0 });
            let fading = links.fading;
            let mut body = |ui: &mut Ui| if top || bottom { ui.column(Node::column().w(Size::Grow).padding(edges), |ui| block_view(ui, view, block, links)); } else { block_view(ui, view, block, links); };
            match fading {
                Some(news) => { crate::motion::live(ui, i as u64, crate::motion::Move::Block, news, body); }
                None => ui.id(i as u64, |ui| body(ui)),
            }
        }
    });
}

/// The first two lines of a flat text.
pub(super) fn clamped(ui: &mut Ui, markdown: &Markdown, store: &Store, ink: ColorToken, links: &mut Links) {
    fn lead<'a>(blocks: &'a [Block], found: &mut [&'a [Span]; 2]) {
        for block in blocks {
            match block {
                Block::Paragraph(spans) | Block::Heading(_, spans) => match found.iter_mut().find(|slot| slot.is_empty()) { Some(slot) => *slot = spans, None => return },
                Block::Quote(inner) => lead(inner, found),
                Block::List(_, items) => items.iter().for_each(|item| lead(item, found)),
                _ => {}
            }
        }
    }
    let mut found: [&[Span]; 2] = [&[]; 2];
    lead(&markdown.blocks, &mut found);
    let view = View { text: &markdown.text, store, card: "", ink };
    let style = reply_text().ellipsis().color(ink);
    ui.column(Node::column().w(Size::Grow).gap(8.0), |ui| {
        let node = ui.column(Node::column().w(Size::Grow), |ui| inline(ui, view, found[0], style.lines(2), links));
        // The second paragraph takes the second line when the first leaves it.
        let height = ui.rect(&node).h;
        if height == 0.0 { ui.repaint_after(0.0); }
        if height > 0.0 && height < 30.0 && !found[1].is_empty() { ui.id(1u64, |ui| inline(ui, view, found[1], style.lines(1), links)); }
    });
}

/// A sent message whose chats are links.
pub(super) fn tagged(ui: &mut Ui, markdown: &Markdown, store: &Store, style: Label, links: &mut Links) {
    if let [Block::Paragraph(spans)] = markdown.blocks.as_slice() {
        inline(ui, View { text: &markdown.text, store, card: "", ink: TEXT }, spans, style, links);
    }
}

/// A card's table: as wide as the card, its columns sharing that by their text.
pub(super) fn plain_table(ui: &mut Ui, columns: &[Box<str>], rows: &[Vec<Box<str>>]) {
    let count = columns.len().min(COLUMNS);
    let mut longest = [0.0f32; COLUMNS];
    let mut service = ui.text_service();
    for (i, widest) in longest[..count].iter_mut().enumerate() {
        *widest = service.width(&columns[i], meta().weight(500), None).unwrap_or_default();
        for text in rows.iter().filter_map(|row| row.get(i)) { *widest = widest.max(service.width(text, meta(), None).unwrap_or_default()); }
        *widest += 16.0;
    }
    let whole: f32 = longest[..count].iter().sum();
    let node = ui.node("table", Node::column().w(Size::Grow));
    let share = ui.rect(&node).w / whole.max(1.0);
    ui.within(&node, &mut |ui| {
        for (i, row) in std::iter::once(None).chain(rows.iter().map(Some)).enumerate() {
            ui.id(i as u64, |ui| { ui.row(Node::row(), |ui| {
                for (j, width) in longest[..count].iter().enumerate() {
                    let (text, style) = match row { None => (columns.get(j), meta().weight(500)), Some(row) => (row.get(j), meta().color(TEXT)) };
                    ui.column(Node::column().w_px(width * share).pad_x(8.0).pad_y(if i == 0 { 4.25 } else { 4.5 }), |ui| { ui.label(text.map_or("", |text| text), style.wrap().grow()); });
                }
            }); });
        }
    });
}

fn nested(ui: &mut Ui, view: View<'_>, blocks: &[Block], links: &mut Links) {
    for (i, block) in blocks.iter().enumerate() {
        ui.id(i as u64, |ui| {
            let top = if i > 0 && matches!(block, Block::List(..)) { 2.0 } else { 0.0 };
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(top)), |ui| block_view(ui, view, block, links));
        });
    }
}

fn block_view(ui: &mut Ui, view: View<'_>, block: &Block, links: &mut Links) {
    match block {
        Block::Paragraph(spans) | Block::Image { alt: spans, .. } => { inline(ui, view, spans, reply_text().color(view.ink), links); }
        Block::Heading(level, spans) => { inline(ui, view, spans, heading(*level).style().color(view.ink), links); }
        Block::List(start, items) => {
            ui.column(Node::column().w(Size::Grow).gap(2.0), |ui| {
                for (i, item) in items.iter().enumerate() {
                    ui.id(i as u64, |ui| {
                        ui.row(Node::row().w(Size::Grow), |ui| {
                            let draw = |ui: &mut Ui| {
                                if let Some(start) = start {
                                    ui.label_digits(format_args!("{}.", start.saturating_add(i as u64)), reply_text().w(Size::Fit).wrap_spaces().color(view.ink));
                                    ui.node("space", Node::DEFAULT.w_px(if phone() { 3.4 } else { 3.0 }));
                                } else {
                                    let (size, y) = if phone() { (6.0, 10.0) } else { (5.0, 9.0) };
                                    ui.node("dot", Node::DEFAULT.at(2.0, y).w_px(size).h_px(size).look(Look::NONE.fill(ink(view.ink)).radius(size / 2.0)));
                                }
                            };
                            if start.is_some() { ui.row(Node::row().w_px(LIST_INSET).justify(Justify::End), draw); } else { ui.stack(Node::stack().w_px(LIST_INSET), draw); }
                            ui.column(Node::column().w(Size::Grow), |ui| nested(ui, view, item, links));
                        });
                    });
                }
            });
        }
        Block::Code { language, range, marks } => {
            let code = view.text.get(range.clone()).unwrap_or_default();
            let block = ui.column(Node::column().w(Size::Grow).look(Look::NONE.fill(ink(SURFACE))).flags(super::CONTEXT_HIT), |ui| {
                ui.row(Node::row().w(Size::Grow).padding(Edges::new(6.0, 2.0, 6.0, 1.0)).align(Align::Center), |ui| {
                    ui.label(if highlight::known(language) { language } else { "text" }, meta().grow());
                    if copy_button(ui, "Copy code", meta(), 4.0, true) { let _ = ui.request_clipboard_write(code.trim_end_matches('\n')); }
                });
                let offset = links.row_selection.then_some(links.offset + range.start);
                ui.column(Node::column().w(Size::Grow).flags(Flags::SCROLL_X.or(Flags::CLIP)), |ui| {
                    ui.column(Node::column().padding(Edges::new(6.0, 0.0, 6.0, 7.0)), |ui| code_lines(ui, code, marks, code_text().line_height(if phone() { 27.2 } else { 24.0 }), offset, &mut links.copy));
                });
            });
            if links.copy.is_none() { links.copy = super::context_point(ui, &block).map(|point| CopyMenu { point, label: "Copy code", text: code.into(), open: None }); }
        }
        Block::Quote(children) => {
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(QUOTE_INSET)), |ui| nested(ui, View { ink: TEXT2, ..view }, children, links));
        }
        Block::Rule => { ui.node("rule", Node::DEFAULT.w(Size::Grow).h_px(1.0).look(Look::NONE.fill(ink(view.ink)))); }
        Block::Table(rows) => table(ui, view, rows, links),
        Block::SessionCard { node, id, name } => {
            let session = view.store.session(node, id);
            if session.is_none() { ui.label(name, reply_text().weight(650).color(view.ink)); return; }
            let press = session_card(ui, view.store, session, name, view.card);
            if press.clicked { links.route = Some(session_route(node, id)); }
            if let Some(point) = super::context_point(ui, &press.handle) { links.copy = Some(session_copy(point, node, id)); }
        }
    }
}

/// 12 px quiet text on a reply's line height.
pub(super) fn meta() -> Label { kit::META.line_height(if phone() { 22.4 } else { 19.2 }) }

/// The word Copy, quiet until hovered, which reads Copied for a moment after a press.
pub(super) fn copy_button(ui: &mut Ui, name: &'static str, label: Label, pad: f32, shown: bool) -> bool {
    let copied = copied(ui, name);
    let press = kit::press(ui, name, name, FIT.pad_x(pad), &Pressable::DEFAULT.look(&WASH), |ui, state| {
        if shown { ui.label(if copied { "Copied" } else { "Copy" }, if state.hovered { label.color(TEXT) } else { label }); }
    });
    if press.clicked { COPIED.set((press.handle.box_key, ui.now() + 1.5)); }
    press.clicked
}

thread_local!(static COPIED: std::cell::Cell<(i64, f64)> = const { std::cell::Cell::new((0, 0.0)) });

fn copied(ui: &mut Ui, key: &'static str) -> bool {
    let (copied, until) = COPIED.get();
    let left = until - ui.now();
    let on = left > 0.0 && ui.box_of_key(key).is_some_and(|handle| handle.box_key == copied);
    if on { ui.repaint_after(left); }
    on
}

/// A chat as a card that opens it, with its live state.
pub(super) fn session_card(ui: &mut Ui, store: &Store, session: Option<&SessionRow>, name: &str, kind: &str) -> pxui::Response {
    use crate::shell::build_list::{machine_name, project_label};
    let label = session.map(crate::shell::build_list::session_label);
    let title = label.as_ref().map_or(name, |label| label);
    let press = kit::press(ui, "session", title, Node::column().w(Size::Grow).padding(Edges::new(14.0, 2.0, 0.0, 2.0)), &Pressable::DEFAULT.look(&WASH), |ui, _| {
        let label = kit::SMALL.weight(650).line_height(20.0).ellipsis();
        let text = ui.label(title, label);
        underline(ui, &text, label);
        let Some(row) = session else { return };
        let state = match row.conversation_state.as_ref() {
            "needs_you" => "needs you",
            "working" | "starting" => "working",
            _ => "done",
        };
        let chats = store.sessions.iter().filter(|child| child.parent_id == row.id && child.node_id == row.node_id).count();
        let label = kit::META.line_height(20.0);
        ui.row(Node::row().w(Size::Grow), |ui| {
            ui.label_fmt(format_args!("{kind} · "), label.wrap_spaces());
            ui.label(state, if state == "done" { label } else { label.weight(700).color(TEXT) });
            let (project, machine) = (project_label(row), machine_name(store, row));
            match chats {
                0 => ui.label_fmt(format_args!(" · {project} · {machine}"), label.grow().ellipsis()),
                1 => ui.label_fmt(format_args!(" · 1 chat · {project} · {machine}"), label.grow().ellipsis()),
                _ => ui.label_fmt(format_args!(" · {chats} chats · {project} · {machine}"), label.grow().ellipsis()),
            };
        });
    });
    left_bar(ui, &press.handle, 2.0, TEXT, 0.0);
    press
}

// Column widths as CSS lays out an automatic table: as wide as the text where it fits, else shared by what each column could use,
// never under its longest word.
const COLUMNS: usize = 32;

fn table(ui: &mut Ui, view: View<'_>, rows: &[Vec<Vec<Span>>], links: &mut Links) {
    let cell_text = |header: bool| {
        let label = kit::META.color(view.ink).line_height(if phone() { 22.4 } else { 19.2 });
        if header { label.weight(700) } else { label }
    };
    let (mut longest, mut shortest) = ([0.0f32; COLUMNS], [0.0f32; COLUMNS]);
    let columns = rows.iter().map(Vec::len).max().unwrap_or_default().min(COLUMNS);
    let measure = |ui: &mut Ui, words: bool, widths: &mut [f32]| {
        for (i, row) in rows.iter().enumerate() {
            for (cell, widest) in row.iter().zip(widths.iter_mut()) {
                let mut styles = [TextSpan::new(0, 0); SPANS];
                let Some((value, count)) = styled_text(view.text, cell, &mut styles) else { continue };
                let mut text = ui.text_service();
                if words {
                    for word in value.split_whitespace() { *widest = widest.max(text.width(word, cell_text(i == 0), None).unwrap_or_default().ceil() + 16.0); }
                } else {
                    *widest = widest.max(text.measure_spans(value, cell_text(i == 0), None, &styles[..count]).map_or(0.0, |size| size.width.ceil()) + 16.0);
                }
            }
        }
    };
    measure(ui, false, &mut longest);
    let scroll = ui.box_of_key("table").map_or(0.0, |handle| ui.rect(&handle).w);
    let whole: f32 = longest.iter().sum();
    if scroll > 0.0 && whole > scroll {
        measure(ui, true, &mut shortest);
        let least: f32 = shortest.iter().sum();
        let share = ((scroll - least) / (whole - least).max(1.0)).clamp(0.0, 1.0);
        for (width, least) in longest.iter_mut().zip(shortest) { *width = least + (*width - least) * share; }
    }
    let node = ui.node("table", Node::column().w(Size::Grow).flags(Flags::SCROLL_X.or(Flags::CLIP)));
    ui.within(&node, &mut |ui| {
        for (i, row) in rows.iter().enumerate() {
            ui.id(i as u64, |ui| {
                ui.row(Node::row(), |ui| {
                    for (j, width) in longest[..columns].iter().enumerate() {
                        ui.id(j as u64, |ui| {
                            ui.column(Node::column().w_px(*width).padding(Edges::new(0.0, 4.0, 16.0, 4.0)), |ui| {
                                if let Some(cell) = row.get(j) { inline(ui, view, cell, cell_text(i == 0).wrap().grow(), links); }
                            });
                        });
                    }
                });
            });
        }
    });
}

/// Draws `code` with its marked words, a label per run of lines that fits one label's spans. `offset` places it in its row's text.
pub(super) fn code_lines(ui: &mut Ui, code: &str, marks: &[Mark], style: Label, offset: Option<usize>, copy: &mut Option<CopyMenu>) {
    code_pieces(code, marks, &mut |start, piece, spans| {
        ui.id(start as u64, |ui| { spanned(ui, piece, style, spans, offset.map(|offset| offset + start), copy); });
    });
}

/// A label of `text` with styled ranges that can be selected and copied.
pub(super) fn spanned(ui: &mut Ui, text: &str, style: Label, spans: &[TextSpan], offset: Option<usize>, copy: &mut Option<CopyMenu>) -> Handle {
    let node = styled(ui, text, style, spans);
    select_text(ui, text, &node, offset, copy);
    node
}

fn styled(ui: &mut Ui, text: &str, style: Label, spans: &[TextSpan]) -> Handle {
    let node = ui.label(text, style);
    if !spans.is_empty() && ui.text_line_box(&node, text, style, spans).is_err() { let _ = ui.text_spans(&node, text, style, spans); }
    node
}

fn code_pieces(code: &str, marks: &[Mark], visit: &mut dyn FnMut(usize, &str, &[TextSpan])) {
    let code = code.trim_end_matches('\n');
    let (mut start, mut marks) = (0, marks);
    loop {
        // The marks of this piece: all that remain, or the most whole lines whose marks fit.
        let rest = code.len();
        let end = match marks.get(SPANS) {
            None => rest,
            Some(over) => code[start..(over.range.start as usize).min(rest)].rfind('\n').map_or(rest, |at| start + at),
        };
        let count = marks.iter().take_while(|mark| (mark.range.start as usize) < end).count();
        let mut spans = [TextSpan::new(0, 0); SPANS];
        let used = count.min(SPANS);
        for (span, mark) in spans.iter_mut().zip(&marks[..used]) { *span = mark_span(mark, start, end); }
        visit(start, &code[start..end], &spans[..used]);
        if end >= rest { return; }
        // A mark that runs into the next piece, such as a long comment, is styled in both.
        let crossing = marks[..count].last().is_some_and(|mark| mark.range.end as usize > end + 1);
        marks = &marks[count - usize::from(crossing)..];
        start = end + 1;
    }
}

pub(super) fn mark_span(mark: &Mark, start: usize, end: usize) -> TextSpan {
    let clamp = |byte: u32| (byte as usize).clamp(start, end) - start;
    let mut span = TextSpan::new(clamp(mark.range.start) as u32, clamp(mark.range.end) as u32);
    if mark.style & highlight::BOLD != 0 { span = span.weight(700); }
    if mark.style & highlight::QUIET != 0 { span = span.color(ink(TEXT2)); }
    if mark.style & highlight::ITALIC != 0 { span = span.italic(); }
    if mark.style & highlight::DELETED != 0 { span = span.color(ink(DANGER)); }
    span
}

/// The mark of a changed line of "len" bytes; the words that changed stand on "strong".
pub(super) fn diff_span(mark: &Mark, len: usize, strong: pxui::theme::ColorToken) -> TextSpan {
    let span = mark_span(mark, 0, len);
    if mark.style & app_core::conversation::body::CHANGED != 0 { span.background(ink(strong)) } else { span }
}

/// One paragraph as one label, so its links wrap with it. Each link's lines get a pressable laid over them.
fn inline(ui: &mut Ui, view: View<'_>, spans: &[Span], style: Label, links: &mut Links) {
    let Some(first) = spans.first().map(|span| span.range.start) else { return };
    ui.stack(Node::stack().w(Size::Grow), |ui| {
        let mut styles = [TextSpan::new(0, 0); SPANS];
        let Some((value, count)) = styled_text(view.text, spans, &mut styles) else { return };
        let label = spanned(ui, value, style, &styles[..count], links.row_selection.then_some(links.offset + first), &mut links.copy);
        let signal = ui.signal(&label);
        links.clicked |= signal.clicked && signal.press_point == signal.release_point;
        for (i, span) in spans.iter().enumerate() {
            let open = match &span.link {
                Some(Link::Session { node, id }) => view.store.session(node, id).is_some(),
                Some(Link::Web(_)) => true,
                Some(Link::TextFile(_)) => links.files,
                None => false,
            };
            if !open { continue; }
            let mut lines = [Rect::default(); 8];
            let found = ui.label_range_rects(&label, span.range.start - first..span.range.end - first, &mut lines);
            for (at, line) in lines[..found].iter().enumerate() {
                ui.id((i * lines.len() + at) as u64, |ui| link(ui, view.text.get(span.range.clone()).unwrap_or_default(), span.link.as_ref(), *line, at == 0, links));
            }
        }
    });
}

fn link(ui: &mut Ui, caption: &str, target: Option<&Link>, line: Rect, first: bool, links: &mut Links) {
    let node = Node::stack().at(line.x, line.y).w_px(line.w).h_px(line.h);
    let press = ui.pressable("link", node, &Pressable::DEFAULT.look(&States::of(Look::NONE)).tab_stop(first), |ui, state| {
        if state.hovered { ui.request_cursor(pxui::ui::Cursor::Pointer); }
        ui.node("line", Node::DEFAULT.at(0.0, (line.h * 0.8).round()).w_px(line.w).h_px(1.0).look(Look::NONE.fill(ink(if state.hovered || state.focused { TEXT } else { TEXT2 }))));
    });
    if first {
        ui.set_role(&press.handle, Role::Link, pxui::A11yStates::default());
        ui.a11y_name(&press.handle, caption);
    }
    let point = super::context_point(ui, &press.handle);
    if !press.clicked && point.is_none() { return; }
    match target {
        Some(Link::Web(address)) => {
            if press.clicked { links.web = Some(address.clone()); }
            if let Some(point) = point { links.copy = Some(CopyMenu { point, label: "Copy link", text: address.clone(), open: Some(OpenContent::Web) }); }
        }
        Some(Link::TextFile(path)) => {
            if press.clicked { links.file = Some(path.clone()); }
            if let Some(point) = point { links.copy = Some(CopyMenu { point, label: "Copy path", text: path.clone(), open: Some(OpenContent::File) }); }
        }
        Some(Link::Session { node, id }) => {
            if press.clicked { links.route = Some(session_route(node, id)); }
            if let Some(point) = point { links.copy = Some(session_copy(point, node, id)); }
        }
        None => {}
    }
}

fn session_copy(point: Point, node: &str, id: &str) -> CopyMenu {
    CopyMenu { point, label: "Copy link", text: format!("agentpack://sessions/{node}/{id}").into(), open: Some(OpenContent::Session) }
}

fn styled_text<'a>(text: &'a str, spans: &[Span], styles: &mut [TextSpan]) -> Option<(&'a str, usize)> {
    let (first, last) = (spans.first()?, spans.last()?);
    let value = text.get(first.range.start..last.range.end)?;
    let styled = spans.iter().filter(|span| span.flags & (BOLD | CODE | ITALIC | STRIKE) != 0 && !span.range.is_empty());
    let mut count = 0;
    for (inline, span) in styles.iter_mut().zip(styled) {
        *inline = TextSpan::new((span.range.start - first.range.start) as u32, (span.range.end - first.range.start) as u32);
        if span.flags & BOLD != 0 { *inline = inline.weight(700); }
        if span.flags & CODE != 0 { *inline = inline.code(Rgba::token(SURFACE)).size(if phone() { 14.0 } else { 12.0 }); }
        if span.flags & ITALIC != 0 { *inline = inline.italic(); }
        if span.flags & STRIKE != 0 { *inline = inline.strikethrough(); }
        count += 1;
    }
    Some((value, count))
}

pub(super) fn session_route(node: &str, id: &str) -> Route {
    Route::Session { machine: node.into(), id: id.into(), filters: SessionQuery::default() }
}

#[cfg(test)]
#[test]
fn prepared_markdown_renders_and_opens_a_session_card() {
    use pxui::testing;
    let content = Markdown::parse(
        "## **Fixture**\n\n[Related chat](/sessions/desk/session-123)\n\n[Private card](/sessions/other/session-123)\n\nOpen [Private link](/sessions/other/session-456)",
        false,
        false,
    );
    let mut store = Store::default();
    store.sessions.push(app_core::store::SessionRow {
        node_id: "desk".into(), id: "session-123".into(), title: "Related chat".into(), directory: "/work/fixture".into(),
        conversation_state: "working".into(), reachable: true, ..Default::default()
    });
    let mut route = None;
    let mut build = |ui: &mut Ui| {
        let mut links = Links::default();
        draw(ui, &content, &store, "Session", TEXT, &mut links);
        route = links.route.or(route.take());
    };
    let mut ui = crate::doc::frames(2, &mut build);
    assert!(testing::find(&ui, Role::Label, "Fixture").is_some());
    assert!(testing::find(&ui, Role::Label, "working").is_some());
    assert!(testing::find(&ui, Role::Label, " · fixture · desk").is_some());
    assert!(testing::find(&ui, Role::Label, "Private card").is_some());
    assert!(testing::find(&ui, Role::Label, "Open Private link").is_some());
    assert!(testing::find(&ui, Role::Button, "Private card").is_none());
    assert!(testing::find(&ui, Role::Link, "Private link").is_none());
    let card = testing::find(&ui, Role::Button, "Related chat").unwrap();
    testing::click(
        &mut ui,
        f64::from(card.x + card.w / 2.0),
        f64::from(card.y + card.h / 2.0),
        &mut build,
    );
    assert!(
        matches!(route, Some(Route::Session { machine, id, .. }) if &*machine == "desk" && &*id == "session-123")
    );
}

#[test]
fn styled_markdown_copies_a_code_block_through_the_clipboard_request() {
    let markdown = Markdown::parse(
        "*italic* ~~strike~~ and `inline`\n\n```rust\nlet value = 2;\n```",
        false,
        false,
    );
    let mut build = |ui: &mut Ui| {
        draw(ui, &markdown, &Store::default(), "Session", TEXT, &mut Links::default());
    };
    let mut ui = crate::doc::frames(2, &mut build);
    let button = pxui::testing::find(&ui, Role::Button, "Copy code").unwrap();
    pxui::testing::click(
        &mut ui,
        f64::from(button.x + button.w / 2.0),
        f64::from(button.y + button.h / 2.0),
        &mut build,
    );
    assert_eq!(
        ui.clipboard_request().map(str::trim),
        Some("let value = 2;")
    );
}

#[test]
fn chat_markdown_opens_safe_file_links_only_with_a_live_scope() {
    use crate::doc;
    use pxui::testing;
    let markdown = Markdown::parse("[Fixture results](/tmp/results%20today.txt) and [Unsafe](/tmp/../secret.md)", false, true);
    let mut opened = None;
    let passive = doc::frames(2, &mut |ui| { draw(ui, &markdown, &Store::default(), "Session", TEXT, &mut Links::default()); });
    assert!(testing::find(&passive, Role::Link, "Fixture results").is_none());
    let mut build = |ui: &mut Ui| {
        let mut links = Links { files: true, ..Default::default() };
        draw(ui, &markdown, &Store::default(), "Session", TEXT, &mut links);
        if links.file.is_some() { opened = links.file; }
    };
    let mut ui = doc::frames(2, &mut build);
    assert!(testing::find(&ui, Role::Link, "Unsafe").is_none());
    let file = testing::find(&ui, Role::Link, "Fixture results").unwrap();
    let over = pxui::Event::pointer(pxui::Event::POINTER_MOVED, 0, f64::from(file.x + file.w / 2.0), f64::from(file.y + file.h / 2.0));
    testing::frame(&mut ui, &[over], &mut build);
    for _ in 0..3 {
        testing::frame(&mut ui, &[], &mut build);
        assert_eq!((ui.output().platform.has_cursor, ui.output().platform.cursor), (1, 4), "a hand over the link");
    }
    testing::click(&mut ui, f64::from(file.x + file.w / 2.0), f64::from(file.y + file.h / 2.0), &mut build);
    assert_eq!(opened.as_deref(), Some("/tmp/results today.txt"));
}
