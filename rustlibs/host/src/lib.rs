use std::process::ExitCode;

#[cfg(any(unix, windows))]
const VERSION: &str = match option_env!("AGENTPACK_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

pub mod cli;
pub mod launch;
pub mod libraries;
pub mod pack;
pub mod pm;
pub mod paths;
mod state;
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
pub mod platform;

#[cfg(any(unix, windows))]
fn legacy(args: &[std::ffi::OsString]) -> ExitCode {
    use std::{
        io::{self, Write},
        path::Path,
    };

    let result = match args {
        [command, args @ ..] if command == "lib" => libraries::upgrade::run(args),
        [command, args @ ..] if command == "mcp-exec" => return launch::mcp::run(args),
        [command, args @ ..] if command == "hook-exec" => return launch::hook::run(args),
        [command] if command == "verify-installed" => libraries::verify_installed(None),
        [command, root] if command == "verify-installed" => {
            libraries::verify_installed(Some(Path::new(root)))
        }
        [command, home] if command == "verify-upgrade" => {
            libraries::verify_upgrade(Path::new(home))
        }
        [command, operation, directory] if command == "pm" && operation == "digest" => pm::run(Path::new(directory), None),
        [command, operation, directory, expected] if command == "pm" && operation == "verify" => pm::run(Path::new(directory), Some(expected)),
        [command, operation, flag, project] if command == "pm" && operation == "frozen-sync" && flag == "--check-generation" => return pm::frozen::run(Path::new(project), pm::frozen::Output::CheckGeneration),
        [command, operation, flag, project, destination] if command == "pm" && operation == "frozen-sync" && flag == "--claude-bundle" => return pm::frozen::run(Path::new(project), pm::frozen::Output::ClaudeBundle(Path::new(destination))),
        [command, operation, project, destination] if command == "pm" && operation == "frozen-sync" => return pm::frozen::run(Path::new(project), pm::frozen::Output::Overlay(Path::new(destination))),
        [command, operation, action, generation] if command == "pm" && operation == "stage-inventory" => return pm::inventory::run(action, Path::new(generation)),
        [command, operation, project, workspace, generation] if command == "pm" && operation == "stage-materialization" => return pm::frozen::stage_record(Path::new(project), Path::new(workspace), generation, None, false),
        [command, operation, project, workspace, generation, executable] if command == "pm" && operation == "stage-launch-state" => return pm::frozen::stage_record(Path::new(project), Path::new(workspace), generation, Some(Path::new(executable)), false),
        [command, operation, project, workspace, generation, executable] if command == "pm" && operation == "publish-claude" => return pm::frozen::stage_record(Path::new(project), Path::new(workspace), generation, Some(Path::new(executable)), true),
        [directory] => return libraries::probe(Path::new(directory)),
        _ => Err("unknown Agentpack command".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            state::obs::command_failure(args);
            let _ = writeln!(io::stderr().lock(), "agentpack: {error}");
            if args.first().is_some_and(|command| command == "lib") {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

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
