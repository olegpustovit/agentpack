#[cfg(target_os = "macos")]
mod desktop;
#[cfg(target_vendor = "apple")]
#[path = "apple/keychain.rs"]
pub mod keychain;
#[cfg(target_os = "macos")]
mod apple;
#[cfg(all(target_os = "macos", feature = "counting"))]
mod perf;
#[cfg(target_os = "macos")]
mod startup;

#[cfg(target_os = "macos")]
fn run() -> Result<(), String> {
    let mut smoke = false;
    let mut fixtures = false;
    #[cfg(feature = "counting")]
    let mut performance = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("--smoke") => smoke = true,
            Some("--fixtures") => fixtures = true,
            Some(flag) if flag.starts_with("--performance-") => {
                #[cfg(feature = "counting")]
                {
                    performance = Some(match flag {
                        "--performance-check" => perf::Scenario::Check,
                        "--performance-idle-600" => perf::Scenario::Idle600,
                        "--performance-session-list" => perf::Scenario::SessionList,
                        "--performance-memory" => perf::Scenario::Memory,
                        "--performance-terminal" => perf::Scenario::Terminal,
                        "--performance-cold-start" => perf::Scenario::ColdStart,
                        _ => return Err(format!("Unknown performance option: {flag}")),
                    });
                }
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
        startup::restore()
    };
    #[cfg(feature = "counting")]
    if let Some(scenario) = performance {
        return perf::run(scenario, store);
    }
    desktop::run(smoke, store, fixtures)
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
