//! What Settings' Global packages and a project's Packages share: the search over the catalog or a pasted source and server, its
//! result rows, and the login of a remote server.
use crate::kit::{self, Level, BODY, META, S};
use app_core::client::{Error, ErrorKind};
use app_core::readers::{
    global_packages::{module_of, Action, Globals, GlobalsState, Refused},
    project::packages::{server_name, Catalog, CatalogItem, Server, ServerSpec},
    system_panes::{self, McpLogin, McpLoginState},
};
use pxui::geom::Edges;
use pxui::ui::{key_of, Align, Look, Node, Size, States};
use pxui::{Event, KeyCode, MenuItem, Mods, Overlay, Point, Pressable, Rect, Ui};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Typing rests this long before the live registry is asked for it.
const SETTLE: Duration = Duration::from_millis(300);
/// The live MCP registry refuses shorter searches.
const LIVE_MIN_CHARS: usize = 3;
const MAX_ROWS: usize = 7;

struct Entry {
    /// Lowercase searchable text (`name\nsource\ndescription`).
    text: Box<str>,
    /// Preformatted subtitle (`"MCP server · ..."` or `"Package · ..."`), borrowed each frame.
    note: Box<str>,
    item: CatalogItem,
}

fn repository(module: &str) -> &str {
    module.match_indices('/').nth(1).map_or(module, |(at, _)| &module[..at])
}

impl Entry {
    fn new(item: CatalogItem, source: &str) -> Self {
        let about = item.description.as_deref().unwrap_or("");
        let text = format!("{}\n{source}\n{about}", item.name).to_lowercase();
        let note = if let Some(server) = &item.server {
            let address = server.url.as_deref().and_then(host).or(server.command.as_deref()).unwrap_or(about);
            format!("MCP server · {address}").into()
        } else {
            let path = module_of(source);
            let repo = repository(path);
            let kind = match path.split('/').nth(2) {
                Some("skills") => "Skill",
                Some("plugin" | "plugins") => "Plugin",
                _ => "Package",
            };
            format!("{kind} · {repo}").into()
        };
        Self { text: text.into(), note, item }
    }
}

struct LiveEntry {
    /// If this arrives in the base catalog too, keep the first result for the current query.
    key: Box<str>,
    entry: Entry,
}

/// The field that finds a package or server, and what it found.
#[derive(Default)]
pub(crate) struct Search {
    find: String,
    field: Option<i64>,
    variables: String,
    /// Lowercase trimmed `find`, reused in place across keystrokes.
    folded: String,
    pasted: Option<Entry>,
    open: bool,
    selected: Option<usize>,
    hovered: Option<usize>,
    focused: bool,
    /// The pasted server's name, once edited.
    name: Option<String>,
    grab: bool,
    /// When the live registry is asked for the typed text (three or more letters only).
    at: Option<Instant>,
    /// What the base catalogs answered. It only grows, so indices hold.
    items: Vec<Entry>,
    /// Canonical install keys of `items`.
    known: HashSet<Box<str>>,
    /// Display order for this query. An answer can only append, even during a press.
    shown: Vec<Found>,
    /// Incremented on every query change so late live answers for an old query are dropped.
    live_seq: u64,
    live_loading: bool,
    live: Vec<LiveEntry>,
    live_failed: bool,
    asked: bool,
    asks: VecDeque<Action>,
    waiting: usize,
    partial: bool,
}

/// The result row that was pressed.
#[derive(Clone, Copy)]
pub(crate) enum Found {
    Source,
    TurnOn(usize),
    Catalog(usize),
    Live(usize),
}

pub(crate) enum Pick {
    Spec(Box<str>),
    Server(ServerSpec),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Availability {
    Install,
    Installed,
    Global,
    TurnOn(usize),
    Taken,
}

impl Availability {
    fn action(self, found: Found) -> Option<Found> {
        match self {
            Self::Install => Some(found),
            Self::TurnOn(i) => Some(Found::TurnOn(i)),
            _ => None,
        }
    }
}

pub(crate) fn same_server(a: &ServerSpec, b: &ServerSpec) -> bool {
    match (&a.url, &b.url) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a.command.is_some() && a.command == b.command
            && a.args.as_deref().unwrap_or_default() == b.args.as_deref().unwrap_or_default(),
        _ => false,
    }
}

pub(crate) fn global_status(globals: &Globals, found: &CatalogItem, project: bool) -> Availability {
    let mut status = Availability::Install;
    for (i, item) in globals.packages.iter().enumerate() {
        let place = globals.project.as_ref().filter(|_| project);
        if project && !place.is_some_and(|p| item.offered(p)) { continue; }
        if let Some(server) = &found.server {
            if !item.server.as_ref().is_some_and(|other| same_server(server, other)) {
                if item.same_server(&server.name) { status = Availability::Taken; }
                continue;
            }
        } else if !found.spec.as_deref().is_some_and(|spec| item.same_module(spec)) { continue; }
        return match place {
            None => Availability::Installed,
            Some(p) if item.loads(p) || item.id.is_empty() => Availability::Global,
            Some(_) => Availability::TurnOn(i),
        };
    }
    status
}

/// Server aliases share a row. Arguments retain their boundaries.
fn install_key(item: &CatalogItem) -> Option<(Box<str>, String)> {
    if let Some(server) = &item.server {
        let source = if let Some(url) = &server.url { url.to_string() }
            else { format!("{} {}", server.command.as_deref()?, server.args_json()) };
        return Some((source.clone().into(), source));
    }
    let spec = item.spec.as_deref()?;
    Some((module_of(spec).to_ascii_lowercase().into(), spec.to_string()))
}

fn matches_folded(text: &str, folded: &str) -> bool {
    !folded.is_empty() && folded.split_whitespace().all(|word| text.contains(word))
}

impl Search {
    pub fn is_empty(&self) -> bool {
        self.find.is_empty()
    }

    pub fn seed(&mut self, text: &str, focus: bool) {
        self.set(text);
        self.grab = focus;
    }

    fn set(&mut self, text: &str) {
        self.find.clear();
        self.variables.clear();
        let command = strip_assignments(text, &mut self.variables);
        if !self.variables.is_empty() {
            for name in self.variables.split(", ") {
                self.find.push_str(name);
                self.find.push_str("=… ");
            }
            if command.is_empty() && !text.ends_with(char::is_whitespace) { self.find.pop(); }
        }
        self.find.push_str(command);
        self.folded.clear();
        let trimmed = command.trim();
        for c in trimmed.chars() {
            self.folded.extend(c.to_lowercase());
        }
        self.name = None;
        self.open = !self.find.trim().is_empty();
        self.selected = None;
        self.hovered = None;
        self.shown.clear();
        self.pasted = if let Some(spec) = source_path(command).filter(|_| self.variables.is_empty()).map(source_spec) {
            let path = module_of(&spec);
            if path.matches('/').count() == 1 && !spec.contains('@') {
                // A repository link can name several known packages. Explicit revisions stay literal.
                self.shown.extend(self.items.iter().enumerate().filter_map(|(i, entry)| {
                    let module = module_of(entry.item.spec.as_deref()?);
                    let repo = repository(module);
                    repo.eq_ignore_ascii_case(path).then_some(Found::Catalog(i))
                }).take(MAX_ROWS));
            }
            let name = spec_name(&spec);
            let item = CatalogItem { name: name.into(), spec: Some(spec.clone()), ..Default::default() };
            Some(Entry::new(item, &spec))
        } else {
            let server = if self.variables.is_empty() { pasted_server(command) } else { pasted_command(command.trim(), true) };
            server.map(|server| {
                let note = if server.url.is_some() { "Pasted address" } else { "Pasted command" };
                Entry { text: "".into(), note: format!("MCP server · {note}").into(), item: CatalogItem {
                    name: server.name.clone(), server: Some(server), ..Default::default()
                } }
            })
        };
        self.live_seq = self.live_seq.wrapping_add(1);
        self.live.clear();
        self.live_loading = false;
        self.live_failed = false;
        self.at = (self.variables.is_empty()
            && self.pasted.is_none()
            && trimmed.chars().count() >= LIVE_MIN_CHARS)
            .then(|| Instant::now() + SETTLE);
        if self.pasted.is_some() {
            if self.shown.is_empty() { self.shown.push(Found::Source); }
        } else if !self.folded.is_empty() {
            self.shown.extend((0..self.items.len()).filter(|&i| matches_folded(&self.items[i].text, &self.folded)).map(Found::Catalog));
            self.rank(0);
        }
    }

    fn set_pasted_name(&mut self, name: &str) {
        let buf = self.name.get_or_insert_with(String::new);
        buf.clear();
        buf.push_str(name);
        if let Some(entry) = &mut self.pasted {
            entry.item.name = buf.trim().into();
            if let Some(server) = &mut entry.item.server { server.name.clone_from(&entry.item.name); }
        }
    }

    #[cfg(test)]
    pub fn rename_for_test(&mut self, name: &str) {
        self.set_pasted_name(name);
    }

    #[cfg(test)]
    pub fn make_live_due(&mut self) {
        if self.at.is_some() {
            self.at = Some(Instant::now());
        }
    }

    pub fn clear(&mut self) {
        self.set("");
    }

    /// The next catalog request to send.
    pub fn take(&mut self) -> Option<Action> {
        self.asks.pop_front()
    }

    fn ask(&mut self, action: Action) {
        self.waiting += 1;
        self.asks.push_back(action);
    }

    pub fn merge(&mut self, reply: Result<Catalog, Error>) {
        self.waiting = self.waiting.saturating_sub(1);
        let Ok(catalog) = reply else {
            self.partial = true;
            return;
        };
        self.partial |= catalog.partial;
        let from = self.shown.len();
        for item in catalog.items {
            let Some((key, source)) = install_key(&item) else {
                continue;
            };
            let duplicate = self.live.iter().any(|row| row.key == key);
            if self.known.insert(key) {
                let i = self.items.len();
                self.items.push(Entry::new(item, &source));
                // The live row owns its slot until the query changes.
                if duplicate { continue; }
                if self.pasted.is_none() && matches_folded(&self.items[i].text, &self.folded) { self.shown.push(Found::Catalog(i)); }
            }
        }
        self.rank(from);
    }

    pub fn merge_live(&mut self, id: u64, reply: Result<Catalog, Error>) {
        if id != self.live_seq {
            return;
        }
        self.live_loading = false;
        let Ok(catalog) = reply else {
            self.live_failed = true;
            return;
        };
        self.live_failed = catalog.partial;
        for item in catalog.items {
            if self.shown.len() >= MAX_ROWS { break; }
            let Some((key, source)) = install_key(&item) else {
                continue;
            };
            if self.known.contains(&key) || self.live.iter().any(|row| row.key == key) {
                continue;
            }
            let entry = Entry::new(item, &source);
            // Older gateways ignore `live=1` and return unfiltered marketplace plugins too.
            if entry.item.server.is_none() && !matches_folded(&entry.text, &self.folded) {
                continue;
            }
            self.shown.push(Found::Live(self.live.len()));
            self.live.push(LiveEntry { key, entry });
        }
    }

    fn rank(&mut self, start: usize) {
        let folded = self.folded.as_str();
        let items = &self.items;
        self.shown[start..].sort_unstable_by_key(|&found| {
            let Found::Catalog(i) = found else { unreachable!() };
            let name = items[i].text.split('\n').next().unwrap_or("");
            (!name.starts_with(folded), !name.contains(folded), i)
        });
    }

    fn entry(&self, found: Found) -> Option<&Entry> {
        match found {
            Found::Source => self.pasted.as_ref(),
            Found::Catalog(i) => self.items.get(i),
            Found::Live(i) => self.live.get(i).map(|row| &row.entry),
            Found::TurnOn(_) => None,
        }
    }

    pub fn pick(&self, found: Found) -> Option<Pick> {
        let item = &self.entry(found)?.item;
        item.server.clone().map(Pick::Server).or_else(|| item.spec.clone().map(Pick::Spec))
    }

    /// Keep the field in the ledger. Only the results scroll inside the popup.
    /// Returns what was pressed, and whether the frame must be drawn again.
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        write: bool,
        install: &str,
        status: impl Fn(&CatalogItem) -> Availability,
    ) -> (Option<Found>, bool) {
        let queued = self.asks.len();
        let mut anchor = Rect::default();
        let mut field_hovered = false;
        let mut step = 0;
        let mut enter = false;
        ui.row(
            Node::row().w(Size::Grow).padding(Edges::ZERO.t(S[2])),
            |ui| {
                // The native editor paints an edit before returning it. Mask assignments even on the paste frame.
                let secure = ui.routed_input(self.field).is_ok_and(|input| input.events().any(|e| {
                    matches!(e.kind, Event::PASTE | Event::TEXT_INPUT | Event::TEXT_EDITING)
                        && (pxui::event_text(e).contains('=') || !self.variables.is_empty())
                }));
                let search = kit::field(
                    ui,
                    "catalog-search",
                    &self.find,
                    &kit::Field {
                        name: "Add a package or MCP server",
                        placeholder: "Add a package or MCP server",
                        literal: true,
                        secure,
                        h: Some(44.0),
                        grab: self.grab,
                        ..Default::default()
                    },
                );
                self.field = Some(search.handle.box_key);
                self.focused |= self.grab;
                self.grab = false;
                if let Some(text) = search.changed {
                    self.set(&text);
                    if secure { ui.request_frame(); }
                }
                anchor = ui.rect(&search.handle);
                field_hovered = ui.hovered(&search.handle, true);
                if let Ok(input) = ui.routed_input(None) {
                    let [x, y] = input.input().pointer;
                    field_hovered |= anchor.contains((x as f32, y as f32));
                    for event in input.events() {
                        if event.kind == Event::FOCUS_LOST { self.open = false; }
                        if event.kind == Event::POINTER_PRESSED {
                            self.open = field_hovered && !self.find.trim().is_empty();
                            self.grab = self.open && !search.focused;
                        }
                    }
                }
                if search.focused && !self.find.trim().is_empty() {
                    if !self.focused || ui.captured() && field_hovered { self.open = true; }
                    if ui.key_pressed(KeyCode::ArrowDown, Mods::NONE) { step = 1; }
                    if ui.key_pressed(KeyCode::ArrowUp, Mods::NONE) { step = -1; }
                    if step != 0 && !self.open { self.open = true; step = 0; }
                    enter = ui.key_pressed(KeyCode::Enter, Mods::NONE);
                    if ui.key_pressed(KeyCode::Escape, Mods::NONE) {
                        if self.open { self.open = false; } else { self.clear(); }
                        ui.request_frame();
                    }
                }
                self.focused = search.focused;
                // Read ahead of the first letter, so typing only filters.
                if !self.asked && (search.focused || !self.find.is_empty()) {
                    self.asked = true;
                    self.ask(Action::Own);
                    self.ask(Action::Catalog);
                    self.ask(Action::Mesh);
                }
            },
        );
        if let Some(at) = self.at.filter(|_| self.open) {
            let wait = at.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                ui.repaint_after(wait.as_secs_f64());
            } else {
                self.at = None;
                self.live_loading = true;
                self.asks.push_back(Action::Search {
                    id: self.live_seq,
                    query: self.find.trim().into(),
                });
            }
        }
        let mut pressed = None;
        if self.open {
            let window = ui.content_rect();
            let below = anchor.y + anchor.h + S[1];
            let height = (window.y + window.h - below - S[1]).clamp(0.0, if kit::phone() { 324.0 } else { 372.0 });
            // An ordinary popup moves keyboard focus away from the editor on its second frame.
            let overlay = Overlay::DEFAULT.attached().name("Packages and MCP servers")
                .at(Point::new(anchor.x + S[0], below + S[0])).w_px((anchor.w - S[1]).max(0.0)).max_h_px(height).stroke(kit::ink(kit::TEXT));
            let mut reveal = None;
            let popup = kit::popup(ui, "catalog-results", &overlay, false, |ui| {
                if !self.variables.is_empty() {
                    ui.column(Node::column().w(Size::Grow).padding(Edges::xy(S[4], S[3])), |ui| {
                        ui.label(&text!("Values for {} weren’t saved. Set them in Vault and link the secret with the server’s credential in agentpack.toml.", self.variables), META.grow().wrap());
                    });
                }
                if let Some(entry) = self.pasted.as_ref().filter(|_| write) {
                    if !self.server_field(ui, status(&entry.item), &mut enter) { return; }
                }
                let rows = &self.shown[..self.shown.len().min(MAX_ROWS)];
                let mut hovered = None;
                if !rows.is_empty() {
                    let first = || rows.iter().position(|&f| self.entry(f).is_some_and(|e| status(&e.item).action(f).is_some())).unwrap_or(0);
                    let selected = self.selected.unwrap_or_else(first);
                    self.selected = Some((selected as i32 + step).rem_euclid(rows.len() as i32) as usize);
                }
                for (i, &found) in rows.iter().enumerate() {
                    let Some(entry) = self.entry(found) else { continue; };
                    let state = status(&entry.item);
                    let action = state.action(found).filter(|_| write);
                    let word = match state {
                        Availability::Install => if write { "Install" } else { "" },
                        Availability::Installed => "Installed",
                        Availability::Global => "Global",
                        Availability::TurnOn(_) => if write { "Turn on" } else { "" },
                        Availability::Taken => "Name taken",
                    };
                    let marked = self.selected == Some(i);
                    let row = result_row(ui, i, entry, word, install, marked, action.is_some());
                    if marked && step != 0 { reveal = Some(row.handle); }
                    if ui.signal(&row.handle).hovered { hovered = Some(i); }
                    if row.clicked || marked && enter { pressed = action; }
                }
                if hovered != self.hovered {
                    self.hovered = hovered;
                    if hovered.is_some() && step == 0 { self.selected = hovered; ui.request_frame(); }
                }
                if self.pasted.is_none() { self.footer(ui, rows.is_empty()); }
            });
            if let Some(row) = reveal { ui.reveal_descendant(&popup.handle, &row); }
            if ui.captured() && !field_hovered && !ui.hovered(&popup.handle, true) {
                self.open = false;
                ui.request_frame();
            }
        }
        (pressed, pressed.is_some() || self.asks.len() > queued)
    }

    /// Keep a conflicting or invalid name editable without offering an install.
    fn server_field(&mut self, ui: &mut Ui, status: Availability, enter: &mut bool) -> bool {
        let Some(server) = self.pasted.as_ref().and_then(|entry| entry.item.server.as_ref()) else { return true; };
        if !matches!(status, Availability::Install | Availability::Taken) { return true; }
        let error = if !valid_name(&server.name) { Some(BAD_NAME) }
            else if status == Availability::Taken { Some("A server with this name exists. Choose another name.") }
            else { None };
        let name = self.name.as_deref().unwrap_or(&server.name);
        let mut renamed = None;
        ui.column(Node::column().w(Size::Grow).pad_x(S[4]).pad_y(S[3]).gap(S[1]), |ui| {
            let field = kit::labelled_field(ui, "pasted-name", name, &kit::Field {
                name: "Server name", literal: true, ..Default::default()
            }, error);
            if field.focused {
                *enter = ui.key_pressed(KeyCode::Enter, Mods::NONE);
                if ui.key_pressed(KeyCode::Escape, Mods::NONE) {
                    self.open = false;
                    self.grab = true;
                    ui.request_frame();
                }
            }
            if let Some(text) = field.changed {
                renamed = Some(text);
                ui.request_frame();
            }
        });
        if let Some(text) = renamed {
            self.set_pasted_name(&text);
            *enter = false;
            return valid_name(text.trim());
        }
        error.is_none()
    }

    fn footer(&mut self, ui: &mut Ui, empty: bool) {
        let searching = self.live_loading || self.at.is_some();
        if !self.partial && !self.live_failed && !searching && !empty { return; }
        ui.row(Node::row().w(Size::Grow).min_h(*kit::ROW).pad_x(S[4]).gap(S[2]).align(Align::Center), |ui| {
            if self.partial || self.live_failed {
                ui.label("Some catalog sources are unavailable", META.grow().wrap());
                if kit::quiet(ui, "retry-search", "Retry").clicked {
                    if self.partial { self.partial = false; self.asked = false; }
                    if self.live_failed {
                        self.live_failed = false;
                        self.live_seq = self.live_seq.wrapping_add(1);
                        self.at = Some(Instant::now());
                    }
                    ui.request_frame();
                }
            } else if searching { ui.label("Searching registry", *META); }
            else if self.waiting > 0 { ui.label("Searching", *META); }
            else { ui.label("Nothing matches. Paste a GitHub link, a server address or a command.", META.grow().wrap()); }
        });
    }
}

fn result_row(ui: &mut Ui, i: usize, entry: &Entry, word: &str, install: &str, marked: bool, enabled: bool) -> pxui::Response {
    let name = &*entry.item.name;
    let inverse = marked && enabled;
    let ink = if inverse { kit::BG } else { kit::TEXT };
    let quiet = if inverse { kit::BG } else { kit::TEXT2 };
    let look = if marked { Look::NONE.fill(kit::ink(if inverse { kit::TEXT } else { kit::PRESS })) } else { Look::NONE };
    let looks = States::of(look).disabled(look);
    let options = Pressable::DEFAULT.look(&looks).disabled(!enabled).tab_stop(false).selected(marked);
    let node = Node::row().w(Size::Grow).h_px(if kit::phone() { 64.0 } else { 48.0 })
        .pad_x(S[4]).gap(S[4]).align(Align::Center);
    kit::press(ui, key_of(i as i64, name), &text!("{word} {name}{install}"), node, &options, |ui, _| {
        ui.column(Node::column().w(Size::Grow), |ui| {
            ui.label(name, BODY.color(ink).grow().ellipsis());
            ui.label(&entry.note, META.color(quiet).grow().ellipsis());
        });
        ui.label(word, if enabled { kit::SMALL.weight(700).color(ink) } else { kit::SMALL.color(quiet) });
    })
}

pub(crate) const BAD_NAME: &str = "Use letters, numbers, hyphens or underscores.";

/// The names every agent takes for a server.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// What a package is called before it is read: its folder, or its repository.
pub(crate) fn spec_name(spec: &str) -> &str {
    let module = module_of(spec);
    module.rsplit('/').next().unwrap_or(module)
}

/// A stored login a server can use.
pub(crate) trait Stored {
    fn id(&self) -> &str;
    fn label(&self) -> &str;
    fn url(&self) -> Option<&str>;
}

impl Stored for system_panes::Connection {
    fn id(&self) -> &str {
        &self.id
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn url(&self) -> Option<&str> {
        self.server.as_deref()
    }
}

impl Stored for crate::settings::Connection {
    fn id(&self) -> &str {
        &self.id
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn url(&self) -> Option<&str> {
        self.address.as_deref()
    }
}

/// The login of a remote server's row: the word that changes it, its menu, and a browser sign-in under way.
#[derive(Default)]
pub(crate) struct Logins {
    /// The row whose list of logins is open, and the word it hangs from.
    menu: Option<(usize, Rect)>,
    pending: Option<(Server, McpLogin, Instant)>,
    /// Why the last sign-in did not work.
    failed: Option<Box<str>>,
}

const INCOMPLETE: &str = "Sign-in didn’t complete. Try again.";

pub(crate) enum LoginPress {
    SignIn(usize),
    /// The row, and the place of the chosen login in the list given.
    Use(usize, usize),
}

impl Logins {
    pub fn begin(&mut self, server: Server, login: McpLogin) {
        self.failed = None;
        self.pending = Some((server, login, Instant::now() + Duration::from_secs(1)));
    }

    pub fn finish(&mut self, status: McpLoginState) {
        if status != McpLoginState::Pending {
            self.pending = None;
        }
        self.failed = (status == McpLoginState::Failed).then(|| INCOMPLETE.into());
    }

    /// The request that checks a sign-in failed.
    pub fn fail(&mut self) {
        if self.pending.take().is_some() {
            self.failed = Some(INCOMPLETE.into());
        }
    }

    /// The sign-in could not start.
    pub fn refuse(&mut self, name: &str, refused: &Refused) {
        self.pending = None;
        self.failed = Some(format!("Couldn't sign in to {name}. {} {}", reason(refused), refused.error.trace.as_deref().unwrap_or("")).trim_end().into());
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// The sign-in to check, once a second.
    pub fn poll(&mut self) -> Option<(&Server, &str)> {
        let (server, login, next) = self.pending.as_mut()?;
        let now = Instant::now();
        if *next > now {
            return None;
        }
        *next = now + Duration::from_secs(1);
        Some((server, &login.login))
    }

    #[cfg(test)]
    pub fn make_due(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.2 = Instant::now();
        }
    }

    /// The row's control: the login it uses, or Sign in. `chosen` is the login set on it; the first one for its URL is used otherwise.
    /// Returns a sign-in request and whether the menu opened.
    pub fn word<L: Stored>(
        &self,
        ui: &mut Ui,
        at: usize,
        name: &str,
        url: &str,
        chosen: Option<&str>,
        stored: &[L],
        open: &mut Option<(usize, Rect)>,
    ) -> Option<LoginPress> {
        let mut same = stored.iter().filter(|login| login.url() == Some(url));
        let current = same
            .clone()
            .find(|login| chosen == Some(login.id()))
            .or_else(|| same.next());
        let Some(current) = current else {
            let sign = kit::button_small(ui, "connect-mcp", "Sign in…", Level::Edge, false);
            ui.a11y_name(&sign.handle, &text!("Sign in to {name}"));
            return sign.clicked.then_some(LoginPress::SignIn(at));
        };
        let word =
            crate::settings::ledger::popup_ghost(ui, "mcp-login", current.label(), kit::TEXT2);
        ui.a11y_name(&word.handle, &text!("{name} login: {}", current.label()));
        kit::expandable(
            ui,
            &word.handle,
            self.menu.is_some_and(|(row, _)| row == at),
        );
        if word.clicked {
            *open = Some((at, ui.rect(&word.handle)));
        }
        None
    }

    /// Opens the list asked for by [`Self::word`].
    pub fn open(&mut self, at: (usize, Rect)) {
        self.menu = Some(at);
    }

    /// The open list of logins. `account` gives the server address and active login ID. Returns what was chosen, and whether it closed.
    pub fn menu<'a, L: Stored>(
        &mut self,
        ui: &mut Ui,
        account: impl Fn(usize) -> Option<(&'a str, Option<&'a str>)>,
        stored: &[L],
    ) -> (Option<LoginPress>, bool) {
        let Some((at, anchor)) = self.menu else {
            return (None, false);
        };
        let Some((url, active)) = account(at) else {
            self.menu = None;
            return (None, true);
        };
        let choices: Vec<_> = stored
            .iter()
            .enumerate()
            .filter(|(_, login)| login.url() == Some(url))
            .collect();
        let items: Vec<_> = choices
            .iter()
            .map(|(_, login)| MenuItem::new(login.label()).checked(active == Some(login.id())))
            .chain([MenuItem::new(""), MenuItem::new("Add account…")])
            .collect();
        let menu = kit::menu_under(ui, "mcp-logins", anchor, true, "Logins", &items);
        let chosen = menu.chosen.map(|row| {
            choices
                .get(row)
                .map_or(LoginPress::SignIn(at), |(login, _)| {
                    LoginPress::Use(at, *login)
                })
        });
        let closed = menu.chosen.is_some() || menu.dismissed;
        if closed {
            self.menu = None;
        }
        (chosen, closed)
    }

    /// The sign-in under way, or how the last one failed. Returns whether it was cancelled.
    pub fn status(&mut self, ui: &mut Ui) -> bool {
        let mut cancel = false;
        if let Some((server, _, next)) = &self.pending {
            let delay = next.saturating_duration_since(Instant::now());
            if !delay.is_zero() {
                ui.repaint_after(delay.as_secs_f64());
            }
            ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
                ui.label_fmt(
                    format_args!("Sign in to {} in the provider tab", server.name),
                    BODY.color(kit::TEXT2),
                );
                if kit::button_small(
                    ui,
                    "cancel-project-login",
                    "Cancel sign-in",
                    Level::Edge,
                    false,
                )
                .clicked
                {
                    cancel = true;
                }
            });
        }
        if cancel {
            self.pending = None;
        }
        if let Some(why) = &self.failed {
            ui.label(why, META.color(kit::DANGER).grow().wrap());
        }
        cancel
    }
}

/// Why the gateway refused, in its own words when it gave them.
pub(crate) fn reason(refused: &Refused) -> &str {
    match &refused.error.kind {
        _ if !refused.message.is_empty() => &refused.message,
        ErrorKind::NeedsUpdate => "Needs update.",
        ErrorKind::Unreachable => "The gateway can't be reached.",
        _ => "The request failed.",
    }
}

/// A change to global packages the gateway refused, with Retry. Returns whether it was pressed.
pub(crate) fn refused(ui: &mut Ui, state: &mut GlobalsState) -> bool {
    let Some((change, refused)) = &state.refused else {
        return false;
    };
    let why = reason(refused);
    let name = state.shown().map_or("", |shown| change.name(shown));
    let text = app_core::text::Text::joined(
        " ",
        [
            &*text!("Couldn't change {name}."),
            why,
            refused.error.trace.as_deref().unwrap_or(""),
        ],
    );
    let mut retry = false;
    ui.row(
        Node::row()
            .w(Size::Grow)
            .gap(S[3])
            .align(Align::Center)
            .wrap(),
        |ui| {
            ui.label(&text, META.color(kit::DANGER).grow().wrap());
            retry = kit::word(ui, "retry-global", "Retry").clicked;
        },
    );
    if retry {
        if let Some((change, _)) = state.refused.take() {
            state.change(change);
        }
    }
    retry
}

fn host(url: &str) -> Option<&str> {
    url.split_once("://")?
        .1
        .split(['/', '?', '#'])
        .next()
        .filter(|host| !host.is_empty())
}

/// A pasted web address that is not a GitHub source is a server, named for its host; a pasted command, for what it runs.
pub(crate) fn pasted_server(input: &str) -> Option<ServerSpec> {
    let url = input.trim();
    if let Some(spec) = pasted_command(url, false) {
        return Some(spec);
    }
    let site = host(url).filter(|_| url.starts_with("https://") || url.starts_with("http://"))?;
    let site = site
        .split([':', '@'])
        .next()?
        .trim_start_matches("www.")
        .trim_start_matches("mcp.")
        .trim_start_matches("api.");
    let name = server_name(site.split('.').next()?);
    (!name.is_empty()).then(|| ServerSpec::remote(name, url.into()))
}

pub(crate) fn source_path(input: &str) -> Option<&str> {
    let mut input = input.trim();
    if input.contains("://") {
        input = input.split(['?', '#']).next()?;
    }
    let input = input.trim_end_matches('/');
    let path = if let Some((scheme, rest)) = input.split_once("://") {
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com")
        {
            return None;
        }
        path
    } else {
        input.strip_prefix("github.com/").or_else(|| input.strip_prefix("git@github.com:")).unwrap_or(input)
    };
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (module, revision) = path
        .split_once('@')
        .map_or((path, None), |(module, revision)| (module, Some(revision)));
    let (owner, repository) = module.split_once('/')?;
    let word = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let part = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| word(byte) || matches!(byte, b'.' | b'/'))
    };
    (!owner.is_empty()
        && owner.bytes().all(word)
        && !repository.starts_with('/')
        && part(repository)
        && revision.is_none_or(part))
    .then_some(path)
}

/// The package a GitHub path names. A browser's `tree/REF/folder` link is `folder@REF`, so its name and source read as any other.
fn source_spec(path: &str) -> Box<str> {
    let mut parts = path.splitn(5, '/');
    let (owner, repo, kind, reference) = (parts.next(), parts.next(), parts.next(), parts.next());
    let folder = parts.next().unwrap_or("");
    if let (Some(owner), Some(repo), Some(kind @ ("tree" | "blob")), Some(reference)) = (owner, repo, kind, reference) {
        let folder = if folder == "SKILL.md" { "" } else { folder.strip_suffix("/SKILL.md").unwrap_or(folder) };
        let folder = [".claude-plugin/plugin.json", ".codex-plugin/plugin.json", ".cursor-plugin/plugin.json"]
            .iter().find_map(|file| folder.strip_suffix(file)).map_or(folder, |base| base.trim_end_matches('/'));
        // The gateway finds the package around any other file.
        if kind == "blob" && folder.ends_with(".json") {
            return text!("https://github.com/{path}").into();
        }
        let slash = if folder.is_empty() { "" } else { "/" };
        return text!("github.com/{owner}/{repo}{slash}{folder}@{reference}").into();
    }
    text!("github.com/{path}").into()
}

/// Keep variable names only. An unfinished quoted assignment must never become a registry query.
fn strip_assignments<'a>(input: &'a str, names: &mut String) -> &'a str {
    let mut rest = input.trim_start();
    if let Some(after) = rest.strip_prefix("env").filter(|s| s.starts_with(char::is_whitespace)) {
        rest = after.trim_start();
    }
    while let Some((name, value)) = rest.split_once('=') {
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') { break; }
        if !names.is_empty() { names.push_str(", "); }
        names.push_str(name);
        rest = next_word(value, None).unwrap_or_default();
    }
    if names.is_empty() { input } else { rest }
}

/// A pasted launcher line is a server, named for the package it runs.
fn pasted_command(input: &str, assigned: bool) -> Option<ServerSpec> {
    let mut words = words(input)?.into_iter();
    let command = words.next()?;
    if !assigned && !matches!(
        &*command,
        "npx"
            | "bunx"
            | "uv"
            | "uvx"
            | "docker"
            | "node"
            | "python"
            | "python3"
            | "deno"
            | "pipx"
            | "pnpm"
            | "yarn"
            | "bun"
    ) && !command.starts_with('/') && !command.starts_with("./") && !command.starts_with("~/") {
        return None;
    }
    let args: Vec<Box<str>> = words.collect();
    let package = args
        .iter()
        .find(|arg| !arg.starts_with('-') && !matches!(&***arg, "run" | "dlx" | "x" | "exec"))
        .or_else(|| assigned.then_some(&command))?;
    let last = package.trim_end_matches('/').rsplit('/').next()?;
    let name = server_name(last.split(['@', ':']).next()?.trim_end_matches(".js").trim_end_matches(".py"));
    (!name.is_empty()).then(|| ServerSpec {
        name,
        command: Some(command),
        args: Some(args),
        ..Default::default()
    })
}

/// Split one shell word. Skip over assignment values without copying them.
fn next_word<'a>(input: &'a str, mut out: Option<&mut String>) -> Option<&'a str> {
    let mut quote = None;
    let mut chars = input.char_indices();
    while let Some((i, c)) = chars.next() {
        let c = match quote {
            Some(open) if c == open => { quote = None; continue; }
            _ if out.is_none() && c == '\\' && quote != Some('\'') => chars.next()?.1,
            None if c == '"' || c == '\'' => { quote = Some(c); continue; }
            None if c.is_whitespace() => return Some(input[i..].trim_start()),
            _ => c,
        };
        if let Some(word) = &mut out { word.push(c); }
    }
    quote.is_none().then_some("")
}

fn words(mut input: &str) -> Option<Vec<Box<str>>> {
    let mut words = Vec::new();
    while !input.is_empty() {
        let mut word = String::new();
        input = next_word(input, Some(&mut word))?;
        words.push(word.into_boxed_str());
    }
    Some(words)
}

#[test]
fn a_pasted_command_is_a_server_and_keeps_its_arguments() {
    let spec =
        pasted_server("npx -y @modelcontextprotocol/server-filesystem@1.2 '/tmp/a b'").unwrap();
    assert_eq!(
        (&*spec.name, spec.command.as_deref(), spec.url.is_none()),
        ("server-filesystem", Some("npx"), true)
    );
    assert_eq!(
        spec.args
            .unwrap()
            .iter()
            .map(|arg| &**arg)
            .collect::<Vec<_>>(),
        [
            "-y",
            "@modelcontextprotocol/server-filesystem@1.2",
            "/tmp/a b"
        ]
    );
    assert_eq!(
        &*pasted_server("docker run -i --rm mcp/fetch:latest")
            .unwrap()
            .name,
        "fetch"
    );
    for input in ["npx", "npx 'open", "linear issues", "owner/repo"] {
        assert!(pasted_server(input).is_none(), "{input}");
    }
}

#[test]
fn a_link_to_a_folder_names_the_package_in_it() {
    for (input, spec) in [
        ("https://github.com/owner/repo/tree/dev/skills/lean-stack?tab=readme", "github.com/owner/repo/skills/lean-stack@dev"),
        ("https://github.com/owner/repo/blob/main/skills/lean/SKILL.md", "github.com/owner/repo/skills/lean@main"),
        ("https://github.com/owner/repo/tree/dev", "github.com/owner/repo@dev"),
        ("owner/repo/skills/lean@v1", "github.com/owner/repo/skills/lean@v1"),
        ("git@github.com:owner/repo.git", "github.com/owner/repo"),
        ("https://github.com/owner/repo/blob/main/tools/.claude-plugin/plugin.json", "github.com/owner/repo/tools@main"),
        ("https://github.com/owner/repo.git", "github.com/owner/repo"),
    ] {
        assert_eq!(&*source_spec(source_path(input).unwrap()), spec, "{input}");
    }
}

#[test]
fn typing_filters_what_is_held_and_later_answers_go_below() {
    let item = |name: &str, about: &str| CatalogItem {
        name: name.into(),
        description: Some(about.into()),
        spec: Some(name.into()),
        ..Default::default()
    };
    let names = |search: &Search| search.shown.iter().map(|&i| search.entry(i).unwrap().item.name.to_string()).collect::<Vec<_>>();
    let mut search = Search::default();
    search.merge(Ok(Catalog { items: vec![item("other", "Deploy things"), item("deploy", "")], partial: false }));
    assert!(names(&search).is_empty());
    search.seed("Deploy", false);
    assert_eq!(names(&search), ["deploy", "other"]);
    search.merge(Ok(Catalog { items: vec![item("deploy", ""), item("deploy-more", ""), item("else", "")], partial: false }));
    assert_eq!(names(&search), ["deploy", "other", "deploy-more"]);
    search.merge(Err(ErrorKind::Unreachable.into()));
    assert!(search.partial && search.shown.len() == 3);
    search.merge(Ok(Catalog { items: vec![CatalogItem {
        name: "lean".into(), spec: Some("github.com/owner/mote/skills/lean".into()), ..Default::default()
    }], partial: false }));
    search.seed("git@github.com:owner/mote.git", false);
    assert_eq!(names(&search), ["lean"]);
    assert!(search.at.is_none());
}

#[test]
fn short_queries_filter_in_memory_without_live_requests_and_long_queries_append_deduped_live_results() {
    use pxui::{doc, testing, Role};
    let server_item = |name: &str, url: &str, about: &str| CatalogItem {
        name: name.into(),
        description: Some(about.into()),
        server: Some(ServerSpec {
            name: name.into(),
            url: Some(url.into()),
            transport: Some("http".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut search = Search::default();
    search.asked = true;
    search.merge(Ok(Catalog {
        items: vec![
            server_item("linear", "https://linear.invalid/mcp", "Issues"),
            server_item("notes", "https://notes.invalid/mcp", "Notes"),
        ],
        partial: false,
    }));

    // 1 and 2 letters filter locally and never schedule a live registry request.
    search.seed("li", false);
    assert!(search.at.is_none());
    let ui = doc::frames(1, &mut |ui| {
        search.draw(ui, true, "", |_| Availability::Install);
    });
    assert!(testing::find(&ui, Role::Button, "Install linear").is_some());
    assert!(testing::find(&ui, Role::Label, "Searching registry").is_none());
    assert!(search.take().is_none());

    // 3+ letters show local matches immediately with a loading line below, then ask the live registry.
    search.seed("lin", false);
    assert!(search.at.is_some());
    let ui = doc::frames(1, &mut |ui| {
        search.draw(ui, true, "", |_| Availability::Install);
    });
    assert!(testing::find(&ui, Role::Button, "Install linear").is_some());
    assert!(testing::find(&ui, Role::Label, "Searching registry").is_some());

    search.make_live_due();
    let _ = doc::frames(1, &mut |ui| {
        search.draw(ui, true, "", |_| Availability::Install);
    });
    let Some(Action::Search { id: first_id, query }) = search.take() else {
        panic!("expected live search action for 3-letter query");
    };
    assert_eq!(&*query, "lin");
    assert!(search.live_loading);

    // Changing the query drops a late answer for the previous query.
    search.seed("line", false);
    search.make_live_due();
    let _ = doc::frames(1, &mut |ui| {
        search.draw(ui, true, "", |_| Availability::Install);
    });
    let Some(Action::Search { id: second_id, query }) = search.take() else {
        panic!("expected live search action for updated query");
    };
    assert_eq!(&*query, "line");
    assert_ne!(first_id, second_id);

    // Late answer for `first_id` is ignored completely (even on error or with items).
    search.merge_live(first_id, Err(ErrorKind::Unreachable.into()));
    assert!(search.live_loading && !search.live_failed && search.live.is_empty());
    search.merge_live(
        first_id,
        Ok(Catalog {
            items: vec![server_item("stale", "https://stale.invalid/mcp", "Old")],
            partial: false,
        }),
    );
    assert!(search.live_loading && search.live.is_empty());

    // Current answer removes duplicates by canonical install key while keeping distinct items with the same name.
    search.merge_live(
        second_id,
        Ok(Catalog {
            items: vec![
                server_item("linear", "https://linear.invalid/mcp", "Duplicate"),
                server_item("linear", "https://linear-alt.invalid/mcp", "Alternate"),
                server_item("linear-extra", "https://extra.invalid/mcp", "Extra"),
                server_item("linear-extra", "https://extra.invalid/mcp", "Dup in live"),
                // Unfiltered marketplace plugin from an older gateway that does not match "line" is skipped.
                CatalogItem {
                    name: "unrelated".into(),
                    spec: Some("github.com/owner/unrelated".into()),
                    ..Default::default()
                },
            ],
            partial: false,
        }),
    );
    assert!(!search.live_loading);
    assert_eq!(search.live.len(), 2);
    let ui = doc::frames(2, &mut |ui| {
        search.draw(ui, true, "", |_| Availability::Install);
    });
    assert!(testing::find(&ui, Role::Label, "Searching registry").is_none());
    let local_btn = testing::find(&ui, Role::Button, "Install linear").unwrap();
    let live_btn = testing::find(&ui, Role::Button, "Install linear-extra").unwrap();
    assert!(live_btn.y > local_btn.y, "live results appear below local matches");
    assert!(testing::find(&ui, Role::Button, "Install unrelated").is_none());

    // Picking a live result returns its ServerSpec.
    assert!(matches!(
        search.pick(Found::Live(1)),
        Some(Pick::Server(spec)) if &*spec.name == "linear-extra"
    ));

    // If the base catalog later receives the same canonical key, the live row keeps its slot.
    search.merge(Ok(Catalog {
        items: vec![server_item("linear-extra", "https://extra.invalid/mcp", "Now local")],
        partial: false,
    }));
    assert_eq!(search.live.len(), 2);
}

#[test]
fn catalog_popup_keeps_typing_in_the_field() {
    use pxui::{doc, testing, Event, ui::Overlay};
    let mut value = String::new();
    let mut grab = true;
    let mut draw = |ui: &mut Ui| {
        let field = kit::field(ui, "find", &value, &kit::Field { grab, ..Default::default() });
        grab = false;
        if let Some(text) = field.changed { value = text; }
        if !value.is_empty() {
            assert!(field.focused);
            let popup = kit::popup(ui, "results", &Overlay::DEFAULT.at(pxui::Point::new(0.0, 40.0)).w_px(300.0).attached(), false, |ui| {
                kit::word(ui, "install", "Install");
            });
            assert!(popup.open);
        }
    };
    let mut ui = doc::frames(2, &mut draw);
    for letter in ["a", "q", "u"] {
        testing::frame(&mut ui, &[Event { kind: Event::TEXT_INPUT, text: pxui::Str::from(letter), ..Default::default() }], &mut draw);
    }
    assert_eq!(value, "aqu");
}

#[test]
fn catalog_paste_discards_environment_values_before_display_and_install() {
    use pxui::{doc, testing, Event};
    let run = |input: &'static str| {
        let mut search = Search::default();
        search.seed("", true);
        let mut draw = |ui: &mut Ui| { search.draw(ui, true, "", |_| Availability::Install); };
        let mut ui = doc::frames(2, &mut draw);
        let paste = Event { kind: Event::PASTE, text: pxui::Str::from(input), ..Default::default() };
        let mut frames = Vec::new();
        for events in [&[paste][..], &[]] {
            testing::frame(&mut ui, events, &mut draw);
            assert!(ui.a11y_nodes().iter().all(|node| !ui.a11y_name_of(node).contains("hidden") && !ui.a11y_value_of(node).unwrap_or_default().contains("hidden")));
            let mut pixels = vec![0; 320 * 240 * 4];
            ui.draw_pixels(&mut pixels, 320 * 4, (320, 240), 1.0).unwrap();
            frames.push(pixels);
        }
        (ui, search, frames)
    };
    let (ui, search, frames) = run("env KEY=hidden TOKEN='hidden value' uv run server.py");
    assert!(frames == run("env KEY=abcdef TOKEN='abcdef ghijk' uv run server.py").2);
    assert!(testing::find(&ui, pxui::Role::Label, "Values for KEY, TOKEN weren’t saved. Set them in Vault and link the secret with the server’s credential in agentpack.toml.").is_some());
    assert_eq!(search.find, "KEY=… TOKEN=… uv run server.py");
    assert_eq!(search.variables, "KEY, TOKEN");
    let mut custom = Search::default();
    custom.seed("env API_KEY=hidden ./tools/start", false);
    assert!(matches!(custom.pick(Found::Source), Some(Pick::Server(s)) if s.name.as_ref() == "start" && s.command.as_deref() == Some("./tools/start")));
    custom.seed("API_KEY='unfinished value", false);
    assert!(custom.at.is_none() && custom.pasted.is_none() && !custom.find.contains("unfinished"));
    assert!(search.at.is_none());
    assert!(matches!(search.pick(Found::Source), Some(Pick::Server(server)) if server == ServerSpec {
        name: "server".into(), command: Some("uv".into()), args: Some(vec!["run".into(), "server.py".into()]), ..Default::default()
    }));
}

#[test]
fn catalog_press_survives_late_local_results_and_live_duplicates() {
    use pxui::{doc, testing, Event, Role};
    let item = |name: &str| CatalogItem { name: name.into(), spec: Some(format!("owner/{name}").into()), ..Default::default() };
    let mut search = Search::default();
    search.seed("dev", true);
    search.merge_live(search.live_seq, Ok(Catalog { items: vec![item("dev-live")], partial: false }));
    let mut pressed = None;
    let mut draw = |ui: &mut Ui, search: &mut Search| {
        if let Some(found) = search.draw(ui, true, "", |_| Availability::Install).0 { pressed = search.pick(found); }
    };
    let mut ui = doc::frames(3, &mut |ui| draw(ui, &mut search));
    let at = testing::find(&ui, Role::Button, "Install dev-live").unwrap();
    let pointer = |kind| Event::pointer(kind, 0, (at.x + 12.0) as f64, (at.y + 22.0) as f64);
    testing::frame(&mut ui, &[pointer(Event::POINTER_PRESSED)], &mut |ui| draw(ui, &mut search));
    search.merge(Ok(Catalog { items: vec![item("dev-live"), item("dev-local")], partial: false }));
    testing::frame(&mut ui, &[], &mut |ui| draw(ui, &mut search));
    assert_eq!(testing::find(&ui, Role::Button, "Install dev-live"), Some(at));
    assert!(testing::find(&ui, Role::Button, "Install dev-local").unwrap().y > at.y);
    testing::frame(&mut ui, &[pointer(Event::POINTER_RELEASED)], &mut |ui| draw(ui, &mut search));
    assert!(matches!(pressed, Some(Pick::Spec(spec)) if &*spec == "owner/dev-live"));
}

#[test]
fn catalog_dismisses_when_pressing_elsewhere_and_reopens_on_click() {
    use pxui::{doc, testing, Role};
    let mut search = Search::default();
    search.seed("query", true);
    let mut draw = |ui: &mut Ui| {
        search.draw(ui, true, "", |_| Availability::Install);
        ui.node("gap", Node::DEFAULT.h_px(100.0));
        kit::word(ui, "outside", "Other");
    };
    let mut ui = doc::frames(3, &mut draw);
    let other = testing::find(&ui, Role::Button, "Other").unwrap();
    testing::click(&mut ui, other.x as f64 + 4.0, other.y as f64 + 5.0, &mut draw);
    assert!(testing::find(&ui, Role::Label, "Searching registry").is_none());
    testing::click(&mut ui, 40.0, 20.0, &mut draw);
    assert!(testing::find(&ui, Role::Label, "Searching registry").is_some());
}
