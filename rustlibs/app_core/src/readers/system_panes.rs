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

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct GitIdentity {
    pub id: Box<str>,
    pub label: Box<str>,
    pub name: Box<str>,
    pub email: Box<str>,
    pub github: Option<GitHub>,
    pub github_ssh_aliases: Vec<Box<str>>,
    pub key: Option<GitKey>,
    /// How many projects name it.
    pub uses: u64,
}

#[derive(Clone, Deserialize)]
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
    pub emails: Vec<Box<str>>,
    pub noreply: Box<str>,
    /// The account hides its address.
    pub private: bool,
}

pub struct GitHubIdentityDraft {
    /// The finished GitHub sign-in it takes its account from.
    pub login: Option<Box<str>>,
    pub name: Box<str>,
    pub email: Box<str>,
    pub label: Box<str>,
    pub key: GitKeyChoice,
    pub upload: bool,
}

pub enum GitKeyChoice {
    Create,
    Paste(String),
    None,
}

/// What the machines commit as today, and the machines that could not say.
#[derive(Default)]
pub struct GitImport {
    pub rows: Vec<GitImportCandidate>,
    pub machines: usize,
    pub offline: Vec<Box<str>>,
    pub outdated: Vec<Box<str>>,
    pub failed: Vec<Box<str>>,
}

#[derive(Clone, Default)]
pub struct GitImportCandidate {
    pub name: Box<str>,
    pub email: Box<str>,
    pub machines: Vec<Box<str>>,
    pub github: Option<Box<str>>,
    pub keys: Vec<GitImportKey>,
    pub key: Option<usize>,
    /// Not a placeholder address of a fresh machine.
    pub plausible: bool,
    /// Already an identity.
    pub known: bool,
    /// It has keys, but none can be imported.
    pub locked: bool,
}

#[derive(Clone)]
pub struct GitImportKey {
    node: Option<Box<str>>,
    path: Box<str>,
    fingerprint: Box<str>,
    pub label: Box<str>,
    pub on_github: bool,
}

const fn connected() -> bool {
    true
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct GitKey {
    pub fingerprint: Box<str>,
    pub public_key: Box<str>,
    pub on_github: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Connections {
    pub credentials: Option<Vec<Connection>>,
    pub callback_url: Box<str>,
}

#[derive(Clone, serde::Serialize, Deserialize)]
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

/// "Linear" for https://mcp.linear.app/sse: what a server is called.
pub fn server_name(address: &str) -> Box<str> {
    let Some(host) = address.parse::<Uri>().ok().filter(|uri| uri.scheme().is_some()).and_then(|uri| uri.host().map(str::to_owned)) else { return address.into() };
    let host = ["mcp.", "api."].iter().find_map(|prefix| host.strip_prefix(prefix)).unwrap_or(&host);
    let name = host.rsplit('.').nth(1).unwrap_or(host);
    if name == "githubcopilot" { return "GitHub".into(); }
    let mut letters = name.chars();
    letters.next().map_or_else(Box::default, |first| (first.to_uppercase().collect::<String>() + letters.as_str()).into())
}

pub fn format_omp(value: &Value) -> Box<str> {
    match value {
        Value::Null => "Not set".into(),
        Value::Bool(true) => "On".into(),
        Value::Bool(false) => "Off".into(),
        Value::Number(number) => number.to_string().into(),
        Value::String(text) => text.as_str().into(),
        Value::Array(values) if values.is_empty() => "None".into(),
        Value::Array(values) => match values.iter().map(Value::as_str).collect::<Option<Vec<_>>>() {
            Some(words) if words.len() <= 3 => words.join(", ").into(),
            _ => format!("{} items", values.len()).into(),
        },
        Value::Object(values) if values.is_empty() => "None".into(),
        Value::Object(values) => format!("{} {}", values.len(), if values.len() == 1 { "entry" } else { "entries" }).into(),
    }
}

/// A setting's text to edit, and whether it holds one item a line.
pub fn omp_text(kind: &str, value: Option<&Value>) -> (String, bool) {
    let lines = match value {
        _ if kind != "array" => None,
        None => Some(Vec::new()),
        Some(value) => value.as_array().and_then(|rows| rows.iter().map(Value::as_str).collect()),
    };
    if let Some(lines) = lines { return (lines.join("\n"), true); }
    let text = match (value, kind) {
        (Some(Value::String(text)), _) => text.clone(),
        (Some(value @ (Value::Array(_) | Value::Object(_))), _) => serde_json::to_string_pretty(value).unwrap_or_default(),
        (Some(value), _) => value.to_string(),
        (None, "record") => "{}".into(),
        (None, _) => String::new(),
    };
    (text, false)
}

#[test]
fn omp_values_edit_as_lines_text_or_json() {
    let edit = |kind: &str, value: Value| omp_text(kind, Some(&value));
    assert_eq!(edit("string", json!("a/b")), ("a/b".into(), false));
    assert_eq!(edit("number", json!(4)), ("4".into(), false));
    assert_eq!(edit("array", json!(["smol", "slow"])), ("smol\nslow".into(), true));
    assert_eq!(edit("array", json!([1])), ("[\n  1\n]".into(), false));
    assert_eq!(edit("record", json!({"x": 1})), ("{\n  \"x\": 1\n}".into(), false));
    assert_eq!((omp_text("array", None), omp_text("record", None)), ((String::new(), true), ("{}".into(), false)));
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
    pub values: Vec<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OmpModel {
    pub selector: Box<str>,
    pub name: Box<str>,
    #[serde(default = "chat_model")]
    pub kind: Box<str>,
    #[serde(default)]
    pub thinking: Vec<Box<str>>,
    #[serde(default)]
    pub input: Vec<Box<str>>,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default)]
    pub max_tokens: u64,
    /// Dollars for a million tokens.
    pub cost: Option<OmpCost>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct OmpCost {
    pub input: f64,
    pub output: f64,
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
    // In the machines' order, each provider's models together.
    let mut models: Vec<OmpModel> = Vec::new();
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
                        if models.iter().any(|known| known.selector == model.selector) { continue; }
                        let after = models.iter().rposition(|known| known.selector.split_once('/').is_some_and(|(other, _)| other == provider));
                        models.insert(after.map_or(models.len(), |at| at + 1), model);
                    }
                }
                available.push((node, providers));
            }
            Err(error) if matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404)) => older.push(node.name),
            Err(_) => unavailable.push(node.name),
        }
    }
    let mut missing = BTreeMap::new();
    for (provider, _) in models.iter().filter_map(|model| model.selector.split_once('/')) {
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
        models, missing,
        older: if older.is_empty() { "".into() } else { format!("Needs update on {}", older.join(", ")).into() },
        unavailable: if unavailable.is_empty() { "".into() } else { format!("Couldn't load models on {}", unavailable.join(", ")).into() },
    }
}

fn chat_model() -> Box<str> { "chat".into() }

#[test]
fn omp_catalog_merges_peer_models_and_keeps_unknown_availability_distinct() {
    let node = |name: &str| crate::store::Gateway { id: name.into(), name: name.into(), ..Default::default() };
    let model = |selector: &str| OmpModel { selector: selector.into(), name: selector.into(), kind: "chat".into(), ..Default::default() };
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
    if kind == "lines" {
        return Ok(input.lines().map(str::trim).filter(|line| !line.is_empty()).collect());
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

pub const OMP_LEVELS: [&str; 8] = ["off", "minimal", "low", "medium", "high", "xhigh", "max", "auto"];

/// Only a known thinking level is a suffix. A model ID can contain a colon.
pub fn omp_role_model(value: &str) -> Option<(&str, &str)> {
    let slash = value.find('/')?;
    Some(value.rsplit_once(':').filter(|(selector, level)| selector.len() > slash && OMP_LEVELS.contains(level)).unwrap_or((value, "")))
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

    /// Adds an identity and returns its public key.
    pub fn create_git_identity(&mut self, draft: &GitHubIdentityDraft) -> Result<Option<Box<str>>, Error> {
        let (key, private) = match &draft.key {
            GitKeyChoice::Create => ("create", None),
            GitKeyChoice::Paste(private) => ("paste", Some(private)),
            GitKeyChoice::None => ("none", None),
        };
        let mut body = json!({"label":draft.label,"name":draft.name,"email":draft.email,"key":key});
        if let Some(login) = &draft.login {
            body["github_login"] = json!(id_component(login)?);
            body["upload"] = json!(draft.upload && key == "create");
        }
        if let Some(private) = private { body["private_key"] = json!(private); }
        let created: GitIdentity = decode(self.request(Method::POST, "/api/git-identities", Some(body.to_string().as_bytes()), minute())?)?;
        Ok(created.key.map(|key| key.public_key))
    }

    pub fn git_import_candidates(&mut self) -> Result<GitImport, Error> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Key { path: Box<str>, fingerprint: Box<str>, state: Box<str>, on_github: bool }
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Scan { name: Box<str>, email: Box<str>, github: Option<Box<str>>, keys: Vec<Key> }
        let known = self.git_identities()?.identities.unwrap_or_default();
        let local = self.identity()?.node;
        let peers = self.nodes()?;
        let mut found = GitImport::default();
        for (node, name) in std::iter::once((None, local.name.as_ref())).chain(peers.iter().filter(|peer| peer.id != local.id).map(|peer| (Some(peer), peer.name.as_ref()))) {
            if node.is_some_and(|peer| !peer.online) { found.offline.push(name.into()); continue; }
            let node = node.map(|peer| peer.id.as_ref());
            let result: Result<Scan, Error> = self.read("/api/git-identities/scan", node, Timeout::Default).and_then(decode);
            let scan = match result {
                Ok(scan) => scan,
                Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
                Err(error) if matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404)) => { found.outdated.push(name.into()); continue; }
                Err(_) => { found.failed.push(name.into()); continue; }
            };
            if scan.email.is_empty() { continue; }
            found.machines += 1;
            let index = found.rows.iter().position(|row| row.email.eq_ignore_ascii_case(&scan.email)).unwrap_or_else(|| {
                let known = known.iter().any(|row| row.email.eq_ignore_ascii_case(&scan.email));
                let plausible = !known && !placeholder_email(&scan.email);
                found.rows.push(GitImportCandidate { name: scan.name, email: scan.email, plausible, known, ..Default::default() });
                found.rows.len() - 1
            });
            let row = &mut found.rows[index];
            row.machines.push(name.into());
            row.github = row.github.take().or(scan.github.filter(|login| !login.is_empty()));
            row.locked |= !scan.keys.is_empty();
            for key in scan.keys.into_iter().filter(|key| key.state.as_ref() == "importable") {
                if row.keys.iter().any(|other| other.fingerprint == key.fingerprint) { continue; }
                let filename = key.path.rsplit(['/', '\\']).next().unwrap_or(&key.path);
                let label = format!("{filename} · {name}").into();
                row.keys.push(GitImportKey { node: node.map(Box::from), path: key.path, fingerprint: key.fingerprint, label, on_github: key.on_github });
            }
        }
        for row in &mut found.rows {
            row.key = row.keys.iter().position(|key| key.on_github).or((!row.keys.is_empty()).then_some(0));
        }
        found.rows.sort_by_key(|row| (!row.plausible, std::cmp::Reverse(row.machines.len())));
        Ok(found)
    }

    pub fn import_git_identities(&mut self, candidates: &[GitImportCandidate], default: Option<&str>) -> Result<(), Error> {
        if candidates.is_empty() { return Err(ErrorKind::InvalidResponse.into()); }
        for (node, items) in git_import_batches(candidates)? {
            let body = json!({"items":items,"default":default.unwrap_or_default()}).to_string();
            self.request(Method::POST, "/api/git-identities/import", Some(body.as_bytes()), Options { node, ..minute() })?;
        }
        Ok(())
    }

    pub fn set_git_aliases(&mut self, id: &str, aliases: &[Box<str>]) -> Result<(), Error> {
        let id = id_component(id)?;
        let body = json!({"aliases":aliases}).to_string();
        self.request(Method::PUT, &format!("/api/git-identities/{id}/github/aliases"), Some(body.as_bytes()), write_options())?;
        Ok(())
    }

    pub fn create_git_key(&mut self, id: &str, upload: bool) -> Result<(), Error> {
        let id = id_component(id)?;
        let body = json!({"upload":upload}).to_string();
        self.request(Method::POST, &format!("/api/git-identities/{id}/key"), Some(body.as_bytes()), minute())?;
        Ok(())
    }

    pub fn upload_git_key(&mut self, id: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        self.request(Method::POST, &format!("/api/git-identities/{id}/github/keys"), None, minute())?;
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

    pub fn delete_git_identity(&mut self, id: &str, remove_key: bool) -> Result<(), Error> {
        let id = id_component(id)?;
        let query = if remove_key { "?remove_github_key=true" } else { "" };
        self.request(
            Method::DELETE,
            &format!("/api/git-identities/{id}{query}"),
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

    pub fn rename_connection(&mut self, id: &str, label: &str) -> Result<(), Error> {
        let id = id_component(id)?;
        let body = json!({"label": label}).to_string();
        self.request(Method::PATCH, &format!("/api/mcp/credentials/{id}"), Some(body.as_bytes()), write_options())?;
        Ok(())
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

    /// Every MCP sign-in stops working until the person signs in again.
    pub fn revoke_connections(&mut self) -> Result<(), Error> {
        self.request(Method::POST, "/api/mcp/credentials/revoke-all", None, minute())?;
        Ok(())
    }

    pub fn start_connection(&mut self, address: &str, label: &str) -> Result<Box<str>, Error> {
        self.start_mcp_login(address, label, "/settings/connections").map(|login| login.authorize_url)
    }

    pub fn start_mcp_login(&mut self, address: &str, label: &str, return_to: &str) -> Result<McpLogin, Error> {
        self.start_mcp_app_login(address, label, return_to, "", "", &[]).map_err(|refused| refused.error)
    }

    /// The same with the person's own OAuth app, for the packages that install the server.
    pub fn start_mcp_app_login(&mut self, address: &str, label: &str, return_to: &str, client_id: &str, client_secret: &str, modules: &[Box<str>]) -> Result<McpLogin, super::global_packages::Refused> {
        let mut body = json!({"url":address,"label":label,"return_to":return_to});
        if !client_id.is_empty() {
            body["client_id"] = json!(client_id);
            body["client_secret"] = json!(client_secret);
        }
        if !modules.is_empty() { body["modules"] = json!(modules); }
        let response = self.refusable(None, Method::POST, "/api/mcp/logins", Some(body))?;
        let response: McpLogin = serde_json::from_slice(&response).map_err(|_| ErrorKind::InvalidResponse)?;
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
        self.omp_settings_on(None)
    }

    pub fn omp_settings_on(&mut self, node: Option<&str>) -> Result<OmpSettings, Error> {
        decode(self.read("/api/omp/settings", node, Timeout::Default)?)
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
        name: "Fixture".into(), email: "fixture@example.invalid".into(),
        keys: vec![GitImportKey { node: Some("peer".into()), path: "/home/fixture/.ssh/id_ed25519".into(), fingerprint: "SHA256:fixture".into(), label: "Fixture key".into(), on_github: false }],
        ..Default::default()
    };
    let without_key = git_import_batches(std::slice::from_ref(&candidate)).unwrap();
    assert!(without_key[&None][0]["key"].is_null());
    candidate.key = Some(0);
    let with_key = git_import_batches(std::slice::from_ref(&candidate)).unwrap();
    assert_eq!(with_key[&Some("peer")][0]["key"]["node"], "peer");
    assert_eq!(with_key[&Some("peer")][0]["email"], "fixture@example.invalid");
}

// The address a fresh machine makes up.
fn placeholder_email(email: &str) -> bool {
    let email = email.to_ascii_lowercase();
    let (user, host) = email.split_once('@').unwrap_or((&email, ""));
    matches!(user, "root" | "admin" | "user" | "ubuntu" | "ec2-user") || host == "localhost" || [".local", ".lan", ".internal"].iter().any(|end| host.ends_with(end))
}

#[test]
fn git_import_leaves_out_placeholder_addresses_and_names_servers() {
    for email in ["root@build", "Ubuntu@example.test", "me@localhost", "me@desk.local", "me@nas.lan"] { assert!(placeholder_email(email), "{email}"); }
    assert!(!placeholder_email("me@example.test") && !placeholder_email("rooted@example.test"));
    for (address, name) in [("https://mcp.linear.app/sse", "Linear"), ("https://api.githubcopilot.com/mcp", "GitHub"), ("https://localhost/mcp", "Localhost"), ("nonsense", "nonsense")] {
        assert_eq!(server_name(address).as_ref(), name);
    }
}

// GitHub, or another machine, takes part in the answer.
fn minute() -> Options<'static> {
    Options { timeout: Some(Duration::from_secs(60)), ..Options::default() }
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
    assert_eq!(omp_value("lines", " one \n\ntwo").unwrap(), json!(["one", "two"]));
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
