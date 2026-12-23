//! The Build column's chats: those that need the person, then each project's, then those agents started
//! (web `features/sessions/{group,session-status}.ts`, `session-{list,row}.tsx`).
use app_core::text::Text;
use smallvec::SmallVec;
use std::cell::Cell;
use std::rc::Rc;
use app_core::store::{SessionRow, Store};
use app_core::time::{clock, local_clock, next_age, now_ms, short_age, utc_time_ms};
use pxui::geom::{Edges, Rect};
use pxui::theme::{Look, States};
use pxui::ui::{Align, Justify, MenuItem, Node, Role, SectionList, SectionPart, Size, key_of};
use pxui::{KeyCode, Mods, Point, Pressable, Response, Ui};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::history::Paging;
use crate::crew::Crew;
use crate::kit::{self, BODY, CTL, GROUP, LIST_PAD, MARGIN, META, PRESS, ROW, ROW_LIST, S, SIGNAL, SMALL, TEXT, TEXT2, WASH, ink};
use crate::motion::{self, Rows};
use crate::route::{Route, SessionQuery};

pub const MAX_VISIBLE: usize = 1024;
/// Chats an open family shows before "Show more".
const SHOWN: usize = 7;
const FROM_AGENTS: &str = "From agents";

/// The state a chat's row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyph { Stopped, Offline, Starting, Idle, NeedsYou, Waiting, Running, Restarting }

pub(super) fn selection_range(anchor: Option<usize>, to: usize) -> std::ops::RangeInclusive<usize> {
    let from = anchor.unwrap_or(to);
    from.min(to)..=from.max(to)
}

pub(crate) fn glyph(store: &Store, row: &SessionRow, now: u64) -> Glyph {
    let chat = row.transport.as_ref() == "acp";
    if row.closed_at.is_some() || row.archived_at.is_some() { return Glyph::Stopped; }
    // Without a network here every other machine looks gone; the line over the list says so once.
    if offline(store, row) { return if store.offline() { Glyph::Idle } else { Glyph::Offline }; }
    let ended = row.ended_at.is_some();
    match row.conversation_state.as_ref() {
        "starting" if !ended => Glyph::Starting,
        // A stopped chat is idle: its next message resumes it.
        _ if ended || (!row.running && !row.restarting) => if chat { Glyph::Idle } else { Glyph::Stopped },
        "needs_you" => Glyph::NeedsYou,
        "idle" if row.running => if open_waits(row, now).next().is_some() { Glyph::Waiting } else { Glyph::Idle },
        "working" if row.running => Glyph::Running,
        _ if row.restarting => Glyph::Restarting,
        // A terminal whose agent reports no state is open, not working.
        _ => if chat { Glyph::Running } else { Glyph::Idle },
    }
}

fn at_work(state: Glyph) -> bool { matches!(state, Glyph::NeedsYou | Glyph::Running | Glyph::Starting) }

/// Whether stopping this chat now would cut work off.
pub(super) fn busy(store: &Store, row: &SessionRow) -> bool { at_work(glyph(store, row, now_ms())) }

fn offline(store: &Store, row: &SessionRow) -> bool {
    !row.reachable || store.gateways.iter().any(|peer| peer.id == row.node_id && !peer.online)
}

fn open_waits(row: &SessionRow, now: u64) -> impl Iterator<Item = &app_core::store::WaitItem> {
    row.waiting.iter().filter(move |item| item.until.is_none_or(|until| until == 0 || until > now as i64))
}

/// Why an idle chat will go on by itself: work still running, then an asked chat, then a timer.
/// Chats of this machine come first, then each peer's in turn.
pub(super) fn machine_rank(store: &Store, row: &SessionRow) -> usize { store.gateways.iter().position(|peer| peer.id == row.node_id).map_or(0, |at| at + 1) }

fn waiting_word(row: &SessionRow, now: u64) -> Option<Text> {
    let running = open_waits(row, now).filter(|item| !matches!(item.kind.as_ref(), "reply" | "wake")).count();
    if running > 0 { return Some(text!("{running} running")); }
    if open_waits(row, now).any(|item| item.kind.as_ref() == "reply") { return Some("awaits reply".into()); }
    let until = open_waits(row, now).find(|item| item.kind.as_ref() == "wake")?.until?;
    // A wake-up may fire two minutes late; `until` includes them.
    let minutes = (until - 120_000 - now as i64 + 30_000).max(0) / 60_000;
    Some(if minutes == 0 { "wakes soon".into() } else { text!("wakes in {minutes} m") })
}

/// The row's first word: its state, or how long ago it last changed.
fn state_word(row: &SessionRow, state: Glyph, age: bool, now: u64) -> Option<Text> {
    if state == Glyph::Waiting { return waiting_word(row, now); }
    let word = match state {
        Glyph::NeedsYou => "needs you",
        Glyph::Offline => "offline",
        Glyph::Stopped if row.archived_at.is_some() => "read-only",
        Glyph::Stopped if row.closed_at.is_some() => "closed",
        Glyph::Stopped if row.conversation_state.as_ref() == "needs_you" => "exited · request expired",
        Glyph::Stopped => "exited",
        _ => return age.then(|| last_activity(row)).flatten().and_then(utc_time_ms).map(|at| short_age(at, now)),
    };
    Some(word.into())
}

pub(super) fn last_activity(row: &SessionRow) -> Option<&str> { row.last_event_at.as_deref().or(row.last_used.as_deref()).or(row.started_at.as_deref()) }

/// What a project's list says under a chat: its state, its age, its agent.
pub(super) fn about(store: &Store, row: &SessionRow, now: u64) -> Text {
    let word = state_word(row, glyph(store, row, now), false, now);
    let age = last_activity(row).and_then(utc_time_ms).map(|at| short_age(at, now));
    Text::joined_some(" · ", &[word, age, Some(harness_name(&row.harness).into())])
}

/// The agent CLI's name as people know it.
pub fn harness_name(id: &str) -> &str {
    match id {
        "shell" => "Shell",
        "agent" | "cursor" => "Cursor CLI",
        "codex" => "Codex",
        "claude" => "Claude",
        "agy" => "Antigravity",
        "grok" => "Grok",
        "omp" => "Oh My Pi",
        "opencode" => "OpenCode",
        _ => id,
    }
}

/// A chat's name, else its title, else its agent; an unnamed terminal says that it is one.
pub fn session_label(row: &SessionRow) -> Text {
    match (row.name.as_ref(), row.title.as_ref()) {
        ("", "") if row.transport.as_ref() == "acp" => harness_name(&row.harness).into(),
        ("", "") => text!("Terminal · {}", harness_name(&row.harness)),
        ("", title) => title.into(),
        (name, _) => name.into(),
    }
}

/// The title a row shows: a name as it is; an automatic title without its role brief, shouting and the words its root says already.
fn short_title(row: &SessionRow, root: Option<&SessionRow>) -> String {
    if !row.name.is_empty() || row.title.is_empty() { return session_label(row).into(); }
    let mut text = row.title.trim_end_matches('…').trim();
    let clause = [": ", " (", " — ", " - "].iter().filter_map(|cut| text.find(cut)).min().map_or(text, |at| text[..at].trim());
    if clause.split_whitespace().nth(1).is_some() { text = clause; }
    let shouts = |word: &str| word.len() >= 5 && word.starts_with(|c: char| c.is_ascii_uppercase()) && word.bytes().all(|c| c.is_ascii_uppercase() || c == b'-');
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut kept: Vec<String> = words.iter().enumerate().map(|(at, word)| {
        let beside = at > 0 && shouts(words[at - 1]) || words.get(at + 1).is_some_and(|next| shouts(next));
        if shouts(word) && beside { word.to_lowercase() } else { (*word).into() }
    }).collect();
    if let Some(root) = root {
        let label = session_label(root).to_lowercase();
        let known: HashSet<&str> = label.split_whitespace().collect();
        let said = kept.iter().take_while(|word| known.contains(word.to_lowercase().as_str())).count();
        if kept.len() - said >= 2 { kept.drain(..said); }
    }
    let text = kept.join(" ");
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// Where a chat's work belongs: its project's main checkout.
pub(crate) fn project_directory(row: &SessionRow) -> &str { row.worktree_of.as_deref().filter(|main| !main.is_empty()).unwrap_or(&row.directory) }

pub(crate) fn project_label(row: &SessionRow) -> &str {
    let key = row.project_key.as_ref();
    let source = if key.is_empty() || key.starts_with("local:") || key.starts_with("dir:") { project_directory(row) } else { key };
    source.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or("Unknown project")
}

pub fn machine_name<'a>(store: &'a Store, row: &'a SessionRow) -> &'a str {
    let own = || store.status.as_ref().and_then(|status| status.node_name.as_deref());
    peer_name(store, row).or_else(own).unwrap_or(&row.node_id)
}

/// The machine's name when it is another one: the gateway lists its peers, never itself.
fn peer_name<'a>(store: &'a Store, row: &SessionRow) -> Option<&'a str> {
    store.gateways.iter().find(|peer| peer.id == row.node_id).map(|peer| if peer.name.is_empty() { peer.id.as_ref() } else { peer.name.as_ref() })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupBy {
    Project,
    Machine,
}

impl GroupBy {
    fn of(query: &SessionQuery) -> Self { if query.group.as_deref() == Some("machine") { Self::Machine } else { Self::Project } }

    fn group<'a>(self, store: &'a Store, row: &'a SessionRow) -> (&'a str, &'a str) {
        let label = project_label(row);
        match self {
            Self::Machine => (&row.node_id, machine_name(store, row)),
            Self::Project if row.project_key.is_empty() => (label, label),
            Self::Project => (&row.project_key, label),
        }
    }
}

/// A chat under its root. `via` names the family chat that started it; `started` tells repeated titles apart.
struct Member {
    index: usize,
    title: Rc<str>,
    via: Rc<str>,
    started: Option<Rc<str>>,
}

/// A chat the person started with every chat its agents started, flattened.
struct Family {
    root: usize,
    title: Rc<str>,
    members: Vec<Member>,
}

enum Listed {
    Filter,
    Heading { text: Rc<str>, fold: Option<Fold> },
    Chat(Row),
    More { root: usize, hidden: Option<usize> },
    Older(usize),
    Empty,
    Paging,
}

struct Fold {
    key: Rc<str>,
    /// The chat whose machine and folder stand for the project; none for "From agents".
    root: Option<usize>,
    open: bool,
    count: Option<usize>,
}

struct Row {
    index: usize,
    title: Rc<str>,
    /// Set on a family row: who started it, and when if its title repeats.
    child: Option<(Rc<str>, Option<Rc<str>>)>,
    needs_below: bool,
    family: Option<(usize, bool)>,
    /// The copy in the "Needs you" section.
    waiting: bool,
}

/// Where a menu opens: at the pointer, or under a control with its right edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum MenuAt {
    Point(Point),
    Under(Rect),
}

enum RowAction {
    Open(usize),
    Menu(usize, MenuAt),
    Family(usize),
    FamilyMore(usize),
    FamilyKey(usize, bool),
    Fold(Rc<str>),
    /// A project heading's menu: the list row and the pointer.
    Project(usize, Point),
    /// An arrow key on a row of the list: opens the next chat.
    Step(usize, bool),
    /// Shift with a click or an arrow: picks the rows from the last one chosen to this list row.
    Pick(usize),
    Unpick,
    Rename(usize, bool),
    ShowAll,
    RenameText(String),
    RenameEnd { save: bool },
}

/// What a project heading's menu asks the shell to open.
pub(super) enum Place {
    NewChat { node: Box<str>, folder: Box<str> },
    Settings { node: Box<str>, folder: Box<str> },
}

struct ProjectMenu {
    key: Rc<str>,
    label: Rc<str>,
    node: Box<str>,
    folder: Box<str>,
    at: Point,
}

/// The name being edited in its row.
struct Rename {
    node: Box<str>,
    id: Box<str>,
    text: String,
    grab: bool,
    waiting: bool,
}

pub struct BuildList {
    pub query: SessionQuery,
    rows: Vec<Listed>,
    folded: Vec<Rc<str>>,
    folds_changed: bool,
    /// The list while it is drawn, where it stood when it last was, and whether it goes back there.
    list: Cell<Option<pxui::Handle>>,
    scroll: f32,
    restore: Cell<bool>,
    family: Option<(Box<str>, Box<str>)>,
    show_all: bool,
    selected: Option<(Box<str>, Box<str>)>,
    /// The chats picked with Shift, for one Close, and the row the range starts from.
    picks: Vec<(Box<str>, Box<str>)>,
    anchor: Option<(Box<str>, Box<str>)>,
    dirty: bool,
    /// The chats changed, so their families are listed anew; finding and folding only pick from them.
    stale: bool,
    families: Families,
    rows_revision: u64,
    /// The rows `motion` last placed.
    moved: u64,
    /// The peers the rows were built with: they order, name and gray them.
    machines: Vec<(Box<str>, Box<str>, bool)>,
    offline: bool,
    /// The root each family chat is listed under.
    roots: HashMap<usize, usize>,
    history: Paging,
    query_changed: bool,
    motion: Rows,
    /// How many times the list was shown: each time its rows arrive.
    shown: u64,
    pub(super) pending_open: Option<usize>,
    pub(super) pending_menu: Option<(usize, MenuAt)>,
    /// The chat whose row stays washed under its menu.
    menu: Option<(Box<str>, Box<str>)>,
    project_menu: Option<ProjectMenu>,
    pub(super) place: Option<Place>,
    /// The row that takes the focus when next drawn, after an arrow key.
    step: Option<usize>,
    focus_root: Option<usize>,
    loading: crate::LoadingRows,
    rename: Option<Rename>,
    /// A finished edit: the chat and its new name.
    pub(super) renamed: Option<(Box<str>, Box<str>, Box<str>)>,
}

impl BuildList {
    pub fn new(query: SessionQuery) -> Self {
        let mut list = Self {
            query: SessionQuery::default(),
            rows: Vec::new(),
            folded: Vec::new(),
            folds_changed: false,
            list: Cell::new(None),
            scroll: 0.0,
            restore: Cell::new(false),
            family: None,
            show_all: false,
            selected: None,
            picks: Vec::new(),
            anchor: None,
            dirty: true,
            stale: true,
            families: Families::default(),
            rows_revision: 0,
            moved: 0,
            machines: Vec::new(),
            offline: false,
            roots: HashMap::new(),
            history: Paging::default(),
            query_changed: false,
            motion: Rows::default(),
            shown: 0,
            pending_open: None,
            pending_menu: None,
            menu: None,
            project_menu: None,
            place: None,
            step: None,
            focus_root: None,
            loading: Default::default(),
            rename: None,
            renamed: None,
        };
        list.set_query(query);
        list
    }

    fn set_query(&mut self, query: SessionQuery) {
        // The list's own words only: what a page shows must not come back with the next chat chosen.
        self.query = SessionQuery { new: false, sub: None, review: false, file: None, ..query };
        if self.query.find.is_none() { self.query.find = self.query.q.clone(); }
        self.dirty = true;
    }

    pub fn sync_route(&mut self, route: &Route) {
        self.selected = match route {
            Route::Session { machine, id, filters } if !filters.new => Some((machine.clone(), id.clone())),
            _ => None,
        };
        self.dirty = true;
        if let Route::Sessions { filters } | Route::Session { filters, .. } = route { self.set_query(filters.clone()); }
    }

    /// The chats picked that Close can take; one alone is no range.
    pub(super) fn picked<'a>(&self, store: &'a Store) -> Vec<&'a SessionRow> {
        if self.picks.len() < 2 { return Vec::new(); }
        self.picks.iter().filter_map(|(node, id)| store.session(node, id)).filter(|row| super::closable(row)).collect()
    }

    pub(super) fn unpick(&mut self) {
        self.picks.clear();
        self.dirty = true;
    }

    fn pick(&mut self, store: &Store, to: usize) {
        let key = |at: usize| match &self.rows[at] {
            Listed::Chat(row) => store.sessions.get(row.index).map(|row| (row.node_id.clone(), row.id.clone())),
            _ => None,
        };
        let Some(target) = key(to) else { return };
        // A waiting chat is listed twice: the range follows its place in the projects.
        let from = self.anchor.as_ref().or(self.selected.as_ref()).and_then(|from| (0..self.rows.len()).rev().find(|&at| key(at).as_ref() == Some(from)));
        let mut picks: Vec<_> = Vec::new();
        for chat in selection_range(from, to).filter_map(key) { if !picks.contains(&chat) { picks.push(chat); } }
        if self.anchor.is_none() || from.is_none() { self.anchor = from.and_then(key).or(Some(target)); }
        self.picks = picks;
        self.step = Some(to);
    }

    fn finding(&self) -> &str { self.query.find.as_deref().unwrap_or_default().trim() }

    /// The list comes back into its column.
    pub(super) fn arrive(&mut self) { self.shown += 1; self.dirty = true; self.keep_place(); }

    /// A phone takes the list off the screen behind a chat; it comes back where it stood.
    pub(super) fn keep_place(&self) { self.restore.set(true); }

    #[cfg(test)]
    pub(super) fn list_handle(&self) -> Option<pxui::Handle> { self.list.get() }

    pub fn set_folded(&mut self, folded: Vec<Rc<str>>) { self.folded = folded; self.dirty = true; }

    /// The folded groups, once after a change.
    pub fn take_folds(&mut self) -> Option<&[Rc<str>]> { std::mem::take(&mut self.folds_changed).then_some(&self.folded) }

    pub(super) fn query_changed(&mut self) -> bool { std::mem::take(&mut self.query_changed) }

    pub fn take_history_request(&mut self) -> Option<Option<Box<str>>> {
        let finding = !self.finding().is_empty();
        self.history.take_request(finding)
    }

    pub fn finish_history(&mut self, result: Result<Box<str>, app_core::client::Error>) {
        self.history.finish(result);
        self.invalidate();
    }

    pub fn clear_history(&mut self) { self.history = Paging::default(); }

    pub fn set_search_bytes(&mut self, bytes: &[u8]) { self.set_find(std::str::from_utf8(bytes).ok().map(Into::into)); }

    /// The words in the head's Find field; `None` closes it.
    pub(super) fn set_find(&mut self, find: Option<Box<str>>) {
        if self.query.find == find { return; }
        self.query.find = find;
        self.query_changed = true;
        self.dirty = true;
    }

    pub(super) fn set_menu(&mut self, open: Option<(&str, &str)>) {
        if self.menu.as_ref().map(|(node, id)| (node.as_ref(), id.as_ref())) == open { return; }
        self.menu = open.map(|(node, id)| (node.into(), id.into()));
        self.dirty = true;
    }

    pub fn invalidate(&mut self) { (self.dirty, self.stale) = (true, true); }

    pub(super) fn begin_rename(&mut self, row: &SessionRow) {
        if row.archived_at.is_some() || row.conversation_state.as_ref() == "starting" { return; }
        let text = if row.name.is_empty() { &row.title } else { &row.name };
        self.rename = Some(Rename { node: row.node_id.clone(), id: row.id.clone(), text: text.to_string(), grab: true, waiting: false });
        self.dirty = true;
    }

    /// The chat the list shows "row" under, and its title.
    pub(super) fn root_of<'a>(&mut self, store: &'a Store, row: &SessionRow) -> Option<(&'a SessionRow, String)> {
        self.rebuild(store, now_ms());
        let index = store.sessions.iter().position(|known| known.id == row.id && known.node_id == row.node_id)?;
        let root = &store.sessions[*self.roots.get(&index)?];
        Some((root, short_title(root, None)))
    }

    fn rebuild(&mut self, store: &Store, now: u64) -> bool {
        let was_offline = std::mem::replace(&mut self.offline, store.offline());
        if was_offline != self.offline || !store.gateways.iter().map(|peer| (&peer.id, &peer.name, peer.online)).eq(self.machines.iter().map(|(id, name, online)| (id, name, *online))) {
            self.machines = store.gateways.iter().map(|peer| (peer.id.clone(), peer.name.clone(), peer.online)).collect();
            self.invalidate();
        }
        if !std::mem::take(&mut self.dirty) { return false; }
        self.rows_revision = self.rows_revision.wrapping_add(1);
        let mut rows = std::mem::take(&mut self.rows);
        rows.clear();
        let find = self.query.find.as_deref().unwrap_or_default().trim();
        let group = GroupBy::of(&self.query);
        let sessions = &store.sessions;
        let state = |index: usize| glyph(store, &sessions[index], now);
        let same = |address: &Option<(Box<str>, Box<str>)>, index: usize| address.as_ref().is_some_and(|(node, id)| *node == sessions[index].node_id && *id == sessions[index].id);
        let matches_filters = |row: &SessionRow| self.query.by.as_deref().is_none_or(|agent| *agent == *row.harness)
            && self.query.project.as_deref().is_none_or(|project| *project == *row.project_key || project == project_label(row));
        let listed = |row: &SessionRow| self.query.on.as_deref().is_none_or(|node| *node == *row.node_id) && matches_filters(row);

        let mut families = std::mem::take(&mut self.families);
        if std::mem::take(&mut self.stale) {
            families = Families::new(store);
            self.roots = families.all.iter().flat_map(|family| family.members.iter().map(|chat| (chat.index, family.root))).collect();
        }
        families.group(store, group);
        // What a family shows: while finding its matches, closed ones too; else open chats.
        let show = |family: &Family, rows: &mut Vec<Listed>| -> bool {
            let root = &sessions[family.root];
            let mut chats: SmallVec<[&Member; 32]> = family.members.iter()
                .filter(|chat| listed(&sessions[chat.index]) && (!find.is_empty() || sessions[chat.index].closed_at.is_none())).collect();
            if !listed(root) && chats.is_empty() { return false; }
            let mut open = same(&self.family, family.root) || !listed(root);
            if !find.is_empty() {
                let hits: SmallVec<[&Member; 32]> = chats.iter().copied().filter(|chat| matches_find(store, &sessions[chat.index], Some(root), find, now)).collect();
                open = !hits.is_empty();
                if open { chats = hits; } else if !matches_find(store, root, None, find, now) { return false; }
            } else if root.closed_at.is_some() {
                // A closed chat leaves at once; those still at work under it stand on their own.
                let before = rows.len();
                rows.extend(chats.iter().filter(|chat| at_work(state(chat.index)))
                    .map(|chat| Listed::Chat(Row { index: chat.index, title: chat.title.clone(), child: None, needs_below: false, family: None, waiting: false })));
                return rows.len() > before;
            }
            let needs_below = std::iter::once(family.root).chain(family.members.iter().map(|chat| chat.index)).any(|index| state(index) == Glyph::NeedsYou);
            rows.push(Listed::Chat(Row { index: family.root, title: family.title.clone(), child: None, needs_below, family: (!chats.is_empty()).then_some((chats.len(), open)), waiting: false }));
            let all = !find.is_empty() || (self.show_all && same(&self.family, family.root));
            let working = chats.iter().any(|chat| at_work(state(chat.index)));
            // The open chat always stays in view.
            let short = |at: usize, chat: &Member| if working { at_work(state(chat.index)) } else { at < SHOWN } || same(&self.selected, chat.index);
            let hidden = chats.iter().enumerate().filter(|(at, chat)| !short(*at, chat)).count();
            rows.extend(chats.iter().enumerate()
                // A closed family still shows its working top-level starts: they are chats of their own, not helpers.
                .filter(|(at, chat)| if open { all || short(*at, chat) } else { sessions[chat.index].parent_id.is_empty() && at_work(state(chat.index)) })
                .map(|(_, chat)| Listed::Chat(Row { index: chat.index, title: chat.title.clone(), child: Some((chat.via.clone(), chat.started.clone())), needs_below: false, family: None, waiting: false })));
            if open && find.is_empty() && hidden > 0 { rows.push(Listed::More { root: family.root, hidden: (!all).then_some(hidden) }); }
            true
        };

        if self.query.on.is_some() || self.query.by.is_some() || self.query.project.is_some() { rows.push(Listed::Filter); }
        if find.is_empty() {
            // This machine's chats come first, then each peer's.
            let mut waiting: SmallVec<[usize; 32]> = (0..sessions.len()).filter(|&index| listed(&sessions[index]) && state(index) == Glyph::NeedsYou).collect();
            waiting.sort_by_key(|&index| machine_rank(store, &sessions[index]));
            if !waiting.is_empty() { rows.push(Listed::Heading { text: "Needs you".into(), fold: None }); }
            rows.extend(waiting.into_iter().map(|index| Listed::Chat(Row { index, title: families.title(index), child: None, needs_below: false, family: None, waiting: true })));
        }
        let mut any = false;
        for (at_group, Group { key, label, of }) in families.groups.iter().enumerate() {
            // The last group is "From agents".
            let strays = at_group + 1 == families.groups.len();
            let open = !find.is_empty() || !self.folded.contains(key);
            let at = rows.len();
            rows.push(Listed::Heading { text: label.clone(), fold: None });
            let count = of.iter().filter(|&&family| show(&families.all[family], &mut rows)).count();
            any |= count > 0;
            if !open { rows.truncate(at + 1); }
            if count == 0 { rows.truncate(at); continue; }
            let root = (!strays).then(|| of.iter().map(|&family| families.all[family].root).find(|&root| !offline(store, &sessions[root]))).flatten();
            rows[at] = Listed::Heading { text: label.clone(), fold: Some(Fold { key: key.clone(), root, open, count: (strays || !open).then_some(count) }) };
        }
        if !any { rows.push(Listed::Empty); }
        if !find.is_empty() && !store.history.is_empty() {
            let live: HashSet<_> = sessions.iter().map(|row| row.id.as_ref()).collect();
            rows.extend(store.history.iter().enumerate().filter(|(_, row)| !live.contains(row.id.as_ref()) && matches_filters(row) && matches_find(store, row, None, find, now))
                .map(|(at, _)| Listed::Older(sessions.len() + at)));
        }
        rows.truncate(MAX_VISIBLE);
        if !find.is_empty() { rows.push(Listed::Paging); }
        (self.rows, self.families) = (rows, families);
        true
    }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store, crew: &Crew) -> bool {
        let now = now_ms();
        self.rebuild(store, now);
        // The head may have rebuilt the rows already this frame.
        if std::mem::replace(&mut self.moved, self.rows_revision) != self.rows_revision {
            let mut top = 0.0;
            let mut rows = std::mem::take(&mut self.motion);
            rows.sync(ui.now(), self.shown, (0..self.rows.len()).map(|at| {
                let h = match &self.rows[at] { Listed::Chat(row) if row.child.is_none() => *ROW_LIST, Listed::Heading { .. } => *ROW + S[3], _ => *ROW };
                (self.row_key(store, at) as u64, { top += h; top - h })
            }));
            self.motion = rows;
        }
        if store.sessions.is_empty() && store.status.is_none() && self.finding().is_empty() {
            ui.column(Node::column().w(Size::Grow).pad_x(*MARGIN), |ui| { self.loading.draw(ui, true, "Loading chats"); });
            return false;
        }
        let menu = self.draw_project_menu(ui);
        let working = self.rows.iter().any(|row| matches!(row, Listed::Chat(Row { index, child: None, .. }) if matches!(glyph(store, &store.sessions[*index], now), Glyph::Running | Glyph::Restarting)));
        let tick = if working { 1000 } else { 60_000 };
        let shown = now - now % tick;
        // The next minute that changes a row's words: an age in days stands for hours.
        let next = if working { Some(tick) } else {
            self.rows.iter().filter_map(|listed| {
                let (Listed::Chat(Row { index, child: None, .. }) | Listed::Older(index)) = listed else { return None };
                let row = store.session_at(*index)?;
                if glyph(store, row, now) == Glyph::Waiting { return Some(tick); }
                if matches!(listed, Listed::Older(_)) { row.last_used.as_deref() } else { last_activity(row) }.and_then(utc_time_ms).map(|at| next_age(at, shown).div_ceil(tick) * tick)
            }).min()
        };
        if let Some(next) = next { ui.repaint_after((shown + next - now) as f64 / 1000.0); }
        if let Some(root) = self.focus_root.take() {
            self.step = self.rows.iter().position(|row| matches!(row, Listed::Chat(row) if row.index == root && !row.waiting));
        }
        let mut history = std::mem::take(&mut self.history);
        let mut action = None;
        let mut asked = false;
        if self.finding().is_empty() && self.rename.is_none() {
            let owners: SmallVec<[_; 64]> = crew.build_owners().collect();
            ui.view_of("build-rows", &(self.rows_revision, shown, kit::phone(), owners), |ui| self.draw_rows(ui, store, crew, shown, None, &mut |picked| action = Some(picked)));
        } else {
            let mut paging = |ui: &mut Ui| asked |= history.draw(ui);
            self.draw_rows(ui, store, crew, shown, Some(&mut paging), &mut |picked| action = Some(picked));
        }
        self.history = history;
        if let Some(list) = self.list.get() { self.scroll = ui.scroll(&list).settled; }
        if let Some(rename) = &mut self.rename { rename.grab = false; }
        self.step = None;
        let Some(action) = action else { return asked | menu; };
        self.dirty = true;
        match action {
            RowAction::Pick(at) => self.pick(store, at),
            RowAction::Unpick => self.unpick(),
            RowAction::Open(index) => {
                self.unpick();
                self.anchor = store.session_at(index).map(|row| (row.node_id.clone(), row.id.clone()));
                self.pending_open = Some(index);
            }
            RowAction::Menu(index, at) => self.pending_menu = Some((index, at)),
            RowAction::Family(index) | RowAction::FamilyMore(index) => {
                let row = &store.sessions[index];
                let more = matches!(action, RowAction::FamilyMore(_));
                let same = self.family.as_ref().is_some_and(|(node, id)| *node == row.node_id && *id == row.id);
                self.family = (!same || more).then(|| (row.node_id.clone(), row.id.clone()));
                self.show_all = more && !(same && self.show_all);
            }
            RowAction::FamilyKey(root, open) => {
                let row = &store.sessions[root];
                self.family = open.then(|| (row.node_id.clone(), row.id.clone()));
                self.show_all = false;
                if !open { self.focus_root = Some(root); }
            }
            RowAction::Fold(key) => { self.folds_changed = true; match self.folded.iter().position(|folded| *folded == key) {
                Some(at) => { self.folded.swap_remove(at); }
                None => self.folded.push(key),
            } },
            RowAction::Project(at, point) => if let Some(Listed::Heading { text, fold: Some(Fold { key, root: Some(root), .. }) }) = self.rows.get(at) {
                let row = &store.sessions[*root];
                self.project_menu = Some(ProjectMenu { key: key.clone(), label: text.clone(), node: row.node_id.clone(), folder: project_directory(row).into(), at: point });
            },
            RowAction::Step(at, down) => {
                let chat = |at: &usize| matches!(self.rows[*at], Listed::Chat(_));
                let next = if down { (at + 1..self.rows.len()).find(chat) } else { (0..at).rev().find(chat) };
                if let Some(Listed::Chat(row)) = next.map(|next| &self.rows[next]) {
                    self.pending_open = Some(row.index);
                    self.anchor = store.session_at(row.index).map(|row| (row.node_id.clone(), row.id.clone()));
                }
                self.picks.clear();
                self.step = next;
            }
            RowAction::Rename(index, waiting) => {
                self.begin_rename(&store.sessions[index]);
                if let Some(rename) = &mut self.rename { rename.waiting = waiting; }
            }
            RowAction::RenameText(text) => if let Some(rename) = &mut self.rename { rename.text = text; },
            RowAction::RenameEnd { save } => if let Some(rename) = self.rename.take().filter(|_| save) {
                let name = rename.text.trim();
                let valid = !name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control);
                if valid && store.session(&rename.node, &rename.id).is_some_and(|row| session_label(row) != name) {
                    self.renamed = Some((rename.node, rename.id, name.into()));
                }
            },
            RowAction::ShowAll => {
                (self.query.on, self.query.by, self.query.project) = (None, None, None);
                self.query_changed = true;
            }
        }
        true
    }

    fn draw_project_menu(&mut self, ui: &mut Ui) -> bool {
        let Some(menu) = &self.project_menu else { return false };
        let folded = self.folded.contains(&menu.key);
        let new = format!("New chat in {}", menu.label);
        let items = [new.as_str(), "Copy path", "Project settings…", if folded { "Expand" } else { "Collapse" }].map(MenuItem::new);
        let chosen = kit::menu(ui, "project-context", menu.at, "Project actions", &items);
        if chosen.chosen.is_none() && !chosen.dismissed { return false; }
        let ProjectMenu { key, node, folder, .. } = self.project_menu.take().expect("an open menu");
        self.dirty = true;
        match chosen.chosen {
            Some(0) => self.place = Some(Place::NewChat { node, folder }),
            Some(1) => { let _ = ui.request_clipboard_write(&folder); }
            Some(2) => self.place = Some(Place::Settings { node, folder }),
            Some(_) if folded => { self.folded.retain(|other| *other != key); self.folds_changed = true; }
            Some(_) => { self.folded.push(key); self.folds_changed = true; }
            None => {}
        }
        true
    }

    pub fn warm_scroll_frame(&mut self, ui: &mut Ui, store: &Store) {
        let now = now_ms();
        self.rebuild(store, now);
        self.draw_rows(ui, store, &Crew::default(), now, None, &mut |_| {});
    }

    fn draw_rows(&self, ui: &mut Ui, store: &Store, crew: &Crew, now: u64, mut paging: Option<&mut dyn FnMut(&mut Ui)>, act: &mut dyn FnMut(RowAction)) {
        let list = SectionList::new(self.rows.len()).row_h(*ROW_LIST).measured().trail(S[5]).overlay_scrollbar();
        let mut first = None;
        let list = ui.section_list("build-sessions", &list, &|at| self.row_key(store, at), &mut |ui, part, _| {
            let SectionPart::Row(at) = part else { return };
            let row = motion::group(ui, "row", |ui| match &self.rows[at] {
                Listed::Filter => {
                    ui.row(Node::row().w(Size::Grow).pad_x(*LIST_PAD).gap(S[3]).align(Align::Center), |ui| {
                        let mut text = String::new();
                        if let Some(node) = self.query.on.as_deref() {
                            let name = store.gateways.iter().find(|peer| *peer.id == *node && !peer.name.is_empty()).map_or(node, |peer| &peer.name);
                            let _ = write!(text, "On {name} ");
                        }
                        if let Some(agent) = self.query.by.as_deref() { let _ = write!(text, "By {} ", harness_name(agent)); }
                        text.push_str(self.query.project.as_deref().unwrap_or_default());
                        ui.label(text.trim_end(), *META);
                        if kit::quiet(ui, "show-all", "Show all").clicked { act(RowAction::ShowAll); }
                    });
                }
                Listed::Heading { text, fold } => draw_heading(ui, at, text, fold.as_ref(), self.project_menu.as_ref().is_some_and(|menu| fold.as_ref().is_some_and(|fold| fold.key == menu.key)), act),
                Listed::Chat(row) => {
                    let selected = self.selected.as_ref().is_some_and(|(node, id)| *node == store.sessions[row.index].node_id && *id == store.sessions[row.index].id);
                    let session = &store.sessions[row.index];
                    match &self.rename {
                        Some(rename) if rename.waiting == row.waiting && rename.node == session.node_id && rename.id == session.id => draw_rename(ui, rename, row.child.is_some(), act),
                        _ => {
                            let opened = self.menu.as_ref().is_some_and(|(node, id)| *node == session.node_id && *id == session.id);
                            let picked = self.picks.len() > 1 && self.picks.iter().any(|(node, id)| *node == session.node_id && *id == session.id);
                            let shift = ui.key_down(KeyCode::Shift);
                            let link = draw_chat(ui, store, crew, row, selected, opened || picked, now, &mut |action| act(match action {
                                RowAction::Open(_) if shift => RowAction::Pick(at),
                                action => action,
                            }));
                            if self.step == Some(at) { ui.focus_box(&link.handle); }
                            if !link.focused { return; }
                            if ui.key_pressed(KeyCode::F2, Mods::NONE) { act(RowAction::Rename(row.index, row.waiting)); }
                            if !self.picks.is_empty() && ui.key_pressed(KeyCode::Escape, Mods::NONE) { act(RowAction::Unpick); }
                            let chat = |at: &usize| matches!(self.rows[*at], Listed::Chat(_));
                            if ui.key_pressed(KeyCode::ArrowDown, Mods::SHIFT) { if let Some(next) = (at + 1..self.rows.len()).find(chat) { act(RowAction::Pick(next)); } }
                            if ui.key_pressed(KeyCode::ArrowUp, Mods::SHIFT) { if let Some(next) = (0..at).rev().find(chat) { act(RowAction::Pick(next)); } }
                            if ui.key_pressed(KeyCode::ArrowDown, Mods::NONE) { act(RowAction::Step(at, true)); }
                            if ui.key_pressed(KeyCode::ArrowUp, Mods::NONE) { act(RowAction::Step(at, false)); }
                            let family = row.family.map(|_| row.index).or_else(|| self.roots.get(&row.index).copied());
                            if let Some(root) = family {
                                if ui.key_pressed(KeyCode::ArrowLeft, Mods::NONE) { act(RowAction::FamilyKey(root, false)); }
                                if ui.key_pressed(KeyCode::ArrowRight, Mods::NONE) { act(RowAction::FamilyKey(root, true)); }
                            }
                        }
                    }
                }
                Listed::More { root, hidden } => {
                    let text = hidden.map_or_else(|| "Show less".into(), |hidden| format!("Show {hidden} more"));
                    let more = kit::press(ui, "family-more", &text, Node::row().w(Size::Grow).h_px(*ROW).padding(Edges::ZERO.l(child_inset())).align(Align::Center), &Pressable::DEFAULT.look(&WASH), |ui, _| { ui.label(&text, SMALL.weight(700)); });
                    if more.clicked { act(RowAction::FamilyMore(*root)); }
                }
                Listed::Older(index) => if let Some(row) = store.session_at(*index) { draw_older(ui, store, row, *index, now, act); },
                Listed::Empty => {
                    let text = if self.query.find.is_some() { "No open chat matches." } else { "No chats yet." };
                    ui.row(Node::row().w(Size::Grow).pad_x(*LIST_PAD).pad_y(12.0), |ui| { ui.label(text, BODY.color(TEXT2)); });
                }
                Listed::Paging => {
                    ui.column(Node::column().w(Size::Grow).pad_x(*MARGIN), |ui| if let Some(paging) = &mut paging { paging(ui); });
                }
            });
            let first = first.get_or_insert(at);
            self.motion.draw(ui, &row, self.row_key(store, at) as u64, at - *first);
        });
        if self.restore.take() { ui.set_scroll_offset(&list.handle, self.scroll); }
        self.list.set(Some(list.handle));
        if let Some(at) = self.step { ui.reveal(&list.handle, at); }
    }

    fn row_key(&self, store: &Store, at: usize) -> i64 {
        let chat = |kind: i64, index: usize| store.session_at(index).map_or(kind, |row| key_of(key_of(kind, &row.node_id), &row.id));
        match &self.rows[at] {
            Listed::Filter => 1,
            Listed::Empty => 2,
            Listed::Paging => 3,
            Listed::Heading { text, fold } => key_of(4, fold.as_ref().map_or(text, |fold| &fold.key)),
            Listed::Chat(row) => chat(if row.waiting { 5 } else { 6 }, row.index),
            Listed::More { root, .. } => chat(7, *root),
            Listed::Older(index) => chat(8, *index),
        }
    }
}

/// Every open chat under the chat that started it.
#[derive(Default)]
struct Families {
    /// First the chats the person started, newest first, so that activity never moves a row; then agent chats whose creator is not listed.
    all: Vec<Family>,
    mine: usize,
    /// The projects or machines by name, then "From agents".
    groups: Vec<Group>,
    by: Option<GroupBy>,
}

struct Group {
    key: Rc<str>,
    label: Rc<str>,
    of: Vec<usize>,
}

impl Families {
    fn new(store: &Store) -> Self {
        let sessions = &store.sessions;
        let own = |row: &SessionRow| row.transport.as_ref() != "shell" || row.parent_id.is_empty();
        let by_id: HashMap<&str, usize> = sessions.iter().enumerate().filter(|(_, row)| own(row)).map(|(index, row)| (row.id.as_ref(), index)).collect();
        // The chat a row folds under: a helper's parent, else the open chat of the same project that made a top-level start.
        let creator = |row: &SessionRow| -> Option<Option<usize>> {
            if !row.parent_id.is_empty() { return Some(by_id.get(row.parent_id.as_ref()).copied().filter(|&index| sessions[index].id != row.id)); }
            let origin = by_id.get(row.origin_id.as_ref()).copied()?;
            let same = GroupBy::Project.group(store, &sessions[origin]).0 == GroupBy::Project.group(store, row).0;
            (sessions[origin].closed_at.is_none() && same && sessions[origin].id != row.id).then_some(Some(origin))
        };
        let mut order: Vec<usize> = (0..sessions.len()).filter(|&index| own(&sessions[index])).collect();
        // A chat still starting has no start time yet: it is the newest.
        let started = |index: usize| sessions[index].started_at.as_deref().unwrap_or(if sessions[index].conversation_state.as_ref() == "starting" { "~" } else { "" });
        order.sort_by(|&a, &b| started(b).cmp(started(a)));
        let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
        for &index in &order {
            if let Some(Some(creator)) = creator(&sessions[index]) { kids.entry(creator).or_default().push(index); }
        }
        let mut seen = HashSet::new();
        let mut family = |root: usize| {
            if !seen.insert(root) { return None; }
            let mut members = Vec::new();
            let mut walk = vec![(root, false)];
            while let Some((creator, nested)) = walk.pop() {
                for &index in kids.get(&creator).into_iter().flatten() {
                    if !seen.insert(index) { continue; }
                    let via = if nested { short_title(&sessions[creator], Some(&sessions[root])) } else { String::new() };
                    members.push(Member { index, title: short_title(&sessions[index], Some(&sessions[root])).into(), via: via.into(), started: None });
                    walk.push((index, true));
                }
            }
            members.sort_by(|a, b| started(b.index).cmp(started(a.index)).then_with(|| sessions[a.index].id.cmp(&sessions[b.index].id)));
            // Start times tell exact repeats apart; those of one minute are numbered from the oldest too.
            let mut repeats: HashMap<String, Vec<usize>> = HashMap::new();
            for (at, member) in members.iter().enumerate().rev() { repeats.entry(member.title.to_lowercase()).or_default().push(at); }
            for same in repeats.values().filter(|same| same.len() > 1) {
                let time = |at: usize| sessions[members[at].index].started_at.as_deref().and_then(utc_time_ms).map_or_else(Text::default, local_clock);
                let times: Vec<Text> = same.iter().map(|&at| time(at)).collect();
                for (nth, &at) in same.iter().enumerate() {
                    let minute = times.iter().enumerate().filter(|(_, time)| **time == times[nth]);
                    let text = match minute.clone().count() { 1 => times[nth].clone(), _ => text!("{} #{}", times[nth], minute.take_while(|(other, _)| *other <= nth).count()) };
                    members[at].started = Some(text.trim_start().into());
                }
            }
            Some(Family { root, title: short_title(&sessions[root], None).into(), members })
        };
        let mut mine = Vec::new();
        let mut strays = Vec::new();
        for &index in &order {
            let row = &sessions[index];
            match creator(row) {
                None if !row.origin_id.is_empty() || row.started_by.as_ref().is_none_or(|by| by.agent.as_deref().unwrap_or_default().is_empty()) => mine.extend(family(index)),
                Some(Some(_)) => {}
                _ => strays.extend(family(index)),
            }
        }
        // A loop of creators has no top; its chats still show.
        strays.extend(order.iter().filter_map(|&index| family(index)));
        let count = mine.len();
        mine.extend(strays);
        Self { all: mine, mine: count, ..Self::default() }
    }

    fn group(&mut self, store: &Store, by: GroupBy) {
        if self.by.replace(by) == Some(by) { return; }
        self.groups.clear();
        for (at, family) in self.all[..self.mine].iter().enumerate() {
            let (key, label) = by.group(store, &store.sessions[family.root]);
            match self.groups.iter_mut().find(|group| *group.key == *key) {
                Some(group) => group.of.push(at),
                None => self.groups.push(Group { key: key.into(), label: label.into(), of: vec![at] }),
            }
        }
        self.groups.sort_by_cached_key(|group| (group.label.to_lowercase(), group.key.clone()));
        self.groups.push(Group { key: FROM_AGENTS.into(), label: FROM_AGENTS.into(), of: (self.mine..self.all.len()).collect() });
    }

    fn title(&self, index: usize) -> Rc<str> {
        self.all.iter().find_map(|family| if family.root == index { Some(&family.title) } else {
            family.members.iter().find(|chat| chat.index == index).map(|chat| &chat.title)
        }).cloned().unwrap_or_else(|| "".into())
    }
}

/// The inset of a family row: `--s8`, on a phone `--margin` and 12.
fn child_inset() -> f32 { if kit::phone() { *MARGIN + 12.0 } else { 24.0 } }

/// The wash a row keeps while its menu is open.
fn washed(node: Node, on: bool) -> Node { if on { node.look(Look::NONE.fill(ink(PRESS))) } else { node } }

fn draw_heading(ui: &mut Ui, at: usize, text: &str, fold: Option<&Fold>, opened: bool, act: &mut dyn FnMut(RowAction)) {
    ui.row(Node::row().w(Size::Grow).padding(Edges::ZERO.l(*LIST_PAD).t(S[3])), |ui| {
        let Some(fold) = fold else {
            ui.label(text, GROUP.role(Role::Heading));
            return;
        };
        let press = kit::press(ui, "fold", text, washed(Node::row().w(Size::Grow).h_px(*ROW).align(Align::Center), opened), &Pressable::DEFAULT, |ui, state| {
            let label = if state.hovered { GROUP.color(TEXT) } else { *GROUP };
            ui.label(text, label.grow().ellipsis());
            if let Some(count) = fold.count {
                ui.row(Node::row().w_px(44.0).justify(Justify::Center), |ui| { ui.label_fmt(format_args!("{count}"), label); });
            }
        });
        kit::expandable(ui, &press.handle, fold.open);
        if fold.root.is_some() && context(ui, &press) {
            act(RowAction::Project(at, press_point(ui, &press.handle)));
        } else if press.clicked {
            act(RowAction::Fold(fold.key.clone()));
        }
    });
}

/// A secondary press, or a touch held in place.
pub(super) fn context(ui: &mut Ui, press: &Response) -> bool { press.secondary || ui.gesture(&press.handle, &pxui::GestureOpts::DEFAULT.long_press()).long_pressed }

/// Where a menu for the press on `node` opens: beside the pointer.
pub(crate) fn press_point(ui: &Ui, node: &pxui::Handle) -> Point {
    let (x, y) = ui.signal(node).press_point;
    Point::new(x as f32 + 4.0, y as f32)
}

/// A title and one line of words, state first. The lime bar is the only decoration.
fn draw_chat(ui: &mut Ui, store: &Store, crew: &Crew, row: &Row, selected: bool, opened: bool, now: u64, act: &mut dyn FnMut(RowAction)) -> Response {
    let session = &store.sessions[row.index];
    let state = glyph(store, session, now);
    // Ages change with the minute, the working clock with the second.
    let minute = now - now % 60_000;
    let needs = state == Glyph::NeedsYou;
    let working = matches!(state, Glyph::Running | Glyph::Restarting);
    let weight = if needs { 700 } else if selected { 650 } else if row.child.is_some() { 400 } else { 500 };
    let harness = Some(Text::from(harness_name(&session.harness)));
    let parts = match &row.child {
        Some((via, started)) => [
            needs.then(|| "needs you".into()),
            harness,
            (!needs && !working).then(|| started.as_deref().map(Text::from).or_else(|| state_word(session, state, false, minute))).flatten(),
            (!via.is_empty()).then(|| text!("via {via}")),
        ],
        None => [
            (!working).then(|| state_word(session, state, true, minute)).flatten(),
            harness,
            peer_name(store, session).map(Into::into),
            crew.build_origin(&session.id).filter(|(_, build)| !build.agent.is_empty()).map(|(_, build)| text!("for {}", build.agent)),
        ],
    };
    let meta = Text::joined_some(" · ", &parts);
    let phone = kit::phone();
    let (h, inset) = if row.child.is_some() { (*ROW, child_inset()) } else { (*ROW_LIST, *LIST_PAD) };
    let sized = |node: Node| if phone { node.min_h(h) } else { node.h_px(h) };
    let column = if phone { ui.content_rect().w } else { kit::LIST_W };
    let count = row.family.map(|(count, open)| (if count == 1 { "1 chat".into() } else { text!("{count} chats") }, open));
    let title_label = BODY.weight(weight).line_height(if phone { 22.0 } else { 20.0 });
    let title = if row.child.is_some() { row.title.as_ref().into() } else {
        let family = count.as_ref().map_or(0.0, |(text, open)| 44f32.max(ui.text_service().width(text, META.weight(if *open { 700 } else { 500 }), None).unwrap_or(0.0) + 2.0 * S[3]));
        kit::whole_words(ui, &row.title, title_label, column - 2.0 * inset - family, if phone { 2 } else { 1 })
    };
    let mut open = None;
    let outer = ui.row(washed(sized(Node::row().w(Size::Grow)), opened), |ui| {
        ui.stack(sized(Node::stack().w(Size::Grow)), |ui| {
            let node = sized(Node::row().w(Size::Grow)).padding(Edges::new(inset, if phone { S[3] } else { 0.0 }, *LIST_PAD, if phone { S[3] } else { 0.0 })).gap(S[3]).align(Align::Center);
            let link = kit::press(ui, "open", &session_label(session), node, &Pressable::DEFAULT.look(&WASH).selected(selected), |ui, _| {
                if row.child.is_some() {
                    ui.label(&row.title, BODY.weight(weight).grow().ellipsis());
                    if working { progress(ui); }
                    let label = if needs { META.weight(600).color(TEXT) } else { *META };
                    // At most 45% of the row's text, the working line included.
                    let most = 0.45 * (column - inset - *LIST_PAD) - if working { 24.0 + S[1] } else { 0.0 };
                    let wide = ui.text_service().width(&meta, label, None).unwrap_or(0.0) > most;
                    ui.label(&meta, if wide { label.w_px(most).ellipsis() } else { label });
                    return;
                }
                ui.column(Node::column().w(Size::Grow), |ui| {
                    ui.label(&title, if phone { title_label.grow().wrap() } else { title_label.grow().ellipsis() });
                    ui.row(Node::row().w(Size::Grow).h_px(17.0).gap(S[1]).align(Align::Center), |ui| {
                        if working {
                            ui.row(kit::FIT.gap(S[2]).align(Align::Center), |ui| {
                                progress(ui);
                                if let Some(since) = session.last_used.as_deref().or(session.started_at.as_deref()).and_then(utc_time_ms) {
                                    ui.label(&clock(now.saturating_sub(since)), META.line_height(17.0));
                                }
                            });
                        }
                        ui.label(&meta, META.line_height(17.0).grow().ellipsis());
                    });
                });
            });
            if context(ui, &link) {
                act(RowAction::Menu(row.index, MenuAt::Point(press_point(ui, &link.handle))));
            } else if ui.signal(&link.handle).double_clicked {
                act(RowAction::Rename(row.index, row.waiting));
            } else if link.clicked {
                ui.focus_box(&link.handle);
                act(RowAction::Open(row.index));
            }
            open = Some(link);
            if phone { return; }
            ui.row(Node::row().w(Size::Grow).h_px(h).justify(Justify::End).align(Align::Center).padding(Edges::ZERO.r(S[3])), |ui| {
                const SHOWN: States = States::of(Look::NONE.fill(ink(PRESS)));
                const HIDDEN: States = States::of(Look::NONE).hover(Look::NONE.fill(ink(PRESS))).focus(Look::NONE.fill(ink(PRESS)));
                let more = kit::press(ui, "more", &text!("More actions for {}", row.title), Node::row().w_px(*CTL).h_px(*CTL).align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(if link.hovered { &SHOWN } else { &HIDDEN }), |ui, state| {
                    if link.hovered || state.hovered || state.focused { ui.label("⋯", *BODY); }
                });
                if more.clicked { act(RowAction::Menu(row.index, MenuAt::Under(ui.rect(&more.handle)))); }
            });
        });
        if let Some((text, open)) = &count {
            let open = *open;
            // Its own full-height target: the title opens the chat, the count opens its family.
            let press = kit::press(ui, "family", text, kit::FIT.h(Size::Grow).min_w(44.0).pad_x(S[3]).align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(&WASH), |ui, state| {
                ui.label(text, META.weight(if open { 700 } else { 500 }).color(if open || state.hovered { TEXT } else { TEXT2 }));
            });
            kit::expandable(ui, &press.handle, open);
            if press.clicked { act(RowAction::Family(row.index)); }
        }
    });
    if needs || row.needs_below { kit::left_bar(ui, &outer, 6.0, SIGNAL, 2.0); } else if selected { kit::left_bar(ui, &outer, 3.0, TEXT, 2.0); }
    open.expect("a drawn row")
}

/// The name in place of its row: Enter or leaving saves, Escape does not.
fn draw_rename(ui: &mut Ui, rename: &Rename, child: bool, act: &mut dyn FnMut(RowAction)) {
    let (h, inset) = if child { (*ROW, child_inset()) } else { (*ROW_LIST, *LIST_PAD) };
    ui.row(Node::row().w(Size::Grow).h_px(h).padding(Edges::ZERO.l(inset).r(*LIST_PAD)).align(Align::Center), |ui| {
        let field = kit::field(ui, "session-name", &rename.text, &kit::Field { name: "Session name", grab: rename.grab, select: true, ..Default::default() });
        let done = field.focused && ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE) || !field.focused && !rename.grab;
        if field.focused && ui.key_pressed(pxui::KeyCode::Escape, pxui::Mods::NONE) {
            act(RowAction::RenameEnd { save: false });
        } else if let Some(text) = field.changed {
            act(RowAction::RenameText(text));
        } else if done {
            act(RowAction::RenameEnd { save: true });
        }
    });
}

/// The working line, announced as "Working".
fn progress(ui: &mut Ui) {
    let line = ui.row(kit::FIT.role(Role::Label), kit::working_line);
    ui.a11y_name(&line, "Working");
}

fn draw_older(ui: &mut Ui, store: &Store, row: &SessionRow, index: usize, now: u64, act: &mut dyn FnMut(RowAction)) {
    let label = session_label(row);
    let meta = [
        row.last_used.as_deref().and_then(utc_time_ms).map(|at| short_age(at, now)),
        Some(project_label(row).into()),
        peer_name(store, row).map(Into::into),
        Some(harness_name(&row.harness).into()),
    ];
    let meta = Text::joined_some(" · ", &meta);
    let press = kit::press(ui, "older", &label, Node::column().w(Size::Grow).min_h(*ROW_LIST).pad_x(*MARGIN).pad_y(S[0]).justify(Justify::Center), &Pressable::DEFAULT.look(&WASH), |ui, _| {
        ui.label(&label, BODY.grow().ellipsis());
        ui.label(&meta, META.grow().ellipsis());
    });
    if context(ui, &press) {
        act(RowAction::Menu(index, MenuAt::Point(press_point(ui, &press.handle))));
    } else if press.clicked {
        act(RowAction::Open(index));
    }
}

/// Every word must be in the chat's title, project, machine, agent, "working" or the chat it was started from.
fn matches_find(store: &Store, row: &SessionRow, root: Option<&SessionRow>, find: &str, now: u64) -> bool {
    let fields = [
        row.name.as_ref(),
        row.title.as_ref(),
        row.project_key.as_ref(),
        project_label(row),
        machine_name(store, row),
        harness_name(&row.harness),
        if glyph(store, row, now) == Glyph::Running { "working" } else { "" },
        root.map_or("", |root| if root.name.is_empty() { &root.title } else { &root.name }),
    ];
    find.split_whitespace().all(|word| {
        fields.iter().any(|field| {
            if field.is_ascii() && word.is_ascii() {
                return field.as_bytes().windows(word.len()).any(|part| part.eq_ignore_ascii_case(word.as_bytes()));
            }
            field.char_indices().any(|(start, _)| {
                let mut field = field[start..].chars().flat_map(char::to_lowercase);
                word.chars().flat_map(char::to_lowercase).all(|ch| field.next() == Some(ch))
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_search_reuses_unchanged_rows_and_matches_ascii_and_unicode() {
        let mut store = Store::default();
        store.sessions.push(SessionRow {
            id: "chat".into(), name: "Conversation notes".into(), title: "ÉTUDE".into(),
            directory: "/work/Kit".into(), ..SessionRow::default()
        });
        let mut list = BuildList::new(SessionQuery::default());
        list.set_search_bytes("NOTES étude kit".as_bytes());
        list.rebuild(&store, 0);
        assert!(list.rows.iter().any(|row| matches!(row, Listed::Chat(_))));
        let revision = list.rows_revision;
        list.set_search_bytes("NOTES étude kit".as_bytes());
        list.rebuild(&store, 0);
        assert_eq!(list.rows_revision, revision);
        list.set_search_bytes(b"does not match");
        list.rebuild(&store, 0);
        assert!(list.rows.iter().any(|row| matches!(row, Listed::Empty)));
        assert_ne!(list.rows_revision, revision);
    }

    #[test]
    fn build_search_reindexes_reordered_sessions_after_refresh() {
        let mut store = Store::default();
        for (id, parent) in [("chat-b", ""), ("chat-a", "chat-b")] {
            store.sessions.push(SessionRow {
                id: id.into(), name: id.into(), parent_id: parent.into(), ..Default::default()
            });
        }
        let mut list = BuildList::new(SessionQuery::default());
        list.set_search_bytes(b"chat");
        list.rebuild(&store, 0);
        list.set_search_bytes(b"chat-a");
        list.rebuild(&store, 0);
        assert!(list.rows.iter().any(|row| matches!(row, Listed::Chat(Row { index: 1, child: Some(_), .. }))));
        store.sessions.swap(0, 1);
        list.invalidate();
        assert_eq!(list.root_of(&store, &store.sessions[0]).map(|(root, title)| (&*root.id, title)), Some(("chat-b", "chat-b".into())));
        assert!(list.root_of(&store, &store.sessions[1]).is_none(), "a root has no root of its own");
        assert!(list.rows.iter().any(|row| matches!(row, Listed::Chat(Row { index: 0, child: Some(_), .. }))));
    }

    #[test]
    fn arrows_open_the_next_chat_and_the_kept_list_follows_its_rows() {
        use pxui::testing;
        let mut store = Store::default();
        for (id, state) in [("One", "needs_you"), ("Two", "idle"), ("Three", "idle")] {
            store.sessions.push(SessionRow { id: id.into(), name: id.into(), directory: "/work/app".into(), transport: "acp".into(), conversation_state: state.into(), running: true, reachable: true, started_at: Some(format!("2026-01-0{}T00:00:00Z", id.len()).into()), ..Default::default() });
        }
        let mut list = BuildList::new(SessionQuery::default());
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        ui.set_a11y(true);
        for _ in 0..3 { testing::frame(&mut ui, &[], &mut |ui| { list.draw(ui, &store, &Crew::default()); }); }
        let rows: Vec<_> = list.rows.iter().filter_map(|row| match row { Listed::Chat(row) => Some(row.index), _ => None }).collect();
        let first = testing::find(&ui, Role::Button, &store.sessions[rows[1]].name).unwrap();
        // The waiting chat is listed twice; its copy under the project is the second row.
        testing::click(&mut ui, f64::from(first.x + 20.0), f64::from(first.y + 8.0), &mut |ui| { list.draw(ui, &store, &Crew::default()); });
        let at = rows.iter().position(|&index| Some(index) == list.pending_open).expect("the click opens its chat");
        list.pending_open = None;
        testing::frame(&mut ui, &[], &mut |ui| { list.draw(ui, &store, &Crew::default()); });
        testing::key(&mut ui, KeyCode::ArrowDown, &mut |ui| { list.draw(ui, &store, &Crew::default()); });
        assert_eq!(list.pending_open.take(), Some(rows[at + 1]));
        for _ in 0..2 { testing::frame(&mut ui, &[], &mut |ui| { list.draw(ui, &store, &Crew::default()); }); }
        testing::key(&mut ui, KeyCode::ArrowUp, &mut |ui| { list.draw(ui, &store, &Crew::default()); });
        assert_eq!(list.pending_open.take(), Some(rows[at]));
        // The section over the rows leaves: the kept rows move to their measured places.
        store.sessions[0].conversation_state = "idle".into();
        list.invalidate();
        for _ in 0..4 { testing::frame(&mut ui, &[], &mut |ui| { list.draw(ui, &store, &Crew::default()); }); }
        assert!(testing::find(&ui, Role::Label, "Needs you").is_none());
    }

    #[test]
    fn a_late_peer_list_puts_this_machines_waiting_chats_first() {
        let mut store = Store::default();
        for (id, node) in [("Theirs", "peer"), ("Ours", "gateway")] {
            store.sessions.push(SessionRow { id: id.into(), node_id: node.into(), name: id.into(), directory: "/work/app".into(), transport: "acp".into(), conversation_state: "needs_you".into(), running: true, reachable: true, ..Default::default() });
        }
        let mut list = BuildList::new(SessionQuery::default());
        let waiting = |list: &BuildList| list.rows.iter().filter_map(|row| match row { Listed::Chat(row) if row.waiting => Some(row.index), _ => None }).collect::<Vec<_>>();
        list.rebuild(&store, 0);
        assert_eq!(waiting(&list), [0, 1]);
        store.gateways.push(app_core::store::Gateway { id: "peer".into(), name: "mac-mini".into(), online: true, ..Default::default() });
        list.rebuild(&store, 0);
        assert_eq!(waiting(&list), [1, 0]);
    }

    #[test]
    fn build_history_search_ignores_machine_and_excludes_live_ids() {
        let row = |id: &str, machine: &str| SessionRow {
            id: id.into(), name: "Planning".into(), node_id: machine.into(), reachable: true, transport: "acp".into(), ..Default::default()
        };
        let mut store = Store { sessions: vec![row("live", "local")], ..Default::default() };
        store.append_history(vec![row("live", "peer"), row("older", "peer")]);
        let mut list = BuildList::new(SessionQuery { on: Some("local".into()), find: Some("Planning".into()), ..Default::default() });
        list.rebuild(&store, now_ms());
        let older: Vec<_> = list.rows.iter().filter_map(|row| match row {
            Listed::Older(index) => store.session_at(*index).map(|row| row.id.as_ref()),
            _ => None,
        }).collect();
        assert_eq!(older, ["older"]);
    }

    #[test]
    fn build_history_renders_archived_matches_and_find_older() {
        use pxui::{doc, testing, ui::Role};

        let mut store = Store::default();
        let archived = SessionRow {
            id: "old".into(),
            name: "Planning".into(),
            title: "Étude release".into(),
            directory: "/work/app".into(),
            archived_at: Some("fixture".into()),
            ..SessionRow::default()
        };
        store.append_history(vec![archived.clone(), archived]);
        assert_eq!(store.history.len(), 1);
        let mut list = BuildList::new(SessionQuery {
            view_history: true,
            find: Some("étude APP".into()),
            ..SessionQuery::default()
        });
        list.finish_history(Ok("next-page".into()));
        let ui = doc::frames(3, &mut |ui| {
            list.draw(ui, &store, &Crew::default());
        });
        assert!(testing::find(&ui, Role::Button, "Planning").is_some());
        assert!(testing::find(&ui, Role::Button, "Find older").is_some());
        assert!(testing::find(&ui, Role::Button, "Close").is_none());
        assert_eq!(list.rows.iter().filter(|row| matches!(row, Listed::Chat(_))).count(), 0);
        assert_eq!(list.rows.iter().filter(|row| matches!(row, Listed::Older(_))).count(), 1);
    }

    #[test]
    fn build_f2_renames_the_focused_row() {
        use pxui::testing;
        let mut store = Store::default();
        for (id, name) in [("open", "Open chat"), ("focused", "Focused chat")] {
            store.sessions.push(SessionRow { id: id.into(), name: name.into(), node_id: "local".into(), reachable: true, transport: "acp".into(), ..Default::default() });
        }
        for selected in [None, Some(("local".into(), "open".into()))] {
            let mut list = BuildList::new(SessionQuery::default());
            list.selected = selected;
            list.rebuild(&store, now_ms());
            list.step = list.rows.iter().position(|row| matches!(row, Listed::Chat(row) if row.index == 1));
            let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
            let mut draw = |ui: &mut Ui| { list.draw(ui, &store, &Crew::default()); };
            testing::frame(&mut ui, &[], &mut draw);
            testing::key(&mut ui, KeyCode::F2, &mut draw);
            assert_eq!(list.rename.as_ref().map(|rename| &*rename.id), Some("focused"));
            assert_eq!(list.pending_open, None);
        }
    }

    #[test]
    fn build_family_arrows_work_from_a_member_and_focus_the_root() {
        use pxui::testing;
        let mut store = Store::default();
        for (id, name, parent, origin, working) in [
            ("root", "Root chat", "", "", false),
            ("child", "Active child", "", "root", true),
            ("helper", "Helper chat", "child", "", true),
        ] {
            store.sessions.push(SessionRow {
                id: id.into(), name: name.into(), parent_id: parent.into(), origin_id: origin.into(), node_id: "local".into(),
                project_key: "project".into(), conversation_state: if working { "working" } else { "idle" }.into(),
                running: working, reachable: true, transport: "acp".into(), ..Default::default()
            });
        }
        let mut list = BuildList::new(SessionQuery::default());
        list.rebuild(&store, now_ms());
        list.step = list.rows.iter().position(|row| matches!(row, Listed::Chat(row) if row.index == 1));
        assert!(list.step.is_some());
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        let frame = |ui: &mut Ui, list: &mut BuildList| testing::frame(ui, &[], &mut |ui| { list.draw(ui, &store, &Crew::default()); });
        let key = |ui: &mut Ui, list: &mut BuildList, key| testing::key(ui, key, &mut |ui| { list.draw(ui, &store, &Crew::default()); });
        frame(&mut ui, &mut list);
        key(&mut ui, &mut list, KeyCode::ArrowRight);
        assert_eq!(list.family.as_ref().map(|(_, id)| &**id), Some("root"));
        frame(&mut ui, &mut list);
        assert!(list.rows.iter().any(|row| matches!(row, Listed::Chat(row) if row.index == 2)));
        key(&mut ui, &mut list, KeyCode::ArrowLeft);
        assert!(list.family.is_none());
        frame(&mut ui, &mut list);
        assert!(!list.rows.iter().any(|row| matches!(row, Listed::Chat(row) if row.index == 2)));
        key(&mut ui, &mut list, KeyCode::F2);
        assert_eq!(list.rename.as_ref().map(|rename| &*rename.id), Some("root"));
    }

    #[test]
    fn build_family_discloses_active_helpers_before_finished_nested_chats() {
        use pxui::{FrameIn, testing};
        let mut store = Store::default();
        for (id, name, parent, origin, state) in [
            ("root", "Root chat", "", "", "idle"),
            ("active", "Active helper", "root", "", "working"),
            ("nested", "Finished nested helper", "active", "", "idle"),
            ("origin", "Finished independent launch", "", "root", "idle"),
        ] {
            store.sessions.push(SessionRow {
                id: id.into(),
                name: name.into(),
                parent_id: parent.into(),
                origin_id: origin.into(),
                node_id: "fixture-peer".into(),
                project_key: "fixture-project".into(),
                conversation_state: state.into(),
                running: state == "working",
                reachable: true,
                transport: "acp".into(),
                ..SessionRow::default()
            });
        }
        let mut list = BuildList::new(SessionQuery::default());
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        ui.set_a11y(true);
        let mut draw = |ui: &mut Ui| {
            list.draw(ui, &store, &Crew::default());
        };
        let frame = FrameIn::new(700.0, 620.0);
        ui.frame(&frame, &mut draw).unwrap();
        assert!(testing::find(&ui, Role::Button, "Active helper").is_none());
        for (button, visible) in [
            ("3 chats", true),
            ("Show 2 more", true),
            ("Show less", false),
            ("3 chats", false),
        ] {
            let at = testing::find(&ui, Role::Button, button).unwrap();
            for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
                let event = pxui::Event::pointer(
                    kind,
                    0,
                    f64::from(at.x + at.w / 2.0),
                    f64::from(at.y + at.h / 2.0),
                );
                ui.frame(&FrameIn::new(700.0, 620.0).events(&[event]), &mut draw)
                    .unwrap();
            }
            ui.frame(&frame, &mut draw).unwrap();
            if button == "3 chats" {
                assert_eq!(
                    testing::find(&ui, Role::Button, "Active helper").is_some(),
                    visible
                );
            } else {
                assert_eq!(
                    testing::find(&ui, Role::Button, "Finished nested helper").is_some(),
                    visible
                );
                assert_eq!(
                    testing::find(&ui, Role::Button, "Finished independent launch").is_some(),
                    visible
                );
            }
        }
    }

    #[test]
    fn a_closed_chat_leaves_and_its_working_helper_stands_alone() {
        let mut store = Store::default();
        for (id, parent, state) in [("root", "", "idle"), ("busy", "root", "working"), ("done", "root", "idle")] {
            store.sessions.push(SessionRow { id: id.into(), parent_id: parent.into(), transport: "acp".into(), conversation_state: state.into(), running: true, reachable: true, ..Default::default() });
        }
        store.sessions[0].closed_at = Some("fixture".into());
        let mut list = BuildList::new(SessionQuery::default());
        list.rebuild(&store, 0);
        let chats: Vec<_> = list.rows.iter().filter_map(|row| match row { Listed::Chat(row) => Some((row.index, row.child.is_some())), _ => None }).collect();
        assert_eq!(chats, [(1, false)]);
    }

    #[test]
    fn helpers_arrive_moving_though_the_head_built_the_rows_first() {
        use pxui::{FrameIn, testing};
        motion::test_on(true);
        let mut store = Store::default();
        for (id, parent) in [("root", ""), ("helper", "root")] {
            store.sessions.push(SessionRow { id: id.into(), name: id.into(), parent_id: parent.into(), transport: "acp".into(), reachable: true, ..Default::default() });
        }
        let mut list = BuildList::new(SessionQuery::default());
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        ui.set_a11y(true);
        let mut at = |list: &mut BuildList, time: f64| {
            ui.frame(&FrameIn::new(700.0, 620.0).time(time), &mut |ui| {
                list.root_of(&store, &store.sessions[1]);
                list.draw(ui, &store, &Crew::default());
            }).unwrap();
            testing::find(&ui, Role::Button, "helper").map(|rect| rect.x + rect.w)
        };
        for time in [1.0, 2.0] { assert_eq!(at(&mut list, time), None); }
        list.family = Some(("".into(), "root".into()));
        list.dirty = true;
        at(&mut list, 3.0);
        let start = at(&mut list, 3.1).unwrap();
        let rest = at(&mut list, 4.0).unwrap();
        motion::test_on(false);
        assert!(start < rest, "it comes from the left: {start} {rest}");
    }

    #[test]
    fn session_group_and_project_links_group_and_filter_the_build_list() {
        use pxui::{FrameIn, Role, testing};
        let mut store = Store::default();
        for (id, name, machine, directory) in [("a", "First session", "fixture-a", "/work/One"), ("b", "Second session", "fixture-b", "/work/Two")] {
            store.sessions.push(SessionRow {
                id: id.into(), name: name.into(), node_id: machine.into(), directory: directory.into(),
                transport: "acp".into(), harness: if id == "a" { "claude" } else { "codex" }.into(), ..Default::default()
            });
        }
        let mut list = BuildList::new(SessionQuery::default());
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        ui.set_a11y(true);
        let frame = FrameIn::new(900.0, 620.0);
        ui.frame(&frame, &mut |ui| { list.draw(ui, &store, &Crew::default()); }).unwrap();
        assert!(testing::find(&ui, Role::Button, "One").is_some());
        assert!(testing::find(&ui, Role::Button, "Two").is_some());
        list.sync_route(&crate::parse("/sessions?group=machine&project=Two").unwrap());
        ui.frame(&frame, &mut |ui| { list.draw(ui, &store, &Crew::default()); }).unwrap();
        assert!(testing::find(&ui, Role::Button, "fixture-b").is_some());
        assert!(testing::find(&ui, Role::Button, "fixture-a").is_none());
        assert!(testing::find(&ui, Role::Label, "Second session").is_some());
        assert!(testing::find(&ui, Role::Label, "First session").is_none());
        let press = |ui: &mut Ui, list: &mut BuildList, name| {
            let button = testing::find(ui, Role::Button, name).unwrap();
            let mut build = |ui: &mut Ui| { list.draw(ui, &store, &Crew::default()); };
            testing::click(ui, f64::from(button.x + 4.0), f64::from(button.y + button.h / 2.0), &mut build);
            testing::frame(ui, &[], &mut build);
        };
        press(&mut ui, &mut list, "fixture-b");
        assert!(testing::find(&ui, Role::Label, "Second session").is_none());
        list.sync_route(&crate::parse("/sessions?group=machine&on=fixture-b&by=codex&find=SECOND").unwrap());
        ui.frame(&frame, &mut |ui| { list.draw(ui, &store, &Crew::default()); }).unwrap();
        assert!(testing::find(&ui, Role::Label, "Second session").is_some());
        press(&mut ui, &mut list, "Show all");
        assert!(list.query.on.is_none());
        assert!(list.query.by.is_none());
        assert!(list.query_changed());
        assert_eq!(list.query.find.as_deref(), Some("SECOND"));
    }
}
