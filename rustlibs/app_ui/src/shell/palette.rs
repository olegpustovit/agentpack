use app_core::store::{SessionRow, Store};
use pxui::geom::Edges;
use pxui::ui::{Align, Node, Pick, Size};
use pxui::{KeyCode, Mods, Overlay, PickRow, Picker, Point, Presentation, Ui};
use app_core::readers::session_actions::SessionChange;

use super::Shell;
use super::build_list::{harness_name, machine_name, machine_rank, session_label};
use crate::kit::{self, BODY, KEYS, META, S};
use crate::{Route, SessionQuery};

pub(super) const COMMAND: Mods = if cfg!(any(target_os = "macos", target_os = "ios")) {
    Mods::META
} else {
    Mods::CTRL
};

const MAC: bool = cfg!(any(target_os = "macos", target_os = "ios"));

const SHORTCUTS: &[(&str, &str)] = &[
    ("Command palette", if MAC { "⌘K" } else { "Ctrl+K (Ctrl+Shift+K in a terminal)" }),
    ("Toggle terminal", if MAC { "⌘J / Ctrl+`" } else { "Ctrl+J / Ctrl+`" }),
    ("New shell", "Ctrl+Shift+`"),
    ("Next session that needs you", if MAC { "⌘⇧J" } else { "Ctrl+Shift+J" }),
    ("Agents, Build, System", if MAC { "G then 1–3, or ⌥⌘1–3" } else { "G then 1–3, or Ctrl+1–3" }),
    ("Filter the list", if MAC { "⌘F" } else { "Ctrl+F" }),
    ("Rename a session", "F2"),
    ("Answer a permission card", "Tab, then Enter on your choice"),
    ("Send a message, start a chat", "Enter"),
    ("Interrupt with a queued message", if MAC { "⌘↵" } else { "Ctrl+↵" }),
    ("List shortcuts", "?"),
];

#[derive(Clone, Copy)]
enum Target {
    Session(usize),
    New,
    Agents,
    Build,
    System(&'static str),
    Terminal(bool),
    Install,
    Stop,
    Close,
    Fork,
    CopyLink,
    PullRequest,
    Compact,
    RetryActivity,
    CopyActivityTrace,
    DismissActivity,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Context {
    git: Option<&'static str>,
    compact: bool,
    activity: Option<(&'static str, bool, bool)>,
}

struct Entry {
    target: Target,
    label: Box<str>,
    /// Shown behind the label (from "·") or, a key, at the row's end.
    note: Box<str>,
    group: &'static str,
    score: u8,
}

pub(super) struct Palette {
    pub open: bool,
    query: String,
    entries: Vec<Entry>,
    dirty: bool,
    context: Context,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            open: false,
            query: String::with_capacity(256),
            entries: Vec::new(),
            dirty: true,
            context: Context::default(),
        }
    }
}

pub(super) fn needs_you(row: &SessionRow) -> bool {
    row.reachable
        && row.running
        && row.ended_at.is_none()
        && row.closed_at.is_none()
        && row.archived_at.is_none()
        && row.conversation_state.as_ref() == "needs_you"
}

fn current(route: &Route, row: &SessionRow) -> bool {
    matches!(route, Route::Session { machine, id, .. } if machine == &row.node_id && id == &row.id)
}

pub(super) fn next_needs_you<'a>(route: &Route, store: &'a Store) -> Option<&'a SessionRow> {
    let mut waiting: Vec<_> = store.sessions.iter().filter(|row| needs_you(row)).collect();
    waiting.sort_by_key(|row| machine_rank(store, row));
    let mut waiting = waiting.into_iter();
    let first = waiting.next()?;
    if current(route, first) || waiting.by_ref().any(|row| current(route, row)) {
        waiting.next().or(Some(first))
    } else {
        Some(first)
    }
}

fn score(label: &str, detail: &str, query: &str) -> u8 {
    if !query
        .split_whitespace()
        .all(|word| label.contains(word) || detail.contains(word))
    {
        return 0;
    }
    if label.starts_with(query) {
        4
    } else if label
        .split(|c: char| c.is_whitespace() || "/·._-".contains(c))
        .any(|word| word.starts_with(query))
    {
        3
    } else if label.contains(query) {
        2
    } else {
        1
    }
}

impl Palette {
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub fn open(&mut self, shortcuts: bool) {
        self.open = true;
        self.query.clear();
        if shortcuts {
            self.query.push('?');
        }
        self.invalidate();
    }

    pub fn prepare(&mut self, store: &Store, route: &Route, crew: bool) {
        if !self.open || !self.dirty {
            return;
        }
        self.dirty = false;
        self.entries.clear();
        let query = self.query.trim().to_lowercase();
        if query.starts_with('?') {
            return;
        }
        // `words` match as the label does, ranked below it.
        let mut push = |target, group, label: &str, note: &str, words: &str| {
            let rank = score(&label.to_lowercase(), &words.to_lowercase(), &query);
            if rank != 0 {
                self.entries.push(Entry { target, label: label.into(), note: note.into(), group, score: rank });
            }
        };
        let mut sessions: Vec<_> = store.sessions.iter().enumerate().collect();
        sessions.sort_by_key(|(_, row)| machine_rank(store, row));
        let mut chats = |group, closed: &str, include: &dyn Fn(&SessionRow) -> bool| {
            for &(index, row) in sessions.iter().filter(|(_, row)| include(row)) {
                let folder = row.directory.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
                let (agent, machine) = (harness_name(&row.harness), machine_name(store, row));
                let words = format!("{agent} · {} · {} · {machine}", row.mode, row.directory);
                push(Target::Session(index), group, &session_label(row), &format!("· {closed}{folder} · {machine}"), &words);
            }
        };
        chats("Needs you", "", &needs_you);
        if !query.is_empty() {
            chats("Sessions", "", &|row| row.closed_at.is_none() && row.archived_at.is_none() && !needs_you(row));
            chats("History", "Closed · ", &|row| row.closed_at.is_some() && row.parent_id.is_empty());
        }
        const HERE: &str = "This session";
        if let Some(row) = store.sessions.iter().find(|row| current(route, row)) {
            let live = row.reachable && row.archived_at.is_none();
            if row.transport.as_ref() == "acp" && row.archived_at.is_none() {
                push(Target::Terminal(false), HERE, "Toggle terminal", if MAC { "⌘J" } else { "Ctrl+J" }, "");
                if row.reachable { push(Target::Terminal(true), HERE, "New shell", "Ctrl+Shift+`", ""); }
            }
            if SessionChange::Stop.allowed(row) { push(Target::Stop, HERE, &format!("Stop {}…", harness_name(&row.harness)), "", ""); }
            if row.reachable && !row.directory.is_empty() { push(Target::Install, HERE, "Install package…", "", ""); }
            if live && row.closed_at.is_none() { push(Target::Close, HERE, if super::build_list::busy(store, row) { "Close session…" } else { "Close session" }, "", ""); }
            if SessionChange::Fork.allowed(row) { push(Target::Fork, HERE, "Fork conversation", "", ""); }
            // The web has no such command, so it shows only when asked for.
            if !query.is_empty() { push(Target::CopyLink, HERE, "Copy link", "", ""); }
        }
        if let Some(label) = self.context.git { push(Target::PullRequest, HERE, label, "", ""); }
        if self.context.compact { push(Target::Compact, HERE, "Compact context", "", ""); }
        if let Some((message, retry, trace)) = self.context.activity {
            let note = format!("· {message}");
            if retry { push(Target::RetryActivity, "Activity", "Retry", &note, message); }
            if trace { push(Target::CopyActivityTrace, "Activity", "Copy trace", &note, message); }
            push(Target::DismissActivity, "Activity", "Dismiss", &note, message);
        }
        push(Target::New, "Go to", "New chat", "", "");
        let key = |number| format!("{}{number}", if MAC { "⌘" } else { "Ctrl+" });
        if crew { push(Target::Agents, "Go to", "Agents", &key(1), ""); }
        push(Target::Build, "Go to", "Build", &key(2), "");
        push(Target::System("usage"), "Go to", "System", &key(3), "");
        for (label, anchor) in [("Usage", "usage"), ("Machines", "machines"), ("Settings", "settings")] {
            push(Target::System(anchor), "Go to", label, "", "");
        }
        self.entries.sort_by_key(|row| {
            let group = match row.group {
                "Needs you" => 0,
                "This session" => 1,
                "Activity" => 2,
                "Go to" => 3,
                "Sessions" => 4,
                _ => 5,
            };
            (group, 4 - row.score)
        });
    }

    fn draw(&mut self, ui: &mut Ui) -> Option<Target> {
        let mut selected = None;
        let view = ui.content_rect();
        let overlay = Overlay::DEFAULT.name("Command palette").w_px(680f32.min(view.w - 32.0)).at(Point::new(0.0, (view.h * 0.12).round())).present(Presentation::Top);
        // A modal insets what it holds by 1 px.
        let open = kit::modal(ui, "command-palette", &overlay, |ui| { ui.column(Node::column().w(Size::Grow).margin(Edges::xy(-1.0, -1.0)), |ui| {
            let result = kit::picker_pad(S[7], || ui.picker("commands", "Find a chat or command", &self.query, &Picker::DEFAULT.slash(false).limit(17), &mut |_, rows| {
                let mut group = "";
                for entry in &self.entries {
                    let mut row = PickRow::new(&entry.label).detail(&entry.note);
                    if entry.group != group {
                        group = entry.group;
                        row = row.heading(group);
                    }
                    rows.push(row);
                }
            }));
            if result.query != self.query && result.query.len() <= self.query.capacity() {
                self.query.clear();
                self.query.push_str(result.query);
                self.dirty = true;
            } else if let Pick::Pick(index) = result.pick {
                selected = self.entries.get(index as usize).map(|row| row.target);
            }
            // The empty results above keep their 20 px of padding.
            let note = Node::column().w(Size::Grow).padding(Edges::xy(S[4], S[3])).margin(Edges::ZERO.t(-20.0));
            if self.query.trim_start().starts_with('?') {
                ui.column(note.gap(S[1]), |ui| {
                    for &(label, keys) in SHORTCUTS {
                        ui.row(Node::row().w(Size::Grow).gap(S[5]).align(Align::Center), |ui| {
                            ui.label(label, BODY.grow());
                            ui.label(keys, *KEYS);
                        });
                    }
                });
            } else if self.entries.is_empty() && !self.dirty {
                ui.column(note, |ui| { ui.label("No matches", *META); });
            }
        }); }).open;
        self.open = open && selected.is_none();
        selected
    }
}

impl Shell {
    pub fn prepare_palette(&mut self, store: &Store, compact: bool) {
        let context = Context {
            git: self.session_tools.palette_git_label(&self.route),
            compact,
            activity: self.alerts.hud.as_ref().filter(|hud| hud.sticky)
                .map(|hud| (hud.message, self.alerts.can_retry(), hud.trace.is_some())),
        };
        if self.palette.context != context {
            self.palette.context = context;
            self.palette.invalidate();
        }
        self.palette
            .prepare(store, &self.route, self.crew.has_agents());
    }

    pub(super) fn palette_frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let key = ui.key_pressed(KeyCode::Char('k'), COMMAND)
            || (COMMAND == Mods::CTRL
                && ui.key_pressed(KeyCode::Char('k'), COMMAND.with(Mods::SHIFT)));
        let shortcuts = !ui.text_input_focused()
            && (ui.key_pressed(KeyCode::Char('?'), Mods::NONE)
                || ui.key_pressed(KeyCode::Char('?'), Mods::SHIFT)
                // Hosts report the key, not what Shift makes of it.
                || ui.key_pressed(KeyCode::Char('/'), Mods::SHIFT));
        if key || shortcuts {
            if self.palette.open && key {
                self.palette.open = false;
            } else {
                self.palette.open(shortcuts);
            }
        }
        if !self.palette.open {
            return key;
        }
        if let Some(target) = self.palette.draw(ui) {
            let route = match target {
                Target::Session(index) => store.sessions.get(index).map(session_route),
                Target::New => Some(Route::Sessions {
                    filters: SessionQuery {
                        new: true,
                        ..SessionQuery::default()
                    },
                }),
                Target::Build => Some(Route::Sessions {
                    filters: SessionQuery::default(),
                }),
                Target::Agents => Some(Route::Agents),
                Target::System(anchor) => Some(Route::System {
                    query: Default::default(),
                    anchor: Some(anchor.into()),
                }),
                Target::Terminal(child) => {
                    self.terminal.command(child);
                    None
                }
                Target::Install => store
                    .sessions
                    .iter()
                    .find(|row| current(&self.route, row))
                    .map(|row| Route::Project {
                        machine: row.node_id.clone(),
                        folder: row.directory.clone(),
                        install: true,
                        find: None,
                    }),
                Target::Stop | Target::Close | Target::Fork => {
                    if let Some(row) = store.sessions.iter().find(|row| current(&self.route, row)) {
                        match target {
                            Target::Stop => { self.row_menu.submit(row, SessionChange::Stop); }
                            Target::Fork => { self.row_menu.submit(row, SessionChange::Fork); }
                            _ => if let Some(change) = self.row_menu.close(store, row) { self.visibility.queue(change); },
                        }
                    }
                    None
                }
                Target::CopyLink => {
                    if let Route::Session { machine, id, .. } = &self.route {
                        let _ = ui.request_clipboard_write(&format!("agentpack://sessions/{machine}/{id}"));
                    }
                    None
                }
                Target::PullRequest => {
                    if self.session_tools.palette_git_label(&self.route).is_some() {
                        self.session_tools.request_pull_request();
                    }
                    None
                }
                Target::Compact => {
                    self.compact_requested = true;
                    None
                }
                Target::RetryActivity => {
                    self.alerts.retry_activity();
                    None
                }
                Target::CopyActivityTrace => {
                    if let Some(trace) = self.alerts.hud.as_ref().and_then(|hud| hud.trace.as_deref()) {
                        let _ = ui.request_clipboard_write(trace);
                    }
                    None
                }
                Target::DismissActivity => {
                    self.alerts.dismiss_activity();
                    None
                }
            };
            if let Some(route) = route {
                self.navigate(route);
            }
            return true;
        }
        key || shortcuts || (self.palette.open && self.palette.dirty)
    }
}

pub(super) fn session_route(row: &SessionRow) -> Route {
    Route::Session {
        machine: row.node_id.clone(),
        id: row.id.clone(),
        filters: SessionQuery::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_matches_words_in_label_and_detail() {
        assert_eq!(score("build server", "codex", "build"), 4);
        assert_eq!(score("open build server", "codex", "build"), 3);
        assert_eq!(score("open rebuild", "codex", "build"), 2);
        assert_eq!(score("build server", "codex", "codex build"), 1);
        assert_eq!(score("build server", "codex", "claude build"), 0);
    }

    #[test]
    fn a_moving_pointer_takes_the_highlight_that_enter_runs() {
        use pxui::testing;
        let store = app_core::fixtures::store();
        let mut shell = Shell::new(Route::Machine { id: "gateway".into() });
        shell.open_palette();
        shell.prepare_palette(&store, false);
        let mut draw = |ui: &mut Ui| { shell.palette_frame(ui, &store); };
        let mut ui = crate::doc::frames(3, &mut draw);
        let row = testing::find(&ui, pxui::ui::Role::ListItem, "Build").expect("the row");
        testing::frame(&mut ui, &[pxui::Event::pointer(pxui::Event::POINTER_MOVED, 0, f64::from(row.x + 20.0), f64::from(row.y + row.h / 2.0))], &mut draw);
        testing::key(&mut ui, KeyCode::Enter, &mut draw);
        assert!(matches!(shell.route, Route::Sessions { .. }));
    }

    #[test]
    fn palette_selects_live_checkout_compaction_and_activity_actions() {
        use crate::shell::{session_tools, HudRetry};

        let store = app_core::fixtures::store();
        let row = &store.sessions[0];
        let mut shell = Shell::new(session_route(row));
        shell.session_tools = session_tools::conflict_fixture(row);
        shell.alerts.hud_retry_failure("Couldn't load chat details", Some("fixture-trace".into()), 7, HudRetry::System(7));
        let choose = |shell: &mut Shell, query: &str| {
            shell.open_palette();
            shell.palette.query.push_str(query);
            shell.prepare_palette(&store, true);
            let mut draw = |ui: &mut Ui| { shell.palette_frame(ui, &store); };
            let mut ui = crate::doc::frames(2, &mut draw);
            pxui::testing::key(&mut ui, KeyCode::Enter, &mut draw);
        };
        choose(&mut shell, "open github compare");
        assert!(matches!(shell.session_tools.take_action(), Some(session_tools::Action::Open(url)) if url.as_ref() == "https://github.com/fixture/project/compare/native"));
        shell.open_palette();
        shell.palette.query.push_str("copy link");
        shell.prepare_palette(&store, true);
        let mut draw = |ui: &mut Ui| { shell.palette_frame(ui, &store); };
        let mut ui = crate::doc::frames(2, &mut draw);
        pxui::testing::key(&mut ui, KeyCode::Enter, &mut draw);
        assert_eq!(ui.clipboard_request(), Some(format!("agentpack://sessions/{}/{}", row.node_id, row.id).as_str()));
        choose(&mut shell, "compact context");
        assert!(shell.take_compact_context());
        choose(&mut shell, "retry");
        assert_eq!(shell.alerts.take_retry(), Some(HudRetry::System(7)));
        assert!(shell.alerts.hud.is_none());
    }
}
