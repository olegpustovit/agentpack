pub(crate) mod hook;
pub(crate) mod mcp;

#[cfg(unix)]
mod agy;
#[cfg(unix)]
mod claude;
#[cfg(unix)]
mod codex;
#[cfg(unix)]
mod files;
#[cfg(unix)]
mod grok;
#[cfg(unix)]
mod omp;
#[cfg(unix)]
mod presence;
#[cfg(unix)]
mod process;

use std::{ffi::OsString, process::ExitCode};

#[derive(Default)]
struct Invocation {
    target: &'static str,
    project_root: Option<OsString>,
    definition: Option<OsString>,
    workspace: Option<OsString>,
    environment: Option<OsString>,
    mode: Option<OsString>,
    arguments: Vec<OsString>,
    yolo: bool,
    debug: bool,
    proxy: bool,
    strict_external: bool,
}

#[cfg(unix)]
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[cfg(unix)]
impl Invocation {
    fn frozen_roots(&self) -> Result<(PathBuf, PathBuf), String> {
        if self.mode.as_deref().is_some_and(|mode| mode != "default") {
            return Err("frozen staging requires the default mode".into());
        }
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
        Ok((definition, workspace))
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

pub(crate) fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let launch = match parse(args)? {
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("{error}");
            return Some(ExitCode::from(2));
        }
    };
    let target = launch.target;
    #[cfg(unix)]
    let result = match target {
        "agy" => agy::run(launch),
        "claude" => claude::run(launch),
        "codex" => codex::run(launch),
        "grok" => grok::run(launch),
        "omp" => omp::run(launch),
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

fn parse(args: &[OsString]) -> Option<Result<Invocation, String>> {
    let mut launch = Invocation::default();
    let mut args = args.iter().peekable();
    let mut selected = false;
    while let Some(arg) = args.next() {
        let text = arg.to_str().unwrap_or_default();
        match text {
            "--" if selected => {
                if !launch.arguments.is_empty() {
                    launch.arguments.push(arg.clone());
                }
                launch.arguments.extend(args.cloned());
                break;
            }
            "--" => return None,
            "agy" | "claude" | "codex" | "grok" | "omp" if !selected => {
                launch.target = match text {
                    "agy" => "agy",
                    "claude" => "claude",
                    "codex" => "codex",
                    "grok" => "grok",
                    _ => "omp",
                };
                selected = true;
            }
            "-q" | "--quiet" | "--no-progress" => (),
            "--debug" if !selected => launch.debug = true,
            "--yolo" => launch.yolo = true,
            "--proxy" => launch.proxy = true,
            "--strict-external" => launch.strict_external = true,
            _ => {
                let (key, inline) = text
                    .split_once('=')
                    .map_or((text, None), |(key, value)| (key, Some(value)));
                let path = match key {
                    "--project-root" => &mut launch.project_root,
                    "--definition-root" => &mut launch.definition,
                    "--workspace" => &mut launch.workspace,
                    "--mode" => &mut launch.mode,
                    "--env"
                        if inline
                            .or_else(|| args.peek().and_then(|next| next.to_str()))
                            .is_some_and(|value| !value.contains('=')) =>
                    {
                        &mut launch.environment
                    }
                    _ if selected => {
                        launch.arguments.push(arg.clone());
                        continue;
                    }
                    _ => return None,
                };
                *path = inline.map(OsString::from).or_else(|| args.next().cloned());
                if path.is_none() {
                    return selected.then(|| Err(format!("{key} requires a value")));
                }
            }
        }
    }
    selected.then_some(Ok(launch))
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
        let (status, [bytes]) = library.invoke(op, &[kind], 4096)?;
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
