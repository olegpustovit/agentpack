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
    pub direct: bool,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Server {
    pub name: Box<str>,
    pub disabled: bool,
    pub status: Box<str>,
    pub url: Option<Box<str>>,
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

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Catalog {
    pub items: Vec<CatalogItem>,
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
    Connect(Server),
    CheckLogin(Server, Box<str>),
    Bind(Server, Box<str>),
}

pub enum PackageReply {
    Catalog(Catalog),
    Project(Option<Project>),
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
                // The public catalogue is served by the current gateway, with server-side caching.
                let path = format!("/api/library/catalog?q={}", encode(&value));
                return decode(self.read(&path, None, Timeout::Minute)?).map(PackageReply::Catalog);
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

#[test]
fn project_packages_encode_search_and_keep_catalog_command_arguments() {
    assert_eq!(encode("owner/pkg@v1 + #"), "owner%2Fpkg%40v1%20%2B%20%23");
    let data: Catalog = serde_json::from_str(r#"{"items":[{"name":"Tools","server":{"name":"tools","command":"launcher","args":["one value"]}}]}"#).unwrap();
    let spec = data.items.into_iter().next().unwrap().server.unwrap();
    assert_eq!(spec.args.unwrap()[0].as_ref(), "one value");
}
