#[cfg(target_os = "macos")]
mod apple;
#[cfg(target_os = "macos")]
mod desktop;
#[cfg(all(target_os = "macos", feature = "counting"))]
mod perf;

#[cfg(target_os = "macos")]
fn run() -> Result<(), String> {
    let mut smoke = false;
    let mut fixtures = false;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("--smoke") => smoke = true,
            Some("--fixtures") => fixtures = true,
            Some(flag) if flag.starts_with("--performance-") => {
                #[cfg(feature = "counting")]
                return perf::run(match flag {
                    "--performance-check" => perf::Scenario::Check,
                    "--performance-idle-600" => perf::Scenario::Idle600,
                    "--performance-session-list" => perf::Scenario::SessionList,
                    _ => return Err(format!("Unknown performance option: {flag}")),
                });
                #[cfg(not(feature = "counting"))]
                return Err(
                    "Performance checks require a counting build: run make app-perf".into(),
                );
            }
            _ => {}
        }
    }
    let store = if fixtures {
        app_core::fixtures::store()
    } else {
        app_core::store::Store::default()
    };
    desktop::run(smoke, store)
}

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    let result = run();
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
