use super::{Project, Target, decode, encode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ureq::http::Method;

#[derive(Default, Deserialize)]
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

#[derive(Clone, Default, Deserialize)]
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

#[derive(Clone, Default, Deserialize, Serialize)]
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
            PackageAction::InstallServer(server) => {
                let mut body =
                    serde_json::to_value(server).map_err(|_| ErrorKind::InvalidResponse)?;
                body["directory"] = json!(directory);
                body["restart"] = json!(true);
                (Method::POST, "/api/mcp/servers", body)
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
                let path = place.path(&format!("/api/projects/mcp-command?name={}", encode(&name)));
                return decode(self.read(&path, Some(&place.machine), Timeout::Default)?).map(PackageReply::ServerDefinition);
            }
            PackageAction::EditServer { previous, spec } => {
                let body = edit_server_body(directory, &previous, &spec)?;
                self.project_write(place, Method::PUT, "/api/projects/settings", body)?;
                return self.project(place).map(PackageReply::ServerEdited);
            }
            PackageAction::Draft(action) => return self.project_drafts(place, action).map(PackageReply::Draft),
            PackageAction::Connect(server) => {
                let address = server.url.as_deref().ok_or(ErrorKind::InvalidResponse)?;
                if !super::super::system_actions::browser_address(address) {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                let login = self.start_mcp_login(address, &server.name, "/settings/connections")?;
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
    fn mesh_catalog(&mut self, query: &str) -> Result<Catalog, Error> {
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
        let mut servers = BTreeSet::new();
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
            for server in projects.into_iter().flat_map(|project| project.mcp.unwrap_or_default()) {
                let Some(url) = server.url.filter(|url| super::super::system_actions::browser_address(url)) else { continue; };
                if !(server.name.to_lowercase().contains(&needle) || url.to_lowercase().contains(&needle))
                    || !servers.insert((server.name.clone(), url.clone(), server.transport.clone())) {
                    continue;
                }
                items.push(CatalogItem {
                    name: server.name.clone(), description: Some(format!("MCP on {name}").into()), spec: None,
                    server: Some(ServerSpec { name: server.name, url: Some(url), transport: server.transport, ..Default::default() }),
                });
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
