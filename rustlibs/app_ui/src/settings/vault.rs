//! Everything stored for agents: the web's `vault-agents.tsx`, `connections-pane.tsx` and `vault-secrets.tsx`.
use app_core::text::Text;
use super::*;
use app_core::readers::{project::valid_env_name, system_panes::{can_share_with_agents, SecretKind, AGENT_APPROVAL}};
use pxui::ui::{Align, Size};

/// One agent's sign-in, shared with every machine.
pub struct SharedAgent {
    pub harness: Box<str>,
    pub state: SharedSignInState,
    /// Where Sign out runs.
    pub target: AgentTarget,
    pub machine: Box<str>,
    /// How long it lasts, near its end.
    pub expires: Option<Box<str>>,
}

pub struct Connection {
    pub id: Box<str>,
    pub label: Box<str>,
    pub kind: ConnectionKind,
    pub status: Box<str>,
    /// The server's short name, from its address.
    pub server: Option<Box<str>>,
    pub address: Option<Box<str>>,
    pub names: Vec<Box<str>>,
    pub approvals: Vec<Box<str>>,
    /// The first of several logins for one server.
    pub default: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    Oauth,
    Header,
    Env,
}

/// A remote server a project installed.
pub struct Installed {
    pub name: Box<str>,
    pub address: Box<str>,
    pub modules: Vec<Box<str>>,
}

const AGENTS: [&str; 6] = ["claude", "codex", "cursor", "grok", "opencode", "agy"];

pub(super) fn harness_name(harness: &str) -> &str {
    match harness {
        "claude" => "Claude",
        "codex" => "Codex",
        "cursor" | "agent" => "Cursor CLI",
        "grok" => "Grok",
        "opencode" => "OpenCode",
        "omp" => "Oh My Pi",
        "agy" => "Antigravity",
        other => other,
    }
}

fn module_name(module: &str) -> &str { if module == AGENT_APPROVAL { "agent access" } else { module.rsplit('/').next().unwrap_or(module) } }

impl Connection {
    fn problem(&self) -> bool { self.kind == ConnectionKind::Oauth && self.status.as_ref() == "needs_login" }
    fn shared(&self) -> bool { self.approvals.iter().any(|module| module.as_ref() == AGENT_APPROVAL) }
}

/// The line under a connection's name.
impl fmt::Display for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(server) = &self.server { write!(f, "{server} · ")?; }
        match self.kind {
            ConnectionKind::Env => write!(f, "{} · {}", Joined(&self.names, ""), if self.shared() { "MCP servers · agents" } else { "MCP servers" })?,
            ConnectionKind::Header => f.write_str("token header")?,
            ConnectionKind::Oauth => f.write_str(if self.problem() { "needs sign-in" } else { "signed in" })?,
        }
        if self.default { f.write_str(" · default")?; }
        for (index, module) in self.approvals.iter().filter(|module| module.as_ref() != AGENT_APPROVAL).enumerate() {
            write!(f, "{}{}", if index == 0 { " · used by " } else { ", " }, module_name(module))?;
        }
        Ok(())
    }
}

#[derive(Clone)]
enum Item { SignInAgain, SignOut, Reconnect, Rename, Replace, Give, Revoke(Box<str>), Separator, Remove }

fn space(ui: &mut Ui, h: f32) { if h > 0.0 { ui.row(Node::row().h_px(h), |_| {}); } }

impl Settings {
    fn signable(&self) -> impl Iterator<Item = &'static str> + '_ {
        AGENTS.into_iter().filter(|harness| !self.shared().iter().any(|row| row.harness.as_ref() == *harness && row.visible()))
    }

    fn shared(&self) -> &[SharedAgent] { self.shared_agents.as_ref().and_then(|rows| rows.as_ref().ok()).map_or(&[], Vec::as_slice) }

    pub(super) fn draw_vault(&mut self, ui: &mut Ui, ledger: Ledger, query: &SystemQuery, next: &mut Option<Route>) -> Handle {
        let rows = |result: Option<bool>| result.unwrap_or(false);
        let agents = self.shared_agents.as_ref().is_some_and(|rows| rows.is_err()) || self.shared().iter().any(|row| row.visible());
        let git = rows(self.panes.git.as_ref().map(|rows| rows.as_ref().map_or(true, |rows| !rows.is_empty())));
        let installed = self.panes.unsigned().next().is_some();
        let stored = rows(self.panes.connections.as_ref().map(|rows| rows.as_ref().map_or(true, |rows| !rows.is_empty())));
        let connections = stored || installed || self.panes.connecting() || query.callback.is_some() || query.oauth_login.is_some();
        let headed = [agents, git, connections].iter().filter(|on| **on).count() > 1;
        let first = if headed { First::Heading } else if agents || git || connections { First::Word } else { First::Text };
        // Each part after the first brings 12 px over it, held or not; what comes before the first line moves a wide group's title too.
        let lead = if agents { 0.0 } else if git { S[4] } else { 2.0 * S[4] };
        if ledger.wide { space(ui, lead); }
        let mut add = None;
        let mut body = |ui: &mut Ui| {
            let mut over = if ledger.wide { -lead - S[4] } else { -S[4] };
            let mut part = |ui: &mut Ui, title: &str, on: bool| {
                over += S[4];
                if on { space(ui, std::mem::take(&mut over)); }
                if on && headed { ledger.part(ui, title); }
            };
            part(ui, "Agent sign-ins", agents);
            self.draw_agents(ui, ledger);
            part(ui, "Git identities", git);
            self.draw_git(ui, ledger);
            part(ui, "Connections and secrets", connections);
            self.draw_connections(ui, ledger, query, next);
            if !connections { space(ui, over); }
            let ready = self.shared_agents.is_some() && self.panes.git.is_some() && self.panes.connections.is_some();
            if ready && !agents && !git && !connections { ledger.row(ui, "nothing", "Nothing stored", None, Slot::None, ""); }
        };
        let head = ledger.group(ui, "Vault", first, |ui| {
            let press = kit::word(ui, "vault-add", "Add");
            if press.clicked { add = Some(ui.rect(&press.handle)); }
        }, &mut body);
        if let Some(at) = add { self.open.menu = Some((Menu::Add, at)); }
        head
    }

    fn draw_agents(&mut self, ui: &mut Ui, ledger: Ledger) {
        let rows = match &self.shared_agents {
            None => return,
            Some(Err(error)) if error.kind == ErrorKind::NeedsUpdate => { ledger.row(ui, "agents-update", "Agent sign-ins need an update of this machine.", None, Slot::None, ""); return; }
            Some(Err(error)) if error.kind == ErrorKind::Status(403) => { ledger.row(ui, "agents-owner", "Only the gateway owner can see agent sign-ins.", None, Slot::None, ""); return; }
            Some(Err(error)) => {
                if ledger::load_error(ui, "agent sign-ins", error) { self.action = Some(Action::CheckAgents); }
                return;
            }
            Some(Ok(rows)) => rows,
        };
        let mut again = None;
        for row in rows.iter().filter(|row| row.visible()) {
            ui.id(pxui::ui::key_of(0, &row.harness), |ui| {
                let note = Lasts(row.expires.as_deref());
                let (note, action): (&dyn fmt::Display, _) = if row.state == SharedSignInState::Expired {
                    (&"Needs sign-in", Slot::Shown("Sign in again"))
                } else {
                    (&note, Slot::Hover("Sign in again"))
                };
                let hit = ledger.row(ui, "agent", harness_name(&row.harness), Some(note), action, "actions");
                if hit.word { again = Some(row.harness.clone()); }
                if let Some(at) = hit.more { self.open.menu = Some((Menu::Agent(row.harness.clone()), at)); }
            });
        }
        if let Some(harness) = again { self.start_sign_in(harness); }
    }

    fn draw_connections(&mut self, ui: &mut Ui, ledger: Ledger, query: &SystemQuery, next: &mut Option<Route>) {
        if self.panes.draw_connection_return(ui, query.oauth_login.as_deref(), query.callback.as_deref()) {
            *next = Some(Route::System { query: SystemQuery { callback: None, oauth_login: None, connection: None, ..query.clone() }, anchor: Some("vault".into()) });
        }
        if let Some(action) = self.panes.draw_attempt(ui) { self.action = Some(Action::Pane(action)); }
        let mut oauth = false;
        for server in self.panes.unsigned() {
            ui.id(pxui::ui::key_of(1, &server.address), |ui| {
                let host = server.address.split('/').nth(2).unwrap_or(&server.address);
                if ledger.item(ui, "installed", &server.name, Some(&format_args!("not signed in · {host}")), Slot::Shown("Sign in"), "").word {
                    self.action = Some(Action::Pane(connect(&server.address, &server.name, &server.modules)));
                }
            });
        }
        match &self.panes.connections {
            None => {}
            Some(Err(error)) => if ledger::load_error(ui, "MCP connections", error) { self.action = Some(Action::Read); },
            Some(Ok(rows)) => for row in rows {
                oauth |= row.kind == ConnectionKind::Oauth;
                ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                    let slot = match row.kind {
                        ConnectionKind::Oauth if row.problem() => Slot::Shown("Reconnect"),
                        ConnectionKind::Oauth => Slot::Hover("Reconnect"),
                        ConnectionKind::Env => Slot::Hover("Replace values"),
                        ConnectionKind::Header => Slot::Empty,
                    };
                    let hit = ledger.item(ui, "connection", &row.label, Some(row), slot, "actions");
                    if hit.word {
                        if row.kind == ConnectionKind::Env { self.open.sheet(Sheet::Secret(SecretForm::replace(row))); }
                        else if let Some(address) = &row.address { self.action = Some(Action::Pane(connect(address, &row.label, &[]))); }
                    }
                    if let Some(at) = hit.more { self.open.menu = Some((Menu::Connection(row.id.clone()), at)); }
                });
            },
        }
        if oauth {
            let press = kit::word(ui, "mcp-logins", "MCP logins…");
            if press.clicked { self.open.menu = Some((Menu::Logins, ui.rect(&press.handle))); }
        }
    }

    pub(super) fn vault_menu(&mut self, ui: &mut Ui, kind: &Menu, at: Rect) -> bool {
        let (result, chosen) = match kind {
            Menu::Add => {
                let signable: Vec<_> = self.signable().collect();
                let sign_in: Vec<_> = signable.iter().map(|harness| format!("Sign in to {}…", harness_name(harness))).collect();
                let mut items = ["Connection…", "Secret…", "Git identity…", "Git identities from machines…"].map(MenuItem::new).to_vec();
                if !sign_in.is_empty() { items.push(MenuItem::new("")); }
                items.extend(sign_in.iter().map(|text| MenuItem::new(text)));
                let result = kit::menu_grouped(ui, "add-menu", at, phone(), "Add", &items, S[1]);
                match result.chosen {
                    Some(0) => self.open.sheet(Sheet::Connection(ConnectionForm::default())),
                    Some(1) => self.open.sheet(Sheet::Secret(SecretForm::new())),
                    Some(2) => { self.login = None; self.open.sheet(Sheet::Identity(git::IdentityForm::new())); }
                    Some(3) => self.start_import(),
                    Some(index) => if let Some(harness) = index.checked_sub(5).and_then(|index| signable.get(index)) { self.start_sign_in((*harness).into()); },
                    None => {}
                }
                (result, None)
            }
            Menu::Logins => {
                let result = kit::menu_grouped(ui, "logins-menu", at, true, "MCP logins", &[MenuItem::new("Sign out of all OAuth logins…").danger()], S[1]);
                if result.chosen.is_some() {
                    self.open.ask = Some(Ask {
                        title: "Sign out of all MCP logins?".into(),
                        body: "Sign out of this account’s OAuth logins on every machine and revoke their tokens where the provider supports it. Use this after removing a machine, which keeps the logins it received. Rotate token headers and variables at their providers.".into(),
                        action: "Sign out everywhere", danger: true, remove_key: None, then: Action::Pane(PaneAction::RevokeLogins),
                    });
                }
                (result, None)
            }
            Menu::Agent(harness) => {
                let sign_out = self.agents.as_ref().and_then(|agents| agents.iter().find(|agent| agent.harness == *harness)).is_none_or(|agent| agent.sign_out);
                let mut items = vec![(Item::SignInAgain, "Sign in again…".to_owned())];
                if sign_out { items.push((Item::SignOut, "Sign out…".into())); }
                choose(ui, at, harness_name(harness), items, S[1])
            }
            Menu::Connection(id) => {
                let Some(row) = self.panes.connection(id) else { return false };
                let mut items = Vec::new();
                if row.kind == ConnectionKind::Oauth { items.push((Item::Reconnect, "Reconnect…".to_owned())); }
                items.push((Item::Rename, "Rename…".into()));
                if row.kind == ConnectionKind::Env {
                    items.push((Item::Replace, "Replace values…".into()));
                    if !row.shared() { items.push((Item::Give, "Give to agents…".into())); }
                }
                if !row.approvals.is_empty() { items.push((Item::Separator, String::new())); }
                items.extend(row.approvals.iter().map(|module| (Item::Revoke(module.clone()), format!("Revoke {}…", module_name(module)))));
                items.extend([(Item::Separator, String::new()), (Item::Remove, "Remove…".into())]);
                choose(ui, at, &row.label, items, 14.0)
            }
            _ => return false,
        };
        if let Some(item) = chosen {
            match kind {
                Menu::Agent(harness) => self.agent_item(harness, &item),
                Menu::Connection(id) => self.connection_item(id, item),
                _ => {}
            }
        }
        if result.chosen.is_some() { ui.request_frame(); }
        result.chosen.is_none() && !result.dismissed
    }

    fn agent_item(&mut self, harness: &str, item: &Item) {
        if matches!(item, Item::SignInAgain) { return self.start_sign_in(harness.into()); }
        let Some(row) = self.shared().iter().find(|row| row.harness.as_ref() == harness) else { return };
        let (name, machine) = (harness_name(harness), &row.machine);
        self.open.ask = Some(Ask {
            title: format!("Sign {name} out on {machine}?"),
            body: format!("Signs {name} out on {machine} and stops future sharing from this machine. Enrolled peers keep their own copy until signed out there. Running chats keep their session until they stop."),
            action: "Sign out", danger: true, remove_key: None, then: Action::AgentSignOut(row.target.clone()),
        });
    }

    fn connection_item(&mut self, id: &str, item: Item) {
        let Some(row) = self.panes.connection(id) else { return };
        let (id, label) = (row.id.clone(), &row.label);
        let approval = |module: &str, grant| Action::Pane(PaneAction::Approval { credential: id.clone(), module: module.into(), grant });
        let ask = |title: String, body: String, action, danger, then| Some(Ask { title, body, action, danger, remove_key: None, then });
        match item {
            Item::Reconnect => if let Some(address) = &row.address { self.action = Some(Action::Pane(connect(address, label, &[]))); },
            Item::Rename => { let was = label.clone(); self.open.sheet(Sheet::Rename { id, text: was.to_string(), was }); }
            Item::Replace => { let form = SecretForm::replace(row); self.open.sheet(Sheet::Secret(form)); }
            Item::Give => self.open.ask = ask(format!("Give {label} to agents?"),
                format!("Agent chats you start on any machine get {} in their environment. Running chats get it after a restart. Terminals never get it.", Joined(&row.names, "")), "Give to agents", false, approval(AGENT_APPROVAL, true)),
            Item::Revoke(module) => self.open.ask = ask(format!("Revoke {}?", module_name(&module)),
                if module.as_ref() == AGENT_APPROVAL { format!("Agents on every machine stop receiving {label} at their next start. Values they already printed are not erased.") }
                else { format!("Remove its approval to use {label} on every machine. You can approve it again the next time a project requests this login.") }, "Revoke approval", true, approval(&module, false)),
            Item::Remove => self.open.ask = ask(
                row.server.as_ref().map_or_else(|| format!("Remove “{label}”?"), |server| format!("Remove the {server} login “{label}”?")),
                if row.kind == ConnectionKind::Env { "Every machine stops receiving these variables at the next start. Copies already printed or replicated are not erased: rotate the values at their providers." }
                else if row.default { "CLIs on every machine lose this login at their next launch, and the next login becomes the default. A signed-in token is also revoked where the server supports it." }
                else { "CLIs on every machine lose this login at their next launch. A signed-in token is also revoked where the server supports it." }.into(),
                "Remove", true, Action::Pane(PaneAction::RemoveConnection(id.clone()))),
            Item::SignInAgain | Item::SignOut | Item::Separator => {}
        }
    }

    pub(super) fn connection_sheet(&mut self, ui: &mut Ui, form: &mut ConnectionForm) -> bool {
        ledger::sheet_head(ui, "Add connection", "Choose how agents on the mesh can use this server.");
        let address = form.address.trim().trim_end_matches('/').to_owned();
        let taken: Vec<_> = self.panes.connections.iter().flatten().flatten().filter(|row| !address.is_empty() && row.kind != ConnectionKind::Env && row.address.as_deref() == Some(&address)).map(|row| row.label.clone()).collect();
        let (mut enter, mut cancel, mut save, mut duplicate, mut filled, mut label) = (false, false, false, false, false, String::new());
        ui.column(Node::column().w(Size::Grow).gap(S[3]), |ui| {
            ui.column(Node::column().w(Size::Grow).gap(if phone() { S[5] } else { S[4] }), |ui| {
                let alias = match form.method { 2 => "Name used by local servers", 0 if !taken.is_empty() => "e.g. Client workspace", _ => "Defaults to the host" };
                enter |= ledger::form_field(ui, "alias", &mut form.label, &Field { name: "Alias", placeholder: alias, grab: self.open.fresh, ..Field::default() });
                if let Some(method) = kit::words(ui, "method", "Connection method", &["Sign in", "Token header", "Variable"], Some(form.method), *BODY) { form.method = method; }
                if form.method != 2 {
                    let hint = if self.panes.installed.is_empty() { "https://api.githubcopilot.com/mcp/" } else { "Pick an installed server or paste a URL" };
                    enter |= ledger::form_field(ui, "address", &mut form.address, &Field { name: "Server URL", placeholder: hint, ..Field::default() });
                    // The browser's datalist: once the field is used, the installed servers that match what is typed.
                    form.listed |= ui.box_of_key("address").is_some_and(|field| ui.focused(&field));
                    if form.listed && !self.panes.installed.iter().any(|server| *server.address == *form.address) {
                        let mut picked = None;
                        for server in self.panes.installed.iter().filter(|server| server.address.contains(form.address.trim())) {
                            if kit::quiet(ui, pxui::ui::key_of(2, &server.address), &server.address).clicked { picked = Some(server.address.to_string()); }
                        }
                        form.address = picked.unwrap_or(std::mem::take(&mut form.address));
                    }
                }
                match form.method {
                    0 => {
                        // Its parts are 6 px apart, and the summary keeps that space under it when closed.
                        ui.column(Node::column().w(Size::Grow).gap(S[2]).padding(Edges::ZERO.b(if form.advanced { 0.0 } else { S[2] })), |ui| {
                            if ledger::disclosure(ui, "advanced", "Advanced OAuth settings", form.advanced) { form.advanced = !form.advanced; }
                            if form.advanced {
                                enter |= ledger::form_field(ui, "client", &mut form.client_id, &Field { name: "Client ID", placeholder: "Optional. Otherwise registered automatically.", ..Field::default() });
                                if !form.client_id.is_empty() {
                                    enter |= ledger::form_field(ui, "client-secret", &mut form.client_secret, &Field { name: "Client secret", placeholder: "Only for confidential clients", secure: true, ..Field::default() });
                                    if !self.panes.callback.is_empty() {
                                        let text = format!("Register {} as the redirect URL with the OAuth app.", self.panes.callback);
                                        let node = ui.label(&text, META.grow().wrap());
                                        let mut address = pxui::TextSpan::new("Register ".len() as u32, ("Register ".len() + self.panes.callback.len()) as u32);
                                        address.flags = pxui::TextSpan::MONOSPACE;
                                        let _ = ui.text_line_box(&node, &text, META.grow().wrap(), &[address]);
                                    }
                                }
                            }
                        });
                    }
                    1 => {
                        enter |= ledger::form_field(ui, "header", &mut form.header, &Field { name: "Header", ..Field::default() });
                        enter |= ledger::form_field(ui, "value", &mut form.value, &Field { name: "Value", placeholder: "Bearer …", secure: true, ..Field::default() });
                    }
                    _ => {
                        enter |= ledger::form_field(ui, "variable", &mut form.variable, &Field { name: "Variable", placeholder: "GITHUB_PERSONAL_ACCESS_TOKEN", ..Field::default() });
                        enter |= ledger::form_field(ui, "value", &mut form.value, &Field { name: "Value", secure: true, ..Field::default() });
                    }
                }
            });
            label = form.label.trim().to_owned();
            duplicate = form.method == 0 && !taken.is_empty() && (label.is_empty() || taken.iter().any(|name| **name == *label));
            if form.tried && duplicate {
                let text = if label.is_empty() { "Name this login so you can tell it apart from the others.".into() } else { format!("A login named {label} exists. Choose another name.") };
                ledger::problem(ui, &text);
            }
            if let Some(error) = &self.open.error { ledger::refusal(ui, if form.method == 0 { "Couldn't open sign-in:" } else { "Couldn't save the connection:" }, error); }
            filled = match form.method { 0 => !address.is_empty(), 1 => !address.is_empty() && !form.header.trim().is_empty() && !form.value.is_empty(), _ => !label.is_empty() && valid_env_name(form.variable.trim()) && !form.value.is_empty() };
            if form.tried && !filled { ledger::problem(ui, "Fill in every field."); }
            (cancel, save) = ledger::sheet_foot(ui, &self.open, "Cancel", if form.method == 0 { "Sign in…" } else { "Save" }, true, true);
        });
        if (save || enter) && !self.open.busy {
            form.tried = true;
            if filled && !duplicate {
                let action = match form.method {
                    0 => {
                        let modules = self.panes.installed.iter().find(|server| server.address.trim_end_matches('/') == address).map_or(Vec::new(), |server| server.modules.clone());
                        PaneAction::Connect(Connect { address: address.into(), label: label.into(), client_id: form.client_id.trim().into(), client_secret: form.client_secret.as_str().into(), modules })
                    }
                    method => PaneAction::SaveSecret {
                        id: None, kind: if method == 1 { SecretKind::Header } else { SecretKind::Variable }, address, label,
                        values: vec![(if method == 1 { form.header.trim() } else { form.variable.trim() }.into(), form.value.clone())], share: false, given: false,
                    },
                };
                self.send(action);
            }
        }
        cancel
    }

    pub(super) fn rename_sheet(&mut self, ui: &mut Ui, id: &str, was: &str, text: &mut String) -> bool {
        ledger::sheet_head(ui, &format!("Rename “{was}”"), "A project whose agentpack.toml names it with credential = needs the new name too.");
        let enter = ledger::form_field(ui, "connection-name", text, &Field { name: "Name", grab: self.open.fresh, select: true, ..Field::default() });
        let name = text.trim();
        let taken = self.panes.connections.iter().flatten().flatten().any(|row| *row.id != *id && row.label.eq_ignore_ascii_case(name));
        if taken { ledger::problem(ui, &format!("Something named {name} exists. Choose another name.")); }
        if let Some(error) = &self.open.error { ledger::refusal(ui, "Couldn't rename it:", error); }
        let ready = !name.is_empty() && !taken;
        let (cancel, save) = ledger::sheet_foot(ui, &self.open, "Cancel", "Save", ready, true);
        if (save || enter) && ready && !self.open.busy { self.send(PaneAction::RenameConnection(id.into(), name.into())); }
        cancel
    }

    pub(super) fn secret_sheet(&mut self, ui: &mut Ui, form: &mut SecretForm) -> bool {
        let taken = form.id.is_none() && self.panes.connections.iter().flatten().flatten().any(|row| row.kind == ConnectionKind::Env && *row.label == *form.label.trim());
        let (cancel, action) = form.draw(ui, &self.open, taken);
        if let Some(action) = action { self.send(action); }
        cancel
    }
}

impl SharedAgent {
    fn visible(&self) -> bool {
        matches!(self.state, SharedSignInState::Shared | SharedSignInState::Expired)
    }
}

fn connect(address: &str, label: &str, modules: &[Box<str>]) -> PaneAction {
    PaneAction::Connect(Connect { address: address.into(), label: label.into(), modules: modules.to_vec(), ..Connect::default() })
}

/// "Signed in", with how long it lasts near its end.
struct Lasts<'a>(Option<&'a str>);

impl fmt::Display for Lasts<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Signed in")?;
        self.0.map_or(Ok(()), |expires| write!(f, " · expires in {expires}"))
    }
}

// A row's own menu, its last item the destructive one.
fn choose(ui: &mut Ui, at: Rect, name: &str, items: Vec<(Item, String)>, gap: f32) -> (pxui::Chosen, Option<Item>) {
    let shown: Vec<_> = items.iter().map(|(item, text)| if matches!(item, Item::Remove | Item::SignOut) { MenuItem::new(text).danger() } else { MenuItem::new(text) }).collect();
    let result = kit::menu_grouped(ui, "row-menu", at, true, &format!("{name} actions"), &shown, gap);
    let chosen = result.chosen.map(|index| items[index].0.clone());
    (result, chosen)
}

pub(super) struct ConnectionForm {
    method: usize,
    label: String,
    address: String,
    advanced: bool,
    /// The address field was used: it lists the installed servers.
    listed: bool,
    client_id: String,
    client_secret: String,
    header: String,
    variable: String,
    value: String,
    tried: bool,
}

impl Default for ConnectionForm {
    fn default() -> Self {
        Self { method: 0, label: String::new(), address: String::new(), advanced: false, listed: false, client_id: String::new(), client_secret: String::new(),
            header: "Authorization".into(), variable: String::new(), value: String::new(), tried: false }
    }
}

pub(super) struct SecretForm {
    id: Option<Box<str>>,
    label: String,
    fields: Vec<(u64, String, String)>,
    next_id: u64,
    /// Agents had it before this sheet opened.
    given: bool,
    share: bool,
    tried: bool,
}

impl SecretForm {
    pub(super) fn new() -> Self { Self { id: None, label: String::new(), fields: vec![(0, String::new(), String::new())], next_id: 1, given: false, share: false, tried: false } }

    pub(super) fn replace(row: &Connection) -> Self {
        let mut form = Self { id: Some(row.id.clone()), label: row.label.to_string(), given: row.shared(), share: row.shared(), ..Self::new() };
        if !row.names.is_empty() {
            form.fields = row.names.iter().enumerate().map(|(i, name)| (i as u64, name.to_string(), String::new())).collect();
            form.next_id = form.fields.len() as u64;
        }
        form
    }

    #[cfg(test)]
    pub(super) fn fill(&mut self, value: &str) { self.fields[0].2 = value.into(); }

    fn draw(&mut self, ui: &mut Ui, open: &Open, taken: bool) -> (bool, Option<PaneAction>) {
        let title = if self.id.is_some() { text!("Replace values for “{}”", self.label) } else { "Add secret".into() };
        ledger::sheet_head(ui, &title, "Saved for every enrolled machine. Values are never shown again, only replaced.");
        let mut result = (false, None);
        ui.column(Node::column().w(Size::Grow).gap(S[4]), |ui| {
            let mut enter = false;
            if self.id.is_none() {
                ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                    enter |= ledger::form_field(ui, "secret-label", &mut self.label, &Field { name: "Name", placeholder: "e.g. cloudflare", grab: open.fresh, ..Field::default() });
                    if self.tried && taken { ledger::problem(ui, &format!("A secret named {} exists. Choose another name.", self.label.trim())); }
                });
            }
            let repeated = self.fields.iter().enumerate().any(|(i, (_, name, _))| self.fields[..i].iter().any(|(_, known, _)| known.trim() == name.trim()));
            let refused = Text::joined(", ", self.fields.iter().map(|(_, name, _)| name.trim()).filter(|name| self.share && !can_share_with_agents(name)));
            ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
                ui.label("Variables", *META);
                let (mut remove, several) = (None, self.fields.len() > 1);
                for (index, (id, name, value)) in self.fields.iter_mut().enumerate() {
                    ui.id(*id, |ui| { ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Center), |ui| {
                        let pair = ui.node("pair", if phone() { Node::column() } else { FIT }.w(Size::Grow).gap(S[2]));
                        ui.within(&pair, &mut |ui| {
                            for (key, text, hint, secure) in [("name", &mut *name, "NAME", false), ("value", &mut *value, "Value", true)] {
                                let label = text!("{} {}", if secure { "Value" } else { "Variable" }, index + 1);
                                let input = kit::field(ui, key, text, &Field { name: &label, placeholder: hint, secure, grab: open.fresh && self.id.is_some() && index == 0 && !secure, ..Field::default() });
                                enter |= input.focused && ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE);
                                if let Some(edited) = input.changed { *text = edited; }
                            }
                        });
                        if several && ledger::cross(ui, "remove", &format!("Remove variable {}", index + 1)) { remove = Some(index); }
                    }); });
                }
                if let Some(index) = remove { self.fields.remove(index); }
                if self.tried && repeated { ledger::problem(ui, "Give each variable its own name."); }
                if self.tried && !refused.is_empty() { ledger::problem(ui, &format!("{} can’t be given to agents. Rename it or turn the switch off.", refused)); }
                if let Some(error) = &open.error { ledger::refusal(ui, "Couldn't save the secret:", error); }
                ui.row(FIT.padding(Edges::ZERO.b(1.0)), |ui| if ledger::small_with(ui, "add-variable", "Add variable", Level::Edge, false, ledger::plus).clicked {
                    self.fields.push((self.next_id, String::new(), String::new()));
                    self.next_id += 1;
                });
            });
            ledger::form_row(ui, None, "Give to agents on every machine", Some(&"CLIs can read these values and may print them into the chat."), |ui| {
                if kit::switch(ui, "secret-agents", "Give to agents on every machine", self.share).clicked { self.share = !self.share; }
            });
            let changes: Vec<_> = self.fields.iter().map(|(_, name, _)| name.trim()).filter(|name| self.share && ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "NODE_OPTIONS"].iter().any(|key| key.eq_ignore_ascii_case(name))).collect();
            if !changes.is_empty() { ledger::note(ui, format_args!("{} {} how the agent itself runs.", changes.join(", "), if changes.len() > 1 { "change" } else { "changes" })); }
            let filled = !self.label.trim().is_empty() && self.fields.iter().all(|(_, name, value)| valid_env_name(name.trim()) && !value.is_empty());
            if self.tried && !filled { ledger::problem(ui, "Fill in every name and value."); }
            let (cancel, save) = ledger::sheet_foot(ui, open, "Cancel", "Save", true, true);
            result.0 = cancel;
            if (save || enter) && !open.busy {
                self.tried = true;
                if filled && !taken && !repeated && refused.is_empty() {
                    result.1 = Some(PaneAction::SaveSecret {
                        id: self.id.clone(), kind: SecretKind::Variable, address: String::new(), label: self.label.trim().into(),
                        values: self.fields.iter().map(|(_, name, value)| (name.trim().into(), value.clone())).collect(), share: self.share, given: self.given,
                    });
                }
            }
        });
        result
    }
}

#[derive(Clone)]
pub enum ConnectState {
    Opening,
    Waiting,
    Connected,
    Failed(app_core::readers::global_packages::Refused),
}

#[cfg(feature = "fixtures")]
pub(super) fn secret_fixture() -> SecretForm {
    SecretForm::replace(&Connection {
        id: "mcpc-fixture".into(), label: "Fixture secret".into(), kind: ConnectionKind::Env, status: "connected".into(), server: None, address: None,
        names: vec!["BUILD_TOKEN".into()], approvals: Vec::new(), default: false,
    })
}
