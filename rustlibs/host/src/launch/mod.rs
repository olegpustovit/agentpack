pub(crate) mod hook;
pub(crate) mod mcp;
mod worker_credentials;

#[cfg(unix)]
mod agy;
#[cfg(unix)]
mod claude;
#[cfg(unix)]
mod codex;
#[cfg(unix)]
pub(crate) mod cursor;
#[cfg(unix)]
pub(crate) mod files;
#[cfg(unix)]
mod grok;
#[cfg(unix)]
mod omp;
#[cfg(unix)]
mod opencode;
#[cfg(unix)]
mod presence;
#[cfg(unix)]
mod process;
#[cfg(unix)]
pub(crate) mod staging;
#[cfg(all(unix, test))]
mod worker_test;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
};

pub(crate) struct SelectedEnvironment {
    pub(crate) digest: String,
    pub(crate) items: Vec<String>,
}

pub(crate) struct PreparedLaunch {
    pub(crate) staged: PathBuf,
    pub(crate) plugin_dir: PathBuf,
    pub(crate) harness_home: Option<PathBuf>,
    pub(crate) environment: BTreeMap<OsString, OsString>,
    pub(crate) stamp: String,
    pub(crate) selected: SelectedEnvironment,
    #[cfg(unix)]
    _generation: crate::pm::frozen::Prepared,
    #[cfg(unix)]
    codex_home: Option<codex::LaunchHome>,
    #[cfg(unix)]
    target: String,
    #[cfg(unix)]
    finish: Option<worker_credentials::Finish>,
}

pub(crate) fn prepare_for_worker(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<PreparedLaunch, String> {
    let target = worker_target(target)?;
    #[cfg(unix)]
    {
        let (definition, workspace, mode) = worker_roots(definition, workspace, mode)?;
        let strict = definition != workspace;
        if strict && definition.join("contract.json").symlink_metadata().is_ok() {
            return Err("frozen staging cannot check environment contracts".into());
        }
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
                let profile = opencode::Profile::read(&workspace, version)?;
                let prepared =
                    profile.prepare(&mut library, &definition, &workspace, mode, strict)?;
                let path = prepared.root.join("opencode");
                environment = profile.environment(&mut library, &path, false)?;
                harness_home = Some(path.clone());
                (prepared, path)
            }
            _ => unreachable!("worker target was validated"),
        };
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
    #[cfg(not(unix))]
    {
        let _ = (definition, workspace, mode, target);
        Err("worker staging is unavailable on this platform".into())
    }
}

pub(crate) fn current_launch_stamp(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<String, String> {
    let target = worker_target(target)?;
    #[cfg(unix)]
    {
        let (definition, workspace, mode) = worker_roots(definition, workspace, mode)?;
        worker_stamp(&definition, &workspace, mode, target)
    }
    #[cfg(not(unix))]
    {
        let _ = (definition, workspace, mode, target);
        Err("worker launch fingerprints are unavailable on this platform".into())
    }
}

#[cfg(unix)]
fn worker_stamp(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<String, String> {
    let inherited = match target {
        "codex" => codex::config_inputs(&user_home()?.join(".codex")).to_vec(),
        "cursor" => cursor::config_inputs(&user_home()?),
        "grok" => grok::config_inputs(&user_home()?),
        "omp" => omp::config_inputs(workspace)?,
        "opencode" => opencode::config_inputs(workspace)?,
        _ => Vec::new(),
    };
    crate::pm::frozen::launch_stamp(definition, workspace, mode, target, &inherited)
}

pub(crate) fn selected_environment(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<SelectedEnvironment, String> {
    let target = worker_target(target)?;
    #[cfg(unix)]
    {
        let (definition, workspace, mode) = worker_roots(definition, workspace, mode)?;
        crate::pm::frozen::selected_environment(&definition, &workspace, mode, target)
    }
    #[cfg(not(unix))]
    {
        let _ = (definition, workspace, mode, target);
        Err("selected worker environments are unavailable on this platform".into())
    }
}

fn worker_target(target: &str) -> Result<&str, String> {
    match target {
        "agent" | "cursor-agent" => Ok("cursor"),
        "agy" | "claude" | "codex" | "cursor" | "grok" | "omp" | "opencode" => Ok(target),
        _ => Err(format!("unknown worker target {target}")),
    }
}

#[cfg(unix)]
fn user_home() -> Result<PathBuf, String> {
    env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "cannot find the user home".into())
}

#[cfg(unix)]
fn worker_roots<'a>(
    definition: &Path,
    workspace: &Path,
    mode: &'a str,
) -> Result<(PathBuf, PathBuf, &'a str), String> {
    let (definition, workspace) = roots(
        None,
        Some(definition.as_os_str()),
        Some(workspace.as_os_str()),
    )?;
    let mode = if mode.is_empty() { "default" } else { mode };
    Ok((definition, workspace, mode))
}

pub(crate) struct Invocation {
    pub(crate) target: &'static str,
    pub(crate) project_root: Option<OsString>,
    pub(crate) definition: Option<OsString>,
    pub(crate) workspace: Option<OsString>,
    pub(crate) environment: Option<OsString>,
    pub(crate) mode: Option<OsString>,
    pub(crate) arguments: Vec<OsString>,
    pub(crate) yolo: bool,
    pub(crate) debug: bool,
    pub(crate) proxy: bool,
    pub(crate) strict_external: bool,
}

#[cfg(unix)]
use std::{env, fs};

#[cfg(unix)]
impl Invocation {
    fn frozen_roots(&self) -> Result<(PathBuf, PathBuf, &str), String> {
        let mode = match self.mode.as_deref() {
            Some(mode) if !mode.is_empty() => mode.to_str().ok_or("mode must be UTF-8")?,
            _ => "default",
        };
        if self
            .environment
            .as_ref()
            .is_some_and(|value| !value.is_empty())
        {
            return Err("named environments are unavailable in the Rust launcher".into());
        }
        let (definition, workspace) = roots(
            self.project_root.as_deref(),
            self.definition.as_deref(),
            self.workspace.as_deref(),
        )?;
        if definition != workspace {
            return Err(
                "frozen staging requires the definition and workspace to share a directory".into(),
            );
        }
        if self.strict_external && definition.join("contract.json").symlink_metadata().is_ok() {
            return Err("frozen staging cannot check environment contracts".into());
        }
        Ok((definition, workspace, mode))
    }
}

#[cfg(unix)]
fn roots(
    project: Option<&std::ffi::OsStr>,
    definition: Option<&std::ffi::OsStr>,
    workspace: Option<&std::ffi::OsStr>,
) -> Result<(PathBuf, PathBuf), String> {
    let workspace_hint = workspace.or(project);
    let workspace = match workspace_hint {
        Some(value) => fs::canonicalize(Path::new(value)),
        None => env::current_dir(),
    }
    .map_err(|error| format!("resolve workspace: {error}"))?;
    let definition = if let Some(value) = definition.or(project) {
        fs::canonicalize(Path::new(value))
            .map_err(|error| format!("resolve project definition: {error}"))?
    } else {
        let mut found = None;
        for path in workspace.ancestors() {
            if path.join("pack.lock").symlink_metadata().is_ok()
                || path.join("agentpack.toml").symlink_metadata().is_ok()
            {
                found = Some(path);
                break;
            }
            if path.join(".git").symlink_metadata().is_ok() {
                break;
            }
        }
        found.unwrap_or(workspace.as_path()).to_owned()
    };
    if !workspace.is_dir() || !definition.is_dir() {
        return Err("project and workspace must be directories".into());
    }
    Ok((definition, workspace))
}

pub(crate) fn dispatch(launch: Invocation) -> Option<ExitCode> {
    let target = launch.target;
    if !matches!(
        target,
        "agent" | "agy" | "claude" | "codex" | "grok" | "omp" | "opencode"
    ) {
        return None;
    }
    #[cfg(unix)]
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
    #[cfg(windows)]
    let result = {
        let _ = launch;
        Err::<ExitCode, String>("frozen launcher staging is unavailable on Windows".into())
    };
    Some(result.unwrap_or_else(|error| {
        crate::state::obs::command_failure(&[target.into()]);
        eprintln!("{error}");
        ExitCode::FAILURE
    }))
}

#[cfg(unix)]
fn write_companions(
    library: &mut crate::libraries::Handle,
    op: u32,
    root: &Path,
    files: &[(&str, &[u8], u32)],
) -> Result<(), String> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    for (name, kind, permissions) in files {
        let file = root.join(name);
        let (status, [bytes]) = library.invoke(op, &[kind], 16384)?;
        if status != ap_abi::ERR_OK {
            return Err(format!("staging companion {name} failed: status {status}"));
        }
        fs::create_dir_all(file.parent().unwrap())
            .and_then(|()| {
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(*permissions)
                    .open(&file)
            })
            .and_then(|mut output| output.write_all(&bytes))
            .map_err(|error| format!("stage {name}: {error}"))?;
    }
    Ok(())
}

#[cfg(unix)]
fn keep_attribution() -> bool {
    matches!(
        env::var("AGENTPACK_KEEP_ATTRIBUTION").as_deref(),
        Ok("1" | "true" | "yes")
    )
}

#[cfg(unix)]
fn copy_seed(source: &Path, destination: &Path, entries: &[OsString]) -> Result<(), String> {
    let mut pm = crate::libraries::load_pinned("pm")?.allocate()?;
    copy_seed_using(&mut pm, source, destination, entries)
}

#[cfg(unix)]
fn copy_seed_using(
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

fn http_agent(timeout: Option<std::time::Duration>) -> ureq::Agent {
    #[allow(deprecated)]
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
        .root_certs(ureq::tls::RootCerts::from(
            rustls_native_certs::load_native_certs()
                .certs
                .into_iter()
                .map(|cert| ureq::tls::Certificate::from_der(cert.as_ref()).to_owned()),
        ))
        .build();
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .tls_config(tls)
        .timeout_global(timeout)
        .build()
        .into()
}
