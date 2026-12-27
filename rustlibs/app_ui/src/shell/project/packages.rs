mod entry;
#[cfg(test)]
mod tests;
mod updates;
use entry::{Entry, Menu};
use app_core::readers::{project::packages::{Edit, Package, State}, global_packages::module_of};
use app_core::{client::Error, store::SessionRow};
use crate::catalog::{self, LoginPress, Logins, Pick, Search};
use app_core::readers::global_packages::{Change, GlobalsState, Item, Refused, EVERYWHERE, owner_name};
use app_core::readers::{
    project::drafts::{self, Draft, Review},
    project::packages::{CatalogItem, PackageAction, Server, ServerSpec},
    sessions::Project,
    system_panes::{Connection, McpLogin, McpLoginState},
};
use crate::kit::{self, CTL, META, S};
use pxui::ui::{Align, key_of};
use pxui::{MenuItem, Rect};
use pxui::{Button, Dialog, DialogButton, Label, Overlay, Segmented, TextField, Ui, ui::{Node, Segment}};

#[derive(Default)]
pub(super) struct Packages {
    pub search: Search,
    pub held: Option<Option<Project>>,
    order: Vec<Row>,
    menu: Menu,
    pub updates: updates::Updates,
    pub offline: bool,
    pub cached: bool,
    pub open_url: Option<Box<str>>,
    removed: Vec<Removed>,
    restoring: Option<i64>,
    deleting: Option<i64>,
    /// Installs under way or refused, in the order they were pressed.
    installs: Vec<Install>,
    sessions_loading: crate::LoadingRows,
    logins: Logins,
    signing: Option<Box<str>>,
    login_error: Option<(Box<str>, Box<str>)>,
    /// What this project loads from Settings, and its changes under way.
    pub globals: GlobalsState,
    /// The own row whose "Use elsewhere" list is open, and the word it hangs from.
    share: Option<(Own, Rect)>,
    /// Read the global packages again.
    pub read_globals: bool,
    /// Settings' Global packages was asked for.
    pub to_settings: bool,
    intent: Option<Intent>,
    remove: Option<Own>,
    editor: Option<ServerEditor>,
    drafts: Option<Vec<Draft>>,
    draft_review: Option<Review>,
    discard_draft: Option<Box<str>>,
    draft_changed: bool,
    draft_restart: bool,
    draft_notice: &'static str,
    drafts_asked: bool,
}

/// A package or server that has its row before the gateway has it.
#[derive(Clone, Copy)]
enum Row { Package(usize), Server(usize), Pending(usize), Removed(usize) }

struct Removed {
    key: i64,
    name: Box<str>,
    previous: Previous,
    undo: Option<Box<str>>,
    expired: bool,
    retry: Option<Refused>,
}

enum Previous { Package(Package), Server(Server) }

impl Previous {
    fn add(self, row: &mut Project) {
        match self {
            Self::Package(p) => {
                let packs = row.packages.get_or_insert_default();
                if !packs.iter().any(|other| other.direct && other.module.eq_ignore_ascii_case(&p.module)) { packs.push(p); }
            }
            Self::Server(s) => {
                let servers = row.mcp.get_or_insert_default();
                if !servers.iter().any(|other| other.name == s.name) { servers.push(s); }
            }
        }
    }
}

struct Install {
    name: Box<str>,
    pick: Pick,
    sent: bool,
    refused: Option<Refused>,
}

/// One of the project's own rows.
#[derive(Clone, Copy, PartialEq)]
enum Own {
    Package(usize),
    Server(usize),
}

#[derive(Clone, Copy)]
enum Intent {
    Enable(usize),
    SignIn(usize),
    UseLogin(usize, usize),
    Remove(Own),
    Undo(usize),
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
        self.signing = Some(server.name.clone());
        self.login_error = None;
        self.logins.begin(server, login);
    }

    pub fn refuse_login(&mut self, server: &Server, refused: &Refused) {
        self.signing = None;
        let reason = format!("Couldn't sign in to {}. {} {}", server.name, catalog::reason(refused), refused.error.trace.as_deref().unwrap_or(""));
        self.login_error = Some((server.name.clone(), reason.trim_end().into()));
    }

    pub fn finish_login(&mut self, status: McpLoginState) {
        if status != McpLoginState::Pending {
            self.login_error = self.signing.take().filter(|_| status == McpLoginState::Failed).map(|name| (name, "Sign-in didn’t finish".into()));
        }
        self.logins.finish(status);
    }

    pub fn failed(&mut self) {
        if self.signing.is_some() { self.finish_login(McpLoginState::Failed); }
        self.restoring = None;
        if let Some(key) = self.deleting.take() { self.removed.retain(|r| r.key != key); }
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

    fn install(&mut self, pick: Pick) {
        let name = match &pick {
            Pick::Spec(spec) => catalog::spec_name(spec).into(),
            Pick::Server(server) => server.name.clone(),
        };
        let same = |other: &Install| match (&pick, &other.pick) {
            (Pick::Spec(a), Pick::Spec(b)) => module_of(a).eq_ignore_ascii_case(module_of(b)),
            (Pick::Server(a), Pick::Server(b)) => a.name == b.name,
            _ => false,
        };
        if let Some(other) = self.installs.iter_mut().find(|other| same(other)) {
            if other.refused.take().is_some() { other.pick = pick; other.name = name; }
            return;
        }
        self.installs.push(Install { name, pick, sent: false, refused: None });
    }

    /// The next install to send; one at a time, since they write the same files.
    pub fn take_install(&mut self) -> Option<PackageAction> {
        if self.installing() || self.updates.updating() { return None; }
        let next = self.installs.iter_mut().find(|install| install.refused.is_none())?;
        next.sent = true;
        Some(match &next.pick {
            Pick::Spec(spec) => PackageAction::Install(spec.clone()),
            Pick::Server(server) => PackageAction::InstallServer(server.clone()),
        })
    }

    /// A successful write can outlive the connection that reads its result.
    pub fn show_install(&self, row: &mut Project) {
        let Some(install) = self.installs.iter().find(|i| i.sent) else { return; };
        let name = install.name.clone();
        match &install.pick {
            Pick::Spec(spec) => Previous::Package(Package { name, direct: true, module: module_of(spec).into(), ..Default::default() }),
            Pick::Server(s) => Previous::Server(Server { name, source: "manifest".into(), url: s.url.clone(), transport: s.transport.clone(), ..Default::default() }),
        }.add(row);
    }

    pub fn install_status(&mut self, row: Option<&Project>) {
        let Some(Pick::Spec(spec)) = self.installs.iter().find(|i| i.sent).map(|i| &i.pick) else { return; };
        if spec.contains('@') {
            self.updates.recheck(spec);
        } else if let Some(pack) = row.into_iter().flat_map(|r| r.packages.iter().flatten())
            .find(|p| p.direct && module_of(&p.module).eq_ignore_ascii_case(module_of(spec))) {
            self.updates.current(pack);
        }
    }

    pub fn installed(&mut self, refused: Option<Refused>) {
        let Some(at) = self.installs.iter().position(|install| install.sent) else { return; };
        let key = pick_key(&self.installs[at].pick);
        if let Some(index) = self.removed.iter().position(|r| r.key == key) {
            self.installs.remove(at);
            if refused.is_none() { self.removed.remove(index); }
            else { self.removed[index].retry = refused; }
            return;
        }
        if refused.is_none() { self.installs.remove(at); return; }
        (self.installs[at].sent, self.installs[at].refused) = (false, refused);
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        row: &Project,
        vault: &[Connection],
        enabled: bool,
    ) -> bool {
        let write = enabled && row.available && row.error.is_empty() && !self.offline;
        self.menu.offline = self.offline;
        let mut redraw = false;
        if !row.error.is_empty() { ui.label(&row.error, META.grow().wrap()); }
        if !self.offline {
            self.updates.summary(ui, row, !self.installs.is_empty(), !self.cached);
            let (found, again) = self.search.draw(ui, !self.cached && row.available && row.error.is_empty(), "", |item| {
                already_installed(row, &self.globals, &self.installs, item)
            });
            if let Some(found) = found {
                if let catalog::Found::TurnOn(i) = found {
                    if let Some(globals) = self.globals.shown() {
                        if let Some(place) = &globals.project { self.globals.change(globals.packages[i].switch(place)); }
                    }
                } else if let Some(pick) = self.search.pick(found) { self.install(pick); }
                self.search.clear();
            }
            redraw |= again;
        }
        if !self.offline { ui.row(Node::row().h_px(S[3]), |_| {}); }
        redraw |= self.draw_rows(ui, row, vault, write);
        redraw |= self.draw_share(ui, row);
        if enabled && !self.offline && !self.drafts_asked && !self.logins.busy() && self.intent.is_none() && self.search.is_empty() {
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
                        self.remove = row.mcp.iter().flatten().position(|server| server.name == editor.previous).map(Own::Server);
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

    pub fn removed(&mut self, edit: Edit, row: &mut Option<Project>) {
        let Some(key) = self.deleting.take() else { return; };
        if edit.project.is_some() { *row = edit.project; }
        else if let Some(row) = row {
            if let Some(packs) = row.packages.as_mut() { packs.retain(|p| package_key(&p.module) != key); }
            if let Some(servers) = row.mcp.as_mut() { servers.retain(|s| key_of(1, &s.name) != key); }
        }
        if let Some(r) = self.removed.iter_mut().find(|r| r.key == key) { r.undo = edit.undo; }
        self.removed.retain(|r| r.key != key || r.undo.is_some());
    }

    pub fn restored(&mut self, result: Result<Edit, Refused>, row: &mut Option<Project>) {
        let Some(key) = self.restoring.take() else { return; };
        match result {
            Ok(edit) => {
                let Some(index) = self.removed.iter().position(|r| r.key == key) else { return; };
                let removed = self.removed.remove(index);
                if edit.project.is_some() { *row = edit.project; }
                else if let Some(row) = row { removed.previous.add(row); }
            }
            Err(error) => if let Some(r) = self.removed.iter_mut().find(|r| r.key == key) {
                r.expired = error.error.kind == app_core::client::ErrorKind::Status(409);
                r.retry = Some(error);
            }
        }
    }

    pub fn installing(&self) -> bool { self.installs.iter().any(|install| install.sent) }

    fn draw_rows(&mut self, ui: &mut Ui, row: &Project, vault: &[Connection], write: bool) -> bool {
        let packs = row.packages.as_deref().unwrap_or_default();
        let servers = row.mcp.as_deref().unwrap_or_default();
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        let gone = |key| self.removed.iter().any(|r| r.key == key);
        order.extend(packs.iter().enumerate().filter(|(_, p)| p.direct && !gone(package_key(&p.module))).map(|(i, _)| Row::Package(i)));
        order.extend(servers.iter().enumerate().filter(|(_, s)| &*s.source != "global" && !gone(key_of(1, &s.name))).map(|(i, _)| Row::Server(i)));
        order.extend(self.installs.iter().enumerate().filter(|(_, install)| match &install.pick {
            Pick::Spec(spec) => !packs.iter().any(|p| p.direct && module_of(&p.module).eq_ignore_ascii_case(module_of(spec))),
            Pick::Server(server) => !servers.iter().any(|s| s.name == server.name),
        }).map(|(i, _)| Row::Pending(i)));
        order.extend(self.removed.iter().enumerate().filter(|(_, r)| !self.installs.iter().any(|i| pick_key(&i.pick) == r.key)).map(|(i, _)| Row::Removed(i)));
        let sort = |r: Row| match r {
            Row::Removed(i) => (matches!(self.removed[i].previous, Previous::Server(_)), &*self.removed[i].name),
            Row::Package(i) => (false, package_name(&packs[i])),
            Row::Server(i) => (true, &*servers[i].name),
            Row::Pending(i) => (matches!(self.installs[i].pick, Pick::Server(_)), &*self.installs[i].name),
        };
        order.sort_unstable_by(|a, b| {
            let ((sa, a), (sb, b)) = (sort(*a), sort(*b));
            sa.cmp(&sb).then_with(|| a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase())))
        });
        let mut redraw = false;
        let mut dismiss = None;
        for (index, &r) in order.iter().enumerate() {
            match r {
                Row::Removed(i) => {
                    let removed = &self.removed[i];
                    let verb = if removed.expired { "Install" } else { "Undo" };
                    let error = removed.retry.as_ref().map(|e| if removed.expired { "Undo expired" } else { catalog::reason(e) });
                    let entry = Entry { index, account: false, key: removed.key, name: &removed.name, value: "", dim: true, failed: error.is_some(), meta: error.unwrap_or("Removed") };
                    let (pressed, _) = entry.draw(ui, &mut self.menu, &[], |ui| {
                        if self.restoring == Some(removed.key) { return Some(entry::busy(ui, "Installing", &text!("Restoring {}", removed.name))); }
                        if self.offline { return None; }
                        if removed.undo.is_none() { return Some(entry::busy(ui, "Removing", &text!("Removing {}", removed.name))); }
                        Some(entry::word(ui, "state", verb, &text!("{verb} removing {}", removed.name)))
                    });
                    if pressed && write && self.restoring.is_none() {
                        if removed.expired {
                            match &removed.previous {
                                Previous::Server(s) if s.url.is_none() => self.search.seed(&s.name, true),
                                Previous::Server(s) => self.install(Pick::Server(ServerSpec { name: s.name.clone(), url: s.url.clone(), transport: s.transport.clone(), ..Default::default() })),
                                Previous::Package(p) => self.install(Pick::Spec(p.module.clone())),
                            }
                        }
                        else { self.intent = Some(Intent::Undo(i)); }
                        redraw = true;
                    }
                }
                Row::Pending(i) => {
                    let install = &mut self.installs[i];
                    let key = pick_key(&install.pick);
                    let failed = install.refused.is_some();
                    let meta = match &install.refused {
                        Some(error) => {
                            let source = match &install.pick { Pick::Spec(_) => "GitHub unreachable", Pick::Server(s) if s.url.is_none() => "Couldn’t run it", _ => "Server unreachable" };
                            let mut message = text!("Install failed. {}", reason(error, source));
                            if let Some(trace) = &error.error.trace { add_meta(&mut message, trace); }
                            message
                        }
                        None => match &install.pick {
                            Pick::Server(s) => text!("MCP server · {}", s.url.as_deref().and_then(host).unwrap_or("Command")),
                            Pick::Spec(spec) => {
                                let path = module_of(spec);
                                let kind = if path.contains("/skills/") { "Skill · " } else if path.contains("/plugins/") { "Plugin · " } else { "" };
                                text!("{kind}{}", short_source(path))
                            }
                        },
                    };
                    let entry = Entry { index, account: false, key, name: &install.name, meta: &meta, value: "", dim: false, failed };
                    let actions = [MenuItem::new("Retry"), MenuItem::new("Dismiss")];
                    let (retry, action) = entry.draw(ui, &mut self.menu, if failed && !self.offline {&actions} else {&[]}, |ui| {
                        if self.offline { return None; }
                        Some(if failed { entry::word(ui, "state", "Retry", &text!("Retry {}", install.name)) }
                            else { entry::busy(ui, "Installing", &text!("Installing {}", install.name)) })
                    });
                    if failed && (retry || action == Some(0)) { install.refused = None; redraw = true; }
                    if action == Some(1) { dismiss = Some(i); redraw = true; }
                }
                Row::Package(i) => {
                    let pack = &packs[i];
                    let name = package_name(pack);
                    let same = |item: &Item| item.same_module(&pack.module);
                    let mut meta = text!("{}{}{}", match &*pack.kind {"skill" => "Skill", "plugin" => "Plugin", kind => kind}, if pack.kind.is_empty() {""} else {" · "}, short_source(&pack.module));
                    if let Some(shared) = self.shared(&same) { add_meta(&mut meta, &shared); }
                    let offers = pack.module.starts_with("github.com/") && self.offers(&same);
                    let module = &pack.module;
                    let busy = self.updates.busy(module);
                    let next = self.updates.pin(pack).filter(|_| !self.offline);
                    let error = self.updates.error(module);
                    let latest = self.updates.latest(module);
                    let unknown = latest.map_or_else(|| self.updates.unchecked(), |p| p.state == State::Unknown);
                    let value = match next {
                        Some(pin) => text!("{} → {}", short(&pack.commit), short(pin)),
                        None => text!("{}", short(&pack.commit)),
                    };
                    if let Some(error) = error {
                        meta = if error.error.kind == app_core::client::ErrorKind::Status(409) { text!("Project pins changed") }
                            else { text!("Update failed. {}", reason(error, "GitHub unreachable")) };
                        if let Some(trace) = &error.error.trace { add_meta(&mut meta, trace); }
                    }
                    let label = if error.is_some() {"Retry"} else {"Update"};
                    let mut items = [MenuItem::new(""); 7];
                    let mut count = 0;
                    let mut add = |item| { let at = count; items[at] = item; count += 1; at };
                    let github = module.starts_with("github.com/") && valid_source(module);
                    let check = (github && self.updates.supported()).then(|| add(if let Some(pin) = next { MenuItem::new(label).shortcut(short(pin)) } else { MenuItem::new("Check for update") }));
                    let view = github.then(|| add(MenuItem::new(if next.is_some() {"View changes on GitHub"} else {"View on GitHub"})));
                    let copy = (!pack.commit.is_empty()).then(|| add(MenuItem::new("Copy commit").shortcut(short(&pack.commit))));
                    let share = offers.then(|| { add(MenuItem::new("")); add(MenuItem::new("Use elsewhere…")) });
                    if github || copy.is_some() || share.is_some() { add(MenuItem::new("")); }
                    let remove = add(MenuItem::new("Remove").danger());
                    let entry = Entry { index, account: false, key: package_key(module), name, meta: &meta, value: &value, dim: false, failed: error.is_some() };
                    let (pressed, action) = entry.draw(ui, &mut self.menu, if write && !busy {&items[..count]} else {&[]}, |ui| {
                        if self.offline || self.cached { return None; }
                        if busy { return Some(entry::busy(ui, "Updating", &text!("Updating {name}"))); }
                        if let Some(pin) = next { return Some(entry::word(ui, "state", label, &text!("{label} {name} to {}", short(pin)))); }
                        if unknown { entry::status(ui, "Not checked"); }
                        else if latest.is_some() { entry::status(ui, "Latest"); }
                        None
                    });
                    let mut update = pressed && !busy;
                    if action.is_some() {
                        if action == check {
                            if next.is_some() { update = true; } else { self.updates.check(true); }
                        } else if action == view {
                            let source = short_source(module);
                            self.open_url = Some(match next {
                                Some(pin) if pack.commit.bytes().all(|b| b.is_ascii_hexdigit()) => format!("https://github.com/{source}/compare/{}...{pin}", pack.commit),
                                _ => format!("https://github.com/{source}"),
                            }.into());
                        } else if action == copy { let _ = ui.request_clipboard_write(&pack.commit); }
                        else if action == share { self.share = Some((Own::Package(i), self.menu.anchor)); }
                        else if action == Some(remove) { self.intent = Some(Intent::Remove(Own::Package(i))); }
                        redraw = true;
                    }
                    if update { self.updates.start(std::iter::once(pack)); redraw = true; }
                }
                Row::Server(i) => {
                    let server = &servers[i];
                    let (name, on) = (&*server.name, !server.disabled);
                    let same = |item: &Item| item.same_server(name);
                    let mut meta = text!("MCP server");
                    if let Some(module) = &server.module { add_meta(&mut meta, &text!("from {}", catalog::spec_name(module))); }
                    else if let Some(host) = server.url.as_deref().and_then(host) { add_meta(&mut meta, host); }
                    if let Some(shared) = self.shared(&same) { add_meta(&mut meta, &shared); }
                    let mut accounts = vault.iter().filter(|c| server.url.is_some() && c.server == server.url);
                    let login = accounts.clone().find(|c| Some(&c.id) == server.login.as_ref()).or_else(|| accounts.next());
                    let error = self.login_error.as_ref().filter(|(who, _)| &**who == name);
                    let entry = Entry { index, account: write, key: key_of(1, name), name,
                        meta: error.map_or(&*meta, |(_, why)| &**why), value: login.filter(|_| on).map_or("", |c| &c.label), dim: !on, failed: error.is_some() };
                    let mut items = [MenuItem::new(""); 5];
                    let mut count = 0;
                    let mut add = |item| { let at = count; items[at] = item; count += 1; at };
                    add(MenuItem::new(if on { "Turn off" } else { "Turn on" }));
                    let account = login.map(|_| add(MenuItem::new("Account…")));
                    let edit = (&*server.source == "manifest").then(|| add(MenuItem::new("Edit…")));
                    let share = (&*server.source != "plugin" && self.offers(&same)).then(|| add(MenuItem::new("Use elsewhere…")));
                    let remove = (&*server.source == "manifest").then(|| add(MenuItem::new("Remove").danger()));
                    let signing = self.signing.as_deref() == Some(name);
                    let sign_in = on && server.url.is_some() && login.is_none();
                    let (pressed, action) = entry.draw(ui, &mut self.menu, if write && !signing {&items[..count]} else {&[]}, |ui| {
                        if signing { return Some(entry::busy(ui, "Signing in", "Cancel sign-in")); }
                        if !write { entry::status(ui, if on {"On"} else {"Off"}); return None; }
                        Some(if sign_in { entry::word(ui, "state", "Sign in", &text!("Sign in to {name}")) }
                            else { switch(ui, on, &text!("Use {name}")) })
                    });
                    if pressed && signing && self.logins.busy() {
                        self.logins = Logins::default();
                        self.signing = None;
                    } else if pressed && write && !signing {
                        if !sign_in { self.intent = Some(Intent::Enable(i)); }
                        else if self.signing.is_none() { self.intent = Some(Intent::SignIn(i)); }
                    }
                    if action.is_some() {
                        if action == Some(0) { self.intent = Some(Intent::Enable(i)); }
                        else if action == account { self.logins.open((i, self.menu.anchor)); }
                        else if action == edit { self.intent = Some(Intent::EditServer(i)); }
                        else if action == share { self.share = Some((Own::Server(i), self.menu.anchor)); }
                        else if action == remove { self.intent = Some(Intent::Remove(Own::Server(i))); }
                        redraw = true;
                    }
                }
            }
        }
        self.order = order;
        if let Some(i) = dismiss { self.installs.remove(i); self.search.seed("", true); }
        let (chosen, closed) = self.logins.menu(ui, |i| {
            let server = servers.get(i)?;
            Some((server.url.as_deref()?, server.login.as_deref()))
        }, vault);
        match chosen {
            Some(LoginPress::SignIn(i)) => self.intent = Some(Intent::SignIn(i)),
            Some(LoginPress::Use(i, j)) => self.intent = Some(Intent::UseLogin(i, j)),
            None => {}
        }
        redraw |= closed;
        if self.logins.busy() { ui.repaint_after(1.); }
        redraw
    }

    /// "also everywhere" on a project's own row that other projects load too.
    fn shared(&self, same: &dyn Fn(&Item) -> bool) -> Option<app_core::text::Text> {
        let item = self.globals.shown()?.packages.iter().find(|item| same(item) && !item.nowhere())?;
        Some(if item.everywhere() { "also everywhere".into() } else { text!("also {}", item.word()) })
    }

    /// Whether "Use elsewhere" has a choice left for a project's own row.
    fn offers(&self, same: &dyn Fn(&Item) -> bool) -> bool {
        self.globals.load_error.is_none() && self.globals.shown().is_some_and(|globals| {
            globals.project.is_some() && !globals.packages.iter().any(|item| same(item) && (item.everywhere() || item.id.is_empty()))
        })
    }

    /// The list under "Use elsewhere": Everywhere, then all the owner's projects.
    fn draw_share(&mut self, ui: &mut Ui, row: &Project) -> bool {
        let Some((own, anchor)) = self.share else { return false; };
        let Some(globals) = self.globals.shown() else { return false; };
        let owner = globals.project.as_ref().and_then(|place| place.owner.clone());
        // Named by what the row is, to find it among the global ones.
        let (name, module, server) = match own {
            Own::Package(i) => {
                let Some(pack) = row.packages.as_ref().and_then(|rows| rows.get(i)) else { self.share = None; return true; };
                let name = if pack.name.is_empty() { pack.module.rsplit('/').next().unwrap_or(&pack.module) } else { &pack.name };
                (Box::<str>::from(name), Some(pack), None)
            }
            Own::Server(i) => {
                let Some(server) = row.mcp.as_ref().and_then(|rows| rows.get(i)) else { self.share = None; return true; };
                (server.name.clone(), None, Some(server))
            }
        };
        let existing = globals.packages.iter().find(|item| match (module, server) {
            (Some(pack), _) => item.same_module(&pack.module),
            (_, Some(server)) => item.same_server(&server.name),
            _ => false,
        });
        let all = owner.as_deref().filter(|owner| !existing.is_some_and(|item| item.has(owner))).map(|owner| text!("All {} projects", owner_name(owner)));
        let items: Vec<_> = std::iter::once(MenuItem::new("Everywhere")).chain(all.as_ref().map(|all| MenuItem::new(all))).collect();
        let menu = kit::menu_under(ui, "use-elsewhere-menu", anchor, true, "Use elsewhere", &items);
        if let Some(chosen) = menu.chosen {
            let scope: Box<str> = if chosen == 0 { EVERYWHERE.into() } else { owner.clone().unwrap_or_else(|| EVERYWHERE.into()) };
            let change = match existing {
                Some(item) if &*scope == EVERYWHERE => item.set_everywhere(),
                Some(item) => Change::Scopes { id: item.id.clone(), set: vec![(scope, Some(true))] },
                None => Change::Add {
                    name, scope,
                    spec: module.map(|pack| format!("{}@{}", pack.module, pack.commit).into()),
                    server: server.map(|server| ServerSpec { name: server.name.clone(), url: server.url.clone(), transport: server.transport.clone(), ..Default::default() }),
                    directory: server.map(|_| row.directory.clone()),
                },
            };
            self.globals.change(change);
        }
        let closed = menu.chosen.is_some() || menu.dismissed;
        if closed { self.share = None; }
        closed
    }

    pub(super) fn has_globals(&self, row: Option<&Project>) -> bool {
        self.globals.load_error.is_some() || self.globals.shown().is_some_and(|globals| globals.project.as_ref().is_some_and(|place|
            globals.packages.iter().any(|item| item.offered(place) && !overridden(row, item))))
    }

    /// The global packages this project loads, under its own: On or Off here, the name, why it is here.
    pub(super) fn draw_globals(&mut self, ui: &mut Ui, row: Option<&Project>, write: bool) -> bool {
        let mut redraw = false;
        if let Some(error) = &self.globals.load_error {
            if error.kind == app_core::client::ErrorKind::NeedsUpdate {
                ui.label("Global packages · Needs update", *META);
            } else {
                ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
                    ui.label("Couldn't load global packages", META.color(kit::DANGER));
                    if write && kit::word(ui, "retry-globals", "Retry").clicked { self.read_globals = true; redraw = true; }
                });
            }
        }
        let write = write && self.globals.load_error.is_none();
        let mut switched = None;
        if let Some((globals, place)) = self.globals.shown().and_then(|globals| Some((globals, globals.project.as_ref()?))) {
            for (index, item) in globals.packages.iter().filter(|item| item.offered(place) && !overridden(row, item)).enumerate() {
                let on = item.loads(place);
                let entry = Entry { index, account: false, key: key_of(100, &item.id), name: &item.name, meta: &item.inherited(place), value: "", dim: !on, failed: false };
                let items = [MenuItem::new("Open Global packages")];
                let (pressed, action) = entry.draw(ui, &mut self.menu, if write { &items } else { &[] }, |ui| {
                    if !write || item.id.is_empty() { entry::status(ui, if on { "On" } else { "Off" }); return None; }
                    Some(switch(ui, on, &text!("Use {} in this project", item.name)))
                });
                if pressed { switched = Some(item.switch(place)); }
                if action.is_some() { self.to_settings = true; }
            }
        }
        if let Some(change) = switched { self.globals.change(change); redraw = true; }
        redraw | crate::catalog::refused(ui, &mut self.globals) | self.to_settings
    }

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

    pub fn take(&mut self, row: &Project, vault: &[Connection]) -> Option<PackageAction> {
        let Some(intent) = self.intent.take() else {
            if !row.available { return None; }
            let (server, login) = self.logins.poll()?;
            return Some(PackageAction::CheckLogin(server.clone(), login.into()));
        };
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
            Intent::Enable(i) => {
                let server = server(i)?;
                PackageAction::EnableServer(server.name.clone(), server.disabled)
            }
            Intent::SignIn(i) => {
                if self.signing.is_some() { return None; }
                let server = server(i)?;
                self.login_error = None;
                self.signing = Some(server.name.clone());
                PackageAction::Connect(server.clone())
            }
            Intent::UseLogin(i, j) => {
                PackageAction::Bind(server(i)?.clone(), vault.get(j)?.id.clone())
            }
            Intent::Undo(i) => {
                let removed = self.removed.get(i)?;
                self.restoring = Some(removed.key);
                PackageAction::Undo(removed.undo.clone()?)
            }
            Intent::Remove(what) => {
                let (name, key, previous, action) = match what {
                    Own::Package(i) => {
                        let pack = row.packages.as_ref()?.get(i)?;
                        (package_name(pack).into(), package_key(&pack.module), Previous::Package(pack.clone()), PackageAction::Remove(pack.module.clone()))
                    }
                    Own::Server(i) => {
                        let s = server(i)?;
                        (s.name.clone(), key_of(1, &s.name), Previous::Server(s.clone()), PackageAction::RemoveServer(s.name.clone()))
                    }
                };
                self.deleting = Some(key);
                self.removed.push(Removed { key, name, previous, undo: None, expired: false, retry: None });
                action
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

fn valid_source(module: &str) -> bool {
    let source = short_source(module);
    source.contains('/') && source.split('/').all(|part| !matches!(part, "" | "." | "..") && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
}

fn reason<'a>(refused: &'a Refused, fallback: &'a str) -> &'a str {
    if refused.message.is_empty() { fallback } else { catalog::reason(refused) }
}

fn add_meta(meta: &mut app_core::text::Text, word: &str) { meta.push_str(" · "); meta.push_str(word); }
fn pick_key(pick: &Pick) -> i64 { match pick { Pick::Server(server) => key_of(1, &server.name), Pick::Spec(spec) => package_key(spec) } }
fn package_key(module: &str) -> i64 { key_of(0, &app_core::text::Text::lowercase(module_of(module))) }
fn package_name(pack: &Package) -> &str { if pack.name.is_empty() { catalog::spec_name(&pack.module) } else { &pack.name } }
fn short(pin: &str) -> &str { pin.get(..7).unwrap_or(pin) }

fn overridden(row: Option<&Project>, item: &Item) -> bool {
    row.is_some_and(|row| row.mcp.iter().flatten().any(|server| server.source.as_ref() != "global" && item.same_server(&server.name))
        || row.packages.iter().flatten().any(|pack| item.same_module(&pack.module)))
}

/// On or Off, read as a switch.
fn switch(ui: &mut Ui, on: bool, name: &str) -> pxui::Response {
    let style = if on { kit::SMALL.weight(700) } else { kit::SMALL.color(kit::TEXT2) };
    let switch = kit::press(ui, "state", name, kit::FIT.h_px(*CTL).min_w(*CTL).align(Align::Center).justify(if kit::phone() { pxui::ui::Justify::End } else { pxui::ui::Justify::Start }), &pxui::Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
        ui.label(if on { "On" } else { "Off" }, style);
    });
    let states = pxui::A11yStates::CHECKABLE;
    ui.set_role(&switch.handle, pxui::Role::Toggle, if on { states.with(pxui::A11yStates::CHECKED) } else { states });
    switch
}

fn already_installed(row: &Project, globals: &GlobalsState, installs: &[Install], item: &CatalogItem) -> catalog::Availability {
    use catalog::Availability::*;
    let pending = || installs.iter().filter(|i| i.refused.is_none()).map(|i| &i.pick);
    if let Some(server) = &item.server {
        let own = || row.mcp.iter().flatten().filter(|s| s.source.as_ref() != "global");
        if server.url.is_some() && own().any(|s| s.url == server.url)
            || pending().any(|pick| matches!(pick, Pick::Server(s) if catalog::same_server(s, server))) { return Installed; }
        if own().any(|s| s.name.eq_ignore_ascii_case(&server.name))
            || pending().any(|pick| matches!(pick, Pick::Server(s) if s.name.eq_ignore_ascii_case(&server.name))) { return Taken; }
    } else if let Some(spec) = item.spec.as_deref() {
        let same = |other: &str| module_of(spec).eq_ignore_ascii_case(module_of(other));
        if row.packages.iter().flatten().any(|p| same(&p.module))
            || pending().any(|pick| matches!(pick, Pick::Spec(s) if same(s))) { return Installed; }
    }
    globals.shown().map_or(Install, |g| catalog::global_status(g, item, true))
}

/// Saved from a project's own skills: `library/<id>`.
fn short_source(module: &str) -> &str {
    if module.starts_with("library/") { "Library" } else { let path = module_of(module); path.splitn(3, '/').nth(2).map_or(path, |tail| &path[..path.len()-tail.len()-1]) }
}

fn host(url: &str) -> Option<&str> { url.split_once("://")?.1.split(['/', '?', '#']).next().filter(|host| !host.is_empty()) }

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
fn project_install_holds_refresh_until_the_reply() {
    use app_core::{readers::project::packages::PackageReply, snapshot::{ProjectData, ProjectPart}, store::Store};
    use pxui::{testing, Role};
    let mut page = super::ProjectPage::fixture();
    page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
    page.perf_fixture(super::Section::Packages);
    let target = page.target.clone().unwrap();
    let mut project = page.details.row.clone().unwrap();
    let server = Server { name: "Aquifer".into(), url: Some("https://fixture.invalid/mcp".into()), ..Default::default() };
    project.mcp.as_mut().unwrap().push(server.clone());
    page.packages.install(Pick::Server(ServerSpec { name: server.name, url: server.url, ..Default::default() }));
    page.packages.take_install().unwrap();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut draw = |page: &mut super::ProjectPage| {
        ui.frame(&pxui::FrameIn::new(1264., 900.), &mut |ui| { page.draw(ui, &Store::default()); }).unwrap();
        assert_eq!(ui.a11y_nodes().iter().filter(|n| n.is_role(Role::Label) && ui.a11y_name_of(n) == "Aquifer").count(), 1);
        testing::find(&ui, Role::Label, "Aquifer").unwrap()
    };
    let before = draw(&mut page);
    page.finish_part(&target, ProjectPart::Row, Ok(ProjectData::Row(Some(project.clone()))));
    assert_eq!(before, draw(&mut page));
    assert!(page.details.row.as_ref().unwrap().mcp != project.mcp);
    page.replace(&target, super::Reply::Package(PackageReply::Installed(Ok(Some(project)))));
    assert_eq!(before, draw(&mut page));
    assert!(page.packages.installs.is_empty());

    page.packages.install(Pick::Spec("github.com/example/extra".into()));
    page.packages.take_install().unwrap();
    let stale = page.details.row.clone();
    page.finish_part(&target, ProjectPart::Row, Ok(ProjectData::Row(stale)));
    page.replace(&target, super::Reply::Package(PackageReply::Installed(Ok(None))));
    assert!(page.details.row.unwrap().packages.unwrap().iter().any(|p| &*p.name == "extra"));
    assert!(page.packages.installs.is_empty() && page.reload);
}

#[test]
fn project_packages_search_floats_and_turns_on_a_global_result() {
    use app_core::readers::{global_packages::{Globals, Place}, project::packages::{Catalog, Package}};
    use pxui::{Event, KeyCode, Role, doc, testing};
    let mut surface = Packages::default();
    surface.globals.loaded(Ok(Globals {
        project: Some(Place { key: "here".into(), owner: None }), owners: vec![],
        packages: vec![Item { id: "g".into(), name: "impeccable".into(), spec: "owner/impeccable".into(),
            scopes: [(EVERYWHERE.into(), true), ("here".into(), false)].into(), ..Default::default() }],
    }));
    let row = Project { available: true, packages: Some(vec![Package { direct: true, name: "own".into(),
        module: "github.com/owner/own".into(), ..Default::default() }]), ..Default::default() };
    let draw = |ui: &mut Ui, surface: &mut Packages| { surface.draw(ui, &row, &[], true); };
    surface.search.seed("", true);
    let mut ui = doc::frames(2, &mut |ui| draw(ui, &mut surface));
    let saved = testing::find(&ui, Role::Label, "own").unwrap();
    let item = |name: &str| CatalogItem { name: name.into(), spec: Some(format!("github.com/OWNER/{name}@pin").into()), ..Default::default() };
    surface.search.merge(Ok(Catalog { items: vec![item("impeccable")], partial: false }));
    testing::frame(&mut ui, &[Event { kind: Event::TEXT_INPUT, text: pxui::Str::from("imp"), ..Default::default() }], &mut |ui| draw(ui, &mut surface));
    assert_eq!(testing::find(&ui, Role::Label, "own"), Some(saved));
    let first = testing::find(&ui, Role::Button, "Turn on impeccable").unwrap();
    surface.search.merge(Ok(Catalog { items: vec![item("imprint")], partial: false }));
    let mut build = |ui: &mut Ui| draw(ui, &mut surface);
    testing::frame(&mut ui, &[], &mut build);
    assert_eq!(testing::find(&ui, Role::Label, "own"), Some(saved));
    assert_eq!(testing::find(&ui, Role::Button, "Turn on impeccable"), Some(first));
    testing::key(&mut ui, KeyCode::Escape, &mut build);
    assert_eq!(testing::find(&ui, Role::Label, "own"), Some(saved));
    assert!(testing::find(&ui, Role::Button, "Turn on impeccable").is_none());
    for key in [KeyCode::ArrowDown, KeyCode::ArrowDown, KeyCode::ArrowUp, KeyCode::Enter] {
        testing::key(&mut ui, key, &mut build);
    }
    assert!(surface.take_install().is_none());
    assert!(matches!(surface.globals.take(), Some(Change::Scopes { id, .. }) if &*id == "g"));
    surface.search.seed("imp", true);
    testing::frame(&mut ui, &[], &mut |ui| draw(ui, &mut surface));
    assert!(testing::find(&ui, Role::Label, "Global").is_some());
}

#[test]
fn project_packages_search_refuses_taken_names_without_guessing_a_command() {
    use pxui::{doc, testing, Role};
    let mut surface = Packages::default();
    let row = Project { available: true, mcp: Some(vec![
        Server { name: "tools".into(), source: "manifest".into(), ..Default::default() },
        Server { name: "renamed".into(), url: Some("https://api.alpha.dev/mcp".into()), ..Default::default() },
    ]), ..Default::default() };
    for (query, expected) in [("npx -y TOOLS", "A server with this name exists. Choose another name."),
        ("https://api.alpha.dev/mcp", "Installed"), ("https://api.alpha.dev/other", "Install"), ("https://api.beta.dev/mcp", "Install")] {
        surface.search.seed(query, true);
        let ui = doc::frames(3, &mut |ui| { surface.draw(ui, &row, &[], true); });
        assert!(testing::find(&ui, Role::Label, expected).is_some(), "{expected}");
    }
}

#[test]
fn project_packages_accepts_github_sources_and_prevents_reinstalling_the_same_pin() {
    use app_core::readers::project::packages::{Catalog, Package};
    use crate::catalog::source_path;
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
    surface.search.seed("https://github.com/owner/example.git", false);
    surface.search.merge(Ok(Catalog { items: vec![CatalogItem {
        name: "Fixture package".into(), spec: Some("github.com/owner/example@fixture-pin".into()), ..Default::default()
    }], partial: false }));
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], true); });
    // What the project already pins is not offered again.
    assert!(testing::find(&ui, Role::Button, "Install Fixture package").is_none());
    assert!(testing::find(&ui, Role::Label, "Installed").is_some());
    row.error = "Could not check pins".into();
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Button, "Install Fixture package").is_none());
}

#[test]
fn an_install_has_its_row_at_once_waits_for_no_other_request_and_says_why_it_was_refused() {
    use app_core::client::ErrorKind;
    use pxui::{Role, doc, testing};
    let row = Project { available: true, ..Default::default() };
    let mut surface = Packages::default();
    surface.search.seed("https://github.com/owner/repo/tree/dev/skills/lean-stack", false);
    // The page is busy with another request.
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], false); });
    assert!(testing::find(&ui, Role::Button, "Install lean-stack").is_some());
    let pick = surface.search.pick(catalog::Found::Source).unwrap();
    surface.install(pick);
    surface.install(Pick::Spec("github.com/owner/second".into()));
    surface.search.clear();
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], false); });
    assert!(testing::find(&ui, Role::Label, "lean-stack").is_some() && testing::find(&ui, Role::Label, "Installing").is_some());
    assert!(matches!(surface.take_install(), Some(PackageAction::Install(spec)) if &*spec == "github.com/owner/repo/skills/lean-stack@dev"));
    assert!(surface.take_install().is_none(), "one at a time");
    surface.installed(Some(Refused { error: ErrorKind::Status(400).into(), message: "There is no skill.".into() }));
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Label, "Install failed. There is no skill.").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry lean-stack").is_some());
    assert!(matches!(surface.take_install(), Some(PackageAction::Install(spec)) if &*spec == "github.com/owner/second"));
    surface.installed(None);
    assert_eq!(surface.installs.len(), 1);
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
    assert!(testing::find(&ui, Role::Label, "Signing in").is_some());
    packages.logins.make_due();
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::CheckLogin(server, id)) if server.name.as_ref() == "Fixture MCP" && id.as_ref() == "login-1"));
    packages.finish_login(McpLoginState::Connected);
    assert!(packages.take(&row, &[]).is_none());
    packages.intent = Some(Intent::SignIn(0));
    packages.take(&row, &[]).unwrap();
    packages.finish_login(McpLoginState::Failed);
    let failed = doc::frames(2, &mut |ui| { packages.draw(ui, &row, &[], true); });
    assert_eq!(testing::find(&ui, Role::Label, "Fixture MCP"), testing::find(&failed, Role::Label, "Fixture MCP"));
    assert!(testing::find(&failed, Role::Label, "Sign-in didn’t finish").is_some());
}

#[test]
fn a_sign_in_the_gateway_refuses_says_why_on_the_page() {
    use pxui::{Role, doc, testing};
    let server = Server { name: "voices".into(), url: Some("https://fixture.invalid/mcp".into()), ..Default::default() };
    let row = Project { available: true, mcp: Some(vec![server.clone()]), ..Default::default() };
    let mut packages = Packages::default();
    packages.refuse_login(&server, &Refused { error: app_core::client::ErrorKind::Status(400).into(), message: "Add its client ID.".into() });
    let ui = doc::frames(2, &mut |ui| { packages.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Label, "Couldn't sign in to voices. Add its client ID.").is_some());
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
    assert!(testing::find(&ui, Role::Button, "More for Fixture").is_some());
    assert!(testing::find(&ui, Role::Toggle, "Use MCP").is_some());
    row.available = false;
    let ui = doc::frames(2, &mut |ui| {
        surface.draw(ui, &row, &[], true);
    });
    assert!(testing::find(&ui, Role::Label, "Fixture").is_some());
    assert!(testing::find(&ui, Role::Button, "More for Fixture").is_none());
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

#[test]
fn project_packages_inherit_global_rows_and_offer_own_rows_elsewhere() {
    use app_core::client::ErrorKind;
    use app_core::readers::global_packages::{Globals, Place, Refused};
    use app_core::readers::project::packages::Package;
    use pxui::{FrameIn, Role, testing};
    let global = |id: &str, name: &str, spec: &str, scope: &str| Item {
        id: id.into(), name: name.into(), kind: if spec.is_empty() { "mcp" } else { "plugin" }.into(), spec: spec.into(),
        server: spec.is_empty().then(|| ServerSpec { name: name.into(), url: Some("https://fixture.invalid/mcp".into()), ..Default::default() }),
        scopes: [(scope.into(), true)].into(), ..Default::default()
    };
    let loaded = |owner: Option<&str>| {
        let mut state = GlobalsState::default();
        state.loaded(Ok(Globals {
            packages: vec![global("g1", "linear", "", "*"), global("g2", "house", "owner/house", "github.com/acme"), global("g3", "own", "owner/own", "github.com/acme")],
            owners: Vec::new(),
            project: Some(Place { key: "github.com/acme/api".into(), owner: owner.map(Into::into) }),
        }));
        state
    };
    let row = Project {
        available: true, directory: "/work/api".into(),
        packages: Some(vec![Package { module: "github.com/owner/own".into(), commit: "1a2b".into(), direct: true, ..Default::default() }]),
        mcp: Some(vec![Server { name: "tools".into(), source: "manifest".into(), url: Some("https://tools.invalid/mcp".into()), ..Default::default() }]),
        ..Default::default()
    };
    let mut packages = Packages { globals: loaded(Some("github.com/acme")), drafts_asked: true, ..Default::default() };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = |ui: &mut Ui, packages: &mut Packages| { ui.frame(&FrameIn::new(900.0, 700.0), &mut |ui| { packages.draw(ui, &row, &[], true); packages.draw_globals(ui, Some(&row), true); }).unwrap(); };
    // `testing::click` draws a small frame; this keeps the page's size.
    let press = |ui: &mut Ui, packages: &mut Packages, role: Role, name: &str| {
        let at = testing::find(ui, role, name).unwrap_or_else(|| panic!("no {name}"));
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            let events = [pxui::Event { kind, x: f64::from(at.x + 5.0), y: f64::from(at.y + at.h / 2.0), ..Default::default() }];
            ui.frame(&FrameIn::new(900.0, 700.0).events(&events), &mut |ui| { packages.draw(ui, &row, &[], true); packages.draw_globals(ui, Some(&row), true); }).unwrap();
        }
        frame(ui, packages);
    };
    for _ in 0..2 { frame(&mut ui, &mut packages); }
    // The owner's and everywhere's items are inherited; the project's own module hides the global one.
    assert!(testing::find(&ui, Role::Label, "MCP server · everywhere").is_some());
    assert!(testing::find(&ui, Role::Label, "Plugin · all acme projects").is_some());
    assert!(testing::find(&ui, Role::Toggle, "Use own in this project").is_none());
    assert!(testing::find(&ui, Role::Label, "1a2b · owner/own · also acme").is_some());
    press(&mut ui, &mut packages, Role::Toggle, "Use linear in this project");
    assert!(matches!(packages.globals.take(), Some(Change::Scopes { id, set })
        if id.as_ref() == "g1" && set == [("github.com/acme/api".into(), Some(false))]));
    packages.globals.finish(Ok(None));
    frame(&mut ui, &mut packages);
    assert!(testing::find(&ui, Role::Toggle, "Use linear in this project").is_some(), "an off row stays to be turned on");

    press(&mut ui, &mut packages, Role::Button, "More for tools");
    press(&mut ui, &mut packages, Role::MenuItem, "Use elsewhere…");
    assert!(testing::find(&ui, Role::MenuItem, "Everywhere").is_some());
    press(&mut ui, &mut packages, Role::MenuItem, "All acme projects");
    assert!(matches!(packages.globals.take(), Some(Change::Add { name, scope, directory: Some(directory), .. })
        if name.as_ref() == "tools" && scope.as_ref() == "github.com/acme" && directory.as_ref() == "/work/api"));
    packages.globals.finish(Err(Refused { error: ErrorKind::Status(400).into(), message: "Env TOKEN holds a secret.".into() }));
    frame(&mut ui, &mut packages);
    assert!(testing::find(&ui, Role::Label, "Couldn't change tools. Env TOKEN holds a secret.").is_some());
    press(&mut ui, &mut packages, Role::Button, "Retry");
    assert!(packages.globals.take().is_some());
    packages.globals.finish(Ok(None));
    frame(&mut ui, &mut packages);
    assert!(testing::find(&ui, Role::Label, "MCP server · tools.invalid · also acme").is_some());

    // A folder without a remote has only Everywhere.
    packages.globals = loaded(None);
    frame(&mut ui, &mut packages);
    press(&mut ui, &mut packages, Role::Button, "More for tools");
    press(&mut ui, &mut packages, Role::MenuItem, "Use elsewhere…");
    assert!(testing::find(&ui, Role::MenuItem, "Everywhere").is_some());
    assert!(testing::find(&ui, Role::MenuItem, "All acme projects").is_none());
    packages.share = None;

    packages.globals.loaded(Err(ErrorKind::Unreachable.into()));
    frame(&mut ui, &mut packages);
    assert!(testing::find(&ui, Role::Label, "Couldn't load global packages").is_some());
    assert!(testing::find(&ui, Role::Toggle, "Use linear in this project").is_none());
    assert!(testing::find(&ui, Role::Button, "Use tools elsewhere").is_none());
    packages.globals.loaded(Err(ErrorKind::NeedsUpdate.into()));
    frame(&mut ui, &mut packages);
    assert!(testing::find(&ui, Role::Label, "Global packages · Needs update").is_some());
}
