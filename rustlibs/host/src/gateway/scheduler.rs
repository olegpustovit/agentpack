#[cfg(not(feature = "windows-scheduler-replay"))]
use super::service_process;
use super::{entrypoint, lifecycle};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::env;
use std::fs::File;
#[cfg(not(feature = "windows-scheduler-replay"))]
use std::io::{Seek, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(not(feature = "windows-scheduler-replay"))]
use std::time::Instant;

#[cfg(not(feature = "windows-scheduler-replay"))]
const POWERSHELL: &str = "powershell.exe";
#[cfg(all(feature = "windows-scheduler-replay", not(debug_assertions)))]
compile_error!("windows-scheduler-replay requires a debug build");

const PROBE: Duration = Duration::from_secs(3);
const ACTION: Duration = Duration::from_secs(15);
const HEALTH: Duration = Duration::from_secs(1);
const UNAVAILABLE: &str =
    "Windows Task Scheduler unavailable; run gateway start for a detached gateway";
const OTHER_HOME: &str =
    "the Agentpack scheduled task is configured for a different or unverifiable home";
const OWNER: &str = include_str!("scheduler-owner.ps1");
const GUARD: &str = "if ($relationship -eq 'other') { throw 'the Agentpack scheduled task is configured for a different or unverifiable home' }";

pub(crate) fn install() -> Result<(), String> {
    let origin = register(&lifecycle::home()?, true)?.ok_or(UNAVAILABLE)?;
    entrypoint::print_claim(&origin)
}

pub(super) fn register(home: &Path, required: bool) -> Result<Option<String>, String> {
    if !available() {
        return if required {
            Err(UNAVAILABLE.into())
        } else {
            Ok(None)
        };
    }
    let home = absolute(home)?;
    entrypoint::check_bootstrap(&home)?;
    if relationship(&home)? == Relationship::Other {
        return Err(OTHER_HOME.into());
    }
    let directory = lifecycle::private_network(&home)?;
    let _lock = lock(&directory)?;
    if relationship(&home)? == Relationship::Other {
        return Err(OTHER_HOME.into());
    }
    let executable = env::current_exe().map_err(|error| error.to_string())?;
    let log = directory.join("gateway-service.log");
    crate::platform::private_file(&log, true)?;
    stop_running(&home)?;
    lifecycle::set_enabled(&home, true)?;
    run(&home, &registration(&home, &executable, &log), "register")?;
    let origin = entrypoint::wait_for_gateway(&home, None)?;
    println!("Gateway starts at login (ap gateway stop to turn off)");
    Ok(Some(origin))
}

pub(crate) fn uninstall() -> Result<(), String> {
    let home = absolute(&lifecycle::home()?)?;
    if relationship(&home)? == Relationship::Other {
        return Err(OTHER_HOME.into());
    }
    let _lock = lock(&lifecycle::private_network(&home)?)?;
    if relationship(&home)? == Relationship::Other {
        return Err(OTHER_HOME.into());
    }
    lifecycle::set_enabled(&home, false)?;
    stop_running(&home)?;
    run(
        &home,
        r#"if ($task) { Unregister-ScheduledTask -TaskName $name -TaskPath '\' -Confirm:$false }"#,
        "unregister",
    )?;
    println!("Gateway service uninstall complete. Existing CLI sessions keep running.");
    Ok(())
}

pub(super) fn stop_installed(home: &Path) -> Result<bool, String> {
    if !available() {
        return Ok(false);
    }
    let home = absolute(home)?;
    if relationship(&home)? != Relationship::Matching {
        return Ok(false);
    }
    let _lock = lock(&lifecycle::private_network(&home)?)?;
    if relationship(&home)? != Relationship::Matching {
        return Ok(false);
    }
    lifecycle::set_enabled(&home, false)?;
    stop_running(&home)?;
    run(
        &home,
        r#"if ($task) { Disable-ScheduledTask -TaskName $name -TaskPath '\' | Out-Null }"#,
        "disable",
    )?;
    println!("Gateway service stop complete. Existing CLI sessions keep running.");
    Ok(true)
}

fn lock(directory: &Path) -> Result<File, String> {
    let lock = lifecycle::open_lock(&directory.join("gateway-start.lock"), true)?;
    lock.try_lock()
        .map_err(|error| format!("lock gateway service registration: {error}"))?;
    Ok(lock)
}

fn absolute(home: &Path) -> Result<PathBuf, String> {
    std::path::absolute(home).map_err(|error| format!("resolve Agentpack home: {error}"))
}

fn stop_running(home: &Path) -> Result<(), String> {
    if entrypoint::running_origin(home, HEALTH).is_some() {
        lifecycle::stop(home)?;
    }
    Ok(())
}

fn available() -> bool {
    probe(
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "if ((Get-Service Schedule).Status -ne 'Running') { exit 1 }",
        ],
        PROBE,
        false,
    )
    .is_some()
}

#[derive(PartialEq)]
enum Relationship {
    Missing,
    Matching,
    Other,
}

fn relationship(home: &Path) -> Result<Relationship, String> {
    let script = encoded(&format!("{}\nWrite-Output $relationship", scope(home)));
    let result = probe(&arguments(&script), ACTION, true)
        .ok_or("could not inspect the Agentpack scheduled task")?;
    match result.trim() {
        "missing" => Ok(Relationship::Missing),
        "matching" => Ok(Relationship::Matching),
        "other" => Ok(Relationship::Other),
        _ => Err("unrecognized Task Scheduler response".into()),
    }
}

fn arguments(script: &str) -> [&str; 4] {
    ["-NoProfile", "-NonInteractive", "-EncodedCommand", script]
}

fn probe(args: &[&str], timeout: Duration, capture: bool) -> Option<String> {
    #[cfg(not(feature = "windows-scheduler-replay"))]
    return service_process::probe(POWERSHELL, args, Instant::now() + timeout, capture);
    #[cfg(feature = "windows-scheduler-replay")]
    {
        replay_powershell(args, "", timeout)
            .ok()
            .map(|output| if capture { output } else { String::new() })
    }
}

fn run(home: &Path, action: &str, description: &str) -> Result<(), String> {
    let script = encoded(
        "$ErrorActionPreference = 'Stop'; & ([ScriptBlock]::Create([Console]::In.ReadToEnd()))",
    );
    #[cfg(feature = "windows-scheduler-replay")]
    {
        let body = format!("{}\n{GUARD}\n{action}", scope(home));
        replay_powershell(&arguments(&script), &body, ACTION)
            .map(|_| ())
            .map_err(|error| format!("{description} Agentpack scheduled task: {error}"))
    }
    #[cfg(not(feature = "windows-scheduler-replay"))]
    {
        // The encoded registration can exceed the Windows command line limit.
        let mut input =
            tempfile::tempfile_in(home.join("network")).map_err(|error| error.to_string())?;
        write!(input, "{}\n{GUARD}\n{action}", scope(home)).map_err(|error| error.to_string())?;
        input.rewind().map_err(|error| error.to_string())?;
        let status = service_process::run(
            entrypoint::command(POWERSHELL)
                .args(arguments(&script))
                .stdin(input),
            Instant::now() + ACTION,
        )
        .map_err(|error| format!("{description} Agentpack scheduled task: {error}"))?;
        if !status.success() {
            return Err(format!("{description} Agentpack scheduled task: {status}"));
        }
        Ok(())
    }
}

#[cfg(feature = "windows-scheduler-replay")]
fn replay_powershell(args: &[&str], input: &str, timeout: Duration) -> Result<String, String> {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};

    let port = env::var("AGENTPACK_TEST_SCHEDULER_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or("scheduler replay listener unavailable")?;
    let home = env::var("AGENTPACK_HOME").map_err(|error| error.to_string())?;
    let offline = env::var_os("AGENTPACK_TEST_SCHEDULER_OFFLINE").is_some_and(|value| value == "1");
    let unavailable = |error: std::io::Error| error.to_string();
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, timeout).map_err(unavailable)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(unavailable)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(unavailable)?;
    stream.set_nodelay(true).map_err(unavailable)?;
    let mut request =
        serde_json::to_vec(&(args, home, input, offline)).map_err(|error| error.to_string())?;
    request.push(b'\n');
    stream.write_all(&request).map_err(unavailable)?;
    let mut line = String::new();
    BufReader::new(stream)
        .take(32 * 1024)
        .read_line(&mut line)
        .map_err(unavailable)?;
    serde_json::from_str(&line).map_err(|error| error.to_string())?
}

fn scope(home: &Path) -> String {
    format!("$expectedHome = {}\n{OWNER}", decode(&encoded_path(home)))
}

fn registration(home: &Path, executable: &Path, log: &Path) -> String {
    let home = encoded_path(home);
    let executable = decode(&encoded_path(executable));
    let log = decode(&encoded_path(log));
    let launch = encoded(&format!(
        r#"$apHome = '{home}'
$env:AGENTPACK_HOME = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($apHome))
$binary = {executable}
$log = {log}
& $binary gateway desktop-url *> $null
if ($LASTEXITCODE -ne 0) {{ & $binary service run *>> $log }}
exit $LASTEXITCODE
"#
    ));
    // As with Go, the Task Scheduler owns the short bootstrap process, while the gateway and workers outlive it.
    let bootstrap = encoded(&format!(
        r#"$ErrorActionPreference = 'Stop'
$command = '"' + (Get-Command powershell.exe).Source + '" -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {launch}'
$shared = $env:AGENTPACK_SHARED_ENV -split ','
$environment = [string[]](Get-ChildItem Env: | Where-Object {{ $_.Name -ne 'AGENTPACK_SHARED_ENV' -and $_.Name -notin $shared }} | ForEach-Object {{ $_.Name + '=' + $_.Value }})
$startup = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{{ EnvironmentVariables = $environment; CreateFlags = [uint32]1024; ShowWindow = [uint16]0 }}
$result = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{ CommandLine = $command; ProcessStartupInformation = $startup }}
if ($result.ReturnValue -ne 0) {{ throw 'Could not start gateway process' }}
"#
    ));
    format!(
        r#"$action = New-ScheduledTaskAction -Execute (Get-Command powershell.exe).Source -Argument '-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {bootstrap}'
$logon = New-ScheduledTaskTrigger -AtLogOn -User $user.Name
$retry = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1) -RepetitionInterval (New-TimeSpan -Minutes 1)
$principal = New-ScheduledTaskPrincipal -UserId $user.Name -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 1)
Register-ScheduledTask -TaskName $name -TaskPath '\' -Action $action -Trigger @($logon,$retry) -Principal $principal -Settings $settings -Force | Out-Null
Start-ScheduledTask -TaskName $name -TaskPath '\'
"#
    )
}

fn decode(value: &str) -> String {
    format!("[Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{value}'))")
}

fn encoded(script: &str) -> String {
    STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

fn encoded_path(path: &Path) -> String {
    STANDARD.encode(
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}
