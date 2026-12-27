use super::super::global_packages::Refused;
use super::{Project, Target, decode, encode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ureq::http::Method;

#[derive(Serialize, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Package {
    pub kind: Box<str>,
    pub name: Box<str>,
    pub module: Box<str>,
    pub commit: Box<str>,
    pub content_hash: Box<str>,
    pub cache_key: Box<str>,
    pub url: Box<str>,
    pub direct: bool,
}

#[derive(Serialize, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Server {
    pub name: Box<str>,
    pub disabled: bool,
    pub status: Box<str>,
    pub url: Option<Box<str>>,
    pub transport: Option<Box<str>>,
    pub source: Box<str>,
    pub module: Option<Box<str>>,
    pub login: Option<Box<str>>,
    pub project_login: bool,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct ServerSpec {
    pub name: Box<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<Box<str>>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub transport: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<Box<str>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<Box<str>>,
    /// The stored sign-in it was picked by, which an install gives the project.
    #[serde(skip)]
    pub login: Option<Box<str>>,
}

/// The name every agent takes for a server that is called `text`.
pub fn server_name(text: &str) -> Box<str> {
    text.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect::<String>().into()
}

impl ServerSpec {
    /// The remote server at `url`.
    pub fn remote(name: Box<str>, url: Box<str>) -> Self {
        let sse = url.split(['?', '#']).next().is_some_and(|path| path.trim_end_matches('/').ends_with("/sse"));
        Self { name, url: Some(url), transport: Some(if sse { "sse" } else { "http" }.into()), ..Self::default() }
    }

    pub fn args_json(&self) -> String {
        serde_json::to_string(self.args.as_deref().unwrap_or_default()).expect("serialize string array")
    }

    pub fn parse_args(input: &str) -> Option<Vec<Box<str>>> {
        if input.trim().is_empty() { Some(Vec::new()) } else { serde_json::from_slice(input.as_bytes()).ok() }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Catalog {
    pub items: Vec<CatalogItem>,
    #[serde(skip)]
    pub partial: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct CatalogItem {
    pub name: Box<str>,
    pub description: Option<Box<str>>,
    pub spec: Option<Box<str>>,
    pub server: Option<ServerSpec>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Pin {
    pub module: Box<str>,
    pub pin: Box<str>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum State { Current, Behind, Unknown }

#[derive(Deserialize)]
pub struct Latest {
    pub module: Box<str>,
    pub state: State,
    #[serde(default)] pub pin: Box<str>,
}

#[derive(Deserialize)]
pub struct Updated {
    pub module: Box<str>,
    pub commit: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Edit {
    pub updated: Vec<Updated>,
    #[serde(skip)] pub project: Option<Project>,
    pub undo: Option<Box<str>>,
}

pub enum PackageAction {
    Latest(bool),
    Update(Vec<Pin>),
    Undo(Box<str>),
    Install(Box<str>),
    InstallServer(ServerSpec),
    Remove(Box<str>),
    EnableServer(Box<str>, bool),
    RemoveServer(Box<str>),
    ReadServer(Box<str>),
    EditServer { previous: Box<str>, spec: ServerSpec },
    Draft(super::drafts::Action),
    Connect(Server),
    CheckLogin(Server, Box<str>),
    Bind(Server, Box<str>),
}

pub enum PackageReply {
    Latest(Result<Vec<Latest>, Error>),
    Updated(Result<Edit, Refused>),
    Removed(Edit),
    Restored(Result<Edit, Refused>),
    /// An install that finished, or why it was refused.
    Installed(Result<Option<Project>, Refused>),
    Project(Option<Project>),
    ServerDefinition(ServerSpec),
    ServerEdited(Option<Project>),
    Draft(super::drafts::Reply),
    Login(Server, Result<super::super::system_panes::McpLogin, Refused>),
    LoginChecked(super::super::system_panes::McpLoginState),
    LoginBound(Option<Project>, Vec<super::super::system_panes::Connection>),
}

impl Client {
    pub fn project_package_action(
        &mut self,
        place: &Target,
        action: PackageAction,
    ) -> Result<PackageReply, Error> {
        let directory = &place.directory;
        let removing = matches!(action, PackageAction::Remove(_) | PackageAction::RemoveServer(_));
        let (method, path, body) = match action {
            PackageAction::Latest(refresh) => {
                #[derive(Deserialize)]
                struct Check { packages: Vec<Latest> }
                let result = self.project_request(place, Method::POST, "/api/packages/latest", json!({"directory":directory, "refresh":refresh}))
                    .and_then(decode::<Check>).map(|check| check.packages);
                return match result {
                    Err(error) if error.kind == ErrorKind::SignedOut => Err(error),
                    result => Ok(PackageReply::Latest(result)),
                };
            }
            PackageAction::Update(modules) => {
                let body = json!({"directory":directory, "modules":modules});
                let result = self.package_edit(place, Method::PATCH, "/api/packages", body);
                return edit_reply(result, PackageReply::Updated);
            }
            PackageAction::Undo(undo) => {
                let result = self.package_edit(place, Method::POST, "/api/packages/undo", json!({"directory":directory, "undo":undo}));
                return edit_reply(result, PackageReply::Restored);
            }
            PackageAction::Install(spec) => {
                let body = json!({"directory":directory,"spec":spec,"restart":true});
                return self.install(place, Method::POST, "/api/packages", body);
            }
            PackageAction::Remove(module) => (
                Method::DELETE,
                "/api/packages",
                json!({"directory":directory,"module":module}),
            ),
            PackageAction::InstallServer(server) => {
                let mut body = json!({"directory":directory,"servers":[server]});
                if let (Some(url), Some(login)) = (&server.url, &server.login) { body["logins"] = json!({(&**url):login}); }
                return self.install(place, Method::PUT, "/api/projects/settings", body);
            }
            PackageAction::EnableServer(name, on) => (
                Method::PUT,
                "/api/projects/settings",
                json!({"directory":directory,"mcp_enabled":{(name):on}}),
            ),
            PackageAction::RemoveServer(name) => (
                Method::PUT,
                "/api/projects/settings",
                json!({"directory":directory,"remove_mcp":[name]}),
            ),
            PackageAction::ReadServer(name) => {
                return self.project_command(Some(&place.machine), directory, &name).map(PackageReply::ServerDefinition);
            }
            PackageAction::EditServer { previous, spec } => {
                let body = edit_server_body(directory, &previous, &spec)?;
                self.project_write(place, Method::PUT, "/api/projects/settings", body)?;
                return self.project(place).map(PackageReply::ServerEdited);
            }
            PackageAction::Draft(action) => return self.project_drafts(place, action).map(PackageReply::Draft),
            PackageAction::Connect(server) => {
                return match self.connect_server(&server) {
                    Err(refused) if refused.error.kind == ErrorKind::SignedOut => Err(refused.error),
                    login => Ok(PackageReply::Login(server, login)),
                };
            }
            PackageAction::CheckLogin(server, login) => {
                use super::super::system_panes::McpLoginState;
                let outcome = self.mcp_login_result(&login)?;
                if outcome.status != McpLoginState::Connected {
                    return Ok(PackageReply::LoginChecked(outcome.status));
                }
                let credential = outcome.credential_id.filter(|id| crate::conversation::valid_id(id)).ok_or(ErrorKind::InvalidResponse)?;
                let current = self.project(place)?;
                let current = current.as_ref().and_then(|row| row.mcp.as_ref()).and_then(|rows| rows.iter().find(|row| row.name == server.name && row.source == server.source && row.module == server.module && row.url == server.url));
                let current = current.ok_or(ErrorKind::Status(409))?.clone();
                let PackageReply::Project(project) = self.project_package_action(place, PackageAction::Bind(current, credential))? else {
                    return Err(ErrorKind::InvalidResponse.into());
                };
                return Ok(PackageReply::LoginBound(project, self.project_connections()?));
            }
            PackageAction::Bind(server, credential) => {
                let url = server.url.as_deref().ok_or(ErrorKind::InvalidResponse)?;
                let body = if let Some(module) = server
                    .module
                    .as_ref()
                    .filter(|_| server.source.as_ref() == "plugin")
                {
                    json!({"directory":directory,"plugin_logins":{(server.name):{"module":module,"url":url,"credential":credential}}})
                } else {
                    json!({"directory":directory,"logins":{(url):credential}})
                };
                (Method::PUT, "/api/projects/settings", body)
            }
        };
        if removing {
            let result = self.package_edit(place, method, path, body);
            return result.map(PackageReply::Removed).map_err(|refused| refused.error);
        }
        self.project_write(place, method, path, body)?;
        self.project(place).map(PackageReply::Project)
    }

    fn package_edit(&mut self, place: &Target, method: Method, path: &str, body: serde_json::Value) -> Result<Edit, Refused> {
        let bytes = self.refusable(Some(&place.machine), method, path, Some(body))?;
        let mut edit: Edit = if bytes.is_empty() { Edit::default() } else {
            serde_json::from_slice(&bytes).map_err(|_| ErrorKind::InvalidResponse)?
        };
        edit.project = self.project(place).ok().flatten();
        Ok(edit)
    }

    fn install(&mut self, place: &Target, method: Method, path: &str, body: serde_json::Value) -> Result<PackageReply, Error> {
        edit_reply(self.package_edit(place, method, path, body), |result| PackageReply::Installed(result.map(|edit| edit.project)))
    }
}

fn edit_reply(result: Result<Edit, Refused>, reply: impl FnOnce(Result<Edit, Refused>) -> PackageReply) -> Result<PackageReply, Error> {
    match result {
        Err(refused) if refused.error.kind == ErrorKind::SignedOut => Err(refused.error),
        result => Ok(reply(result)),
    }
}

impl Client {
    pub(crate) fn connect_server(&mut self, server: &Server) -> Result<super::super::system_panes::McpLogin, Refused> {
        let address = server.url.as_deref().ok_or(ErrorKind::InvalidResponse)?;
        if !super::super::system_actions::browser_address(address) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        self.start_mcp_app_login(address, &server.name, "/settings/connections", "", "", &[])
    }

    pub(crate) fn project_command(&mut self, node: Option<&str>, directory: &str, name: &str) -> Result<ServerSpec, Error> {
        let path = format!("/api/projects/mcp-command?name={}&directory={}", encode(name), encode(directory));
        decode(self.read(&path, node, Timeout::Default)?)
    }

    pub(crate) fn public_catalog(&mut self, query: &str) -> Result<Catalog, Error> {
        #[derive(Deserialize)]
        struct Source { error: Option<Box<str>> }
        #[derive(Deserialize)]
        struct Public {
            #[serde(default)] items: Vec<CatalogItem>,
            #[serde(default)] sources: Vec<Source>,
        }
        let path = if query.is_empty() {
            "/api/library/catalog?q=".to_owned()
        } else {
            format!("/api/library/catalog?q={}&live=1", encode(query))
        };
        let public: Public = decode(self.read(&path, None, Timeout::Minute)?)?;
        Ok(Catalog { items: public.items, partial: public.sources.iter().any(|source| source.error.is_some()) })
    }

    /// What this gateway answers at once: the owner's sign-ins under the names given in Settings, and every pinned package, which
    /// each machine holds.
    pub(crate) fn own_catalog(&mut self) -> Result<Catalog, Error> {
        #[derive(Deserialize)]
        struct Pin {
            module: Box<str>, commit: Box<str>, url: Box<str>,
            #[serde(default)] name: Box<str>,
        }
        let connections = self.connections();
        let pins = self.read("/api/library/packages", None, Timeout::Minute).and_then(decode::<Vec<Pin>>);
        for error in [connections.as_ref().err(), pins.as_ref().err()].into_iter().flatten() {
            if error.kind == ErrorKind::SignedOut { return Err(error.clone()); }
        }
        let partial = connections.is_err() || pins.is_err();
        let mut items: Vec<CatalogItem> = connections.ok().and_then(|rows| rows.credentials).into_iter().flatten().filter_map(|login| {
            let url = login.server.filter(|url| super::super::system_actions::browser_address(url))?;
            Some(CatalogItem {
                description: Some(format!("Your sign-in · {url}").into()), spec: None,
                server: Some(ServerSpec { login: Some(login.id), ..ServerSpec::remote(server_name(&login.label), url) }), name: login.label,
            })
        }).collect();
        let mut seen = std::collections::BTreeSet::new();
        for pin in pins.unwrap_or_default() {
            if pin.url.starts_with("file:") || pin.url.as_ref() == "<local>" || pin.module.is_empty() || pin.commit.is_empty() {
                continue;
            }
            // The lock URL retains the ref used at install, including branches containing '/'.
            let path = pin.module.splitn(4, '/').nth(3);
            let branch = pin.url.split_once("/tree/")
                .and_then(|(_, tail)| match path {
                    Some(path) => tail.strip_suffix(path)?.strip_suffix('/'),
                    None => Some(tail),
                })
                .filter(|r| !matches!(*r, "" | "HEAD") && !(r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit())));
            let reference = if pin.module.starts_with("library/") { Some(&*pin.commit) } else { branch };
            if !seen.insert((pin.module.to_ascii_lowercase(), reference.map(str::to_owned))) { continue; }
            let spec = reference.map_or_else(|| pin.module.clone(), |r| format!("{}@{r}", pin.module).into());
            items.push(CatalogItem {
                description: Some(reference.map_or_else(|| "Default branch".into(), Box::from)),
                spec: Some(spec), server: None,
                name: if pin.name.is_empty() { pin.module } else { pin.name },
            });
        }
        Ok(Catalog { items, partial })
    }

    pub fn project_inventory(&mut self, node: Option<&str>) -> Result<Vec<Project>, Error> {
        Ok(decode::<Option<Vec<Project>>>(self.read("/api/projects?view=inventory", node, Timeout::Minute)?)?
            .unwrap_or_default())
    }

    pub(crate) fn mesh_catalog(&mut self) -> Result<Catalog, Error> {
        use std::collections::BTreeSet;
        let mut partial = false;
        // Checkouts of one project share their servers: a command is read once per name.
        let mut commands: BTreeSet<Box<str>> = BTreeSet::new();
        let mut items: Vec<CatalogItem> = Vec::new();
        let nodes = self.nodes()?;
        for (node, name) in std::iter::once((None, "this gateway")).chain(nodes.iter().filter(|node| node.online).map(|node| (Some(node.id.as_ref()), node.name.as_ref()))) {
            let projects = match self.project_inventory(node) {
                Ok(projects) => projects,
                Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                Err(_) => { partial = true; continue; }
            };
            for project in projects {
                for server in project.mcp.unwrap_or_default() {
                    let definition = if let Some(url) = server.url {
                        if !super::super::system_actions::browser_address(&url) { continue; }
                        ServerSpec { name: server.name, url: Some(url), transport: server.transport, ..Default::default() }
                    } else {
                        if !project.available || server.source.as_ref() != "manifest" || !commands.insert(server.name.clone()) { continue; }
                        match self.project_command(node, &project.directory, &server.name) {
                            Ok(spec) if spec.name == server.name && spec.url.is_none() && spec.command.as_deref().is_some_and(|command| !command.is_empty()) => spec,
                            Ok(_) | Err(Error { kind: ErrorKind::NeedsUpdate | ErrorKind::Status(403 | 404), .. }) => continue,
                            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                            Err(_) => { partial = true; continue; }
                        }
                    };
                    if items.iter().any(|item| item.server.as_ref() == Some(&definition)) { continue; }
                    items.push(CatalogItem {
                        name: definition.name.clone(), description: Some(format!("MCP on {name}").into()), spec: None,
                        server: Some(definition),
                    });
                }
            }
        }
        Ok(Catalog { items, partial })
    }
}

fn edit_server_body(directory: &str, previous: &str, spec: &ServerSpec) -> Result<serde_json::Value, Error> {
    let name = spec.name.as_ref();
    if name.is_empty() || (name != previous && !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))) {
        return Err(ErrorKind::InvalidResponse.into());
    }
    let rename = (previous != name).then(|| json!({(previous):name})).unwrap_or_else(|| json!({}));
    Ok(json!({"directory":directory,"rename_mcp":rename,"servers":[spec]}))
}

#[test]
fn project_server_edit_renames_and_preserves_argument_boundaries() {
    let spec = ServerSpec { name: "renamed-mcp".into(), command: Some("launcher".into()), args: Some(vec!["--flag".into(), "one argument".into()]), cwd: Some("".into()), ..Default::default() };
    let body = edit_server_body("/project", "prior", &spec).unwrap();
    assert_eq!(body["rename_mcp"]["prior"], "renamed-mcp");
    assert_eq!(body["servers"][0]["args"], json!(["--flag", "one argument"]));
}

#[test]
fn project_packages_encode_search_and_keep_catalog_command_arguments() {
    assert_eq!(encode("owner/pkg@v1 + #"), "owner%2Fpkg%40v1%20%2B%20%23");
    let data: Catalog = serde_json::from_str(r#"{"items":[{"name":"Tools","server":{"name":"tools","command":"launcher","args":["one value"]}}]}"#).unwrap();
    let spec = data.items.into_iter().next().unwrap().server.unwrap();
    assert_eq!(spec.args.unwrap()[0].as_ref(), "one value");
}

#[test]
fn project_catalog_reads_the_remote_manifest_and_writes_the_selected_checkout() {
    use crate::{auth::TokenStorage, gateway::Gateway};
    use std::{io::{Read, Write}, net::TcpListener};
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
    let net = std::thread::spawn(move || {
        for (request, reply) in [
            ("POST /api/packages/latest?node=destination", r#"{"packages":[{"module":"a","state":"unknown"}]}"#),
            ("PATCH /api/packages?node=destination", r#"{"installed":true,"updated":[{"module":"a","commit":"actual"}]}"#),
            ("GET /api/projects?directory=%2Fselected&view=selected&node=destination", "invalid"),
            ("DELETE /api/packages?node=destination", ""),
            ("GET /api/projects?directory=%2Fselected&view=selected&node=destination", r#"[{"directory":"/selected"}]"#),
            ("POST /api/packages/undo?node=destination", r#"{"installed":true}"#),
            ("GET /api/projects?directory=%2Fselected&view=selected&node=destination", r#"[{"directory":"/selected"}]"#),
            ("GET /api/library/catalog?q=", r#"{"items":[],"sources":[{"name":"MCP Registry","count":0}]}"#),
            ("GET /api/library/catalog?q=fixture&live=1", r#"{"items":[],"sources":[{"name":"MCP Registry","count":0,"error":"down"}]}"#),
            ("GET /api/mcp/credentials", r#"{"credentials":[{"id":"login-1","label":"My Aquifer","kind":"oauth","match":"https://backup.example.invalid/mcp","status":"connected"},{"id":"key","label":"A key","kind":"env","match":"","status":"connected"}],"callback_url":""}"#),
            ("GET /api/library/packages", r#"[{"module":"github.com/owner/tool","commit":"0123456789","url":"https://github.com/owner/tool"},
                {"module":"github.com/Owner/tool","commit":"bbbb","url":"https://github.com/owner/tool/tree/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                {"module":"github.com/owner/tool/sub","commit":"cccc","url":"https://github.com/owner/tool/tree/dev/topic/sub"}]"#),
            ("GET /api/nodes", r#"[{"id":"source","name":"Source","online":true},{"id":"offline","online":false}]"#),
            ("GET /api/projects?view=inventory", "[]"),
            ("GET /api/projects?view=inventory&node=source", r#"[{"directory":"/source space","available":true,"mcp":[{"name":"fixture","source":"manifest"},{"name":"fixture-plugin","source":"plugin"}]}]"#),
            ("GET /api/projects/mcp-command?name=fixture&directory=%2Fsource%20space&node=source", r#"{"name":"fixture","command":"fixture-launcher","args":["one value"],"cwd":"./tools","env":{"PRIVATE":"source only"}}"#),
            ("PUT /api/projects/settings?node=destination", "{}"),
            ("GET /api/projects?directory=%2Fselected&view=selected&node=destination", r#"[{"directory":"/selected","available":true,"mcp":[{"name":"fixture","source":"manifest"}]}]"#),
        ] {
            let (mut socket, _) = server.accept().unwrap();
            socket.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                headers.push(byte[0]);
            }
            let headers = std::str::from_utf8(&headers).unwrap();
            assert_eq!(headers.lines().next().unwrap(), format!("{request} HTTP/1.1"));
            if !request.starts_with("GET") {
                let len = headers.lines().filter_map(|line| line.split_once(':'))
                    .find(|(key, _)| key.eq_ignore_ascii_case("content-length")).unwrap().1.trim().parse().unwrap();
                let mut body = vec![0; len];
                socket.read_exact(&mut body).unwrap();
                let expected = match request.split_whitespace().next().unwrap() {
                    "DELETE" => json!({"directory":"/selected","module":"a"}),
                    "POST" if request.contains("undo") => json!({"directory":"/selected","undo":"token"}),
                    "POST" => json!({"directory":"/selected","refresh":true}),
                    "PATCH" => json!({"directory":"/selected","modules":[{"module":"a","pin":"a".repeat(40)}]}),
                    _ => json!({
                    "directory":"/selected","servers":[{"name":"fixture","command":"fixture-launcher","args":["one value"],"cwd":"./tools"}],
                }),
                };
                assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), expected);
            }
            let status = if reply.is_empty() { "204 No Content" } else { "200 OK" };
            write!(socket, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        }
    });
    let mut client = Client::new(gateway, TokenStorage {
        save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
    }).unwrap();
    let place = Target { machine: "destination".into(), directory: "/selected".into() };
    let mut run = |action| client.project_package_action(&place, action).unwrap();
    assert!(matches!(run(PackageAction::Latest(true)), PackageReply::Latest(Ok(rows)) if rows[0].state == State::Unknown));
    let pin = Pin { module: "a".into(), pin: "a".repeat(40).into() };
    assert!(matches!(run(PackageAction::Update(vec![pin])), PackageReply::Updated(Ok(edit)) if edit.project.is_none() && &*edit.updated[0].commit == "actual"));
    assert!(matches!(run(PackageAction::Remove("a".into())), PackageReply::Removed(edit) if edit.undo.is_none() && edit.project.is_some()));
    assert!(matches!(run(PackageAction::Undo("token".into())), PackageReply::Restored(Ok(edit)) if edit.project.is_some()));
    let cached = client.public_catalog("").unwrap();
    assert!(!cached.partial && cached.items.is_empty());
    let public = client.public_catalog("fixture").unwrap();
    assert!(public.partial && public.items.is_empty(), "a source that failed is not hidden");
    let own = client.own_catalog().unwrap().items;
    assert_eq!(own.iter().map(|item| &*item.name).collect::<Vec<_>>(), ["My Aquifer", "github.com/owner/tool", "github.com/owner/tool/sub"]);
    assert_eq!(own[1].spec.as_deref(), Some("github.com/owner/tool"));
    assert_eq!(own[2].spec.as_deref(), Some("github.com/owner/tool/sub@dev/topic"));
    let server = own[0].server.as_ref().unwrap();
    assert_eq!((&*server.name, server.login.as_deref()), ("My-Aquifer", Some("login-1")), "found by the name given in Settings, and keeps that sign-in");
    let mut catalog = client.mesh_catalog().unwrap();
    assert!(!catalog.partial);
    assert_eq!(catalog.items.len(), 1);
    let item = catalog.items.remove(0);
    assert_eq!(item.description.as_deref(), Some("MCP on Source"));
    let PackageReply::Installed(Ok(Some(project))) = client.project_package_action(&place, PackageAction::InstallServer(item.server.unwrap())).unwrap() else { panic!("expected applied project") };
    assert_eq!(project.mcp.unwrap()[0].name.as_ref(), "fixture");
    net.join().unwrap();
}
