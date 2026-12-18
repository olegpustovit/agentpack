use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

use serde_json::{json, Map, Value};

use super::files::{directory_link, read_regular, same_file};
#[cfg(unix)]
use std::os::unix::fs::symlink as file_link;
#[cfg(windows)]
use std::os::windows::fs::symlink_file as file_link;
use crate::libraries::{self, Handle};

const OP_LAUNCH: u32 = 6;
const OP_STAGE_BUNDLE: u32 = 10;
const OP_STAGE_POLICY: u32 = 11;
const OP_STAGE_MCP: u32 = 12;
const OP_STAGE_REMOTE_MCP: u32 = 13;
const BUNDLE: &str = "agentpack-bundle";
const OVERLAY: &str = "cursor-overlay.manifest";
const ARTIFACTS: [&str; 7] = [
    "commands", "agents", "skills", "rules", "hooks", "assets", "scripts",
];
const MUTABLE_FILES: [&str; 4] = [
    "machineid",
    "agent-cli-state.json",
    "argv.json",
    "ide_state.json",
];

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let home = super::user_home()?;
    let mut library = libraries::load_pinned("harness_cursor")?.allocate()?;
    let prepared = prepare(
        &mut library,
        &definition,
        &workspace,
        mode,
        launch.strict_external,
        &home,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=cursor mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm
        );
    }
    let fake = prepared.root.join("cursor-home");
    let mut fields = vec![
        b"terminal".as_slice(),
        workspace.as_os_str().as_encoded_bytes(),
        if launch.yolo { b"true" } else { b"false" },
    ];
    fields.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_LAUNCH, &fields, 1 << 20)?;
    let plan = plan
        .strip_prefix(b"plan\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid Cursor terminal plan")?;
    let mut command =
        super::process::command("Cursor", "CURSOR_AGENT_PATH", "cursor-agent", &workspace)?;
    command
        .args(super::process::arguments(plan))
        .envs(environment(&fake, &home));
    if prepare_sign_in(
        &home,
        &fake,
        env::var("AGENT_CLI_CREDENTIAL_STORE").as_deref().ok(),
    )? {
        command.env("AGENT_CLI_CREDENTIAL_STORE", "file");
    }
    let _signals = super::process::Signals::install()?;
    let child = command
        .spawn()
        .map_err(|error| format!("start Cursor: {error}"))?;
    let status = super::presence::wait(child, &workspace, "cursor")?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(super) fn config_inputs(home: &Path) -> Vec<PathBuf> {
    ["cli-config.json", "mcp.json", "skills", "hooks.json"]
        .map(|name| home.join(".cursor").join(name))
        .to_vec()
}

pub(super) fn prepare(
    library: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    home: &Path,
) -> Result<crate::pm::frozen::Prepared, String> {
    if strict_external {
        return Err("cursor requires a workspace overlay write; refuse under --strict-external (use claude/opencode, or omit --strict-external)".into());
    }
    let native = home.join(".cursor");
    crate::pm::frozen::prepare_cursor(
        definition,
        workspace,
        mode,
        &config_inputs(home),
        |bundle, state| verify(bundle, state, workspace),
        |bundle, pm, mcp| stage(library, pm, bundle, home, &native, mcp),
    )
}

pub(super) fn environment(fake: &Path, home: &Path) -> BTreeMap<OsString, OsString> {
    let mut variables = BTreeMap::from([
        ("HOME".into(), fake.as_os_str().to_owned()),
        (
            "CURSOR_CONFIG_DIR".into(),
            fake.join(".cursor").into_os_string(),
        ),
    ]);
    if cfg!(windows) {
        let roaming = fake.join("AppData/Roaming");
        let login = app_data(home).join("Cursor/auth.json");
        let native_login = read_regular(&login).ok().flatten().is_some_and(|bytes|
            crate::gateway::credentials::harnesses::HarnessKind::Cursor.valid_credential(&bytes));
        let roaming = if native_login { app_data(home) } else { roaming };
        variables.insert("USERPROFILE".into(), fake.as_os_str().to_owned());
        variables.insert("APPDATA".into(), roaming.into_os_string());
        variables.insert("LOCALAPPDATA".into(), fake.join("AppData/Local").into_os_string());
    } else if cfg!(target_os = "linux") {
        variables.insert(
            "XDG_CONFIG_HOME".into(),
            fake.join(".config").into_os_string(),
        );
        variables.insert(
            "XDG_DATA_HOME".into(),
            fake.join(".local/share").into_os_string(),
        );
    }
    for (key, path) in [
        ("CARGO_HOME", ".cargo"),
        ("RUSTUP_HOME", ".rustup"),
        ("DOCKER_CONFIG", ".docker"),
        ("CURSOR_DATA_DIR", ".cursor"),
    ] {
        if env::var_os(key).is_none() {
            variables.insert(key.into(), home.join(path).into_os_string());
        }
    }
    variables
}

pub(super) fn stage(
    library: &mut Handle,
    pm: &mut Handle,
    bundle: &Path,
    home: &Path,
    native: &Path,
    mcp: Option<&Value>,
) -> Result<(), String> {
    let outer = bundle.parent().unwrap();
    let fake = outer.parent().unwrap().join("cursor-home");
    let cursor = fake.join(".cursor");
    let (status, [manifests]) = library.invoke(OP_STAGE_BUNDLE, &[BUNDLE.as_bytes()], 65536)?;
    let manifests: Vec<_> = manifests.split(|byte| *byte == 0).collect();
    let [market, plugin, readme] = manifests.as_slice() else {
        return Err("invalid Cursor bundle manifests".into());
    };
    if status != ap_abi::ERR_OK {
        return Err("invalid Cursor bundle manifests".into());
    }
    super::copy_seed_using(
        pm,
        native,
        outer,
        &["cli-config.json", "mcp.json"].map(OsString::from),
    )?;
    // Native skills are seeded before the selected package contents take precedence.
    let skills = bundle.join("skills");
    if native.join("skills").is_dir() {
        fs::create_dir_all(&skills).map_err(|error| error.to_string())?;
        let staged = native.join("skills");
        let entries = fs::read_dir(&staged)
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect::<io::Result<Vec<_>>>()
            })
            .map_err(|error| error.to_string())?;
        let entries: Vec<_> = entries
            .into_iter()
            .filter(|name| skills.join(name).symlink_metadata().is_err())
            .collect();
        if !entries.is_empty() {
            super::copy_seed_using(pm, &staged, &skills, &entries)?;
        }
    }
    write(&outer.join(".cursor-plugin/marketplace.json"), market)?;
    write(&bundle.join(".cursor-plugin/plugin.json"), plugin)?;
    write(&bundle.join("README.md"), readme)?;
    fs::create_dir_all(&cursor).map_err(|error| error.to_string())?;
    for name in ARTIFACTS {
        link_present(&bundle.join(name), &cursor.join(name))?;
    }
    stage_mcp(library, bundle, native, &cursor, mcp)?;
    let (status, [policy]) = library.invoke(OP_STAGE_POLICY, &[], 4096)?;
    let [attribution, matcher] = policy
        .split(|byte| *byte == 0)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "invalid Cursor staging policy")?;
    if status != ap_abi::ERR_OK {
        return Err("invalid Cursor staging policy".into());
    }
    if !super::keep_attribution() {
        let defaults: Map<String, Value> =
            serde_json::from_slice(attribution).map_err(|_| "invalid Cursor attribution policy")?;
        for (root, source) in [(outer, outer), (bundle, bundle), (cursor.as_path(), native)] {
            let config = root.join("cli-config.json");
            let mut value = read_regular(&source.join("cli-config.json"))?
                .and_then(|data| serde_json::from_slice::<Map<_, _>>(&data).ok())
                .unwrap_or_default();
            let mut entry = value
                .remove("attribution")
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default();
            entry.extend(defaults.clone());
            value.insert("attribution".into(), entry.into());
            write_json(&config, &value.into(), false)?;
        }
    }
    let mut events = BTreeMap::<String, Option<Vec<Value>>>::new();
    for path in [native.join("hooks.json"), bundle.join("hooks/hooks.json")] {
        let error = || format!("invalid Cursor hooks configuration at {}", path.display());
        let Some(bytes) = read_regular(&path)? else { continue };
        let text = std::str::from_utf8(&bytes).map_err(|_| error())?;
        let value = jsonc_parser::cst::CstRootNode::parse(text, &Default::default())
            .map_err(|_| error())?
            .to_serde_value()
            .filter(|value| value.is_object() || value.is_null())
            .ok_or_else(error)?;
        let Some(hooks) = value.get("hooks").filter(|value| !value.is_null()) else { continue };
        let hooks: BTreeMap<String, Option<Vec<Value>>> =
            serde_json::from_value(hooks.clone()).map_err(|_| error())?;
        for (event, commands) in hooks {
            let merged = events.entry(event).or_default();
            if let Some(commands) = commands.filter(|commands| !commands.is_empty()) {
                merged.get_or_insert_with(Vec::new).extend(commands);
            }
        }
    }
    let executable = env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|error| format!("resolve Agentpack host executable: {error}"))?;
    let executable = executable
        .to_str()
        .ok_or("invalid UTF-8 Agentpack executable path")?;
    let word = if executable
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&byte))
    {
        executable.to_owned()
    } else {
        format!("'{}'", executable.replace('\'', "'\\''"))
    };
    let matcher = std::str::from_utf8(matcher).map_err(|_| "invalid Cursor hook matcher")?;
    events.entry("preToolUse".into()).or_default()
        .get_or_insert_with(Vec::new)
        .push(json!({"type":"command", "matcher":matcher, "command":format!("{word} hook-exec code-mode --target cursor")}));
    write_json(
        &cursor.join("hooks.json"),
        &json!({"hooks":events,"version":1}),
        false,
    )?;
    fs::create_dir_all(native).map_err(|error| error.to_string())?;
    for name in MUTABLE_FILES {
        let source = native.join(name);
        if cfg!(unix) || source.is_file() {
            link(&source, &cursor.join(name), false)?;
        }
    }
    link_present(&home.join(".artifacts"), &fake.join(".artifacts"))?;
    storage(home, &fake, native, &cursor)
}

fn stage_mcp(
    library: &mut Handle,
    bundle: &Path,
    native: &Path,
    cursor: &Path,
    mcp: Option<&Value>,
) -> Result<(), String> {
    let user = read_regular(&native.join("mcp.json"))?;
    let projection = project_mcp(library, user.as_deref(), mcp, |name, fields| {
        eprintln!("warning: {}", super::mcp::omission_warning("Cursor", name, fields));
    })?;
    if let Some((pack, mcp)) = projection.pack.zip(mcp) {
        write(&bundle.join("mcp.json"), &pack.config)?;
        let stage = bundle
            .parent()
            .and_then(Path::parent)
            .ok_or("missing Cursor staging generation")?;
        super::mcp::write_code_servers(&stage.join("plugins/agentpack-bundle"), "cursor", pack.code, mcp)?;
    }
    if let Some(merged) = projection.merged {
        write(&cursor.join("mcp.json"), merged.as_bytes())?;
    }
    Ok(())
}

pub(crate) struct McpProjection<'a> {
    pub(crate) pack: Option<super::mcp::JsonProjection<'a>>,
    pub(crate) merged: Option<String>,
    pub(crate) shadowed: BTreeSet<&'a str>,
}

pub(crate) fn project_mcp<'a>(
    library: &mut Handle,
    user: Option<&[u8]>,
    mcp: Option<&'a Value>,
    mut omit: impl FnMut(&'a str, &[&'static str]),
) -> Result<McpProjection<'a>, String> {
    let user_servers = if let Some(data) = user.filter(|data| !data.is_empty()) {
        let text = std::str::from_utf8(data).map_err(|_| "invalid Cursor MCP configuration")?;
        let value = jsonc_parser::cst::CstRootNode::parse(text, &Default::default())
            .map_err(|_| "invalid Cursor MCP configuration")?
            .to_serde_value()
            .filter(|value| value.is_object() || value.is_null())
            .ok_or("invalid Cursor MCP configuration")?;
        match value.get("mcpServers") {
            Some(Value::Object(servers)) => servers.clone(),
            None | Some(Value::Null) => Map::new(),
            _ => return Err("invalid Cursor MCP servers".into()),
        }
    } else {
        Map::new()
    };
    let mut servers = Map::new();
    let mut shadowed = BTreeSet::new();
    let pack = if let Some((mcp, entries)) = mcp
        .and_then(|mcp| Some((mcp, mcp.get("servers")?.as_object()?)))
        .filter(|(_, entries)| !entries.is_empty())
    {
        let any_remote = entries.values().any(|server| server["url"].is_string());
        let mut code = BTreeMap::new();
        let mut tokens = Vec::new();
        let encode = |value: &Value| {
            crate::pm::go_json_escapes(&serde_json::to_string_pretty(value).unwrap())
        };
        for (name, server) in entries {
            let disabled = super::mcp::disabled(mcp, name, server);
            let mut fields = [None, None, None, disabled.map(|disabled| json!(disabled)), None,
                None, server.get("type").cloned(), None];
            let [args, auth, command, _, env, headers, _, url] = &mut fields;
            let code_server = if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
                *args = (!remote.args.is_empty()).then(|| json!(remote.args));
                *env = (!remote.env.is_empty()).then(|| json!(remote.env));
                *headers = (!remote.headers.is_empty()).then(|| json!(remote.headers));
                if let Some(oauth) = &remote.oauth {
                    let scopes = oauth.scopes.as_ref().filter(|scopes| !scopes.is_empty());
                    if !oauth.client_id.is_empty() {
                        let mut client = json!({"CLIENT_ID": oauth.client_id});
                        if !oauth.client_secret.is_empty() {
                            client["CLIENT_SECRET"] = oauth.client_secret.as_str().into();
                        }
                        if let Some(scopes) = scopes {
                            client["scopes"] = json!(scopes);
                        }
                        *auth = Some(client);
                    }
                    let fields: Vec<_> = [
                        (oauth.client_id.is_empty() && scopes.is_some(), "OAuth scopes without a client id"),
                        (oauth.callback_port != 0, "an OAuth callback port"),
                        (!oauth.metadata_url.is_empty(), "an OAuth metadata URL"),
                    ].into_iter().filter_map(|(set, field)| set.then_some(field)).collect();
                    if !fields.is_empty() {
                        omit(name, &fields);
                    }
                }
                *url = Some(json!(remote.url));
                remote.code()
            } else {
                let local = super::mcp::local_server(name, server)?;
                if local.cwd.is_some() {
                    omit(name, &["a working directory (cwd)"]);
                }
                *args = (!local.args.is_empty()).then(|| json!(local.args));
                *command = Some(json!(local.command));
                *env = (!local.env.is_empty()).then(|| json!(local.env));
                *url = server["url"].as_str().map(|url| json!(url));
                Some(local.into())
            };
            tokens.push(encode(&json!(name)));
            let fields = fields.iter().enumerate().filter(|(index, _)| any_remote || !matches!(index, 1 | 5 | 7));
            tokens.extend(fields.map(|(_, value)| value.as_ref().map(encode).unwrap_or_default()));
            if user_servers.contains_key(name) {
                shadowed.insert(name.as_str());
            } else if disabled != Some(true) {
                code.extend(code_server.map(|server| (name, server)));
            }
        }
        let inputs = tokens.iter().map(|field| field.as_bytes()).collect::<Vec<_>>();
        let op = if any_remote { OP_STAGE_REMOTE_MCP } else { OP_STAGE_MCP };
        let (status, [data]) = library.invoke(op, &inputs, 1 << 20)?;
        let data = data
            .strip_prefix(b"plan\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .ok_or("invalid Cursor MCP staging response")?;
        let decoded: Value =
            serde_json::from_slice(data).map_err(|_| "invalid Cursor MCP staging response")?;
        servers = decoded
            .get("mcpServers")
            .and_then(Value::as_object)
            .ok_or("missing Cursor MCP servers")?
            .clone();
        Some(super::mcp::JsonProjection { config: data.to_vec(), code })
    } else {
        None
    };
    let merged = if !servers.is_empty() || user.is_some_and(|data| !data.is_empty()) {
        servers.extend(user_servers);
        let text = serde_json::to_string_pretty(&json!({"mcpServers": servers})).map_err(|error| error.to_string())?;
        Some(crate::pm::go_json_escapes(&text) + "\n")
    } else {
        None
    };
    Ok(McpProjection { pack, merged, shadowed })
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(path.parent().unwrap())
        .and_then(|()| fs::write(path, bytes))
        .map_err(|error| format!("write {}: {error}", path.display()))
}

fn write_json(path: &Path, value: &Value, newline: bool) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    let mut text = crate::pm::go_json_escapes(&text);
    if newline {
        text.push('\n');
    }
    write(path, text.as_bytes())
}

fn link(source: &Path, dest: &Path, directory: bool) -> Result<(), String> {
    fs::create_dir_all(dest.parent().unwrap())
        .and_then(|()| if directory { directory_link(source, dest) } else { file_link(source, dest) })
        .or_else(|error| {
            if same_file(source, dest) || fs::read_link(dest).is_ok_and(|current| current == source) {
                Ok(())
            } else {
                Err(error)
            }
        })
        .map_err(|error| format!("link {}: {error}", dest.display()))
}

fn link_present(source: &Path, dest: &Path) -> Result<(), String> {
    match source.metadata() {
        Ok(info) => link(source, dest, info.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("read {}: {error}", source.display())),
    }
}

fn app_data(home: &Path) -> PathBuf {
    env::var_os("APPDATA").filter(|root| !root.is_empty())
        .map_or_else(|| home.join("AppData/Roaming"), PathBuf::from)
}

fn storage(home: &Path, fake: &Path, native: &Path, cursor: &Path) -> Result<(), String> {
    let (electron, paths) = if cfg!(target_os = "macos") {
        let app = "Library/Application Support/Cursor";
        (
            home.join(app).join("User"),
            vec![
                (home.join(app), fake.join(app)),
                (
                    home.join("Library/Keychains"),
                    fake.join("Library/Keychains"),
                ),
            ],
        )
    } else if cfg!(windows) {
        let app = home.join("AppData/Roaming/Cursor");
        (app.join("User"), vec![(app, fake.join("AppData/Roaming/Cursor"))])
    } else {
        let xdg = |name, default| {
            env::var_os(name)
                .filter(|path| !path.is_empty())
                .map_or_else(|| home.join(default), PathBuf::from)
        };
        let config = xdg("XDG_CONFIG_HOME", ".config");
        let data = xdg("XDG_DATA_HOME", ".local/share");
        (
            config.join("Cursor/User"),
            vec![
                (config.join("Cursor"), fake.join(".config/Cursor")),
                (config.join("cursor"), fake.join(".config/cursor")),
                (data.join("Cursor"), fake.join(".local/share/Cursor")),
            ],
        )
    };
    for name in ["globalStorage", "workspaceStorage"] {
        let candidate = electron.join(name);
        let legacy = native.join("User").join(name);
        let source = if !candidate.exists() && legacy.is_dir() {
            legacy
        } else {
            candidate
        };
        fs::create_dir_all(&source)
            .map_err(|error| format!("create Cursor user storage: {error}"))?;
        link(&source, &cursor.join("User").join(name), true)?;
    }
    for (source, dest) in paths {
        fs::create_dir_all(&source)
            .map_err(|error| format!("create Cursor platform storage: {error}"))?;
        link(&source, &dest, true)?;
    }
    Ok(())
}

pub(super) fn prepare_sign_in(
    home: &Path,
    fake: &Path,
    store: Option<&str>,
) -> Result<bool, String> {
    link_present(&home.join(".artifacts"), &fake.join(".artifacts"))?;
    if !cfg!(target_os = "macos") || store == Some("memory") {
        return Ok(false);
    }
    let source = home.join(".cursor/auth.json");
    let Some(bytes) = read_regular(&source)? else {
        return Ok(false);
    };
    if !crate::gateway::credentials::harnesses::HarnessKind::Cursor.valid_credential(&bytes) {
        return Ok(false);
    }
    let dest = fake.join(".cursor/auth.json");
    if !dest.symlink_metadata().is_ok_and(|info| info.is_file()) {
        link(&source, &dest, false)?;
    }
    Ok(true)
}

fn has_overlay(path: &Path) -> Result<bool, String> {
    match fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|error| error.to_string())?;
                if !entry
                    .file_type()
                    .map_err(|error| error.to_string())?
                    .is_dir()
                    && entry.path().extension().is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("mdc")
                    })
                {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("read Cursor overlay source: {error}")),
    }
}

fn overlay_paths(state: &Path, workspace: &Path) -> Result<Vec<PathBuf>, String> {
    let Some(bytes) = read_regular(&state.join(OVERLAY))? else {
        return Ok(Vec::new());
    };
    let manifest = std::str::from_utf8(&bytes).map_err(|_| "invalid Cursor overlay manifest")?;
    let parent = workspace.join(".cursor");
    let allowed = [parent.join("agents"), parent.join("rules")];
    manifest
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let path = PathBuf::from(line);
            if allowed.contains(&path) {
                Ok(path)
            } else {
                Err("invalid Cursor overlay destination".into())
            }
        })
        .collect()
}

fn verify(bundle: &Path, state: &Path, workspace: &Path) -> Result<bool, String> {
    if !bundle
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("cursor-home/.cursor")
        .is_dir()
    {
        return Ok(false);
    }
    let owned = overlay_paths(state, workspace)?;
    for name in ["agents", "rules"] {
        let source = bundle.join(name);
        let dest = workspace.join(".cursor").join(name);
        if owned.contains(&dest) {
            if !same_file(&dest, &source) {
                return Ok(false);
            }
        } else if has_overlay(&source)?
            && !dest
                .symlink_metadata()
                .is_ok_and(|info| info.is_dir() || info.is_file())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

struct LinkChange {
    destination: PathBuf,
    previous: Option<PathBuf>,
    installed: Option<PathBuf>,
}

pub(crate) struct Overlay {
    record: PathBuf,
    changes: Vec<LinkChange>,
    installed: Vec<u8>,
    committed: bool,
}

impl Overlay {
    pub(crate) fn install(bundle: Option<&Path>, state: &Path, workspace: &Path) -> Result<Self, String> {
        let parent = workspace.join(".cursor");
        let previous = overlay_paths(state, workspace)?;
        let mut overlay = Self { record: state.join(OVERLAY), changes: Vec::new(), installed: Vec::new(), committed: false };
        if bundle.is_none() && previous.is_empty() {
            return Ok(overlay);
        }
        match parent.symlink_metadata() {
            Ok(info) if !info.is_dir() => return Err("Cursor workspace .cursor must be a directory".into()),
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(format!("inspect Cursor workspace: {error}")),
        }
        for name in ["agents", "rules"] {
            let destination = parent.join(name);
            let source = match bundle.map(|bundle| bundle.join(name)) {
                Some(source) if has_overlay(&source)? => Some(source),
                _ => None,
            };
            let old = match destination.symlink_metadata() {
                Ok(_) if previous.contains(&destination) && fs::read_link(&destination).is_ok() =>
                    Some(fs::read_link(&destination).map_err(|error| error.to_string())?),
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(format!("inspect Cursor overlay: {error}")),
            };
            if source.is_some() {
                overlay.installed.extend_from_slice(destination.as_os_str().as_encoded_bytes());
                overlay.installed.push(b'\n');
            }
            if old != source {
                replace_link(&destination, old.is_some(), source.as_deref())?;
                overlay.changes.push(LinkChange { destination, previous: old, installed: source });
            }
        }
        Ok(overlay)
    }

    pub(crate) fn commit(mut self) -> Result<(), String> {
        if self.installed.is_empty() {
            match fs::remove_file(&self.record) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.to_string()),
                _ => (),
            }
        } else {
            super::files::write_private(&self.record, &self.installed)?;
        }
        self.committed = true;
        Ok(())
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for change in self.changes.iter().rev() {
            let same = match fs::read_link(&change.destination) {
                Ok(path) => change.installed.as_ref().is_some_and(|source|
                    source == &path || same_file(&change.destination, source)),
                Err(error) => change.installed.is_none() && error.kind() == io::ErrorKind::NotFound,
            };
            if same && replace_link(&change.destination, change.installed.is_some(), change.previous.as_deref()).is_err() {
                crate::state::obs::command_failure(&["cursor".into()]);
            }
        }
    }
}

fn replace_link(destination: &Path, replace: bool, source: Option<&Path>) -> Result<(), String> {
    let Some(source) = source else {
        return remove_directory_link(destination).map_err(|error| error.to_string());
    };
    if !replace {
        return link(source, destination, true);
    }
    let scratch = tempfile::tempdir_in(destination.parent().unwrap()).map_err(|error| error.to_string())?;
    let link = scratch.path().join("overlay");
    directory_link(source, &link).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    return fs::rename(link, destination).map_err(|error| error.to_string());
    #[cfg(windows)]
    {
        use crate::platform::staging::rename;
        let old = scratch.path().join("previous");
        rename(destination, &old, false).map_err(|error| error.to_string())?;
        if let Err(error) = rename(&link, destination, false) {
            if rename(&old, destination, false).is_err() {
                let _ = scratch.keep();
                return Err(format!("replace Cursor overlay: {error}; previous overlay retained at {}", old.display()));
            }
            return Err(error.to_string());
        }
        Ok(())
    }
}

fn remove_directory_link(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::remove_file(path);
    #[cfg(windows)]
    fs::remove_dir(path)
}

#[cfg(all(test, windows))]
#[test]
fn replaces_and_removes_only_the_overlay_link() {
    let fixture = tempfile::tempdir().unwrap();
    let first = fixture.path().join("first");
    let second = fixture.path().join("second");
    let overlay = fixture.path().join("overlay");
    for source in [&first, &second] {
        fs::create_dir(source).unwrap();
        fs::write(source.join("rule.md"), b"fixture").unwrap();
    }
    replace_link(&overlay, false, Some(&first)).unwrap();
    assert!(same_file(&overlay, &first));
    replace_link(&overlay, true, Some(&second)).unwrap();
    assert!(same_file(&overlay, &second));
    replace_link(&overlay, true, None).unwrap();
    assert!(overlay.symlink_metadata().is_err());
    assert!(first.join("rule.md").is_file());
    assert!(second.join("rule.md").is_file());
}
