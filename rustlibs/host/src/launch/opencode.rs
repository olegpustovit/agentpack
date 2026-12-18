use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};

use serde_json::{json, Map, Value};

use super::files::read_regular;
use crate::libraries::{self, Handle};

pub(crate) mod inputs;

const OP_LAUNCH: u32 = 5;
const OP_STAGE_COMPANION: u32 = 10;
const OP_STAGE_MCP: u32 = 11;
const OP_STAGE_REMOTE_MCP: u32 = 12;
const OP_STAGE_LSP: u32 = 14;
const INSTRUCTIONS: &str = "agentpack-no-attribution.md";
const PLUGIN: &str = "agentpack-hooks/index.js";
const CLASSIC_CONFIG: &str = "opencode.json";
const PACK_CONFIG: &str = "agentpack-config.json";

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("--proxy requires claude".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let mut command = super::process::command("OpenCode", "OPENCODE_PATH", "opencode", &workspace)?;
    let version = major(command.get_program(), &workspace)?;
    let profile = Profile::read(version)?;
    let mut library = libraries::load_pinned("harness_opencode")?.allocate()?;
    let prepared = profile.prepare(
        &mut library,
        &definition,
        &workspace,
        mode,
        launch.strict_external,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=opencode mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    if let Some(code) = launch.strict_refusal(mode) {
        return Ok(code);
    }
    let root = prepared.root.join("opencode");
    command.envs(profile.environment(&mut library, &root, launch.yolo)?);
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(launch.arguments)
        .spawn()
        .map_err(|error| format!("start OpenCode: {error}"))?;
    let status = super::presence::wait(child, &workspace, "opencode")?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(crate) struct Profile {
    native: PathBuf,
    pub(crate) config_file: &'static str,
    version: u32,
}

impl Profile {
    pub(crate) fn detect(workspace: &Path) -> Result<Self, String> {
        let version = match super::resolve_binary("OPENCODE_PATH", "opencode") {
            Ok(binary) => major(binary.as_os_str(), workspace)?,
            Err(_) => 0,
        };
        Self::read(version)
    }

    pub(crate) fn for_preflight(workspace: &Path) -> Result<Self, String> {
        let version = super::resolve_binary("OPENCODE_PATH", "opencode").ok()
            .and_then(|binary| major(binary.as_os_str(), workspace).ok())
            .unwrap_or_default();
        Self::read(version)
    }

    pub(crate) fn seed_path(&self) -> PathBuf {
        self.native.join(CLASSIC_CONFIG)
    }

    pub(crate) fn mcp_seed_order(&self) -> &'static str {
        if self.version == 0 {
            "user config (existing names win)"
        } else {
            "native user config (existing names win)"
        }
    }

    pub(super) fn read(version: u32) -> Result<Self, String> {
        let (_, global, custom) = config_paths()?;
        let config_file = if version == 2
            || version == 1
                && custom.as_ref().is_some_and(|root| {
                    root != &global
                        && !root
                            .canonicalize()
                            .ok()
                            .zip(global.canonicalize().ok())
                            .is_some_and(|(a, b)| a == b)
                }) {
            PACK_CONFIG
        } else {
            CLASSIC_CONFIG
        };
        let native = if version == 2 {
            custom.as_ref().unwrap_or(&global)
        } else {
            &global
        };
        Ok(Self {
            native: native.to_owned(),
            config_file,
            version,
        })
    }

    pub(crate) fn project_mcp<'a>(
        &self,
        library: &mut Handle,
        workspace: &Path,
        mcp: &'a Value,
        omit: impl FnMut(&'a str, &[&'static str]),
    ) -> Result<super::mcp::JsonProjection<'a>, String> {
        let (config, overridden) = if self.version == 0 {
            (read_optional_config(&self.seed_path())?.unwrap_or_default(), Default::default())
        } else {
            (Map::new(), inputs::native_servers(workspace, self.version)?.mcp)
        };
        let entries = mcp["servers"].as_object().ok_or("missing OpenCode MCP servers")?;
        render_mcp(library, config, &overridden, mcp, entries, omit)
    }

    pub(super) fn prepare(
        &self,
        library: &mut Handle,
        definition: &Path,
        workspace: &Path,
        mode: &str,
        strict_external: bool,
    ) -> Result<crate::pm::frozen::Prepared, String> {
        crate::pm::frozen::prepare_opencode(
            definition,
            workspace,
            mode,
            strict_external,
            &[],
            |root| {
                let requires_plugin = self.version == 1 && root.join("skills").is_dir()
                    || root.join("agentpack-hooks/config.json").is_file();
                root.join(self.config_file)
                    .symlink_metadata()
                    .is_ok_and(|info| info.is_file())
                    && root.join(PLUGIN).is_file() == requires_plugin
            },
            |root, mcp| self.setup(library, root, workspace, mcp),
        )
    }

    pub(super) fn environment(
        &self,
        library: &mut Handle,
        root: &Path,
        yolo: bool,
    ) -> Result<BTreeMap<OsString, OsString>, String> {
        configure(library, root, self.config_file, self.version, yolo)
    }

    pub(super) fn setup(
        &self,
        library: &mut Handle,
        root: &Path,
        workspace: &Path,
        mcp: Option<&Value>,
    ) -> Result<(), String> {
        setup(library, root, &self.native, self.config_file, self.version)?;
        let native = if self.version != 0 && (mcp.is_some() || root.join(super::LSP_INPUT).is_file()) {
            inputs::native_servers(workspace, self.version)?
        } else {
            inputs::NativeServers::default()
        };
        if let Some(mcp) = mcp {
            let config = root.join(self.config_file);
            let seed = if self.version == 0 {
                self.native.join(CLASSIC_CONFIG)
            } else {
                config.clone()
            };
            write_mcp(library, root, &config, &seed, &native.mcp, mcp)?;
        }
        if read_optional_config(&root.join("agentpack-hooks/config.json"))?
            .and_then(|config| config.get("hooks").and_then(Value::as_array).map(|hooks| !hooks.is_empty()))
            .unwrap_or(false)
        {
            let config = root.join(self.config_file);
            let mut value = read_config(&config)?;
            self.add_hook_plugin(&mut value);
            super::files::write_private(&config, pretty(&Value::Object(value), true)?.as_bytes())?;
        }
        self.write_lsp(library, root, &native)
    }

    fn add_hook_plugin(&self, config: &mut Map<String, Value>) {
        let plugin = if self.version == 2 {
            "./agentpack-hooks".into()
        } else {
            format!("./{PLUGIN}")
        };
        add(config, "plugin", plugin.into());
    }

    fn write_lsp(&self, library: &mut Handle, root: &Path, native: &inputs::NativeServers) -> Result<(), String> {
        let input = root.join(super::LSP_INPUT);
        let Some(servers) = read_optional_config(&input)? else { return Ok(()) };
        let file = root.join(self.config_file);
        let projection = merge_lsp(library, read_config(&file)?, native, servers, false)?;
        for warning in projection.warnings {
            eprintln!("warning: {warning}");
        }
        if let Some(config) = projection.config {
            super::files::write_private(&file, config.as_bytes())?;
        }
        fs::remove_file(input).map_err(|error| format!("remove staged OpenCode LSP input: {error}"))
    }

    pub(crate) fn project_lsp(
        &self,
        library: &mut Handle,
        workspace: &Path,
        servers: Map<String, Value>,
        seed: Option<&[u8]>,
    ) -> Result<LspProjection, String> {
        let mut config = if let Some(seed) = seed {
            serde_json::from_slice(seed).map_err(|_| "invalid projected OpenCode MCP configuration")?
        } else if self.version == 0 {
            read_optional_config(&self.seed_path())?.unwrap_or_default()
        } else {
            Map::new()
        };
        config.entry("$schema").or_insert_with(|| "https://opencode.ai/config.json".into());
        if !super::keep_attribution() {
            add(&mut config, "instructions", INSTRUCTIONS.into());
        }
        let native = if self.version == 0 {
            inputs::NativeServers::default()
        } else {
            inputs::native_servers(workspace, self.version)?
        };
        merge_lsp(library, config, &native, servers, self.version == 0)
    }
}

#[derive(Default)]
pub(crate) struct LspProjection {
    pub(crate) config: Option<String>,
    pub(crate) warnings: Vec<String>,
    pub(crate) omitted: Vec<String>,
}

fn merge_lsp(
    library: &mut Handle,
    mut config: Map<String, Value>,
    native: &inputs::NativeServers,
    mut servers: Map<String, Value>,
    render_empty: bool,
) -> Result<LspProjection, String> {
    let mut projection = LspProjection::default();
    if native.lsp_disabled || config.get("lsp") == Some(&Value::Bool(false)) {
        projection.warnings.push(format!("OpenCode config disables LSP; skipped {} language servers", servers.len()));
        projection.omitted.extend(servers.into_iter().map(|(name, _)| name));
        projection.config = render_empty.then(String::new);
        return Ok(projection);
    }
    let mut existing = config.get("lsp").and_then(Value::as_object).cloned().unwrap_or_default();
    servers.retain(|name, _| {
        let omitted = native.lsp.contains(name) || existing.contains_key(name);
        if omitted {
            projection.omitted.push(name.clone());
        }
        !omitted
    });
    if servers.is_empty() && !render_empty {
        return Ok(projection);
    }
    for (name, server) in servers {
        let mut command = vec![server["command"].clone()];
        if let Some(args) = server.get("args").filter(|args| !args.is_null()) {
            let args = args.as_array().filter(|args| args.iter().all(Value::is_string))
                .ok_or_else(|| format!("language server {name}: args must be strings"))?;
            command.extend(args.iter().cloned());
        }
        let extensions = server["extensionToLanguage"].as_object().unwrap().keys().collect::<Vec<_>>();
        let mut environment = Vec::new();
        if let Some(env) = server.get("env").filter(|env| !env.is_null()) {
            let env = env.as_object().filter(|env| env.values().all(Value::is_string))
                .ok_or_else(|| format!("language server {name}: env must map strings to strings"))?;
            if !env.is_empty() {
                environment = serde_json::to_vec(env).map_err(|_| "encode language server env")?;
            }
        }
        let initialization = server.get("initializationOptions").map(serde_json::to_vec)
            .transpose().map_err(|_| "encode language server initialization")?.unwrap_or_default();
        let omitted = server.as_object().unwrap().keys().filter(|key| {
            !matches!(key.as_str(), "command" | "args" | "extensionToLanguage" | "env" | "initializationOptions")
        }).map(String::as_str).collect::<Vec<_>>();
        if !omitted.is_empty() {
            projection.warnings.push(format!("OpenCode: language server {name:?}: leaving out [{}], which OpenCode has no setting for", omitted.join(" ")));
        }
        let command = serde_json::to_vec(&command).map_err(|_| "encode language server command")?;
        let extensions = serde_json::to_vec(&extensions).map_err(|_| "encode language server extensions")?;
        let (status, [data]) = library.invoke(OP_STAGE_LSP, &[&command, &extensions, &environment, &initialization], 1 << 20)?;
        let data = data.strip_prefix(b"lsp\0").filter(|_| status == ap_abi::ERR_OK)
            .ok_or("pinned OpenCode library cannot stage language servers")?;
        let projected = serde_json::from_slice(data).map_err(|_| "invalid projected OpenCode language server JSON")?;
        existing.insert(name, projected);
    }
    config.insert("lsp".into(), existing.into());
    projection.config = Some(pretty(&Value::Object(config), true)?);
    Ok(projection)
}

fn write_mcp(
    library: &mut Handle,
    root: &Path,
    path: &Path,
    seed: &Path,
    overridden: &std::collections::HashSet<String>,
    mcp: &Value,
) -> Result<(), String> {
    let Some(entries) = mcp.get("servers").and_then(Value::as_object) else {
        return Ok(());
    };
    if entries.is_empty() {
        return Ok(());
    }
    let config = read_optional_config(seed)?.unwrap_or_default();
    let projection = render_mcp(library, config, overridden, mcp, entries, |name, fields| {
        eprintln!("warning: {}", super::mcp::omission_warning("OpenCode", name, fields));
    })?;
    super::files::write_private(path, &projection.config)?;
    let stage = root.parent().ok_or("missing OpenCode staging generation")?;
    super::mcp::write_code_servers(&stage.join("plugins/agentpack-bundle"), "opencode", projection.code, mcp)
}


fn render_mcp<'a>(
    library: &mut Handle,
    mut config: Map<String, Value>,
    overridden: &std::collections::HashSet<String>,
    mcp: &'a Value,
    entries: &'a Map<String, Value>,
    mut omit: impl FnMut(&'a str, &[&'static str]),
) -> Result<super::mcp::JsonProjection<'a>, String> {
    config.entry("$schema").or_insert_with(|| "https://opencode.ai/config.json".into());
    let servers = config
        .entry("mcp")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("MCP seed: mcp must be a JSON object")?;
    let mut code = BTreeMap::new();
    let mut shadowed = std::collections::BTreeSet::new();
    for (name, server) in entries {
        if overridden.contains(name) || servers.contains_key(name) {
            shadowed.insert(name.as_str());
            continue;
        }
        let enabled = super::mcp::disabled(mcp, name, server) != Some(true);
        let (op, endpoint, options, variables, code_server) =
            if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
                let mut client = Map::new();
                if let Some(oauth) = &remote.oauth {
                    client = oauth.json_client();
                    let fields: Vec<_> = [
                        (oauth.callback_port != 0, "an OAuth callback port"),
                        (!oauth.metadata_url.is_empty(), "an OAuth metadata URL"),
                    ].into_iter().filter_map(|(set, field)| set.then_some(field)).collect();
                    if !fields.is_empty() {
                        omit(name, &fields);
                    }
                }
                (
                    OP_STAGE_REMOTE_MCP,
                    serde_json::to_vec(&remote.url),
                    (!client.is_empty()).then(|| serde_json::to_vec(&client)),
                    (!remote.headers.is_empty()).then(|| serde_json::to_vec(&remote.headers)),
                    remote.code(),
                )
            } else {
                let local = super::mcp::local_server(name, server)?;
                let command = std::iter::once(&local.command).chain(&local.args).collect::<Vec<_>>();
                (
                    OP_STAGE_MCP,
                    serde_json::to_vec(&command),
                    local.cwd.as_ref().map(serde_json::to_vec),
                    (!local.env.is_empty()).then(|| serde_json::to_vec(&local.env)),
                    Some(local.into()),
                )
            };
        let endpoint = endpoint.map_err(|_| "encode OpenCode MCP endpoint")?;
        let options = options.transpose().map_err(|_| "encode OpenCode MCP options")?.unwrap_or_default();
        let variables = variables.transpose().map_err(|_| "encode OpenCode MCP variables")?.unwrap_or_default();
        let (status, [data]) = library.invoke(
            op, &[&endpoint, &options, boolean(enabled), &variables], 1 << 20,
        )?;
        let data = data
            .strip_prefix(b"mcp\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .ok_or("invalid OpenCode MCP staging response")?;
        let value = serde_json::from_slice(data).map_err(|_| "invalid OpenCode MCP server JSON")?;
        servers.insert(name.clone(), value);
        if enabled {
            code.extend(code_server.map(|server| (name, server)));
        }
    }
    let config = pretty(&Value::Object(config), false)?.into_bytes();
    Ok(super::mcp::JsonProjection { config, code, shadowed })
}

fn config_paths() -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let home = super::user_home()?;
    let global = env::var_os("XDG_CONFIG_HOME")
        .filter(|root| !root.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
        .join("opencode");
    let global = std::path::absolute(global).map_err(|error| error.to_string())?;
    let custom = env::var_os("OPENCODE_CONFIG_DIR")
        .filter(|root| !root.is_empty())
        .map(std::path::absolute)
        .transpose().map_err(|error| error.to_string())?;
    Ok((home, global, custom))
}

pub(crate) fn project_hook_settings(root: &Path, workspace: &Path) -> Result<(PathBuf, String), String> {
    let profile = Profile::detect(workspace)?;
    let path = root.join(profile.config_file);
    let mut config = read_optional_config(&path)?.unwrap_or_default();
    config.entry("$schema").or_insert_with(|| "https://opencode.ai/config.json".into());
    if config.get("plugin").is_some_and(|plugins| !plugins.is_array() && !plugins.is_null()) {
        return Err("opencode.json plugin must be an array".into());
    }
    profile.add_hook_plugin(&mut config);
    Ok((path, pretty(&Value::Object(config), true)?))
}

pub(crate) fn major(executable: &std::ffi::OsStr, workspace: &Path) -> Result<u32, String> {
    let Ok(mut child) = Command::new(executable)
        .arg("--version")
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
    else {
        return Ok(0);
    };
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("probe OpenCode version: {error}"))?
        {
            if !status.success() {
                return Ok(0);
            }
            break;
        }
        if Instant::now() >= end {
            child
                .kill()
                .and_then(|()| child.wait())
                .map_err(|error| format!("stop OpenCode version probe: {error}"))?;
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let stdout = child.stdout.take().unwrap();
    #[cfg(unix)]
    let limit = {
        let flags = rustix::fs::fcntl_getfl(&stdout).map_err(|error| error.to_string())?;
        rustix::fs::fcntl_setfl(&stdout, flags | rustix::fs::OFlags::NONBLOCK)
            .map_err(|error| error.to_string())?;
        1024
    };
    #[cfg(windows)]
    let limit = {
        use std::{os::windows::io::AsRawHandle, ptr::null_mut};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let mut available = 0;
        if unsafe { PeekNamedPipe(stdout.as_raw_handle(), null_mut(), 0, null_mut(), &mut available, null_mut()) } == 0 {
            return Ok(0);
        }
        u64::from(available.min(1024))
    };
    let mut output = String::new();
    if stdout.take(limit).read_to_string(&mut output).is_err() {
        return Ok(0);
    }
    let version = output.trim();
    let version = version.strip_prefix("opencode v").unwrap_or(version);
    if version.starts_with("1.") {
        Ok(1)
    } else if version.starts_with("2.") {
        Ok(2)
    } else if version.split('.').take(3).count() == 3
        && version
            .split('.')
            .next()
            .is_some_and(|value| value.parse::<u32>().is_ok())
    {
        Err("unsupported OpenCode major version; use a tested OpenCode 1 or 2 release".into())
    } else {
        Ok(0)
    }
}

fn setup(
    library: &mut Handle,
    root: &Path,
    native: &Path,
    config_file: &str,
    version: u32,
) -> Result<(), String> {
    if let Ok(native) = native.canonicalize() {
        let staged = root.canonicalize().map_err(|error| error.to_string())?;
        if native.starts_with(&staged) || staged.starts_with(&native) {
            return Err(format!(
                "OpenCode config directory overlaps agentpack staging: {}",
                native.display()
            ));
        }
        if version == 0 {
            super::copy_seed(
                &native,
                root,
                &[
                    CLASSIC_CONFIG,
                    "agents",
                    "commands",
                    "modes",
                    "skills",
                    "plugins",
                ]
                .map(OsString::from),
            )?;
        }
    }
    let config = root.join(config_file);
    if !config.exists() {
        super::write_companions(
            library,
            OP_STAGE_COMPANION,
            root,
            &[(config_file, b"config", 0o644)],
        )?;
    }
    let mut value = read_config(&config)?;
    let strip_attribution = !super::keep_attribution();
    if strip_attribution {
        super::write_companions(
            library,
            OP_STAGE_COMPANION,
            root,
            &[(INSTRUCTIONS, b"instructions", 0o644)],
        )?;
        add(&mut value, "instructions", INSTRUCTIONS.into());
    }
    let skills = root.join("skills");
    if version == 2 && skills.is_dir() {
        value.insert("skills".into(), json!({"paths":[skills]}));
    } else if version == 1 && skills.is_dir() {
        let hook_config = root.join("agentpack-hooks/config.json");
        let mut hooks = if hook_config.is_file() {
            Value::Object(read_config(&hook_config)?)
        } else {
            super::write_companions(library, OP_STAGE_COMPANION, root, &[(PLUGIN, b"plugin", 0o644)])?;
            let executable = env::current_exe()
                .map_err(|error| format!("resolve Agentpack host executable: {error}"))?;
            json!({"agentpack":executable,"hooks":[]})
        };
        hooks["skillsPath"] = json!(skills);
        fs::write(&hook_config, pretty(&hooks, true)?)
        .map_err(|error| format!("stage OpenCode hook configuration: {error}"))?;
        add(&mut value, "plugin", format!("./{PLUGIN}").into());
    }
    fs::write(
        &config,
        pretty(&Value::Object(value), strip_attribution && version == 0)?,
    )
    .map_err(|error| format!("stage OpenCode configuration: {error}"))?;
    Ok(())
}

fn configure(
    library: &mut Handle,
    root: &Path,
    config_file: &str,
    version: u32,
    yolo: bool,
) -> Result<BTreeMap<OsString, OsString>, String> {
    let (status, [policy]) = library.invoke(
        OP_LAUNCH,
        &[
            version.to_string().as_bytes(),
            boolean(config_file != CLASSIC_CONFIG),
            boolean(yolo),
            b"false",
        ],
        10,
    )?;
    let policy = std::str::from_utf8(&policy)
        .ok()
        .and_then(|digits| u8::from_str_radix(digits, 16).ok())
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid OpenCode launch policy")?;
    let mut environment = BTreeMap::new();
    if policy & 1 != 0 {
        environment.insert("OPENCODE_CONFIG_DIR".into(), root.as_os_str().to_owned());
    }
    let config = read_config(&root.join(config_file))?;
    if env::var_os("OPENCODE_EXPERIMENTAL_LSP_TOOL").is_none()
        && config
            .get("lsp")
            .and_then(Value::as_object)
            .is_some_and(|servers| !servers.is_empty())
    {
        environment.insert("OPENCODE_EXPERIMENTAL_LSP_TOOL".into(), "true".into());
    }
    if policy & 4 == 0 {
        return Ok(environment);
    }
    let mut value = if policy & 2 != 0 { config } else { Map::new() };
    for key in ["plugin", "instructions"] {
        if let Some(fields) = value.get_mut(key).and_then(Value::as_array_mut) {
            for field in fields {
                if let Some(path) = field
                    .as_str()
                    .filter(|path| !Path::new(path).is_absolute() && !path.contains(':'))
                {
                    let target = root.join(path.trim_start_matches("./"));
                    *field = if key == "plugin" {
                        url::Url::from_file_path(target)
                            .map_err(|_| "invalid OpenCode plugin path")?
                            .to_string()
                            .into()
                    } else {
                        json!(target)
                    };
                }
            }
        }
    }
    if let Some(inline) =
        env::var_os("OPENCODE_CONFIG_CONTENT").filter(|content| !content.is_empty())
    {
        let mut user = serde_json::from_slice::<Map<String, Value>>(inline.as_encoded_bytes())
            .map_err(|_| "invalid OPENCODE_CONFIG_CONTENT")?;
        if policy & 8 != 0 {
            if let Some(paths) = value
                .get("skills")
                .and_then(|skills| skills.get("paths"))
                .and_then(Value::as_array)
            {
                let incoming = match user.get_mut("skills") {
                    Some(Value::Array(incoming)) => Some(incoming),
                    Some(Value::Object(skills)) => {
                        skills.get_mut("paths").and_then(Value::as_array_mut)
                    }
                    _ => None,
                };
                if let Some(incoming) = incoming {
                    incoming.splice(0..0, paths.iter().cloned());
                }
            }
        }
        merge(&mut value, user);
    }
    if yolo {
        value.insert("permission".into(), "allow".into());
        if value.contains_key("permissions") {
            value.insert(
                "permissions".into(),
                json!([{"action":"*","resource":"*","effect":"allow"}]),
            );
        }
    }
    let bytes =
        serde_json::to_string(&value).map_err(|_| "encode OpenCode inline configuration")?;
    environment.insert(
        "OPENCODE_CONFIG_CONTENT".into(),
        crate::pm::go_json_escapes(&bytes).into(),
    );
    Ok(environment)
}

fn boolean(value: bool) -> &'static [u8] {
    if value {
        b"true"
    } else {
        b"false"
    }
}

fn add(config: &mut Map<String, Value>, key: &str, value: Value) {
    let mut list = config
        .remove(key)
        .and_then(|value| match value {
            Value::Array(values) => Some(values),
            _ => None,
        })
        .unwrap_or_default();
    if !list.contains(&value) {
        list.push(value);
    }
    config.insert(key.into(), list.into());
}

fn merge(destination: &mut Map<String, Value>, source: Map<String, Value>) {
    for (key, value) in source {
        match (destination.get_mut(&key), value) {
            (Some(Value::Object(previous)), Value::Object(replacement)) => {
                merge(previous, replacement)
            }
            (Some(Value::Array(previous)), Value::Array(replacement))
                if matches!(key.as_str(), "instructions" | "plugin") =>
            {
                previous.extend(replacement)
            }
            (_, value) => {
                destination.insert(key, value);
            }
        }
    }
}

fn read_config(file: &Path) -> Result<Map<String, Value>, String> {
    read_optional_config(file)?
        .ok_or_else(|| format!("OpenCode config missing: {}", file.display()))
}

fn read_optional_config(file: &Path) -> Result<Option<Map<String, Value>>, String> {
    read_regular(file)?
        .map(|bytes| {
            let invalid = || format!("parse OpenCode config: {}", file.display());
            let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
            let value = jsonc_parser::cst::CstRootNode::parse(text, &Default::default())
                .map_err(|_| invalid())?
                .to_serde_value();
            match value {
                Some(Value::Object(config)) => Ok(config),
                _ => Err(invalid()),
            }
        })
        .transpose()
}

fn pretty(config: &Value, newline: bool) -> Result<String, String> {
    let text = serde_json::to_string_pretty(config).map_err(|_| "encode OpenCode config")?;
    let mut text = crate::pm::go_json_escapes(&text);
    if newline {
        text.push('\n');
    }
    Ok(text)
}
