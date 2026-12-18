use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    fs::{self, FileTimes},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{symlink, DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    process::ExitCode,
};

use toml_edit::{Array, DocumentMut, Item, Key, Table, Value};

use super::files::{lock_file, private_dir, read_regular, write_private};
use crate::libraries::{self, Handle};

const OP_LAUNCH: u32 = 12;
const OP_STAGE_COMPANION: u32 = 16;
const OP_STAGE_MCP: u32 = 17;
const OP_STAGE_REMOTE_MCP: u32 = 18;
const PLUGIN: &str = "agentpack-bundle";
const CONFIG: &str = "config.toml";
const CREDENTIALS: [&str; 2] = ["auth.json", "mcp_credentials.json"];

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("--proxy requires claude".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let home = super::user_home()?;
    let native = home.join(".grok");
    let ap_home = libraries::agentpack_home().ok_or("cannot find the Agentpack home")?;
    let shared = ap_home.join("shared/grok");
    let mut library = libraries::load_pinned("harness_grok")?.allocate()?;
    let (prepared, root) = prepare(
        &mut library,
        &definition,
        &workspace,
        mode,
        launch.strict_external,
        &home,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=grok mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    if let Some(code) = launch.strict_refusal(mode) {
        return Ok(code);
    }
    let mut inputs = vec![
        root.as_os_str().as_encoded_bytes(),
        workspace.as_os_str().as_encoded_bytes(),
        if launch.yolo { b"true" } else { b"false" },
    ];
    inputs.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_LAUNCH, &inputs, 1 << 20)?;
    let Some((home, argv)) = plan
        .strip_prefix(b"plan\0GROK_HOME=")
        .and_then(|bytes| {
            bytes
                .iter()
                .position(|byte| *byte == 0)
                .map(|split| (&bytes[..split], &bytes[split + 1..]))
        })
        .filter(|_| status == ap_abi::ERR_OK)
    else {
        return Err("invalid Grok terminal plan".into());
    };
    sync_credentials(&native, &root, &shared, false)?;
    let mut command = super::process::command("Grok", "GROK_PATH", "grok", &workspace)?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(super::process::arguments(argv))
        .env("GROK_HOME", OsStr::from_bytes(home))
        .spawn()
        .map_err(|error| format!("start Grok: {error}"))?;
    let status = super::presence::wait(child, &workspace, "grok")?;
    sync_credentials(&native, &root, &shared, true)?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(super) fn config_inputs(home: &Path) -> Vec<PathBuf> {
    [".grok/config.toml", ".grok/hooks", ".claude/settings.json"]
        .map(|name| home.join(name))
        .to_vec()
}

pub(super) fn prepare(
    library: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    home: &Path,
) -> Result<(crate::pm::frozen::Prepared, PathBuf), String> {
    let native = home.join(".grok");
    let inherited = config_inputs(home);
    let component = crate::cli::definition::mode_component(mode);
    let selected = RefCell::new(None);
    let prepared = crate::pm::frozen::prepare_grok(
        definition,
        workspace,
        mode,
        strict_external,
        &inherited,
        |bundle, state| {
            let root = home_path(bundle, state, &component);
            let linked =
                fs::read_link(root.join("plugins").join(PLUGIN)).is_ok_and(|link| link == bundle);
            let sessions = root
                .join("sessions")
                .metadata()
                .ok()
                .zip(native.join("sessions").metadata().ok())
                .is_some_and(|(left, right)| {
                    (left.dev(), left.ino()) == (right.dev(), right.ino())
                });
            let enabled = read_regular(&root.join(CONFIG)).ok().flatten()
                .and_then(|bytes| parse(&bytes).ok())
                .and_then(|config| {
                    let entries = config.get("plugins")?.get("enabled")?.as_array()?;
                    Some(entries.iter().all(|value| value.is_str())
                        && entries.iter().any(|value| value.as_str() == Some(PLUGIN)))
                })
                .unwrap_or(false);
            if !linked || !sessions || !enabled {
                return Ok(false);
            }
            *selected.borrow_mut() = Some(root);
            Ok(true)
        },
        |bundle, state, mcp| {
            stage(library, bundle, &native, state, &component, mcp)
        },
        |mut staged| {
            staged.published = true;
            *selected.borrow_mut() = Some(staged.root.clone());
            Ok(())
        },
    )?;
    let root = selected
        .into_inner()
        .ok_or("Grok launch has no staged home")?;
    Ok((prepared, root))
}

pub(super) fn stage(
    library: &mut Handle,
    bundle: &Path,
    native: &Path,
    state: &Path,
    component: &str,
    mcp: Option<&serde_json::Value>,
) -> Result<Home, String> {
    super::write_companions(
        library,
        OP_STAGE_COMPANION,
        bundle,
        &[("plugin.json", b"manifest", 0o644)],
    )?;
    let staged = Home::reserve(home_path(bundle, state, component))?;
    setup(library, native, &staged.root, bundle)?;
    if let Some(guidance) = super::staging::take_guidance(bundle)? {
        let output = staged.root.join("AGENTS.md");
        let existing = read_regular(&output)?.unwrap_or_default();
        let base = std::str::from_utf8(&existing).map_err(|_| "invalid Grok guidance")?;
        super::staging::write_guidance(&output, base, &guidance)?;
    }
    if let Some(mcp) = mcp {
        write_mcp(library, &staged.root, bundle, mcp)?;
    }
    Ok(staged)
}

fn home_path(bundle: &Path, state: &Path, component: &str) -> PathBuf {
    let generation = bundle
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .file_name()
        .unwrap();
    state.join("grok-homes").join(component).join(generation)
}

pub(crate) fn retire_home(state: &Path, home: &Path, component: &str, generation: &str) -> io::Result<()> {
    let homes = state.join("grok-homes");
    let mode = homes.join(component);
    let root = mode.join(generation);
    for path in [&homes, &mode, &root] {
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => (),
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    let shared = home.join("shared/grok");
    for name in CREDENTIALS {
        match read_regular(&root.join(name)) {
            Ok(None) => (),
            Ok(Some(local)) if read_regular(&shared.join(name)).ok().flatten().as_ref() == Some(&local) => (),
            _ => return Ok(()),
        }
    }
    fs::remove_dir_all(root)
}

pub(super) struct Home {
    pub(super) root: PathBuf,
    pub(super) published: bool,
}

impl Home {
    fn reserve(root: PathBuf) -> Result<Self, String> {
        private_dir(root.parent().unwrap())?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(|error| format!("create Grok home: {error}"))?;
        Ok(Self {
            root,
            published: false,
        })
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if !self.published && fs::remove_dir_all(&self.root).is_err() {
            crate::state::obs::command_failure(&["grok".into()]);
        }
    }
}

fn setup(library: &mut Handle, native: &Path, root: &Path, bundle: &Path) -> Result<(), String> {
    let sessions = native.join("sessions");
    fs::create_dir_all(&sessions)
        .and_then(|()| symlink(&sessions, root.join("sessions")))
        .map_err(|error| format!("link Grok sessions: {error}"))?;
    super::copy_seed(
        native,
        root,
        &[CONFIG, "skills", "agents", "commands", "plugins"].map(OsString::from),
    )?;
    if !super::keep_attribution() {
        super::write_companions(
            library,
            OP_STAGE_COMPANION,
            root,
            &[("AGENTS.md", b"attribution", 0o644)],
        )?;
    }
    let config_file = root.join(CONFIG);
    let config = read_regular(&config_file)?.unwrap_or_default();
    let mut config = parse(&config)?;
    enable_bundle(library, &mut config)?;
    let lsp_input = bundle.join(super::LSP_INPUT);
    if let Some(servers) = read_regular(&lsp_input)? {
        if enable_lsp(&mut config)? {
            eprintln!("warning: Grok user config already disables LSP tools");
        }
        write_private(&root.join("lsp.json"), &servers)?;
        fs::remove_file(&lsp_input).map_err(|error| format!("remove staged Grok LSP input: {error}"))?;
    }
    fs::write(&config_file, config.to_string())
        .map_err(|error| format!("stage Grok configuration: {error}"))?;
    let plugins = root.join("plugins");
    let target = plugins.join(PLUGIN);
    fs::create_dir_all(&plugins)
        .and_then(|()| symlink(bundle, target))
        .map_err(|error| format!("link trusted Grok plugin: {error}"))?;
    Ok(())
}

pub(crate) fn enable_bundle(library: &mut Handle, config: &mut DocumentMut) -> Result<(), String> {
    let (status, [defaults]) = library.invoke(OP_STAGE_COMPANION, &[b"plugin"], 1024)?;
    if status != ap_abi::ERR_OK {
        return Err(format!("Grok plugin settings failed: status {status}"));
    }
    let parsed = parse(&defaults)?;
    let enabled_plugin = parsed["plugins"]["enabled"]
        .as_array()
        .and_then(|array| array.get(0))
        .ok_or("invalid Grok plugin settings")?;
    let plugins = config
        .entry("plugins")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("Grok plugins must be a TOML table")?;
    if !plugins.contains_key("enabled") {
        plugins.insert("enabled", Item::Value(Value::Array(Array::new())));
    }
    let enabled = plugins
        .get_mut("enabled")
        .and_then(Item::as_array_mut)
        .ok_or("Grok plugins.enabled must be an array of strings")?;
    if enabled.iter().any(|entry| entry.as_str().is_none()) {
        return Err("Grok plugins.enabled must be an array of strings".into());
    }
    if !enabled.iter().any(|value| value.as_str() == Some(PLUGIN)) {
        if enabled.is_empty() {
            let mut array = Array::new();
            array.push_formatted(enabled_plugin.clone());
            *enabled = array;
        } else {
            enabled.push_formatted(enabled_plugin.clone());
        }
    }
    Ok(())
}

pub(crate) fn enable_lsp(config: &mut DocumentMut) -> Result<bool, String> {
    let features = config.entry("features")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("features must be a TOML table")?;
    if let Some(value) = features.get("lsp_tools") {
        return Ok(value.as_bool() == Some(false));
    }
    features.insert("lsp_tools", toml_edit::value(true));
    Ok(false)
}

pub(crate) fn parse(data: &[u8]) -> Result<DocumentMut, String> {
    std::str::from_utf8(data)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or("invalid Grok TOML configuration".into())
}

fn write_mcp(
    library: &mut Handle,
    home: &Path,
    bundle: &Path,
    mcp: &serde_json::Value,
) -> Result<(), String> {
    let Some(entries) = mcp.get("servers").and_then(serde_json::Value::as_object) else {
        return Ok(());
    };
    if entries.is_empty() {
        return Ok(());
    }
    let path = home.join(CONFIG);
    let mut config = parse(&read_regular(&path)?.ok_or("missing staged Grok configuration")?)?;
    let projection = project_mcp(library, &mut config, entries, mcp, |name, fields| {
        eprintln!("warning: {}", super::mcp::omission_warning("Grok", name, fields));
    })?;
    write_private(&path, config.to_string().as_bytes())?;
    let stage = bundle
        .parent()
        .and_then(Path::parent)
        .ok_or("missing Grok staging generation")?;
    super::mcp::write_code_servers(&stage.join("plugins/agentpack-bundle"), "grok", projection.code, mcp)
}

pub(crate) fn project_mcp<'a>(
    library: &mut Handle,
    config: &mut DocumentMut,
    entries: &'a serde_json::Map<String, serde_json::Value>,
    mcp: &serde_json::Value,
    mut omit: impl FnMut(&'a str, &[&'static str]),
) -> Result<super::mcp::TomlProjection<'a>, String> {
    let servers = config
        .entry("mcp_servers")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
        .ok_or("MCP seed: mcp_servers must be a TOML table")?;
    let mut code = std::collections::BTreeMap::new();
    let mut shadowed = std::collections::BTreeSet::new();
    for (name, server) in entries {
        if servers.contains_key(name) {
            shadowed.insert(name.as_str());
            continue;
        }
        let disabled = super::mcp::disabled(mcp, name, server) == Some(true);
        let (op, endpoint, args, vars, projection) = if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
            if remote.oauth.is_some() {
                omit(name, &["OAuth client settings"]);
            }
            let endpoint = Value::from(remote.url.as_str()).to_string();
            let headers = super::mcp::toml_strings(&remote.headers);
            (OP_STAGE_REMOTE_MCP, endpoint, String::new(), headers, remote.code())
        } else {
            let local = super::mcp::local_server(name, server)?;
            if local.cwd.is_some() {
                omit(name, &["a working directory (cwd)"]);
            }
            let command = Value::from(local.command.as_str()).to_string();
            let args = if local.args.is_empty() {
                String::new()
            } else {
                local.args.iter().map(|arg| Value::from(arg.as_str())).collect::<Array>().to_string()
            };
            let env = super::mcp::toml_strings(&local.env);
            (OP_STAGE_MCP, command, args, env, Some(local.into()))
        };
        let name_key = Key::new(name);
        let name_key = name_key.display_repr();
        let mut input = vec![
            name_key.as_bytes(), endpoint.as_bytes(), args.as_bytes(),
            if disabled { b"true" } else { b"false" },
        ];
        input.extend(vars.iter().map(|value| value.as_bytes()));
        let (status, [data]) = library.invoke(op, &input, 1 << 20)?;
        let data = data
            .strip_prefix(b"plan\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .ok_or("invalid Grok MCP staging response")?;
        let parsed = parse(data)?;
        let value = parsed
            .get("mcp_servers")
            .and_then(|servers| servers.get(name))
            .ok_or("missing Grok MCP server projection")?;
        servers.insert(name, value.clone());
        if !disabled {
            code.extend(projection.map(|server| (name, server)));
        }
    }
    Ok(super::mcp::TomlProjection { code, shadowed })
}

pub(super) fn sync_credentials(
    native: &Path,
    root: &Path,
    shared: &Path,
    after: bool,
) -> Result<(), String> {
    private_dir(shared)?;
    let lock = lock_file(&shared.join(".lock"))?;
    lock.lock()
        .map_err(|error| format!("lock Grok credentials: {error}"))?;
    for name in CREDENTIALS {
        let local = root.join(name);
        let global = shared.join(name);
        let marker = shared.join(format!("{name}.initialized"));
        if after {
            if let Some(local_time) = modification(&local)? {
                if modification(&global)?.is_none_or(|time| local_time > time) {
                    copy_credential(&local, &global, local_time)?;
                }
            }
            if !marker.exists() {
                write_private(&marker, b"")?;
            }
            continue;
        }
        if modification(&global)?.is_none() && !marker.exists() {
            let user = native.join(name);
            if let Some(time) = modification(&user)? {
                copy_credential(&user, &global, time)?;
            }
        }
        if let Some(mut time) = modification(&global)? {
            if let Some(local_time) = modification(&local)?.filter(|stamp| *stamp > time) {
                copy_credential(&local, &global, local_time)?;
                time = local_time;
            }
            if modification(&local)? != Some(time) {
                copy_credential(&global, &local, time)?;
            }
        } else if marker.exists() {
            match fs::remove_file(&local) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(format!("remove stale staged Grok credentials: {error}")),
            }
        }
    }
    Ok(())
}

fn modification(path: &Path) -> Result<Option<std::time::SystemTime>, String> {
    match path.symlink_metadata() {
        Ok(info) if info.is_file() => info.modified().map(Some).map_err(|error| error.to_string()),
        Ok(_) => Err(format!(
            "credential source is not a regular file: {}",
            path.display()
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("inspect Grok credentials: {error}")),
    }
}

fn copy_credential(
    source: &Path,
    target: &Path,
    time: std::time::SystemTime,
) -> Result<(), String> {
    let bytes = read_regular(source)?.ok_or("Grok credential source disappeared")?;
    let mut temporary = tempfile::NamedTempFile::new_in(target.parent().unwrap())
        .map_err(|error| format!("prepare Grok credentials: {error}"))?;
    temporary
        .write_all(&bytes)
        .and_then(|()| {
            temporary
                .as_file()
                .set_times(FileTimes::new().set_modified(time))
        })
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| format!("write Grok credentials: {error}"))?;
    temporary
        .persist(target)
        .map_err(|error| format!("replace Grok credentials: {}", error.error))?;
    Ok(())
}
