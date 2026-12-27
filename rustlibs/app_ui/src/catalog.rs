//! What Settings' Global packages and a project's Packages share: the search over the catalog or a pasted source and server, its
//! result rows, and the login of a remote server.
use crate::kit::{self, Level, BODY, META, S};
use crate::shell::project::line;
use app_core::client::{Error, ErrorKind};
use app_core::readers::{
    global_packages::{module_of, Action, GlobalsState, Refused},
    project::packages::{server_name, Catalog, CatalogItem, Server, ServerSpec},
    system_panes::{self, McpLogin, McpLoginState},
};
use pxui::geom::Edges;
use pxui::ui::{key_of, Align, Node, Size};
use pxui::{KeyCode, MenuItem, Mods, Rect, Ui};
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

impl Entry {
    fn new(item: CatalogItem, source: &str) -> Self {
        let about = item.description.as_deref().unwrap_or("");
        let text = format!("{}\n{source}\n{about}", item.name).to_lowercase();
        let kind = if item.server.is_some() { "MCP server" } else { "Package" };
        let note = if about.is_empty() {
            kind.into()
        } else {
            format!("{kind} · {about}").into()
        };
        Self { text: text.into(), note, item }
    }
}

struct LiveEntry {
    /// Canonical install key used to drop duplicates if the base catalog arrives later.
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
    source: Option<Box<str>>,
    pasted: Option<CatalogItem>,
    /// The pasted server's name, once edited.
    name: Option<String>,
    focus: bool,
    /// When the live registry is asked for the typed text (three or more letters only).
    at: Option<Instant>,
    /// What the base catalogs answered. It only grows, so indices hold.
    items: Vec<Entry>,
    /// Canonical install keys of `items`.
    known: HashSet<Box<str>>,
    /// Indices into `items` matching `folded`. Later base answers go below, so no row moves under the pointer.
    shown: Vec<usize>,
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
    Pasted,
    Catalog(usize),
    Live(usize),
}

pub(crate) enum Pick {
    Spec(Box<str>),
    Server(ServerSpec),
}

/// The existing canonical install key and searchable source text of a catalog entry.
fn install_key(item: &CatalogItem) -> Option<(Box<str>, String)> {
    match (&item.server, &item.spec) {
        (Some(server), _) => {
            let url = server.url.as_deref().unwrap_or("");
            let command = server.command.as_deref().unwrap_or("");
            let source = format!("{url} {command} {}", server.args_json());
            Some((format!("{}\n{source}", server.name).into(), source))
        }
        (None, Some(spec)) => Some((spec.clone(), spec.to_string())),
        (None, None) => None,
    }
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
        self.focus = focus;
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
        self.source = source_path(command).map(source_spec);
        self.pasted = self
            .source
            .is_none()
            .then(|| pasted_server(command))
            .flatten()
            .map(|server| CatalogItem {
                server: Some(server),
                ..Default::default()
            });
        self.live_seq = self.live_seq.wrapping_add(1);
        self.live.clear();
        self.live_loading = false;
        self.live_failed = false;
        self.at = (self.variables.is_empty() && self.source.is_none()
            && self.pasted.is_none()
            && trimmed.chars().count() >= LIVE_MIN_CHARS)
            .then(|| Instant::now() + SETTLE);
        self.shown.clear();
        self.append_matching(0);
    }

    fn set_pasted_name(&mut self, name: &str) {
        let buf = self.name.get_or_insert_with(String::new);
        buf.clear();
        buf.push_str(name);
        if let Some(server) = self.pasted.as_mut().and_then(|item| item.server.as_mut()) {
            server.name = buf.trim().into();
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
        let from = self.items.len();
        for item in catalog.items {
            let Some((key, source)) = install_key(&item) else {
                continue;
            };
            if self.known.insert(key) {
                self.items.push(Entry::new(item, &source));
            }
        }
        self.append_matching(from);
        self.live.retain(|row| !self.known.contains(&row.key));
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
        self.live.clear();
        let mut seen = HashSet::new();
        for item in catalog.items {
            let Some((key, source)) = install_key(&item) else {
                continue;
            };
            if self.known.contains(&key) || !seen.insert(key.clone()) {
                continue;
            }
            let entry = Entry::new(item, &source);
            // Older gateways ignore `live=1` and return unfiltered marketplace plugins too.
            if entry.item.server.is_none() && !matches_folded(&entry.text, &self.folded) {
                continue;
            }
            self.live.push(LiveEntry { key, entry });
        }
    }

    /// Appends matching items from `from` on into `self.shown` in place, those named for the text first.
    fn append_matching(&mut self, from: usize) {
        if self.folded.is_empty() {
            return;
        }
        let start = self.shown.len();
        for i in from..self.items.len() {
            if matches_folded(&self.items[i].text, &self.folded) {
                self.shown.push(i);
            }
        }
        let folded = self.folded.as_str();
        let items = &self.items;
        self.shown[start..].sort_unstable_by_key(|&i| {
            let name = items[i].text.split('\n').next().unwrap_or("");
            (!name.starts_with(folded), !name.contains(folded), i)
        });
    }

    pub fn pick(&self, found: Found) -> Option<Pick> {
        let item = match found {
            Found::Source => return self.source.clone().map(Pick::Spec),
            Found::Pasted => self.pasted.as_ref()?,
            Found::Catalog(at) => &self.items.get(at)?.item,
            Found::Live(at) => &self.live.get(at)?.entry.item,
        };
        item.server.clone().map(Pick::Server).or_else(|| item.spec.clone().map(Pick::Spec))
    }

    /// The field, then what it finds. `install` follows an Install button's spoken name; `taken` hides what is already there.
    /// Returns what was pressed, and whether the frame must be drawn again.
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        write: bool,
        install: &str,
        taken: impl Fn(&CatalogItem) -> bool,
    ) -> (Option<Found>, bool) {
        let queued = self.asks.len();
        ui.row(
            Node::row().w(Size::Grow).padding(Edges::ZERO.t(S[2])),
            |ui| {
                // The native editor paints an edit before returning it. Mask assignments even on the paste frame.
                let secure = ui.routed_input(self.field).is_ok_and(|input| input.events().any(|e|
                    matches!(e.kind, pxui::Event::PASTE | pxui::Event::TEXT_INPUT | pxui::Event::TEXT_EDITING) && (pxui::event_text(e).contains('=') || !self.variables.is_empty())));
                let search = kit::field(
                    ui,
                    "catalog-search",
                    &self.find,
                    &kit::Field {
                        name: "Add a package or MCP server",
                        placeholder: "Add a package or MCP server",
                        literal: true,
                        secure,
                        h: Some(*kit::ROW_LIST),
                        grab: self.focus,
                        ..Default::default()
                    },
                );
                self.field = Some(search.handle.box_key);
                self.focus = false;
                if let Some(text) = search.changed {
                    self.set(&text);
                    if secure { ui.request_frame(); }
                }
                if search.focused
                    && !self.find.is_empty()
                    && ui.key_pressed(KeyCode::Escape, Mods::NONE)
                {
                    self.clear();
                }
                // Read ahead of the first letter, so typing only filters.
                if !self.asked && (search.focused || !self.find.is_empty()) {
                    self.asked = true;
                    self.ask(Action::Own);
                    self.ask(Action::Catalog);
                    self.ask(Action::Mesh);
                }
            },
        );
        if let Some(at) = self.at {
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
        if !self.folded.is_empty() || !self.variables.is_empty() {
            self.results(ui, write, install, taken, &mut pressed);
        }
        let redraw = pressed.is_some() || self.asks.len() > queued;
        (pressed, redraw)
    }

    /// What the typed text finds or adds: a pasted GitHub source or server first, then local matches, then live registry results.
    fn results(
        &mut self,
        ui: &mut Ui,
        write: bool,
        suffix: &str,
        taken: impl Fn(&CatalogItem) -> bool,
        pressed: &mut Option<Found>,
    ) {
        if !self.variables.is_empty() {
            ui.label(&text!("Values for {} weren’t saved. Set them in Vault and link the secret with the server’s credential in agentpack.toml.", self.variables), META.grow().wrap());
        }
        let mut refused = None;
        let mut renamed = None;
        if let Some(item) = self.pasted.as_ref().filter(|_| write) {
            if let Some(server) = &item.server {
                refused = if !valid_name(&server.name) {
                    Some(BAD_NAME)
                } else {
                    taken(item).then_some("A server with this name exists. Choose another name.")
                };
                let shown = self.name.as_deref().unwrap_or(&server.name);
                let field = kit::labelled_field(
                    ui,
                    "pasted-name",
                    shown,
                    &kit::Field {
                        name: "Server name",
                        literal: true,
                        ..Default::default()
                    },
                    refused,
                );
                if field.focused && refused.is_none() && ui.key_pressed(KeyCode::Enter, Mods::NONE)
                {
                    *pressed = Some(Found::Pasted);
                }
                renamed = field.changed;
            }
        }
        if let Some(text) = renamed {
            self.set_pasted_name(&text);
            ui.request_frame();
        }
        let mut install = |ui: &mut Ui, name: &str, note: &str, found: Found| {
            // Two results can share a name.
            let row = match found {
                Found::Catalog(i) => 3 + i as i64,
                Found::Live(i) => -1 - i as i64,
                _ => 2,
            };
            ui.id(key_of(row, name), |ui| {
                line(
                    ui,
                    name,
                    note,
                    false,
                    |_| {},
                    |ui, _| {
                        if !write {
                            return;
                        }
                        let word = kit::word(ui, "install", "Install");
                        ui.a11y_name(&word.handle, &text!("Install {name}{suffix}"));
                        if word.clicked {
                            *pressed = Some(found);
                        }
                    },
                )
            });
        };
        if let Some(spec) = self.source.as_deref() {
            let path = module_of(spec);
            match path.match_indices('/').nth(1) {
                // A folder in a repository is known by its own name.
                Some((at, _)) => install(
                    ui,
                    spec_name(spec),
                    &text!("Plugin · {}", &path[..at]),
                    Found::Source,
                ),
                None => install(ui, path, "Plugin · GitHub", Found::Source),
            }
        }
        if let Some(server) = self
            .pasted
            .as_ref()
            .filter(|_| refused.is_none())
            .and_then(|item| item.server.as_ref())
        {
            let note = if server.url.is_some() {
                "MCP server · Pasted address"
            } else {
                "MCP server · Pasted command"
            };
            install(ui, &server.name, note, Found::Pasted);
        }
        let mut found = 0;
        for (i, entry) in self.shown.iter().map(|&i| (i, &self.items[i]))
            .filter(|(_, entry)| !taken(&entry.item)).take(MAX_ROWS)
        {
            found += 1;
            install(ui, &entry.item.name, &entry.note, Found::Catalog(i));
        }
        if self.source.is_some() || self.pasted.is_some() {
            return;
        }
        let searching_live = self.live_loading || self.at.is_some();
        if searching_live {
            ui.label("Searching registry", *META);
        } else {
            for (i, row) in self.live.iter().enumerate()
                .filter(|(_, row)| !taken(&row.entry.item)).take(MAX_ROWS)
            {
                found += 1;
                install(ui, &row.entry.item.name, &row.entry.note, Found::Live(i));
            }
        }
        if self.partial || self.live_failed {
            ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
                ui.label("Some catalog sources are unavailable", *META);
                if kit::quiet(ui, "retry-search", "Retry").clicked {
                    if self.partial {
                        self.partial = false;
                        self.asked = false;
                    }
                    if self.live_failed {
                        self.live_failed = false;
                        self.live_seq = self.live_seq.wrapping_add(1);
                        self.live.clear();
                        self.at = Some(Instant::now());
                    }
                    ui.request_frame();
                }
            });
        } else if found == 0 && self.waiting > 0 && !searching_live {
            ui.label("Searching", *META);
        } else if found == 0 && !searching_live {
            ui.label("Nothing matches. Paste a GitHub source like owner/repo, or a server's URL or command.", META.grow().wrap());
        }
    }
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

    /// The open list of logins. `url_of` is a row's server address. Returns what was chosen, and whether it closed.
    pub fn menu<'a, L: Stored>(
        &mut self,
        ui: &mut Ui,
        url_of: impl Fn(usize) -> Option<&'a str>,
        stored: &[L],
    ) -> (Option<LoginPress>, bool) {
        let Some((at, anchor)) = self.menu else {
            return (None, false);
        };
        let url = url_of(at);
        let choices: Vec<_> = stored
            .iter()
            .enumerate()
            .filter(|(_, login)| url.is_some() && login.url() == url)
            .collect();
        let items: Vec<_> = choices
            .iter()
            .map(|(_, login)| MenuItem::new(login.label()))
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
    if let Some(spec) = pasted_command(url) {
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
        input.strip_prefix("github.com/").unwrap_or(input)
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
        // The gateway finds the package around any other file.
        if kind == "blob" && path.ends_with(".json") {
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
fn pasted_command(input: &str) -> Option<ServerSpec> {
    let mut words = words(input)?.into_iter();
    let command = words.next()?;
    if !matches!(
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
        .find(|arg| !arg.starts_with('-') && !matches!(&***arg, "run" | "dlx" | "x" | "exec"))?;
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
    let names = |search: &Search| search.shown.iter().map(|&i| search.items[i].item.name.to_string()).collect::<Vec<_>>();
    let mut search = Search::default();
    search.merge(Ok(Catalog { items: vec![item("other", "Deploy things"), item("deploy", "")], partial: false }));
    assert!(names(&search).is_empty());
    search.seed("Deploy", false);
    assert_eq!(names(&search), ["deploy", "other"]);
    search.merge(Ok(Catalog { items: vec![item("deploy", ""), item("deploy-more", ""), item("else", "")], partial: false }));
    assert_eq!(names(&search), ["deploy", "other", "deploy-more"]);
    search.merge(Err(ErrorKind::Unreachable.into()));
    assert!(search.partial && search.shown.len() == 3);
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
        search.draw(ui, true, "", |_| false);
    });
    assert!(testing::find(&ui, Role::Button, "Install linear").is_some());
    assert!(testing::find(&ui, Role::Label, "Searching registry").is_none());
    assert!(search.take().is_none());

    // 3+ letters show local matches immediately with a loading line below, then ask the live registry.
    search.seed("lin", false);
    assert!(search.at.is_some());
    let ui = doc::frames(1, &mut |ui| {
        search.draw(ui, true, "", |_| false);
    });
    assert!(testing::find(&ui, Role::Button, "Install linear").is_some());
    assert!(testing::find(&ui, Role::Label, "Searching registry").is_some());

    search.make_live_due();
    let _ = doc::frames(1, &mut |ui| {
        search.draw(ui, true, "", |_| false);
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
        search.draw(ui, true, "", |_| false);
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
        search.draw(ui, true, "", |_| false);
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

    // If the base catalog later receives the same canonical key, the duplicate is pruned from live.
    search.merge(Ok(Catalog {
        items: vec![server_item("linear-extra", "https://extra.invalid/mcp", "Now local")],
        partial: false,
    }));
    assert_eq!(search.live.len(), 1);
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
    let mut search = Search::default();
    search.seed("", true);
    let mut draw = |ui: &mut Ui| { search.draw(ui, true, "", |_| false); };
    let mut ui = doc::frames(2, &mut draw);
    let paste = Event { kind: Event::PASTE, text: pxui::Str::from("env KEY=hidden TOKEN='hidden value' uv run server.py"), ..Default::default() };
    for events in [&[paste][..], &[]] {
        testing::frame(&mut ui, events, &mut draw);
        if !events.is_empty() { assert!(ui.secure_text_input()); }
        assert!(ui.a11y_nodes().iter().all(|node| !ui.a11y_name_of(node).contains("hidden") && !ui.a11y_value_of(node).unwrap_or_default().contains("hidden")));
    }
    assert!(testing::find(&ui, pxui::Role::Label, "Values for KEY, TOKEN weren’t saved. Set them in Vault and link the secret with the server’s credential in agentpack.toml.").is_some());
    assert_eq!(search.find, "KEY=… TOKEN=… uv run server.py");
    assert_eq!(search.variables, "KEY, TOKEN");
    assert!(search.at.is_none());
    assert!(matches!(search.pick(Found::Pasted), Some(Pick::Server(server)) if server == ServerSpec {
        name: "server".into(), command: Some("uv".into()), args: Some(vec!["run".into(), "server.py".into()]), ..Default::default()
    }));
}
