use super::{entrypoint, lifecycle, service_process};
use serde_json::Value;
use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

const LABEL: &str = "space.microapps.agentpack.gateway";
const DESKTOP_LABEL: &str = "space.microapps.agentpack.desktop.gateway";
const DESKTOP_WARNING: &str =
    "Agentpack for macOS manages gateway login startup; use its menu to change the login service";
const GUI_UNAVAILABLE: &str = "launchd GUI session unavailable; log in to macOS as this user before installing the gateway service";
const PROBE: Duration = Duration::from_secs(3);
const HEALTH: Duration = Duration::from_secs(1);

// launchd supplies a system-only PATH even when the executable lives in ~/.local/bin.
// The same search path is inherited by session workers and their adapters.
pub(crate) fn inherit_harness_path() {
    let Some(home) = env::home_dir() else { return };
    let inherited = env::var_os("PATH").unwrap_or_default();
    let mut paths: Vec<_> = env::split_paths(&inherited).collect();
    let user_paths = [".local/bin", ".bun/bin", ".cache/.bun/bin", ".opencode/bin", ".cargo/bin", ".npm-global/bin", ".nix-profile/bin"];
    let system_paths = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];
    let nix_profile = home.file_name().map(|user| Path::new("/etc/profiles/per-user").join(user).join("bin"));
    for path in user_paths.into_iter().map(|directory| home.join(directory))
        .chain(nix_profile)
        .chain(system_paths.into_iter().map(PathBuf::from))
    {
        if !paths.contains(&path) && env::join_paths([&path]).is_ok() {
            paths.push(path);
        }
    }
    if let Ok(path) = env::join_paths(paths) {
        // Called only by main before the gateway starts any threads.
        unsafe { env::set_var("PATH", path) };
    }
}

pub(crate) fn install() -> Result<(), String> {
    let origin = register(&lifecycle::home()?, true)?.ok_or(GUI_UNAVAILABLE)?;
    entrypoint::print_claim(&origin)
}

pub(super) fn register(home: &Path, required: bool) -> Result<Option<String>, String> {
    let agent = LaunchAgent::new()?;
    if !loaded(&agent.domain) {
        return if required {
            Err(GUI_UNAVAILABLE.into())
        } else {
            Ok(None)
        };
    }
    let home = absolute(home)?;
    if loaded(&agent.desktop) {
        return agent.start_desktop(&home, required);
    }
    entrypoint::check_bootstrap(&home)?;
    let executable = env::current_exe().map_err(|error| error.to_string())?;
    let definition = definition(&executable, &home)?;
    let directory = agent
        .plist
        .parent()
        .ok_or("missing LaunchAgents directory")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .map_err(|error| format!("create LaunchAgents directory: {error}"))?;
    let _lock = agent.lock()?;
    if loaded(&agent.desktop) {
        return agent.start_desktop(&home, required);
    }
    let legacy_loaded = loaded(&agent.target);
    agent.verify_home(&home, legacy_loaded)?;
    let network = lifecycle::private_network(&home)?;
    let log = network.join("gateway-service.log");
    lifecycle::regular(&log).map_err(|error| error.to_string())?;
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&log)
        .map_err(|error| format!("open gateway service log: {error}"))?;
    lifecycle::publish_private(&agent.plist, definition.as_bytes())?;
    stop_running(&home)?;
    lifecycle::set_enabled(&home, true)?;
    if legacy_loaded {
        launchctl("bootout", &[agent.target.as_ref()])?;
    }
    launchctl("enable", &[agent.target.as_ref()])?;
    let mut retries = 19;
    loop {
        match launchctl(
            "bootstrap",
            &[agent.domain.as_ref(), agent.plist.as_os_str()],
        ) {
            Ok(()) => break,
            Err(error) if retries == 0 => return Err(error),
            Err(_) => {
                retries -= 1;
                thread::sleep(Duration::from_millis(500));
            }
        }
    }
    let origin = entrypoint::wait_for_gateway(&home, None)?;
    println!("Gateway starts at login (ap gateway stop to turn off)");
    Ok(Some(origin))
}

pub(crate) fn uninstall() -> Result<(), String> {
    let agent = LaunchAgent::new()?;
    let home = absolute(&lifecycle::home()?)?;
    let _lock = agent.lock()?;
    let gui = loaded(&agent.domain);
    let desktop = gui && loaded(&agent.desktop);
    let legacy_loaded = gui && loaded(&agent.target);
    let installed = agent.verify_home(&home, legacy_loaded)?;
    if !desktop {
        lifecycle::set_enabled(&home, false)?;
        stop_running(&home)?;
    } else if !installed {
        return Err(DESKTOP_WARNING.into());
    }
    if legacy_loaded {
        launchctl("bootout", &[agent.target.as_ref()])?;
    }
    if installed {
        fs::remove_file(&agent.plist).map_err(|error| format!("remove LaunchAgent: {error}"))?;
        println!("Gateway service uninstall complete. Existing CLI sessions keep running.");
    }
    Ok(())
}

pub(super) fn stop_installed(home: &Path) -> Result<bool, String> {
    let agent = LaunchAgent::new()?;
    let home = absolute(home)?;
    let _lock = agent.lock()?;
    if !loaded(&agent.domain) {
        return Ok(false);
    }
    let installed = agent.installed_home()?.as_deref() == Some(&home);
    lifecycle::set_enabled(&home, false)?;
    stop_running(&home)?;
    if installed {
        if loaded(&agent.target) {
            launchctl("bootout", &[agent.target.as_ref()])?;
        }
        launchctl("disable", &[agent.target.as_ref()])?;
        println!("Gateway service stop complete. Existing CLI sessions keep running.");
    }
    Ok(true)
}

struct LaunchAgent {
    account_home: PathBuf,
    plist: PathBuf,
    domain: String,
    target: String,
    desktop: String,
}

impl LaunchAgent {
    fn new() -> Result<Self, String> {
        unsafe extern "C" {
            fn getuid() -> u32;
        }
        let account_home = absolute(&env::home_dir().ok_or("cannot resolve the user's home")?)?;
        let domain = format!("gui/{}", unsafe { getuid() });
        let plist = account_home
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"));
        Ok(Self {
            account_home,
            plist,
            target: format!("{domain}/{LABEL}"),
            desktop: format!("{domain}/{DESKTOP_LABEL}"),
            domain,
        })
    }

    fn lock(&self) -> Result<Option<File>, String> {
        let dir = self
            .plist
            .parent()
            .ok_or("missing LaunchAgents directory")?;
        match dir.symlink_metadata() {
            Ok(info) if info.is_dir() => {}
            Ok(_) => return Err("LaunchAgents must be a regular directory".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("inspect LaunchAgents: {error}")),
        }
        let lock = lifecycle::open_lock(&dir.join(".agentpack-gateway.lock"), true)?;
        lock.try_lock()
            .map_err(|error| format!("lock gateway service registration: {error}"))?;
        Ok(Some(lock))
    }

    fn installed_home(&self) -> Result<Option<PathBuf>, String> {
        if !lifecycle::regular(&self.plist).map_err(|error| error.to_string())? {
            return Ok(None);
        }
        let path = self
            .plist
            .to_str()
            .ok_or("LaunchAgent path must be UTF-8")?;
        let data = service_process::probe(
            "/usr/bin/plutil",
            &["-convert", "json", "-o", "-", "--", path],
            Instant::now() + PROBE,
            true,
        )
        .ok_or("could not read the Agentpack LaunchAgent")?;
        let plist: Value =
            serde_json::from_str(&data).map_err(|_| "invalid Agentpack LaunchAgent")?;
        let args = plist["ProgramArguments"]
            .as_array()
            .ok_or("missing LaunchAgent arguments")?;
        let home = plist["EnvironmentVariables"]["AGENTPACK_HOME"]
            .as_str()
            .map(PathBuf::from);
        if plist["Label"] != LABEL
            || plist.get("Program").is_some()
            || plist.get("BundleProgram").is_some()
            || args.len() != 3
            || !args[0]
                .as_str()
                .is_some_and(|path| Path::new(path).is_absolute())
            || args[1] != "service"
            || args[2] != "run"
            || !home.as_ref().is_some_and(|home| home.is_absolute())
        {
            return Err("unrecognized Agentpack LaunchAgent".into());
        }
        Ok(home)
    }

    fn verify_home(&self, home: &Path, loaded: bool) -> Result<bool, String> {
        match self.installed_home()? {
            Some(registered) if registered == home => Ok(true),
            Some(_) => Err(format!(
                "{LABEL} is configured for a different Agentpack home"
            )),
            None if loaded => Err(format!("cannot verify the home of the loaded {LABEL} job")),
            None => Ok(false),
        }
    }

    fn start_desktop(&self, home: &Path, required: bool) -> Result<Option<String>, String> {
        if required {
            return Err(DESKTOP_WARNING.into());
        }
        if home != self.account_home.join(".local/share/agentpack") {
            return Ok(None);
        }
        if lifecycle::enabled(home)? {
            if let Some(origin) = entrypoint::running_origin(home, HEALTH) {
                return Ok(Some(origin));
            }
        }
        entrypoint::check_bootstrap(home)?;
        lifecycle::set_enabled(home, true)?;
        launchctl("kickstart", &[self.desktop.as_ref()])?;
        entrypoint::wait_for_gateway(home, None).map(Some)
    }
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|error| format!("resolve service path: {error}"))
}

fn loaded(target: &str) -> bool {
    service_process::probe(
        "launchctl",
        &["print", target],
        Instant::now() + PROBE,
        false,
    )
    .is_some()
}

fn launchctl(action: &str, args: &[&OsStr]) -> Result<(), String> {
    let status = service_process::run(
        Command::new("launchctl").arg(action).args(args),
        Instant::now() + PROBE,
    )
    .map_err(|error| format!("launchctl {action}: {error}"))?;
    if !status.success() {
        return Err(format!("launchctl {action}: {status}"));
    }
    Ok(())
}

fn stop_running(home: &Path) -> Result<(), String> {
    if entrypoint::running_origin(home, HEALTH).is_some() {
        lifecycle::stop(home)?;
    }
    Ok(())
}

fn definition(executable: &Path, home: &Path) -> Result<String, String> {
    let executable = xml_path(executable)?;
    let log = xml_path(&home.join("network/gateway-service.log"))?;
    let home = xml_path(home)?;
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{executable}</string><string>service</string><string>run</string></array>
<key>EnvironmentVariables</key><dict><key>AGENTPACK_HOME</key><string>{home}</string></dict>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>AbandonProcessGroup</key><true/>
<key>ThrottleInterval</key><integer>3</integer>
<key>StandardOutPath</key><string>{log}</string>
<key>StandardErrorPath</key><string>{log}</string>
</dict></plist>
"#
    ))
}

fn xml_path(path: &Path) -> Result<String, String> {
    let value = path
        .to_str()
        .filter(|value| {
            !value
                .chars()
                .any(|ch| ch != '\t' && (ch.is_control() || matches!(ch, '\u{fffe}' | '\u{ffff}')))
        })
        .ok_or("service paths must be UTF-8 and free of control characters")?;
    Ok(value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\t', "&#x9;"))
}
