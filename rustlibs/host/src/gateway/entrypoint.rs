use super::lifecycle;
use crate::{libraries, platform};
use serde::Deserialize;
use std::env;
use std::fs::OpenOptions;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const HEALTH: Duration = Duration::from_secs(1);
const STARTUP: Duration = Duration::from_secs(10);
const SHARED_ENV: &str = "AGENTPACK_SHARED_ENV";

pub(crate) fn open() -> Result<(), String> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        println!("{}", crate::USAGE);
        return Ok(());
    }
    let origin = ensure_gateway(&lifecycle::home()?)?;
    println!("{origin}");
    print_claim(&origin)?;
    if env::var_os("AGENTPACK_SESSION").is_none_or(|value| value != "1") {
        open_browser(&origin);
    }
    Ok(())
}

pub(crate) fn start() -> Result<(), String> {
    print_claim(&ensure_gateway(&lifecycle::home()?)?)
}

pub(crate) fn schedule_restart() -> Result<(), String> {
    let home = lifecycle::home()?;
    let log_path = lifecycle::private_network(&home)?.join("gateway.log");
    spawn(&home, &log_path, &["gateway", "restart-after-update"])
        .map_err(|error| format!("schedule gateway restart: {error}"))?;
    println!("Gateway restart scheduled");
    Ok(())
}

pub(crate) fn restart() -> Result<(), String> {
    let home = lifecycle::home()?;
    #[cfg(target_os = "linux")]
    if super::service::restart_deployed(&home)? {
        return Ok(());
    }
    // Let a chat receive the caller's result before stopping its own gateway.
    if env::var_os("AGENTPACK_SESSION").is_some_and(|v| !v.is_empty()) {
        thread::sleep(Duration::from_secs(5));
    }
    if running_origin(&home, HEALTH).is_some() {
        lifecycle::stop(&home)?;
    }
    for attempt in 0..3 {
        if attempt != 0 {
            thread::sleep(Duration::from_secs(2));
        }
        match ensure_gateway(&home) {
            Ok(_) => return Ok(()),
            Err(error) => eprintln!("gateway start failed: {error}"),
        }
    }
    if running_origin(&home, HEALTH).is_none() {
        ensure_detached(&home)?;
        eprintln!("gateway service did not start; running a detached gateway instead");
    }
    Ok(())
}

pub(super) fn ensure_gateway(home: &Path) -> Result<String, String> {
    if let Some(origin) = super::service::register(home, false)? {
        return Ok(origin);
    }
    ensure_detached(home)
}

fn ensure_detached(home: &Path) -> Result<String, String> {
    check_bootstrap(home)?;
    if lifecycle::enabled(home)? {
        if let Some(origin) = running_origin(home, HEALTH) {
            return Ok(origin);
        }
    }
    let directory = lifecycle::private_network(home)?;
    // One launcher clears the marker and owns the detached child's readiness check.
    let lock = lifecycle::open_lock(&directory.join("gateway-start.lock"), true)?;
    lock.lock()
        .map_err(|error| format!("lock gateway startup: {error}"))?;
    if !lifecycle::enabled(home)? {
        lifecycle::set_enabled(home, true)?;
    }
    if let Some(origin) = running_origin(home, HEALTH) {
        return Ok(origin);
    }
    let log_path = directory.join("gateway.log");
    let mut child = spawn(
        home,
        &log_path,
        &["gateway", "serve", "--listen", "127.0.0.1:0"],
    )
    .map_err(|error| format!("start gateway: {error}"))?;
    let result = wait_for_gateway(home, Some((&mut child, &log_path)));
    if result.is_err() {
        platform::cancel_gateway(&mut child);
    }
    result
}

fn spawn(home: &Path, log_path: &Path, args: &[&str]) -> Result<platform::GatewayChild, String> {
    lifecycle::regular(log_path).map_err(|error| error.to_string())?;
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let log = options
        .open(log_path)
        .map_err(|error| format!("open gateway log: {error}"))?;
    let binary =
        env::current_exe().map_err(|error| format!("locate Agentpack executable: {error}"))?;
    let mut child = command(binary);
    child.args(args).env("AGENTPACK_HOME", home);
    platform::spawn_gateway(child, log).map_err(|error| error.to_string())
}

pub(super) fn check_bootstrap(home: &Path) -> Result<(), String> {
    if !lifecycle::regular(&home.join("state.db")).map_err(|error| error.to_string())? {
        crate::state::bootstrap::require_bootstrap(&libraries::load_pinned("db")?)?;
    }
    Ok(())
}

pub(super) fn running_origin(home: &Path, timeout: Duration) -> Option<String> {
    if lifecycle::lock_is_held(home) {
        return lifecycle::healthy_origin(home, timeout).ok();
    }
    None
}

pub(super) fn wait_for_gateway(
    home: &Path,
    mut spawned: Option<(&mut platform::GatewayChild, &Path)>,
) -> Result<String, String> {
    let deadline = Instant::now() + STARTUP;
    while Instant::now() < deadline {
        if let Some(origin) = running_origin(
            home,
            HEALTH.min(deadline.saturating_duration_since(Instant::now())),
        ) {
            return Ok(origin);
        }
        if let Some((child, log)) = spawned.as_mut() {
            if let Some(status) = child
                .try_wait()
                .map_err(|error| format!("wait for gateway: {error}"))?
            {
                if !lifecycle::lock_is_held(home) {
                    return Err(format!(
                        "gateway exited before becoming ready (see {}): {status}",
                        log.display()
                    ));
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err("gateway startup timed out".into())
}

pub(super) fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    if let Ok(names) = env::var(SHARED_ENV) {
        for name in names
            .split(',')
            .filter(|name| !name.is_empty() && !name.contains('='))
        {
            command.env_remove(name);
        }
    }
    command.env_remove(SHARED_ENV);
    command
}

fn open_browser(origin: &str) {
    #[cfg(target_os = "macos")]
    let mut browser = command("open");
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut browser = command("xdg-open");
    #[cfg(windows)]
    let mut browser = {
        let mut browser = command("rundll32.exe");
        browser.arg("url.dll,FileProtocolHandler");
        browser
    };
    browser
        .arg(origin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    platform::detach(&mut browser);
    let _ = browser.spawn();
}

pub(super) fn print_claim(origin: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    struct AccountStatus {
        #[serde(default)]
        joining: bool,
        claimed: bool,
    }
    let mut response = lifecycle::local_client(HEALTH)
        .get(format!("{origin}/api/status"))
        .call()
        .map_err(|_| "could not reach the local gateway")?;
    if !response.status().is_success() {
        return Err("local gateway status failed".into());
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(4096)
        .read_to_string()
        .map_err(|_| "invalid local gateway status")?;
    let status: AccountStatus =
        serde_json::from_str(&body).map_err(|_| "invalid local gateway status")?;
    if status.joining {
        println!("JOINING: waiting for mesh accounts; approve enrollment on the existing gateway.");
    } else if !status.claimed {
        let public = env::var("AGENTPACK_PUBLIC_URL").unwrap_or_default();
        let address = if public.trim().is_empty() {
            origin
        } else {
            public.trim()
        };
        println!("UNCLAIMED: open {address} now");
    }
    Ok(())
}
