//! The transcript of a live chat, laid out as the web's thread-view.tsx: messages with room around them, one line per turn's work,
//! helpers as cards.
use app_core::conversation::tools::{Full, Loaded};
use app_core::conversation::{Extra, Helper, Kind, MarkdownBand, PREWARM_ROWS_PER_EDGE, Retry, Row, Sender, Turn};
use app_core::store::{Request, Store};
use pxui::images::Images;
use pxui::ui::{Align, Justify, MenuItem, Node, SectionList, SectionPart, Size};
use pxui::geom::Edges;
use pxui::theme::Look;
use pxui::{Flags, Handle, ImageStyle, Label, Point, Pressable, Ui};

use super::work::{self, Folds, Scope};
use super::{markdown, panels, reply_text, END_LINE, END_TOLERANCE, ROW_ESTIMATE};
use crate::motion::{self, Move};
use crate::kit::{self, ink, left_bar, phone, word, BODY, CTL, FIT, MEASURE, META, ORIGIN, ROW, ROW_LIST, WASH};
use crate::theme::{DANGER, SURFACE, TEXT, TEXT2};
use crate::{Route, SessionQuery};

/// Room under the last row.
const TRAIL: f32 = 16.0;

pub enum MessageAction {
    Quote(Box<str>),
    Fork,
    Retry { text: Box<str>, files: Option<Box<app_core::prompt::RecordedFiles>>, /** The turn under way ends first. */ stop: bool },
    Stop,
    StopHelper(Box<str>),
    HelperPermission { request_id: Box<str>, option_id: Box<str> },
    ChangeModel,
    /// A new chat in this chat's project.
    NewChat,
    /// The agent did not start: again, from the preparation this trace names if any.
    Start(Option<Box<str>>),
}

/// One row of the list.
struct Entry {
    id: u64,
    body: Body,
}

enum Body {
    Row(usize),
    /// The brief of the subagent on screen.
    Task(usize),
    /// Helpers that started side by side.
    Cards(Vec<usize>),
    /// Everything the agent did in one turn, where its first step happened.
    Work(Box<Work>),
}

struct Work {
    steps: Vec<usize>,
    /// When the reply right after the last step began.
    reply: i64,
    stamp: u64,
    line: Box<str>,
    failed: usize,
}

/// What a frame draws the transcript from.
struct Source<'a> {
    earlier: &'a [Row],
    rows: &'a [Row],
    images: &'a Images,
    store: &'a Store,
    sub: Option<(&'a str, &'a str, &'a SessionQuery)>,
    /// The chat's machine can be asked for files.
    files: bool,
    approvals: Option<&'a Approval<'a>>,
}

impl<'a> Source<'a> {
    fn approval(&self, subagent: &str) -> Option<&'a Request> {
        self.approvals.and_then(|approval| approval(subagent))
    }

    fn running(&self, row: &Row) -> bool { self.sub.map_or_else(|| helper(row).is_some_and(|helper| !helper.idle), |(node, ..)| helper_running(row, self.store, node)) }

    fn at(&self, i: usize) -> &'a Row { self.earlier.get(i).unwrap_or_else(|| &self.rows[i - self.earlier.len()]) }
}

pub type Approval<'a> = dyn Fn(&str) -> Option<&'a Request> + 'a;

/// What scrolls with the transcript but is not part of it.
#[derive(Default)]
pub struct Around<'a> {
    /// The line above the first row that offers earlier history.
    pub earlier: Option<&'a mut dyn FnMut(&mut Ui)>,
    /// What the agent needs before it goes on, after the last row.
    pub card: Option<&'a mut dyn FnMut(&mut Ui)>,
    /// Messages still on their way, after the last row.
    pub sending: Option<&'a mut dyn FnMut(&mut Ui)>,
    /// What a thread of agents draws above a row. Returns whether the row itself follows.
    pub row: Option<&'a mut dyn FnMut(&mut Ui, u64) -> bool>,
    /// The model in use, when the chat has a choice of them.
    pub model: Option<&'a str>,
    pub approvals: Option<&'a Approval<'a>>,
}

/// A message on its way, which looks as it will once recorded.
pub fn sent_message<'a>(ui: &mut Ui, text: &str, mut files: impl Iterator<Item = &'a str>) {
    motion::sent(ui, |ui| {
        let bar = ui.column(Node::column().w(Size::Grow).gap(8.0).padding(Edges::ZERO.l(19.0)), |ui| {
            for name in &mut files { chip(ui, name); }
            if !text.is_empty() { ui.label(text, user_text()); }
        });
        left_bar(ui, &bar, 3.0, TEXT, 0.0);
    });
}

fn user_text() -> Label { BODY.weight(600).line_height(if phone() { 26.35 } else { 21.7 }).wrap().grow() }

fn chip(ui: &mut Ui, name: &str) {
    ui.row(FIT.min_h(*CTL).pad_x(12.0).align(Align::Center).look(Look::NONE.fill(ink(SURFACE))), |ui| { ui.label(name, META.color(TEXT).ellipsis()); });
}

pub struct LiveRows {
    list: Option<Handle>,
    mounted: std::ops::Range<usize>,
    viewport_height: f32,
    warmed: Option<(std::ops::Range<usize>, f32)>,
    tail: Option<Handle>,
    width: f32,
    follow: bool,
    reveal: bool,
    /// Where the list stood in the last frame, and whether it follows the end without having reached it.
    offset: f32,
    short: bool,
    helpers: Option<usize>,
    earliest: Option<u64>,
    prepended: usize,
    indexed: Option<(usize, usize)>,
    selection_revision: u64,
    subagent: String,
    entries: Vec<Entry>,
    /// The entry that collects this turn's work, and the row indexed last.
    turn: Option<usize>,
    last: Option<usize>,
    last_reply: Option<u64>,
    folds: Folds,
    redraw: bool,
    preview: Option<(u64, usize)>,
    /// The size of each picture shown so far: it keeps its room while its pixels are not held.
    pictures: std::collections::HashMap<Box<str>, (u32, u32)>,
    file: Option<Box<str>>,
    action_menu: Option<(u64, Point)>,
    /// The row the open menu is about.
    menu_row: u64,
    /// The menu of the room around the messages.
    pane_menu: Option<Point>,
    /// The reply whose actions hold the keyboard.
    focused: Option<u64>,
    content_menu: Option<markdown::CopyMenu>,
    external_link: Option<Box<str>>,
    action: Option<MessageAction>,
    quote: bool,
    fork: bool,
    retry: bool,
    retry_images: bool,
    /// The chat is stopped and can start again.
    pub stopped: bool,
    progress_since: Option<f64>,
    progress_step: String,
    phase: Option<(std::borrow::Cow<'static, str>, i64)>,
    /// The live row with the retry under way.
    retrying: Option<usize>,
    /// The time of day of a Unix time in milliseconds, where the app is.
    pub time_of_day: Option<fn(i64) -> String>,
    /// Whether the entry being drawn came after the chat's first picture.
    fresh: bool,
    meta: (u64, String),
    /// A thread of agents: its replies have no actions under them.
    thread: bool,
    /// The newest entry there when the chat was shown: later ones arrive, history holds still.
    shown: u64,
    /// The newest entries were missed, not written now: they hold still too.
    settle: bool,
    /// When a message was last on its way: its record takes its place without moving.
    sent: f64,
}

impl Default for LiveRows {
    fn default() -> Self {
        Self {
            list: None,
            mounted: 0..0,
            viewport_height: 0.0,
            warmed: None,
            tail: None,
            width: 0.0,
            follow: true,
            reveal: true,
            offset: 0.0,
            short: false,
            helpers: None,
            earliest: None,
            prepended: 0,
            indexed: None,
            selection_revision: 0,
            subagent: String::new(),
            entries: Vec::new(),
            turn: None,
            last: None,
            last_reply: None,
            folds: Folds::default(),
            redraw: false,
            preview: None,
            pictures: Default::default(),
            file: None,
            action_menu: None,
            menu_row: 0,
            pane_menu: None,
            focused: None,
            content_menu: None,
            external_link: None,
            action: None,
            quote: false,
            fork: false,
            retry: false,
            retry_images: false,
            stopped: false,
            progress_since: None,
            progress_step: String::new(),
            phase: None,
            retrying: None,
            time_of_day: None,
            fresh: false,
            meta: (0, String::new()),
            thread: false,
            shown: 0,
            settle: false,
            sent: f64::NEG_INFINITY,
        }
    }
}

impl LiveRows {
    pub fn set_progress(&mut self, progress: Option<(f64, &str)>) {
        self.progress_since = progress.map(|(since, _)| since);
        if let Some((_, step)) = progress.filter(|(_, step)| *step != self.progress_step) {
            self.progress_step.clear();
            self.progress_step.push_str(step);
        }
    }

    pub fn take_file(&mut self) -> Option<Box<str>> {
        self.file.take()
    }

    pub fn take_external_link(&mut self) -> Option<Box<str>> { self.external_link.take() }

    pub fn allow_message_actions(&mut self, quote: bool, fork: bool, retry: bool, retry_images: bool) {
        self.quote = quote;
        self.fork = fork;
        self.retry = retry;
        self.retry_images = retry_images;
    }

    pub fn take_message_action(&mut self) -> Option<MessageAction> {
        self.action.take()
    }

    /// A full output an open step asks for. Give it back with `keep_wanting` if it could not be sent.
    pub fn want_output(&mut self) -> Option<Full> { self.folds.want_output() }

    pub fn keep_wanting(&mut self, full: Full) { self.folds.keep_wanting(full); }

    pub fn output(&mut self, sha: &str, loaded: Option<Loaded>) { self.folds.output(sha, loaded); }

    #[cfg(feature = "fixtures")]
    pub fn perf_expand_tool(&mut self, id: u64) {
        self.folds.turn((id, work::Part::Step));
        if self.entries.iter().any(|entry| entry.id == id) { self.folds.turn((id, work::Part::Group)); }
    }

    #[cfg(feature = "fixtures")]
    pub fn perf_open_row_menu(&mut self, id: u64) {
        self.action_menu = Some((id, Point::new(420.0, 180.0)));
    }

    /// Whether the thread has nothing to show, going by the rows last prepared.
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    pub fn invalidate_index(&mut self) {
        self.indexed = None;
        self.selection_revision = self.selection_revision.wrapping_add(1);
    }

    /// What was missed while the gateway was away stands in the next frame, without arriving.
    pub fn settle(&mut self) { self.settle = true; }

    pub fn changed(&mut self) {
        self.phase = None;
        // A first replay batch can replace a short cached transcript at the same length.
        if self
            .indexed
            .is_some_and(|(earlier, live)| earlier + live <= app_core::conversation::ROW_BATCH)
        {
            self.indexed = None;
        }
    }

    /// Scrolls to the newest helpers.
    pub fn show_helpers(&mut self) {
        self.helpers = self.entries.iter().rposition(|entry| matches!(entry.body, Body::Cards(_)));
        self.follow = false;
        self.redraw = true;
    }

    pub fn jump_to_latest(&mut self) {
        self.follow = true;
        self.reveal = true;
        self.prepended = 0;
    }

    pub fn prepare(&mut self, earlier: &[Row], rows: &[Row], subagent: &str) -> bool {
        let scope_changed = self.subagent != subagent;
        if scope_changed {
            self.subagent.clear();
            self.subagent.push_str(subagent);
            self.jump_to_latest();
            self.preview = None;
            self.action_menu = None;
            self.pane_menu = None;
            self.content_menu = None;
        }
        let earliest = earlier.first().or_else(|| rows.first()).map(|row| row.id);
        let old_head = std::mem::replace(&mut self.earliest, earliest);
        let grew = old_head.filter(|old| !scope_changed && self.list.is_some()
            && earlier.first().is_some_and(|row| row.id < *old));
        if scope_changed || old_head.is_some_and(|id| Some(id) != earliest)
            || self.indexed.is_some_and(|(pages, live)| earlier.len() + rows.len() < pages + live)
        {
            self.selection_revision = self.selection_revision.wrapping_add(1);
        }
        let start = if let Some((pages, live)) = self.indexed.filter(|&(pages, live)| {
            !scope_changed && old_head == earliest && pages == earlier.len() && live <= rows.len()
        }) {
            pages + live
        } else {
            self.warmed = None;
            self.entries.clear();
            (self.turn, self.last, self.last_reply) = (None, None, None);
            0
        };
        let count = earlier.len() + rows.len();
        self.indexed = Some((earlier.len(), rows.len()));
        if start < count { self.phase = None; }
        let at = |i: usize| earlier.get(i).unwrap_or_else(|| &rows[i - earlier.len()]);
        for i in start..count { self.index(i, at(i), &at); }
        if self.folds.settled == 0 { self.folds.settled = if count == 0 { 0 } else { at(count - 1).id }; }
        // Work that the new page began takes in the old head's line, so the reader's place is the entry that holds the old head.
        let added = grew.and_then(|old| {
            let next = self.entries.iter().position(|entry| match &entry.body { Body::Work(work) => work.steps.iter().any(|&i| at(i).id >= old), _ => entry.id >= old });
            next.or(Some(self.entries.len()))
        }).unwrap_or(0);
        if grew.is_some() && added > 0 {
            self.follow = false;
            self.reveal = false;
            self.prepended += added;
        }
        added > 0
    }

    fn index<'a>(&mut self, i: usize, row: &'a Row, at: &dyn Fn(usize) -> &'a Row) {
        let brief = !self.subagent.is_empty() && row.kind == Kind::Subagent && row.target == self.subagent && !row.text.is_empty();
        if brief { self.entries.push(Entry { id: row.id, body: Body::Task(i) }); }
        if row.hidden || row.subagent != self.subagent { return; }
        match row.kind {
            // The plan is in the details.
            Kind::Plan => return,
            Kind::Tool | Kind::Thought => match self.turn.and_then(|turn| self.entries.get_mut(turn)) {
                Some(Entry { body: Body::Work(work), .. }) => { work.steps.push(i); work.reply = 0; work.stamp = 0; }
                _ => {
                    self.turn = Some(self.entries.len());
                    self.entries.push(Entry { id: row.id, body: Body::Work(Box::new(Work { steps: vec![i], reply: 0, stamp: 0, line: Box::default(), failed: 0 })) });
                }
            },
            Kind::Subagent => match self.entries.last_mut() {
                Some(Entry { body: Body::Cards(cards), .. }) => cards.push(i),
                _ => self.entries.push(Entry { id: row.id, body: Body::Cards(vec![i]) }),
            },
            _ => {
                if row.kind == Kind::User { self.turn = None; }
                if row.kind == Kind::Agent {
                    self.last_reply = Some(row.id);
                    if self.last.is_some_and(|last| matches!(at(last).kind, Kind::Tool | Kind::Thought)) {
                        if let Some(Entry { body: Body::Work(work), .. }) = self.turn.and_then(|turn| self.entries.get_mut(turn)) { work.reply = row.ts; work.stamp = 0; }
                    }
                }
                self.entries.push(Entry { id: row.id, body: Body::Row(i) });
            }
        }
        self.last = Some(i);
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        earlier: &[Row],
        rows: &[Row],
        images: &Images,
        store: &Store,
        sub: Option<(&str, &str, &SessionQuery)>,
    ) -> Option<Route> {
        self.draw_with(ui, earlier, rows, images, store, sub, Around::default())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_with<'a>(
        &mut self,
        ui: &mut Ui,
        earlier: &'a [Row],
        rows: &'a [Row],
        images: &'a Images,
        store: &'a Store,
        sub: Option<(&'a str, &'a str, &'a SessionQuery)>,
        mut around: Around<'a>,
    ) -> Option<Route> {
        self.thread = around.row.is_some();
        let files = sub.and_then(|(node, id, _)| store.session(node, id))
            .is_some_and(|chat| chat.reachable && chat.archived_at.is_none());
        let source = Source { earlier, rows, images, store, sub, files, approvals: around.approvals };
        let approval = source.approval(&self.subagent).is_some();
        if self.entries.is_empty() {
            self.draw_empty(ui, &source, &mut around);
            return None;
        }
        let mut entries = std::mem::take(&mut self.entries);
        let count = entries.len();
        let news = motion::news(ui);
        if std::mem::take(&mut self.settle) || !news { self.shown = entries[count - 1].id; }
        if around.sending.is_some() { self.sent = ui.now(); }
        let (shown, taken) = (self.shown, ui.now() - self.sent < 2.0);
        self.mounted = count..0;
        self.tail = None;
        let mut route = None;
        if let Some(list) = self.list.filter(|_| self.prepended != 0) {
            ui.keep_scroll_on_prepend(&list, std::mem::take(&mut self.prepended));
        }
        self.reveal = false;
        let keys = std::cell::RefCell::new(&mut entries);
        let pane = ui.node("pane", Node::column().w(Size::Grow).h(Size::Grow).flags(super::CONTEXT_HIT));
        let mut list = None;
        let rect = ui.rect(&pane);
        motion::floor(rect.y + rect.h);
        ui.within(&pane, &mut |ui| { motion::part(ui, "transcript", 0, Move::Fresh, |ui| list = Some(ui.section_list(
            "thread",
            &SectionList {
                leading_height: 12.0 + if around.earlier.is_some() { *ROW + 12.0 } else { 0.0 },
                ..SectionList::new(count).row_h(ROW_ESTIMATE).measured().follow_end(self.follow).overlay_scrollbar().trail(TRAIL)
            },
            &|i| keys.borrow()[i].id as i64,
            &mut |ui, part, _| match part {
                SectionPart::Leading => if let Some(draw) = &mut around.earlier {
                    super::column(ui, "row", Edges::ZERO.t(12.0), |ui| {
                        ui.row(Node::row().w(Size::Grow).min_h(*ROW).gap(6.0).align(Align::Center).justify(Justify::Center), |ui| draw(ui));
                    });
                },
                SectionPart::Row(i) => {
                    self.mounted.start = self.mounted.start.min(i);
                    self.mounted.end = i + 1;
                    let mut entries = keys.borrow_mut();
                    let last = i + 1 == count;
                    let gap = if last && around.card.is_some() { 12.0 } else if last && around.sending.is_some() && !self.thread { 32.0 } else { space_after(&entries[i], entries.get(i + 1), &source) };
                    // Messages on their way and the Working line come after the last entry's gap.
                    let more = last && (around.card.is_some() || around.sending.is_some() || self.progress_since.is_some() || approval);
                    let node = Node::column().w(Size::Grow).max_w(*MEASURE).padding(Edges::ZERO.b(if more { 0.0 } else { gap }));
                    let entry = &mut entries[i];
                    let mut next = None;
                    ui.row(Node::row().w(Size::Grow).justify(Justify::Center).pad_x(*ORIGIN), |ui| {
                        let column = ui.column(node, |ui| {
                            let (fresh, mine) = (entry.id > shown, matches!(&entry.body, Body::Row(i) if source.at(*i).kind == Kind::User));
                            let mut body = |ui: &mut Ui| {
                                let drawn = match (&mut around.row, &entry.body) { (Some(draw), Body::Row(_)) => draw(ui, entry.id), _ => true };
                                self.fresh = fresh;
                                if drawn { next = self.entry(ui, entry, &source).or(next.take()); }
                            };
                            if fresh { motion::live(ui, "arriving", Move::Lift, !(mine && taken), body); } else { body(ui); }
                            if more { ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(gap)), |ui| self.draw_end(ui, &source, &mut around)); }
                        });
                        self.width = ui.rect(&column).w;
                    });
                    if next.is_some() { route = next; }
                }
                SectionPart::Trailing => { self.tail = Some(ui.node("end", Node::DEFAULT.h_px(END_LINE))); }
                _ => {}
            },
        ))); });
        let list = list.expect("the pane is drawn");
        if let Some(at) = self.helpers.take() { ui.reveal(&list.handle, at); }
        self.entries = entries;
        let revision = self.selection_revision;
        markdown::copy_selected_rows(ui, &list.handle, count, revision, &mut self.content_menu, &mut |i, write| {
            match &self.entries[i].body {
                Body::Row(i) | Body::Task(i) => {
                    let row = source.at(*i);
                    write(row.markdown.as_ref().map_or(row.text.as_str(), |markdown| &markdown.text));
                }
                Body::Cards(_) => {}
                Body::Work(_) => self.folds.write(self.entries[i].id, write),
            }
        });
        if let Some((id, point)) = self.action_menu {
            if let Some(row) = source.earlier.iter().chain(rows).find(|row| row.id == id) {
                self.row_menu(ui, row, point, &source);
            } else {
                self.action_menu = None;
            }
        }
        self.pane_menu(ui, &pane, &source);
        if let Some(menu) = self.folds.menu.take() {
            let (done, turn) = menu.draw(ui);
            if let Some(key) = turn { self.folds.turn(key); }
            if !done { self.folds.menu = Some(menu); }
        }
        if let Some(open) = self.content_menu.as_ref().and_then(|menu| menu.draw(ui)) {
            let menu = self.content_menu.take().unwrap();
            if open {
                match menu.open {
                    Some(markdown::OpenContent::Web) => self.external_link = Some(menu.text),
                    Some(markdown::OpenContent::File) => self.file = Some(menu.text),
                    Some(markdown::OpenContent::Session) => route = crate::parse(&menu.text).ok(),
                    None => {}
                }
            }
        }
        self.list = Some(list.handle);
        if let Some((id, index)) = self.preview {
            let file = source.earlier.iter().chain(rows).find(|row| row.id == id).and_then(|row| row.image.iter().chain(&row.attachments).nth(index));
            let pixels = file.and_then(|file| pixels(images, &file.sha, &format!("full/{}", file.sha), panels::PICTURE));
            if file.is_none() || panels::quick_look(ui, pixels.as_ref()) { self.preview = None; }
        }
        route
    }

    fn draw_end(&mut self, ui: &mut Ui, source: &Source<'_>, around: &mut Around<'_>) {
        let news = motion::news(ui);
        if let Some(draw) = &mut around.card { motion::live(ui, "card", Move::Card, news, draw); }
        if let Some(draw) = &mut around.sending { draw(ui); }
        if let Some(request) = source.approval(&self.subagent) { self.approval(ui, request); }
        if let Some(since) = self.progress_since { motion::live(ui, "progress", Move::Set, news, |ui| self.draw_progress(ui, source, since, around.model)); }
    }

    // A thread with nothing in it yet.
    fn draw_empty(&mut self, ui: &mut Ui, source: &Source<'_>, around: &mut Around<'_>) {
        ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| super::column(ui, "empty", Edges::ZERO.t(12.0), |ui| {
            self.draw_end(ui, source, around);
            if around.card.is_none() && around.sending.is_none() && self.progress_since.is_none() && source.approval(&self.subagent).is_none() {
                let words = if self.subagent.is_empty() { "No messages yet." } else { "This subagent isn't in the loaded part of the conversation." };
                ui.row(Node::row().w(Size::Grow).justify(Justify::Center).pad_y(20.0), |ui| { ui.label(words, markdown::meta()); });
            }
        }));
    }

    pub fn near_top(&self, ui: &Ui) -> bool {
        self.list.is_some_and(|list| {
            let height = ui.rect(&list).h;
            height > 0.0 && ui.scroll(&list).settled < height
        })
    }

    pub fn finish(&mut self, ui: &Ui) -> bool {
        let Some(list) = self.list else { return false };
        let rect = ui.rect(&list);
        self.viewport_height = rect.h;
        if rect.h <= 0.0 {
            return false;
        }
        let at_end = self.tail.is_some_and(|tail| {
            let end = ui.rect(&tail);
            end.h > 0.0 && end.y + end.h <= rect.y + rect.h + END_TOLERANCE
        });
        let previous = self.follow;
        let last = std::mem::replace(&mut self.offset, ui.scroll(&list).settled);
        // Only a move up leaves the end: rows that measure taller than expected do not.
        if !self.reveal {
            self.follow = at_end || self.follow && self.offset > last - 0.5;
        }
        let short = self.follow && !at_end;
        let catch_up = !std::mem::replace(&mut self.short, short) && short || short && self.offset != last;
        std::mem::take(&mut self.redraw) || std::mem::take(&mut self.folds.redraw) || self.reveal || previous != self.follow || catch_up
    }

    pub fn prewarm(&mut self, earlier: &[Row], rows: &[Row], width: f32,
        send: impl FnOnce(f32, MarkdownBand) -> bool,
    ) {
        if self.mounted.is_empty() || self.viewport_height <= 0.0 {
            return;
        }
        let count = self.entries.len();
        let mounted = self.mounted.start.min(count)..self.mounted.end.min(count);
        let fringe = ((2.0 * self.viewport_height / ROW_ESTIMATE).ceil() as usize).min(PREWARM_ROWS_PER_EDGE);
        let band = mounted.start.saturating_sub(fringe)..(mounted.end + fringe).min(count);
        let old = self.warmed.as_ref().filter(|(_, old_width)| *old_width == width).map(|(old, _)| old);
        if old == Some(&band) {
            return;
        }
        let mut markdown = [const { None }; 2 * PREWARM_ROWS_PER_EDGE];
        let mut used = 0;
        let uncovered = |edge: std::ops::Range<usize>| {
            let start = old.map_or(edge.end, |old| old.start.min(edge.end));
            let end = old.map_or(edge.end, |old| old.end.max(edge.start));
            (edge.start..start).chain(end..edge.end)
        };
        let above = uncovered(band.start..mounted.start).rev();
        let below = uncovered(mounted.end..band.end);
        for entry in above.chain(below) {
            let Body::Row(index) = self.entries[entry].body else { continue };
            let row = earlier.get(index).unwrap_or_else(|| &rows[index - earlier.len()]);
            if let Some(value) = &row.markdown {
                markdown[used] = Some(value.clone());
                used += 1;
            }
        }
        if used == 0 || send(width, markdown) {
            self.warmed = Some((band, width));
        }
    }

    pub fn text_width(&self, _: &Ui) -> Option<f32> { (self.width.is_finite() && self.width > 0.0).then_some(self.width) }

    // The menu that is open is about this row.
    fn held(&self, id: u64) -> bool { self.menu_row == id && (self.action_menu.is_some() || self.content_menu.is_some()) }

    // Room around the messages offers a new chat in the same project.
    fn pane_menu(&mut self, ui: &mut Ui, pane: &Handle, source: &Source<'_>) {
        let Some(chat) = source.sub.and_then(|(node, id, _)| source.store.session(node, id)) else { return };
        let taken = self.action_menu.is_some() || self.content_menu.is_some() || self.folds.menu.is_some();
        if let Some(at) = super::context_point(ui, pane).filter(|_| !taken) { self.pane_menu = Some(at); }
        let Some(at) = self.pane_menu else { return };
        let folder = crate::shell::build_list::project_directory(chat);
        let name = format!("New chat in {}", app_core::readers::session_actions::basename(folder));
        let picked = kit::menu(ui, "pane-context", at, "Chat actions", &[MenuItem::new(&name)]);
        if picked.chosen.is_some() { self.action = Some(MessageAction::NewChat); }
        if picked.chosen.is_some() || picked.dismissed { self.pane_menu = None; }
    }

    fn row_menu(&mut self, ui: &mut Ui, row: &Row, point: Point, source: &Source<'_>) {
        let retry = self.retry.then(|| retry_prompt(source.earlier, source.rows, row, self.retry_images)).flatten();
        let mut items = [MenuItem::new("Copy"); 4];
        let mut actions = [0; 4];
        let mut count = 1;
        for (enabled, action, label) in [
            (self.quote, 1, "Quote in reply"),
            (self.fork, 2, "Fork conversation"),
            (retry.is_some(), 3, "Retry last message"),
        ] {
            if enabled {
                items[count] = MenuItem::new(label);
                actions[count] = action;
                count += 1;
            }
        }
        let selection = kit::menu(ui, "message-context", point, "Message actions", &items[..count]);
        if let Some(chosen) = selection.chosen { self.act(ui, row, actions[chosen], source); }
        if selection.dismissed || selection.chosen.is_some() { self.action_menu = None; }
    }

    // Copy, Quote, Fork, Retry.
    fn act(&mut self, ui: &mut Ui, row: &Row, action: usize, source: &Source<'_>) {
        match action {
            0 => { let _ = ui.request_clipboard_write(&row.text); }
            1 => self.action = Some(MessageAction::Quote(row.text.as_str().into())),
            2 => self.action = Some(MessageAction::Fork),
            _ => self.action = retry_prompt(source.earlier, source.rows, row, self.retry_images).map(|prompt| MessageAction::Retry {
                text: prompt.text.as_str().into(), files: prompt.recorded_files.clone(), stop: false,
            }),
        }
    }

    fn entry(&mut self, ui: &mut Ui, entry: &mut Entry, source: &Source<'_>) -> Option<Route> {
        let at = |i: usize| source.at(i);
        match &mut entry.body {
            Body::Row(i) => self.row(ui, at(*i), source),
            Body::Task(i) => {
                let row = at(*i);
                ui.label("Task", markdown::meta().weight(500));
                let mut links = markdown::Links { files: source.files, row_selection: true, ..Default::default() };
                ui.column(Node::column().w(Size::Grow).padding(Edges::new(16.0, 12.0, 16.0, 12.0)).margin(Edges::ZERO.t(4.0)).look(Look::NONE.fill(ink(SURFACE))), |ui| {
                    self.text(ui, row, reply_text(), source, &mut links);
                });
                self.follow_links(links)
            }
            Body::Cards(cards) => {
                let mut route = None;
                let running = cards.iter().any(|&i| source.running(at(i)));
                ui.column(Node::column().w(Size::Grow).gap(4.0), |ui| {
                    if cards.len() > 1 { ui.label_fmt(format_args!("{} helpers{}", cards.len(), if running { " in parallel" } else { "" }), markdown::meta()); }
                    for &i in cards.iter() { ui.id(at(i).id, |ui| route = self.card(ui, at(i), source).or(route.take())); }
                });
                route
            }
            Body::Work(work) => {
                let steps = work.steps.iter().map(|&i| at(i));
                let stamp = steps.clone().fold(1, |hash: u64, row| hash.rotate_left(7) ^ work::stamp(row));
                if work.stamp != stamp { (work.line, work.failed) = work::summary(steps.clone(), work.reply); work.stamp = stamp; }
                let scope = Scope { store: source.store, entry: entry.id, files: source.files };
                let mut links = markdown::Links { files: source.files, row_selection: true, ..Default::default() };
                self.folds.draw(ui, &scope, &work.line, work.failed, &work.steps, &at, &mut links);
                // The pictures its tools returned stay visible while it is closed.
                for row in steps { if row.image.is_some() || !row.attachments.is_empty() { ui.id(row.id, |ui| self.attachments(ui, row, source)); } }
                self.follow_links(links)
            }
        }
    }

    fn follow_links(&mut self, links: markdown::Links) -> Option<Route> {
        if links.file.is_some() { self.file = links.file; }
        if links.web.is_some() { self.external_link = links.web; }
        if links.copy.is_some() { self.content_menu = links.copy; }
        links.route
    }

    // Markdown where the text has any, else the text as it is.
    fn text(&mut self, ui: &mut Ui, row: &Row, style: Label, source: &Source<'_>, links: &mut markdown::Links) {
        match &row.markdown {
            Some(text) => markdown::draw(ui, text, source.store, if row.kind == Kind::Rich { "Build" } else { "Session" }, TEXT, links),
            None => { markdown::spanned(ui, &row.text, style, &[], Some(0), &mut links.copy); }
        }
    }

    fn row(&mut self, ui: &mut Ui, row: &Row, source: &Source<'_>) -> Option<Route> {
        let mut links = markdown::Links { files: source.files, row_selection: true, ..Default::default() };
        let mut route = None;
        let message = matches!(row.kind, Kind::Agent | Kind::User) && !row.text.trim().is_empty();
        let mut reply = None;
        let held = self.held(row.id);
        let handle = ui.column(Node::column().w(Size::Grow).flags(super::CONTEXT_HIT), |ui| match row.kind {
            Kind::User => route = self.user(ui, row, source, &mut links),
            Kind::Agent => {
                let streaming = self.progress_since.is_some() && self.last_reply == Some(row.id);
                links.fading = self.fresh.then_some(streaming);
                // Its actions follow the pointer, so it takes the hover the row leaves out.
                let body = ui.node("reply", Node::column().w(Size::Grow).flags(Flags::CLICKABLE.or(Flags::CAPTURE_UNCLAIMED)));
                reply = Some(body);
                let hovered = ui.hovered(&body, true);
                ui.within(&body, &mut |ui| {
                    if !row.text.is_empty() { ui.column(held_look(Node::column().w(Size::Grow), held), |ui| self.text(ui, row, reply_text(), source, &mut links)); }
                    if message && !streaming && !phone() && !self.thread { self.answer_actions(ui, row, hovered || held, source); }
                });
                if row.image.is_some() || !row.attachments.is_empty() {
                    ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(if row.text.is_empty() { 0.0 } else { 4.0 })), |ui| self.attachments(ui, row, source));
                }
            }
            Kind::Rich => self.rich(ui, row, source, &mut links),
            Kind::Goal => {
                ui.row(Node::row().w(Size::Grow).gap(6.0), |ui| {
                    ui.label(&row.title, markdown::meta().ellipsis());
                    if !row.text.is_empty() { ui.label_fmt(format_args!("· {}", row.text), markdown::meta().ellipsis()); }
                });
            }
            Kind::Permission | Kind::Elicitation => {
                ui.row(Node::row().w(Size::Grow).min_h(32.0).align(Align::Center), |ui| { ui.label(&row.text, markdown::meta().grow().ellipsis()); });
            }
            _ => self.notice(ui, row, source),
        });
        if message {
            if let Some(point) = super::context_point(ui, reply.as_ref().unwrap_or(&handle)).filter(|_| links.copy.is_none()) { self.action_menu = Some((row.id, point)); }
        }
        if links.copy.is_some() || self.action_menu.is_some_and(|(id, _)| id == row.id) { self.menu_row = row.id; }
        self.follow_links(links).or(route)
    }

    fn user(&mut self, ui: &mut Ui, row: &Row, source: &Source<'_>, links: &mut markdown::Links) -> Option<Route> {
        let mut route = None;
        let held = self.held(row.id);
        let sender = match row.extra.as_deref() { Some(Extra::Sender(sender)) => Some(sender), _ => None };
        let bar = ui.column(Node::column().w(Size::Grow).gap(8.0).padding(Edges::ZERO.l(19.0)), |ui| {
            if let Some(sender) = sender { route = sender_line(ui, sender); }
            if row.image.is_some() || !row.attachments.is_empty() { self.attachments(ui, row, source); }
            if row.text.is_empty() { return; }
            ui.column(held_look(Node::column().w(Size::Grow), held), |ui| {
                if sender.is_some_and(|sender| sender.reply) { return self.text(ui, row, reply_text(), source, links); }
                let style = user_text();
                match &row.markdown {
                    Some(tagged) => markdown::tagged(ui, tagged, source.store, style, links),
                    None => { markdown::spanned(ui, &row.text, style, &[], Some(0), &mut links.copy); }
                }
            });
        });
        left_bar(ui, &bar, 3.0, if sender.is_some() { TEXT2 } else { TEXT }, 0.0);
        route
    }

    /// Copy, Quote, Retry and Fork under a reply, with what the last turn took; there while the pointer or the keyboard is.
    fn answer_actions(&mut self, ui: &mut Ui, row: &Row, hovered: bool, source: &Source<'_>) {
        let last = self.last_reply == Some(row.id) && self.progress_since.is_none();
        if last { self.reply_meta(row); }
        let retry = self.retry && self.last_reply == Some(row.id) && retry_prompt(source.earlier, source.rows, row, self.retry_images).is_some();
        let show = hovered || self.focused == Some(row.id);
        let mut chosen = None;
        let mut focused = false;
        let style = META.weight(700).color(TEXT);
        ui.row(Node::row().w(Size::Grow).h_px(20.0).gap(20.0).align(Align::Center), |ui| {
            // Out of sight they keep their names for the keyboard and a screen reader.
            if markdown::copy_button(ui, "Copy", style, 0.0, show) { chosen = Some(0); }
            for (on, action, name, text) in [(self.quote, 1, "Quote in reply", "Quote"), (retry, 3, "Retry last message", "Retry"), (self.fork, 2, "Fork conversation", "Fork")] {
                if !on { continue; }
                let press = kit::press(ui, name, name, FIT.h_px(20.0).align(Align::Center), &Pressable::DEFAULT.look(&WASH), |ui, _| if show { ui.label(text, style); });
                focused |= press.focused;
                if press.clicked { chosen = Some(action); }
            }
            if show && last && !self.meta.1.is_empty() { ui.label(&self.meta.1, *META); }
        });
        if focused { self.focused = Some(row.id); } else if self.focused == Some(row.id) { self.focused = None; }
        if let Some(action) = chosen { self.act(ui, row, action, source); }
    }

    // "Worked 1m 52s · 14.2k tokens · $0.09 · 14:05".
    fn reply_meta(&mut self, row: &Row) {
        let turn = match row.extra.as_deref() { Some(Extra::Turn(turn)) => *turn, _ => Turn::default() };
        let stamp = row.id ^ (turn.ms as u64).rotate_left(20) ^ (row.ts as u64).rotate_left(40) | 1 << 63;
        if self.meta.0 == stamp { return; }
        let tokens = (turn.tokens > 0).then(|| format!("{} tokens", app_core::conversation::tools::compact(turn.tokens)));
        let parts = [(turn.ms > 0).then(|| format!("Worked {}", app_core::time::clock(turn.ms as u64))), tokens,
            (turn.cents > 0).then(|| format!("${}.{:02}", turn.cents / 100, turn.cents % 100)),
            self.time_of_day.filter(|_| row.ts > 0).map(|time| time(row.ts))];
        self.meta = (stamp, parts.into_iter().flatten().collect::<Vec<_>>().join(" · "));
    }

    /// Pictures at their own size, 320 px high at most, and files as chips.
    fn attachments(&mut self, ui: &mut Ui, row: &Row, source: &Source<'_>) {
        let width = if self.width > 0.0 { self.width } else { *MEASURE };
        ui.row(Node::row().w(Size::Grow).gap(6.0).wrap(), |ui| {
            for (i, file) in row.image.iter().chain(&row.attachments).enumerate() {
                ui.id(i as u64, |ui| {
                    if file.file {
                        chip(ui, &file.name);
                        return;
                    }
                    let mut image = None;
                    if !self.pictures.contains_key(&file.sha) {
                        image = pixels(source.images, &file.sha, &file.sha, width);
                        let Some(image) = &image else { return };
                        self.pictures.insert(file.sha.clone(), (image.width, image.height));
                    }
                    let (w, h) = self.pictures[&file.sha];
                    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
                    let scale = (width / w).min(320.0 / h).min(1.0);
                    let (w, h) = (w * scale, h * scale);
                    let press = kit::press(ui, "preview", &format!("Preview {}", if file.name.is_empty() { "image" } else { &file.name }), FIT.w_px(w).h_px(h), &Pressable::DEFAULT, |_, _| {});
                    // The list builds rows past the view. Asking for their pictures too would evict the ones on screen, in turn, for ever.
                    let at = ui.rect(&press.handle);
                    if image.is_none() && (at.h <= 0.0 || at.y < ui.view_size().height + 160.0 && at.y + at.h > -160.0) {
                        image = pixels(source.images, &file.sha, &file.sha, width);
                    }
                    if let Some(image) = image {
                        self.pictures.insert(file.sha.clone(), (image.width, image.height));
                        // Drawn by hand, since an image widget has a frame.
                        ui.canvas(&press.handle, move |paint, rect| { let _ = paint.image(rect, &image, &ImageStyle::DEFAULT); });
                    }
                    if press.clicked { self.preview = Some((row.id, i)); }
                });
            }
        });
    }

    fn card(&mut self, ui: &mut Ui, row: &Row, source: &Source<'_>) -> Option<Route> {
        let mut route = None;
        let none = Helper::default();
        let helper = helper(row).unwrap_or(&none);
        let separate_id = row.target.strip_prefix("helper:");
        let parent = source.sub.and_then(|(node, id, _)| source.store.session(node, id));
        let separate = source.sub.and_then(|(node, id, _)| {
            source.store.session(node, separate_id.unwrap_or(&row.target)).filter(|chat| &*chat.parent_id == id)
        });
        // A helper chat's own row in the session list says how it is doing.
        let chat = separate.filter(|_| separate_id.is_some());
        let running = source.running(row);
        let needs_you = helper.needs_you || running && chat.is_some_and(|chat| chat.conversation_state.as_ref() == "needs_you");
        let harness = [&*helper.harness, separate.map_or("", |chat| &chat.harness), parent.map_or("", |chat| &chat.harness)]
            .into_iter().find(|harness| !harness.is_empty()).unwrap_or_default();
        let harness = crate::shell::build_list::harness_name(harness);
        let title = chat.map(|chat| chat.name.as_ref()).filter(|name| !name.is_empty()).unwrap_or_else(|| helper_title(row));
        let state = if needs_you { "needs you" } else if helper.stop.as_ref() == "error" { "failed" } else if helper.stop.as_ref() == "cancelled" { "stopped" } else { "done" };
        let card = ui.row(Node::row().w(Size::Grow).min_h(*ROW_LIST).gap(12.0).align(Align::Center).padding(Edges::ZERO.l(14.0)), |ui| {
            ui.column(Node::column().w(Size::Grow), |ui| {
                ui.label(title, BODY.line_height(if phone() { 27.2 } else { 22.4 }).weight(600).grow().ellipsis());
                let name = [harness, if harness.is_empty() { "" } else { " · " }];
                if running && !needs_you {
                    ui.row(Node::row().w(Size::Grow).gap(6.0).align(Align::Center), |ui| {
                        kit::working_line(ui);
                        let (doing, tool) = if helper.last_tool.is_empty() { ("working", "") } else { ("now: ", helper.last_tool.as_ref()) };
                        ui.label_fmt(format_args!("{}{}{doing}{tool}", name[0], name[1]), markdown::meta().ellipsis());
                        elapsed(ui, helper.started);
                    });
                } else {
                    let ran = (helper.started > 0 && helper.end > 0).then(|| app_core::time::clock((helper.end - helper.started).max(0) as u64));
                    let tools = (separate_id.is_none() && separate.is_none()).then(|| app_core::text!("{} tool{}", helper.tools, if helper.tools == 1 { "" } else { "s" }));
                    let tokens = (helper.tokens > 0).then(|| app_core::text!("{} tokens", app_core::conversation::tools::compact(helper.tokens)));
                    let stats = app_core::text::Text::joined(" · ", [Some(harness), Some(state), ran.as_deref().map(String::as_str), tools.as_deref().map(String::as_str), tokens.as_deref().map(String::as_str)].into_iter().flatten());
                    ui.label(&stats, markdown::meta().grow().ellipsis());
                }
            });
            if let Some((machine, id, filters)) = source.sub.filter(|_| !row.target.is_empty()) {
                let open = word(ui, "open", "Open");
                ui.a11y_name(&open.handle, &app_core::text!("Open {title}"));
                if open.clicked {
                    route = Some(Route::Session {
                        machine: machine.into(),
                        id: separate_id.unwrap_or(id).into(),
                        filters: SessionQuery { sub: separate_id.is_none().then(|| row.target.as_str().into()), review: false, file: None, ..filters.clone() },
                    });
                }
            }
            if self.quote && running && (helper.cancellable || chat.is_some()) && !row.target.starts_with("tool:") {
                let stop = kit::quiet(ui, "stop", "Stop");
                ui.a11y_name(&stop.handle, &app_core::text!("Stop {title}"));
                if stop.clicked { self.action = Some(MessageAction::StopHelper(row.target.as_str().into())); }
            }
        });
        left_bar(ui, &card, 2.0, TEXT, 0.0);
        if let Some(request) = source.approval(&row.target) {
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(14.0)), |ui| self.approval(ui, request));
        }
        route
    }

    fn approval(&mut self, ui: &mut Ui, request: &Request) {
        if let Some(option_id) = super::requests::inline_permission(ui, request) {
            self.action = Some(MessageAction::HelperPermission { request_id: request.id.clone(), option_id: option_id.into() });
        }
    }

    /// A card an agent showed: its title, words, table and picture.
    fn rich(&mut self, ui: &mut Ui, row: &Row, source: &Source<'_>, links: &mut markdown::Links) {
        ui.column(Node::column().w(Size::Grow).look(Look::NONE.fill(ink(SURFACE))), |ui| {
            if !row.title.is_empty() {
                ui.row(Node::row().w(Size::Grow).pad_x(8.0).pad_y(6.0), |ui| { ui.label(&row.title, markdown::meta().weight(600).color(TEXT).wrap().grow()); });
            }
            if !row.text.is_empty() {
                ui.column(Node::column().w(Size::Grow).pad_x(8.0).pad_y(6.0), |ui| self.text(ui, row, reply_text(), source, links));
            }
            if let Some(Extra::Table(table)) = row.extra.as_deref() { markdown::plain_table(ui, &table.columns, &table.rows); }
            if row.image.is_some() || !row.attachments.is_empty() {
                ui.column(Node::column().w(Size::Grow).pad(8.0), |ui| self.attachments(ui, row, source));
            }
        });
    }

    /// A line in the middle of the thread: what happened, why, and its trace.
    fn notice(&mut self, ui: &mut Ui, row: &Row, source: &Source<'_>) {
        let notice = match row.extra.as_deref() { Some(Extra::Notice(notice)) => Some(notice), _ => None };
        if notice.is_some_and(|notice| notice.code.as_ref() == "compaction") {
            ui.label(&row.text, markdown::meta().color(DANGER).wrap().grow());
            return;
        }
        ui.column(Node::column().w(Size::Grow).gap(2.0).align(Align::Center), |ui| {
            let line = |ui: &mut Ui, text: &str, style: Label| if !text.is_empty() { ui.label(text, style.align(pxui::TextAlign::Center).grow().wrap()); };
            line(ui, &row.title, markdown::meta().weight(500));
            line(ui, &row.text, markdown::meta());
            if let Some(trace) = notice.map(|notice| notice.trace.as_ref()).filter(|trace| !trace.is_empty()) {
                let text = format!("Trace {trace}");
                markdown::selectable_label(ui, &text, markdown::meta().font(crate::theme::MONO), None, &mut self.content_menu);
            }
            let Some(notice) = notice.filter(|_| self.stopped && source.earlier.iter().chain(source.rows).rfind(|row| row.kind == Kind::Notice).is_some_and(|last| last.id == row.id)) else { return };
            let again = match notice.code.as_ref() {
                "start_failed" => None,
                "start_preparation_failed" if !notice.trace.is_empty() => Some(notice.trace.clone()),
                _ => return,
            };
            if kit::button_small(ui, "start-again", "Retry", kit::Level::Edge, false).clicked { self.action = Some(MessageAction::Start(again)); }
        });
    }

    // In place of the Working line while the agent tries a model request again.
    fn draw_retry(&mut self, ui: &mut Ui, source: &Source<'_>, reported: i64, retry: &Retry, model: Option<&str>) {
        let (label, since) = retry_words(retry, model, reported, app_core::time::now_ms() as i64);
        ui.column(Node::column().w(Size::Grow).gap(4.0), |ui| {
            let row = ui.row(Node::row().w(Size::Grow).min_h(*CTL).gap(12.0).align(Align::Center), |ui| {
                kit::working_line(ui);
                ui.label(&label, markdown::meta().ellipsis());
                // The web counts from the report while the label counts down.
                elapsed(ui, since.unwrap_or(reported));
            });
            ui.set_role(&row, pxui::Role::StatusBar, pxui::A11yStates::default());
            ui.a11y_name(&row, &label);
            if !retry.details.is_empty() { ui.label(&retry.details, markdown::meta().color(TEXT2).grow().ellipsis()); }
            if !self.quote { return; }
            ui.row(Node::row().w(Size::Grow).gap(4.0), |ui| {
                let last = source.earlier.iter().chain(source.rows).rfind(|row| row.kind == Kind::User && row.subagent.is_empty());
                let again = last.filter(|row| repeatable(row, self.retry_images));
                if word(ui, "retry-now", "Retry now").clicked && self.retry {
                    if let Some(prompt) = again { self.action = Some(MessageAction::Retry { text: prompt.text.as_str().into(), files: prompt.recorded_files.clone(), stop: true }); }
                }
                if model.is_some() && word(ui, "change-model", "Change model").clicked { self.action = Some(MessageAction::ChangeModel); }
                if kit::quiet(ui, "stop-turn", "Stop").clicked { self.action = Some(MessageAction::Stop); }
            });
        });
    }

    fn draw_progress(&mut self, ui: &mut Ui, source: &Source<'_>, since: f64, model: Option<&str>) {
        let turn = self.progress_step == "Working";
        if turn && self.phase.is_none() {
            let rows = source.earlier.iter().chain(source.rows).filter(|row| row.subagent == self.subagent);
            let (label, mut at) = work::phase(rows, &|row| source.running(row));
            if at == 0 { at = helper_of(source.earlier.iter().chain(source.rows), &self.subagent).map_or(0, |helper| helper.started); }
            self.phase = Some((label, at));
            self.retrying = source.rows.iter().rposition(|row| matches!(row.extra.as_deref(), Some(Extra::Retry(_))));
        }
        if let Some(row) = self.retrying.filter(|_| turn && self.subagent.is_empty()).and_then(|at| source.rows.get(at)) {
            if let Some(Extra::Retry(retry)) = row.extra.as_deref() { return self.draw_retry(ui, source, row.ts, retry, model); }
        }
        let (label, at) = match &self.phase { Some((label, at)) if turn => (label.as_ref(), *at), _ => (self.progress_step.as_str(), 0) };
        let row = ui.row(Node::row().w(Size::Grow).min_h(*CTL).gap(12.0).align(Align::Center), |ui| {
            kit::working_line(ui);
            ui.label(label, markdown::meta().ellipsis());
            if at > 0 { elapsed(ui, at); } else { super::state::seconds(ui, ui.now() - since, *META); }
        });
        ui.set_role(&row, pxui::Role::StatusBar, pxui::A11yStates::default());
        ui.a11y_name(&row, label);
    }
}

fn held_look(node: Node, held: bool) -> Node { if held { node.look(super::HELD) } else { node } }

/// "Model at capacity (gpt-6.2-sol): retrying 1/5 in 5m 39s": a countdown when the agent said how long it waits, else the time since.
fn retry_words(retry: &Retry, model: Option<&str>, reported: i64, now: i64) -> (String, Option<i64>) {
    let model = model.map(|model| format!(" ({model})")).unwrap_or_default();
    let what = format!("{}{model}", retry.title);
    let attempt = retry.attempt.map(|(attempt, of)| format!(" {attempt}/{of}")).unwrap_or_default();
    match retry.at {
        None => (format!("{what}: retry{attempt} pending"), Some(reported)),
        Some(at) if at > now => (format!("{what}: retrying{attempt} in {}", app_core::time::clock((at - now + 999) as u64)), None),
        Some(at) => (format!("{what}: retrying{attempt}"), Some(at)),
    }
}

/// The subagent whose thread `id` is.
pub fn helper_of<'a>(mut rows: impl Iterator<Item = &'a Row>, id: &str) -> Option<&'a Helper> {
    rows.find(|row| row.kind == Kind::Subagent && row.target == id).and_then(helper)
}

/// Under a running subagent's thread: whose helper it is, and the word that stops it. True when that was pressed.
pub fn helper_foot(ui: &mut Ui, agent: &str) -> bool {
    let mut stop = false;
    super::column(ui, "row", Edges::ZERO.b(12.0), |ui| {
        ui.node("edge", Node::row().w(Size::Grow).h_px(2.0).look(Look::NONE.fill(ink(TEXT))));
        ui.row(Node::row().w(Size::Grow).padding(Edges::ZERO.t(4.0)).align(Align::Center).justify(Justify::SpaceBetween), |ui| {
            ui.label_fmt(format_args!("{agent}'s helper"), *META);
            stop = kit::quiet(ui, "stop-helper", "Stop").clicked;
        });
    });
    stop
}

/// Whether a subagent, or the helper chat a call started on `node`, is working.
pub fn helper_running(row: &Row, store: &Store, node: &str) -> bool {
    match row.target.strip_prefix("helper:") {
        Some(id) => store.session(node, id).is_some_and(|chat| chat.running && chat.ended_at.is_none() && chat.conversation_state.as_ref() != "idle"),
        None => helper(row).is_some_and(|helper| !helper.idle),
    }
}

pub fn helper_title(row: &Row) -> &str {
    [helper(row).map_or("", |helper| &helper.title), &row.title].into_iter().find(|title| !title.is_empty()).unwrap_or("Subagent")
}

fn helper(row: &Row) -> Option<&Helper> { match row.extra.as_deref() { Some(Extra::Helper(helper)) => Some(helper), _ => None } }

/// The time since `at`, a Unix time in milliseconds.
fn elapsed(ui: &mut Ui, at: i64) { super::state::seconds(ui, (app_core::time::now_ms() as i64 - at) as f64 / 1000.0, *META); }

fn sender_line(ui: &mut Ui, sender: &Sender) -> Option<Route> {
    let mut route = None;
    ui.row(Node::row().w(Size::Grow).gap(4.0).align(Align::Center), |ui| {
        ui.label(&sender.label, markdown::meta().weight(500).wrap());
        if sender.session.is_empty() { return; }
        let press = kit::press(ui, "chat", "Open chat", FIT.pad_x(2.0), &Pressable::DEFAULT.look(&WASH), |ui, _| { ui.label("Open chat", markdown::meta().weight(600).color(TEXT)); });
        ui.a11y_name(&press.handle, &format!("Open {}", sender.label));
        if press.clicked { route = Some(markdown::session_route(&sender.node, &sender.session)); }
    });
    route
}

// Messages carry the thread, so they get room; work and cards stay close.
fn space_after(entry: &Entry, next: Option<&Entry>, source: &Source<'_>) -> f32 {
    let kind = |entry: &Entry| match entry.body { Body::Row(i) => Some(source.at(i).kind), Body::Task(_) => Some(Kind::Task), _ => None };
    match (kind(entry), next.and_then(kind)) {
        // The pictures of one reply arrive as rows of their own.
        (Some(Kind::Agent), Some(Kind::Agent)) if next.is_some_and(|next| matches!(next.body, Body::Row(i) if source.at(i).text.is_empty())) => 4.0,
        (_, Some(Kind::User)) => 32.0,
        (None, _) | (_, None) => 8.0,
        _ => 12.0,
    }
}

fn retry_prompt<'a>(earlier: &'a [Row], rows: &'a [Row], reply: &Row, images: bool) -> Option<&'a Row> {
    let last = |kind| earlier.iter().chain(rows).rfind(|row| row.kind == kind && row.subagent.is_empty());
    if last(Kind::Agent)?.id != reply.id { return None; }
    let prompt = last(Kind::User)?;
    repeatable(prompt, images).then_some(prompt)
}

// The prompt can be sent again as it was.
fn repeatable(prompt: &Row, images: bool) -> bool {
    match &prompt.recorded_files {
        Some(files) => !files.requires_image || images,
        None => prompt.image.is_none() && prompt.attachments.is_empty() && !prompt.text.trim().is_empty(),
    }
}

fn pixels(images: &Images, sha: &str, path: &str, width: f32) -> Option<pxui::Image> {
    let id = u64::from_str_radix(sha.get(..16)?, 16).ok()?;
    images.get((id as usize).max(1), path, width, None)
}

/// The rows the transcript shows, by id.
#[cfg(test)]
fn shown(view: &LiveRows) -> Vec<u64> { view.entries.iter().map(|entry| entry.id).collect() }

#[cfg(test)]
fn click(ui: &mut Ui, role: pxui::Role, name: &str, build: &mut dyn FnMut(&mut Ui)) {
    let rect = pxui::testing::find(ui, role, name).unwrap_or_else(|| panic!("no {name:?}"));
    pxui::testing::click(ui, (rect.x + rect.w / 2.0).into(), (rect.y + rect.h / 2.0).into(), build);
    pxui::testing::frame(ui, &[], build);
}

#[cfg(test)]
#[test]
fn subagent_index_refreshes_after_a_cached_replay_and_scope_change() {
    let mut decoder = app_core::conversation::Conversation::default();
    for (seq, sub) in [(1, ""), (2, "helper"), (3, "other"), (4, "helper")] {
        let event = format!(
            r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"_subagent":"{sub}","text":{{"text":"fixture"}}}}}}"#
        );
        decoder.ingest(event.as_bytes()).unwrap();
    }
    let mut rows = decoder.rows().to_vec();
    let mut view = LiveRows::default();
    view.prepare(&[], &rows, "helper");
    assert_eq!(shown(&view), [2, 4]);
    rows.reverse();
    view.changed();
    view.prepare(&[], &rows, "helper");
    assert_eq!(shown(&view), [4, 2]);
    view.prepare(&[], &rows, "");
    assert!(shown(&view).contains(&1) && !shown(&view).contains(&2));
}

#[cfg(test)]
#[test]
fn transcript_index_extends_appends_and_rebuilds_after_replacement() {
    let rows = |id| Row { id, ..Row::default() };
    let mut live: Vec<_> = (3..=10_000).map(rows).collect();
    let earlier = [rows(1), rows(2)];
    let mut view = LiveRows::default();
    view.prepare(&earlier, &live, "");
    assert_eq!(shown(&view).len(), 10_000);

    live.push(Row { hidden: true, ..rows(10_001) });
    live.push(Row { subagent: "helper".into(), ..rows(10_002) });
    view.changed();
    view.prepare(&earlier, &live, "");
    assert_eq!(shown(&view).len(), 10_000);

    live[1].subagent = "helper".into();
    view.invalidate_index();
    view.prepare(&earlier, &live, "helper");
    assert_eq!(shown(&view), [4, 10_002]);
    view.prepare(&earlier[..1], &live, "helper");
    assert_eq!(shown(&view), [4, 10_002]);
}

#[cfg(test)]
#[test]
fn earlier_and_live_rows_share_the_keyed_transcript() {
    use pxui::{testing, Size};
    let earlier = [Row {
        id: 2,
        kind: Kind::Agent,
        text: "Earlier reply".into(),
        ..Row::default()
    }];
    let live = [Row {
        id: 12,
        kind: Kind::User,
        text: "Live prompt".into(),
        ..Row::default()
    }];
    let mut view = LiveRows::default();
    let images = Images::default();
    let filters = SessionQuery::default();
    view.prepare(&earlier, &live, "");
    let mut build = |ui: &mut Ui| {
        ui.column(Node::column().h(Size::Grow), |ui| {
            view.draw(
                ui,
                &earlier,
                &live,
                &images,
                &Store::default(),
                Some(("peer", "chat", &filters)),
            );
        });
    };
    let ui = crate::doc::frames(2, &mut build);
    assert!(testing::find(&ui, pxui::Role::Label, "Earlier reply").is_some());
    assert!(testing::find(&ui, pxui::Role::Label, "Live prompt").is_some());
}

#[cfg(test)]
#[test]
fn live_progress_follows_the_last_message() {
    use pxui::{testing, Role, Size};
    let rows = [
        Row { id: 1, kind: Kind::User, text: "First prompt".into(), ..Row::default() },
        Row { id: 2, kind: Kind::Agent, text: "Latest reply".into(), ..Row::default() },
    ];
    let mut view = LiveRows::default();
    view.prepare(&[], &rows, "");
    view.set_progress(Some((0.0, "Working")));
    let images = Images::default();
    let store = Store::default();
    let ui = crate::doc::frames(2, &mut |ui| {
        ui.column(Node::column().h(Size::Grow), |ui| {
            view.draw(ui, &[], &rows, &images, &store, None);
        });
    });
    let reply = testing::find(&ui, Role::Label, "Latest reply").unwrap();
    let progress = testing::find(&ui, Role::Label, "Writing").unwrap();
    assert!(progress.y >= reply.y + reply.h);
}

#[cfg(test)]
#[test]
fn live_rows_follow_growth_until_the_reader_scrolls_up() {
    use pxui::{FrameIn, Size};
    let images = Images::default();
    let row = |id| Row {
        id,
        kind: Kind::Agent,
        text: "A reply with a variable height. ".repeat((id as usize % 5) + 1),
        ..Row::default()
    };
    let mut rows: Vec<_> = (1..=10_000).map(row).collect();
    let mut view = LiveRows::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    let render = |view: &mut LiveRows, ui: &mut Ui, rows: &[Row]| {
        view.prepare(&[], rows, "");
        let mut builds = 0;
        ui.frame(&FrameIn::new(500.0, 300.0), &mut |ui| {
            builds += 1;
            ui.column(Node::column().h(Size::Grow), |ui| {
                view.draw(ui, &[], rows, &images, &Store::default(), None);
            });
        })
        .unwrap();
        view.finish(ui);
        builds
    };
    let assert_tail = |view: &LiveRows, ui: &Ui| {
        let tail = ui.rect(&view.tail.unwrap());
        let list = ui.rect(&view.list.unwrap());
        assert!((tail.y + TRAIL - list.y - list.h).abs() < 0.1);
    };
    render(&mut view, &mut ui, &rows);
    render(&mut view, &mut ui, &rows);
    let offset = ui.scroll(&view.list.unwrap()).settled;
    assert!(offset > 1_000.0);
    rows.last_mut().unwrap().text.push_str(&"More of the same reply. ".repeat(12));
    view.changed();
    assert_eq!(render(&mut view, &mut ui, &rows), 1, "growing the last row");
    assert_tail(&view, &ui);
    rows.push(row(10_001));
    view.changed();
    // The old last row gets the room between two rows, so its new height takes a second pass.
    assert!(render(&mut view, &mut ui, &rows) <= 2, "appending a row");
    assert_tail(&view, &ui);
    assert!(ui.scroll(&view.list.unwrap()).settled > offset);

    // A frame that ends short of the last row without the reader moving still follows.
    rows.push(row(10_002));
    view.prepare(&[], &rows, "");
    view.follow = false;
    ui.frame(&FrameIn::new(500.0, 300.0), &mut |ui| {
        ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], &rows, &images, &Store::default(), None); });
    }).unwrap();
    view.follow = true;
    assert!(view.finish(&ui) && view.follow);
    render(&mut view, &mut ui, &rows);
    assert_tail(&view, &ui);

    ui.set_scroll_offset(&view.list.unwrap(), 0.0);
    render(&mut view, &mut ui, &rows);
    assert!(!view.follow);
    rows.push(row(10_003));
    view.changed();
    render(&mut view, &mut ui, &rows);
    assert_eq!(ui.scroll(&view.list.unwrap()).settled, 0.0);
    view.jump_to_latest();
    render(&mut view, &mut ui, &rows);
    render(&mut view, &mut ui, &rows);
    assert!(ui.scroll(&view.list.unwrap()).settled > offset);
}

#[test]
fn history_prepend_retains_the_reading_row_at_the_same_offset() {
    use pxui::{FrameIn, Role, testing};
    let earlier = [
        Row { id: 2, kind: Kind::User, text: "A tall history row. ".repeat(12), ..Default::default() },
        Row { id: 3, kind: Kind::User, text: "Short history".into(), ..Default::default() },
    ];
    let rows: Vec<_> = (10..46).map(|id| Row {
        id, kind: Kind::User, text: format!("Message {id}"), ..Default::default()
    }).collect();
    let images = Images::default();
    let store = Store::default();
    let filters = SessionQuery::default();
    let mut view = LiveRows::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let render = |view: &mut LiveRows, ui: &mut Ui, history: &[Row]| {
        let prepended = view.prepare(history, &rows, "");
        ui.frame(&FrameIn::new(500.0, 300.0), &mut |ui| {
            ui.column(Node::column().h_px(240.0), |ui| {
                view.draw(ui, history, &rows, &images, &store, Some(("peer", "chat", &filters)));
            });
        }).unwrap();
        view.finish(ui);
        prepended
    };
    for _ in 0..3 { render(&mut view, &mut ui, &[]); }
    assert!(!view.near_top(&ui));
    ui.set_scroll_offset(&view.list.unwrap(), 11.0);
    for _ in 0..2 { render(&mut view, &mut ui, &[]); }
    assert!(view.near_top(&ui));
    let reading = |ui: &Ui| testing::find(ui, Role::Label, "Message 11").map(|rect| rect.y);
    let before = reading(&ui).expect("message 11 is visible before the page arrives");
    assert!(render(&mut view, &mut ui, &earlier));
    assert!((reading(&ui).unwrap() - before).abs() < 0.01);
    assert!(ui.scroll(&view.list.unwrap()).settled > 11.0, "the viewport moved with the reading row");
    assert!(!render(&mut view, &mut ui, &earlier));
    assert!((reading(&ui).unwrap() - before).abs() < 0.01);
}

#[test]
fn recorded_cell_expands_source_results_and_nested_tool() {
    use crate::doc;
    use pxui::{testing, Role};
    let mut chat = app_core::conversation::Conversation::default();
    for event in [
        r#"{"seq":1,"kind":"tool_call","payload":{"toolCallId":"script-cell-fixture","status":"in_progress","title":"Execute","rawInput":{"code":"text(42)"}}}"#,
        r#"{"seq":2,"kind":"tool_call","payload":{"toolCallId":"child","title":"Read notes","_cell":"script-cell-fixture","status":"in_progress"}}"#,
        r#"{"seq":3,"kind":"tool_call_update","payload":{"toolCallId":"child","_cell":"script-cell-fixture","status":"completed","rawOutput":"Fixture notes"}}"#,
        r#"{"seq":4,"kind":"tool_call_update","payload":{"toolCallId":"script-cell-fixture","status":"completed","rawOutput":{"cell_id":"fixture","output":"42","result":{"ok":true}}}}"#,
    ] {
        chat.ingest(event.as_bytes()).unwrap();
    }
    assert_eq!(chat.rows().iter().filter(|row| !row.hidden).count(), 1);
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    view.prepare(&[], chat.rows(), "");
    let steps: Vec<_> = chat.rows().iter().filter(|row| !row.hidden).collect();
    let line = work::summary(steps.iter().copied(), 0).0;
    let mut build = |ui: &mut Ui| { ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], chat.rows(), &images, &store, None); }); };
    let mut ui = doc::frames(3, &mut build);
    click(&mut ui, Role::Button, &line, &mut build);
    assert!(testing::find(&ui, Role::Label, "Fixture notes").is_none());
    click(&mut ui, Role::Button, &steps[0].cell.as_ref().unwrap().summary(), &mut build);
    assert!(testing::find(&ui, Role::Label, "text(42)").is_some());
    let call = ui.a11y_nodes().iter().rfind(|node| ui.a11y_name_of(node) == "Read notes").unwrap().rect;
    testing::click(&mut ui, (call.x + 1.0).into(), (call.y + 1.0).into(), &mut build);
    testing::frame(&mut ui, &[], &mut build);
    assert!(testing::find(&ui, Role::Label, "Fixture notes").is_some());
}

#[test]
fn message_menu_quotes_the_selected_history_row() {
    use crate::doc;
    use pxui::{testing, Role};
    let rows = [Row { id: 8, kind: Kind::Agent, text: "Selected historical reply".into(), ..Default::default() }];
    let mut view = LiveRows::default();
    view.allow_message_actions(true, true, true, true);
    let images = Images::default();
    let store = Store::default();
    view.prepare(&rows, &[], "");
    let mut build = |ui: &mut Ui| { view.draw(ui, &rows, &[], &images, &store, None); };
    let mut ui = doc::frames(3, &mut build);
    let reply = testing::find(&ui, Role::Label, "Selected historical reply").unwrap();
    super::context_click(&mut ui, reply, &mut build);
    click(&mut ui, Role::MenuItem, "Quote in reply", &mut build);
    assert!(matches!(view.take_message_action(), Some(MessageAction::Quote(text)) if text.as_ref() == "Selected historical reply"));
}

#[test]
fn chat_secondary_press_copies_the_nearest_content_or_the_message_row() {
    use crate::doc;
    use pxui::{testing, Role};
    let text = "Reply **here**\n\n[reference](https://example.invalid/docs)\n\n\x60\x60\x60\nfixture code\n\x60\x60\x60";
    let rows = [Row { id: 1, kind: Kind::Agent, text: text.into(), markdown: Some(std::sync::Arc::new(app_core::markdown::Markdown::parse(text, false, false))), ..Default::default() }];
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    view.prepare(&[], &rows, "");
    let mut build = |ui: &mut Ui| { view.draw(ui, &[], &rows, &images, &store, None); };
    let mut ui = doc::frames(3, &mut build);
    for (caption, label, expected) in [
        ("Reply here", "Copy", text),
        ("reference", "Copy link", "https://example.invalid/docs"),
        ("fixture code", "Copy code", "fixture code"),
    ] {
        // A line fills the column, so aim at its first words.
        let target = pxui::Rect { w: 20.0, ..testing::find(&ui, Role::Label, caption).unwrap() };
        super::context_click(&mut ui, target, &mut build);
        let item = testing::find(&ui, Role::MenuItem, label).unwrap();
        testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
        assert_eq!(ui.clipboard_request().map(str::trim), Some(expected));
    }
    super::select_read_only(&mut ui, "Reply here", 6, 10, &mut build);
    let reply = testing::find(&ui, Role::Label, "Reply here").unwrap();
    assert!(reply.h > 0.0, "styled reply needs a line box for pointer selection");
    super::context_click(&mut ui, reply, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Copy selection").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(ui.clipboard_request(), Some("here"));
    let link = pxui::Rect { w: 20.0, ..testing::find(&ui, Role::Label, "reference").unwrap() };
    super::context_click(&mut ui, link, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Open link").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(view.take_external_link().as_deref(), Some("https://example.invalid/docs"));
}

#[test]
fn transcript_selection_copies_rendered_blocks_and_streamed_rows() {
    use crate::doc;
    use pxui::{Role, testing};
    let mut first = Row { id: 1, text: "**First**\n\nSecond".into(), ..Default::default() };
    first.prepare_markdown(false);
    let last = std::cell::RefCell::new([Row { id: 2, text: "Streaming".into(), ..Default::default() }]);
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    let changed = std::cell::Cell::new(false);
    let mut build = |ui: &mut Ui| {
        let earlier = std::slice::from_ref(&first);
        let rows = last.borrow();
        if changed.replace(false) { view.changed(); }
        view.prepare(earlier, &*rows, "");
        view.draw(ui, earlier, &*rows, &images, &store, None);
    };
    let mut ui = doc::frames(3, &mut build);
    let start = testing::find(&ui, Role::Label, "First").unwrap();
    let end = testing::find(&ui, Role::Label, "Streaming").unwrap();
    super::drag_read_only(&mut ui, start, end, &mut build);
    last.borrow_mut()[0].text.push_str(" grows");
    changed.set(true);
    super::copy_read_only(&mut ui, &mut build);
    assert_eq!(ui.clipboard_request(), Some("First\nSecond\nStreaming"));
}

#[test]
fn a_thought_is_copied_by_dragging_and_folds_by_a_click() {
    use crate::doc;
    use pxui::{Role, testing};
    let rows = [Row { id: 1, kind: Kind::Thought, text: "You are right about it.\n\nSecond part.\n\nThird part.".into(), ..Default::default() },
        Row { id: 2, kind: Kind::Thought, text: "Later.".into(), ..Default::default() }];
    let (mut view, images, store) = (LiveRows::default(), Images::default(), Store::default());
    let mut build = |ui: &mut Ui| {
        view.prepare(&[], &rows, "");
        view.draw(ui, &[], &rows, &images, &store, None);
    };
    let mut ui = doc::frames(3, &mut build);
    let mut press = |ui: &mut Ui, role, name: &str| {
        let at = testing::find(ui, role, name).unwrap_or_else(|| panic!("no {name}"));
        testing::click(ui, (at.x + 20.0).into(), (at.y + 8.0).into(), &mut build);
        for _ in 0..30 { testing::frame(ui, &[], &mut build); }
    };
    press(&mut ui, Role::Button, "Later.");
    assert!(testing::find(&ui, Role::Label, "Third part.").is_none(), "two lines until it is opened");
    press(&mut ui, Role::Label, "You are right about it.");
    let start = testing::find(&ui, Role::Label, "You are right about it.").unwrap();
    let end = testing::find(&ui, Role::Label, "Third part.").expect("a click opens it");
    super::drag_read_only(&mut ui, start, end, &mut build);
    assert!(testing::find(&ui, Role::Label, "Third part.").is_some(), "dragging leaves it open");
    super::copy_read_only(&mut ui, &mut build);
    assert_eq!(ui.clipboard_request(), Some("You are right about it.\nSecond part.\nThird part."));
}

#[test]
fn retry_last_message_uses_the_parent_prompt_and_preserves_attachment_safety() {
    let mut prompt = Row { id: 1, kind: Kind::User, text: "Parent prompt".into(), ..Default::default() };
    let rows = [Row { id: 2, kind: Kind::Agent, text: "Reply".into(), ..Default::default() },
        Row { id: 3, kind: Kind::User, subagent: "helper".into(), text: "Helper prompt".into(), ..Default::default() }];
    assert_eq!(retry_prompt(std::slice::from_ref(&prompt), &rows, &rows[0], true).map(|row| row.text.as_str()), Some("Parent prompt"));
    assert!(retry_prompt(std::slice::from_ref(&prompt), &rows, &rows[1], true).is_none());
    prompt.image = Some(app_core::conversation::Attachment { sha: "a".repeat(64).into(), name: "Fixture".into(), size: Some(12), file: false });
    assert!(retry_prompt(&[prompt], &rows, &rows[0], true).is_none());
}

#[test]
fn a_failed_start_offers_retry_while_the_chat_is_stopped() {
    use crate::doc;
    use pxui::Role;
    let mut chat = app_core::conversation::Conversation::default();
    chat.ingest(br#"{"seq":1,"kind":"notice","payload":{"code":"start_preparation_failed","title":"Couldn't prepare","trace_id":"ab12"}}"#).unwrap();
    let mut view = LiveRows::default();
    let (images, store) = (Images::default(), Store::default());
    view.prepare(&[], chat.rows(), "");
    let ui = doc::frames(3, &mut |ui| { view.draw(ui, &[], chat.rows(), &images, &store, None); });
    assert!(pxui::testing::find(&ui, Role::Button, "Retry").is_none());
    view.stopped = true;
    let mut build = |ui: &mut Ui| { view.draw(ui, &[], chat.rows(), &images, &store, None); };
    let mut ui = doc::frames(3, &mut build);
    click(&mut ui, Role::Button, "Retry", &mut build);
    assert!(matches!(view.take_message_action(), Some(MessageAction::Start(Some(trace))) if trace.as_ref() == "ab12"));
}

#[test]
fn legacy_wait_result_updates_the_cell_and_leaves_no_standalone_wait() {
    use crate::doc;
    use pxui::{testing, Role};
    let mut chat = app_core::conversation::Conversation::default();
    for event in [
        r#"{"seq":1,"kind":"tool_call","payload":{"toolCallId":"execute","title":"mcp__agentpack__execute","rawInput":{"code":"return 42"}}}"#,
        r#"{"seq":2,"kind":"tool_call_update","payload":{"toolCallId":"execute","status":"completed","rawOutput":{"cell_id":"old","running":true}}}"#,
        r#"{"seq":3,"kind":"tool_call","payload":{"toolCallId":"wait","title":"wait_cell","rawInput":{"cell_id":"old"}}}"#,
    ] {
        chat.ingest(event.as_bytes()).unwrap();
    }
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    let build = |view: &mut LiveRows, ui: &mut Ui, chat: &app_core::conversation::Conversation| {
        view.prepare(&[], chat.rows(), "");
        ui.column(Node::column().h(pxui::Size::Grow), |ui| {
            view.draw(ui, &[], chat.rows(), &images, &store, None);
        });
    };
    view.folds.turn((1, work::Part::Group));
    view.folds.turn((1, work::Part::Step));
    let mut ui = doc::frames(3, &mut |ui| build(&mut view, ui, &chat));
    assert!(testing::find(&ui, Role::Button, "wait_cell").is_some());
    chat.ingest(br#"{"seq":4,"kind":"tool_call_update","payload":{"toolCallId":"wait","status":"completed","rawOutput":{"cell_id":"old","output":"Archived output"}}}"#).unwrap();
    view.changed();
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui, &chat));
    assert!(testing::find(&ui, Role::Button, "wait_cell").is_none());
    assert!(testing::find(&ui, Role::Label, "Archived output").is_some());
}

#[cfg(test)]
#[test]
fn an_open_step_loads_its_full_output_and_keeps_the_preview_without_it() {
    use crate::doc;
    use app_core::conversation::tools::Loaded;
    use pxui::{testing, Role};
    let mut chat = app_core::conversation::Conversation::default();
    for event in [
        r#"{"seq":1,"kind":"tool_call","payload":{"toolCallId":"execute","title":"mcp__agentpack__execute","rawInput":{"code":"return 42"}}}"#,
        r#"{"seq":2,"kind":"tool_call_update","payload":{"toolCallId":"execute","status":"completed","rawOutput":{"cell_id":"c","output":"Cut sh"},"fullOutput":{"size":9000,"sha":"aa","node":"desk"}}}"#,
    ] {
        chat.ingest(event.as_bytes()).unwrap();
    }
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    let build = |view: &mut LiveRows, ui: &mut Ui| {
        view.prepare(&[], chat.rows(), "");
        ui.column(Node::column().h(pxui::Size::Grow), |ui| {
            view.draw(ui, &[], chat.rows(), &images, &store, None);
        });
    };
    view.folds.turn((1, work::Part::Group));
    let mut ui = doc::frames(3, &mut |ui| build(&mut view, ui));
    assert!(view.want_output().is_none(), "a closed step asks for nothing");
    view.folds.turn((1, work::Part::Step));
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui));
    let full = view.want_output().unwrap();
    assert_eq!((full.sha.as_ref(), full.node.as_ref()), ("aa", "desk"));
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui));
    assert!(view.want_output().is_none(), "one request per output");
    view.output("aa", None);
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui));
    assert!(testing::find(&ui, Role::Label, "Cut sh").is_some());
    assert!(testing::find(&ui, Role::Label, "Preview. The full output isn't available.").is_some());
    // Closing and opening asks again.
    view.folds.turn((1, work::Part::Step));
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui));
    view.folds.turn((1, work::Part::Step));
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui));
    let sha = view.want_output().unwrap().sha;
    view.output(&sha, Loaded::parse(br#"{"rawOutput":{"cell_id":"c","output":"Cut short no more"}}"#));
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui));
    assert!(testing::find(&ui, Role::Label, "Cut short no more").is_some());
    assert!(testing::find(&ui, Role::Label, "Preview. The full output isn't available.").is_none());
}

#[cfg(test)]
#[test]
fn rows_that_are_all_hidden_leave_nothing_to_show() {
    let mut view = LiveRows::default();
    let hidden = Row { id: 1, hidden: true, ..Row::default() };
    view.prepare(&[], &[hidden.clone()], "");
    assert!(view.is_empty());
    view.prepare(&[], &[hidden, Row { id: 2, kind: Kind::User, text: "Hello".into(), ..Row::default() }], "");
    assert!(!view.is_empty());
}

#[test]
fn a_long_notice_wraps_inside_the_thread() {
    use pxui::{testing, Role};
    let text = "A hook blocked the turn from ending 9 consecutive times, overriding and ending turn. ".repeat(6);
    let mut chat = app_core::conversation::Conversation::default();
    chat.ingest(format!(r#"{{"seq":1,"kind":"notice","payload":{{"title":"{text}"}}}}"#).as_bytes()).unwrap();
    let mut view = LiveRows::default();
    let (images, store) = (Images::default(), Store::default());
    view.prepare(&[], chat.rows(), "");
    let ui = crate::doc::frames(3, &mut |ui| {
        ui.column(Node::column().w_px(400.0), |ui| { view.draw(ui, &[], chat.rows(), &images, &store, None); });
    });
    let rect = testing::find(&ui, Role::Label, text.trim()).or_else(|| testing::find(&ui, Role::Label, &text)).unwrap();
    assert!(rect.w <= 400.0 && rect.h > 40.0, "{rect:?}");
}
