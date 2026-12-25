//! Skills that MCP servers publish (`io.modelcontextprotocol/skills`), staged like installed skills.
//! The gateway reads them with the server's own sign-in and records them per workspace; launches
//! merge the record below everything else, so every harness lists and loads them natively.
use super::*;

/// One workspace's record. `servers` names what the skills were read from.
#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct Record {
    /// `server_set` of the chat that wrote it; another set means the record is out of date.
    pub(crate) set: String,
    pub(crate) servers: BTreeMap<String, Server>,
}

#[derive(Default, Deserialize, Serialize, PartialEq, Clone)]
#[serde(default)]
pub(crate) struct Server {
    /// Where the server is, so a name given to another server does not keep the old skills.
    pub(crate) source: String,
    pub(crate) skills: Vec<Skill>,
}

#[derive(Default, Deserialize, Serialize, PartialEq, Clone)]
#[serde(default)]
pub(crate) struct Skill {
    pub(crate) name: String,
    pub(crate) cache_key: String,
    pub(crate) content_hash: String,
}

pub(crate) fn path(home: &Path, workspace: &Path) -> PathBuf {
    let workspace = checkout::canonical(workspace).unwrap_or_else(|_| workspace.to_owned());
    let digest = Sha256::digest(workspace.as_os_str().as_encoded_bytes());
    home.join("mcp-skills")
        .join(crate::pm::frozen::provenance::hex(&digest) + ".json")
}

pub(crate) fn record(home: &Path, workspace: &Path) -> Option<Record> {
    let bytes = crate::launch::files::read_regular(&path(home, workspace)).ok()??;
    serde_json::from_slice(&bytes).ok()
}

/// Identifies a chat's servers from its `mcp-code-servers.json`. Commands are left out: a
/// package's own server runs from the staging generation, whose path changes on every rebuild.
pub(crate) fn server_set(servers: &[u8]) -> String {
    let servers: BTreeMap<String, Value> = serde_json::from_slice(servers).unwrap_or_default();
    if servers.is_empty() {
        return String::new();
    }
    let mut hash = Sha256::new();
    for (name, server) in &servers {
        hash.update(format!("{name}\0{}\0", server["url"].as_str().unwrap_or_default()));
    }
    crate::pm::frozen::provenance::hex(&hash.finalize())
}

/// A skill's name becomes a folder in every harness.
pub(crate) fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A running chat keeps the skills it started with, like its global items.
static STARTED: Mutex<Option<Vec<Selected>>> = Mutex::new(None);

pub(super) fn load(home: &Path, workspace: &Path) -> Vec<Selected> {
    if !session_worker() {
        return read(home, workspace);
    }
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    started
        .get_or_insert_with(|| read(home, workspace))
        .clone()
}

/// Takes up a record written since the chat started; true when it brings other skills.
pub(crate) fn reload(home: &Path, workspace: &Path) -> bool {
    let fresh = read(home, workspace);
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    let keys = |items: &[Selected]| items.iter().map(|item| item.key.clone()).collect::<Vec<_>>();
    let changed = keys(started.as_deref().unwrap_or_default()) != keys(&fresh);
    *started = Some(fresh);
    changed
}

fn read(home: &Path, workspace: &Path) -> Vec<Selected> {
    let mut names = BTreeSet::new();
    let mut items = Vec::new();
    for (server, entry) in record(home, workspace).unwrap_or_default().servers {
        for skill in entry.skills {
            if !valid_name(&skill.name) {
                continue;
            }
            // Two servers may both publish "deploy"; the later one carries its server's name.
            let mut folder = skill.name.clone();
            if !names.insert(folder.clone()) {
                let prefix = server.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
                folder = format!("{prefix}-{folder}");
                if !valid_name(&folder) || !names.insert(folder.clone()) {
                    continue;
                }
            }
            let identity = format!("{server}\0{folder}\0{}", skill.content_hash);
            items.push(Selected {
                key: crate::pm::frozen::provenance::hex(&Sha256::digest(identity)),
                label: format!("skill {:?} from MCP server {server:?}", skill.name),
                server: None,
                packages: vec![Package {
                    module: format!("mcp/{server}/{}", skill.name),
                    kind: "skill".into(),
                    url: format!("agentpack-local:mcp/{server}/{}", skill.name),
                    owner: "path".into(),
                    repo: server.clone(),
                    path: folder,
                    cache_key: skill.cache_key,
                    content_hash: skill.content_hash,
                    ..Package::default()
                }],
                records: Vec::new(),
            });
        }
    }
    items
}
