use app_core::{client::Error, store::SessionRow};
use app_core::readers::{
    project::drafts::{self, Draft, Review},
    project::packages::{Catalog, CatalogItem, PackageAction, Server, ServerSpec},
    sessions::Project,
    system_panes::{Connection, McpLogin, McpLoginState},
};
use crate::kit::{self, BODY, CTL, Level, META, S};
use pxui::geom::Edges;
use pxui::ui::{Align, Size, key_of};
use pxui::{KeyCode, MenuItem, Mods, Rect};
use pxui::{Button, Dialog, DialogButton, Label, Overlay, Segmented, TextField, Ui, ui::{Node, Segment}};
use std::time::{Duration, Instant};

/// Typing rests this long before the catalog is asked.
const SETTLE: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct Packages {
    find: String,
    focus_search: bool,
    /// When the typed text is searched.
    search_at: Option<Instant>,
    sessions_loading: crate::LoadingRows,
    /// The server whose list of logins is open, and the word it hangs from.
    logins: Option<(usize, Rect)>,
    catalog: Option<Catalog>,
    intent: Option<Intent>,
    remove: Option<Removal>,
    login: Option<(Server, McpLogin, Instant)>,
    login_failed: bool,
    editor: Option<ServerEditor>,
    drafts: Option<Vec<Draft>>,
    draft_review: Option<Review>,
    discard_draft: Option<Box<str>>,
    draft_changed: bool,
    draft_restart: bool,
    draft_notice: &'static str,
    drafts_asked: bool,
}

#[derive(Clone, Copy)]
enum Removal {
    Package(usize),
    Server(usize),
}

#[derive(Clone, Copy)]
enum Intent {
    Search,
    Source,
    Catalog(usize),
    AddServer,
    Enable(usize),
    SignIn(usize),
    UseLogin(usize, usize),
    Remove(Removal),
    EditServer(usize),
    ReadServer,
    SaveServer,
    ListDrafts,
    ReviewDraft(usize),
    ApplyDraft,
    DiscardDraft,
}

struct ServerEditor {
    previous: Box<str>,
    name: String,
    url: Option<String>,
    sse: bool,
    command: String,
    args: String,
    cwd: String,
    loaded: bool,
    failed: bool,
    invalid_args: bool,
}

impl ServerEditor {
    fn new(server: &Server) -> Self {
        Self {
            previous: server.name.clone(), name: server.name.to_string(),
            url: server.url.as_deref().map(str::to_owned), sse: server.transport.as_deref() == Some("sse"),
            command: String::new(), args: String::new(), cwd: String::new(),
            loaded: server.url.is_some(), failed: false, invalid_args: false,
        }
    }
}

impl Packages {
    pub fn begin_login(&mut self, server: Server, login: McpLogin) {
        self.login_failed = false;
        self.login = Some((server, login, Instant::now() + Duration::from_secs(1)));
    }

    pub fn finish_login(&mut self, status: McpLoginState) {
        if status != McpLoginState::Pending { self.login = None; }
        self.login_failed = status == McpLoginState::Failed;
    }

    pub fn failed(&mut self) {
        if self.login.take().is_some() { self.login_failed = true; }
        if let Some(editor) = &mut self.editor { editor.failed = true; }
    }

    pub fn install_definition(&mut self, spec: ServerSpec) {
        if let Some(editor) = self.editor.as_mut().filter(|editor| editor.previous == spec.name && editor.url.is_none()) {
            editor.args = spec.args_json();
            editor.command = spec.command.unwrap_or_default().into_string();
            editor.cwd = spec.cwd.unwrap_or_default().into_string();
            editor.loaded = true;
            editor.failed = false;
        }
    }

    pub fn finish_edit(&mut self) { self.editor = None; }

    pub fn install_drafts(&mut self, reply: drafts::Reply, project: &mut Option<Project>) {
        match reply {
            drafts::Reply::List(rows) => { self.drafts = Some(rows); self.draft_notice = ""; }
            drafts::Reply::Review(review) => {
                self.draft_review = Some(review);
                self.draft_changed = false;
                self.draft_restart = false;
            }
            drafts::Reply::ReviewChanged(review) => {
                self.draft_review = Some(review);
                self.draft_changed = true;
            }
            drafts::Reply::Applied { id, cleanup, project: refreshed } => {
                if cleanup.is_none() {
                    if let Some(rows) = &mut self.drafts { rows.retain(|row| row.id != id); }
                    self.draft_notice = "Installed";
                } else {
                    self.draft_notice = "Installed. Discard the reviewed draft to remove it from this list.";
                }
                if let Ok(refreshed) = refreshed { *project = refreshed; }
            }
        }
    }

    pub fn seed(&mut self, text: &str, focus: bool) {
        self.find.clear();
        self.find.push_str(text);
        self.focus_search = focus;
        self.catalog = None;
        self.intent = (!text.trim().is_empty()).then_some(Intent::Search);
    }

    pub fn replace(&mut self, catalog: Catalog) {
        self.catalog = Some(catalog);
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        row: &Project,
        vault: &[Connection],
        enabled: bool,
    ) -> bool {
        let write = enabled && row.available && row.error.is_empty();
        let mut redraw = false;
        if !row.error.is_empty() { ui.label(&row.error, META.grow().wrap()); }
        for (i, pack) in row.packages.iter().flatten().enumerate().filter(|(_, pack)| pack.direct) {
            let name = if pack.name.is_empty() { &pack.module } else { &pack.name };
            ui.id(key_of(0, &pack.module), |ui| {
                super::line(ui, name, short_source(&pack.module), false, |_| {}, |ui, hot| {
                    if write && super::rare(ui, "remove-package", "Remove", &text!("Remove {name}"), hot) { self.intent = Some(Intent::Remove(Removal::Package(i))); }
                });
            });
        }
        redraw |= self.draw_servers(ui, row, vault, write);
        if enabled && !self.drafts_asked && self.login.is_none() && self.intent.is_none() && self.find.is_empty() {
            (self.drafts_asked, self.intent) = (true, Some(Intent::ListDrafts));
        }
        let mut discard = None;
        for (i, draft) in self.drafts.iter().flatten().enumerate() {
            ui.id(key_of(3, &draft.id), |ui| super::line(ui, &draft.item, &text!("Pending change · {}", draft.reason), false, |_| {}, |ui, hot| {
                if !enabled { return; }
                if kit::word(ui, "review-draft", "Review again").clicked { self.intent = Some(Intent::ReviewDraft(i)); }
                if super::rare(ui, "discard-draft", "Discard", &text!("Discard {}", draft.item), hot) { discard = Some(draft.id.clone()); }
            }));
        }
        if let Some(id) = discard { self.discard_draft = Some(id); redraw = true; }
        if let Some(draft) = self.discard_draft.as_ref().and_then(|id| self.drafts.iter().flatten().find(|draft| draft.id == *id)) {
            match kit::confirm(ui, "discard-pending-change", &text!("Discard the pending change for {}?", draft.item),
                "Nothing is installed or restored. Save it again from the install or restore sheet.", "Discard", true) {
                kit::Answer::Confirmed if enabled => self.intent = Some(Intent::DiscardDraft),
                kit::Answer::Cancelled => { self.discard_draft = None; redraw = true; }
                _ => {}
            }
        } else { self.discard_draft = None; }
        if !self.draft_notice.is_empty() { ui.label(self.draft_notice, META.grow().wrap()); }
        ui.row(Node::row().w(Size::Grow).padding(Edges::ZERO.t(S[2])), |ui| {
            let search = kit::field(ui, "catalog-search", &self.find, &kit::Field {
                name: "Add a package or MCP server", placeholder: "Add a package or MCP server", literal: true, near: true, h: Some(*kit::ROW_LIST), grab: self.focus_search, ..Default::default()
            });
            self.focus_search = false;
            if let Some(text) = search.changed {
                self.find = text;
                self.search_at = Some(Instant::now() + SETTLE);
            }
            if search.focused && !self.find.is_empty() && ui.key_pressed(KeyCode::Escape, Mods::NONE) { self.find.clear(); }
        });
        if let Some(at) = self.search_at {
            let wait = at.saturating_duration_since(Instant::now());
            if !wait.is_zero() { ui.repaint_after(wait.as_secs_f64()); }
            else if enabled {
                self.search_at = None;
                self.catalog = None;
                if !self.find.trim().is_empty() { self.intent = Some(Intent::Search); }
            }
        }
        if !self.find.trim().is_empty() { self.draw_results(ui, row, write, enabled); }
        if let Some(editor) = &mut self.editor {
            let mut cancel = false;
            let result = kit::modal(ui, "edit-mcp-server", &Overlay::DEFAULT.name("Edit MCP server"), |ui| {
                ui.label("Edit MCP server", Label::TITLE);
                field(ui, "edit-name", "Server name", &mut editor.name);
                if let Some(url) = &mut editor.url {
                    field(ui, "edit-url", "Server URL", url);
                    let options = [Segment::new("Streamable HTTP"), Segment::new("Server-Sent Events")];
                    let transport = ui.segmented("edit-transport", &options, Some(usize::from(editor.sse)), &Segmented::DEFAULT.name("Transport"));
                    if let Some(choice) = transport.chosen { editor.sse = choice == 1; }
                } else if editor.loaded {
                    field(ui, "edit-command", "Command", &mut editor.command);
                    field(ui, "edit-args", "Arguments as JSON", &mut editor.args);
                    field(ui, "edit-cwd", "Working directory", &mut editor.cwd);
                } else if !editor.failed {
                    ui.label("Loading command…", Label::CAPTION);
                }
                if editor.failed {
                    ui.label(if editor.loaded { "Couldn't save this server" } else { "Couldn't load the command" }, Label::CAPTION);
                    if !editor.loaded && ui.button("load-mcp-command", "Retry", &Button::DEFAULT.disabled(!write)).clicked {
                        self.intent = Some(Intent::ReadServer);
                    }
                }
                if editor.invalid_args { ui.label("Enter arguments as a JSON array of strings", Label::CAPTION); }
                let name = editor.name.trim();
                let name_valid = !name.is_empty() && (name == editor.previous.as_ref() || name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
                let source_valid = editor.url.as_deref().map_or_else(|| !editor.command.trim().is_empty(), |url| {
                    let url = url.trim();
                    url.starts_with("https://") || url.starts_with("http://")
                });
                ui.row(Node::row().gap(8.0), |ui| {
                    if ui.button("remove-edit-mcp", "Remove", &Button::DEFAULT.disabled(!write)).clicked {
                        self.remove = row.mcp.iter().flatten().position(|server| server.name == editor.previous).map(Removal::Server);
                        cancel = true;
                    }
                    cancel |= ui.button("cancel-edit-mcp", "Cancel", &Button::DEFAULT).clicked;
                    if ui.button("save-edit-mcp", "Save", &Button::DEFAULT.disabled(!write || !editor.loaded || !name_valid || !source_valid)).clicked {
                        self.intent = Some(Intent::SaveServer);
                    }
                });
            });
            if cancel || !result.open { self.editor = None; redraw = true; }
        }
        if let Some(remove) = self.remove {
            let buttons = [
                DialogButton::new("Cancel").cancel(),
                DialogButton::new("Remove").danger(),
            ];
            let result = ui.dialog(
                "remove-project-package",
                "Remove from this project?",
                &buttons,
                &Dialog::DEFAULT,
                &mut |_: &mut Ui| {},
            );
            if let Some(chosen) = result.chosen {
                self.remove = None;
                if chosen == 1 && write {
                    self.intent = Some(Intent::Remove(remove));
                }
                redraw = true;
            }
        }
        redraw || self.intent.is_some()
    }

    /// The project's MCP servers: On or Off, the name, then the login it uses.
    fn draw_servers(&mut self, ui: &mut Ui, row: &Project, vault: &[Connection], write: bool) -> bool {
        let mut redraw = false;
        for (i, server) in row.mcp.iter().flatten().enumerate() {
            let (name, on) = (&*server.name, !server.disabled);
            let from = if server.source.as_ref() == "plugin" { server.module.as_deref().map(|module| text!(" · from {}", module.rsplit('/').next().unwrap_or(module))) }
                else { server.url.as_deref().and_then(host).map(|host| text!(" · {host}")) }.unwrap_or_default();
            ui.id(key_of(1, name), |ui| {
                let mut toggled = false;
                super::line(ui, name, &text!("MCP server{from}"), !on, |ui| {
                    let style = if on { kit::SMALL.weight(700) } else { kit::SMALL.color(kit::TEXT2) };
                    if !write { ui.label(if on { "On" } else { "Off" }, style); return; }
                    let switch = kit::text_button(ui, "switch-mcp", if on { "On" } else { "Off" }, style, kit::TEXT, *CTL, true);
                    ui.a11y_name(&switch.handle, &text!("Use {name}"));
                    let states = pxui::A11yStates::CHECKABLE;
                    ui.set_role(&switch.handle, pxui::Role::Toggle, if on { states.with(pxui::A11yStates::CHECKED) } else { states });
                    toggled = switch.clicked;
                }, |ui, hot| {
                    if let Some(url) = server.url.as_deref().filter(|_| on && write && self.login.is_none()) {
                        let mut logins = vault.iter().filter(|login| login.server.as_deref() == Some(url));
                        let current = logins.clone().find(|login| server.login.as_ref() == Some(&login.id)).or_else(|| logins.next());
                        if let Some(current) = current {
                            let word = crate::settings::ledger::popup_ghost(ui, "mcp-login", &current.label, kit::TEXT2);
                            ui.a11y_name(&word.handle, &format!("{name} login: {}", current.label));
                            kit::expandable(ui, &word.handle, self.logins.is_some_and(|(at, _)| at == i));
                            if word.clicked { self.logins = Some((i, ui.rect(&word.handle))); redraw = true; }
                        } else if kit::button_small(ui, "connect-mcp", "Sign in…", Level::Edge, false).clicked {
                            self.intent = Some(Intent::SignIn(i));
                        }
                    }
                    if write && server.source.as_ref() == "manifest" && super::rare(ui, "edit-mcp", "Edit", &format!("Edit {name}"), hot) {
                        self.intent = Some(Intent::EditServer(i));
                    }
                });
                if toggled { self.intent = Some(Intent::Enable(i)); }
            });
        }
        if let Some((i, anchor)) = self.logins {
            let url = row.mcp.as_ref().and_then(|servers| servers.get(i)).and_then(|server| server.url.as_deref());
            let choices: Vec<_> = vault.iter().enumerate().filter(|(_, login)| url.is_some() && login.server.as_deref() == url).collect();
            let items: Vec<_> = choices.iter().map(|(_, login)| MenuItem::new(&login.label)).chain([MenuItem::new(""), MenuItem::new("Add account…")]).collect();
            let menu = kit::menu_under(ui, "mcp-logins", anchor, true, "Logins", &items);
            if let Some(at) = menu.chosen {
                self.intent = Some(choices.get(at).map_or(Intent::SignIn(i), |(login, _)| Intent::UseLogin(i, *login)));
            }
            if menu.chosen.is_some() || menu.dismissed { self.logins = None; redraw = true; }
        }
        let mut cancel = false;
        if let Some((server, _, next)) = &self.login {
            let delay = next.saturating_duration_since(Instant::now());
            if !delay.is_zero() { ui.repaint_after(delay.as_secs_f64()); }
            ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
                ui.label_fmt(format_args!("Sign in to {} in the provider tab", server.name), BODY.color(kit::TEXT2));
                if kit::button_small(ui, "cancel-project-login", "Cancel sign-in", Level::Edge, false).clicked { cancel = true; }
            });
        }
        if cancel { self.login = None; redraw = true; }
        if self.login_failed { ui.label("Sign-in didn’t complete. Try again.", META.color(kit::DANGER)); }
        redraw
    }

    /// What the typed text finds or adds: a pasted GitHub source or server first, then the catalog.
    pub fn draw_review(&mut self, ui: &mut Ui, write: bool, sessions: Option<&[SessionRow]>, error: Option<&Error>, retry: &mut bool) -> bool {
        let Some(review) = &self.draft_review else { return false; };
        let restore = review.draft.pack_id.is_some();
        let ready = review.digest().is_some();
        let mut cancel = false;
        let overlay = kit::modal(ui, "review-install-draft", &Overlay::DEFAULT.name("Review pending change"), |ui| {
            ui.label(&review.draft.item, Label::TITLE);
            if self.draft_changed {
                ui.label("Changed since you reviewed. Check the updated changes below and confirm again.", Label::CAPTION);
            }
            ui.label(&review.reason, Label::BODY);
            if let Some(diff) = &review.diff {
                for (label, pins) in [("Add", &diff.add), ("Update", &diff.update), ("Remove", &diff.remove)] {
                    if !pins.is_empty() { ui.label(label, Label::TITLE); }
                    for pin in pins { ui.label(pin, Label::CAPTION); }
                }
            }
            if ready {
                if restore {
                    let mut affected = sessions.into_iter().flatten().filter(|row| row.directory == review.draft.directory
                        && row.running && (row.interactive == Some(true) || row.transport.as_ref() == "acp")).peekable();
                    if affected.peek().is_some() {
                        ui.label("Affected sessions", Label::TITLE);
                        for row in affected { ui.label(if row.name.is_empty() { &row.harness } else { &row.name }, Label::CAPTION); }
                    }
                    if let Some(error) = error {
                        *retry |= super::chat_read_error(ui, "Couldn't check affected sessions", error, write);
                    }
                    self.sessions_loading.draw(ui, error.is_none() && sessions.is_none(), "Checking affected sessions");
                }
                let label = if restore { "Restart affected agents after restore" } else { "Restart affected agents after install" };
                if ui.checkbox("restart-affected-agents", label, self.draft_restart, &pxui::Checkbox::DEFAULT.disabled(!write)).changed {
                    self.draft_restart = !self.draft_restart;
                }
            }
            let apply = match (restore, self.draft_changed) {
                (true, true) => "Confirm restore", (true, false) => "Restore",
                (false, true) => "Confirm install", (false, false) => "Install",
            };
            ui.row(Node::row().gap(8.0), |ui| {
                cancel = ui.button("cancel-draft-review", "Cancel", &Button::DEFAULT).clicked;
                if ui.button("apply-install-draft", apply, &Button::DEFAULT.disabled(!write || !ready)).clicked {
                    self.intent = Some(Intent::ApplyDraft);
                }
            });
        });
        if cancel || !overlay.open { self.draft_review = None; return true; }
        false
    }

    fn draw_results(&mut self, ui: &mut Ui, row: &Project, write: bool, enabled: bool) {
        let mut install = |ui: &mut Ui, name: &str, note: &str, intent: Intent| {
            ui.id(key_of(2, name), |ui| super::line(ui, name, note, false, |_| {}, |ui, _| {
                if !write { return; }
                let word = kit::word(ui, "install", "Install");
                ui.a11y_name(&word.handle, &format!("Install {name}"));
                if word.clicked { self.intent = Some(intent); }
            }));
        };
        let source = source_path(&self.find);
        let pasted = source.is_none().then(|| pasted_server(&self.find)).flatten();
        if let Some(source) = source { install(ui, source, "Plugin · GitHub", Intent::Source); }
        if let Some(server) = &pasted { install(ui, &server.name, "MCP server · Pasted address", Intent::AddServer); }
        let Some(catalog) = &self.catalog else {
            if source.is_none() && pasted.is_none() { ui.label("Searching", *META); }
            return;
        };
        let mut found = 0;
        for (i, item) in catalog.items.iter().enumerate().filter(|(_, item)| (item.spec.is_some() || item.server.is_some()) && !already_installed(row, item)).take(7) {
            found += 1;
            let kind = if item.server.is_some() { "MCP server" } else { "Package" };
            let note = item.description.as_deref().map_or_else(|| kind.to_owned(), |text| format!("{kind} · {text}"));
            install(ui, &item.name, &note, Intent::Catalog(i));
        }
        if catalog.partial {
            ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
                ui.label("Some catalog sources are unavailable", *META);
                if enabled && kit::quiet(ui, "retry-search", "Retry").clicked { self.intent = Some(Intent::Search); }
            });
        } else if found == 0 && source.is_none() && pasted.is_none() {
            ui.label("Nothing matches. Paste a GitHub source like owner/repo, or a server's URL.", META.grow().wrap());
        }
    }

    pub fn take(&mut self, row: &Project, vault: &[Connection]) -> Option<PackageAction> {
        let Some(intent) = self.intent.take() else {
            let (server, login, next) = self.login.as_mut().filter(|_| row.available)?;
            let now = Instant::now();
            if *next > now { return None; }
            *next = now + Duration::from_secs(1);
            return Some(PackageAction::CheckLogin(server.clone(), login.login.clone()));
        };
        if matches!(intent, Intent::Search) {
            return Some(PackageAction::Search(self.find.trim().into()));
        }
        match intent {
            Intent::ListDrafts => return Some(PackageAction::Draft(drafts::Action::List)),
            Intent::ReviewDraft(index) => return Some(PackageAction::Draft(drafts::Action::Review(self.drafts.as_ref()?.get(index)?.id.clone()))),
            Intent::DiscardDraft => return Some(PackageAction::Draft(drafts::Action::Discard(self.discard_draft.take()?))),
            _ => {}
        }
        if !row.available || !row.error.is_empty() {
            return None;
        }
        let server = |i| row.mcp.as_ref()?.get(i);
        Some(match intent {
            Intent::Search => unreachable!(),
            Intent::Source => PackageAction::Install(format!("github.com/{}", source_path(&self.find)?).into()),
            Intent::Catalog(i) => {
                let item = self.catalog.as_ref()?.items.get(i)?;
                if already_installed(row, item) { return None; }
                if let Some(server) = &item.server {
                    PackageAction::InstallServer(server.clone())
                } else {
                    PackageAction::Install(item.spec.clone()?)
                }
            }
            Intent::AddServer => PackageAction::InstallServer(pasted_server(&self.find)?),
            Intent::Enable(i) => {
                let server = server(i)?;
                PackageAction::EnableServer(server.name.clone(), server.disabled)
            }
            Intent::SignIn(i) => PackageAction::Connect(server(i)?.clone()),
            Intent::UseLogin(i, j) => {
                PackageAction::Bind(server(i)?.clone(), vault.get(j)?.id.clone())
            }
            Intent::Remove(Removal::Package(i)) => {
                PackageAction::Remove(row.packages.as_ref()?.get(i)?.module.clone())
            }
            Intent::Remove(Removal::Server(i)) => {
                PackageAction::RemoveServer(server(i)?.name.clone())
            }
            Intent::EditServer(i) => {
                let row = server(i)?;
                self.editor = Some(ServerEditor::new(row));
                if row.url.is_some() { return None; }
                PackageAction::ReadServer(row.name.clone())
            }
            Intent::ReadServer => {
                let editor = self.editor.as_mut()?;
                editor.failed = false;
                PackageAction::ReadServer(editor.previous.clone())
            }
            Intent::SaveServer => {
                let editor = self.editor.as_mut()?;
                editor.failed = false;
                editor.invalid_args = false;
                let mut spec = ServerSpec { name: editor.name.trim().into(), ..Default::default() };
                if let Some(url) = &editor.url {
                    spec.url = Some(url.trim().into());
                    spec.transport = Some(if editor.sse { "sse" } else { "http" }.into());
                } else {
                    let Some(args) = ServerSpec::parse_args(&editor.args) else {
                        editor.invalid_args = true;
                        return None;
                    };
                    spec.command = Some(editor.command.trim().into());
                    spec.args = Some(args);
                    spec.cwd = Some(editor.cwd.trim().into());
                }
                PackageAction::EditServer { previous: editor.previous.clone(), spec }
            }
            Intent::ApplyDraft => PackageAction::Draft(drafts::Action::Apply { review: self.draft_review.take()?, restart: self.draft_restart }),
            Intent::ListDrafts | Intent::ReviewDraft(_) | Intent::DiscardDraft => unreachable!(),
        })
    }
}

fn already_installed(row: &Project, item: &CatalogItem) -> bool {
    if let Some(server) = &item.server {
        return row.mcp.iter().flatten().any(|current| current.name.eq_ignore_ascii_case(&server.name));
    }
    let Some((module, commit)) = item.spec.as_deref().and_then(|spec| spec.rsplit_once('@')) else { return false; };
    row.packages.iter().flatten().any(|pin| pin.module.eq_ignore_ascii_case(module) && pin.commit.as_ref() == commit)
}

/// Saved from a project's own skills: `library/<id>`.
fn short_source(module: &str) -> &str {
    if module.starts_with("library/") { "Library" } else { module.strip_prefix("github.com/").unwrap_or(module) }
}

fn host(url: &str) -> Option<&str> { url.split_once("://")?.1.split(['/', '?', '#']).next().filter(|host| !host.is_empty()) }

/// A pasted web address that is not a GitHub source is a server, named for its host.
fn pasted_server(input: &str) -> Option<ServerSpec> {
    let url = input.trim();
    let site = host(url).filter(|_| url.starts_with("https://") || url.starts_with("http://"))?;
    let site = site.split([':', '@']).next()?.trim_start_matches("www.").trim_start_matches("mcp.");
    let name: String = site.split('.').next()?.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let path = url.split(['?', '#']).next()?.trim_end_matches('/');
    let transport = if path.ends_with("/sse") { "sse" } else { "http" };
    (!name.is_empty()).then(|| ServerSpec { name: name.into(), url: Some(url.into()), transport: Some(transport.into()), ..Default::default() })
}

fn source_path(input: &str) -> Option<&str> {
    let input = input.trim().trim_end_matches('/');
    let path = if let Some((scheme, rest)) = input.split_once("://") {
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") { return None; }
        let (host, path) = rest.split_once('/')?;
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") { return None; }
        path
    } else {
        input.strip_prefix("github.com/").unwrap_or(input)
    };
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (module, revision) = path.split_once('@').map_or((path, None), |(module, revision)| (module, Some(revision)));
    let (owner, repository) = module.split_once('/')?;
    let word = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let part = |value: &str| !value.is_empty() && value.bytes().all(|byte| word(byte) || matches!(byte, b'.' | b'/'));
    (!owner.is_empty() && owner.bytes().all(word) && !repository.starts_with('/') && part(repository)
        && revision.is_none_or(part)).then_some(path)
}

fn field(ui: &mut Ui, id: &'static str, label: &'static str, text: &mut String) {
    if let Some(value) = ui
        .text_field(id, text, &TextField::DEFAULT.name(label))
        .changed
    {
        text.clear();
        text.push_str(value);
    }
}

#[test]
fn project_packages_accepts_github_sources_and_prevents_reinstalling_the_same_pin() {
    use app_core::readers::project::packages::Package;
    use pxui::{Role, doc, testing};
    assert_eq!(source_path(" https://www.github.com/owner/example.git/ "), Some("owner/example"));
    assert_eq!(source_path("github.com/owner/repo/skills/fixture@refs/heads/main"), Some("owner/repo/skills/fixture@refs/heads/main"));
    for input in ["fixture", "https://example.invalid/owner/repo", "owner/repo@", "file:///private/project"] {
        assert_eq!(source_path(input), None);
    }
    let mut surface = Packages::default();
    let mut row = Project { available: true, packages: Some(vec![Package {
        module: "github.com/owner/example".into(), commit: "fixture-pin".into(), ..Default::default()
    }]), ..Default::default() };
    surface.seed("https://github.com/owner/example.git", false);
    surface.replace(Catalog { items: vec![CatalogItem {
        name: "Fixture package".into(), spec: Some("github.com/owner/example@fixture-pin".into()), ..Default::default()
    }], partial: false });
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], true); });
    // What the project already pins is not offered again.
    assert!(testing::find(&ui, Role::Button, "Install Fixture package").is_none());
    assert!(testing::find(&ui, Role::Button, "Install owner/example").is_some());
    surface.intent = Some(Intent::Catalog(0));
    assert!(surface.take(&row, &[]).is_none());
    surface.intent = Some(Intent::Source);
    assert!(matches!(surface.take(&row, &[]), Some(PackageAction::Install(spec)) if spec.as_ref() == "github.com/owner/example"));
    row.error = "Could not check pins".into();
    surface.intent = Some(Intent::Source);
    assert!(surface.take(&row, &[]).is_none());
}

#[test]
fn project_packages_review_an_exact_pin_and_preserve_mcp_arguments() {
    use pxui::{Role, doc, testing};
    let server = Server { name: "launcher".into(), source: "manifest".into(), ..Default::default() };
    let row = Project { available: true, mcp: Some(vec![server]), ..Default::default() };
    let mut packages = Packages::default();
    packages.intent = Some(Intent::EditServer(0));
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::ReadServer(name)) if name.as_ref() == "launcher"));
    packages.install_definition(ServerSpec {
        name: "launcher".into(), command: Some("fixture".into()), args: Some(vec!["one argument".into()]),
        ..Default::default()
    });
    let ui = doc::frames(2, &mut |ui| { packages.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Button, "Save").is_some());
    packages.intent = Some(Intent::SaveServer);
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::EditServer { previous, spec })
        if previous.as_ref() == "launcher" && spec.args.as_deref().unwrap()[0].as_ref() == "one argument"));
    packages.finish_edit();
    packages.draft_review = Some(Review {
        draft: Draft { id: "fixture-draft".into(), item: "github.com/example/package@exact".into(), node: "local".into(),
            directory: "/project".into(), reason: "Saved for review".into(), revision: None, pack_id: None },
        ready: true, folder_match: true, reason: "Ready".into(),
        diff: Some(drafts::Diff { add: vec!["github.com/example/package".into()], update: Vec::new(), remove: Vec::new(),
            preview_digest: Some("accepted".into()) }),
    });
    let ui = doc::frames(2, &mut |ui| { packages.draw_review(ui, true, None, None, &mut false); });
    assert!(testing::find(&ui, Role::Label, "github.com/example/package").is_some());
    assert!(testing::find(&ui, Role::CheckBox, "Restart affected agents after install").is_some());
    packages.intent = Some(Intent::ApplyDraft);
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::Draft(drafts::Action::Apply { review, restart: false }))
        if review.digest() == Some("accepted")));
}

#[test]
fn project_packages_tracks_browser_sign_in_for_the_selected_server() {
    use pxui::{Role, doc, testing};
    let server = Server { name: "Fixture MCP".into(), url: Some("https://fixture.invalid/mcp".into()), ..Default::default() };
    let row = Project { available: true, mcp: Some(vec![server.clone()]), ..Default::default() };
    let mut packages = Packages::default();
    packages.begin_login(server, McpLogin { login: "login-1".into(), authorize_url: "https://fixture.invalid/authorize".into() });
    let ui = doc::frames(2, &mut |ui| { packages.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Button, "Cancel sign-in").is_some());
    packages.login.as_mut().unwrap().2 = Instant::now();
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::CheckLogin(server, id)) if server.name.as_ref() == "Fixture MCP" && id.as_ref() == "login-1"));
    packages.finish_login(McpLoginState::Connected);
    assert!(packages.take(&row, &[]).is_none());
}

#[test]
fn project_packages_frame_gates_removal_and_mcp_when_offline() {
    use app_core::readers::project::packages::{Package, Server};
    use pxui::{Role, doc, testing};
    let mut surface = Packages::default();
    let mut row = Project {
        available: true,
        packages: Some(vec![Package {
            name: "Fixture".into(),
            module: "fixture/x".into(),
            url: "https://fixture.invalid/packages/x".into(),
            direct: true,
            ..Default::default()
        }]),
        mcp: Some(vec![Server {
            name: "MCP".into(),
            disabled: true,
            ..Default::default()
        }]),
        ..Default::default()
    };
    let ui = doc::frames(2, &mut |ui| {
        surface.draw(ui, &row, &[], true);
    });
    assert!(testing::find(&ui, Role::Button, "Remove Fixture").is_some());
    assert!(testing::find(&ui, Role::Toggle, "Use MCP").is_some());
    row.available = false;
    let ui = doc::frames(2, &mut |ui| {
        surface.draw(ui, &row, &[], true);
    });
    assert!(testing::find(&ui, Role::Label, "Fixture").is_some());
    assert!(testing::find(&ui, Role::Button, "Remove Fixture").is_none());
    assert!(testing::find(&ui, Role::Toggle, "Use MCP").is_none());
}

#[test]
fn project_packages_names_pending_change_before_discard() {
    use pxui::{Role, doc, testing};
    let row = Project { available: true, ..Default::default() };
    let mut packages = Packages {
        drafts: Some(vec![Draft { id: "pending".into(), item: "fixture package".into(), node: "local".into(),
            directory: "/project".into(), reason: "Saved for review".into(), revision: None, pack_id: None }]),
        discard_draft: Some("pending".into()), drafts_asked: true, ..Default::default()
    };
    let mut draw = |ui: &mut Ui| { packages.draw(ui, &row, &[], true); };
    let mut ui = doc::frames(2, &mut draw);
    assert!(testing::find(&ui, Role::Heading, "Discard the pending change for fixture package?").is_some());
    let confirm = testing::find(&ui, Role::Button, "Discard").unwrap();
    testing::click(&mut ui, f64::from(confirm.x + 5.0), f64::from(confirm.y + 5.0), &mut draw);
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::Draft(drafts::Action::Discard(id))) if id.as_ref() == "pending"));
}

#[test]
fn project_packages_restore_review_names_affected_sessions_and_keeps_restart_opt_in() {
    use app_core::client::ErrorKind;
    use pxui::{Role, doc, testing};
    let row = Project { available: true, ..Default::default() };
    let mut packages = Packages::default();
    packages.install_drafts(drafts::Reply::Review(Review {
        draft: Draft { id: "restore".into(), item: "Fixture pack".into(), node: "desk".into(), directory: "/project".into(),
            reason: "Saved for review".into(), revision: None, pack_id: Some("fixture".into()) },
        ready: true, folder_match: true, reason: "Ready".into(),
        diff: Some(drafts::Diff { add: Vec::new(), update: Vec::new(), remove: Vec::new(), preview_digest: Some("accepted".into()) }),
    }), &mut None);
    let sessions = [
        SessionRow { name: "Running chat".into(), directory: "/project".into(), running: true, transport: "acp".into(), ..Default::default() },
        SessionRow { name: "Stopped chat".into(), directory: "/project".into(), transport: "acp".into(), ..Default::default() },
    ];
    let error = Error::from(ErrorKind::Status(503));
    let mut retry = false;
    let mut draw = |ui: &mut Ui| { packages.draw_review(ui, true, Some(&sessions), Some(&error), &mut retry); };
    let mut ui = doc::frames(2, &mut draw);
    assert!(testing::find(&ui, Role::Label, "Running chat").is_some());
    assert!(testing::find(&ui, Role::Label, "Stopped chat").is_none());
    let request = testing::find(&ui, Role::Button, "Retry").unwrap();
    testing::click(&mut ui, f64::from(request.x + 5.0), f64::from(request.y + 5.0), &mut draw);
    let check = testing::find(&ui, Role::CheckBox, "Restart affected agents after restore").unwrap();
    testing::click(&mut ui, f64::from(check.x + 5.0), f64::from(check.y + 5.0), &mut draw);
    assert!(retry);
    packages.intent = Some(Intent::ApplyDraft);
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::Draft(drafts::Action::Apply { restart: true, .. }))));
}
