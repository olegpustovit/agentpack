use super::{Project, Target, decode, encode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ureq::http::Method;

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Package {
    pub name: Box<str>,
    pub module: Box<str>,
    pub commit: Box<str>,
    pub content_hash: Box<str>,
    pub cache_key: Box<str>,
    pub url: Box<str>,
    pub direct: bool,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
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
}

impl ServerSpec {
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

pub enum PackageAction {
    Search(Box<str>),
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
    Catalog(Catalog),
    Project(Option<Project>),
    ServerDefinition(ServerSpec),
    ServerEdited(Option<Project>),
    Draft(super::drafts::Reply),
    Login(Server, super::super::system_panes::McpLogin),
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
        let (method, path, body) = match action {
            PackageAction::Search(value) => {
                return self.mesh_catalog(&value).map(PackageReply::Catalog);
            }
            PackageAction::Install(spec) => (
                Method::POST,
                "/api/packages",
                json!({"directory":directory,"spec":spec,"restart":true}),
            ),
            PackageAction::Remove(module) => (
                Method::DELETE,
                "/api/packages",
                json!({"directory":directory,"module":module}),
            ),
            PackageAction::InstallServer(server) => (
                Method::PUT,
                "/api/projects/settings",
                json!({"directory":directory,"servers":[server]}),
            ),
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
                let login = self.connect_server(&server)?;
                return Ok(PackageReply::Login(server, login));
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
        self.project_write(place, method, path, body)?;
        self.project(place).map(PackageReply::Project)
    }
}

impl Client {
    pub(crate) fn connect_server(&mut self, server: &Server) -> Result<super::super::system_panes::McpLogin, Error> {
        let address = server.url.as_deref().ok_or(ErrorKind::InvalidResponse)?;
        if !super::super::system_actions::browser_address(address) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        self.start_mcp_login(address, &server.name, "/settings/connections")
    }

    pub(crate) fn project_command(&mut self, node: Option<&str>, directory: &str, name: &str) -> Result<ServerSpec, Error> {
        let path = format!("/api/projects/mcp-command?name={}&directory={}", encode(name), encode(directory));
        decode(self.read(&path, node, Timeout::Default)?)
    }

    pub(crate) fn mesh_catalog(&mut self, query: &str) -> Result<Catalog, Error> {
        use std::collections::BTreeSet;
        #[derive(Deserialize)]
        struct Pin {
            module: Box<str>, commit: Box<str>, url: Box<str>,
            #[serde(default)] name: Box<str>,
        }
        let public: Result<Catalog, Error> = self.read(&format!("/api/library/catalog?q={}", encode(query)), None, Timeout::Minute).and_then(decode);
        if matches!(&public, Err(error) if error.kind == ErrorKind::SignedOut) { return public; }
        let mut partial = public.is_err();
        let public = public.unwrap_or_default();
        let mut seen: BTreeSet<Box<str>> = BTreeSet::new();
        let mut items = Vec::new();
        let nodes = match self.nodes() {
            Ok(nodes) => nodes,
            Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
            Err(_) => { partial = true; Vec::new() }
        };
        let needle = query.to_lowercase();
        for (node, name) in std::iter::once((None, "this gateway")).chain(nodes.iter().filter(|node| node.online).map(|node| (Some(node.id.as_ref()), node.name.as_ref()))) {
            let pins: Result<Vec<Pin>, Error> = self.read("/api/library/packages", node, Timeout::Default).and_then(decode);
            let pins = match pins {
                Ok(pins) => pins,
                Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                Err(_) => { partial = true; Vec::new() }
            };
            for pin in pins {
                if pin.url.starts_with("file:") || pin.url.as_ref() == "<local>" || pin.module.is_empty() || pin.commit.is_empty()
                    || !(pin.name.to_lowercase().contains(&needle) || pin.module.to_lowercase().contains(&needle)) {
                    continue;
                }
                let spec: Box<str> = format!("{}@{}", pin.module, pin.commit).into();
                if !seen.insert(spec.clone()) { continue; }
                let suffix = pin.commit.get(..7).unwrap_or(&pin.commit);
                items.push(CatalogItem {
                    name: if pin.name.is_empty() { pin.module } else { pin.name },
                    description: Some(format!("Pinned on {name} · {suffix}").into()), spec: Some(spec), server: None,
                });
            }
            let projects = match self.projects(node) {
                Ok(projects) => projects,
                Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                Err(_) => { partial = true; continue; }
            };
            for project in projects {
                for server in project.mcp.unwrap_or_default() {
                    let name_matches = server.name.to_lowercase().contains(&needle);
                    let definition = if let Some(url) = server.url {
                        if !super::super::system_actions::browser_address(&url)
                            || !(name_matches || url.to_lowercase().contains(&needle)) { continue; }
                        ServerSpec { name: server.name, url: Some(url), transport: server.transport, ..Default::default() }
                    } else {
                        if !name_matches || !project.available || server.source.as_ref() != "manifest" { continue; }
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
        items.extend(public.items.into_iter().filter(|item| item.spec.as_ref().is_none_or(|spec| !seen.contains(spec))));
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
            ("GET /api/library/catalog?q=fixture", r#"{"items":[]}"#),
            ("GET /api/nodes", r#"[{"id":"source","name":"Source","online":true},{"id":"offline","online":false}]"#),
            ("GET /api/library/packages", "[]"),
            ("GET /api/projects", "[]"),
            ("GET /api/library/packages?node=source", "[]"),
            ("GET /api/projects?node=source", r#"[{"directory":"/source space","available":true,"mcp":[{"name":"fixture","source":"manifest"},{"name":"fixture-plugin","source":"plugin"}]}]"#),
            ("GET /api/projects/mcp-command?name=fixture&directory=%2Fsource%20space&node=source", r#"{"name":"fixture","command":"fixture-launcher","args":["one value"],"cwd":"./tools","env":{"PRIVATE":"source only"}}"#),
            ("PUT /api/projects/settings?node=destination", "{}"),
            ("GET /api/projects?directory=%2Fselected&node=destination", r#"[{"directory":"/selected","available":true,"mcp":[{"name":"fixture","source":"manifest"}]}]"#),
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
            if request.starts_with("PUT") {
                let len = headers.lines().filter_map(|line| line.split_once(':'))
                    .find(|(key, _)| key.eq_ignore_ascii_case("content-length")).unwrap().1.trim().parse().unwrap();
                let mut body = vec![0; len];
                socket.read_exact(&mut body).unwrap();
                assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), json!({
                    "directory":"/selected","servers":[{"name":"fixture","command":"fixture-launcher","args":["one value"],"cwd":"./tools"}],
                }));
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        }
    });
    let mut client = Client::new(gateway, TokenStorage {
        save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
    }).unwrap();
    let place = Target { machine: "destination".into(), directory: "/selected".into() };
    let PackageReply::Catalog(mut catalog) = client.project_package_action(&place, PackageAction::Search("fixture".into())).unwrap() else { panic!("expected catalog") };
    assert!(!catalog.partial);
    assert_eq!(catalog.items.len(), 1);
    let item = catalog.items.remove(0);
    assert_eq!(item.description.as_deref(), Some("MCP on Source"));
    let PackageReply::Project(Some(project)) = client.project_package_action(&place, PackageAction::InstallServer(item.server.unwrap())).unwrap() else { panic!("expected applied project") };
    assert_eq!(project.mcp.unwrap()[0].name.as_ref(), "fixture");
    net.join().unwrap();
}
