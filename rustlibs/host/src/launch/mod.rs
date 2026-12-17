pub(crate) mod hook;
pub(crate) mod mcp;

#[cfg(unix)]
mod claude;
#[cfg(unix)]
mod presence;
#[cfg(unix)]
mod process;

use std::{ffi::OsString, process::ExitCode};

#[derive(Default)]
struct Invocation {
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

pub(crate) fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let launch = match parse(args)? {
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("{error}");
            return Some(ExitCode::from(2));
        }
    };
    #[cfg(unix)]
    let result = claude::run(launch);
    #[cfg(windows)]
    let result = {
        let _ = launch;
        Err::<ExitCode, String>("frozen launcher staging is unavailable on Windows".into())
    };
    Some(result.unwrap_or_else(|error| {
        crate::state::obs::command_failure(&["claude".into()]);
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
            "claude" if !selected => selected = true,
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
