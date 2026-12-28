use base64::{engine::general_purpose::STANDARD, Engine};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Duration,
};
use std::collections::BTreeMap;

pub(crate) const NATIVE_INPUT: &str = ".agentpack-native-mcp.json";

pub(crate) fn take_native_config(root: &Path) -> Result<Option<serde_json::Value>, String> {
    let path = root.join(NATIVE_INPUT);
    let Some(bytes) = super::files::read_regular(&path)? else { return Ok(None) };
    let config = serde_json::from_slice(&bytes).map_err(|_| "invalid prepared native MCP configuration")?;
    fs::remove_file(&path).map_err(|error| format!("remove prepared native MCP configuration: {error}"))?;
    Ok(Some(config))
}

pub mod bindings;

static BRIDGE_PROGRAM: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Use the host executable for authenticated MCP when staging from Autocode.
pub fn register_bridge_program(program: PathBuf) -> Result<(), PathBuf> {
    BRIDGE_PROGRAM.set(program)
}

pub fn login_url(raw: &str) -> Result<String, String> {
    let url = url::Url::parse(raw.trim()).map_err(|_| "invalid MCP URL")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("MCP URL must not embed credentials".into());
    }
    let mut canonical = canonical_mcp_url(raw)?;
    if let Some(query) = url.query().filter(|query| !query.is_empty()) {
        canonical.push('?');
        canonical.push_str(query);
    }
    Ok(canonical)
}

pub fn canonical_mcp_url(raw: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw.trim()).map_err(|_| "invalid MCP server URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("MCP server URL must use http or https".into());
    }
    let host = parsed
        .host_str()
        .ok_or("MCP server URL requires a host")?
        .to_ascii_lowercase();
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = parsed.path().trim_end_matches('/');
    Ok(format!("{}://{host}{port}{path}", parsed.scheme()))
}

const COMPLETE: &str = ".agentpack-tree-complete";
const PREFIX: &str = "sha256-npm-tree-v1:";
const MAX_TARBALL: u64 = 512 << 20;

#[derive(Deserialize, serde::Serialize)]
pub(super) struct LocalServer {
    pub(super) command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) args: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(super) env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cwd: Option<String>,
}

pub(super) fn disabled(mcp: &serde_json::Value, name: &str, server: &serde_json::Value) -> Option<bool> {
    mcp["enabled"].get(name).and_then(serde_json::Value::as_bool)
        .map(|enabled| !enabled).or_else(|| server["disabled"].as_bool())
}

pub(super) fn local_server(name: &str, server: &serde_json::Value) -> Result<LocalServer, String> {
    if server["credential"].as_str().is_some_and(|credential| !credential.is_empty()) {
        return Err(format!("MCP server {name:?} requires an unresolved credential"));
    }
    let config: LocalServer = serde_json::from_value(server.clone())
        .map_err(|_| format!("invalid MCP command configuration for {name:?}"))?;
    if config.command.is_empty() {
        return Err(format!("MCP server {name:?} requires a command"));
    }
    Ok(config)
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct CodeServer {
    #[serde(skip_serializing_if = "String::is_empty")]
    credential: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    url: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sse: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    command: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    module: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    oauth: bool,
}

pub(crate) struct JsonProjection<'a> {
    pub(crate) config: Vec<u8>,
    pub(super) code: BTreeMap<&'a String, CodeServer>,
    pub(crate) shadowed: std::collections::BTreeSet<&'a str>,
}

#[derive(Default)]
pub(crate) struct TomlProjection<'a> {
    pub(super) code: BTreeMap<&'a String, CodeServer>,
    pub(crate) shadowed: std::collections::BTreeSet<&'a str>,
}

impl From<LocalServer> for CodeServer {
    fn from(server: LocalServer) -> Self {
        Self { command: server.command, args: server.args, env: server.env,
            cwd: server.cwd.unwrap_or_default(), ..Default::default() }
    }
}

#[derive(Deserialize)]
pub(super) struct RemoteServer {
    pub(super) url: String,
    #[serde(rename = "type")]
    pub(super) kind: Option<String>,
    #[serde(default)]
    pub(super) args: Vec<String>,
    #[serde(default)]
    pub(super) env: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) headers: BTreeMap<String, String>,
    pub(super) oauth: Option<OAuth>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all(serialize = "PascalCase"))]
pub(crate) struct OAuth {
    #[serde(rename(serialize = "ClientID"), alias = "clientId")]
    pub(super) client_id: String,
    #[serde(alias = "clientSecret")]
    pub(super) client_secret: String,
    #[serde(alias = "callbackPort")]
    pub(super) callback_port: i64,
    pub(super) scopes: Option<Vec<String>>,
    #[serde(rename(serialize = "MetadataURL"), alias = "metadataUrl")]
    pub(super) metadata_url: String,
}

impl OAuth {
    pub(super) fn json_client(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut client = serde_json::Map::new();
        if !self.client_id.is_empty() {
            client.insert("clientId".into(), self.client_id.clone().into());
        }
        if !self.client_secret.is_empty() {
            client.insert("clientSecret".into(), self.client_secret.clone().into());
        }
        if let Some(scopes) = &self.scopes {
            if !scopes.is_empty() {
                client.insert("scope".into(), scopes.join(" ").into());
            }
        }
        client
    }
}

pub(crate) fn omission_warning(agent: &str, name: &str, fields: &[&str]) -> String {
    let pronoun = if fields.len() == 1 { "it" } else { "them" };
    let fields = fields.join(", ");
    format!("MCP server {name}: {agent} has no setting for {fields}; the server is staged for it without {pronoun}")
}

impl RemoteServer {
    pub(super) fn parse(name: &str, value: &serde_json::Value) -> Result<Option<Self>, String> {
        if value["url"].as_str().is_none() || value["command"].as_str().is_some() {
            return Ok(None);
        }
        if value["credential"].as_str().is_some_and(|id| !id.is_empty()) {
            return Err(format!("MCP server {name:?} requires an unresolved credential"));
        }
        let remote: Self = serde_json::from_value(value.clone())
            .map_err(|_| format!("invalid MCP remote configuration for {name:?}"))?;
        if remote.url.is_empty() {
            return Err(format!("MCP server {name:?} requires a URL"));
        }
        Ok(Some(remote))
    }

    pub(super) fn code(self) -> Option<CodeServer> {
        self.oauth.is_none().then(|| CodeServer {
            sse: self.kind.as_ref().is_some_and(|kind| kind.eq_ignore_ascii_case("sse")),
            url: self.url, headers: self.headers, ..Default::default()
        })
    }
}

pub(super) fn toml_strings(strings: &BTreeMap<String, String>) -> Vec<String> {
    strings.iter().flat_map(|(key, value)| {
        [toml_edit::Key::new(key).display_repr().into_owned(), toml_edit::Value::from(value.as_str()).to_string()]
    }).collect()
}

pub(super) fn write_code_servers(
    bundle: &Path,
    target: &str,
    servers: BTreeMap<&String, impl Into<CodeServer>>,
    mcp: &serde_json::Value,
) -> Result<(), String> {
    if servers.is_empty() {
        return Ok(());
    }
    let path = bundle.join("mcp-code-servers.json");
    let mut existing = match super::files::read_regular(&path)? {
        Some(bytes) => {
            serde_json::from_slice::<BTreeMap<String, BTreeMap<String, CodeServer>>>(&bytes)
                .map_err(|_| "invalid staged code-mode MCP config")?
        }
        None => BTreeMap::new(),
    };
    existing.insert(target.to_owned(), code_catalogue(servers, mcp)?);
    let contents = serde_json::to_string(&existing)
        .map_err(|_| "encode code-mode MCP config")?;
    fs::create_dir_all(bundle).map_err(|error| format!("create MCP bundle: {error}"))?;
    super::files::write_private(
        &path,
        crate::pm::go_json_escapes(&contents).as_bytes(),
    )
}

fn code_catalogue(
    servers: BTreeMap<&String, impl Into<CodeServer>>,
    mcp: &Value,
) -> Result<BTreeMap<String, CodeServer>, String> {
    let mut catalogue = BTreeMap::new();
    for (name, server) in servers {
        let mut server = match mcp["bridges"].get(name) {
            Some(bridge) => serde_json::from_value(bridge.clone()).map_err(|_| "invalid code-mode MCP bridge")?,
            None => server.into(),
        };
        server.module = mcp["modules"][name].as_str().map(str::to_owned);
        catalogue.insert(name.clone(), server);
    }
    Ok(catalogue)
}

pub(crate) fn write_managed_code_servers(bundle: &Path, mcp: &Value) -> Result<(), String> {
    let entries = mcp["servers"].as_object().ok_or("invalid managed MCP servers")?;
    let mut servers = BTreeMap::new();
    for (name, server) in entries {
        if disabled(mcp, name, server) == Some(true) {
            continue;
        }
        if let Some(remote) = RemoteServer::parse(name, server)? {
            servers.extend(remote.code().map(|server| (name, server)));
        } else {
            servers.insert(name, local_server(name, server)?.into());
        }
    }
    if servers.is_empty() {
        return Ok(());
    }
    let catalogue = code_catalogue(servers, mcp)?;
    let data = serde_json::to_vec(&catalogue).map_err(|_| "encode managed MCP definitions")?;
    if data.len() > 1 << 20 {
        return Err("managed MCP definitions exceed 1 MiB".into());
    }
    super::files::write_private(&bundle.join(super::managed::CODE_SERVERS), &data)
}

pub fn run(args: &[OsString]) -> ExitCode {
    let (path, args) = match parse(args) {
        Ok(args) => args,
        Err(error) => {
            let _ = writeln!(std::io::stderr().lock(), "{error}");
            return ExitCode::from(2);
        }
    };
    match execute(Path::new(path), args) {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            crate::state::obs::command_failure(&["mcp-exec".into()]);
            let _ = writeln!(std::io::stderr().lock(), "{error}");
            ExitCode::FAILURE
        }
    }
}

fn parse(args: &[OsString]) -> Result<(&std::ffi::OsStr, Vec<&std::ffi::OsStr>), String> {
    let mut args = args.iter().map(OsString::as_os_str);
    let mut spec = None;
    let mut argv = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--" {
            argv.extend(args);
            break;
        }
        if arg == "--spec" {
            spec = Some(args.next().ok_or("flag needs an argument: --spec")?);
        } else if let Some(value) = arg.to_str().and_then(|value| value.strip_prefix("--spec=")) {
            spec = Some(value.as_ref());
        } else if arg.as_encoded_bytes().starts_with(b"-") {
            return Err(format!("unknown flag: {}", arg.to_string_lossy()));
        } else {
            argv.push(arg);
        }
    }
    Ok((
        spec.filter(|path| !path.is_empty())
            .ok_or("mcp-exec requires --spec")?,
        argv,
    ))
}

fn execute(path: &Path, args: Vec<&std::ffi::OsStr>) -> Result<u8, String> {
    let data = fs::read(path).map_err(|error| format!("mcp-exec: {error}"))?;
    let spec: Spec = serde_json::from_slice(&data)
        .map_err(|error| format!("mcp-exec: unreadable spec {}: {error}", path.display()))?;
    let home = crate::libraries::agentpack_home().ok_or("cannot find the Agentpack home")?;
    let program = install(&home.join("cache/npm-trees"), &spec)?;
    let mut command = if node_script(&program) {
        let mut command = Command::new("node");
        command.arg(&program);
        command
    } else {
        Command::new(&program)
    };
    command
        .args(args)
        .status()
        .map(|status| status.code().unwrap_or(-1) as u8)
        .map_err(|error| error.to_string())
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Spec {
    server: String,
    package: String,
    #[serde(default)]
    version: String,
    registry: String,
    bin: String,
    tree_digest: String,
    tree: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    #[serde(rename = "Path", alias = "path")]
    path: String,
    #[serde(rename = "Version", alias = "version")]
    version: String,
    #[serde(rename = "Integrity", alias = "integrity")]
    integrity: String,
    #[serde(default, rename = "Resolved", alias = "resolved")]
    resolved: String,
    #[serde(default, rename = "Optional", alias = "optional")]
    optional: bool,
    #[serde(default, rename = "OS", alias = "os")]
    os: Option<Vec<String>>,
    #[serde(default, rename = "CPU", alias = "cpu")]
    cpu: Option<Vec<String>>,
}

fn validate_tree(spec: &Spec, entries: &[&Entry]) -> Result<String, String> {
    let mut digest = Context::new(&SHA256);
    for entry in entries {
        digest
            .update(format!("{}\0{}\0{}\n", entry.path, entry.version, entry.integrity).as_bytes());
    }
    let hex = hex(digest.finish().as_ref());
    let computed = format!("{PREFIX}{hex}");
    if computed != spec.tree_digest {
        return Err(format!("MCP server {:?}: the locked tree has digest {computed}, not {} as recorded; nothing was run", spec.server, spec.tree_digest));
    }
    Ok(hex)
}

impl Spec {
    fn sorted_entries(&self) -> Vec<&Entry> {
        let mut entries: Vec<_> = self.tree.iter().collect();
        entries.sort_by_key(|entry| entry.path.as_str());
        entries
    }

    pub(crate) fn from_record(
        record: &serde_json::Value,
        server: &serde_json::Value,
    ) -> Result<Option<Self>, String> {
        use crate::cli::definition::mcp::{definition, program_name};
        let text = |key| record[key].as_str().unwrap_or_default();
        let Some(tree) = record["tree"].as_array().filter(|tree| !tree.is_empty()) else {
            return Ok(None);
        };
        if text("status") != "pinned" || text("launcher") != "npm" || text("bin").is_empty()
            || !server["command"].as_str().is_some_and(|command| program_name(command) == "npx")
            || text("definition") != definition(server)
        {
            return Ok(None);
        }
        Ok(Some(Self {
            server: text("name").into(),
            package: text("package").into(),
            version: text("version").into(),
            registry: text("registry").into(),
            bin: text("bin").into(),
            tree_digest: text("treeDigest").into(),
            tree: serde_json::from_value(serde_json::Value::Array(tree.clone()))
                .map_err(|_| format!("MCP server {:?} has an invalid locked tree", text("name")))?,
        }))
    }

    pub(crate) fn check_digest(&self) -> Result<(), String> {
        validate_tree(self, &self.sorted_entries()).map(|_| ())
    }

    pub(crate) fn render(&self) -> Result<String, String> {
        let mut bytes = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
        self.serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, formatter))
            .map_err(|error| error.to_string())?;
        let mut contents = crate::pm::go_json_escapes(std::str::from_utf8(&bytes).unwrap());
        contents.push('\n');
        Ok(contents)
    }
}

fn install(cache: &Path, spec: &Spec) -> Result<PathBuf, String> {
    let entries = spec.sorted_entries();
    let hex = validate_tree(spec, &entries)?;
    let package = format!("node_modules/{}", spec.package);
    if !safe_path(&spec.package)
        || !safe_path(&spec.bin)
        || !entries.iter().any(|entry| entry.path == package)
        || entries.windows(2).any(|pair| pair[0].path == pair[1].path)
        || entries
            .iter()
            .any(|entry| !entry.path.starts_with("node_modules/") || !safe_path(&entry.path))
    {
        return Err("invalid package path in the locked npm tree".into());
    }
    fs::create_dir_all(cache).map_err(io_message)?;
    let root = cache.join(&hex);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.with_extension("lock"))
        .map_err(io_message)?;
    lock.lock().map_err(io_message)?;
    let program = root.join(package).join(&spec.bin);
    if installed(&root, &spec.tree_digest) {
        return Ok(program);
    }

    let staging = tempfile::Builder::new()
        .prefix(&format!(".install-{}-", &hex[..12]))
        .tempdir_in(cache)
        .map_err(io_message)?;
    let client = super::http_agent(Some(Duration::from_secs(300)));
    for entry in &spec.tree {
        if !platform_matches(entry) {
            if entry.optional {
                continue;
            }
            return Err(format!(
                "MCP server {:?}: {}@{} does not support this platform",
                spec.server, entry.path, entry.version
            ));
        }
        fetch(
            &client,
            &spec.registry,
            entry,
            &staging.path().join(&entry.path),
        )
        .map_err(|error| format!("MCP server {:?}: {error}; nothing was run", spec.server))?;
    }
    let checksum = files_digest(staging.path()).map_err(io_message)?;
    fs::write(
        staging.path().join(COMPLETE),
        format!("{}\n{checksum}\n", spec.tree_digest),
    )
    .map_err(io_message)?;
    match fs::remove_dir_all(&root) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(io_message(error)),
    }
    fs::rename(staging.path(), &root).map_err(io_message)?;
    Ok(program)
}

fn safe_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && (!cfg!(windows) || windows_name(part)))
}

fn windows_name(part: &str) -> bool {
    if part.ends_with([' ', '.']) {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn installed(root: &Path, tree_digest: &str) -> bool {
    if !root.symlink_metadata().is_ok_and(|info| info.is_dir()) {
        return false;
    }
    let Ok(data) = fs::read_to_string(root.join(COMPLETE)) else {
        return false;
    };
    let Some((tree, files)) = data.trim().split_once('\n') else {
        return false;
    };
    tree == tree_digest && files_digest(root).is_ok_and(|checksum| checksum == files)
}

fn files_digest(root: &Path) -> io::Result<String> {
    fn walk(root: &Path, path: &Path, digest: &mut Context) -> io::Result<()> {
        let mut entries = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(root, &path, digest)?;
            } else if path != root.join(COMPLETE) {
                if !kind.is_file() {
                    return Err(io::Error::other("unexpected non-file in an installed tree"));
                }
                let file = File::open(&path)?;
                #[cfg(unix)]
                let executable = {
                    use std::os::unix::fs::PermissionsExt;
                    file.metadata()?.permissions().mode() & 0o111 != 0
                };
                #[cfg(windows)]
                let executable = false;
                let mut file = BufReader::new(file);
                let mut sum = Context::new(&SHA256);
                loop {
                    let bytes = file.fill_buf()?;
                    if bytes.is_empty() {
                        break;
                    }
                    sum.update(bytes);
                    let used = bytes.len();
                    file.consume(used);
                }
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                let relative = if cfg!(windows) {
                    name.replace('\\', "/").into()
                } else {
                    name
                };
                digest.update(relative.as_bytes());
                digest.update(if executable {
                    b"\0true\0"
                } else {
                    b"\0false\0"
                });
                digest.update(hex(sum.finish().as_ref()).as_bytes());
                digest.update(b"\n");
            }
        }
        Ok(())
    }
    let mut hash = Context::new(&SHA256);
    walk(root, root, &mut hash)?;
    Ok(format!("files-sha256:{}", hex(hash.finish().as_ref())))
}

fn platform_matches(entry: &Entry) -> bool {
    let os = match env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        os => os,
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "x86" => "ia32",
        "aarch64" => "arm64",
        arch => arch,
    };
    let allowed = |list: &Option<Vec<String>>, target| {
        let Some(list) = list else { return true };
        !list
            .iter()
            .any(|value| value.strip_prefix('!') == Some(target))
            && (list.iter().all(|value| value.starts_with('!'))
                || list.iter().any(|value| value == target))
    };
    allowed(&entry.os, os) && allowed(&entry.cpu, arch)
}

fn fetch(
    client: &ureq::Agent,
    registry: &str,
    entry: &Entry,
    destination: &Path,
) -> Result<(), String> {
    use ring::digest::{digest, SHA1_FOR_LEGACY_USE_ONLY, SHA256, SHA512};
    let (algorithm, expected) = entry
        .integrity
        .split_once('-')
        .ok_or("invalid npm integrity")?;
    let hash = match algorithm {
        "sha1" => &SHA1_FOR_LEGACY_USE_ONLY,
        "sha256" => &SHA256,
        "sha512" => &SHA512,
        _ => {
            return Err(format!(
                "{}@{} has an integrity this build cannot check",
                entry.path, entry.version
            ))
        }
    };
    let registry = registry.trim_end_matches('/');
    let prefix = format!("{registry}/");
    let location = if entry.resolved.starts_with(&prefix) {
        entry.resolved.clone()
    } else {
        let name = entry.path.rsplit_once("node_modules/").unwrap().1;
        let base = name.rsplit('/').next().unwrap();
        format!("{registry}/{name}/-/{base}-{}.tgz", entry.version)
    };
    let mut response = client
        .get(&location)
        .call()
        .map_err(|error| format!("could not download {location}: {error}"))?;
    if response.status() != 200 {
        return Err(format!(
            "could not download {location}: {}",
            response.status()
        ));
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_TARBALL + 1)
        .read_to_end(&mut bytes)
        .map_err(io_message)?;
    if bytes.len() as u64 > MAX_TARBALL {
        return Err("npm tarball exceeds the download limit".into());
    }
    let actual = STANDARD.encode(digest(hash, &bytes));
    if actual != expected {
        return Err(format!("{}@{}: the downloaded tarball has integrity {algorithm}-{actual}, but pack.lock records {}", entry.path, entry.version, entry.integrity));
    }
    extract(&bytes, destination).map_err(io_message)
}

fn extract(bytes: &[u8], destination: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry.path_bytes();
        let name = std::str::from_utf8(&name).map_err(io::Error::other)?;
        let Some((_, name)) = name.split_once('/') else {
            continue;
        };
        let name = name.trim_end_matches('/').trim_start_matches("./");
        if name.is_empty() || name == "." {
            continue;
        }
        if !safe_path(name) {
            return Err(io::Error::other("tarball entry leaves its package"));
        }
        let target = destination.join(name);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(target)?;
        } else if kind.is_file() {
            fs::create_dir_all(target.parent().unwrap())?;
            let mut options = OpenOptions::new();
            options.create(true).truncate(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(if entry.header().mode()? & 0o111 != 0 {
                    0o755
                } else {
                    0o644
                });
            }
            if entry.size() > MAX_TARBALL {
                return Err(io::Error::other(
                    "npm tarball entry exceeds the extraction limit",
                ));
            }
            io::copy(&mut entry, &mut options.open(target)?)?;
        }
    }
    Ok(())
}

fn node_script(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "js" | "mjs" | "cjs"))
    {
        return true;
    }
    let mut line = Vec::new();
    if let Ok(file) = File::open(path) {
        let _ = BufReader::new(file.take(4096)).read_until(b'\n', &mut line);
    }
    !line.starts_with(b"#!") || line.windows(4).any(|part| part == b"node")
}

fn io_message(error: io::Error) -> String {
    error.to_string()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
