//! A turn's work: one line that opens into its thoughts and steps, as ActivityGroup, ToolRow and ThoughtBlock on the web.
use app_core::conversation::body::{self, Diff, Output, Table};
use app_core::conversation::tools::{self, Full, Loaded, Tool};
use app_core::conversation::{Kind, Row};
use app_core::markdown::Markdown;
use app_core::store::Store;
use std::borrow::Cow;
use std::cell::Cell;
use pxui::theme::{Look, State, States};
use pxui::ui::{Align, Node, Size};
use pxui::geom::Edges;
use pxui::{Flags, Label, Point, Pressable, Response, TextSpan, Ui};

use super::markdown::{self, CopyMenu, Links};
use super::code_text;
use crate::kit::{self, expandable, ink, phone, CTL, FIT, META, SMALL, WASH};
use crate::theme::{ADD, ADD_STRONG, DANGER, DEL, DEL_STRONG, SURFACE, TEXT, TEXT2};

/// A part of the work that opens on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Part { Group, Explored, Step, Lines }

/// The menu of a folded line: Expand or Collapse, and Copy its line.
pub(super) struct FoldMenu {
    at: Point,
    key: (u64, Part),
    open: bool,
    folds: bool,
    line: Box<str>,
}

impl FoldMenu {
    /// Returns whether it is done, and the part to turn over.
    pub fn draw(&self, ui: &mut Ui) -> (bool, Option<(u64, Part)>) {
        let items = [pxui::MenuItem::new(if self.open { "Collapse" } else { "Expand" }), pxui::MenuItem::new("Copy")];
        let picked = kit::menu(ui, "fold-context", self.at, "Step actions", &items[usize::from(!self.folds)..]);
        let chosen = picked.chosen.map(|i| i + usize::from(!self.folds));
        if chosen == Some(1) { let _ = ui.request_clipboard_write(&self.line); }
        (picked.dismissed || chosen.is_some(), (chosen == Some(0)).then_some(self.key))
    }
}

/// Which parts are open, and what the open ones show.
#[derive(Default)]
pub(super) struct Folds {
    /// The parts turned over from how they start.
    turned: Vec<(u64, Part)>,
    views: Vec<View>,
    pub menu: Option<FoldMenu>,
    /// The line a person just opened or closed.
    by_hand: Option<(u64, Part)>,
    /// The newest row of the transcript as first shown. A diff or terminal that arrives later starts open.
    pub settled: u64,
    pub redraw: bool,
    outputs: Outputs,
}

/// The full outputs open steps asked for, by hash.
#[derive(Default)]
struct Outputs {
    held: Vec<(Box<str>, Fetched)>,
    wanted: Vec<Full>,
    /// Counts answers, so open steps are built again.
    answered: u64,
}

enum Fetched { Asked, Missing, Here(Loaded) }

// shortcut: nothing is evicted until the chat changes, so later outputs stay previews past this; evict if people hit it.
const HELD_BYTES: usize = 4 << 20;

impl Outputs {
    fn get(&self, sha: &str) -> Option<&Fetched> { self.held.iter().find(|(held, _)| held.as_ref() == sha).map(|(_, fetched)| fetched) }

    fn loaded(&self, full: &Full) -> Option<&Loaded> {
        match self.get(&full.sha) { Some(Fetched::Here(loaded)) => Some(loaded), _ => None }
    }

    /// What to say under a preview that stands for `fulls`.
    fn note<'a>(&self, fulls: impl Iterator<Item = &'a Full>) -> &'static str {
        let mut note = "";
        for full in fulls {
            match self.get(&full.sha) {
                _ if full.sha.is_empty() => note = "Preview. The full output was deleted.",
                Some(Fetched::Here(_)) => {}
                Some(Fetched::Missing) => note = "Preview. The full output isn't available.",
                _ => return "Preview. Loading the full output…",
            }
        }
        note
    }
}

/// The outputs a step shows as previews.
fn previews(row: &Row) -> impl Iterator<Item = &Full> {
    let tool = row.tool().filter(|_| row.cell.is_none()).and_then(|tool| tool.full.as_deref());
    row.cell.iter().flat_map(|cell| cell.full.iter().map(|(full, _, _)| full)).chain(tool)
}

/// A step as drawn, kept while its line is open.
#[derive(Default)]
struct View {
    id: u64,
    entry: u64,
    stamp: u64,
    open: bool,
    /// Where its text starts in its row's copied text, when it was drawn.
    offset: Option<usize>,
    title: String,
    detail: String,
    reason: String,
    took: String,
    address: Option<Box<str>>,
    code: bool,
    call: bool,
    body: Body,
    note: &'static str,
}

#[derive(Default)]
enum Body {
    #[default]
    Closed,
    Thought { text: Markdown, folds: bool },
    Script { source: Option<Output>, results: Vec<Output> },
    Terminal { command: Option<Output>, output: Output },
    Diffs(Vec<Diff>),
    Result { input: String, tables: Vec<Columns>, output: Option<Output> },
}

/// A table as one text per column: its lines never wrap, so equal line heights keep the rows level.
struct Columns { title: Option<Box<str>>, header: bool, texts: Vec<(String, usize)> }

pub(super) struct Scope<'a> {
    pub store: &'a Store,
    /// The transcript row that holds the work.
    pub entry: u64,
    pub files: bool,
}

/// The one line of a work group.
pub(super) fn summary<'a>(rows: impl DoubleEndedIterator<Item = &'a Row> + Clone, reply: i64) -> (Box<str>, usize) {
    let is_tool = |row: &&Row| row.kind == Kind::Tool;
    let failed = rows.clone().filter(is_tool).filter(|row| row.failed()).count();
    let stamps = rows.clone().filter(|row| row.ts > 0).flat_map(|row| [row.ts, row.tool().map_or(row.ts, |tool| tool.end.max(row.ts))]).chain((reply > 0).then_some(reply));
    let (first, last) = stamps.fold((i64::MAX, 0), |(first, last), ts| (first.min(ts), last.max(ts)));
    let mut line = tools::activity(rows.clone().filter(is_tool));
    if last - first >= 1000 && first != i64::MAX {
        if !line.is_empty() { line.push_str(" · "); }
        line.push_str(&app_core::time::clock((last - first) as u64));
    }
    if line.is_empty() { line = rows.rev().find(|row| row.kind == Kind::Thought).map(|row| tools::thought_gist(&row.text)).unwrap_or_default(); }
    if line.is_empty() { line.push_str("Thought"); }
    (line.into(), failed)
}

/// Changes with what a step shows, without reading its text.
pub(super) fn stamp(row: &Row) -> u64 {
    let calls = row.cell.as_ref().map_or(0, |cell| cell.calls.iter().map(|(_, call)| 1 + call.status.len() as u64).sum::<u64>() + cell.output.len() as u64 + u64::from(cell.running));
    [row.tool().map_or(0, |tool| tool.end as u64), row.status.len() as u64, row.text.len() as u64, calls]
        .into_iter().fold(row.id, |hash, value| (hash.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95))
}

fn took(ms: i64) -> String {
    let seconds = (ms + 500) / 1000;
    if seconds < 60 { format!("{seconds} s") } else { format!("{} m {} s", seconds / 60, seconds % 60) }
}

impl View {
    fn new(row: &Row, store: &Store, turned: bool, fresh: bool, stamp: u64, outputs: &Outputs) -> Self {
        let mut view = Self { id: row.id, stamp, open: turned, ..Self::default() };
        if row.kind == Kind::Thought {
            let steps = tools::thought_steps(&row.text);
            let text = if steps.is_empty() {
                Markdown::parse(&row.text, false, true)
            } else {
                let text = steps.join(" · ");
                Markdown { blocks: Vec::new(), text }
            };
            view.title = row.text.clone();
            view.body = Body::Thought { text, folds: steps.is_empty() };
            return view;
        }
        if let Some(cell) = &row.cell {
            view.title = cell.summary();
            if !cell.error.is_empty() { view.reason = "failed".into(); }
            if turned {
                let quiet = cell.calls().next().is_some();
                let mut output = Cow::Borrowed(cell.output.as_ref());
                let mut result = if cell.error.is_empty() { &cell.result } else { &cell.error };
                // From the end, so the earlier spans still fit.
                for (full, start, end) in cell.full.iter().rev() {
                    let Some(loaded) = outputs.loaded(full) else { continue };
                    let answer = if cell.error.is_empty() { &loaded.result } else { &loaded.error };
                    if *end == cell.output.len() && !result.is_empty() && !answer.is_empty() { result = answer; }
                    output.to_mut().replace_range(*start..*end, &loaded.output);
                }
                view.body = Body::Script {
                    source: (!cell.source.is_empty()).then(|| body::source(&cell.source, "typescript")),
                    results: [output.as_ref(), result.as_ref()].into_iter().filter(|text| !quiet && !text.is_empty()).map(|text| Output::new(text, None)).collect(),
                };
                if !quiet { view.note = outputs.note(previews(row)); }
            }
            return view;
        }
        let none = Tool::default();
        let tool = row.tool().unwrap_or(&none);
        let mcp = tool.mcp(&row.title);
        let shell = mcp.is_none() && tool.shell();
        let command = if shell { tool.command() } else { "" };
        let loaded = tool.full.as_deref().and_then(|full| outputs.loaded(full));
        let output = loaded.map_or(row.text.as_str(), |loaded| &loaded.output).trim_end();
        let app = mcp.as_ref().is_some_and(|call| call.server == "agentpack" && call.tool == "start_app");
        match &mcp {
            Some(call) => {
                let named = |id: &str| {
                    let bare = id.strip_prefix("session-").unwrap_or(id);
                    let row = store.sessions.iter().find(|row| row.id.strip_prefix("session-").unwrap_or(&row.id) == bare);
                    row.map_or_else(|| bare.chars().take(8).collect(), |row| crate::shell::build_list::session_label(row).into())
                };
                let machine = |id: &str| store.gateways.iter().find(|node| node.id.as_ref() == id && !node.name.is_empty()).map_or(id, |node| &node.name).to_owned();
                (view.title, view.detail) = tools::mcp_label(call, row.status == "in_progress", &named, &machine);
                view.call = true;
                if row.status == "failed" { view.reason = tools::failure_reason(output).into(); }
                if app && row.status == "completed" { (view.address, view.reason) = tools::started_app(output); }
            }
            None if command.is_empty() => view.title = tool.title(&row.title).into(),
            None => view.title = command.into(),
        }
        view.code = shell;
        if row.ts > 0 && tool.end - row.ts >= 1000 { view.took = took(tool.end - row.ts); }
        let changes = tool.edits.iter().any(|edit| !edit.old.is_empty() || !edit.new.is_empty());
        let terminal = if !shell { "" } else if !output.is_empty() { output } else if tool.kind.as_ref() == "terminal" { command } else { "" };
        view.open = turned ^ (fresh && (changes || !terminal.is_empty()));
        if !view.open { return view; }
        view.note = outputs.note(previews(row));
        view.body = if changes {
            Body::Diffs(tool.edits.iter().filter(|edit| !edit.old.is_empty() || !edit.new.is_empty()).map(Diff::new).collect())
        } else if !terminal.is_empty() {
            Body::Terminal { command: command.contains('\n').then(|| body::source(command, "bash")), output: Output::new(terminal, None) }
        } else {
            let tables: Vec<_> = if mcp.is_some() { body::tables(output) } else { Vec::new() }.into_iter().map(Columns::new).collect();
            let output = (tables.is_empty() && !output.is_empty()).then(|| Output::new(output, tool.path()));
            Body::Result { input: tool.input_line(&row.title), tables, output }
        };
        view
    }

    /// The texts it shows, in the order they are drawn.
    fn texts<'a>(&'a self, lines: bool, visit: &mut dyn FnMut(&'a str)) {
        let part = |output: &'a Output| shown(output, lines).0;
        match &self.body {
            Body::Closed => {}
            Body::Thought { text, .. } => visit(&text.text),
            Body::Script { source, results } => source.iter().chain(results).for_each(|output| visit(part(output))),
            Body::Terminal { command, output } => command.iter().chain([output]).for_each(|output| visit(part(output))),
            Body::Diffs(diffs) => diffs.iter().flat_map(|diff| &diff.lines).for_each(|line| visit(&line.text)),
            Body::Result { tables, output, .. } => {
                tables.iter().flat_map(|table| &table.texts).for_each(|(text, _)| visit(text));
                output.iter().for_each(|output| visit(part(output)));
            }
        }
    }
}

impl Columns {
    fn new(table: Table) -> Self {
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or_default();
        let texts = (0..columns).map(|column| {
            let mut text = String::new();
            for (i, row) in table.rows.iter().enumerate() {
                if i > 0 { text.push('\n'); }
                // A cell is one line, as nowrap leaves it.
                for (i, word) in row.get(column).map_or("", |cell| cell).split_whitespace().enumerate() { if i > 0 { text.push(' '); } text.push_str(word); }
            }
            let first = text.find('\n').unwrap_or(text.len());
            (text, first)
        }).collect();
        Self { title: table.title, header: table.header, texts }
    }
}

// The text and the numbers of an output, cut at its preview.
fn shown(output: &Output, all: bool) -> (&str, Option<&str>) {
    if all { return (&output.text, output.numbers.as_deref()); }
    (&output.text[..output.preview[0]], output.numbers.as_deref().map(|numbers| &numbers[..output.preview[1]]))
}

fn step_text() -> Label { META.color(TEXT) }

/// The wash of a line whose menu is open.
const HELD: States = States::of(super::HELD);

/// A line that opens: 28 px at least, on the press wash under the pointer.
fn fold_row(ui: &mut Ui, key: &'static str, name: &str, open: bool, held: bool, f: impl FnMut(&mut Ui, State)) -> Response {
    let press = kit::press(ui, key, name, Node::row().w(Size::Grow).min_h(*CTL).gap(12.0).align(Align::Center), &Pressable::DEFAULT.look(if held { &HELD } else { &WASH }), f);
    expandable(ui, &press.handle, open);
    press
}

/// What a line opened shows: opened `by_hand` it unrolls.
fn unrolled(ui: &mut Ui, by_hand: bool, f: impl FnMut(&mut Ui)) { crate::motion::live(ui, "body", crate::motion::Move::Unfold, by_hand, f); }

impl Folds {
    pub fn want_output(&mut self) -> Option<Full> { self.outputs.wanted.pop() }

    /// The request could not be sent yet.
    pub fn keep_wanting(&mut self, full: Full) { self.outputs.wanted.push(full); }

    pub fn output(&mut self, sha: &str, loaded: Option<Loaded>) {
        let held: usize = self.outputs.held.iter().filter_map(|(_, fetched)| if let Fetched::Here(loaded) = fetched { Some(loaded.output.len()) } else { None }).sum();
        let Some((_, fetched)) = self.outputs.held.iter_mut().find(|(wanted, _)| wanted.as_ref() == sha) else { return };
        *fetched = loaded.filter(|loaded| held + loaded.output.len() <= HELD_BYTES).map_or(Fetched::Missing, Fetched::Here);
        self.outputs.answered += 1;
        self.redraw = true;
    }

    pub fn turn(&mut self, key: (u64, Part)) {
        self.redraw = true;
        // Opening something again asks again for what could not be read.
        self.outputs.held.retain(|(_, fetched)| !matches!(fetched, Fetched::Missing));
        self.by_hand = Some(key);
        match self.turned.iter().position(|turned| *turned == key) {
            Some(i) => { self.turned.swap_remove(i); }
            None => self.turned.push(key),
        }
        if key.1 == Part::Group { self.views.retain(|view| view.entry != key.0); }
    }

    fn held(&self, key: (u64, Part)) -> bool { self.menu.as_ref().is_some_and(|menu| menu.key == key) }

    fn turned(&self, id: u64, part: Part) -> bool { self.turned.contains(&(id, part)) }

    /// The whole turn's work. `steps` are rows of `at`.
    pub fn draw<'a>(&mut self, ui: &mut Ui, scope: &Scope<'_>, line: &str, failed: usize, steps: &[usize], at: &dyn Fn(usize) -> &'a Row, links: &mut Links) {
        let open = self.turned(scope.entry, Part::Group);
        let press = fold_row(ui, "work", line, open, self.held((scope.entry, Part::Group)), |ui, _| {
            ui.label(line, SMALL.color(TEXT2).ellipsis());
            if failed > 0 { ui.label_fmt(format_args!("{failed} failed"), SMALL.weight(600).color(DANGER)); }
        });
        self.respond(ui, &press, (scope.entry, Part::Group), open, line);
        if !open { return; }
        let by_hand = self.by_hand.take_if(|key| *key == (scope.entry, Part::Group)).is_some();
        for view in self.views.iter_mut().filter(|view| view.entry == scope.entry) { view.offset = None; }
        let offset = Cell::new(0);
        unrolled(ui, by_hand, |ui| { ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(16.0)), |ui| {
            let mut i = 0;
            while i < steps.len() {
                let row = at(steps[i]);
                // Two or more looks in a row fold into one line that names what was looked at.
                let run = steps[i..].iter().take_while(|&&step| at(step).explores()).count();
                if run > 1 { self.explored(ui, scope, &steps[i..i + run], at, &offset, links); } else { self.step(ui, scope, row, &offset, links); }
                i += run.max(1);
            }
        }); });
    }

    fn respond(&mut self, ui: &mut Ui, press: &Response, key: (u64, Part), open: bool, line: &str) {
        if press.clicked { self.turn(key); }
        if let Some(at) = super::context_point(ui, &press.handle) { self.menu = Some(FoldMenu { at, key, open, folds: true, line: line.into() }); }
    }

    fn explored<'a>(&mut self, ui: &mut Ui, scope: &Scope<'_>, steps: &[usize], at: &dyn Fn(usize) -> &'a Row, offset: &Cell<usize>, links: &mut Links) {
        let id = at(steps[0]).id;
        let mut names: Vec<String> = Vec::new();
        for step in steps { let name = at(*step).explored(); if !names.contains(&name) { names.push(name); } }
        let names = names.join(", ");
        ui.id(!id, |ui| {
            let open = self.turned(id, Part::Explored);
            let press = fold_row(ui, "explored", "Explored", open, self.held((id, Part::Explored)), |ui, _| {
                ui.label("Explored", step_text());
                ui.label(&names, META.grow().ellipsis());
            });
            self.respond(ui, &press, (id, Part::Explored), open, &format!("Explored {names}"));
            if open {
                let by_hand = self.by_hand.take_if(|key| *key == (id, Part::Explored)).is_some();
                unrolled(ui, by_hand, |ui| { ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(12.0)), |ui| {
                    for step in steps { self.step(ui, scope, at(*step), offset, links); }
                }); });
            }
        });
    }

    fn view(&mut self, row: &Row, scope: &Scope<'_>) -> usize {
        let turned = self.turned(row.id, Part::Step);
        let now = stamp(row).wrapping_add(self.outputs.answered << 16).wrapping_add(u64::from(turned) << 1).wrapping_add((scope.store.sessions.len() + scope.store.gateways.len()) as u64);
        let old = self.views.iter().position(|view| view.id == row.id && view.entry == scope.entry);
        if let Some(i) = old.filter(|&i| self.views[i].stamp == now) { return i; }
        let view = View { entry: scope.entry, ..View::new(row, scope.store, turned, row.id > self.settled, now, &self.outputs) };
        if view.open {
            for full in previews(row) {
                if !full.sha.is_empty() && self.outputs.get(&full.sha).is_none() {
                    self.outputs.held.push((full.sha.clone(), Fetched::Asked));
                    self.outputs.wanted.push(full.clone());
                }
            }
        }
        match old {
            Some(i) => { self.views[i] = view; i }
            None => { self.views.push(view); self.views.len() - 1 }
        }
    }

    fn step(&mut self, ui: &mut Ui, scope: &Scope<'_>, row: &Row, offset: &Cell<usize>, links: &mut Links) {
        let i = self.view(row, scope);
        let mut view = std::mem::take(&mut self.views[i]);
        // Its nested calls look for their own views meanwhile.
        self.views[i].stamp = u64::MAX;
        view.offset = Some(offset.get());
        ui.id(row.id, |ui| if let Body::Thought { text, folds } = &view.body { self.thought(ui, scope, row, view.open, text, *folds, offset, links) } else { self.tool(ui, scope, row, &view, offset, links) });
        self.views[i] = view;
    }

    fn thought(&mut self, ui: &mut Ui, scope: &Scope<'_>, row: &Row, open: bool, text: &Markdown, folds: bool, offset: &Cell<usize>, links: &mut Links) {
        let key = (row.id, Part::Step);
        let node = Node::column().w(Size::Grow).pad_y(2.0);
        let node = if self.held(key) { node.look(super::HELD) } else { node };
        let offset = offset.replace(offset.get() + text.text.len() + 1);
        let mut inner = Links { files: scope.files, row_selection: true, offset, ..Links::default() };
        let handle = if folds {
            let press = kit::press(ui, "thought", "Thought", node, &Pressable::DEFAULT, |ui, _| {
                if open { markdown::draw(ui, text, scope.store, "Session", TEXT2, &mut inner); } else { markdown::clamped(ui, text, scope.store, TEXT2, &mut inner); }
            });
            expandable(ui, &press.handle, open);
            if (press.clicked || inner.clicked) && inner.untouched() { self.turn(key); }
            press.handle
        } else {
            ui.column(node.flags(super::CONTEXT_HIT), |ui| { markdown::selectable_label(ui, &text.text, META.line_height(if phone() { 19.25 } else { 16.5 }).wrap().grow(), Some(offset), &mut inner.copy); })
        };
        if let Some(at) = super::context_point(ui, &handle) { self.menu = Some(FoldMenu { at, key, open, folds, line: row.text.as_str().into() }); }
        links.take(inner);
    }

    fn tool(&mut self, ui: &mut Ui, scope: &Scope<'_>, row: &Row, view: &View, offset: &Cell<usize>, links: &mut Links) {
        let script = row.cell.is_some();
        let mut opened = false;
        let press = fold_row(ui, "step", &view.title, view.open, self.held((row.id, Part::Step)), |ui, _| {
            if script {
                ui.label(&view.title, step_text().color(if view.reason.is_empty() { TEXT2 } else { DANGER }).grow().ellipsis());
                return;
            }
            if view.call {
                ui.row(Node::row().w(Size::Grow).gap(4.0), |ui| {
                    ui.label(&view.title, step_text());
                    if !view.detail.is_empty() { ui.label(&view.detail, META.ellipsis()); }
                });
            } else {
                ui.label(&view.title, if view.code { code_text().line_height(if phone() { 20.3 } else { 17.4 }) } else { step_text() }.grow().ellipsis());
            }
            if !view.reason.is_empty() { ui.label(&view.reason, META.color(DANGER).ellipsis()); }
            if view.address.is_some() { opened = kit::text_button(ui, "open", "Open", step_text().weight(700), TEXT, *CTL, true).clicked; }
            if !view.took.is_empty() { ui.label(&view.took, *META); }
            match row.status.as_str() {
                "failed" => { ui.label("failed", META.weight(600).color(DANGER)); }
                "in_progress" if view.title != "Starting app" && view.title != "Restarting app" => { ui.label("running", *META); }
                _ => {}
            }
        });
        if opened { links.web = view.address.clone(); } else { self.respond(ui, &press, (row.id, Part::Step), view.open, &view.title); }
        if !view.open { return; }
        let all = self.turned(row.id, Part::Lines);
        let mut more = false;
        let place = &|text: &str| offset.replace(offset.get() + text.len() + 1);
        let by_hand = self.by_hand.take_if(|key| *key == (row.id, Part::Step)).is_some();
        unrolled(ui, by_hand, |ui| { match &view.body {
            Body::Closed | Body::Thought { .. } => {}
            Body::Script { source, results } => {
                ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(12.0).b(4.0)), |ui| {
                    if let Some(source) = source { frame(ui, "source", None, source, true, place, &mut links.copy); }
                    for (i, result) in results.iter().enumerate() { ui.id(i as u64, |ui| more |= frame(ui, "result", None, result, all, place, &mut links.copy)); }
                    if let Some(cell) = &row.cell { for call in cell.calls() { self.step(ui, scope, call, offset, links); } }
                });
            }
            Body::Terminal { command, output } => more = frame(ui, "terminal", command.as_ref(), output, all, place, &mut links.copy),
            Body::Diffs(diffs) => {
                ui.column(Node::column().w(Size::Grow).gap(6.0).padding(Edges::ZERO.t(4.0)), |ui| {
                    for (i, diff) in diffs.iter().enumerate() { ui.id(i as u64, |ui| draw_diff(ui, diff, place, &mut links.copy)); }
                });
            }
            Body::Result { input, tables, output } => {
                ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(20.0)), |ui| {
                    if !input.is_empty() { ui.label(input, code_text().color(TEXT2).grow().ellipsis()); }
                    if !tables.is_empty() { draw_tables(ui, tables, place, &mut links.copy); }
                    if let Some(output) = output { more = frame(ui, "output", None, output, all, place, &mut links.copy); }
                });
            }
        }
        if !view.note.is_empty() { ui.row(FIT.padding(Edges::ZERO.l(20.0)), |ui| { ui.label(view.note, *META); }); }
        });
        if more { self.turn((row.id, Part::Lines)); }
    }

    /// Writes what the open steps of `entry` show, each at the offset it was drawn with.
    pub fn write(&self, entry: u64, write: &mut dyn FnMut(&str)) {
        let mut views: Vec<_> = self.views.iter().filter(|view| view.entry == entry && view.offset.is_some()).collect();
        views.sort_by_key(|view| view.offset);
        let mut first = true;
        for view in views {
            view.texts(self.turned(view.id, Part::Lines), &mut |text| {
                if !std::mem::take(&mut first) { write("\n"); }
                write(text);
            });
        }
    }
}

type Place<'a> = dyn Fn(&str) -> usize + 'a;

/// Output in its own scroll, 320 px high at most. Returns whether all of its lines were asked for.
fn frame(ui: &mut Ui, key: &'static str, command: Option<&Output>, output: &Output, all: bool, place: &Place<'_>, copy: &mut Option<CopyMenu>) -> bool {
    let mut more = false;
    let style = code_text().line_height(if phone() { 21.0 } else { 18.0 });
    let pad = Edges::new(8.0, 6.0, 8.0, 6.0);
    ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(4.0)), |ui| {
        kit::scroll(ui, key, Node::column().w(Size::Grow).h(Size::Fit).max_h(320.0), |ui| {
            if let Some(command) = command {
                ui.row(Node::row().w(Size::Grow).padding(pad), |ui| {
                    ui.label("$ ", style.color(TEXT2).wrap_spaces());
                    ui.column(Node::column().w(Size::Grow), |ui| markdown::code_lines(ui, &command.text, &command.marks, style.color(TEXT2).wrap().grow(), Some(place(&command.text)), copy));
                });
            }
            let (text, numbers) = shown(output, all);
            let offset = Some(place(text));
            ui.row(Node::row().w(Size::Grow), |ui| {
                if let Some(numbers) = numbers {
                    ui.column(Node::column().w(Size::Fit).pad(6.0), |ui| { ui.label(numbers, style.color(TEXT2).wrap()); });
                }
                if output.code {
                    let node = ui.node("code", Node::column().w(Size::Grow).flags(Flags::SCROLL_X.or(Flags::CLIP)));
                    ui.within(&node, &mut |ui| { ui.column(Node::column().padding(pad), |ui| markdown::code_lines(ui, text, &output.marks, style, offset, copy)); });
                } else {
                    ui.column(Node::column().w(Size::Grow).padding(pad), |ui| markdown::code_lines(ui, text, &output.marks, style.wrap().grow(), offset, copy));
                }
            });
            if text.len() < output.text.len() {
                ui.row(FIT.pad_x(8.0).pad_y(4.0), |ui| more = kit::text_button(ui, "all", &format!("Show all {} lines", output.lines), kit::BODY.weight(600), TEXT, *CTL, true).clicked);
            }
        });
    });
    more
}

fn draw_tables(ui: &mut Ui, tables: &[Columns], place: &Place<'_>, copy: &mut Option<CopyMenu>) {
    let cell = META.line_height(if phone() { 26.0 } else { 23.0 });
    ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(4.0)), |ui| {
        kit::scroll(ui, "tables", Node::column().w(Size::Grow).h(Size::Fit).max_h(320.0), |ui| {
            for (i, table) in tables.iter().enumerate() {
                ui.id(i as u64, |ui| {
                    if let Some(title) = &table.title { ui.row(FIT.padding(Edges::new(8.0, 6.0, 8.0, 2.0)), |ui| { ui.label(title, META.weight(500)); }); }
                    let node = ui.node("rows", Node::row().w(Size::Grow).flags(Flags::SCROLL_X.or(Flags::CLIP)));
                    // Columns as wide as their text share what is left by their widths, as a table that fills its box does.
                    let room = ui.rect(&node).w;
                    let width = |ui: &mut Ui, text: &str| ui.text_service().measure(text, cell.wrap_spaces(), None).map_or(0.0, |size| size.width.ceil()) + 16.0;
                    let whole: f32 = table.texts.iter().map(|(text, _)| width(ui, text)).sum();
                    let share = (room / whole.max(1.0)).max(1.0);
                    ui.within(&node, &mut |ui| {
                        for (column, (text, first)) in table.texts.iter().enumerate() {
                            let w = width(ui, text) * share;
                            ui.id(column as u64, |ui| {
                                ui.column(Node::column().w_px(w).pad_x(8.0), |ui| {
                                    let color = if !table.header && column == 0 { TEXT2 } else { TEXT };
                                    let head = [TextSpan::new(0, *first as u32).weight(500).color(ink(TEXT2))];
                                    let spans = if table.header && *first > 0 { &head[..] } else { &[] };
                                    markdown::spanned(ui, text, cell.color(color).wrap_spaces(), spans, Some(place(text)), copy);
                                });
                            });
                        }
                    });
                });
            }
        });
    });
}

fn draw_diff(ui: &mut Ui, diff: &Diff, place: &Place<'_>, copy: &mut Option<CopyMenu>) {
    let style = code_text();
    ui.column(Node::column().w(Size::Grow), |ui| {
        if !diff.path.is_empty() {
            ui.row(Node::row().w(Size::Grow).pad_x(6.0).pad_y(4.0).look(Look::NONE.fill(ink(SURFACE))), |ui| {
                if let Some(menu) = markdown::copy_label(ui, &diff.path, style.color(TEXT2).wrap().grow(), "Copy path") { *copy = Some(menu); }
            });
        }
        ui.column(Node::column().w(Size::Grow).gap(1.0).pad_y(2.0), |ui| {
            for (i, line) in diff.lines.iter().enumerate() {
                let (fill, strong, color, sign) = if line.added { (ADD, ADD_STRONG, TEXT2, "+") } else { (DEL, DEL_STRONG, DANGER, "−") };
                ui.id(i as u64, |ui| {
                    let row = ui.row(Node::row().w(Size::Grow).gap(4.0).pad_x(4.0).pad_y(1.0).look(Look::NONE.fill(ink(fill))).flags(super::CONTEXT_HIT), |ui| {
                        ui.row(Node::row().w_px(40.0).justify(pxui::ui::Justify::End), |ui| { ui.label_fmt(format_args!("{}", line.number), style.color(TEXT2)); });
                        ui.row(Node::row().w_px(16.0), |ui| { ui.label(sign, style.color(color)); });
                        let mut spans = [TextSpan::new(0, 0); markdown::SPANS];
                        let marks = &line.marks[..line.marks.len().min(markdown::SPANS)];
                        for (span, mark) in spans.iter_mut().zip(marks) {
                            *span = markdown::diff_span(mark, line.text.len(), strong);
                        }
                        markdown::spanned(ui, &line.text, style.color(color).wrap().grow(), &spans[..marks.len()], Some(place(&line.text)), copy);
                    });
                    if let Some(at) = super::context_point(ui, &row).filter(|_| copy.is_none()) { *copy = Some(CopyMenu::new(at, "Copy line", &line.text)); }
                });
            }
            if diff.cut { ui.row(FIT.pad_x(6.0).pad_y(4.0), |ui| { ui.label("Showing the first 400 changed lines", *META); }); }
        });
    });
}

/// What the agent is doing now, for the Working line, and since when.
pub(super) fn phase<'a>(rows: impl DoubleEndedIterator<Item = &'a Row> + Clone, running: &dyn Fn(&Row) -> bool) -> (Cow<'static, str>, i64) {
    let tools = rows.clone().filter(|row| row.kind == Kind::Tool);
    if let Some((row, cell)) = tools.clone().rev().find_map(|row| row.cell.as_ref().filter(|cell| cell.error.is_empty() && (cell.running || row.status == "in_progress")).map(|cell| (row, cell))) {
        let call = cell.calls().rfind(|call| call.status == "in_progress");
        return (cell.running_label().into(), call.map_or(row.ts, |call| call.ts));
    }
    let helpers = rows.clone().filter(|row| row.kind == Kind::Subagent && running(row)).count();
    if helpers > 0 { return (format!("{helpers} {} working", if helpers == 1 { "helper" } else { "helpers" }).into(), 0); }
    let last = rows.clone().rfind(|row| !matches!(row.kind, Kind::Plan | Kind::Goal));
    let compacting = last.filter(|row| row.status == "in_progress" && matches!(row.extra.as_deref(), Some(app_core::conversation::Extra::Notice(notice)) if notice.code.as_ref() == "compaction"));
    if let Some(row) = compacting { return ("Compacting context".into(), row.ts); }
    if let Some(row) = last.filter(|row| row.kind == Kind::Thought) { return ("Thinking".into(), row.ts); }
    if let Some(row) = tools.rev().find(|row| row.cell.is_none() && row.status == "in_progress") { return (tools::running_label(row).into(), row.ts); }
    let label = if last.is_some_and(|row| row.kind == Kind::Agent) { "Writing" } else { "Working" };
    (label.into(), last.map_or(0, |row| row.ts))
}

