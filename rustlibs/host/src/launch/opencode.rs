use std::{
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

const OP_LAUNCH: u32 = 5;
const OP_STAGE_COMPANION: u32 = 10;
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
    let profile = Profile::read(&workspace, version)?;
    let mut library = libraries::load_pinned("harness_opencode")?.allocate()?;
    let prepared = crate::pm::frozen::prepare_opencode(
        &definition,
        mode,
        launch.strict_external,
        &profile.inherited,
        |root| {
            let requires_plugin = version == 1 && root.join("skills").is_dir();
            root.join(profile.config_file)
                .symlink_metadata()
                .is_ok_and(|info| info.is_file())
                && root.join(PLUGIN).is_file() == requires_plugin
        },
        |root| profile.setup(&mut library, root),
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=opencode mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    let root = prepared.root.join("opencode");
    configure(
        &mut command,
        &mut library,
        &root,
        profile.config_file,
        version,
        launch.yolo,
    )?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(launch.arguments)
        .spawn()
        .map_err(|error| format!("start OpenCode: {error}"))?;
    let status = super::presence::wait(child, &workspace, "opencode")?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(super) struct Profile {
    native: PathBuf,
    config_file: &'static str,
    version: u32,
    inherited: Vec<PathBuf>,
}

impl Profile {
    pub(super) fn read(workspace: &Path, version: u32) -> Result<Self, String> {
        let home = env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .ok_or("cannot find the user home")?;
        let global = env::var_os("XDG_CONFIG_HOME")
            .filter(|root| !root.is_empty())
            .map_or_else(|| home.join(".config"), PathBuf::from)
            .join("opencode");
        let custom = env::var_os("OPENCODE_CONFIG_DIR")
            .filter(|root| !root.is_empty())
            .map(|root| workspace.join(root));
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
        let mut inherited = vec![native.join(CLASSIC_CONFIG), native.join("opencode.jsonc")];
        if version != 2 {
            inherited.extend([
                home.join(".opencode/opencode.json"),
                home.join(".opencode/opencode.jsonc"),
            ]);
            if let Some(custom) = &custom {
                inherited.extend([custom.join(CLASSIC_CONFIG), custom.join("opencode.jsonc")]);
            }
        }
        if let Some(path) = env::var_os("OPENCODE_CONFIG").filter(|path| !path.is_empty()) {
            inherited.push(workspace.join(path));
        }
        if version == 0 {
            inherited.extend(
                ["agents", "commands", "modes", "plugins", "skills"].map(|path| native.join(path)),
            );
        }
        Ok(Self { native: native.to_owned(), config_file, version, inherited })
    }

    pub(super) fn setup(&self, library: &mut Handle, root: &Path) -> Result<(), String> {
        setup(library, root, &self.native, self.config_file, self.version)
    }
}

pub(super) fn major(executable: &std::ffi::OsStr, workspace: &Path) -> Result<u32, String> {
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
    let flags = rustix::fs::fcntl_getfl(&stdout).map_err(|error| error.to_string())?;
    rustix::fs::fcntl_setfl(&stdout, flags | rustix::fs::OFlags::NONBLOCK)
        .map_err(|error| error.to_string())?;
    let mut output = String::new();
    if stdout.take(1024).read_to_string(&mut output).is_err() {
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
        super::write_companions(
            library,
            OP_STAGE_COMPANION,
            root,
            &[(PLUGIN, b"plugin", 0o644)],
        )?;
        let executable = env::current_exe()
            .map_err(|error| format!("resolve Agentpack host executable: {error}"))?;
        let hooks = json!({"agentpack":executable,"hooks":[],"skillsPath":skills});
        fs::write(
            root.join("agentpack-hooks/config.json"),
            pretty(&hooks, true)?,
        )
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
    command: &mut Command,
    library: &mut Handle,
    root: &Path,
    config_file: &str,
    version: u32,
    yolo: bool,
) -> Result<(), String> {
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
    if policy & 1 != 0 {
        command.env("OPENCODE_CONFIG_DIR", root);
    }
    let config = read_config(&root.join(config_file))?;
    if env::var_os("OPENCODE_EXPERIMENTAL_LSP_TOOL").is_none()
        && config
            .get("lsp")
            .and_then(Value::as_object)
            .is_some_and(|servers| !servers.is_empty())
    {
        command.env("OPENCODE_EXPERIMENTAL_LSP_TOOL", "true");
    }
    if policy & 4 == 0 {
        return Ok(());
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
    command.env(
        "OPENCODE_CONFIG_CONTENT",
        crate::pm::go_json_escapes(&bytes),
    );
    Ok(())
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
    let bytes = read_regular(file)?
        .ok_or_else(|| format!("OpenCode config missing: {}", file.display()))?;
    serde_json::from_slice(&bytes).map_err(|_| format!("parse OpenCode config: {}", file.display()))
}

fn pretty(config: &Value, newline: bool) -> Result<String, String> {
    let text = serde_json::to_string_pretty(config).map_err(|_| "encode OpenCode config")?;
    let mut text = crate::pm::go_json_escapes(&text);
    if newline {
        text.push('\n');
    }
    Ok(text)
}
