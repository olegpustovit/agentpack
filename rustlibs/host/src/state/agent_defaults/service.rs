use super::lifecycle;
use serde::Deserialize;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const UNIT: &str = "agentpack-gateway.service";
const PROBE: Duration = Duration::from_secs(3);
const HEALTH: Duration = Duration::from_secs(1);

pub(crate) fn install() -> Result<(), String> {
    let home = absolute_home(&lifecycle::home()?)?;
    let path = unit_path().ok_or("cannot resolve the systemd user unit directory")?;
    let environment = home_environment(&home)?;
    verified_unit(&path, &environment)?;
    let executable = env::current_exe().map_err(|error| error.to_string())?;
    // systemd rejects these characters in the executable even after parsing its quoting.
    if executable
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .any(|byte| matches!(byte, b'\'' | b'"' | b'\\' | b'\t'))
    {
        return Err(
            "systemd cannot start an executable whose path contains quotes, backslashes, or tabs"
                .into(),
        );
    }
    let executable = systemd_word("", &executable)?;
    if !manager_available() {
        return Err("systemd user manager unavailable in this network namespace; run gateway serve for a foreground gateway".into());
    }
    let definition = format!(
        "[Unit]\nDescription=Agentpack gateway\nAfter=network.target\n\n[Service]\nType=simple\nExecStart=:{executable} service run\n{environment}\nRestart=on-failure\nRestartSec=3\nKillMode=process\nTimeoutStopSec=10\n\n[Install]\nWantedBy=default.target\n"
    );
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().ok_or("missing systemd user unit directory")?)
        .map_err(|error| format!("create systemd user unit directory: {error}"))?;
    let _lock = registration_lock(&path)?;
    verified_unit(&path, &environment)?;
    lifecycle::publish_private(&path, definition.as_bytes())?;
    stop_running(&home)?;
    lifecycle::set_enabled(&home, true)?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    systemctl(&["restart", UNIT])?;
    let origin = wait_for_gateway(&home)?;
    if let Some(user) = probe("id", &["-run"], Instant::now() + PROBE, true) {
        let user = user.trim();
        if !user.is_empty()
            && probe(
                "loginctl",
                &["--no-ask-password", "enable-linger", user],
                Instant::now() + PROBE,
                false,
            )
            .is_none()
        {
            eprintln!(
                "To start the gateway at boot and keep it running after logout, run loginctl enable-linger {user}"
            );
        }
    }
    println!("Gateway starts at login (ap gateway stop to turn off)");
    print_claim(&origin)
}

pub(crate) fn uninstall() -> Result<(), String> {
    let home = absolute_home(&lifecycle::home()?)?;
    let path = unit_path().ok_or("cannot resolve the systemd user unit directory")?;
    let environment = home_environment(&home)?;
    verified_unit(&path, &environment)?;
    let _lock = registration_lock(&path)?;
    let installed = verified_unit(&path, &environment)?;
    lifecycle::set_enabled(&home, false)?;
    stop_running(&home)?;
    if installed {
        systemctl(&["disable", "--now", UNIT])?;
        fs::remove_file(&path).map_err(|error| format!("remove systemd user unit: {error}"))?;
        systemctl(&["daemon-reload"])?;
        println!("Gateway service uninstall complete. Existing CLI sessions keep running.");
    }
    Ok(())
}

pub(super) fn stop_installed(home: &Path) -> Result<bool, String> {
    let Some(path) = unit_path() else {
        return Ok(false);
    };
    let Some(unit) = existing_unit(&path)? else {
        return Ok(false);
    };
    let home = absolute_home(home)?;
    let environment = home_environment(&home)?;
    if !unit.lines().any(|line| line == environment) {
        return Ok(false);
    }
    let _lock = registration_lock(&path)?;
    if !verified_unit(&path, &environment)? {
        return Ok(false);
    }
    let available = manager_available();
    lifecycle::set_enabled(&home, false)?;
    stop_running(&home)?;
    if !available {
        print!("{}", lifecycle::STOPPING);
        return Ok(true);
    }
    systemctl(&["disable", "--now", UNIT])?;
    println!("Gateway service stop complete. Existing CLI sessions keep running.");
    Ok(true)
}

fn unit_path() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
        .or_else(|| env::home_dir().map(|directory| directory.join(".config")))
        .map(|config| config.join("systemd/user").join(UNIT))
}

fn registration_lock(path: &Path) -> Result<Option<File>, String> {
    let lock = path.with_file_name(".agentpack-gateway.lock");
    match lock.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err("gateway registration lock must be a regular file".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("inspect gateway registration lock: {error}")),
    }
    let lock = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .open(lock)
    {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open gateway registration lock: {error}")),
    };
    lock.try_lock()
        .map_err(|error| format!("lock gateway service registration: {error}"))?;
    Ok(Some(lock))
}

fn absolute_home(home: &Path) -> Result<PathBuf, String> {
    std::path::absolute(home).map_err(|error| format!("resolve Agentpack home: {error}"))
}

fn home_environment(home: &Path) -> Result<String, String> {
    Ok(format!(
        "Environment={}",
        systemd_word("AGENTPACK_HOME=", home)?
    ))
}

fn systemd_word(prefix: &str, path: &Path) -> Result<String, String> {
    let value = path
        .to_str()
        .filter(|value| !value.chars().any(|ch| ch.is_control() && ch != '\t'))
        .ok_or("service paths must be UTF-8 and free of control characters")?;
    serde_json::to_string(&format!("{prefix}{}", value.replace('%', "%%")))
        .map_err(|error| error.to_string())
}

fn verified_unit(path: &Path, environment: &str) -> Result<bool, String> {
    let Some(unit) = existing_unit(path)? else {
        return Ok(false);
    };
    if !unit.lines().any(|line| line == environment) {
        return Err(format!(
            "{UNIT} is configured for a different Agentpack home"
        ));
    }
    Ok(true)
}

fn existing_unit(path: &Path) -> Result<Option<String>, String> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err("systemd user unit must be a regular file".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("inspect systemd user unit: {error}")),
    }
    let unit =
        fs::read_to_string(path).map_err(|error| format!("read systemd user unit: {error}"))?;
    if unit
        .lines()
        .any(|line| line == "Description=Agentpack public gateway")
    {
        return Err(format!(
            "{UNIT} was installed by ap deploy and serves the public gateway"
        ));
    }
    Ok(Some(unit))
}

fn stop_running(home: &Path) -> Result<(), String> {
    if lifecycle::healthy_origin(home, HEALTH).is_ok() {
        lifecycle::stop(home)?;
    }
    Ok(())
}

fn manager_available() -> bool {
    let deadline = Instant::now() + PROBE;
    let Some(uid) = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("Uid:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u32>()
                    .ok()
            })
        })
    else {
        return false;
    };
    if probe(
        "systemctl",
        &["--user", "show-environment"],
        deadline,
        false,
    )
    .is_none()
    {
        return false;
    }
    let user_unit = format!("user@{uid}.service");
    let Some(pid) = probe(
        "systemctl",
        &["show", "-p", "MainPID", "--value", &user_unit],
        deadline,
        true,
    )
    .and_then(|output| output.trim().parse::<u32>().ok())
    .filter(|pid| *pid != 0) else {
        return false;
    };
    fs::read_link(format!("/proc/{pid}/ns/net")).is_ok_and(|manager_ns| {
        fs::read_link("/proc/self/ns/net").is_ok_and(|own| manager_ns == own)
    })
}

fn probe(program: &str, args: &[&str], deadline: Instant, capture: bool) -> Option<String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let mut log = if capture {
        let log = tempfile::tempfile().ok()?;
        command.stdout(log.try_clone().ok()?);
        Some(log)
    } else {
        command.stdout(Stdio::null());
        None
    };
    let mut child = command.spawn().ok()?;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut output = String::new();
                if let Some(log) = log.as_mut() {
                    log.rewind().ok()?;
                    log.take(1024).read_to_string(&mut output).ok()?;
                }
                return Some(output);
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .map_err(|error| format!("systemctl {}: {error}", args[0]))?;
    if !status.success() {
        return Err(format!("systemctl {}: {status}", args[0]));
    }
    Ok(())
}

fn wait_for_gateway(home: &Path) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Ok(origin) = lifecycle::healthy_origin(home, HEALTH.min(remaining)) {
            return Ok(origin);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err("gateway startup timed out".into())
}

fn print_claim(origin: &str) -> Result<(), String> {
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
        println!("UNCLAIMED: open {origin} now");
    }
    Ok(())
}
