#[cfg(any(unix, windows))]
mod unix;
#[cfg(any(unix, windows))]
pub(crate) use unix::launch::Prepared;
#[cfg(any(unix, windows))]
pub(crate) fn prepare_managed(project: &Path, workspace: &Path, mode: &str) -> Result<Prepared, String> {
    unix::launch::prepare_managed(project, workspace, mode).map_err(launch_error)
}
#[cfg(any(unix, windows))]
pub(crate) use unix::worker::{launch_stamp, selected_environment};
#[cfg(any(unix, windows))]
pub use unix::lease_published;
#[cfg(any(unix, windows))]
pub(crate) use unix::sync_with_pm;
#[cfg(unix)]
pub use unix::plugin::named;
#[cfg(any(unix, windows))]
pub(crate) use unix::plugin::stage_mode_skills;
#[cfg(target_os = "linux")]
pub use unix::lock_publication_reader;
#[cfg(target_os = "linux")]
pub(crate) use unix::lock_preflight_publication;
#[cfg(any(unix, windows))]
pub use unix::provenance;
#[cfg(any(unix, windows))]
pub(crate) use unix::preflight::planned_artifacts;
#[cfg(any(unix, windows))]
pub(crate) use unix::sync::{restore_locked_cache, verify_selected_skills};
#[cfg(any(unix, windows))]
pub use unix::transaction::{DefinitionBytes, PreparedPublication, PublicationFile, prepare_publication, recover_publication};

use std::{collections::BTreeSet, path::{Path, PathBuf}, process::ExitCode};

pub(crate) enum Output<'a> {
    Overlay(&'a Path),
    ClaudeBundle(&'a Path),
    #[cfg(any(unix, windows))]
    ClaudeLaunch(&'a Path, &'a [u8]),
    #[cfg(any(unix, windows))]
    LaunchOverlay(&'a Path, &'static str),
    #[cfg(any(unix, windows))]
    CodexLaunch(&'a Path, &'a Path),
    #[cfg(any(unix, windows))]
    ModeOverlay(&'a Path, &'a Path, &'a Path),
    CheckGeneration,
}

pub(crate) fn run(project: &Path, output: Output<'_>) -> ExitCode {
    #[cfg(any(unix, windows))]
    {
        match unix::sync(project, output) {
            Ok(receipt) => {
                println!("{receipt}");
                ExitCode::SUCCESS
            }
            Err(unix::Error::Unsupported(reason)) => {
                eprintln!("ap-host: frozen sync unsupported: {reason}");
                ExitCode::from(2)
            }
            Err(unix::Error::Refused(reason)) => {
                eprintln!("ap-host: frozen sync: {reason}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (project, output);
        eprintln!("ap-host: frozen sync unsupported on this platform");
        ExitCode::from(2)
    }
}

#[derive(Default)]
pub struct SyncOptions {
    pub strict_external: bool,
    pub frozen: bool,
    pub refresh: bool,
    pub repair: bool,
    pub reuse: bool,
    pub count_cache_entries: bool,
    pub allow_unverified: bool,
    pub ejected_files: BTreeSet<PathBuf>,
}

pub fn synchronize(
    pm: &mut crate::libraries::Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    options: SyncOptions,
) -> Result<(usize, usize, usize), String> {
    #[cfg(any(unix, windows))]
    {
        unix::sync::synchronize(pm, definition, workspace, mode, options).map_err(launch_error)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pm, definition, workspace, mode, options);
        Err("synchronize staging is unavailable on this platform".into())
    }
}

pub(crate) fn stage_record(
    project: &Path,
    workspace: &Path,
    generation: &std::ffi::OsStr,
    executable: Option<&Path>,
    publish: bool,
) -> ExitCode {
    let label = if publish {
        "publish Claude generation"
    } else if executable.is_some() {
        "stage launch state"
    } else {
        "stage materialization"
    };
    #[cfg(any(unix, windows))]
    {
        match unix::records::stage(project, workspace, generation, executable, publish) {
            Ok(()) => ExitCode::SUCCESS,
            Err(unix::Error::Unsupported(reason)) => {
                eprintln!("ap-host: {label} unsupported: {reason}");
                ExitCode::from(2)
            }
            Err(unix::Error::Refused(reason)) => {
                eprintln!("ap-host: {label}: {reason}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (project, workspace, generation);
        eprintln!("{label} is unsupported on this platform");
        ExitCode::from(2)
    }
}

#[cfg(any(unix, windows))]
pub(crate) fn prepare_claude(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    companions: &[u8],
    render_mcp: impl FnMut(&Path, &serde_json::Value) -> Result<(), String>,
) -> Result<unix::launch::Prepared, String> {
    unix::launch::prepare(project, workspace, mode, strict_external, companions, render_mcp)
        .map_err(launch_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn prepare_omp(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[std::path::PathBuf],
    render: impl FnMut(&Path, Option<&serde_json::Value>) -> Result<(), String>,
) -> Result<unix::launch::Prepared, String> {
    unix::launch::prepare_omp(project, workspace, mode, strict_external, inherited, render).map_err(launch_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn prepare_agy<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[std::path::PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnMut(&Path, &Path, Option<&serde_json::Value>) -> Result<T, String>,
    finish: impl FnMut(T) -> Result<(), String>,
) -> Result<unix::launch::Prepared, String> {
    unix::launch::prepare_agy(project, workspace, mode, strict_external, inherited, verify, render, finish)
        .map_err(launch_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn prepare_codex<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[std::path::PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnMut(
        &Path,
        &Path,
        &mut crate::libraries::Handle,
    ) -> Result<(std::path::PathBuf, T), String>,
    finish: impl FnMut(T) -> Result<(), String>,
) -> Result<unix::launch::Prepared, String> {
    unix::launch::prepare_codex(project, workspace, mode, strict_external, inherited, verify, render, finish)
        .map_err(launch_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn prepare_grok<T>(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[std::path::PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnMut(&Path, &Path, Option<&serde_json::Value>) -> Result<T, String>,
    finish: impl FnMut(T) -> Result<(), String>,
) -> Result<Prepared, String> {
    unix::launch::prepare_grok(project, workspace, mode, strict_external, inherited, verify, render, finish)
        .map_err(launch_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn prepare_cursor(
    project: &Path,
    workspace: &Path,
    mode: &str,
    inherited: &[std::path::PathBuf],
    verify: impl FnOnce(&Path, &Path) -> Result<bool, String>,
    render: impl FnMut(&Path, &mut crate::libraries::Handle, Option<&serde_json::Value>) -> Result<(), String>,
) -> Result<unix::launch::Prepared, String> {
    unix::launch::prepare_cursor(project, workspace, mode, inherited, verify, render).map_err(launch_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn prepare_opencode(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    inherited: &[std::path::PathBuf],
    verify: impl FnOnce(&Path) -> bool,
    render: impl FnMut(&Path, Option<&serde_json::Value>) -> Result<(), String>,
) -> Result<Prepared, String> {
    unix::launch::prepare_opencode(project, workspace, mode, strict_external, inherited, verify, render)
        .map_err(launch_error)
}

#[cfg(any(unix, windows))]
pub(crate) fn launch_error(error: unix::Error) -> String {
    match error {
        unix::Error::Unsupported(reason) => format!("frozen staging unsupported: {reason}"),
        unix::Error::Refused(reason) => reason,
    }
}

#[cfg(any(unix, windows))]
pub(crate) fn claude_settings(bundle: &Path) -> Result<String, String> {
    unix::claude_settings(bundle)
}
