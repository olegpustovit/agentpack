//! Packages and MCP servers every new chat loads: the reader and writes of `/api/packages/global`, and the page's copy of them.
use super::{
    decode,
    project::{
        encode,
        packages::{Catalog, Server, ServerSpec},
    },
    system_panes::{McpLogin, McpLoginResult},
};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::text;
use crate::text::Text;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::Read as _;
use std::time::Duration;
use ureq::http::Method;

/// The target of an item that loads in every workspace.
pub const EVERYWHERE: &str = "*";

#[derive(serde::Serialize, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: Box<str>,
    pub kind: Box<str>,
    pub name: Box<str>,
    pub server: Option<ServerSpec>,
    pub spec: Box<str>,
    pub login: Box<str>,
    /// The server's host, or the package's owner/repo.
    pub summary: Box<str>,
    pub scopes: BTreeMap<Box<str>, bool>,
}

#[derive(serde::Serialize, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Owner {
    pub key: Box<str>,
    pub name: Box<str>,
    pub projects: u64,
}

/// The folder a project page reads for.
#[derive(serde::Serialize, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Place {
    pub key: Box<str>,
    /// None for a folder without a remote.
    pub owner: Option<Box<str>>,
}

#[derive(serde::Serialize, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Globals {
    pub packages: Vec<Item>,
    pub owners: Vec<Owner>,
    pub project: Option<Place>,
}

#[derive(Clone)]
pub enum Change {
    /// A GitHub source, or a server definition with its name. With `directory`, the server is that project's own: the
    /// gateway reads it there, and `server` only draws the row until it answers.
    Add {
        name: Box<str>,
        spec: Option<Box<str>>,
        server: Option<ServerSpec>,
        directory: Option<Box<str>>,
        scope: Box<str>,
    },
    /// Targets to set; None deletes one.
    Scopes {
        id: Box<str>,
        set: Vec<(Box<str>, Option<bool>)>,
    },
    Login {
        id: Box<str>,
        login: Box<str>,
    },
    /// A server's new name.
    Rename {
        id: Box<str>,
        name: Box<str>,
    },
    Remove {
        item: Box<Item>,
    },
    Restore {
        item: Box<Item>,
    },
}

impl Change {
    pub fn name<'a>(&'a self, globals: &'a Globals) -> &'a str {
        match self {
            Self::Add { name, .. } => name,
            Self::Scopes { id, .. } | Self::Login { id, .. } | Self::Rename { id, .. } => {
                globals.item(id).map_or("this package", |item| &item.name)
            }
            Self::Remove { item } | Self::Restore { item } => &item.name,
        }
    }

    /// Shows the change before the gateway answers.
    fn apply(&self, globals: &mut Globals) {
        match self {
            Self::Add {
                name,
                spec,
                server,
                scope,
                ..
            } => globals.packages.push(Item {
                kind: if server.is_some() { "mcp" } else { "plugin" }.into(),
                name: name.clone(),
                summary: server.as_ref().map_or_else(
                    || spec.as_deref().map(module_of).unwrap_or_default().into(),
                    |server| {
                        server
                            .url
                            .as_deref()
                            .and_then(host)
                            .map_or_else(|| server.command.clone().unwrap_or_default(), Box::from)
                    },
                ),
                spec: spec.clone().unwrap_or_default(),
                server: server.clone(),
                scopes: [(scope.clone(), true)].into(),
                ..Item::default()
            }),
            Self::Scopes { id, set } => {
                if let Some(item) = globals.packages.iter_mut().find(|item| item.id == *id) {
                    for (target, on) in set {
                        match on {
                            Some(on) => {
                                item.scopes.insert(target.clone(), *on);
                            }
                            None => {
                                item.scopes.remove(target);
                            }
                        }
                    }
                }
            }
            Self::Login { id, login } => {
                if let Some(item) = globals.packages.iter_mut().find(|item| item.id == *id) {
                    item.login = login.clone();
                }
            }
            Self::Rename { id, name } => {
                if let Some(item) = globals.packages.iter_mut().find(|item| item.id == *id) {
                    item.name = name.clone();
                }
            }
            Self::Remove { item } => globals.packages.retain(|row| row.id != item.id),
            Self::Restore { item } => {
                if globals.item(&item.id).is_none() {
                    globals.packages.push((**item).clone());
                }
            }
        }
    }
}

/// `github.com/acme` or `acme` as a row says it.
pub fn owner_name(key: &str) -> &str {
    key.strip_prefix("github.com/").unwrap_or(key)
}

/// `github.com/acme`: neither everywhere nor one project, whose key has more parts or a scheme (`local:`, `dir:`).
fn is_owner(target: &str) -> bool {
    !target.contains(':') && target.matches('/').count() == 1
}

fn is_project(target: &str) -> bool {
    target != EVERYWHERE && !is_owner(target)
}

fn folder_name(target: &str) -> &str {
    target
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\', ':'])
        .next()
        .unwrap_or(target)
}

/// The repository path of a GitHub source, without its revision.
pub fn module_of(spec: &str) -> &str {
    let spec = spec
        .split_once('@')
        .map_or(spec, |(module, _)| module)
        .trim_end_matches('/');
    let spec = spec.strip_prefix("https://").unwrap_or(spec);
    let spec = spec.strip_prefix("github.com/").unwrap_or(spec);
    spec.strip_suffix(".git").unwrap_or(spec)
}

fn host(url: &str) -> Option<&str> {
    url.split_once("://")?
        .1
        .split(['/', '?', '#'])
        .next()
        .filter(|host| !host.is_empty())
}

impl Item {
    /// Loads for every project of `owner`, before a project's own exception.
    pub fn base(&self, owner: Option<&str>) -> bool {
        owner
            .and_then(|owner| self.scopes.get(owner))
            .or_else(|| self.scopes.get(EVERYWHERE))
            .copied()
            .unwrap_or(false)
    }

    /// The most specific target wins: the project, its owner, then everywhere.
    pub fn loads(&self, place: &Place) -> bool {
        self.scopes
            .get(&place.key)
            .copied()
            .unwrap_or_else(|| self.base(place.owner.as_deref()))
    }

    pub fn everywhere(&self) -> bool {
        self.scopes.get(EVERYWHERE) == Some(&true)
    }

    pub fn has(&self, target: &str) -> bool {
        self.scopes.get(target) == Some(&true)
    }

    pub fn nowhere(&self) -> bool {
        !self.scopes.values().any(|on| *on)
    }

    pub fn kind_label(&self) -> &'static str {
        match &*self.kind {
            "mcp" => "MCP server",
            "skill" => "Skill",
            _ => "Plugin",
        }
    }

    /// Whether a project's server name or package module is this item's, which then wins there.
    pub fn same_server(&self, name: &str) -> bool {
        self.server.is_some() && self.name.eq_ignore_ascii_case(name)
    }

    pub fn same_module(&self, module: &str) -> bool {
        self.server.is_none() && module_of(&self.spec).eq_ignore_ascii_case(module_of(module))
    }

    /// The menu's "Everywhere", which clears the owners.
    pub fn set_everywhere(&self) -> Change {
        let mut set: Vec<(Box<str>, Option<bool>)> = self
            .scopes
            .keys()
            .filter(|target| is_owner(target))
            .map(|target| (target.clone(), None))
            .collect();
        set.push((EVERYWHERE.into(), Some(true)));
        Change::Scopes {
            id: self.id.clone(),
            set,
        }
    }

    /// Ticks or unticks an owner. Ticking one narrows Everywhere; unticking the last leaves Nowhere.
    pub fn toggle_owner(&self, owner: &str) -> Change {
        let set = if self.has(owner) && !self.everywhere() {
            vec![(owner.into(), None)]
        } else {
            vec![(EVERYWHERE.into(), None), (owner.into(), Some(true))]
        };
        Change::Scopes {
            id: self.id.clone(),
            set,
        }
    }

    /// The project page's switch.
    pub fn switch(&self, place: &Place) -> Change {
        let on = !self.loads(place);
        let exception = (on != self.base(place.owner.as_deref())).then_some(on);
        Change::Scopes {
            id: self.id.clone(),
            set: vec![(place.key.clone(), exception)],
        }
    }

    pub fn owners(&self) -> impl Iterator<Item = &str> {
        self.scopes
            .iter()
            .filter(|(target, on)| **on && is_owner(target))
            .map(|(target, _)| owner_name(target))
    }

    /// Where it loads, in one word: Everywhere, the owner, "2 owners" or Nowhere.
    pub fn word(&self) -> Text {
        if self.everywhere() {
            return "Everywhere".into();
        }
        let mut owners = self.owners();
        match (owners.next(), owners.count()) {
            (Some(one), 0) => one.into(),
            (Some(_), more) => text!("{} owners", more + 1),
            (None, _) => match self
                .scopes
                .iter()
                .filter(|(target, on)| **on && is_project(target))
                .count()
            {
                0 => "Nowhere".into(),
                1 => "1 project".into(),
                count => text!("{count} projects"),
            },
        }
    }

    /// "MCP server · host", "Plugin · owner/repo", then the projects that turned it off.
    pub fn meta(&self) -> Text {
        let mut meta = Text::joined(" · ", [self.kind_label(), &*self.summary]);
        let off = self
            .scopes
            .iter()
            .filter(|(target, on)| !**on && is_project(target))
            .map(|(target, _)| folder_name(target));
        for (i, name) in off.enumerate() {
            meta.push_str(if i == 0 { " · off in " } else { ", " });
            meta.push_str(name);
        }
        meta
    }

    /// An inherited row of a project page: its kind and why it loads there.
    pub fn inherited(&self, place: &Place) -> Text {
        match place.owner.as_deref() {
            _ if self.everywhere() => text!("{} · everywhere", self.kind_label()),
            Some(owner) if self.has(owner) => {
                text!("{} · all {} projects", self.kind_label(), owner_name(owner))
            }
            _ => text!("{} · this project", self.kind_label()),
        }
    }

    /// Shown on a project page: it loads there unless the project turned it off.
    pub fn offered(&self, place: &Place) -> bool {
        self.base(place.owner.as_deref()) || self.scopes.get(&place.key) == Some(&true)
    }
}

impl Globals {
    pub fn item(&self, id: &str) -> Option<&Item> {
        self.packages.iter().find(|item| item.id.as_ref() == id)
    }
}

/// A change the gateway did not take, with its own words for why when it gave them.
#[derive(Clone, Debug)]
pub struct Refused {
    pub error: Error,
    pub message: Box<str>,
}

impl From<Error> for Refused {
    fn from(error: Error) -> Self {
        Self {
            error,
            message: "".into(),
        }
    }
}

impl From<ErrorKind> for Refused {
    fn from(kind: ErrorKind) -> Self {
        Error::from(kind).into()
    }
}

/// The definition as the gateway takes it: a remote server has no command, a command has no transport.
fn definition(server: &ServerSpec) -> ServerSpec {
    let mut server = server.clone();
    if server.url.is_some() {
        (server.command, server.args, server.cwd) = (None, None, None);
        server.transport = server
            .transport
            .filter(|transport| matches!(&**transport, "http" | "sse"));
    } else {
        server.transport = None;
        server.cwd = server.cwd.filter(|cwd| !cwd.is_empty());
    }
    server
}

/// What a page shows: the gateway's answer with the changes it has not confirmed yet.
/// Changes go one at a time, so two on one target arrive in the order they were made.
#[derive(Default)]
pub struct GlobalsState {
    confirmed: Option<Globals>,
    shown: Option<Globals>,
    queue: VecDeque<Change>,
    sent: bool,
    /// Why the last read failed; a change the gateway refused is in `refused`.
    pub load_error: Option<Error>,
    pub refused: Option<(Change, Refused)>,
    /// The item just removed, for Undo.
    pub removed: Option<Box<Item>>,
}

impl GlobalsState {
    pub fn shown(&self) -> Option<&Globals> {
        self.shown.as_ref()
    }

    pub fn loaded(&mut self, result: Result<Globals, Error>) {
        match result {
            Ok(value) => (self.confirmed, self.load_error) = (Some(value), None),
            Err(error) => {
                if error.kind == ErrorKind::NeedsUpdate {
                    self.confirmed = None;
                }
                self.load_error = Some(error);
            }
        }
        self.rebuild();
    }

    pub fn change(&mut self, change: Change) {
        self.refused = None;
        match &change {
            Change::Remove { item } => self.removed = Some(item.clone()),
            Change::Restore { .. } => self.removed = None,
            _ => {}
        }
        self.queue.push_back(change);
        self.rebuild();
    }

    /// The next change to send.
    pub fn take(&mut self) -> Option<Change> {
        if self.sent {
            return None;
        }
        let change = self.queue.front()?.clone();
        self.sent = true;
        Some(change)
    }

    /// The sent change ended: its reply replaces the page, or a refusal takes the change back.
    pub fn finish(&mut self, result: Result<Option<Globals>, Refused>) {
        if !std::mem::take(&mut self.sent) {
            return;
        }
        let Some(change) = self.queue.pop_front() else {
            return;
        };
        match result {
            Ok(Some(value)) => (self.confirmed, self.load_error) = (Some(value), None),
            // Saved, but the page could not be read again.
            Ok(None) => {
                if let Some(confirmed) = &mut self.confirmed {
                    change.apply(confirmed);
                }
            }
            Err(error) => {
                if matches!(change, Change::Remove { .. }) {
                    self.removed = None;
                }
                if let Change::Restore { item } = &change {
                    self.removed = Some(item.clone());
                }
                self.refused = Some((change, error));
            }
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.shown = self.confirmed.clone();
        if let Some(shown) = &mut self.shown {
            for change in &self.queue {
                change.apply(shown);
            }
        }
    }
}

impl Client {
    pub fn global_packages(
        &mut self,
        node: Option<&str>,
        directory: Option<&str>,
    ) -> Result<Globals, Error> {
        let mut path = String::from("/api/packages/global");
        if let Some(directory) = directory {
            path = format!("{path}?directory={}", encode(directory));
        }
        decode(self.read(&path, node, Timeout::Default)?)
    }

    pub fn change_global_package(
        &mut self,
        node: Option<&str>,
        change: &Change,
    ) -> Result<(), Refused> {
        let item = |id: &str| {
            if crate::conversation::valid_id(id) {
                Ok(format!("/api/packages/global/{id}"))
            } else {
                Err(Refused::from(Error::from(ErrorKind::InvalidResponse)))
            }
        };
        let (method, path, body) = match change {
            Change::Add {
                name,
                spec,
                server,
                directory,
                scope,
            } => {
                let mut body = json!({"scopes":[scope]});
                if let Some(directory) = directory {
                    body["directory"] = json!(directory);
                    body["name"] = json!(name);
                } else if let Some(server) = server {
                    body["server"] = json!(definition(server));
                } else {
                    body["spec"] = json!(spec);
                }
                (Method::POST, "/api/packages/global".into(), Some(body))
            }
            Change::Scopes { id, set } => {
                let set: Map<String, Value> = set
                    .iter()
                    .map(|(target, on)| (target.to_string(), json!(on)))
                    .collect();
                (
                    Method::PUT,
                    format!("{}/scopes", item(id)?),
                    Some(json!({"set":set})),
                )
            }
            Change::Login { id, login } => (Method::PATCH, item(id)?, Some(json!({"login":login}))),
            Change::Rename { id, name } => (Method::PATCH, item(id)?, Some(json!({"name":name}))),
            Change::Restore { item: row } => (
                Method::PATCH,
                item(&row.id)?,
                Some(json!({"removed":false})),
            ),
            Change::Remove { item: row } => (Method::DELETE, item(&row.id)?, None),
        };
        self.refusable(node, method, &path, body).map(drop)
    }

    /// Sends a change and keeps the gateway's own words when it refuses.
    pub(super) fn refusable(&mut self, node: Option<&str>, method: Method, path: &str, body: Option<Value>) -> Result<Vec<u8>, Refused> {
        let body = body.map(|body| body.to_string());
        // Adding resolves and downloads the package.
        let options = Options {
            node,
            timeout: Some(Duration::from_secs(120)),
            keep_refusal: true,
            ..Options::default()
        };
        let mut response = self.open(method, path, body.as_deref().map(str::as_bytes), options)?;
        let status = response.status();
        if status.is_success() {
            return response.body_mut().read_to_vec().map_err(|_| ErrorKind::InvalidResponse.into());
        }
        let error = Error {
            kind: ErrorKind::Status(status.as_u16()),
            trace: crate::client::trace(&response),
        };
        let mut message = String::new();
        // A sentence of plain text; a proxy's error page is not one.
        let _ = response
            .body_mut()
            .as_reader()
            .take(300)
            .read_to_string(&mut message);
        let message = message.trim();
        Err(Refused {
            error,
            message: if message.starts_with(['<', '{']) {
                "".into()
            } else {
                message.into()
            },
        })
    }

    /// Runs one page request. A failure is the page's own to show.
    pub fn global_action(
        &mut self,
        node: Option<&str>,
        directory: Option<&str>,
        action: Action,
    ) -> Reply {
        match action {
            Action::Read => Reply::Read(self.global_packages(node, directory)),
            Action::Change(change) => Reply::Changed(
                self.change_global_package(node, &change)
                    .map(|()| self.global_packages(node, directory).ok()),
            ),
            Action::Catalog => Reply::Catalog(self.public_catalog("")),
            Action::Search { id, query } => Reply::Search {
                id,
                result: self.public_catalog(&query),
            },
            Action::Own => Reply::Catalog(self.own_catalog()),
            Action::Mesh => Reply::Catalog(self.mesh_catalog()),
            Action::Connect(server) => {
                let login = self.connect_server(&server);
                Reply::Login(server, login)
            }
            Action::CheckLogin { id, login } => {
                Reply::LoginChecked(id, self.mcp_login_result(&login))
            }
        }
    }
}

pub enum Action {
    Read,
    Change(Change),
    /// The machine's saved public catalog.
    Catalog,
    /// A live registry search for a typed query of three or more letters.
    Search {
        id: u64,
        query: Box<str>,
    },
    /// The owner's sign-ins and the packages their Library pins.
    Own,
    /// The servers the owner's machines already use.
    Mesh,
    /// Starts the browser sign-in to a server.
    Connect(Server),
    /// The sign-in of one item.
    CheckLogin {
        id: Box<str>,
        login: Box<str>,
    },
}

impl Action {
    /// The reply when the request could not be sent.
    pub fn failed(&self, kind: ErrorKind) -> Reply {
        match self {
            Self::Read => Reply::Read(Err(kind.into())),
            Self::Change(_) => Reply::Changed(Err(kind.into())),
            Self::Catalog | Self::Own | Self::Mesh => Reply::Catalog(Err(kind.into())),
            Self::Search { id, .. } => Reply::Search {
                id: *id,
                result: Err(kind.into()),
            },
            Self::Connect(server) => Reply::Login(server.clone(), Err(kind.into())),
            Self::CheckLogin { id, .. } => Reply::LoginChecked(id.clone(), Err(kind.into())),
        }
    }
}

pub enum Reply {
    Read(Result<Globals, Error>),
    Changed(Result<Option<Globals>, Refused>),
    Catalog(Result<Catalog, Error>),
    Search {
        id: u64,
        result: Result<Catalog, Error>,
    },
    Login(Server, Result<McpLogin, Refused>),
    LoginChecked(Box<str>, Result<McpLoginResult, Error>),
}

impl Reply {
    /// The gateway no longer takes this sign-in.
    pub fn signed_out(&self) -> bool {
        let error = match self {
            Self::Read(result) => result.as_ref().err(),
            Self::Changed(result) => result.as_ref().err().map(|refused| &refused.error),
            Self::Catalog(result) | Self::Search { result, .. } => result.as_ref().err(),
            Self::Login(_, result) => result.as_ref().err().map(|refused| &refused.error),
            Self::LoginChecked(_, result) => result.as_ref().err(),
        };
        error.is_some_and(|error| error.kind == ErrorKind::SignedOut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{auth::TokenStorage, gateway::Gateway};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// A gateway that expects these request lines and bodies in turn.
    fn serve(
        script: Vec<(&'static str, Option<Value>, u16, &'static str)>,
    ) -> (Client, std::thread::JoinHandle<()>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(
            &format!("http://{}", server.local_addr().unwrap()),
            "",
            "test",
        )
        .unwrap();
        let net = std::thread::spawn(move || {
            for (request, body, status, reply) in script {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), format!("{request} HTTP/1.1"));
                let mut len = 0;
                loop {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("content-length") {
                            len = value.trim().parse().unwrap();
                        }
                    }
                }
                let mut bytes = vec![0; len];
                reader.read_exact(&mut bytes).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes).ok(),
                    body,
                    "{request}"
                );
                write!(
                    socket,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        let client = Client::new(
            gateway,
            TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            },
        )
        .unwrap();
        (client, net)
    }

    const PAGE: &str = r#"{"packages":[
        {"id":"g1","kind":"mcp","name":"artifacts","server":{"url":"https://artifacts.invalid/mcp","type":"http"},"spec":"","lock":null,"login":"","created_at":1,"summary":"artifacts.invalid","scopes":{"*":true,"github.com/acme/recorder":false}},
        {"id":"g2","kind":"plugin","name":"ponytail","server":null,"spec":"owner/ponytail@51d0","lock":{"packages":[]},"login":"","created_at":2,"summary":"owner/ponytail","scopes":{"github.com/acme":true}}],
        "owners":[{"key":"github.com/acme","name":"acme","projects":2},{"key":"github.com/other","name":"other","projects":1}],
        "project":{"key":"github.com/acme/recorder","owner":"github.com/acme"}}"#;

    fn page() -> Globals {
        serde_json::from_str(PAGE).unwrap()
    }

    #[test]
    fn global_packages_read_the_contract_and_say_where_each_item_loads() {
        let (mut client, net) = serve(vec![(
            "GET /api/packages/global?directory=%2Fwork%20tree&node=desk",
            None,
            200,
            PAGE,
        )]);
        let globals = client
            .global_packages(Some("desk"), Some("/work tree"))
            .unwrap();
        net.join().unwrap();
        let (mcp, plugin, place) = (
            &globals.packages[0],
            &globals.packages[1],
            globals.project.as_ref().unwrap(),
        );
        assert_eq!(
            (mcp.word().as_str(), mcp.meta().as_str()),
            (
                "Everywhere",
                "MCP server · artifacts.invalid · off in recorder"
            )
        );
        assert_eq!(
            (plugin.word().as_str(), plugin.meta().as_str()),
            ("acme", "Plugin · owner/ponytail")
        );
        assert_eq!(mcp.inherited(place).as_str(), "MCP server · everywhere");
        assert_eq!(
            plugin.inherited(place).as_str(),
            "Plugin · all acme projects"
        );
        assert!(mcp.offered(place) && !mcp.loads(place) && plugin.loads(place));
        assert!(
            plugin.same_module("github.com/Owner/Ponytail")
                && !plugin.same_module("github.com/owner/other")
        );
        assert!(mcp.same_server("Artifacts") && !plugin.same_server("ponytail"));
    }

    #[test]
    fn global_packages_scopes_follow_the_most_specific_target() {
        let globals = page();
        let set = |change: Change| match change {
            Change::Scopes { set, .. } => set,
            _ => panic!("scopes"),
        };
        let (mcp, plugin) = (&globals.packages[0], &globals.packages[1]);
        // Ticking an owner narrows Everywhere; unticking the last one leaves Nowhere.
        assert_eq!(
            set(mcp.toggle_owner("github.com/acme")),
            [("*".into(), None), ("github.com/acme".into(), Some(true))]
        );
        assert_eq!(
            set(plugin.toggle_owner("github.com/acme")),
            [("github.com/acme".into(), None)]
        );
        assert_eq!(
            set(plugin.set_everywhere()),
            [("github.com/acme".into(), None), ("*".into(), Some(true))]
        );
        // The switch writes an exception only when it differs from the owner's answer.
        let place = globals.project.as_ref().unwrap();
        assert_eq!(
            set(mcp.switch(place)),
            [("github.com/acme/recorder".into(), None)]
        );
        assert_eq!(
            set(plugin.switch(place)),
            [("github.com/acme/recorder".into(), Some(false))]
        );
        let lone = Place {
            key: "local:n1:/notes".into(),
            owner: None,
        };
        assert!(mcp.loads(&lone) && !plugin.offered(&lone));
        // A folder's own key is a project, not an owner.
        let mut kept = mcp.clone();
        kept.scopes.insert("dir:n1:/notes".into(), false);
        assert_eq!(
            (kept.word().as_str(), kept.meta().as_str()),
            (
                "Everywhere",
                "MCP server · artifacts.invalid · off in notes, recorder"
            )
        );
    }

    #[test]
    fn global_packages_changes_show_at_once_go_one_at_a_time_and_roll_back() {
        let mut state = GlobalsState::default();
        state.loaded(Ok(page()));
        let item = state.shown().unwrap().packages[1].clone();
        state.change(item.toggle_owner("github.com/other"));
        state.change(Change::Remove {
            item: Box::new(item),
        });
        assert_eq!(state.shown().unwrap().packages.len(), 1);
        assert!(state.removed.is_some());
        assert!(matches!(state.take(), Some(Change::Scopes { .. })));
        assert!(state.take().is_none(), "the next one waits");
        state.finish(Err(Error::from(ErrorKind::Status(409)).into()));
        assert!(matches!(&state.refused, Some((Change::Scopes { .. }, _))));
        assert!(matches!(state.take(), Some(Change::Remove { .. })));
        state.finish(Err(Error::from(ErrorKind::Unreachable).into()));
        assert_eq!(state.shown().unwrap().packages.len(), 2, "the row is back");
        assert_eq!(state.shown().unwrap().packages[1].word().as_str(), "acme");
        assert!(state.removed.is_none());
        state.loaded(Err(ErrorKind::NeedsUpdate.into()));
        assert!(state.shown().is_none());
    }

    #[test]
    fn global_packages_writes_use_the_contract_routes() {
        let none = |request, body| (request, body, 200, "{}");
        let (mut client, net) = serve(vec![
            none(
                "POST /api/packages/global",
                Some(json!({"spec":"github.com/owner/repo","scopes":["*"]})),
            ),
            none(
                "POST /api/packages/global",
                Some(json!({"directory":"/work","name":"tools","scopes":["github.com/acme"]})),
            ),
            none(
                "PUT /api/packages/global/g1/scopes",
                Some(json!({"set":{"*":null,"github.com/acme":true}})),
            ),
            none(
                "PATCH /api/packages/global/g1",
                Some(json!({"login":"vault-1"})),
            ),
            none("PATCH /api/packages/global/g1", Some(json!({"name":"voice"}))),
            none("DELETE /api/packages/global/g1", None),
            none(
                "PATCH /api/packages/global/g1",
                Some(json!({"removed":false})),
            ),
            (
                "POST /api/packages/global",
                Some(
                    json!({"server":{"name":"remote","url":"https://fixture.invalid/mcp"},"scopes":["*"]}),
                ),
                400,
                "Don't put secrets here.\n",
            ),
            ("GET /api/packages/global", None, 404, ""),
        ]);
        let item = Box::new(page().packages.remove(0));
        for change in [
            Change::Add {
                name: "repo".into(),
                spec: Some("github.com/owner/repo".into()),
                server: None,
                directory: None,
                scope: "*".into(),
            },
            Change::Add {
                name: "tools".into(),
                spec: None,
                server: Some(ServerSpec {
                    name: "tools".into(),
                    ..Default::default()
                }),
                directory: Some("/work".into()),
                scope: "github.com/acme".into(),
            },
            item.toggle_owner("github.com/acme"),
            Change::Login {
                id: "g1".into(),
                login: "vault-1".into(),
            },
            Change::Rename {
                id: "g1".into(),
                name: "voice".into(),
            },
            Change::Remove { item: item.clone() },
            Change::Restore { item },
        ] {
            client.change_global_package(None, &change).unwrap();
        }
        // A remote definition loses what only a command has, and a refusal keeps the gateway's words.
        let remote = ServerSpec {
            name: "remote".into(),
            url: Some("https://fixture.invalid/mcp".into()),
            transport: Some("streamable".into()),
            cwd: Some("/x".into()),
            ..Default::default()
        };
        let refused = client
            .change_global_package(
                None,
                &Change::Add {
                    name: "remote".into(),
                    spec: None,
                    server: Some(remote),
                    directory: None,
                    scope: "*".into(),
                },
            )
            .err()
            .unwrap();
        assert_eq!(
            (refused.error.kind, &*refused.message),
            (ErrorKind::Status(400), "Don't put secrets here.")
        );
        assert_eq!(
            client.global_packages(None, None).err().unwrap().kind,
            ErrorKind::NeedsUpdate
        );
        net.join().unwrap();
    }
}
