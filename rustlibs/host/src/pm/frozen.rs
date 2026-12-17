#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::provenance;
#[cfg(target_os = "linux")]
pub(crate) use linux::lock_publication_reader;

use std::{path::Path, process::ExitCode};

pub(crate) enum Output<'a> {
    Overlay(&'a Path),
    ClaudeBundle(&'a Path),
    CheckGeneration,
}

pub(crate) fn run(project: &Path, output: Output<'_>) -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        match linux::sync(project, output) {
            Ok(receipt) => {
                println!("{receipt}");
                ExitCode::SUCCESS
            }
            Err(linux::Error::Unsupported(reason)) => {
                eprintln!("ap-host: frozen sync unsupported: {reason}");
                ExitCode::from(2)
            }
            Err(linux::Error::Refused(reason)) => {
                eprintln!("ap-host: frozen sync: {reason}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (project, output);
        eprintln!("ap-host: frozen sync unsupported on this platform");
        ExitCode::from(2)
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
    #[cfg(target_os = "linux")]
    {
        match linux::records::stage(project, workspace, generation, executable, publish) {
            Ok(()) => ExitCode::SUCCESS,
            Err(linux::Error::Unsupported(reason)) => {
                eprintln!("ap-host: {label} unsupported: {reason}");
                ExitCode::from(2)
            }
            Err(linux::Error::Refused(reason)) => {
                eprintln!("ap-host: {label}: {reason}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (project, workspace, generation);
        eprintln!("{label} is unsupported on this platform");
        ExitCode::from(2)
    }
}
