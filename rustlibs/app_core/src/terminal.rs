mod client;
mod keys;
mod wire;
mod worker;

pub use keys::{Key, Modifiers};
pub use wire::TerminalTarget;
pub use worker::TermWorker;

/// The folder a chat's new shell opens in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellPlace {
    #[default]
    Chat,
    Main,
    Home,
}

/// The request body for POST /api/sessions when opening a shell from a chat.
pub fn child_shell_body(chat_id: &str, place: ShellPlace) -> serde_json::Value {
    serde_json::json!({"transport": "shell", "parent_id": chat_id, "place": place})
}

#[test]
fn terminal_child_shell_stays_bound_to_the_chat() {
    let request = child_shell_body("session-fixture", ShellPlace::Chat);
    assert_eq!(request["transport"], "shell");
    assert_eq!(request["parent_id"], "session-fixture");
    assert_eq!(request["place"], "chat");
    assert_eq!(child_shell_body("session-fixture", ShellPlace::Main)["place"], "main");
}

use alacritty_terminal::{
    event::{Event, EventListener},
    grid::{Dimensions, Scroll},
    index::{Column, Point},
    term::{
        cell::{Cell as AlacrittyCell, Flags},
        point_to_viewport, viewport_to_point, Config, Osc52, TermDamage as Damage, TermMode,
    },
    vte::ansi::{Color as AnsiColor, CursorShape, Processor},
    Term,
};
use std::{cell::RefCell, io::Write as _, rc::Rc};

const MAX_SCROLLBACK: usize = 10_000;
const SCROLLBACK_BYTES: usize = 32 << 20;
const FRAME_BYTES: usize = 32 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    cols: u16,
    rows: u16,
}

impl GridSize {
    pub const DEFAULT: Self = Self { cols: 80, rows: 24 };

    pub fn new(cols: u16, rows: u16) -> Option<Self> {
        ((2..=1000).contains(&cols) && (1..=1000).contains(&rows)).then_some(Self { cols, rows })
    }

    fn config(self) -> Config {
        Config {
            scrolling_history: MAX_SCROLLBACK
                .min(SCROLLBACK_BYTES / (self.columns() * size_of::<AlacrittyCell>())),
            osc52: Osc52::Disabled,
            ..Config::default()
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellColor {
    /// The terminal's own text or ground colour.
    #[default]
    Default,
    /// One of the 256 palette colours.
    Index(u8),
    Rgb(u8, u8, u8),
}

impl From<AnsiColor> for CellColor {
    fn from(color: AnsiColor) -> Self {
        match color {
            AnsiColor::Named(name) => u8::try_from(name as usize).ok().filter(|index| *index < 16).map_or(Self::Default, Self::Index),
            AnsiColor::Indexed(index) => Self::Index(index),
            AnsiColor::Spec(rgb) => Self::Rgb(rgb.r, rgb.g, rgb.b),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub ink: CellColor,
    pub paper: CellColor,
    pub bold: bool,
    pub dim: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wide_spacer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalError {
    InvalidTarget,
    Connect,
    SignedOut,
    NeedsUpdate,
    Unavailable,
    Protocol,
    InputFull,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalStatus {
    #[default]
    Connecting,
    Reconnecting,
    ReadOnly,
    Ready,
    Exited,
    Failed(TerminalError),
}

#[derive(Default)]
pub struct TermDamage {
    pub id: u64,
    pub columns: usize,
    pub screen_rows: usize,
    pub cursor: Option<(usize, usize)>,
    pub status: TerminalStatus,
    rows: Vec<usize>,
    cells: Vec<Cell>,
}

impl TermDamage {
    pub fn rows(&self) -> impl Iterator<Item = (usize, &[Cell])> + '_ {
        self.rows
            .iter()
            .copied()
            .zip(self.cells.chunks(self.columns.max(1)))
    }
}

#[derive(Clone, Default)]
struct Replies(Rc<RefCell<Vec<u8>>>);

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            let mut pending = self.0.borrow_mut();
            if text.len() <= FRAME_BYTES - pending.len() {
                pending.extend_from_slice(text.as_bytes());
            }
        }
    }
}

pub struct Terminal {
    term: Term<Replies>,
    parser: Processor,
    replies: Replies,
    size: GridSize,
}

impl Terminal {
    pub fn new(size: GridSize) -> Self {
        let replies = Replies::default();
        Self {
            term: Term::new(size.config(), &size, replies.clone()),
            replies,
            parser: Processor::new(),
            size,
        }
    }

    pub fn ingest(&mut self, data: &[u8]) {
        self.parser.advance(&mut self.term, data);
    }

    fn resize(&mut self, size: GridSize) {
        if size != self.size {
            self.term.set_options(size.config());
            self.term.resize(size);
            self.size = size;
        }
    }

    fn scroll(&mut self, scroll: Scroll) -> bool {
        let before = self.term.grid().display_offset();
        self.term.scroll_display(scroll);
        self.term.grid().display_offset() != before
    }

    fn wheel(&mut self, lines: i32, (col, row): (u16, u16), mods: Modifiers, writable: bool, out: &mut Vec<u8>) -> bool {
        let mode = *self.term.mode();
        let repeats = lines.unsigned_abs().min(1000);
        if lines == 0 {
            return false;
        }
        if writable && !mods.shift && mode.intersects(TermMode::MOUSE_MODE) {
            let button = (if lines > 0 { 64 } else { 65 }) + 8 * u8::from(mods.alt) + 16 * u8::from(mods.ctrl);
            let col = col.min(self.size.cols - 1) + 1;
            let row = row.min(self.size.rows - 1) + 1;
            let start = out.len();
            if mode.contains(TermMode::SGR_MOUSE) {
                let _ = write!(out, "\x1b[<{button};{col};{row}M");
            } else {
                let utf8 = mode.contains(TermMode::UTF8_MOUSE);
                let limit = if utf8 { 2015 } else { 223 };
                if col > limit || row > limit {
                    return false;
                }
                out.extend_from_slice(&[0x1b, b'[', b'M', button + 32]);
                for position in [col + 32, row + 32] {
                    if utf8 {
                        out.extend_from_slice(char::from_u32(u32::from(position)).unwrap().encode_utf8(&mut [0; 4]).as_bytes());
                    } else {
                        out.push(position as u8);
                    }
                }
            }
            let end = out.len();
            for _ in 1..repeats {
                out.extend_from_within(start..end);
            }
        } else if mode.contains(TermMode::ALT_SCREEN) {
            if writable && !mods.shift && mode.contains(TermMode::ALTERNATE_SCROLL) {
                let arrow = if lines > 0 { b"\x1bOA" } else { b"\x1bOB" };
                for _ in 0..repeats {
                    out.extend_from_slice(arrow);
                }
            }
        } else {
            return self.scroll(Scroll::Delta(lines));
        }
        false
    }

    pub fn snapshot(&mut self, into: &mut TermDamage) {
        self.copy_damage(into);
        self.term.reset_damage();
    }

    fn copy_damage(&mut self, into: &mut TermDamage) {
        into.columns = self.size.columns();
        into.screen_rows = self.size.screen_lines();
        into.rows.clear();
        into.rows.reserve(into.screen_rows);
        into.cells.clear();
        into.cells.reserve(into.screen_rows * into.columns);
        match self.term.damage() {
            Damage::Full => into.rows.extend(0..into.screen_rows),
            Damage::Partial(damage) => into.rows.extend(damage.map(|row| row.line)),
        }
        let content = self.term.renderable_content();
        into.cursor = (content.cursor.shape != CursorShape::Hidden)
            .then(|| point_to_viewport(content.display_offset, content.cursor.point))
            .flatten()
            .filter(|cursor| cursor.line < into.screen_rows)
            .map(|cursor| (cursor.column.0, cursor.line));
        let grid = self.term.grid();
        for &row in &into.rows {
            let line = viewport_to_point(content.display_offset, Point::new(row, Column(0))).line;
            for col in 0..into.columns {
                let c = &grid[line][Column(col)];
                into.cells.push(Cell {
                    ch: if c.flags.contains(Flags::HIDDEN) {
                        ' '
                    } else {
                        c.c
                    },
                    ink: c.fg.into(),
                    paper: c.bg.into(),
                    bold: c.flags.contains(Flags::BOLD),
                    dim: c.flags.contains(Flags::DIM),
                    underline: c.flags.intersects(Flags::ALL_UNDERLINES),
                    inverse: c.flags.contains(Flags::INVERSE),
                    wide_spacer: c.flags.contains(Flags::WIDE_CHAR_SPACER),
                });
            }
        }
    }

    fn encode_key(&self, key: Key, mods: Modifiers, out: &mut Vec<u8>) {
        keys::encode(
            key,
            mods,
            self.term.mode().contains(TermMode::APP_CURSOR),
            out,
        );
    }

    fn encode_paste(&self, bytes: &[u8], out: &mut Vec<u8>) {
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            out.extend_from_slice(b"\x1b[200~");
            out.extend(
                bytes
                    .iter()
                    .copied()
                    .filter(|b| !matches!(b, b'\x1b' | b'\x03')),
            );
            out.extend_from_slice(b"\x1b[201~");
        } else {
            let mut last_cr = false;
            for &byte in bytes {
                if byte != b'\n' || !last_cr {
                    out.push(if byte == b'\n' { b'\r' } else { byte });
                }
                last_cr = byte == b'\r';
            }
        }
    }

    fn take_replies(&self, out: &mut Vec<u8>) {
        let mut replies = self.replies.0.borrow_mut();
        out.extend_from_slice(&replies);
        replies.clear();
    }
}

#[test]
fn terminal_5000_single_bytes_match_a_batch() {
    let input = b"\x1b[H\x1b[2J\xc3\xa9\xe7\x95\x8c\x1b[1;7mX\x1b[0m\r\n1234567\r\n";
    let mut bytes = vec![b' '; 5000 - input.len()];
    bytes.extend_from_slice(input);
    let mut small = Terminal::new(GridSize::DEFAULT);
    let mut batch = Terminal::new(GridSize::DEFAULT);
    for byte in &bytes {
        small.ingest(std::slice::from_ref(byte));
    }
    batch.ingest(&bytes);
    let mut a = TermDamage::default();
    let mut b = TermDamage::default();
    small.snapshot(&mut a);
    batch.snapshot(&mut b);
    assert!(a.rows().eq(b.rows()) && a.cursor == b.cursor);
    assert!(a.rows().next().unwrap().1[0].ch == 'é');
}

#[test]
fn terminal_paste_framing_keeps_embedded_escapes_out() {
    let mut term = Terminal::new(GridSize::DEFAULT);
    let mut out = Vec::new();
    term.encode_paste(b"first\r\nsecond\n", &mut out);
    assert!(out == b"first\rsecond\r");
    out.clear();
    term.ingest(b"\x1b[?2004h");
    term.encode_paste(b"first\x1b[201~\nsecond", &mut out);
    assert!(out == b"\x1b[200~first[201~\nsecond\x1b[201~");
}

#[test]
fn terminal_wheel_reaches_all_10000_lines_and_respects_full_screen_modes() {
    let mut term = Terminal::new(GridSize::DEFAULT);
    term.ingest(b"discarded\r\noldest\r\n");
    term.ingest(&b"history\r\n".repeat(10_022));
    term.ingest(b"live");
    let mut out = Vec::new();
    let mods = Modifiers::default();
    assert!(term.wheel(10_000, (2, 3), mods, true, &mut out));
    assert_eq!(term.term.grid().display_offset(), 10_000);
    let mut damage = TermDamage::default();
    term.snapshot(&mut damage);
    assert!(damage.rows().next().unwrap().1.iter().take(6).map(|c| c.ch).eq("oldest".chars()));
    assert!(term.scroll(Scroll::Bottom));
    assert!(out.is_empty());

    term.ingest(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
    assert!(!term.wheel(1, (2, 3), mods, true, &mut out));
    assert_eq!(out, b"\x1b[<64;3;4M");
    out.clear();
    term.ingest(b"\x1b[?1000l");
    assert!(!term.wheel(-2, (2, 3), mods, true, &mut out));
    assert_eq!(out, b"\x1bOB\x1bOB");
    out.clear();
    term.ingest(b"\x1b[?1007l");
    assert!(!term.wheel(1, (2, 3), mods, true, &mut out));
    assert!(out.is_empty());
}
