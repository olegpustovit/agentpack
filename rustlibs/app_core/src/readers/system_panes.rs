use super::{crew, decode, threads};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::store::Gateway;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use ureq::http::{Method, Uri};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct PeerStatus {
    pub contacts: Option<BTreeMap<Box<str>, Contact>>,
    pub peers: Option<Vec<Peer>>,
}

#[derive(Deserialize)]
pub struct Peer {
    pub node: Box<str>,
    pub mesh: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Contact {
    pub schema_version: Option<u32>,
    pub lag: Option<u64>,
    pub at: Option<Box<str>>,
    pub last_sync: Option<Box<str>>,
    pub error: Option<Box<str>>,
    pub needs_trust: bool,
    pub needs_update: bool,
    pub reachable: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct GitIdentities {
    pub default: Option<Box<str>>,
    pub identities: Option<Vec<GitIdentity>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct GitIdentity {
    pub id: Box<str>,
    pub label: Box<str>,
    pub name: Box<str>,
    pub email: Box<str>,
    pub github: Option<GitHub>,
    pub github_ssh_aliases: Vec<Box<str>>,
    pub key: Option<GitKey>,
}

#[derive(Deserialize)]
pub struct GitHub {
    pub login: Box<str>,
    #[serde(default = "connected")]
    pub connected: bool,
    pub verified_emails: Option<Vec<Box<str>>>,
    pub noreply: Option<Box<str>>,
    #[serde(default)]
    pub scopes: Vec<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct GitHubProfile {
    pub login: Box<str>,
    pub name: Box<str>,
    pub verified_emails: Vec<Box<str>>,
    pub noreply: Box<str>,
}

pub struct GitHubIdentityDraft {
    pub login: Box<str>,
    pub name: Box<str>,
    pub email: Box<str>,
    pub label: Box<str>,
    pub create_key: bool,
    pub upload: bool,
}

#[derive(Clone)]
pub struct GitImportCandidate {
    pub name: Box<str>,
    pub email: Box<str>,
    pub machine: Box<str>,
    pub keys: Vec<GitImportKey>,
    pub key: Option<usize>,
}

#[derive(Clone)]
pub struct GitImportKey {
    node: Option<Box<str>>,
    path: Box<str>,
    pub label: Box<str>,
}

const fn connected() -> bool {
    true
}

#[derive(Deserialize)]
pub struct GitKey {
    pub fingerprint: Box<str>,
    #[serde(default)]
    pub public_key: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Connections {
    pub credentials: Option<Vec<Connection>>,
}

#[derive(Deserialize)]
pub struct Connection {
    pub id: Box<str>,
    pub label: Box<str>,
    pub kind: Box<str>,
    #[serde(rename = "match")]
    pub server: Option<Box<str>>,
    pub status: Box<str>,
    pub names: Option<Vec<Box<str>>>,
    pub plugins: Option<Vec<Box<str>>>,
}

#[derive(Deserialize)]
pub struct McpLogin {
    #[serde(default)]
    pub login: Box<str>,
    pub authorize_url: Box<str>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpLoginState { Pending, Connected, Failed }

#[derive(Deserialize)]
pub struct McpLoginResult {
    pub status: McpLoginState,
    pub credential_id: Option<Box<str>>,
}

pub fn connection_host(address: &str) -> Option<Box<str>> {
    let uri = address.parse::<Uri>().ok()?;
    uri.host().map(Into::into)
}

pub fn format_omp(value: &Value) -> Box<str> {
    match value {
        Value::Null => "Not set".into(),
        Value::Bool(true) => "On".into(),
        Value::Bool(false) => "Off".into(),
        Value::Number(number) => number.to_string().into(),
        Value::String(text) => text.as_str().into(),
        Value::Array(values) if values.is_empty() => "None".into(),
        Value::Array(values) => format!("{} items", values.len()).into(),
        Value::Object(values) if values.is_empty() => "None".into(),
        Value::Object(values) => format!("{} entries", values.len()).into(),
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct OmpSettings {
    pub schema: Option<Vec<OmpSetting>>,
    pub values: Option<Value>,
    pub network: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct OmpSetting {
    pub key: Box<str>,
    pub tab: Box<str>,
    pub group: Option<Box<str>>,
    pub label: Option<Box<str>>,
    pub description: Option<Box<str>>,
    pub default: Option<Value>,
    #[serde(rename = "type")]
    pub kind: Box<str>,
}

#[derive(Deserialize)]
pub struct OmpModel {
    pub selector: Box<str>,
    pub name: Box<str>,
    #[serde(default = "chat_model")]
    pub kind: Box<str>,
    #[serde(default)]
    pub thinking: Vec<Box<str>>,
}

#[derive(Default)]
pub struct OmpCatalog {
    pub models: Vec<OmpModel>,
    pub missing: BTreeMap<Box<str>, OmpAvailability>,
    pub older: Box<str>,
    pub unavailable: Box<str>,
}

pub struct OmpAvailability {
    pub message: Box<str>,
    pub machine: Box<str>,
}

fn merge_omp_catalogs(rows: Vec<(crate::store::Gateway, Result<Vec<OmpModel>, Error>)>) -> OmpCatalog {
    use std::collections::BTreeSet;
    let mut models = BTreeMap::new();
    let mut available = Vec::new();
    let mut older = Vec::new();
    let mut unavailable = Vec::new();
    for (node, catalog) in rows {
        match catalog {
            Ok(catalog) => {
                let mut providers = BTreeSet::new();
                for model in catalog {
                    if let Some((provider, _)) = model.selector.split_once('/') {
                        providers.insert(Box::<str>::from(provider));
                        models.entry(model.selector.clone()).or_insert(model);
                    }
                }
                available.push((node, providers));
            }
            Err(error) if matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404)) => older.push(node.name),
            Err(_) => unavailable.push(node.name),
        }
    }
    let mut missing = BTreeMap::new();
    for (provider, _) in models.keys().filter_map(|selector| selector.split_once('/')) {
        if missing.contains_key(provider) { continue; }
        let absent = available.iter().filter(|(_, providers)| !providers.contains(provider)).map(|(node, _)| node).collect::<Vec<_>>();
        if let Some(node) = absent.first() {
            let names = absent.iter().map(|node| node.name.as_ref()).collect::<Vec<_>>().join(", ");
            missing.insert(provider.into(), OmpAvailability {
                message: format!("Not signed in on {names}").into(), machine: node.id.clone(),
            });
        }
    }
    OmpCatalog {
        models: models.into_values().collect(), missing,
        older: if older.is_empty() { "".into() } else { format!("Needs update on {}", older.join(", ")).into() },
        unavailable: if unavailable.is_empty() { "".into() } else { format!("Couldn't load models on {}", unavailable.join(", ")).into() },
    }
}

fn chat_model() -> Box<str> { "chat".into() }

#[test]
fn omp_catalog_merges_peer_models_and_keeps_unknown_availability_distinct() {
    let node = |name: &str| crate::store::Gateway { id: name.into(), name: name.into(), ..Default::default() };
    let model = |selector: &str| OmpModel { selector: selector.into(), name: selector.into(), kind: "chat".into(), thinking: Vec::new() };
    let catalog = merge_omp_catalogs(vec![
        (node("Desktop"), Ok(vec![model("claude/fast")])),
        (node("Lab"), Ok(vec![model("openai/fast")])),
        (node("Server"), Ok(vec![model("claude/fast")])),
        (node("Old"), Err(ErrorKind::NeedsUpdate.into())),
        (node("Unreachable"), Err(ErrorKind::Unreachable.into())),
    ]);
    assert_eq!(catalog.models.len(), 2);
    assert_eq!(catalog.missing["claude"].message.as_ref(), "Not signed in on Lab");
    assert_eq!(catalog.missing["openai"].message.as_ref(), "Not signed in on Desktop, Server");
    assert_eq!(catalog.missing["openai"].machine.as_ref(), "Desktop");
    assert_eq!(catalog.older.as_ref(), "Needs update on Old");
    assert_eq!(catalog.unavailable.as_ref(), "Couldn't load models on Unreachable");
}

fn omp_value(kind: &str, input: &str) -> Result<Value, ErrorKind> {
    if matches!(kind, "string" | "enum") {
        return Ok(json!(input));
    }
    let value: Value = serde_json::from_slice(input.as_bytes()).map_err(|_| ErrorKind::InvalidResponse)?;
    let matches_kind = match kind {
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "record" => value.is_object(),
        _ => false,
    };
    matches_kind.then_some(value).ok_or(ErrorKind::InvalidResponse)
}

impl OmpSettings {
    pub fn inherited(&self, key: &str) -> Option<&Value> {
        lookup(self.values.as_ref()?, key)
    }

    pub fn overridden(&self, key: &str) -> Option<&Value> {
        lookup(self.network.as_ref()?, key)
    }
}

fn lookup<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).or_else(|| {
        key.split('.')
            .try_fold(value, |field, part| field.get(part))
    })
}

#[derive(Deserialize)]
pub struct Receipt {
    pub summary: Option<Box<str>>,
    pub instructions: Option<Box<str>>,
    pub usage: Option<ReceiptUsage>,
    pub harness: Option<Box<str>>,
    #[serde(alias = "reason")]
    pub harness_reason: Option<Box<str>>,
    pub model: Option<Box<str>>,
    #[serde(flatten)]
    pub detail: ReceiptDetail,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ReceiptDetail {
    pub instructions_tokens: Option<u64>,
    pub memories_tokens: Option<u64>,
    pub memories: Option<Vec<ReceiptMemory>>,
    #[serde(alias = "omitted_memories")]
    pub not_loaded: Option<Vec<ReceiptMemory>>,
    pub summary_tokens: Option<u64>,
    pub covered_posts: Option<u64>,
    pub context_start_seq: Option<u64>,
    pub posts_count: Option<u64>,
    pub posts_tokens: Option<u64>,
    pub results_tokens: Option<u64>,
    pub results: Option<Vec<ReceiptResult>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum ReceiptMemory {
    Legacy(Box<str>),
    Fact { id: Box<str>, scope: Option<Box<str>>, text: Option<Box<str>> },
}

#[derive(Deserialize)]
pub struct ReceiptResult {
    #[serde(alias = "title")]
    pub name: Option<Box<str>>,
    pub tokens: Option<u64>,
    pub bytes: Option<u64>,
}

#[derive(Deserialize)]
pub struct ReceiptUsage {
    pub used: Option<u64>,
    pub size: Option<u64>,
}

pub struct AgentDraft<'a> {
    pub id: Option<&'a str>,
    pub rev: u64,
    pub name: &'a str,
    pub job: &'a str,
    pub instructions: &'a str,
    pub builds: &'a str,
    pub builds_max: u32,
    pub seed: i64,
    pub traits: &'a crew::Traits,
    pub handles: Vec<&'a str>,
    pub hands_off: &'a str,
    pub done_when: &'a str,
    pub projects: &'a [crew::AgentProject],
    pub exclude_projects: &'a [Box<str>],
    pub exclude_machines: &'a [Box<str>],
}

pub enum GitHubLogin<'a> {
    Start(&'a str),
    Status(&'a str),
    Cancel(&'a str),
}

pub const BASE_GITHUB_SCOPES: [&str; 6] = ["repo", "read:org", "gist", "admin:public_key", "admin:ssh_signing_key", "user:email"];

fn github_scopes(input: &str) -> Option<Vec<&str>> {
    let mut scopes = BASE_GITHUB_SCOPES.to_vec();
    for scope in input.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()) {
        if scope.len() > 80 || scopes.len() >= 64
            || !scope.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-'))
        {
            return None;
        }
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    Some(scopes)
}

pub const AGENT_APPROVAL: &str = "agentpack:agents";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Variable,
    Header,
}

pub fn can_share_with_agents(name: &str) -> bool {
    !["PATH", "HOME", "SHELL"].iter().any(|reserved| reserved.eq_ignore_ascii_case(name))
        && !["LD_", "DYLD_", "AGENTPACK_", "GIT_"].into_iter().any(|prefix| {
            name.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
}

impl Client {
    pub fn github_identity_login(&mut self, action: GitHubLogin<'_>) -> Result<Option<super::system_actions::LoginStep>, Error> {
        const BASE: &str = "/api/git-identities/github/login";
        let (method, path, body) = match action {
            GitHubLogin::Start(input) => {
                let scopes = github_scopes(input).ok_or(ErrorKind::InvalidResponse)?;
                (Method::POST, BASE.to_owned(), Some(json!({"method":"browser","scopes":scopes}).to_string()))
            }
            GitHubLogin::Status(id) => (Method::GET, format!("{BASE}/{}", id_component(id)?), None),
            GitHubLogin::Cancel(id) => (Method::DELETE, format!("{BASE}/{}", id_component(id)?), None),
        };
        let returns_step = method != Method::DELETE;
        let response = self.request(method, &path, body.as_deref().map(str::as_bytes), write_options())?;
        if returns_step {
            super::system_actions::read_login(response).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn attach_github_identity(&mut self, id: &str, login: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        let login = id_component(login)?;
        let body = json!({"github_login":login}).to_string();
        self.request(Method::PUT, &format!("/api/git-identities/{id}/github"), Some(body.as_bytes()), write_options())?;
        Ok(())
    }

    pub fn github_identity_profile(&mut self, login: &str) -> Result<GitHubProfile, Error> {
        let id = id_component(login)?;
        let profile: GitHubProfile = decode(self.read(&format!("/api/git-identities/github/login/{id}/profile"), None, Timeout::Default)?)?;
        if profile.login.is_empty() {
            return Err(ErrorKind::InvalidResponse.into());
        }
        Ok(profile)
    }

    pub fn create_github_identity(&mut self, draft: &GitHubIdentityDraft) -> Result<(), Error> {
        let login = id_component(&draft.login)?;
        let body = json!({"label":draft.label,"name":draft.name,"email":draft.email,"github_login":login,
            "key":if draft.create_key { "create" } else { "none" }, "upload":draft.create_key && draft.upload}).to_string();
        self.request(Method::POST, "/api/git-identities", Some(body.as_bytes()), write_options())?;
        Ok(())
    }

    pub fn git_import_candidates(&mut self) -> Result<Vec<GitImportCandidate>, Error> {
        #[derive(Deserialize)]
        struct Key { path: Box<str>, state: Box<str> }
        #[derive(Deserialize)]
        struct Scan { name: Box<str>, email: Box<str>, keys: Vec<Key> }
        let known = self.git_identities()?.identities.unwrap_or_default();
        let peers = self.nodes()?;
        let mut candidates = BTreeMap::new();
        for (node, name) in std::iter::once((None, "This gateway")).chain(peers.iter().filter(|peer| peer.online).map(|peer| (Some(peer.id.as_ref()), peer.name.as_ref()))) {
            let result: Result<Scan, Error> = self.read("/api/git-identities/scan", node, Timeout::Default).and_then(decode);
            let scan = match result {
                Ok(scan) => scan,
                Err(error) if node.is_none() || error.kind == ErrorKind::SignedOut => return Err(error),
                Err(_) => continue,
            };
            if scan.name.is_empty() || !scan.email.contains('@') || known.iter().any(|row| row.email.eq_ignore_ascii_case(&scan.email)) { continue; }
            let candidate = candidates.entry(scan.email.to_ascii_lowercase()).or_insert(GitImportCandidate {
                name: scan.name, email: scan.email, machine: name.into(), keys: Vec::new(), key: None,
            });
            for key in scan.keys.into_iter().filter(|key| key.state.as_ref() == "importable") {
                let filename = key.path.rsplit(['/', '\\']).next().unwrap_or(&key.path);
                let label = format!("{filename} · {name}").into();
                candidate.keys.push(GitImportKey { node: node.map(Box::from), path: key.path, label });
            }
        }
        Ok(candidates.into_values().collect())
    }

    pub fn import_git_identities(&mut self, candidates: &[GitImportCandidate]) -> Result<(), Error> {
        if candidates.is_empty() { return Err(ErrorKind::InvalidResponse.into()); }
        let batches = git_import_batches(candidates)?;
        for (node, items) in batches {
            let body = json!({"items":items}).to_string();
            let options = Options { node, timeout: Some(Duration::from_secs(60)), ..Options::default() };
            self.request(Method::POST, "/api/git-identities/import", Some(body.as_bytes()), options)?;
        }
        Ok(())
    }

    pub fn disconnect_github_identity(&mut self, id: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        self.request(Method::DELETE, &format!("/api/git-identities/{id}/github"), None, write_options())?;
        Ok(())
    }

    pub fn update_git_identity_email(&mut self, id: &str, email: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        let body = json!({"email":email}).to_string();
        self.request(Method::PATCH, &format!("/api/git-identities/{id}"), Some(body.as_bytes()), write_options())?;
        Ok(())
    }

    pub fn create_git_identity(
        &mut self,
        label: &str,
        name: &str,
        email: &str,
    ) -> Result<(), Error> {
        let body = json!({"label":label,"name":name,"email":email,"key":"create"}).to_string();
        self.request(
            Method::POST,
            "/api/git-identities",
            Some(body.as_bytes()),
            write_options(),
        )?;
        Ok(())
    }

    pub fn default_git_identity(&mut self, id: &str) -> Result<(), Error> {
        let body = json!({"id":id}).to_string();
        self.request(
            Method::PUT,
            "/api/git-identities/default",
            Some(body.as_bytes()),
            write_options(),
        )?;
        Ok(())
    }

    pub fn delete_git_identity(&mut self, id: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        self.request(
            Method::DELETE,
            &format!("/api/git-identities/{id}"),
            None,
            write_options(),
        )?;
        Ok(())
    }

    pub fn save_secret(
        &mut self, id: Option<&str>, kind: SecretKind, address: &str, label: &str, values: &[(String, String)],
    ) -> Result<Connection, Error> {
        let address = address.trim();
        let label = label.trim();
        let kind_name = match kind {
            SecretKind::Variable if !label.is_empty() => "env",
            SecretKind::Header if super::system_actions::browser_address(address) => "header",
            _ => return Err(ErrorKind::InvalidResponse.into()),
        };
        let mut fields = BTreeMap::new();
        for (name, value) in values {
            let name = name.trim();
            let valid = match kind {
                SecretKind::Variable => super::project::valid_env_name(name),
                SecretKind::Header => ureq::http::HeaderName::from_bytes(name.as_bytes()).is_ok()
                    && ureq::http::HeaderValue::from_str(value).is_ok(),
            };
            if !valid || value.is_empty() || fields.insert(name, value).is_some() {
                return Err(ErrorKind::InvalidResponse.into());
            }
        }
        if fields.is_empty() {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let (method, path, body) = if let Some(id) = id {
            let id = id_component(id)?;
            (Method::PATCH, format!("/api/mcp/credentials/{id}"), json!({"values":fields}))
        } else {
            (Method::POST, "/api/mcp/credentials".into(), json!({"kind":kind_name,"url":address,"label":label,"values":fields}))
        };
        let row: Connection = decode(self.request(method, &path, Some(body.to_string().as_bytes()), write_options())?)?;
        if id.is_some_and(|id| id != row.id.as_ref()) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        Ok(row)
    }

    pub fn change_connection_approval(&mut self, id: &str, module: &str, grant: bool) -> Result<(), Error> {
        let id = id_component(id)?;
        let module = module.trim();
        if module.is_empty() {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = json!({"module": module}).to_string();
        self.request(
            if grant { Method::POST } else { Method::DELETE },
            &format!("/api/mcp/credentials/{id}/approvals"),
            Some(body.as_bytes()), write_options(),
        )?;
        Ok(())
    }

    pub fn remove_connection(&mut self, id: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        self.request(
            Method::DELETE,
            &format!("/api/mcp/credentials/{id}"),
            None,
            write_options(),
        )?;
        Ok(())
    }

    pub fn start_connection(&mut self, address: &str, label: &str) -> Result<Box<str>, Error> {
        self.start_mcp_login(address, label, "/settings/connections").map(|login| login.authorize_url)
    }

    pub fn start_mcp_login(&mut self, address: &str, label: &str, return_to: &str) -> Result<McpLogin, Error> {
        let body = json!({"url":address,"label":label,"return_to":return_to}).to_string();
        let response: McpLogin = decode(self.request(
            Method::POST,
            "/api/mcp/logins",
            Some(body.as_bytes()),
            Options { timeout: Some(Duration::from_secs(30)), ..Options::default() },
        )?)?;
        if !super::system_actions::browser_address(&response.authorize_url)
            || response.authorize_url.parse::<Uri>().ok().and_then(|uri| uri.authority().cloned()).is_some_and(|authority| authority.as_str().contains('@'))
        {
            return Err(ErrorKind::InvalidResponse.into());
        }
        Ok(response)
    }

    pub fn mcp_login_state(&mut self, login: &str) -> Result<McpLoginState, Error> {
        self.mcp_login_result(login).map(|result| result.status)
    }

    pub fn mcp_login_result(&mut self, login: &str) -> Result<McpLoginResult, Error> {
        let login = id_component(login)?;
        decode(self.read(&format!("/api/mcp/logins/{login}"), None, Timeout::Default)?)
    }

    pub fn edit_memory(
        &mut self,
        id: &str,
        operation: &str,
        text: Option<&str>,
    ) -> Result<(), Error> {
        let id = id_component(id)?;
        let mut body = json!({"op":operation});
        if let Some(text) = text {
            body["text"] = json!(text);
        }
        self.request(
            Method::PATCH,
            &format!("/api/crew/memories/{id}"),
            Some(body.to_string().as_bytes()),
            write_options(),
        )?;
        Ok(())
    }

    pub fn edit_omp(&mut self, key: &str, kind: Option<&str>, value: &str) -> Result<(), Error> {
        if !key.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        }) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = kind
            .map(|kind| {
                let value = omp_value(kind, value)?;
                Ok::<_, ErrorKind>(json!({"value":value}).to_string())
            })
            .transpose()?;
        let method = if body.is_some() {
            Method::PUT
        } else {
            Method::DELETE
        };
        self.request(
            method,
            &format!("/api/omp/settings/{key}"),
            body.as_deref().map(str::as_bytes),
            write_options(),
        )?;
        Ok(())
    }

    pub fn replication_status(&mut self) -> Result<PeerStatus, Error> {
        decode(self.read("/api/library/replication/peers", None, Timeout::Default)?)
    }

    pub fn removed_peers(&mut self) -> Result<Vec<Gateway>, Error> {
        decode(self.read(
            "/api/library/replication/removed-peers",
            None,
            Timeout::Default,
        )?)
    }

    pub fn add_removed_peer(&mut self, id: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        let body = json!({"peer":id}).to_string();
        self.request(
            Method::POST,
            "/api/library/replication/peers",
            Some(body.as_bytes()),
            write_options(),
        )?;
        Ok(())
    }

    pub fn remove_peer(&mut self, id: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        self.request(
            Method::DELETE,
            &format!("/api/library/replication/peers/{id}"),
            None,
            write_options(),
        )?;
        Ok(())
    }

    pub fn git_identities(&mut self) -> Result<GitIdentities, Error> {
        decode(self.read("/api/git-identities", None, Timeout::Default)?)
    }

    pub fn connections(&mut self) -> Result<Connections, Error> {
        decode(self.read("/api/mcp/credentials", None, Timeout::Default)?)
    }

    pub fn omp_settings(&mut self) -> Result<OmpSettings, Error> {
        decode(self.read("/api/omp/settings", None, Timeout::Default)?)
    }

    pub fn omp_models(&mut self) -> Result<OmpCatalog, Error> {
        let local = self.omp_models_on(None)?;
        let mut rows = vec![(crate::store::Gateway { id: "local".into(), name: "this gateway".into(), ..Default::default() }, Ok(local))];
        let nodes = self.nodes()?;
        for node in nodes.into_iter().filter(|node| node.online) {
            let models = if node.needs_update { Err(ErrorKind::NeedsUpdate.into()) } else { self.omp_models_on(Some(&node.id)) };
            rows.push((node, models));
        }
        Ok(merge_omp_catalogs(rows))
    }

    fn omp_models_on(&mut self, node: Option<&str>) -> Result<Vec<OmpModel>, Error> {
        #[derive(Deserialize)]
        struct Catalog { models: Vec<OmpModel> }
        let mut catalog: Catalog = decode(self.read("/api/omp/models", node, Timeout::Default)?)?;
        catalog.models.retain(|model| model.selector.split_once('/').is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty()));
        Ok(catalog.models)
    }

    pub fn crew_receipt(&mut self, thread: &str, turn: &str) -> Result<Receipt, Error> {
        let thread = id_component(thread)?;
        let turn = id_component(turn)?;
        decode(self.read(
            &format!("/api/crew/threads/{thread}/turns/{turn}/receipt"),
            None,
            Timeout::Default,
        )?)
    }

    pub fn save_crew_agent(&mut self, draft: &AgentDraft<'_>) -> Result<crew::Agent, Error> {
        let (method, path, body) = if let Some(id) = draft.id {
            let id = id_component(id)?;
            (Method::PATCH, format!("/api/crew/agents/{id}"), json!({
                "name":draft.name.trim(), "seed":draft.seed, "traits":draft.traits, "instructions":draft.instructions,
                "job":draft.job.trim(), "handles":draft.handles, "hands_off":draft.hands_off, "done_when":draft.done_when,
                "builds":draft.builds, "builds_max":draft.builds_max, "projects":draft.projects,
                "exclude_projects":draft.exclude_projects, "exclude_machines":draft.exclude_machines, "rev":draft.rev,
            }))
        } else {
            // An empty name is chosen by the gateway, which also picks the coding agent.
            let name = Some(draft.name.trim()).filter(|name| !name.is_empty());
            let mut body = json!({"job":draft.job.trim(), "seed":draft.seed, "traits":draft.traits});
            if let Some(name) = name { body["name"] = json!(name); }
            (Method::POST, "/api/crew/agents".to_owned(), body)
        };
        decode(self.request(
            method,
            &path,
            Some(body.to_string().as_bytes()),
            write_options(),
        )?)
    }

    pub fn retire_crew_agent(&mut self, id: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        self.request(Method::DELETE, &format!("/api/crew/agents/{id}"), None, write_options())?;
        Ok(())
    }

    pub fn create_crew_thread(
        &mut self,
        id: Option<&str>,
        agents: &[Box<str>],
        title: &str,
    ) -> Result<threads::Thread, Error> {
        let lead = agents.first().ok_or(ErrorKind::InvalidResponse)?;
        let body = json!({"title":title,"agents":agents,"lead":lead}).to_string();
        let result = if let Some(id) = id {
            let id = id_component(id)?;
            self.request(Method::PUT, &format!("/api/crew/threads/{id}"), Some(body.as_bytes()), write_options())
                .map_err(|mut error| {
                    if error.kind == ErrorKind::Status(405) {
                        error.kind = ErrorKind::NeedsUpdate;
                    }
                    error
                })
        } else {
            self.request(Method::POST, "/api/crew/threads", Some(body.as_bytes()), write_options())
        };
        decode(result?)
    }

    pub fn post_crew_item(
        &mut self,
        thread: &str,
        operation: &str,
        text: &str,
        target: Option<&str>,
    ) -> Result<(), Error> {
        let thread = id_component(thread)?;
        let mut body = json!({"op_id":operation,"text":text});
        if let Some(agent) = target {
            body["to"] = json!([agent]);
        }
        self.request(
            Method::POST,
            &format!("/api/crew/threads/{thread}/items"),
            Some(body.to_string().as_bytes()),
            write_options(),
        )?;
        Ok(())
    }
}

fn id_component(id: &str) -> Result<&str, ErrorKind> {
    crate::conversation::valid_id(id)
        .then_some(id)
        .ok_or(ErrorKind::InvalidResponse)
}

fn git_import_batches(candidates: &[GitImportCandidate]) -> Result<BTreeMap<Option<&str>, Vec<Value>>, ErrorKind> {
    let mut batches: BTreeMap<Option<&str>, Vec<Value>> = BTreeMap::new();
    for row in candidates {
        let key = row.key.map(|index| row.keys.get(index).ok_or(ErrorKind::InvalidResponse)).transpose()?;
        let node = key.and_then(|key| key.node.as_deref());
        batches.entry(node).or_default().push(json!({"name":row.name,"email":row.email,
            "key":key.map(|key| json!({"node":node.unwrap_or("local"),"path":key.path}))}));
    }
    Ok(batches)
}

#[test]
fn git_import_routes_a_selected_key_to_the_gateway_that_scanned_it() {
    let mut candidate = GitImportCandidate {
        name: "Fixture".into(), email: "fixture@example.invalid".into(), machine: "Desktop".into(),
        keys: vec![GitImportKey { node: Some("peer".into()), path: "/home/fixture/.ssh/id_ed25519".into(), label: "Fixture key".into() }],
        key: None,
    };
    let without_key = git_import_batches(std::slice::from_ref(&candidate)).unwrap();
    assert!(without_key[&None][0]["key"].is_null());
    candidate.key = Some(0);
    let with_key = git_import_batches(std::slice::from_ref(&candidate)).unwrap();
    assert_eq!(with_key[&Some("peer")][0]["key"]["node"], "peer");
    assert_eq!(with_key[&Some("peer")][0]["email"], "fixture@example.invalid");
}

fn write_options() -> Options<'static> {
    Options {
        timeout: Some(Duration::from_secs(15)),
        ..Options::default()
    }
}

#[cfg(test)]
#[test]
fn settings_omp_prefers_flat_keys_and_preserves_false_overrides() {
    let settings = OmpSettings {
        values: Some(json!({"models":{"fast":"local/fast"},"git.enabled":true})),
        network: Some(json!({"git.enabled":false, "git":{"enabled":true}})),
        ..OmpSettings::default()
    };
    assert_eq!(
        settings.inherited("models.fast"),
        Some(&json!("local/fast"))
    );
    assert_eq!(settings.overridden("git.enabled"), Some(&json!(false)));
    assert!(settings.overridden("models.fast").is_none());
}

#[cfg(test)]
#[test]
fn settings_github_scopes_keep_base_permissions_and_validate_extras() {
    let scopes = github_scopes(" read:packages, repo workflow ").unwrap();
    assert_eq!(&scopes[..BASE_GITHUB_SCOPES.len()], &BASE_GITHUB_SCOPES);
    assert_eq!(&scopes[BASE_GITHUB_SCOPES.len()..], &["read:packages", "workflow"]);
    assert!(github_scopes("invalid/scope").is_none());
}

#[cfg(test)]
#[test]
fn settings_do_not_share_reserved_host_variables_with_agents() {
    for name in ["path", "HOME", "shell", "dyld_insert_libraries", "LD_PRELOAD", "agentpack_home", "GIT_CONFIG"] {
        assert!(!can_share_with_agents(name));
    }
    assert!(can_share_with_agents("PATH_SUFFIX"));
    assert!(can_share_with_agents("BUILD_TOKEN"));
}

#[cfg(test)]
#[test]
fn settings_omp_rejects_malformed_and_wrong_typed_values() {
    for (kind, input) in [("number", "NaN"), ("number", "true"), ("boolean", "1"), ("array", "{}"), ("record", "[]")] {
        assert_eq!(omp_value(kind, input), Err(ErrorKind::InvalidResponse));
    }
    assert_eq!(omp_value("number", "-0.8").unwrap(), json!(-0.8));
    assert_eq!(omp_value("array", "[\"fixture\"]").unwrap(), json!(["fixture"]));
    assert_eq!(omp_value("record", "{\"enabled\":false}").unwrap(), json!({"enabled":false}));
    assert_eq!(omp_value("enum", "manual").unwrap(), json!("manual"));
}

#[cfg(test)]
#[test]
fn crew_receipt_preserves_sections_and_legacy_memory_ids() {
    let receipt: Receipt = serde_json::from_str(r#"{
        "harness":"codex", "instructions_tokens":12, "memories_tokens":23,
        "memories":[{"id":"m1","scope":"thread","bytes":24,"tokens":6},"m2"],
        "not_loaded":[{"id":"m3","scope":"agent"}], "covered_posts":4,
        "context_start_seq":5,"posts_count":8,"posts_tokens":80,
        "results":[{"id":"b1","name":"Smoke tests","bytes":24},{"id":"b2","bytes":56}]
    }"#).unwrap();
    let detail = receipt.detail;
    assert_eq!(detail.instructions_tokens, Some(12));
    let memories = detail.memories.unwrap();
    assert!(matches!(&memories[0], ReceiptMemory::Fact { id, scope, .. } if id.as_ref() == "m1" && scope.as_deref() == Some("thread")));
    assert!(matches!(&memories[1], ReceiptMemory::Legacy(id) if id.as_ref() == "m2"));
    assert_eq!(detail.not_loaded.unwrap().len(), 1);
    assert_eq!(detail.covered_posts, Some(4));
    assert_eq!(detail.context_start_seq, Some(5));
    assert_eq!(detail.posts_count, Some(8));
    assert_eq!(detail.posts_tokens, Some(80));
    let results = detail.results.unwrap();
    assert_eq!(results[0].name.as_deref(), Some("Smoke tests"));
    assert_eq!(results[1].bytes, Some(56));
    let legacy: Receipt = serde_json::from_str(r#"{"harness":"claude","results":null}"#).unwrap();
    assert!(legacy.detail.results.is_none());
}
