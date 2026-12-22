mod panel;

pub use panel::{PanelFrame, PanelIntent, TerminalPane, chat_panel};

use app_core::terminal::{Cell, GridSize, TermDamage};
use pxui::{
    Event, Handle, KeyCode, Label, Mods, Rect, Rgba, TextSpan, Ui,
    ui::{Flags, Look, Node, Role, Size},
};

const ROW: Label = Label::MONO.size(12.0).line_height(16.0);
const ROW_HEIGHT: f32 = 16.0;
const MAX_ROW_SPANS: usize = 256; // The public text call’s span limit.

pub struct TerminalView {
    rows: Vec<Row>,
    columns: usize,
    cursor: Option<(usize, usize)>,
    cell_width: f32,
    selection: Option<(usize, usize)>,
    marked: String,
    copied: String,
    composing_keys: bool,
}

#[derive(Default)]
struct Row {
    text: String,
    spans: Vec<TextSpan>,
    cell_bytes: Vec<usize>,
    revision: u64,
}

impl Row {
    fn set(&mut self, cells: &[Cell], ink: Rgba, paper: Rgba) {
        self.text.clear();
        self.spans.clear();
        self.cell_bytes.clear();
        let mut run = (false, false);
        let mut start = 0;
        for cell in cells {
            self.cell_bytes.push(self.text.len());
            if cell.wide_spacer {
                continue;
            }
            let style = (cell.bold, cell.inverse);
            let end = self.text.len() as u32;
            if style != run {
                self.push_span(start, end, run, ink, paper);
                (start, run) = (end, style);
            }
            self.text.push(cell.ch);
        }
        self.cell_bytes.push(self.text.len());
        self.push_span(start, self.text.len() as u32, run, ink, paper);
        self.revision = self.revision.wrapping_add(1);
    }

    fn push_span(
        &mut self,
        start: u32,
        end: u32,
        (bold, inverse): (bool, bool),
        ink: Rgba,
        paper: Rgba,
    ) {
        if start == end || (!bold && !inverse) || self.spans.len() == MAX_ROW_SPANS {
            return;
        }
        let mut span = TextSpan::new(start, end);
        if bold {
            span = span.weight(700);
        }
        if inverse {
            span = span.color(paper).background(ink);
        }
        self.spans.push(span);
    }
}

impl TerminalView {
    pub fn new(ui: &mut Ui) -> Result<Self, pxui::Error> {
        let cell_width = ui.text_service().width("M", ROW, None)?;
        Ok(Self {
            rows: Vec::new(),
            columns: 0,
            cursor: None,
            cell_width,
            selection: None,
            marked: String::new(),
            copied: String::new(),
            composing_keys: false,
        })
    }

    pub fn apply(&mut self, ui: &Ui, damage: &TermDamage) {
        let theme = ui.tokens();
        if self.rows.len() != damage.screen_rows || self.columns != damage.columns {
            self.rows.resize_with(damage.screen_rows, Row::default);
            self.columns = damage.columns;
            self.selection = None;
        }
        for (index, cells) in damage.rows() {
            self.rows[index].set(cells, theme.foreground, theme.panel);
        }
        self.cursor = damage.cursor;
    }

    pub fn grid_for(&self, width: f32, height: f32) -> GridSize {
        GridSize::new(
            ((width / self.cell_width) as u16).clamp(2, 1000),
            ((height / ROW_HEIGHT) as u16).clamp(1, 1000),
        )
        .expect("clamped terminal grid")
    }

    fn scroll_cell(&self, x: f32, y: f32) -> (u16, u16) {
        ((x / self.cell_width) as u16, (y / ROW_HEIGHT) as u16)
    }

    pub fn pointer_selection(&self, ui: &Ui, root: &Handle) -> Option<(usize, usize)> {
        let signal = ui.signal(root);
        if self.columns == 0 || self.rows.is_empty() || signal.button != Some(0) {
            return self.selection;
        }
        let rect = ui.rect(root);
        let cell = |(x, y): (f32, f32)| {
            let col = (((x - rect.x) / self.cell_width) as usize).min(self.columns - 1);
            let row = (((y - rect.y) / ROW_HEIGHT) as usize).min(self.rows.len() - 1);
            row * self.columns + col
        };
        if signal.pressed || signal.dragging || signal.released {
            let head = if signal.released {
                signal.release_point
            } else {
                signal.pointer
            };
            return Some((cell(signal.press_point), cell(head)));
        }
        self.selection
    }

    pub fn set_selection(&mut self, selection: Option<(usize, usize)>) -> bool {
        let changed = self.selection != selection;
        self.selection = selection;
        changed
    }

    fn selection_in_row(&self, row: usize) -> Option<(usize, usize)> {
        let (anchor, head) = self.selection?;
        if anchor == head {
            return None;
        }
        let row_start = row * self.columns;
        let low = anchor.min(head).max(row_start);
        let high = anchor
            .max(head)
            .saturating_add(1)
            .min(row_start + self.columns);
        if low >= high {
            return None;
        }
        let bytes = &self.rows[row].cell_bytes;
        if bytes.len() != self.columns + 1 {
            return None;
        }
        let (mut start, mut end) = (low - row_start, high - row_start);
        if start > 0 && bytes[start] == bytes[start + 1] {
            start -= 1;
        }
        if end < self.columns && bytes[end] == bytes[end + 1] {
            end += 1;
        }
        Some((start, end))
    }

    pub fn selected_text(&self, out: &mut String) {
        out.clear();
        let mut first = true;
        for (index, row) in self.rows.iter().enumerate() {
            if let Some((start, end)) = self.selection_in_row(index) {
                if !first {
                    out.push('\n');
                }
                first = false;
                out.push_str(
                    row.text[row.cell_bytes[start]..row.cell_bytes[end]].trim_end_matches(' '),
                );
            }
        }
    }

    fn platform_input(&mut self, ui: &mut Ui, root: &Handle, writable: bool) {
        self.composing_keys = false;
        if !ui.focused(root) {
            self.marked.clear();
            return;
        }
        if clipboard_shortcut(ui, 'c') {
            let mut selected = std::mem::take(&mut self.copied);
            self.selected_text(&mut selected);
            if !selected.is_empty() {
                let _ = ui.request_clipboard_write(&selected);
            }
            self.copied = selected;
        }
        if !writable {
            self.marked.clear();
            return;
        }
        if clipboard_shortcut(ui, 'v') {
            let _ = ui.request_paste();
        }
        self.composing_keys = !self.marked.is_empty();
        for event in ui.signal_keys(root) {
            match event.kind {
                Event::TEXT_EDITING => {
                    self.composing_keys = true;
                    self.marked.clear();
                    self.marked.push_str(pxui::event_text(event));
                }
                Event::TEXT_INPUT => self.marked.clear(),
                _ => {}
            }
        }
        let (col, row) = self.cursor.unwrap_or((0, 0));
        let (x, y) = (col as f32 * self.cell_width, row as f32 * ROW_HEIGHT);
        let _ = ui.request_text_input(root, Rect::new(x, y, self.cell_width, ROW_HEIGHT), 0.0);
        if !self.marked.is_empty() {
            ui.within(root, &mut |ui| {
                let ink = ui.tokens().foreground;
                let paper = ui.tokens().panel;
                let width = self.marked.chars().count() as f32 * self.cell_width;
                let marked = ui.node(
                    "terminal-marked",
                    Node::DEFAULT
                        .at(x, y)
                        .w_px(width)
                        .h_px(ROW_HEIGHT)
                        .look(Look::NONE.fill(paper)),
                );
                let span = TextSpan::new(0, self.marked.len() as u32).underline(ink);
                let _ = ui.text_line_box(&marked, &self.marked, ROW, &[span]);
            });
        }
    }

    pub fn draw(&self, ui: &mut Ui) -> Handle {
        self.draw_fit(ui, false, true)
    }

    fn draw_fit(&self, ui: &mut Ui, fill: bool, read: bool) -> Handle {
        let width = self.columns as f32 * self.cell_width;
        let height = self.rows.len() as f32 * ROW_HEIGHT;
        let root = ui.stack(
            Node::DEFAULT
                .w(if fill { Size::Grow } else { Size::Px(width) })
                .h(if fill { Size::Grow } else { Size::Px(height) })
                .role(Role::Group)
                .flags(Flags::CLICKABLE.or(Flags::FOCUSABLE).or(Flags::KEEP_TAB).or(Flags::SCROLL).or(Flags::CLIP)),
            |ui| {
                for (index, row) in self.rows.iter().enumerate() {
                    ui.view_of(index as u64, &(row.revision, width.to_bits(), read), |ui| {
                        let label = ui.node(
                            "terminal-line",
                            Node::DEFAULT
                                .w(Size::Grow)
                                .h_px(ROW_HEIGHT)
                                .at(0.0, index as f32 * ROW_HEIGHT)
                                .role(if read { Role::Label } else { Role::Unknown }),
                        );
                        let text = if row.spans.is_empty() {
                            row.text.trim_end_matches(' ')
                        } else {
                            &row.text
                        };
                        let _ = ui.text_line_box(&label, text, ROW, &row.spans);
                        if read { ui.a11y_name(&label, text.trim_end_matches(' ')); }
                    });
                    if let Some((start, end)) = self.selection_in_row(index) {
                        let ink = Rgba {
                            a: 72,
                            ..ui.tokens().foreground
                        };
                        ui.id(index as u64, |ui| {
                            ui.node(
                                "terminal-selection",
                                Node::DEFAULT
                                    .at(start as f32 * self.cell_width, index as f32 * ROW_HEIGHT)
                                    .w_px((end - start) as f32 * self.cell_width)
                                    .h_px(ROW_HEIGHT)
                                    .look(Look::NONE.fill(ink)),
                            );
                        });
                    }
                }
                if let Some((col, row)) = self.cursor {
                    let ink = ui.tokens().foreground;
                    ui.node(
                        "terminal-cursor",
                        Node::DEFAULT
                            .w_px(self.cell_width)
                            .h_px(2.0)
                            .at(
                                col as f32 * self.cell_width,
                                (row + 1) as f32 * ROW_HEIGHT - 2.0,
                            )
                            .look(Look::NONE.fill(ink)),
                    );
                }
            },
        );
        ui.a11y_name(&root, "Terminal");
        if ui.signal(&root).pressed {
            ui.focus_box(&root);
        }
        root
    }
}

pub fn clipboard_shortcut(ui: &Ui, key: char) -> bool {
    let modifiers = if ui.platform() == pxui::Platform::Apple {
        Mods::META
    } else {
        Mods::CTRL.with(Mods::SHIFT)
    };
    ui.key_pressed(KeyCode::Char(key), modifiers)
}

pub fn committed_text(event: &Event) -> Option<(&str, bool)> {
    match event.kind {
        Event::TEXT_INPUT => Some((pxui::event_text(event), false)),
        Event::PASTE => Some((pxui::event_text(event), true)),
        _ => None,
    }
}

#[test]
fn terminal_frame_shows_prompt_and_monochrome_attributes() {
    use app_core::terminal::Terminal;

    let mut ui = pxui::doc::frames(1, &mut |_| {});
    let mut screen = TerminalView::new(&mut ui).unwrap();
    let mut term = Terminal::new(GridSize::DEFAULT);
    term.ingest(b"fixture$ \x1b[31;1;7mready\x1b[0m");
    let mut damage = TermDamage::default();
    term.snapshot(&mut damage);
    screen.apply(&ui, &damage);
    assert_eq!(screen.rows[0].spans.len(), 1);
    let span = screen.rows[0].spans[0];
    assert_eq!(span.weight, 700);
    assert_eq!(span.background, ui.tokens().foreground);
    assert_eq!(span.color, ui.tokens().panel);
    pxui::testing::frame(&mut ui, &[], &mut |ui| {
        screen.draw(ui);
    });
    assert!(pxui::testing::find(&ui, Role::Group, "Terminal").is_some());
    assert!(pxui::testing::find(&ui, Role::Label, "fixture$ ready").is_some());
    assert!(screen.set_selection(Some((9, 13))));
    let mut selected = String::new();
    screen.selected_text(&mut selected);
    assert_eq!(selected, "ready");
}

#[test]
fn terminal_selection_copies_full_wide_cells_and_empty_rows() {
    let mut ui = pxui::doc::frames(1, &mut |_| {});
    let mut screen = TerminalView::new(&mut ui).unwrap();
    let size = GridSize::new(8, 4).unwrap();
    let mut term = app_core::terminal::Terminal::new(size);
    term.ingest("\r\n字B".as_bytes());
    let mut damage = TermDamage::default();
    term.snapshot(&mut damage);
    screen.apply(&ui, &damage);
    let mut selected = String::new();
    screen.set_selection(Some((9, 10)));
    screen.selected_text(&mut selected);
    assert_eq!(selected, "字B");
    screen.set_selection(Some((6, 8)));
    screen.selected_text(&mut selected);
    assert_eq!(selected, "\n字");
}

#[test]
fn terminal_requests_native_paste_and_paints_marked_text_at_the_cursor() {
    let mut ui = pxui::doc::frames(1, &mut |_| {});
    let mut terminal = TerminalView::new(&mut ui).unwrap();
    let mut term = app_core::terminal::Terminal::new(GridSize::DEFAULT);
    let mut damage = TermDamage::default();
    term.ingest(b"copy me");
    term.snapshot(&mut damage);
    terminal.apply(&ui, &damage);
    terminal.set_selection(Some((0, 6)));
    let mut build = |ui: &mut Ui| {
        let root = terminal.draw_fit(ui, true, true);
        ui.focus_box(&root);
        terminal.platform_input(ui, &root, true);
    };
    pxui::testing::frame(&mut ui, &[], &mut build);
    assert!(ui.ime().is_some());
    let mut marked = Event::new(Event::TEXT_EDITING);
    marked.text = pxui::Str::from("字");
    let modifier = if ui.platform() == pxui::Platform::Apple {
        input::Key::Meta
    } else {
        input::Key::Ctrl
    };
    let mut events = vec![Event::key(Event::KEY_PRESSED, modifier.code())];
    if modifier == input::Key::Ctrl {
        events.push(Event::key(Event::KEY_PRESSED, input::Key::Shift.code()));
    }
    events.push(Event::key(Event::KEY_PRESSED, 'c' as u32));
    pxui::testing::frame(&mut ui, &events, &mut build);
    assert_eq!(ui.clipboard_request(), Some("copy me"));
    events.clear();
    events.push(Event::key(Event::KEY_RELEASED, 'c' as u32));
    events.push(Event::key(Event::KEY_PRESSED, 'v' as u32));
    events.push(marked);
    pxui::testing::frame(&mut ui, &events, &mut build);
    assert!(ui.paste_requested());
    assert_eq!(terminal.marked, "字");
    assert!(terminal.composing_keys);
}

#[test]
fn terminal_routes_committed_text_and_paste_only() {
    let mut event = Event::new(Event::TEXT_INPUT);
    event.text = pxui::Str::from("é");
    assert_eq!(committed_text(&event), Some(("é", false)));
    event.kind = Event::PASTE;
    assert_eq!(committed_text(&event), Some(("é", true)));
    event.kind = Event::TEXT_EDITING;
    assert_eq!(committed_text(&event), None);
}
