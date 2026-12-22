use app_core::conversation::{Kind, Row};
use app_core::markdown::{Block, Link, Markdown, Span, BOLD, CODE, ITALIC, STRIKE};
use app_core::store::Store;
use pxui::ui::{Align, Look, Menu, MenuContext, MenuItem, Node, Size};
use pxui::{Button, Handle, Label, Point, Rgba, TextSpan, Ui};
#[cfg(test)]
use pxui::Role;

use super::REPLY_TEXT;

const CODE_TEXT: Label = Label::MONO.wrap().grow();
const TITLE_TEXT: Label = Label::TITLE.wrap().grow();

#[derive(Clone, Copy, Hash)]
pub enum MarkdownLabel {
    Reply,
    Bold,
    Title,
    Code,
}

impl MarkdownLabel {
    pub const fn style(self) -> Label {
        match self {
            Self::Reply => REPLY_TEXT,
            Self::Bold => REPLY_TEXT.bold(),
            Self::Title => TITLE_TEXT,
            Self::Code => CODE_TEXT,
        }
    }
}

fn heading(level: u8) -> MarkdownLabel {
    if level >= 3 { MarkdownLabel::Bold } else { MarkdownLabel::Title }
}

/// Visit labels whose width is determined by the row, so its worker can prepare them before drawing.
pub fn markdown_labels(markdown: &Markdown, width: f32, background: Rgba,
    mut visit: impl FnMut(&str, MarkdownLabel, f32, &[TextSpan]),
) {
    visit_blocks(&markdown.text, &markdown.blocks, width, background, &mut visit);
}

fn visit_blocks(text: &str, blocks: &[Block], width: f32, background: Rgba,
    visit: &mut dyn FnMut(&str, MarkdownLabel, f32, &[TextSpan]),
) {
    if width <= 0.0 { return; }
    for block in blocks {
        let (spans, style) = match block {
            Block::Paragraph(spans) | Block::Image { alt: spans, .. } => (spans, MarkdownLabel::Reply),
            Block::Heading(level, spans) => (spans, heading(*level)),
            Block::Quote(children) => {
                visit_blocks(text, children, width - 24.0, background, visit);
                continue;
            }
            Block::Code { range, .. } => {
                if let Some(code) = text.get(range.clone()) {
                    visit(code, MarkdownLabel::Code, width - 9.0, &[]);
                }
                continue;
            }
            // Inline links, tables and list bullets can depend on their siblings' measured widths.
            _ => continue,
        };
        let mut styles = [TextSpan::new(0, 0); 256];
        if let Some((value, count)) = styled_text(text, spans, background, &mut styles) {
            visit(value, style, width, &styles[..count]);
        }
    }
}
use crate::{Route, SessionQuery};

#[derive(Default)]
pub(super) struct Links {
    pub route: Option<Route>,
    pub file: Option<Box<str>>,
    pub files: bool,
    pub copy: Option<CopyMenu>,
    pub row_selection: bool,
}

pub(super) struct CopyMenu {
    point: Point,
    label: &'static str,
    pub text: Box<str>,
    pub open: Option<OpenContent>,
}

#[derive(Clone, Copy)]
pub(super) enum OpenContent { Web, Session, File }

impl CopyMenu {
    pub(super) fn draw(&self, ui: &mut Ui) -> Option<bool> {
        let items = [MenuItem::new(self.label), MenuItem::new(if matches!(self.open, Some(OpenContent::File)) { "Open file" } else { "Open link" })];
        let selection = ui.menu("content-context", self.point, &items[..1 + usize::from(self.open.is_some())], &Menu::DEFAULT.context(MenuContext::DEFAULT).name("Content actions"));
        if selection.chosen == Some(0) { let _ = ui.request_clipboard_write(&self.text); }
        selection.chosen.map(|i| i == 1).or(selection.dismissed.then_some(false))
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

pub(super) fn write_row_text(row: &Row, expanded: bool, write: &mut dyn FnMut(&str)) {
    match row.kind {
        Kind::Tool if expanded => {
            if let Some(cell) = &row.cell {
                for (i, piece) in std::iter::once(cell.source.as_ref())
                    .chain([cell.output.as_ref(), cell.result.as_ref(), cell.error.as_ref()])
                    .chain(cell.calls.iter().map(|(_, call)| call.text.as_str()))
                    .filter(|text| !text.is_empty()).enumerate()
                {
                    if i > 0 { write("\n"); }
                    write(piece);
                }
            } else {
                write(&row.text);
            }
        }
        Kind::Tool | Kind::Subagent => {}
        Kind::User | Kind::Thought => write(&row.text),
        _ => write(row.markdown.as_ref().map_or(row.text.as_str(), |markdown| &markdown.text)),
    }
}

pub(super) fn draw(ui: &mut Ui, markdown: &Markdown, store: &Store, card_label: &str, links: &mut Links) {
    blocks(ui, &markdown.text, &markdown.blocks, store, card_label, links);
}

fn blocks(ui: &mut Ui, text: &str, blocks: &[Block], store: &Store, card_label: &str, links: &mut Links) {
    for (i, block) in blocks.iter().enumerate() {
        ui.id(i as u64, |ui| block_view(ui, text, block, store, card_label, links));
    }
}

fn block_view(ui: &mut Ui, text: &str, block: &Block, store: &Store, card_label: &str, links: &mut Links) {
    match block {
        Block::Paragraph(spans) => inline(ui, text, spans, REPLY_TEXT, store, links),
        Block::Heading(level, spans) => {
            inline(ui, text, spans, heading(*level).style(), store, links);
        }
        Block::List(start, items) => {
            ui.column(Node::column().gap(2.0), |ui| {
                for (i, item) in items.iter().enumerate() {
                    ui.id(i as u64, |ui| {
                        ui.row(Node::row().gap(6.0), |ui| {
                            if let Some(start) = start {
                                ui.label_digits(
                                    format_args!("{}.", start.saturating_add(i as u64)),
                                    Label::CAPTION,
                                );
                            } else {
                                ui.label("•", Label::CAPTION);
                            }
                            ui.column(Node::column().w(Size::Grow), |ui| {
                                blocks(ui, text, item, store, card_label, links)
                            });
                        });
                    });
                }
            });
        }
        Block::Code { language, range, .. } => {
            ui.row(Node::row().gap(8.0), |ui| {
                ui.node(
                    "code-rule",
                    Node::DEFAULT.w_px(1.0).align_self(Align::Stretch)
                        .look(Look::NONE.fill(ui.tokens().border())),
                );
                ui.column(Node::column().gap(2.0).w(Size::Grow), |ui| {
                    let code = text.get(range.clone()).unwrap_or_default();
                    ui.row(Node::row().gap(8.0), |ui| {
                        if !language.is_empty() {
                            ui.label(language, Label::CAPTION);
                        }
                        if ui
                            .button("copy-code", "Copy code", &Button::DEFAULT)
                            .clicked
                        {
                            let _ = ui.request_clipboard_write(code);
                        }
                    });
                    if let Some(menu) = copy_label_at(ui, code, CODE_TEXT, "Copy code", links.row_selection.then_some(range.start)) { links.copy = Some(menu); }
                });
            });
        }
        Block::Quote(children) => {
            ui.column(Node::column().pad_x(12.0), |ui| {
                blocks(ui, text, children, store, card_label, links);
            });
        }
        Block::Rule => {
            ui.node(
                "rule",
                Node::DEFAULT
                    .w(Size::Grow)
                    .h_px(1.0)
                    .look(Look::NONE.fill(ui.tokens().border())),
            );
        }
        Block::Table(rows) => {
            ui.column(Node::column().gap(4.0), |ui| {
                for (i, row) in rows.iter().enumerate() {
                    ui.id(i as u64, |ui| {
                        ui.row(Node::row().gap(12.0), |ui| {
                            for (j, cell) in row.iter().enumerate() {
                                ui.id(j as u64, |ui| {
                                    inline(
                                        ui,
                                        text,
                                        cell,
                                        if i == 0 {
                                            REPLY_TEXT.bold()
                                        } else {
                                            REPLY_TEXT
                                        },
                                        store,
                                        links,
                                    )
                                });
                            }
                        });
                    });
                }
            });
        }
        Block::Image { alt, .. } => inline(ui, text, alt, REPLY_TEXT, store, links),
        Block::SessionCard { node, id, name } => {
            if let Some(session) = store.session(node, id) {
                use crate::shell::build_list::{machine_name, project_label};
                ui.column(Node::column().gap(2.0), |ui| {
                    let button = ui.button("session", name, &Button::DEFAULT);
                    if button.clicked {
                        links.route = Some(session_route(node, id));
                    }
                    if let Some(point) = super::context_point(ui, &button.handle) {
                        links.copy = Some(session_copy(point, node, id));
                    }
                    let state = match session.conversation_state.as_ref() {
                        _ if session.archived_at.is_some() || session.closed_at.is_some() => "Read-only",
                        _ if !session.reachable => "Offline",
                        _ if session.ended_at.is_some() => "Exited",
                        "needs_you" => "needs you",
                        "working" => "working",
                        "starting" => "starting",
                        _ => "done",
                    };
                    ui.label_fmt(format_args!("{card_label} · {state} · {} · {}",
                        project_label(session), machine_name(store, session)), Label::CAPTION);
                });
            } else {
                selectable_label(ui, name, REPLY_TEXT, None, &mut links.copy);
            }
        }
    }
}

fn inline(ui: &mut Ui, text: &str, spans: &[Span], style: Label, store: &Store, links: &mut Links) {
    let mut previous = 0;
    let files = links.files;
    let contextual = |span: &Span| visible_session_link(span, store).is_some()
        || matches!(span.link, Some(Link::Web(_))) || (files && matches!(span.link, Some(Link::TextFile(_))));
    if spans.iter().any(contextual) {
        ui.row(Node::row().wrap(), |ui| {
            for (i, span) in spans.iter().enumerate().filter(|(_, span)| contextual(span)) {
                ui.id(i as u64, |ui| {
                    styled(ui, text, &spans[previous..i], style, links.row_selection, &mut links.copy);
                    let caption = text.get(span.range.clone()).unwrap_or_default();
                    let open = visible_session_link(span, store).is_some() || (files && matches!(span.link, Some(Link::TextFile(_))));
                    let handle = if open {
                        let button = ui.button("open-link", caption, &Button::DEFAULT);
                        if button.clicked {
                            if let Some((node, id)) = visible_session_link(span, store) {
                                links.route = Some(session_route(node, id));
                            } else if let Some(Link::TextFile(path)) = &span.link {
                                links.file = Some(path.clone());
                            }
                        }
                        button.handle
                    } else {
                        ui.column(Node::column().flags(super::CONTEXT_HIT), |ui| styled(ui, text, std::slice::from_ref(span), style, links.row_selection, &mut links.copy))
                    };
                    if let Some(point) = super::context_point(ui, &handle) {
                        links.copy = match &span.link {
                            Some(Link::Web(address)) => Some(CopyMenu { point, label: "Copy link", text: address.clone(), open: Some(OpenContent::Web) }),
                            Some(Link::TextFile(path)) => Some(CopyMenu { point, label: "Copy path", text: path.clone(), open: Some(OpenContent::File) }),
                            Some(Link::Session { node, id }) => Some(session_copy(point, node, id)),
                            None => None,
                        };
                    }
                });
                previous = i + 1;
            }
            styled(ui, text, &spans[previous..], style, links.row_selection, &mut links.copy);
        });
    } else {
        styled(ui, text, spans, style, links.row_selection, &mut links.copy);
    }
}

fn session_copy(point: Point, node: &str, id: &str) -> CopyMenu {
    CopyMenu { point, label: "Copy link", text: format!("agentpack://sessions/{node}/{id}").into(), open: Some(OpenContent::Session) }
}

fn visible_session_link<'a>(span: &'a Span, store: &Store) -> Option<(&'a str, &'a str)> {
    let Some(Link::Session { node, id }) = &span.link else { return None };
    store.session(node, id).map(|_| (node.as_ref(), id.as_ref()))
}

fn styled(ui: &mut Ui, text: &str, spans: &[Span], style: Label, row_selection: bool, copy: &mut Option<CopyMenu>) {
    let mut styles = [TextSpan::new(0, 0); 256];
    let Some((value, count)) = styled_text(text, spans, ui.tokens().border(), &mut styles) else { return };
    let node = ui.label(value, style);
    if count != 0 && ui.text_line_box(&node, value, style, &styles[..count]).is_err() {
        let _ = ui.text_spans(&node, value, style, &styles[..count]);
    }
    let offset = spans.first().filter(|_| row_selection).map(|span| span.range.start);
    select_text(ui, value, &node, offset, copy);
}

fn styled_text<'a>(text: &'a str, spans: &[Span], code_background: Rgba, styles: &mut [TextSpan]) -> Option<(&'a str, usize)> {
    let first = spans.first()?;
    let last = spans.last()?;
    let value = text.get(first.range.start..last.range.end)?;
    let mut count = 0;
    for span in spans
        .iter()
        .filter(|span| span.flags & (BOLD | CODE | ITALIC | STRIKE) != 0 && !span.range.is_empty())
        .take(styles.len())
    {
        let mut inline = TextSpan::new(
            (span.range.start - first.range.start) as u32,
            (span.range.end - first.range.start) as u32,
        );
        if span.flags & BOLD != 0 {
            inline = inline.weight(700);
        }
        if span.flags & CODE != 0 {
            inline = inline.code(code_background);
        }
        if span.flags & ITALIC != 0 {
            inline = inline.italic();
        }
        if span.flags & STRIKE != 0 {
            inline = inline.strikethrough();
        }
        styles[count] = inline;
        count += 1;
    }
    Some((value, count))
}

fn session_route(node: &str, id: &str) -> Route {
    Route::Session {
        machine: node.into(),
        id: id.into(),
        filters: SessionQuery::default(),
    }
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
        node_id: "desk".into(), id: "session-123".into(), directory: "/work/fixture".into(),
        conversation_state: "working".into(), reachable: true, ..Default::default()
    });
    let mut route = None;
    let mut build = |ui: &mut Ui| {
        let mut links = Links::default();
        draw(ui, &content, &store, "Session", &mut links);
        route = links.route.or(route.take());
    };
    let mut ui = pxui::doc::frames(2, &mut build);
    assert!(testing::find(&ui, Role::Label, "Fixture").is_some());
    assert!(testing::find(&ui, Role::Label, "Session · working · fixture · desk").is_some());
    assert!(testing::find(&ui, Role::Label, "Private card").is_some());
    assert!(testing::find(&ui, Role::Label, "Open Private link").is_some());
    assert!(testing::find(&ui, Role::Button, "Private card").is_none());
    assert!(testing::find(&ui, Role::Button, "Private link").is_none());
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
    store.sessions[0].reachable = false;
    testing::frame(&mut ui, &[], &mut |ui| { draw(ui, &content, &store, "Session", &mut Links::default()); });
    assert!(testing::find(&ui, Role::Label, "Session · Offline · fixture · desk").is_some());
}

#[test]
fn styled_markdown_copies_a_code_block_through_the_clipboard_request() {
    let markdown = Markdown::parse(
        "*italic* ~~strike~~ and `inline`\n\n```rust\nlet value = 2;\n```",
        false,
        false,
    );
    let mut build = |ui: &mut Ui| {
        draw(ui, &markdown, &Store::default(), "Session", &mut Links::default());
    };
    let mut ui = pxui::doc::frames(2, &mut build);
    let button = pxui::testing::find(&ui, Role::Button, "Copy code").unwrap();
    assert!(ui.layers().flat_map(|layer| layer.instances.iter()).any(|instance| {
        let [x, y, width, height] = instance.rect;
        width == 1.0 && x < button.x && y <= button.y && height > button.h
    }), "a vertical rule spans the code block to the left of the copy control");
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
    use pxui::{doc, testing};
    let markdown = Markdown::parse("[Fixture results](/tmp/results%20today.txt) and [Unsafe](/tmp/../secret.md)", false, true);
    let mut opened = None;
    let passive = doc::frames(2, &mut |ui| { draw(ui, &markdown, &Store::default(), "Session", &mut Links::default()); });
    assert!(testing::find(&passive, Role::Button, "Fixture results").is_none());
    let mut build = |ui: &mut Ui| {
        let mut links = Links { files: true, ..Default::default() };
        draw(ui, &markdown, &Store::default(), "Session", &mut links);
        if links.file.is_some() { opened = links.file; }
    };
    let mut ui = doc::frames(2, &mut build);
    assert!(testing::find(&ui, Role::Button, "Unsafe").is_none());
    let file = testing::find(&ui, Role::Button, "Fixture results").unwrap();
    testing::click(&mut ui, f64::from(file.x + file.w / 2.0), f64::from(file.y + file.h / 2.0), &mut build);
    assert_eq!(opened.as_deref(), Some("/tmp/results today.txt"));
}
