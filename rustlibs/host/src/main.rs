use std::process::ExitCode;

#[cfg(any(unix, windows))]
const VERSION: &str = match option_env!("AGENTPACK_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[cfg(any(unix, windows))]
const USAGE: &str = "usage: ap [--help|--version] | gateway <start|stop|serve|status|storage|compact|restart|sharing|join|claim|push|user|passwd|whoami|reset-owner|install|uninstall> | state <init|inspect> | lib upgrade <library> <version> | pm <digest|verify|frozen-sync|stage-inventory|stage-materialization|stage-launch-state|publish-claude> | verify-installed [root]
diagnostics: ap <dylib-directory> | verify-upgrade <home> | serve-browser [loopback-address] | state-selfcheck | state-cutover-status | claude-acp <claude-executable> <staged-plugins> [--code-mode] [--replace-subagents]";

#[cfg(any(unix, windows))]
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(target_os = "macos")]
    if matches!(args.as_slice(), [command, action, ..]
        if (command == "service" && action == "run") || (command == "gateway" && action == "serve"))
    {
        gateway::service::inherit_harness_path();
    }
    // ureq and reqwest use the same Rustls provider in every entry point.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    cli::run(&args)
}

#[cfg(any(unix, windows))]
fn legacy(args: &[std::ffi::OsString]) -> ExitCode {
    use std::{
        io::{self, Write},
        path::Path,
    };

    let result = match args {
        [command, rest @ ..] if command == "session-worker" || command == "session-signal" => {
            return gateway::worker::run(command, rest)
        }
        [command] if command == "--version" || command == "-v" || command == "-V" => {
            let _ = writeln!(io::stdout().lock(), "agentpack {VERSION}");
            Ok(())
        }
        [command] if command == "--help" || command == "-h" => {
            let _ = writeln!(io::stdout().lock(), "{USAGE}");
            Ok(())
        }
        [] => gateway::entrypoint::open(),
        [command] if command == "ap" => gateway::entrypoint::open(),
        [command, action, rest @ ..] if command == "gateway" && action == "main" => gateway::replication::main::command(rest),
        [command, action, rest @ ..] if command == "gateway" && action == "vault-init" => gateway::credentials::vault_fence::cli_vault_init(rest),
        [command, action, rest @ ..] if command == "gateway" && action == "vault-finish-login" => gateway::credentials::vault_fence::cli_vault_finish_login(rest),
        [command, action, rest @ ..] if command == "gateway" && (action == "vault-finish-rotation" || action == "vault-seal-mcp") => gateway::credentials::vault_fence::cli_vault_credential_action(&action.to_string_lossy(), rest),
        [command, rest @ ..] if command == "git" => gateway::credentials::git_cli::run(rest),
        [command, rest @ ..] if command == "mcp" => gateway::credentials::mcp_cli::run_mcp(rest),
        [command, rest @ ..] if command == "mcp-bridge" => return gateway::credentials::mcp_cli::run_mcp_bridge(rest),
        [command, action, rest @ ..] if command == "gateway" && (action == "sharing" || action == "join") => {
            match gateway::mesh::cli::command(action, rest) {
                Ok(operation) => operation.run(),
                Err(error) => {
                    state::obs::command_failure(args);
                    let _ = writeln!(io::stderr().lock(), "ap-host: {error}");
                    return ExitCode::from(2);
                }
            }
        }
        [command, action] if command == "gateway" && action == "start" => {
            gateway::entrypoint::start()
        }
        [command, action] if command == "gateway" && action == "storage" => gateway::storage::report(),
        [command, action] if command == "gateway" && action == "compact" => gateway::storage::compact(false),
        [command, action, flag] if command == "gateway" && action == "compact" && flag == "--confirm" => gateway::storage::compact(true),
        [command, action] if command == "gateway" && action == "serve" => gateway::serve_gateway(None),
        [command, action, flag, address] if command == "gateway" && action == "serve" && flag == "--listen" => address.to_str().ok_or_else(|| "invalid listen address".to_owned()).and_then(|address| gateway::serve_gateway(Some(address))),
        [command, action, flag] if command == "gateway" && action == "serve" => flag.to_str().and_then(|flag| flag.strip_prefix("--listen=")).ok_or_else(|| "expected gateway serve [--listen ADDRESS]".to_owned()).and_then(|address| gateway::serve_gateway(Some(address))),
        [command, action] if command == "gateway" && action == "stop" => gateway::stop_gateway(),
        [command, action] if command == "gateway" && action == "status" => match gateway::lifecycle::status() {
            Ok(true) => Ok(()),
            Ok(false) => return ExitCode::FAILURE,
            Err(error) => Err(error),
        },
        [command, action] if command == "gateway" && action == "restart" => gateway::entrypoint::schedule_restart(),
        [command, action] if command == "gateway" && action == "stop-agents" => gateway::lifecycle::stop_agents(),
        [command, action] if command == "gateway" && action == "restart-after-update" => gateway::entrypoint::restart(),
        [command, action] if command == "gateway" && action == "install" => gateway::service::install(),
        [command, action] if command == "gateway" && action == "uninstall" => gateway::service::uninstall(),
        [command, action] if command == "gateway" && action == "desktop-enable" => gateway::lifecycle::desktop_enable(),
        [command, action] if command == "gateway" && action == "desktop-url" => match gateway::lifecycle::desktop_url() {
            Ok(code) => return code,
            Err(error) => Err(error),
        },
        [command, action] if command == "service" && action == "run" => gateway::serve_service(),
        [command, group, flags @ ..] if command == "gateway" && group == "user" && (flags.is_empty() || flags.len() == 1 && (flags[0] == "--help" || flags[0] == "-h")) => {
            let _ = write!(io::stdout().lock(), "{}", state::accounts::USER_HELP);
            Ok(())
        }
        [command, group, action, id, team, bundle] if command == "gateway" && group == "push" && action == "apns-key" => {
            match (id.to_str(), team.to_str(), bundle.to_str()) {
                (Some(id), Some(team), Some(bundle)) => gateway::push::apns::install(id, team, bundle),
                _ => Err("invalid APNs key arguments".into()),
            }
        }
        [command, action, email] if command == "gateway" && action == "claim" => email.to_str()
            .ok_or_else(|| "invalid email encoding".to_owned()).and_then(gateway::browser_auth::claim::command),
        [command, action, email] if command == "gateway" && action == "whoami" => account_email(email, state::accounts::Command::Bind),
        [command, action] if command == "gateway" && action == "reset-owner" => state::accounts::run(state::accounts::Command::ResetOwner),
        [command, action, ..] if command == "gateway" && (action == "whoami" || action == "reset-owner") => {
            let _ = writeln!(io::stderr().lock(), "unexpected arguments for gateway {}", action.to_string_lossy());
            return ExitCode::from(2);
        }
        [command, action, extra @ ..] if command == "gateway" && matches!(action.to_str(), Some("status" | "restart" | "desktop-enable" | "stop-agents")) => {
            let extra = extra.iter().map(|arg| arg.to_string_lossy()).collect::<Vec<_>>();
            let _ = writeln!(io::stderr().lock(), "unexpected arguments: {}", extra.join(" "));
            return ExitCode::from(2);
        }
        [command, group, action] if command == "gateway" && group == "user" && action == "list" => state::accounts::run(state::accounts::Command::List),
        [command, group, action, email] if command == "gateway" && group == "user" && action == "add" => account_email(email, state::accounts::Command::Add),
        [command, group, action, email] if command == "gateway" && group == "user" && action == "disable" => account_email(email, state::accounts::Command::Disable),
        [command, group, ..] if command == "gateway" && group == "user" => {
            let _ = writeln!(io::stderr().lock(), "unknown gateway user command");
            return ExitCode::from(2);
        }
        [command, action, email] if command == "gateway" && action == "passwd" => account_email(email, state::accounts::Command::Password),
        [command, args @ ..] if command == "logs" => state::obs::cli::run(args),
        [command, args @ ..] if command == "lib" => libraries::upgrade::run(args),
        [command, args @ ..] if command == "mcp-exec" => return launch::mcp::run(args),
        [command, args @ ..] if command == "hook-exec" => return launch::hook::run(args),
        [command, args @ ..] if command == "claude-acp" => claude_acp::run(args),
        [command] if command == "verify-installed" => libraries::verify_installed(None),
        [command, root] if command == "verify-installed" => {
            libraries::verify_installed(Some(Path::new(root)))
        }
        [command, home] if command == "verify-upgrade" => {
            libraries::verify_upgrade(Path::new(home))
        }
        [command] if command == "serve-browser" || command == "serve-agent-defaults" => gateway::serve(None),
        [command, address] if command == "serve-browser" || command == "serve-agent-defaults" => address.to_str().ok_or_else(|| "invalid listen address".to_owned()).and_then(|address| gateway::serve(Some(address))),
        [command, operation, directory] if command == "pm" && operation == "digest" => pm::run(Path::new(directory), None),
        [command, operation, directory, expected] if command == "pm" && operation == "verify" => pm::run(Path::new(directory), Some(expected)),
        [command, operation, flag, project] if command == "pm" && operation == "frozen-sync" && flag == "--check-generation" => return pm::frozen::run(Path::new(project), pm::frozen::Output::CheckGeneration),
        [command, operation, flag, project, destination] if command == "pm" && operation == "frozen-sync" && flag == "--claude-bundle" => return pm::frozen::run(Path::new(project), pm::frozen::Output::ClaudeBundle(Path::new(destination))),
        [command, operation, project, destination] if command == "pm" && operation == "frozen-sync" => return pm::frozen::run(Path::new(project), pm::frozen::Output::Overlay(Path::new(destination))),
        [command, operation, action, generation] if command == "pm" && operation == "stage-inventory" => return pm::inventory::run(action, Path::new(generation)),
        [command, operation, project, workspace, generation] if command == "pm" && operation == "stage-materialization" => return pm::frozen::stage_record(Path::new(project), Path::new(workspace), generation, None, false),
        [command, operation, project, workspace, generation, executable] if command == "pm" && operation == "stage-launch-state" => return pm::frozen::stage_record(Path::new(project), Path::new(workspace), generation, Some(Path::new(executable)), false),
        [command, operation, project, workspace, generation, executable] if command == "pm" && operation == "publish-claude" => return pm::frozen::stage_record(Path::new(project), Path::new(workspace), generation, Some(Path::new(executable)), true),
        [command] if command == "state-selfcheck" => state::selfcheck::run(),
        [command] if command == "state-cutover-status" => state::cutover_status(),
        [command, rest @ ..] if command == "state-cutover-status" => {
            if rest.len() == 1 && rest[0] == "--" {
                state::cutover_status()
            } else {
                Err("state-cutover-status accepts no arguments".into())
            }
        }
        [command, operation] if command == "state" && operation == "init" => state::bootstrap::init(),
        [command, operation] if command == "state" && operation == "inspect" => state::inspect(None),
        [command, operation, home] if command == "state" && operation == "inspect" => state::inspect(Some(Path::new(home))),
        [directory] => return libraries::probe(Path::new(directory)),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Read-only failures must leave a missing home absent, including the spool.
            let existing_home_only = matches!(args,
                [command, action, ..] if command == "state" && action == "inspect"
                    || command == "gateway" && (action == "install" || action == "uninstall"));
            if !existing_home_only || libraries::agentpack_home().is_some_and(|home| home.is_dir())
            {
                state::obs::command_failure(args);
            }
            let _ = writeln!(io::stderr().lock(), "ap-host: {error}");
            if args
                .first()
                .is_some_and(|command| command == "state-cutover-status" || command == "lib")
            {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(any(unix, windows))]
fn account_email<'a>(
    email: &'a std::ffi::OsStr,
    command: impl FnOnce(&'a str) -> state::accounts::Command<'a>,
) -> Result<(), String> {
    state::accounts::run(command(email.to_str().ok_or("invalid email encoding")?))
}

#[cfg(not(any(unix, windows)))]
fn main() -> ExitCode {
    eprintln!("ap-host: unsupported platform");
    ExitCode::FAILURE
}

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg(any(unix, windows))]
mod platform;

#[cfg(any(unix, windows))]
mod libraries;

#[cfg(any(unix, windows))]
mod claude_acp;

/// The installed `ap`. After an update, Linux calls the file a process still runs "ap (deleted)":
/// the new one is at the same path.
#[cfg(any(unix, windows))]
fn program() -> std::io::Result<std::path::PathBuf> {
    std::env::current_exe().map(installed_path)
}

#[cfg(any(unix, windows))]
fn installed_path(path: std::path::PathBuf) -> std::path::PathBuf {
    match path.to_str().and_then(|path| path.strip_suffix(" (deleted)")) {
        Some(installed) if !path.exists() => installed.into(),
        _ => path,
    }
}

#[cfg(test)]
#[test]
fn a_replaced_program_is_found_at_its_installed_path() {
    let dir = tempfile::tempdir().unwrap();
    let (ap, replaced) = (dir.path().join("ap"), dir.path().join("ap (deleted)"));
    assert_eq!(installed_path(ap.clone()), ap);
    assert_eq!(installed_path(replaced.clone()), ap);
    std::fs::write(&replaced, "").unwrap();
    assert_eq!(installed_path(replaced.clone()), replaced);
}

#[cfg(any(unix, windows))]
fn install_roots() -> std::io::Result<Vec<std::path::PathBuf>> {
    let executable = crate::program()?.canonicalize()?;
    Ok(executable
        .ancestors()
        .skip(1)
        .take(2)
        .map(ToOwned::to_owned)
        .collect())
}

#[cfg(any(unix, windows))]
mod pm;

#[cfg(any(unix, windows))]
mod state;

#[cfg(any(unix, windows))]
mod gateway;

#[cfg(any(unix, windows))]
mod launch;

#[cfg(any(unix, windows))]
mod cli;
