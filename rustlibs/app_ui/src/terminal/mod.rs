mod panel;

pub(crate) use panel::{Asked, Host};
pub use panel::{PanelIntent, TerminalPane};

use crate::kit;
use app_core::terminal::{Cell, CellColor, GridSize, TermDamage};
use pxui::{
    Event, Handle, KeyCode, Label, Mods, Rect, Rgba, TextSpan, Ui,
    ui::{Flags, Look, Node, Role, Size},
};

const MAX_ROW_SPANS: usize = 256; // The public text call’s span limit.
const PANEL_FONT: f32 = 12.0;
/// The size "100%" stands for.
const BASE_FONT: f32 = 13.0;
const FONTS: std::ops::RangeInclusive<f32> = 6.0..=32.0;
/// Fit never zooms past this; only a chosen zoom does.
const MAX_FIT: f32 = 16.0;

fn mono(size: f32) -> Label { Label::BODY.size(size).font(kit::MONO) }

// The width and height of one character cell.
fn cell(ui: &mut Ui, size: f32) -> (f32, f32) {
    let label = mono(size).line_height(0.0);
    let text = ui.text_service().measure("WWWWWWWWWWWWWWWW", label, None).expect("the terminal font is loaded");
    // As a browser lines up Menlo and DejaVu Sans Mono: the parts over and under the baseline, each rounded.
    (text.width / 16.0, (size * 0.928).round() + (size * 0.236).round())
}

// Text, ground and the sixteen named colours, as the web's xterm theme has them; its dark ones are xterm's own.
struct Palette {
    ink: u32,
    paper: u32,
    named: [u32; 16],
}

const LIGHT: Palette = Palette {
    ink: 0x202124,
    paper: 0xffffff,
    named: [
        0x202124, 0xa31515, 0x116329, 0x7d4e00, 0x0550ae, 0x8250df, 0x006b75, 0xd0d7de,
        0x57606a, 0xcf222e, 0x1a7f37, 0x9a6700, 0x0969da, 0xa475f9, 0x007c8a, 0xffffff,
    ],
};
const DARK: Palette = Palette {
    ink: 0xe6e8ed,
    paper: 0x171b22,
    named: [
        0x2e3436, 0xcc0000, 0x4e9a06, 0xc4a000, 0x3465a4, 0x75507b, 0x06989a, 0xd3d7cf,
        0x555753, 0xef2929, 0x8ae234, 0xfce94f, 0x729fcf, 0xad7fa8, 0x34e2e2, 0xeeeeec,
    ],
};

const fn hex(color: u32) -> Rgba { Rgba::rgb((color >> 16) as u8, (color >> 8) as u8, color as u8) }

impl Palette {
    const fn of(dark: bool) -> &'static Self { if dark { &DARK } else { &LIGHT } }

    fn color(&self, color: CellColor) -> Option<Rgba> {
        let step = |level: u8| if level == 0 { 0 } else { 55 + level * 40 };
        Some(match color {
            CellColor::Default => return None,
            CellColor::Rgb(r, g, b) => Rgba::rgb(r, g, b),
            CellColor::Index(index @ 0..=15) => hex(self.named[index as usize]),
            CellColor::Index(index @ 16..=231) => Rgba::rgb(step((index - 16) / 36), step((index - 16) / 6 % 6), step((index - 16) % 6)),
            CellColor::Index(index) => { let gray = 8 + (index - 232) * 10; Rgba::rgb(gray, gray, gray) }
        })
    }
}

pub struct TerminalView {
    rows: Vec<Row>,
    columns: usize,
    cursor: Option<(usize, usize)>,
    dark: bool,
    font: f32,
    cell: (f32, f32),
    /// The stage and grid the fitted size was found for, with that size.
    fitted: Option<([f32; 2], [usize; 2], f32)>,
    selection: Option<(usize, usize)>,
    marked: String,
    copied: String,
    composing_keys: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Style {
    ink: CellColor,
    paper: CellColor,
    bold: bool,
    dim: bool,
    underline: bool,
    inverse: bool,
}

#[derive(Default)]
struct Row {
    text: String,
    runs: Vec<(u32, u32, Style)>,
    spans: Vec<TextSpan>,
    cell_bytes: Vec<usize>,
    revision: u64,
}

impl Row {
    fn set(&mut self, cells: &[Cell], dark: bool) {
        self.text.clear();
        self.runs.clear();
        self.cell_bytes.clear();
        for cell in cells {
            self.cell_bytes.push(self.text.len());
            if cell.wide_spacer { continue; }
            let style = Style { ink: cell.ink, paper: cell.paper, bold: cell.bold, dim: cell.dim, underline: cell.underline, inverse: cell.inverse };
            let start = self.text.len() as u32;
            self.text.push(cell.ch);
            let end = self.text.len() as u32;
            if let Some((_, last, _)) = self.runs.last_mut().filter(|(_, last, run)| *run == style && *last == start) {
                *last = end;
            } else if style != Style::default() && self.runs.len() < MAX_ROW_SPANS {
                self.runs.push((start, end, style));
            }
        }
        self.cell_bytes.push(self.text.len());
        self.paint(dark);
    }

    // Turns the runs into spans of the theme's colours.
    fn paint(&mut self, dark: bool) {
        let palette = Palette::of(dark);
        self.spans.clear();
        self.spans.extend(self.runs.iter().map(|&(start, end, style)| {
            let ink = match style.ink {
                // Bold text takes the bright half of the named colours, as xterm draws it.
                CellColor::Index(index @ 0..=7) if style.bold => CellColor::Index(index + 8),
                color => color,
            };
            let (mut ink, mut paper) = (palette.color(ink), palette.color(style.paper));
            if style.inverse { (ink, paper) = (Some(paper.unwrap_or(hex(palette.paper))), Some(ink.unwrap_or(hex(palette.ink)))); }
            if style.dim { ink = Some(ink.unwrap_or(hex(palette.ink)).with_alpha(128)); }
            let mut span = TextSpan::new(start, end);
            if style.bold { span = span.weight(700); }
            if let Some(ink) = ink { span = span.color(ink); }
            if let Some(paper) = paper { span = span.background(paper); }
            if style.underline { span = span.underline(ink.unwrap_or(hex(palette.ink))); }
            span
        }));
        self.revision = self.revision.wrapping_add(1);
    }
}

impl TerminalView {
    pub fn new(ui: &mut Ui) -> Result<Self, pxui::Error> {
        Ok(Self {
            rows: Vec::new(),
            columns: 0,
            cursor: None,
            dark: ui.tokens().dark,
            font: PANEL_FONT,
            cell: cell(ui, PANEL_FONT),
            fitted: None,
            selection: None,
            marked: String::new(),
            copied: String::new(),
            composing_keys: false,
        })
    }

    pub fn apply(&mut self, damage: &TermDamage) {
        if self.rows.len() != damage.screen_rows || self.columns != damage.columns {
            self.rows.resize_with(damage.screen_rows, Row::default);
            self.columns = damage.columns;
            self.selection = None;
        }
        for (index, cells) in damage.rows() {
            self.rows[index].set(cells, self.dark);
        }
        self.cursor = damage.cursor;
    }

    // Follows the theme and takes "font" as the text size.
    fn prepare(&mut self, ui: &mut Ui, font: f32) {
        let dark = ui.tokens().dark;
        if self.dark != dark {
            self.dark = dark;
            for row in &mut self.rows { row.paint(dark); }
        }
        if self.font != font {
            self.font = font;
            self.cell = cell(ui, font);
        }
    }

    // The largest quarter point at which the whole grid shows in the stage.
    fn fit(&mut self, ui: &mut Ui, stage: [f32; 2], floor: f32) -> f32 {
        let grid = [self.columns, self.rows.len()];
        if let Some((_, _, size)) = self.fitted.filter(|(old, of, _)| *old == stage && *of == grid) { return size; }
        let mut size = MAX_FIT;
        while size > floor {
            let (w, h) = cell(ui, size);
            if w * grid[0] as f32 <= stage[0] && h * grid[1] as f32 <= stage[1] { break; }
            size -= 0.25;
        }
        self.fitted = Some((stage, grid, size));
        size
    }

    pub fn grid_for(&self, width: f32, height: f32) -> GridSize {
        GridSize::new(
            ((width / self.cell.0) as u16).clamp(2, 1000),
            ((height / self.cell.1) as u16).clamp(1, 1000),
        )
        .expect("clamped terminal grid")
    }

    fn scroll_cell(&self, x: f32, y: f32) -> (u16, u16) {
        ((x / self.cell.0) as u16, (y / self.cell.1) as u16)
    }

    pub fn pointer_selection(&self, ui: &Ui, root: &Handle) -> Option<(usize, usize)> {
        let signal = ui.signal(root);
        if self.columns == 0 || self.rows.is_empty() || signal.button != Some(0) {
            return self.selection;
        }
        let rect = ui.rect(root);
        let cell = |(x, y): (f32, f32)| {
            let col = (((x - rect.x) / self.cell.0) as usize).min(self.columns - 1);
            let row = (((y - rect.y) / self.cell.1) as usize).min(self.rows.len() - 1);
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
        let (x, y) = (col as f32 * self.cell.0, row as f32 * self.cell.1);
        let _ = ui.request_text_input(root, Rect::new(x, y, self.cell.0, self.cell.1), 0.0);
        if !self.marked.is_empty() {
            ui.within(root, &mut |ui| {
                let (ink, paper) = self.inks();
                let width = self.marked.chars().count() as f32 * self.cell.0;
                let marked = ui.node(
                    "terminal-marked",
                    Node::DEFAULT
                        .at(x, y)
                        .w_px(width)
                        .h_px(self.cell.1)
                        .look(Look::NONE.fill(paper).text(ink)),
                );
                let span = TextSpan::new(0, self.marked.len() as u32).underline(ink);
                let _ = ui.text_line_box(&marked, &self.marked, mono(self.font).line_height(self.cell.1), &[span]);
            });
        }
    }

    fn inks(&self) -> (Rgba, Rgba) { let palette = Palette::of(self.dark); (hex(palette.ink), hex(palette.paper)) }

    /// The screen in the space its parent leaves.
    pub fn draw(&self, ui: &mut Ui) -> Handle { self.draw_lines(ui, true) }

    // `read` is off when its lines stay out of a screen reader's way.
    fn draw_lines(&self, ui: &mut Ui, read: bool) -> Handle {
        let (w, h) = self.cell;
        let (ink, paper) = self.inks();
        let label = mono(self.font).line_height(h);
        let node = Node::stack().w(Size::Grow).h(Size::Grow).role(Role::Group)
            .flags(Flags::CLICKABLE.or(Flags::FOCUSABLE).or(Flags::KEEP_TAB).or(Flags::SCROLL).or(Flags::CLIP));
        let root = ui.stack(node, |ui| {
            ui.column(Node::column().w(Size::Grow).look(Look::NONE.fill(paper)), |ui| {
                for (index, row) in self.rows.iter().enumerate() {
                    ui.view_of(index as u64, &(row.revision, self.font.to_bits(), self.dark, read), |ui| {
                        let line = ui.node("terminal-line", Node::DEFAULT.w(Size::Grow).h_px(h).look(Look::NONE.text(ink)).role(if read { Role::Label } else { Role::Unknown }));
                        let text = if row.spans.is_empty() { row.text.trim_end_matches(' ') } else { &row.text };
                        let _ = ui.text_line_box(&line, text, label, &row.spans);
                        if read { ui.a11y_name(&line, text.trim_end_matches(' ')); }
                    });
                }
            });
            for index in 0..self.rows.len() {
                let Some((start, end)) = self.selection_in_row(index) else { continue };
                let wash = if self.dark { Rgba::rgba(255, 255, 255, 64) } else { Rgba::rgba(9, 105, 218, 64) };
                ui.id(index as u64, |ui| {
                    ui.node("terminal-selection", Node::DEFAULT.at(start as f32 * w, index as f32 * h).w_px((end - start) as f32 * w).h_px(h).look(Look::NONE.fill(wash)));
                });
            }
        });
        if let Some((col, row)) = self.cursor.filter(|(_, row)| *row < self.rows.len()) {
            let focused = ui.focused(&root);
            let look = if focused { Look::NONE.fill(ink) } else { Look::NONE.border(ink, 1.0) };
            ui.within(&root, &mut |ui| {
                let block = ui.node("terminal-cursor", Node::DEFAULT.at(col as f32 * w, row as f32 * h).w_px(w).h_px(h).look(look));
                let row = &self.rows[row];
                let under = row.cell_bytes.get(col..col + 2).map_or("", |bytes| &row.text[bytes[0]..bytes[1]]);
                if focused && !under.trim().is_empty() {
                    let span = TextSpan::new(0, under.len() as u32).color(paper);
                    let _ = ui.text_line_box(&block, under, label, &[span]);
                }
            });
        }
        ui.a11y_name(&root, "Terminal");
        if ui.signal(&root).pressed { ui.focus_box(&root); }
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
fn terminal_frame_shows_prompt_and_colours() {
    use app_core::terminal::Terminal;

    let mut ui = crate::doc::frames(1, &mut |_| {});
    let mut screen = TerminalView::new(&mut ui).unwrap();
    let mut term = Terminal::new(GridSize::DEFAULT);
    term.ingest(b"fixture$ \x1b[31;1;7mready\x1b[0m");
    let mut damage = TermDamage::default();
    term.snapshot(&mut damage);
    screen.apply(&damage);
    assert_eq!(screen.rows[0].spans.len(), 1);
    let span = screen.rows[0].spans[0];
    assert_eq!(span.weight, 700);
    // Bold red turns bright, and inverse puts it behind the paper's colour.
    assert_eq!((span.background, span.color), (hex(LIGHT.named[9]), hex(LIGHT.paper)));
    term.ingest(b"\r\n\x1b[38;5;196mred\x1b[38;2;1;2;3mown\x1b[2;4m!");
    term.snapshot(&mut damage);
    screen.apply(&damage);
    let spans = &screen.rows[1].spans;
    assert_eq!([spans[0].color, spans[1].color], [Rgba::rgb(255, 0, 0), Rgba::rgb(1, 2, 3)]);
    assert_eq!((spans[2].color, spans[2].underline.a), (Rgba::rgba(1, 2, 3, 128), 128));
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
    let mut ui = crate::doc::frames(1, &mut |_| {});
    let mut screen = TerminalView::new(&mut ui).unwrap();
    let size = GridSize::new(8, 4).unwrap();
    let mut term = app_core::terminal::Terminal::new(size);
    term.ingest("\r\n字B".as_bytes());
    let mut damage = TermDamage::default();
    term.snapshot(&mut damage);
    screen.apply(&damage);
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
    let mut ui = crate::doc::frames(1, &mut |_| {});
    let mut terminal = TerminalView::new(&mut ui).unwrap();
    let mut term = app_core::terminal::Terminal::new(GridSize::DEFAULT);
    let mut damage = TermDamage::default();
    term.ingest(b"copy me");
    term.snapshot(&mut damage);
    terminal.apply(&damage);
    terminal.set_selection(Some((0, 6)));
    let mut build = |ui: &mut Ui| {
        let root = terminal.draw(ui);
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
