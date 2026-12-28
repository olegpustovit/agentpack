pub mod hook;
pub mod mcp;
pub mod registry;
mod worker_credentials;

pub(crate) const LSP_INPUT: &str = ".agentpack-lsp.json";

pub(crate) mod agy;
pub(crate) mod claude;
pub(crate) mod codex;
pub mod credentials;
pub mod environment;
pub(crate) mod cursor;
pub mod files;
pub mod global;
#[cfg(any(unix, windows))]
pub(crate) mod managed;
#[cfg(any(unix, windows))]
pub use managed::{ManagedStaging, prepare_managed};
pub(crate) mod grok;
pub(crate) mod omp;
pub(crate) mod opencode;
mod presence;
mod process;
pub(crate) mod staging;
#[cfg(all(unix, test))]
mod worker_test;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::OnceLock,
};
use ureq::unversioned::{
    resolver::DefaultResolver,
    transport::{ConnectionDetails, Connector, DefaultConnector, Transport},
};

pub struct SelectedEnvironment {
    pub digest: String,
    pub items: Vec<String>,
}

/// A session ID that can safely serve as a directory name under network/sessions.
pub fn valid_session_id(id: &str) -> bool {
    id.starts_with("session-")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub struct PreparedLaunch {
    pub staged: PathBuf,
    pub plugin_dir: PathBuf,
    pub harness_home: Option<PathBuf>,
    pub environment: BTreeMap<OsString, OsString>,
    pub stamp: String,
    pub selected: SelectedEnvironment,
    _generation: crate::pm::frozen::Prepared,
    codex_home: Option<codex::LaunchHome>,
    target: String,
    finish: Option<worker_credentials::Finish>,
}

pub fn prepare_for_worker(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<PreparedLaunch, String> {
    let target = worker_target(target)?;
    let (definition, workspace, mode) = worker_roots(definition, workspace, mode)?;
    // Only an outside definition keeps agents from writing their workspace files.
    let home = crate::libraries::agentpack_home().ok_or("cannot find the Agentpack home")?;
    let strict = !crate::pack::is_own(&home, &definition, &workspace);
    let mut library =
        crate::libraries::load_pinned(&format!("harness_{target}"))?.allocate()?;
    let mut codex_home = None;
    let mut harness_home = None;
    let mut environment = BTreeMap::new();
    let (prepared, plugin_dir) = match target {
        "agy" => {
            let prepared = agy::prepare(&mut library, &definition, &workspace, mode, strict)?;
            let path = prepared.root.join("agy/agentpack-bundle");
            (prepared, path)
        }
        "claude" => {
            let prepared =
                claude::prepare(&mut library, &definition, &workspace, mode, strict)?;
            let path = prepared.root.join("plugins/agentpack-bundle");
            (prepared, path)
        }
        "codex" => {
            let native = user_home()?.join(".codex");
            let agentpack =
                crate::libraries::agentpack_home().ok_or("cannot find the Agentpack home")?;
            let (prepared, home) = codex::setup(
                &definition,
                &workspace,
                mode,
                strict,
                &native,
                &agentpack,
                &mut library,
            )?;
            let path = home.root().to_owned();
            environment.insert("CODEX_HOME".into(), path.as_os_str().to_owned());
            harness_home = Some(path.clone());
            codex_home = Some(home);
            (prepared, path)
        }
        "cursor" => {
            let native = user_home()?;
            let prepared =
                cursor::prepare(&mut library, &definition, &workspace, mode, strict, &native)?;
            let path = prepared.root.join("cursor/agentpack-bundle");
            let fake = prepared.root.join("cursor-home");
            environment = cursor::environment(&fake, &native);
            harness_home = Some(fake);
            (prepared, path)
        }
        "grok" => {
            let (prepared, home) = grok::prepare(
                &mut library,
                &definition,
                &workspace,
                mode,
                strict,
                &user_home()?,
            )?;
            let path = prepared.root.join("grok/agentpack-bundle");
            environment.insert("GROK_HOME".into(), home.as_os_str().to_owned());
            harness_home = Some(home);
            (prepared, path)
        }
        "omp" => {
            let prepared = omp::prepare(&mut library, &definition, &workspace, mode, strict)?;
            let path = prepared.root.join("omp");
            (prepared, path)
        }
        "opencode" => {
            let command =
                process::command("OpenCode", "OPENCODE_PATH", "opencode", &workspace)?;
            let version = opencode::major(command.get_program(), &workspace)?;
            let profile = opencode::Profile::read(version)?;
            let prepared =
                profile.prepare(&mut library, &definition, &workspace, mode, strict)?;
            let path = prepared.root.join("opencode");
            environment = profile.environment(&mut library, &path, false)?;
            harness_home = Some(path.clone());
            (prepared, path)
        }
        _ => unreachable!("worker target was validated"),
    };
    if strict && definition.join("contract.json").symlink_metadata().is_ok() {
        crate::cli::definition::preflight::strict_launch(&definition, &workspace, mode, target, false)
            .map_err(|(_, message)| message)?;
    }
    let selected =
        crate::pm::frozen::selected_environment(&definition, &workspace, mode, target)?;
    let stamp = worker_stamp(&definition, &workspace, mode, target)?;
    if stamp != prepared.stamp {
        return Err("launch inputs changed while preparing the worker".into());
    }
    Ok(PreparedLaunch {
        staged: prepared.root.clone(),
        plugin_dir,
        harness_home,
        environment,
        stamp,
        selected,
        _generation: prepared,
        codex_home,
        target: target.into(),
        finish: None,
    })
}

pub fn current_launch_stamp(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<String, String> {
    let target = worker_target(target)?;
    let (definition, workspace, mode) = worker_roots(definition, workspace, mode)?;
    worker_stamp(&definition, &workspace, mode, target)
}

fn worker_stamp(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<String, String> {
    let inherited = config_inputs(workspace, target)?;
    crate::pm::frozen::launch_stamp(definition, workspace, mode, target, &inherited)
}

pub(crate) fn config_inputs(workspace: &Path, target: &str) -> Result<Vec<PathBuf>, String> {
    match target {
        "agy" => Ok(agy::config_inputs(&user_home()?).to_vec()),
        "codex" => Ok(codex::config_inputs(&user_home()?.join(".codex")).to_vec()),
        "cursor" => Ok(cursor::config_inputs(&user_home()?)),
        "grok" => Ok(grok::config_inputs(&user_home()?)),
        "omp" => omp::config_inputs(workspace),
        _ => Ok(Vec::new()),
    }
}

pub fn selected_environment(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<SelectedEnvironment, String> {
    let target = worker_target(target)?;
    let (definition, workspace, mode) = worker_roots(definition, workspace, mode)?;
    crate::pm::frozen::selected_environment(&definition, &workspace, mode, target)
}

fn worker_target(target: &str) -> Result<&'static str, String> {
    use crate::launch::registry::HarnessKind;
    HarnessKind::from_name(target)
        .map(HarnessKind::target_name)
        .ok_or_else(|| format!("unknown worker target {target}"))
}

pub(crate) fn user_home() -> Result<PathBuf, String> {
    credentials::user_home_dir().ok_or_else(|| "cannot find the user home".into())
}

fn worker_roots<'a>(
    definition: &Path,
    workspace: &Path,
    mode: &'a str,
) -> Result<(PathBuf, PathBuf, &'a str), String> {
    let directory = |path: &Path| {
        let root = fs::canonicalize(path)
            .map_err(|error| format!("resolve {}: {error}", path.display()))?;
        #[cfg(windows)]
        let root = crate::platform::staging::without_verbatim(root);
        if !root.is_dir() {
            return Err(format!("{} must be a directory", path.display()));
        }
        Ok(root)
    };
    let (definition, workspace) = (directory(definition)?, directory(workspace)?);
    let mode = if mode.is_empty() { "default" } else { mode };
    Ok((definition, workspace, mode))
}

pub struct Invocation {
    pub target: &'static str,
    pub definition: PathBuf,
    pub workspace: PathBuf,
    pub mode: String,
    pub arguments: Vec<OsString>,
    pub yolo: bool,
    pub debug: bool,
    pub proxy: bool,
    pub strict_external: bool,
}

pub fn resolve_binary(override_var: &str, program: &str) -> Result<PathBuf, String> {
    let specified = std::env::var(override_var).unwrap_or_default();
    let program = match specified.trim() {
        "" => program,
        value => value,
    };
    if Path::new(program).is_absolute() || program.contains(['/', '\\']) {
        return Path::new(program)
            .is_file()
            .then(|| PathBuf::from(program))
            .ok_or_else(|| format!("could not find {program:?}"));
    }
    let search = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&search).filter(|path| path.is_absolute()) {
        let path = directory.join(program);
                #[cfg(unix)]
        if std::fs::metadata(&path).is_ok_and(|info| {
            use std::os::unix::fs::PermissionsExt;
            info.is_file() && info.permissions().mode() & 0o111 != 0
        }) {
            return Ok(path);
        }
        #[cfg(windows)]
        if let Some(path) = windows_binary(&path) {
            return Ok(path);
        }
    }
    Err(format!(
        "could not find {program:?}: exec: {program:?}: executable file not found in $PATH"
    ))
}

use std::{env, fs};

impl Invocation {
    fn frozen_roots(&self) -> Result<(PathBuf, PathBuf, &str), String> {
        let mode = if self.mode.is_empty() {
            "default"
        } else {
            &self.mode
        };
        Ok((self.definition.clone(), self.workspace.clone(), mode))
    }

    fn strict_refusal(&self, mode: &str) -> Option<ExitCode> {
        if !self.strict_external {
            return None;
        }
        let (code, message) = crate::cli::definition::preflight::strict_launch(
            &self.definition, &self.workspace, mode, self.target, true,
        ).err()?;
        crate::state::obs::command_failure(&[self.target.into()]);
        eprintln!("{message}");
        Some(ExitCode::from(code))
    }
}

pub fn dispatch(launch: Invocation) -> Option<ExitCode> {
    let target = launch.target;
    if !matches!(
        target,
        "agent" | "agy" | "claude" | "codex" | "grok" | "omp" | "opencode"
    ) {
        return None;
    }
    let _ignore = launch.strict_external.then(global::ignore);
    let result = match target {
        "agent" => cursor::run(launch),
        "agy" => agy::run(launch),
        "claude" => claude::run(launch),
        "codex" => codex::run(launch),
        "grok" => grok::run(launch),
        "omp" => omp::run(launch),
        "opencode" => opencode::run(launch),
        _ => unreachable!("unknown launcher"),
    };
    Some(result.unwrap_or_else(|error| {
        crate::state::obs::command_failure(&[target.into()]);
        eprintln!("{error}");
        ExitCode::FAILURE
    }))
}

fn write_companions(
    library: &mut crate::libraries::Handle,
    op: u32,
    root: &Path,
    files: &[(&str, &[u8], u32)],
) -> Result<(), String> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    for (name, kind, permissions) in files {
        let file = root.join(name);
        let (status, [bytes]) = library.invoke(op, &[kind], 16384)?;
        if status != ap_abi::ERR_OK {
            return Err(format!("staging companion {name} failed: status {status}"));
        }
        fs::create_dir_all(file.parent().unwrap())
            .and_then(|()| {
                let mut open = fs::OpenOptions::new();
                open.create_new(true).write(true);
                #[cfg(unix)]
                open.mode(*permissions);
                #[cfg(windows)]
                let _ = permissions;
                open.open(&file)
            })
            .and_then(|mut output| output.write_all(&bytes))
            .map_err(|error| format!("stage {name}: {error}"))?;
    }
    Ok(())
}

fn keep_attribution() -> bool {
    matches!(
        env::var("AGENTPACK_KEEP_ATTRIBUTION").as_deref(),
        Ok("1" | "true" | "yes")
    )
}

pub(crate) fn copy_seed(source: &Path, destination: &Path, entries: &[OsString]) -> Result<(), String> {
    let mut pm = crate::libraries::load_pinned("pm")?.allocate()?;
    copy_seed_using(&mut pm, source, destination, entries)
}

pub(crate) fn copy_seed_using(
    pm: &mut crate::libraries::Handle,
    source: &Path,
    destination: &Path,
    entries: &[OsString],
) -> Result<(), String> {
    let names = entries
        .iter()
        .map(|entry| entry.as_encoded_bytes())
        .collect::<Vec<_>>()
        .join(&0);
    let (status, [_]) = pm.invoke(
        ap_abi::OP_PM_STAGE_SEED,
        &[
            source.as_os_str().as_encoded_bytes(),
            destination.as_os_str().as_encoded_bytes(),
            &names,
        ],
        1024,
    )?;
    if status != ap_abi::ERR_OK {
        return Err(format!("copy staging seed: PM status {status}"));
    }
    Ok(())
}

pub(crate) fn copy_staged_packages(
    pm: &mut crate::libraries::Handle,
    source: &Path,
    destination: &Path,
    entries: &[OsString],
) -> Result<(), String> {
    copy_seed_using(pm, source, destination, entries)?;
    // PM's seed operation treats Windows execute streams as package metadata.
    #[cfg(windows)]
    for entry in entries {
        let source = source.join(entry);
        crate::platform::staging::retain_package_execute(&source, &destination.join(entry))
            .map_err(|error| format!("preserve staged package mode {}: {error}", source.display()))?;
    }
    Ok(())
}

fn http_agent(timeout: Option<std::time::Duration>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(timeout)
        .build();
    native_http_agent(config)
}

pub fn native_http_agent(config: ureq::config::Config) -> ureq::Agent {
    ureq::Agent::with_parts(
        config,
        NativeRootsConnector::default(),
        DefaultResolver::default(),
    )
}

#[derive(Debug, Default)]
struct NativeRootsConnector {
    inner: DefaultConnector,
    tls: OnceLock<ureq::tls::TlsConfig>,
}

impl Connector<()> for NativeRootsConnector {
    type Out = Box<dyn Transport>;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if !details.needs_tls() {
            return self.inner.connect(details, chained);
        }
        // ureq calls the connector again for redirects and HTTPS proxy connections.
        let tls = self.tls.get_or_init(native_tls_config);
        let config = ureq::Agent::config_builder()
            .tls_config(tls.clone())
            .proxy(details.config.proxy().cloned())
            .ip_family(details.config.ip_family())
            .no_delay(details.config.no_delay())
            .user_agent(details.config.user_agent().clone())
            .input_buffer_size(details.config.input_buffer_size())
            .output_buffer_size(details.config.output_buffer_size())
            .build();
        self.inner.connect(
            &ConnectionDetails {
                config: &config,
                addrs: details.addrs.clone(),
                current_time: details.current_time.clone(),
                run_connector: details.run_connector.clone(),
                register_shutdown: details.register_shutdown.clone(),
                ..*details
            },
            chained,
        )
    }
}

pub(crate) fn native_tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::from(
            rustls_native_certs::load_native_certs()
                .certs
                .into_iter()
                .map(|cert| ureq::tls::Certificate::from_der(cert.as_ref()).to_owned()),
        ))
        .build()
}

#[cfg(windows)]
fn windows_binary(path: &Path) -> Option<PathBuf> {
    if path.extension().is_some() && path.is_file() {
        return Some(path.to_owned());
    }
    let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    extensions.split(';')
        .filter(|ext| ext.starts_with('.') && !ext.contains(['/', '\\', ':']))
        .map(|ext| {
            let mut candidate = path.as_os_str().to_owned();
            candidate.push(ext);
            PathBuf::from(candidate)
        })
        .find(|candidate| candidate.is_file())
}
