#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::provenance;

use std::{path::Path, process::ExitCode};

pub(crate) fn run(project: &Path, destination: Option<&Path>) -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        match linux::sync(project, destination) {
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
        let _ = (project, destination);
        eprintln!("ap-host: frozen sync unsupported on this platform");
        ExitCode::from(2)
    }
}
