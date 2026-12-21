#[cfg(target_os = "macos")]
mod desktop;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    let result = desktop::run(std::env::args_os().any(|arg| arg == "--smoke"));
    #[cfg(not(target_os = "macos"))]
    let result: Result<(), &str> = Err("the native host is currently available on macOS");

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Agentpack: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
