//! What Settings' Global packages and a project's Packages share: the search over the catalog or a pasted source and server, its
//! result rows, and the login of a remote server.
use crate::kit::{self, Level, BODY, META, S};
use crate::shell::project::line;
use app_core::client::ErrorKind;
use app_core::readers::{
    global_packages::GlobalsState,
    project::packages::{Catalog, CatalogItem, Server, ServerSpec},
    system_panes::{self, McpLogin, McpLoginState},
};
use pxui::geom::Edges;
use pxui::ui::{key_of, Align, Node, Size};
use pxui::{KeyCode, MenuItem, Mods, Rect, Ui};
use std::time::{Duration, Instant};

/// Typing rests this long before the catalog is asked.
const SETTLE: Duration = Duration::from_millis(300);

/// The field that finds a package or server, and what it found.
#[derive(Default)]
pub(crate) struct Search {
    pub find: String,
    focus: bool,
    /// When the typed text is searched.
    at: Option<Instant>,
    pub catalog: Option<Catalog>,
}

/// The result row that was pressed.
#[derive(Clone, Copy)]
pub(crate) enum Found {
    Search,
    Source,
    Pasted,
    Catalog(usize),
}

pub(crate) enum Pick {
    Spec(Box<str>),
    Server(ServerSpec),
}

impl Search {
    /// Returns whether the seeded text is to be searched now.
    pub fn seed(&mut self, text: &str, focus: bool) -> bool {
        self.find.clear();
        self.find.push_str(text);
        self.focus = focus;
        self.catalog = None;
        !text.trim().is_empty()
    }

    pub fn item(&self, at: usize) -> Option<&CatalogItem> {
        self.catalog.as_ref()?.items.get(at)
    }

    pub fn pick(&self, found: Found) -> Option<Pick> {
        match found {
            Found::Search => None,
            Found::Source => Some(Pick::Spec(
                text!("github.com/{}", source_path(&self.find)?).into(),
            )),
            Found::Pasted => pasted_server(&self.find).map(Pick::Server),
            Found::Catalog(at) => {
                let item = self.item(at)?;
                item.server
                    .clone()
                    .map(Pick::Server)
                    .or_else(|| item.spec.clone().map(Pick::Spec))
            }
        }
    }

    /// The field, then what it finds. `install` follows an Install button's spoken name; `taken` hides what is already there.
    /// Returns what was pressed, and whether the frame must be drawn again.
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        write: bool,
        enabled: bool,
        install: &str,
        taken: impl Fn(&CatalogItem) -> bool,
    ) -> (Option<Found>, bool) {
        let mut pressed = None;
        ui.row(
            Node::row().w(Size::Grow).padding(Edges::ZERO.t(S[2])),
            |ui| {
                let search = kit::field(
                    ui,
                    "catalog-search",
                    &self.find,
                    &kit::Field {
                        name: "Add a package or MCP server",
                        placeholder: "Add a package or MCP server",
                        literal: true,
                        near: true,
                        h: Some(*kit::ROW_LIST),
                        grab: self.focus,
                        ..Default::default()
                    },
                );
                self.focus = false;
                if let Some(text) = search.changed {
                    self.find = text;
                    self.at = Some(Instant::now() + SETTLE);
                }
                if search.focused
                    && !self.find.is_empty()
                    && ui.key_pressed(KeyCode::Escape, Mods::NONE)
                {
                    self.find.clear();
                }
            },
        );
        if let Some(at) = self.at {
            let wait = at.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                ui.repaint_after(wait.as_secs_f64());
            } else if enabled {
                self.at = None;
                self.catalog = None;
                if !self.find.trim().is_empty() {
                    pressed = Some(Found::Search);
                }
            }
        }
        if !self.find.trim().is_empty() {
            self.results(ui, write, enabled, install, taken, &mut pressed);
        }
        let redraw = pressed.is_some();
        (pressed, redraw)
    }

    /// What the typed text finds or adds: a pasted GitHub source or server first, then the catalog.
    fn results(
        &self,
        ui: &mut Ui,
        write: bool,
        enabled: bool,
        suffix: &str,
        taken: impl Fn(&CatalogItem) -> bool,
        pressed: &mut Option<Found>,
    ) {
        let mut install = |ui: &mut Ui, name: &str, note: &str, found: Found| {
            ui.id(key_of(2, name), |ui| {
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
        let source = source_path(&self.find);
        let pasted = source
            .is_none()
            .then(|| pasted_server(&self.find))
            .flatten();
        if let Some(source) = source {
            install(ui, source, "Plugin · GitHub", Found::Source);
        }
        if let Some(server) = &pasted {
            let note = if server.url.is_some() {
                "MCP server · Pasted address"
            } else {
                "MCP server · Pasted command"
            };
            install(ui, &server.name, note, Found::Pasted);
        }
        let Some(catalog) = &self.catalog else {
            if source.is_none() && pasted.is_none() {
                ui.label("Searching", *META);
            }
            return;
        };
        let mut found = 0;
        for (i, item) in catalog
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| (item.spec.is_some() || item.server.is_some()) && !taken(item))
            .take(7)
        {
            found += 1;
            let kind = if item.server.is_some() {
                "MCP server"
            } else {
                "Package"
            };
            let note = item
                .description
                .as_deref()
                .map_or_else(|| text!("{kind}"), |about| text!("{kind} · {about}"));
            install(ui, &item.name, &note, Found::Catalog(i));
        }
        if catalog.partial {
            ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
                ui.label("Some catalog sources are unavailable", *META);
                if enabled && kit::quiet(ui, "retry-search", "Retry").clicked {
                    *pressed = Some(Found::Search);
                }
            });
        } else if found == 0 && source.is_none() && pasted.is_none() {
            ui.label("Nothing matches. Paste a GitHub source like owner/repo, or a server's URL or command.", META.grow().wrap());
        }
    }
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
    failed: bool,
}

pub(crate) enum LoginPress {
    SignIn(usize),
    /// The row, and the place of the chosen login in the list given.
    Use(usize, usize),
}

impl Logins {
    pub fn begin(&mut self, server: Server, login: McpLogin) {
        self.failed = false;
        self.pending = Some((server, login, Instant::now() + Duration::from_secs(1)));
    }

    pub fn finish(&mut self, status: McpLoginState) {
        if status != McpLoginState::Pending {
            self.pending = None;
        }
        self.failed = status == McpLoginState::Failed;
    }

    /// The request that would start or check a sign-in failed.
    pub fn fail(&mut self) {
        if self.pending.take().is_some() {
            self.failed = true;
        }
    }

    pub fn refuse(&mut self) {
        (self.pending, self.failed) = (None, true);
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
        if self.failed {
            ui.label(
                "Sign-in didn’t complete. Try again.",
                META.color(kit::DANGER),
            );
        }
        cancel
    }
}

/// A change to global packages the gateway refused, with Retry. Returns whether it was pressed.
pub(crate) fn refused(ui: &mut Ui, state: &mut GlobalsState) -> bool {
    let Some((change, refused)) = &state.refused else {
        return false;
    };
    let why = match &refused.error.kind {
        _ if !refused.message.is_empty() => &refused.message,
        ErrorKind::NeedsUpdate => "Needs update.",
        ErrorKind::Unreachable => "The gateway can't be reached.",
        _ => "The request failed.",
    };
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
        .trim_start_matches("mcp.");
    let name: String = site
        .split('.')
        .next()?
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let path = url.split(['?', '#']).next()?.trim_end_matches('/');
    let transport = if path.ends_with("/sse") {
        "sse"
    } else {
        "http"
    };
    (!name.is_empty()).then(|| ServerSpec {
        name: name.into(),
        url: Some(url.into()),
        transport: Some(transport.into()),
        ..Default::default()
    })
}

pub(crate) fn source_path(input: &str) -> Option<&str> {
    let input = input.trim().trim_end_matches('/');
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

/// A pasted launcher line is a server, named for the package it runs.
fn pasted_command(input: &str) -> Option<ServerSpec> {
    let mut words = words(input)?.into_iter();
    let command = words.next()?;
    if !matches!(
        &*command,
        "npx"
            | "bunx"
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
    ) {
        return None;
    }
    let args: Vec<Box<str>> = words.collect();
    let package = args
        .iter()
        .find(|arg| !arg.starts_with('-') && !matches!(&***arg, "run" | "dlx" | "x" | "exec"))?;
    let last = package.trim_end_matches('/').rsplit('/').next()?;
    let name: String = last
        .split(['@', ':'])
        .next()?
        .trim_end_matches(".js")
        .trim_end_matches(".py")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    (!name.is_empty()).then(|| ServerSpec {
        name: name.into(),
        command: Some(command),
        args: Some(args),
        ..Default::default()
    })
}

/// Splits on spaces outside quotes; none when a quote is left open.
fn words(input: &str) -> Option<Vec<Box<str>>> {
    let (mut words, mut word, mut quote, mut started) = (Vec::new(), String::new(), None, false);
    for c in input.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => (quote, started) = (Some(c), true),
            None if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word).into_boxed_str());
                }
                started = false;
            }
            None => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word.into_boxed_str());
    }
    quote.is_none().then_some(words)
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
