#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::provenance;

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

pub(crate) fn stage_materialization(
    project: &Path,
    workspace: &Path,
    generation: &std::ffi::OsStr,
) -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        match linux::records::stage(project, workspace, generation) {
            Ok(()) => ExitCode::SUCCESS,
            Err(linux::Error::Unsupported(reason)) => {
                eprintln!("ap-host: stage materialization unsupported: {reason}");
                ExitCode::from(2)
            }
            Err(linux::Error::Refused(reason)) => {
                eprintln!("ap-host: stage materialization: {reason}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (project, workspace, generation);
        eprintln!("stage materialization is unsupported on this platform");
        ExitCode::from(2)
    }
}
