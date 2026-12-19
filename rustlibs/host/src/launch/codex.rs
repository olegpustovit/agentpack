mod credentials;
pub(crate) mod generation;
pub(in crate::launch) mod legacy_auth;
#[cfg(all(test, target_os = "linux"))]
mod startup;

use std::{
    cell::RefCell,
    ffi::OsString,
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(unix)]
use std::os::unix::fs::{symlink as file_link, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::fs::{symlink_file as file_link, OpenOptionsExt};

use toml_edit::{DocumentMut, Item, Key, Table};

use super::files::{different_volume, directory_link, read_regular, same_file, write_private};
use crate::libraries::{self, Handle};
use credentials::Credentials;
use generation::Home;

const OP_TERMINAL_PLAN: u32 = 4;
const OP_AUTH_EXIT: u32 = 9;
const OP_STAGE_CONFIG: u32 = 14;
const OP_STAGE_MCP: u32 = 15;
const OP_STAGE_REMOTE_MCP: u32 = 16;
const OP_STAGE_HOOK: u32 = 17;
const DURABLE_DIRECTORIES: [&str; 3] = ["sessions", "archived_sessions", "thread-writer-locks"];
const HISTORY: &str = "history.jsonl";
const CONFIG: &str = "config.toml";

pub(crate) struct LaunchHome {
    home: Home,
    credentials: Credentials,
}

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("--proxy requires claude".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let native = super::user_home()?.join(".codex");
    let ap_home = libraries::agentpack_home().ok_or("cannot find the Agentpack home")?;
    let mut library = libraries::load_pinned("harness_codex")?.allocate()?;
    let (prepared, launch_home) = setup(
        &definition,
        &workspace,
        mode,
        launch.strict_external,
        &native,
        &ap_home,
        &mut library,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=codex mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    if let Some(code) = launch.strict_refusal(mode) {
        return Ok(code);
    }
    let session = if std::env::var_os("AGENTPACK_SESSION_WORKER").as_deref() == Some("1".as_ref()) {
        std::env::var("AGENTPACK_SESSION_ID").ok().filter(|id| !id.is_empty())
    } else {
        None
    };
    if let Some(session) = &session {
        use crate::gateway::worker;
        if !worker::valid_id(session) {
            return Err("invalid session ID".into());
        }
        let dir = ap_home.join("network/sessions").join(session);
        let selected = super::selected_environment(&definition, &workspace, mode, "codex")?;
        worker::conversation::record_launch_environment(&dir, &prepared.stamp, &selected)
            .map_err(|error| error.to_string())?;
    }
    let mut fields = vec![if launch.yolo {
        b"true".as_slice()
    } else {
        b"false"
    }];
    fields.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_TERMINAL_PLAN, &fields, 1 << 20)?;
    let mut plan = plan.splitn(4, |byte| *byte == 0);
    let (Some(b"plan"), Some(mode @ (b"normal" | b"login")), Some(b"CODEX_HOME=")) =
        (plan.next(), plan.next(), plan.next())
    else {
        return Err("invalid Codex terminal plan".into());
    };
    if status != ap_abi::ERR_OK {
        return Err(format!("Codex terminal plan failed: status {status}"));
    }
    let arguments = plan.next().into_iter().flat_map(super::process::arguments);
    launch_home.reconcile()?;
    let login = if mode == b"login" {
        let temp = tempfile::Builder::new()
            .prefix(".codex-login-")
            .tempdir_in(launch_home.home.root.parent().unwrap())
            .map_err(|error| format!("create isolated Codex login: {error}"))?;
        let config =
            fs::read(launch_home.home.root.join(CONFIG)).map_err(|error| error.to_string())?;
        write_private(&temp.path().join(CONFIG), &config)?;
        Some(temp)
    } else {
        None
    };
    let native_home = login
        .as_ref()
        .map_or(launch_home.home.root.as_path(), |directory| {
            directory.path()
        });
    let mut command = super::process::command("Codex", "CODEX_PATH", "codex", &workspace)?;
    if let (None, Some(session)) = (&login, session) {
        if let Ok(executable) = std::env::current_exe() {
            command.args(["-c", &session_notify(native_home, &executable, &session)?]);
        }
    }
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(arguments)
        .env("CODEX_HOME", native_home)
        .spawn()
        .map_err(|error| format!("start Codex: {error}"))?;
    launch_home.reclaim_alongside_launch();
    let status = super::presence::wait(child, &workspace, "codex")?;
    if let Err(error) = launch_home.credentials.finish_auth(
        &launch_home.home.root,
        login.as_ref().map(|directory| directory.path()),
        || {
            let (status, [action]) = library.invoke(OP_AUTH_EXIT, &fields[1..], 32)?;
            match (status, action.as_slice()) {
                (ap_abi::ERR_OK, b"logout") => Ok(true),
                (ap_abi::ERR_OK, b"restore") => Ok(false),
                _ => Err("invalid Codex credential exit plan".into()),
            }
        },
    ) {
        if let Some(directory) = login {
            return Err(format!("{error} ({})", directory.keep().display()));
        }
        return Err(error);
    }
    launch_home.reconcile()?;
    drop(launch_home);
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

fn session_notify(home: &Path, executable: &Path, session: &str) -> Result<String, String> {
    let executable = executable.to_string_lossy();
    let mut command = vec![
        executable.as_ref(),
        "hook-exec",
        "session-state",
        "--target",
        "codex",
        "--session",
        session,
        "--state",
        "idle",
    ];
    let bytes = read_regular(&home.join(CONFIG))?.unwrap_or_default();
    let config = parse_config(&bytes)?;
    if let Some(notify) = config.get("notify").and_then(Item::as_array) {
        if !notify.is_empty() && notify.iter().all(|arg| arg.is_str()) {
            command.push("--");
            command.extend(notify.iter().filter_map(|arg| arg.as_str()));
        }
    }
    serde_json::to_string(&command)
        .map(|encoded| format!("notify={encoded}"))
        .map_err(|error| error.to_string())
}

pub(super) fn config_inputs(native: &Path) -> [PathBuf; 5] {
    [CONFIG, "AGENTS.md", "hooks.json", "skills", "themes"].map(|name| native.join(name))
}

pub(super) fn setup(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    native: &Path,
    ap_home: &Path,
    library: &mut Handle,
) -> Result<(crate::pm::frozen::Prepared, LaunchHome), String> {
    let inherited = config_inputs(native);
    let selected = RefCell::new(None);
    let prepared = crate::pm::frozen::prepare_codex(
        project,
        workspace,
        mode,
        strict_external,
        &inherited,
        |bundle, state| {
            let credentials = Credentials::new(native, ap_home, state);
            let Some(home) = Home::current(project, bundle.parent().unwrap(), state, mode)? else {
                return Ok(false);
            };
            if !verify_history(&home.root, native) || !credentials.verify(&home.root)? {
                return Ok(false);
            }
            *selected.borrow_mut() = Some(LaunchHome { home, credentials });
            Ok(true)
        },
        |bundle, state, pm| {
            use crate::pm::frozen;
            let staged = LaunchHome::reserve(project, mode, state, native, ap_home)?;
            frozen::sync_with_pm(project, workspace, mode, frozen::Output::CodexLaunch(bundle, staged.root()), pm)
                .map_err(frozen::launch_error)?;
            let mcp = super::mcp::take_native_config(bundle)?;
            staged.stage(native, bundle, library, pm, mcp.as_ref())?;
            Ok((
                staged.root().to_owned(),
                (bundle.parent().unwrap().to_owned(), staged),
            ))
        },
        |(stage, mut launch_home)| {
            launch_home.publish(&stage)?;
            *selected.borrow_mut() = Some(launch_home);
            Ok(())
        },
    )?;
    Ok((
        prepared,
        selected
            .into_inner()
            .ok_or("Codex launch has no staged home")?,
    ))
}

impl LaunchHome {
    pub(super) fn reconcile(&self) -> Result<(), String> {
        self.credentials.reconcile(&self.home.root)
    }

    pub(super) fn reclaim_alongside_launch(&self) {
        self.home.reclaim_alongside_launch(self.credentials.clone());
    }

    pub(crate) fn reserve(
        project: &Path,
        mode: &str,
        state: &Path,
        native: &Path,
        ap_home: &Path,
    ) -> Result<Self, String> {
        Ok(Self {
            home: Home::reserve(project, state, mode)?,
            credentials: Credentials::new(native, ap_home, state),
        })
    }

    pub(super) fn stage(
        &self,
        native: &Path,
        bundle: &Path,
        library: &mut Handle,
        pm: &mut Handle,
        mcp: Option<&serde_json::Value>,
    ) -> Result<(), String> {
        prepare_home(self.root(), native, bundle, library, pm, &self.credentials)?;
        stage_config(self.root(), native, bundle.parent().unwrap(), library, mcp)
    }

    pub(crate) fn root(&self) -> &Path {
        &self.home.root
    }

    pub(super) fn publish(&mut self, stage: &Path) -> Result<(), String> {
        self.home.publish(stage)
    }

    pub(crate) fn publication_guard(&self) -> Result<super::files::LockedFile, String> {
        self.home.publication_guard()
    }

    pub(crate) fn publication_files(&self, stage: &Path) -> [(PathBuf, Vec<u8>); 2] {
        self.home.publication_files(stage)
    }

    pub(crate) fn retain(&mut self) {
        self.home.retain();
    }
}

fn prepare_home(
    root: &Path,
    native: &Path,
    bundle: &Path,
    library: &mut Handle,
    pm: &mut Handle,
    credentials: &Credentials,
) -> Result<(), String> {
    fs::create_dir_all(native).map_err(|error| format!("create native Codex home: {error}"))?;
    let entries = [CONFIG, "hooks.json", "skills", "themes"].map(OsString::from);
    super::copy_seed_using(pm, native, root, &entries)?;
    let hooks = root.join("hooks.json");
    let has_package_hooks = bundle.join("hooks.json").is_file();
    let seeded_hooks = super::files::read_regular(&hooks)?;
    let entries = fs::read_dir(bundle)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<std::io::Result<Vec<_>>>()
        })
        .map_err(|error| error.to_string())?;
    if !entries.is_empty() {
        super::copy_staged_packages(pm, bundle, root, &entries)?;
    }
    if let Some(seed) = seeded_hooks {
        merge_seeded_hooks(library, &hooks, &seed, has_package_hooks)?;
    }
    fs::remove_dir_all(bundle).map_err(|error| format!("remove Codex staging input: {error}"))?;
    for name in DURABLE_DIRECTORIES {
        let directory = native.join(name);
        fs::create_dir_all(&directory)
            .and_then(|()| directory_link(&directory, &root.join(name)))
            .map_err(|error| format!("link Codex {name}: {error}"))?;
    }
    let history = native.join(HISTORY);
    let mut open = OpenOptions::new();
    open.create(true).append(true);
    #[cfg(unix)]
    open.mode(0o600).custom_flags(libc::O_NONBLOCK);
    let file = open.open(&history)
        .map_err(|error| format!("open Codex history: {error}"))?;
    if !file.metadata().is_ok_and(|info| info.is_file()) {
        return Err("Codex history must be a regular file".into());
    }
    match fs::hard_link(&history, root.join(HISTORY)) {
        Ok(()) => (),
        Err(error) if different_volume(&error) => {
            file_link(history, root.join(HISTORY))
                .map_err(|error| format!("link Codex history: {error}"))?
        }
        Err(error) => return Err(format!("link Codex history: {error}")),
    }
    credentials.stage(root)
}

pub(crate) fn merge_seeded_hooks(library: &mut Handle, path: &Path, seed: &[u8], has_package_hooks: bool) -> Result<(), String> {
    let staged = if has_package_hooks {
        Some(super::files::read_regular(path)?.ok_or("missing staged Codex hooks")?)
    } else {
        None
    };
    if let Some(output) = render_seeded_hooks(library, seed, staged.as_deref())? {
        super::files::write_private(path, output.as_bytes())?;
    }
    Ok(())
}

pub(crate) fn render_seeded_hooks(
    library: &mut Handle,
    seed: &[u8],
    staged: Option<&[u8]>,
) -> Result<Option<String>, String> {
    use serde_json::{json, Value};
    let seed: Value = serde_json::from_slice(seed).map_err(|_| "invalid native Codex hooks")?;
    let seed = seed.get("hooks").and_then(Value::as_object).or_else(|| seed.as_object())
        .ok_or("invalid native Codex hook events")?;
    let mut events = std::collections::BTreeMap::<String, Vec<Value>>::new();
    for (name, seeded) in seed {
        let Ok(event) = super::hook::parse_event(name) else { continue };
        let (status, [plan]) = library.invoke(OP_STAGE_HOOK, &[b"ap", event.as_bytes(), b"command", b"native"], 128)?;
        if status == ap_abi::ERR_UNSUPPORTED && staged.is_none() {
            return Ok(None);
        }
        if status != ap_abi::ERR_OK || !plan.starts_with(b"plan\0") {
            return Err("pinned Codex library cannot stage native hooks".into());
        }
        if plan == b"plan\0" {
            continue;
        }
        for group in seeded.as_array().ok_or("invalid native Codex hook groups")? {
            let matcher = group["matcher"].as_str().filter(|matcher| !matcher.is_empty());
            let handlers = group["hooks"].as_array().map_or_else(|| std::slice::from_ref(group), Vec::as_slice);
            for handler in handlers {
                let handler = handler.as_object().ok_or("invalid native Codex hook")?;
                let kind = handler.get("type").and_then(Value::as_str).ok_or("missing native Codex hook type")?;
                if !matches!(kind, "command" | "http" | "prompt" | "agent") {
                    continue;
                }
                let fields = super::hook::execution_handler(handler).ok_or("invalid native Codex hook payload")?;
                let mut fields = fields.as_object().unwrap().values().next().unwrap().clone();
                fields["type"] = kind.into();
                let mut group = json!({"hooks":[fields]});
                if let Some(matcher) = matcher {
                    group["matcher"] = matcher.into();
                }
                events.entry(event.into()).or_default().push(group);
            }
        }
    }
    if let Some(staged) = staged {
        let staged: Value = serde_json::from_slice(staged).map_err(|_| "invalid staged Codex hooks")?;
        let staged = staged["hooks"].as_object().ok_or("invalid staged Codex hook events")?;
        for (event, groups) in staged {
            let groups = groups.as_array().ok_or("invalid staged Codex hook groups")?;
            events.entry(event.to_owned()).or_default().extend(groups.iter().cloned());
        }
    }
    if events.is_empty() {
        return Ok(None);
    }
    let staged = json!({"hooks":events});
    let output = crate::pm::go_json_escapes(&serde_json::to_string_pretty(&staged).unwrap()) + "\n";
    Ok(Some(output))
}

pub(crate) fn parse_config(data: &[u8]) -> Result<DocumentMut, String> {
    std::str::from_utf8(data)
        .ok()
        .and_then(|data| data.parse().ok())
        .ok_or("invalid Codex TOML configuration".into())
}

fn stage_config(
    root: &Path,
    native: &Path,
    stage: &Path,
    library: &mut Handle,
    mcp: Option<&serde_json::Value>,
) -> Result<(), String> {
    let file = root.join(CONFIG);
    let bytes = read_regular(&file)?.unwrap_or_default();
    let mut config = parse_config(&bytes)?;
    let (status, [defaults]) = library.invoke(
        OP_STAGE_CONFIG,
        &[native.as_os_str().as_encoded_bytes()],
        1 << 15,
    )?;
    let defaults = defaults
        .strip_prefix(b"config\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid Codex staging configuration")?;
    for (key, value) in parse_config(defaults)?.into_table() {
        if key != "sqlite_home" || !config.contains_key(&key) {
            config.insert(&key, value);
        }
    }
    if !super::keep_attribution() {
        config.remove("commit_attribution");
    }
    if let Some(mcp) = mcp {
        let projection = project_mcp(library, &mut config, mcp, |name, fields| {
            eprintln!("warning: {}", super::mcp::omission_warning("Codex", name, fields));
        })?;
        super::mcp::write_code_servers(&stage.join("plugins/agentpack-bundle"), "codex", projection.code, mcp)?;
    }
    config.as_table_mut().sort_values();
    let text = config.to_string();
    let mut open = OpenOptions::new();
    open.create(true).write(true);
    #[cfg(unix)]
    open.truncate(true).mode(0o644).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    #[cfg(windows)]
    open.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    let mut file = open.open(&file)
        .map_err(|error| format!("open staged Codex config: {error}"))?;
    #[cfg(windows)]
    crate::platform::staging::check_regular(&file, false).and_then(|()| file.set_len(0))
        .map_err(|error| format!("update staged Codex config: {error}"))?;
    std::io::Write::write_all(&mut file, text.as_bytes())
        .map_err(|error| format!("write staged Codex config: {error}"))
}

pub(crate) fn project_mcp<'a>(
    library: &mut Handle,
    config: &mut DocumentMut,
    mcp: &'a serde_json::Value,
    mut omit: impl FnMut(&'a str, &[&'static str]),
) -> Result<super::mcp::TomlProjection<'a>, String> {
    let Some(entries) = mcp.get("servers").and_then(serde_json::Value::as_object) else {
        return Ok(Default::default());
    };
    if entries.is_empty() {
        return Ok(Default::default());
    }
    let mut servers = match config.remove("mcp_servers") {
        Some(item) => item
            .into_table()
            .map_err(|_| "MCP seed: mcp_servers must be a TOML table")?,
        None => Table::new(),
    };
    let mut projection = super::mcp::TomlProjection::default();
    for (name, server) in entries {
        if servers.contains_key(name) {
            projection.shadowed.insert(name.as_str());
            continue;
        }
        let disabled = super::mcp::disabled(mcp, name, server) == Some(true);
        let disabled = if disabled { b"true".as_slice() } else { b"false".as_slice() };
        let key = Key::new(name);
        let key = key.display_repr();
        let ((status, [data]), code) = if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
            let mut client = "";
            let mut port = String::new();
            let mut scopes = &[][..];
            if let Some(oauth) = &remote.oauth {
                let fields: Vec<_> = [
                    (!oauth.client_secret.is_empty(), "an OAuth client secret"),
                    (!oauth.metadata_url.is_empty(), "an OAuth metadata URL"),
                ].into_iter().filter_map(|(set, field)| set.then_some(field)).collect();
                if !fields.is_empty() {
                    omit(name, &fields);
                }
                client = &oauth.client_id;
                if oauth.callback_port != 0 {
                    port = oauth.callback_port.to_string();
                }
                scopes = oauth.scopes.as_deref().unwrap_or_default();
            }
            let count = scopes.len().to_string();
            let header_names = remote.headers.keys()
                .map(|name| Key::new(name).display_repr().into_owned()).collect::<Vec<_>>();
            let mut input = vec![key.as_bytes(), remote.url.as_bytes(), disabled,
                client.as_bytes(), port.as_bytes(), count.as_bytes()];
            input.extend(scopes.iter().map(|value| value.as_bytes()));
            input.extend(header_names.iter().zip(remote.headers.values())
                .flat_map(|(name, value)| [name.as_bytes(), value.as_bytes()]));
            (library.invoke(OP_STAGE_REMOTE_MCP, &input, 1 << 20)?, remote.code())
        } else {
            let local = super::mcp::local_server(name, server)?;
            let argc = local.args.len().to_string();
            let environment = local
                .env
                .keys()
                .map(|key| Key::new(key).display_repr().into_owned())
                .collect::<Vec<_>>();
            let mut input = vec![
                key.as_bytes(),
                local.command.as_bytes(),
                local.cwd.as_deref().unwrap_or_default().as_bytes(),
                if local.cwd.is_some() {
                    b"true"
                } else {
                    b"false"
                },
                disabled,
                argc.as_bytes(),
            ];
            input.extend(local.args.iter().map(|arg| arg.as_bytes()));
            input.extend(
                environment
                    .iter()
                    .zip(local.env.values())
                    .flat_map(|(key, value)| [key.as_bytes(), value.as_bytes()]),
            );
            (library.invoke(OP_STAGE_MCP, &input, 1 << 20)?, Some(local.into()))
        };
        let data = data
            .strip_prefix(b"config\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .ok_or("invalid Codex MCP staging response")?;
        let parsed = parse_config(data)?;
        let value = parsed
            .get("mcp_servers")
            .and_then(|servers| servers.get(name))
            .ok_or("missing Codex MCP server projection")?;
        servers.insert(name, value.clone());
        if disabled != b"true" {
            projection.code.extend(code.map(|server| (name, server)));
        }
    }
    order_mcp_tables(&mut servers, true);
    config.insert("mcp_servers", Item::Table(servers));
    Ok(projection)
}

fn order_mcp_tables(table: &mut Table, leading_blank: bool) {
    table.set_position(None);
    table.set_implicit(false);
    table
        .decor_mut()
        .set_prefix(if leading_blank { "\n" } else { "" });
    table.sort_values();
    let mut leading_blank = table.iter().any(|(_, item)| item.is_value());
    for (_, item) in table.iter_mut() {
        if let Some(child) = item.as_table_mut() {
            order_mcp_tables(child, leading_blank);
            leading_blank = true;
        }
    }
}

fn verify_history(root: &Path, native: &Path) -> bool {
    DURABLE_DIRECTORIES
        .into_iter()
        .chain([HISTORY])
        .all(|name| same_file(&root.join(name), &native.join(name)))
        && root
            .join(CONFIG)
            .symlink_metadata()
            .is_ok_and(|info| info.is_file())
}
