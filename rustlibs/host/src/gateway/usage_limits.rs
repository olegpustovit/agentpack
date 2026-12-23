use super::*;
use crate::gateway::credentials::harnesses::{HarnessKind as Harness, ALL_HARNESSES};
use crate::state::{self, obs::runtime::Runtime};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Mutex,
    },
    time::{Duration, Instant},
};

const STALE: i64 = 60_000;
const MANUAL: i64 = 10_000;
const TURN_GATE: i64 = 5 * 60_000;
/// How old a reading may get while nobody looks and no turn ends.
const IDLE: i64 = 30 * 60_000;
const NO_STATE: Failure = (503, "limits state unavailable");
const MAX_OUTPUT: usize = 256 << 10;
const PASSIVE: bool = cfg!(target_os = "macos");

#[derive(Clone, Default)]
pub(in crate::gateway) struct Control {
    collecting: Arc<Mutex<()>>,
    refreshing: Arc<AtomicBool>,
}

#[derive(Serialize)]
struct Snapshot {
    harness: &'static str,
    state: &'static str,
    source: &'static str,
    observed_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "String::is_empty")]
    plan: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
    windows: Option<Vec<Window>>,
    /// Resets the provider granted that the account has not used, and when the first of them lapses.
    #[serde(skip_serializing_if = "Option::is_none")]
    free_resets: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    free_resets_until: Option<String>,
}

#[derive(Serialize)]
struct Window {
    id: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    used_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_seconds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reset_at: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    reset_text: String,
}

fn attempt(harness: Harness, home: &Path, logs: &Runtime) -> Snapshot {
    let (source, args, seconds): (&str, &[&str], u64) = match harness {
        Harness::Claude => (
            "claude -p /usage",
            &["-p", "/usage", "--output-format", "stream-json", "--verbose"],
            20,
        ),
        Harness::Cursor => ("Cursor DashboardService/GetCurrentPeriodUsage", &[], 20),
        Harness::Codex => (
            "codex app-server account/rateLimits/read",
            &["app-server"],
            15,
        ),
        Harness::OpenCode => (
            "opencode api experimental.usage.limits",
            &["api", "experimental.usage.limits"],
            15,
        ),
        Harness::Grok => ("grok agent stdio x.ai/billing", &["agent", "stdio"], 20),
        Harness::Agy => (
            "agy -p /usage --output-format json",
            &["-p", "/usage", "--output-format", "json"],
            30,
        ),
        Harness::Omp => (
            "omp usage --json --no-extensions",
            &["usage", "--json", "--no-extensions"],
            20,
        ),
    };
    let mut snapshot = Snapshot {
        harness: harness.target_name(),
        state: "error",
        source,
        observed_at: DateTime::<Utc>::from(std::time::SystemTime::now()),
        plan: String::new(),
        error: String::new(),
        windows: None,
        free_resets: None,
        free_resets_until: None,
    };
    let executable = harness.resolve_executable();
    if executable.is_none() && harness != Harness::Cursor {
        snapshot.state = "unsupported";
        snapshot.error = format!("{} CLI not found", snapshot.harness);
        return snapshot;
    }
    let result = (|| {
        let timeout = Duration::from_secs(seconds);
        if harness == Harness::Cursor {
            let token = cursor_token(home)?;
            let Some(token) = token else {
                if executable.is_none() {
                    snapshot.state = "unsupported";
                    return Err("cursor CLI not found".into());
                }
                return Err(if PASSIVE {
                    "Cursor's keychain login can't be read. Sign in once from Vault to show limits."
                } else {
                    "No Cursor sign-in on this machine. Sign in from Vault."
                }
                .into());
            };
            let mut response = update::https(timeout, 0)
                .post("https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage")
                .header("Authorization", format!("Bearer {}", &*token))
                .header("Content-Type", "application/json")
                .header("Connect-Protocol-Version", "1")
                .send(b"{}".as_slice())
                .map_err(|_| "Cursor usage service is unreachable")?;
            match response.status().as_u16() {
                200 => (),
                401 | 403 => return Err(
                    "Cursor login expired or has no usage access. Sign in with cursor-agent login."
                        .into(),
                ),
                status => return Err(format!("Cursor usage service returned HTTP {status}")),
            }
            let bytes = response
                .body_mut()
                .with_config()
                .limit(1 << 20)
                .read_to_vec()
                .map_err(|_| "Unexpected Cursor usage response")?;
            return decode(harness, &bytes, &mut snapshot);
        }
        let mut command = entrypoint::command(executable.unwrap());
        command.args(args);
        let probe_home = probe_home(harness, home, &mut command)?;
        let result = (|| match harness {
            Harness::Codex => {
                let mut lib = libraries::load_pinned(harness.lib_name())?.allocate()?;
                let [plan] = invoke(&mut lib, 11, &[])?;
                let [executable_mode, id, first, ready, request] = plan
                    .split('\0')
                    .collect::<Vec<_>>()
                    .try_into()
                    .map_err(|_| "invalid Codex usage request")?;
                if executable_mode != args[0] {
                    return Err("invalid Codex usage request".into());
                }
                rpc(command, timeout, first, Some(ready), request, id)
            }
            Harness::Grok => rpc(
                command,
                timeout,
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1","clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}}"#,
                None,
                r#"{"jsonrpc":"2.0","id":2,"method":"x.ai/billing","params":{}}"#,
                "2",
            ),
            _ => capture(command, timeout).map_err(|err| {
                if harness == Harness::OpenCode {
                    "OpenCode could not report usage limits.".into()
                } else {
                    err
                }
            }),
        })();
        if let Some(probe_home) = probe_home {
            if let Err(message) = probe_home.keep_refreshed() {
                replication::failure(logs, "gateway.limits_credentials", &message);
            }
        }
        decode(harness, &result?, &mut snapshot)
    })();
    match result {
        Ok(windows) if !windows.is_empty() => {
            snapshot.state = "available";
            snapshot.windows = Some(windows);
        }
        Ok(_) => {
            let (state, error) = match harness {
                Harness::Claude => ("error", "claude /usage reported no windows"),
                Harness::Codex => ("error", "codex reported no rate-limit windows"),
                Harness::Agy => ("error", "agy reported no usage buckets"),
                Harness::Grok => ("error", "grok billing reported no credit utilization"),
                Harness::Cursor => (
                    "unsupported",
                    "Cursor did not expose usage limits for this account",
                ),
                Harness::Omp => (
                    "unsupported",
                    "OMP has no provider usage windows for this profile",
                ),
                Harness::OpenCode => (
                    "unsupported",
                    "no OpenCode Go usage limits for this account",
                ),
            };
            snapshot.state = state;
            snapshot.error = error.to_owned();
        }
        Err(err) => snapshot.error = err,
    }
    snapshot
}

fn cursor_token(home: &Path) -> Result<Option<zeroize::Zeroizing<String>>, String> {
    if let Ok(token) = std::env::var("CURSOR_AUTH_TOKEN") {
        if !token.is_empty() {
            return Ok(Some(zeroize::Zeroizing::new(token)));
        }
    }
    let Some(path) = Harness::Cursor.credential_file(home) else {
        return Ok(None);
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => zeroize::Zeroizing::new(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("could not read Cursor CLI credentials".into()),
    };
    #[derive(Deserialize)]
    struct Auth {
        #[serde(default, rename = "accessToken")]
        token: String,
    }
    let auth: Auth =
        serde_json::from_slice(&bytes).map_err(|_| "invalid Cursor CLI credentials")?;
    let token = zeroize::Zeroizing::new(auth.token);
    Ok((!token.is_empty() && Harness::Cursor.valid_credential(&bytes)).then_some(token))
}

struct ProbeHome {
    root: tempfile::TempDir,
    grok: Option<GrokCredentials>,
}

const GROK_FILES: [&str; 2] = ["auth.json", "mcp_credentials.json"];
struct GrokCredentials {
    _lease: std::fs::File,
    shared: std::path::PathBuf,
    loaded: [[u8; 32]; GROK_FILES.len()],
}

impl ProbeHome {
    fn keep_refreshed(self) -> Result<(), String> {
        let Some(grok) = self.grok else { return Ok(()) };
        for (name, loaded) in GROK_FILES.into_iter().zip(grok.loaded) {
            let Some(data) = credential(&self.root.path().join(name))? else {
                continue;
            };
            if Sha256::digest(&*data).as_slice() != loaded
                && serde_json::from_slice::<&RawValue>(&data).is_ok()
            {
                credentials::harnesses::atomic_write_private(&grok.shared.join(name), &data)?;
            }
        }
        Ok(())
    }
}

fn credential(path: &Path) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>, String> {
    if !lifecycle::regular(path).map_err(|_| "invalid limits credential file")? {
        return Ok(None);
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    std::fs::File::open(path)
        .map_err(|_| "open limits credential file")?
        .take((1 << 20) + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "read limits credential file")?;
    if bytes.len() > 1 << 20 {
        return Err("limits credential file exceeds capture limit".into());
    }
    Ok(Some(bytes))
}

fn probe_home(
    harness: Harness,
    home: &Path,
    command: &mut Command,
) -> Result<Option<ProbeHome>, String> {
    let variable = match harness {
        Harness::Codex => "CODEX_HOME",
        Harness::Grok => "GROK_HOME",
        _ => return Ok(None),
    };
    if std::env::var_os(variable).is_some_and(|value| !value.is_empty()) {
        return Ok(None);
    }
    let root = tempfile::tempdir().map_err(|_| "create limits home")?;
    let mut result = ProbeHome { root, grok: None };
    match harness {
        Harness::Codex => {
            let shared = home.join("shared/codex/auth.json");
            let native = harness
                .credential_file(home)
                .ok_or("cannot locate Codex credentials")?;
            let source = if native.metadata().is_ok_and(|info| info.is_file()) {
                native
            } else {
                shared
            };
            if let Ok(source) = source.canonicalize() {
                let destination = result.root.path().join("auth.json");
                #[cfg(unix)]
                let link = std::os::unix::fs::symlink(&source, &destination);
                #[cfg(windows)]
                let link = std::os::windows::fs::symlink_file(&source, &destination);
                link.or_else(|_| std::fs::hard_link(&source, &destination))
                    .map_err(|_| "prepare Codex limits credentials")?;
            }
            lifecycle::publish_private(
                &result.root.path().join("config.toml"),
                b"cli_auth_credentials_store = \"file\"\n",
            )?;
        }
        Harness::Grok => {
            let shared = home.join("shared/grok");
            let mut directory = std::fs::DirBuilder::new();
            directory.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                directory.mode(0o700);
            }
            directory
                .create(&shared)
                .map_err(|_| "create Grok credential directory")?;
            let lease = lifecycle::open_lock(&shared.join(".lock"), true)?;
            lease
                .try_lock()
                .map_err(|_| "lock Grok limits credentials")?;
            let user = credentials::harnesses::user_home_dir().map(|home| home.join(".grok"));
            let mut loaded = [[0; 32]; GROK_FILES.len()];
            for (index, name) in GROK_FILES.into_iter().enumerate() {
                let path = shared.join(name);
                let mut data = credential(&path)?;
                if data.is_none() && !shared.join(format!("{name}.initialized")).exists() {
                    if let Some(user) = &user {
                        data = credential(&user.join(name))?;
                    }
                    if let Some(data) = &data {
                        credentials::harnesses::atomic_write_private(&path, data)?;
                    }
                }
                if let Some(data) = data {
                    loaded[index] = Sha256::digest(&*data).into();
                    lifecycle::publish_private(&result.root.path().join(name), &data)?;
                }
            }
            result.grok = Some(GrokCredentials {
                _lease: lease,
                shared,
                loaded,
            });
        }
        _ => unreachable!(),
    }
    command.env(variable, result.root.path());
    Ok(Some(result))
}

fn child(command: &mut Command, stdin: Stdio) -> Result<Child, String> {
    command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .spawn()
        .map_err(|_| "start native limits probe".into())
}

fn kill(child: &mut Child) {
    #[cfg(unix)]
    {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(child.id() as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    #[cfg(windows)]
    {
        let _ = child.kill();
    }
    let _ = child.wait();
}

fn capture(mut command: Command, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut child = child(&mut command, Stdio::null())?;
    let mut stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .by_ref()
            .take((MAX_OUTPUT + 1) as u64)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = send.send(result);
    });
    let deadline = Instant::now() + timeout;
    let result = (|| {
        let bytes = receive
            .recv_timeout(timeout)
            .map_err(|_| format!("probe timed out after {}s", timeout.as_secs()))?
            .map_err(|_| "could not read native probe output")?;
        if bytes.len() > MAX_OUTPUT {
            return Err("native probe output exceeded capture limit".into());
        }
        loop {
            if let Some(exit) = child.try_wait().map_err(|_| "wait for native probe")? {
                if exit.success() {
                    return Ok(bytes);
                }
                return Err(format!(
                    "native probe exited with status {}",
                    exit.code().unwrap_or(-1)
                ));
            }
            if Instant::now() >= deadline {
                return Err(format!("probe timed out after {}s", timeout.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        kill(&mut child);
    }
    drop(receive);
    #[cfg(unix)]
    let _ = reader.join();
    #[cfg(windows)]
    drop(reader);
    result
}

fn rpc(
    mut command: Command,
    timeout: Duration,
    initialize: &str,
    ready: Option<&str>,
    request: &str,
    target: &str,
) -> Result<Vec<u8>, String> {
    let mut child = child(&mut command, Stdio::piped())?;
    let mut input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            match stdout
                .by_ref()
                .take((MAX_OUTPUT + 1) as u64)
                .read_until(b'\n', &mut line)
            {
                Ok(0) | Err(_) => break,
                Ok(n) if n > MAX_OUTPUT => break,
                _ => (),
            }
            if let Ok(value) = serde_json::from_slice::<Value>(&line) {
                if send.send(value).is_err() {
                    break;
                }
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let await_reply = |id: &str| -> Result<Value, String> {
        loop {
            let value = receive
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| "native limits probe did not answer")?;
            if value["id"].as_str() != Some(id) && value["id"].as_u64() != id.parse::<u64>().ok() {
                continue;
            }
            if value["error"]["message"]
                .as_str()
                .is_some_and(|msg| msg.contains("Authentication required"))
                && ready.is_none()
            {
                return Err("Grok login expired. Sign in with agentpack grok login.".into());
            }
            return value
                .get("result")
                .cloned()
                .ok_or_else(|| "native limits request failed".into());
        }
    };
    let result = (|| {
        writeln!(input, "{initialize}").map_err(|_| "send native limits request")?;
        if let Some(ready) = ready {
            writeln!(input, "{ready}").map_err(|_| "send native limits request")?;
        } else {
            await_reply("1")?;
        }
        writeln!(input, "{request}").map_err(|_| "send native limits request")?;
        serde_json::to_vec(&await_reply(target)?).map_err(|_| "invalid limits response".into())
    })();
    drop(input);
    drop(receive);
    kill(&mut child);
    #[cfg(unix)]
    let _ = reader.join();
    #[cfg(windows)]
    drop(reader);
    result
}

fn invoke(lib: &mut Handle, op: u32, fields: &[&str]) -> Result<[String; 1], String> {
    let params: Vec<_> = fields.iter().map(|field| field.as_bytes()).collect();
    let (status, [body]) = lib.invoke::<1>(op, &params, 1 << 20)?;
    if status != ap_abi::ERR_OK {
        return Err("invalid native limits fields".into());
    }
    Ok([String::from_utf8(body).map_err(|_| "invalid native limits plan")?])
}

fn window(fields: &[&str]) -> Result<Window, String> {
    let [id, label, used, remaining, duration, reset, note] = fields else {
        return Err("invalid native limit window".into());
    };
    let at = if let Some(time) = reset.strip_prefix("ms:") {
        time.parse::<i64>()
            .ok()
            .and_then(DateTime::from_timestamp_millis)
            .map(|at| at.fixed_offset())
    } else {
        DateTime::parse_from_rfc3339(reset).ok()
    };
    Ok(Window {
        id: (*id).into(),
        label: (*label).into(),
        used_percent: used.parse().ok(),
        remaining_percent: remaining.parse().ok(),
        duration_seconds: duration.parse().ok(),
        reset_at: at.map(|at| at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
        reset_text: (*note).into(),
    })
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn number(value: &Value) -> String {
    value
        .as_number()
        .map_or_else(String::new, ToString::to_string)
}
fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn decode(harness: Harness, bytes: &[u8], snapshot: &mut Snapshot) -> Result<Vec<Window>, String> {
    let mut lib = libraries::load_pinned(harness.lib_name())?.allocate()?;
    let mut windows = Vec::new();
    let mut add = |fields: &[&str]| -> Result<(), String> {
        let params: Vec<_> = fields.iter().map(|field| field.as_bytes()).collect();
        let (status, [body]) = lib.invoke::<1>(20, &params, 1 << 20)?;
        if status == ap_abi::ERR_UNSUPPORTED {
            return Ok(());
        }
        if status != ap_abi::ERR_OK {
            return Err("native limits parser failed".into());
        }
        let body = std::str::from_utf8(&body).map_err(|_| "invalid native limits plan")?;
        let fields: Vec<_> = body
            .strip_prefix("plan\0")
            .ok_or("invalid native limits plan")?
            .split('\0')
            .collect();
        windows.push(window(&fields)?);
        Ok(())
    };
    if harness == Harness::Claude {
        for line in String::from_utf8_lossy(bytes).lines() {
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                add(&[line])?;
                continue;
            };
            let limits = &event["usage_report"]["rate_limits"]["limits"];
            if array(limits).next().is_some() {
                return array(limits).map(claude).collect();
            }
            // A CLI from before the report writes the same as text.
            if event["type"] == "result" {
                for line in text(&event["result"]).lines() {
                    add(&[&without_day(line)])?;
                }
            }
        }
        return Ok(windows);
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| match harness {
        Harness::Cursor => "Unexpected Cursor usage response",
        Harness::Grok => "unexpected billing response",
        Harness::Omp => "parse OMP usage: invalid JSON",
        Harness::Codex => "unexpected rate-limit response: invalid JSON",
        _ => "unexpected usage response: invalid JSON",
    })?;
    match harness {
        Harness::Agy => {
            let status = text(&value["status"]);
            if status != "SUCCESS" {
                return Err("agy usage report did not succeed".into());
            }
            for group in array(&value["command"]["data"]["groups"]) {
                for bucket in array(&group["buckets"]) {
                    add(&[
                        text(&group["name"]),
                        text(&bucket["id"]),
                        text(&bucket["name"]),
                        &number(&bucket["remaining_fraction"]),
                        text(&bucket["reset_time"]),
                    ])?;
                }
            }
        }
        Harness::Grok => {
            if value.is_null() {
                return Err("unexpected billing response".into());
            }
            let config = &value["config"];
            add(&[
                &number(&config["creditUsagePercent"]),
                text(&config["currentPeriod"]["end"]),
                text(&config["billingPeriodEnd"]),
            ])?;
            if !windows.is_empty() {
                snapshot.plan = text(&value["subscription_tier"]).into();
            }
        }
        Harness::OpenCode => {
            let meters = &value["data"]["go"];
            if !meters.is_null() {
                for name in ["rolling", "weekly", "monthly"] {
                    add(&[
                        name,
                        &meters[name]["percent"]
                            .as_f64()
                            .unwrap_or_default()
                            .to_string(),
                        &meters[name]["resetsAt"]
                            .as_f64()
                            .unwrap_or_default()
                            .to_string(),
                    ])?;
                }
            }
        }
        Harness::Cursor => {
            if value["enabled"] == true {
                let plan = &value["planUsage"];
                let spend = &value["spendLimitUsage"];
                let reset = value["billingCycleEnd"]
                    .as_i64()
                    .or_else(|| text(&value["billingCycleEnd"]).parse().ok())
                    .map_or_else(String::new, |n| n.to_string());
                add(&[
                    "included",
                    &number(&plan["totalPercentUsed"]),
                    &number(&plan["limit"]),
                    &number(&plan["remaining"]),
                    &reset,
                ])?;
                for (id, field) in [("auto", "autoPercentUsed"), ("api", "apiPercentUsed")] {
                    add(&[id, &number(&plan[field]), "", "", &reset])?;
                }
                add(&[
                    "on-demand",
                    "",
                    &number(&spend["individualLimit"]),
                    &number(&spend["individualRemaining"]),
                    &reset,
                ])?;
            }
        }
        Harness::Omp => {
            for (index, report) in array(&value["reports"]).enumerate() {
                let index = (index + 1).to_string();
                for limit in array(&report["limits"]) {
                    let amount = &limit["amount"];
                    let time = &limit["window"];
                    add(&[
                        text(&report["provider"]),
                        &index,
                        text(&limit["id"]),
                        text(&limit["label"]),
                        &number(&amount["usedFraction"]),
                        &number(&amount["remainingFraction"]),
                        &number(&amount["used"]),
                        &number(&amount["limit"]),
                        text(&amount["unit"]),
                        &number(&amount["remaining"]),
                        &number(&time["durationMs"]),
                        &number(&time["resetsAt"]),
                    ])?;
                }
            }
        }
        Harness::Codex => return codex(&mut lib, &value, snapshot),
        Harness::Claude => unreachable!(),
    }
    Ok(windows)
}

/// Claude's main week also names its day, "day 1 of 7", which the text parser does not know.
fn without_day(line: &str) -> String {
    line.split(" · ").filter(|part| !part.starts_with("day ")).collect::<Vec<_>>().join(" · ")
}

/// One limit of Claude's usage report, named as its text report names it.
fn claude(limit: &Value) -> Result<Window, String> {
    let model = text(&limit["scope"]["model"]["display_name"]);
    let (label, duration) = match text(&limit["kind"]) {
        "weekly_all" => ("Current week (all models)".to_owned(), "604800"),
        _ if text(&limit["group"]) == "weekly" => (format!("Current week ({model})"), "604800"),
        _ => ("Current session".to_owned(), "18000"),
    };
    let id = label.to_lowercase().replace(['(', ')'], "").replace(' ', "-");
    let used = limit["percent"].as_f64().unwrap_or_default().clamp(0., 100.);
    window(&[&id, &label, &used.to_string(), &(100. - used).to_string(), duration, text(&limit["resets_at"]), ""])
}

fn codex(lib: &mut Handle, value: &Value, snapshot: &mut Snapshot) -> Result<Vec<Window>, String> {
    let resets = &value["rateLimitResetCredits"];
    snapshot.free_resets = resets["availableCount"].as_u64().filter(|count| *count > 0);
    snapshot.free_resets_until = array(&resets["credits"])
        .filter(|credit| credit["status"] == "available")
        .filter_map(|credit| credit["expiresAt"].as_i64())
        .min()
        .and_then(|at| DateTime::from_timestamp(at, 0))
        .map(|at| at.to_rfc3339_opts(SecondsFormat::AutoSi, true));
    let mut buckets = Vec::new();
    let singleton = &value["rateLimits"];
    if !singleton.is_null() {
        buckets.push(("codex", singleton));
    }
    if let Some(map) = value["rateLimitsByLimitId"].as_object() {
        buckets.extend(map.iter().map(|(key, value)| (key.as_str(), value)));
    }
    let mut input = vec![(!singleton.is_null()).to_string()];
    for (key, value) in &buckets {
        input.extend([(*key).to_owned(), text(&value["planType"]).to_owned()]);
        for slot in ["primary", "secondary"] {
            let window = &value[slot];
            input.extend([
                if window.is_null() {
                    String::new()
                } else {
                    window["usedPercent"]
                        .as_f64()
                        .unwrap_or_default()
                        .to_string()
                },
                number(&window["windowDurationMins"]),
                number(&window["resetsAt"]),
            ]);
        }
    }
    let refs = input.iter().map(String::as_str).collect::<Vec<_>>();
    let [reply] = invoke(lib, 11, &refs)?;
    let mut parts = reply.split('\0');
    if parts.next() != Some("plan") {
        return Err("invalid Codex limits plan".into());
    }
    let buckets_at = |index: &str| -> Result<(&str, &Value), String> {
        index
            .parse::<usize>()
            .ok()
            .and_then(|i| buckets.get(i).copied())
            .ok_or_else(|| "invalid Codex limits bucket".into())
    };
    let plan = parts.next().ok_or("invalid Codex plan type")?;
    if !plan.is_empty() {
        snapshot.plan = text(&buckets_at(plan)?.1["planType"]).into();
    }
    let parts: Vec<_> = parts.collect();
    let (windows, rest) = parts.as_chunks::<7>();
    if !rest.is_empty() {
        return Err("invalid Codex window plan".into());
    }
    windows
        .iter()
        .map(|[index, slot, unit, used, remaining, duration, reset]| {
            let (key, bucket) = buckets_at(index)?;
            let name = bucket["limitName"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(key);
            let reset = reset
                .parse::<i64>()
                .ok()
                .and_then(|s| DateTime::from_timestamp(s, 0))
                .map_or_else(String::new, |at| {
                    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
                });
            window(&[
                &format!("{key}/{slot}"),
                &format!("{name} {unit}"),
                used,
                remaining,
                duration,
                &reset,
                "",
            ])
        })
        .collect()
}

fn connection(home: &Path) -> Result<Handle, String> {
    state::bootstrap::open(home, &libraries::load_pinned("db")?)
}

fn collected(db: &mut Handle) -> Result<Option<i64>, String> {
    let mut at = None;
    bound_rows(db, DB_PREPARE, b"SELECT min(collected_at) FROM limits WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) HAVING count(*)>0", &[], 1, |row| {
        at = Some(take_integer(row)?);
        Ok(())
    })?;
    Ok(at)
}

fn current(db: &mut Handle) -> Result<Value, String> {
    let snapshots = rows(db, "SELECT snapshot FROM limits WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) ORDER BY rowid", &[], 1, |row| {
        serde_json::from_str::<Value>(&db_string(row)?).map_err(|_| "invalid saved limits".into())
    })?;
    Ok(if snapshots.is_empty() {
        Value::Null
    } else {
        json!(snapshots)
    })
}

fn save(db: &mut Handle, snapshots: &[Snapshot], at: i64, all: bool) -> Result<(), Failure> {
    transaction(db, true, |db| {
        let mut action = || -> Result<(), String> {
            let node = text_param(&local(db)?);
            let hour = at / 3_600_000 * 3600;
            if all {
                execute(db, DB_EXEC, &[b"DELETE FROM limits WHERE node_id=?", &node])?;
            }
            for snapshot in snapshots {
                let harness = text_param(snapshot.harness);
                let payload =
                    serde_json::to_string(snapshot).map_err(|_| "encode limit snapshot")?;
                execute(db, DB_EXEC, &[b"INSERT INTO limits(node_id,harness,snapshot,collected_at) VALUES (?,?,?,?)
                    ON CONFLICT(node_id,harness) DO UPDATE SET snapshot=excluded.snapshot,collected_at=excluded.collected_at",
                    &node,&harness,&text_param(&payload),&integer(at)])?;
                for window in snapshot.windows.iter().flatten() {
                    let Some(used) = window
                        .used_percent
                        .or_else(|| window.remaining_percent.map(|n| 100. - n))
                    else {
                        continue;
                    };
                    let reset = window
                        .reset_at
                        .as_deref()
                        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                        .map_or(0, |time| time.timestamp());
                    let mut float = [2u8; 9];
                    float[1..].copy_from_slice(&used.to_le_bytes());
                    execute(db, DB_EXEC, &[b"INSERT INTO limit_samples(hour,node_id,harness,window_id,used_percent,reset_at) VALUES (?,?,?,?,?,?)
                        ON CONFLICT(hour,node_id,harness,window_id) DO UPDATE SET used_percent=excluded.used_percent,reset_at=excluded.reset_at",
                        &integer(hour),&node,&harness,&text_param(&window.id),&float,&integer(reset)])?;
                }
            }
            execute(
                db,
                DB_EXEC,
                &[
                    b"DELETE FROM limit_samples WHERE node_id=? AND hour<?",
                    &node,
                    &integer(at / 1000 - 7 * 24 * 3600),
                ],
            )?;
            Ok(())
        };
        action().map_err(|_| (500, "could not persist limits"))
    })
}

fn collect(control: &Control, home: &Path, max_age: i64, logs: &Runtime) -> Result<Value, String> {
    let _guard = control.collecting.lock().unwrap();
    let mut db = connection(home)?;
    let at = state::now_ms()?;
    if collected(&mut db)?.is_some_and(|last| at.saturating_sub(last) < max_age) {
        return current(&mut db);
    }
    let snapshots = std::thread::scope(|scope| {
        let probes = ALL_HARNESSES.map(|harness| scope.spawn(move || attempt(harness, home, logs)));
        probes
            .into_iter()
            .map(|probe| probe.join().unwrap())
            .collect::<Vec<_>>()
    });
    if let Err((_, message)) = save(&mut db, &snapshots, at, true) {
        replication::failure(logs, "gateway.limits_refresh", message);
    }
    Ok(json!(snapshots))
}

pub(super) fn schedule(g: &mut Gateway, local: &str, requested: &str) {
    if PASSIVE || (!requested.is_empty() && requested != local) {
        return;
    }
    let at = match collected(g.db) {
        Ok(at) => at,
        Err(err) => return g.logs.hook.fail_msg(&err),
    };
    if at.is_some_and(|last| state::now_ms().is_ok_and(|at| at.saturating_sub(last) < STALE)) {
        return;
    }
    let control = g.usage_limits.clone();
    if control.refreshing.swap(true, Ordering::AcqRel) {
        return;
    }
    let home = g.archive.home.to_owned();
    let logs = g.logs.hook.logs();
    std::thread::spawn(move || {
        // The state poller announces committed changes to the limits table.
        if let Err(err) = collect(&control, &home, STALE, &logs) {
            replication::failure(&logs, "gateway.limits_refresh", &err);
        }
        control.refreshing.store(false, Ordering::Release);
    });
}

pub(in crate::gateway) fn refresh(g: &mut Gateway, request: Request, call: &Call) {
    if PASSIVE && call.arg("explicit") != Some("1") {
        let result = current(g.db).map(reply).map_err(|_| NO_STATE);
        return call.finish(request, result);
    }
    let control = g.usage_limits.clone();
    let home = g.archive.home.to_owned();
    let logs = g.logs.hook.logs();
    let clients = g.limits_clients.clone();
    if clients.fetch_add(1, Ordering::AcqRel) >= 8 {
        clients.fetch_sub(1, Ordering::AcqRel);
        return call.finish(request, Err((503, "limits refresh is busy")));
    }
    std::thread::spawn(move || {
        let response = match collect(&control, &home, MANUAL, &logs) {
            Ok(snapshots) => reply(snapshots),
            Err(err) => {
                replication::failure(&logs, "gateway.limits_refresh", &err);
                error(NO_STATE.0, NO_STATE.1)
            }
        };
        http::respond(request, response);
        clients.fetch_sub(1, Ordering::AcqRel);
    });
}

fn reply(snapshots: Value) -> Reply {
    json_response(format!("{}\n", json!({"limits":snapshots})))
}

pub(in crate::gateway) fn after_turns(
    home: std::path::PathBuf,
    control: Control,
    stop: Arc<AtomicBool>,
    logs: Arc<Runtime>,
) {
    if PASSIVE {
        return;
    }
    std::thread::spawn(move || {
        let mut db = match connection(&home) {
            Ok(db) => db,
            Err(err) => return replication::failure(&logs, "gateway.limits_after_turn", &err),
        };
        let mut turns = None;
        while !stop.load(Ordering::Acquire) {
            let result = state::now_ms().and_then(|at| {
                update_turns(&mut db, &mut turns, &control, at, |harness| {
                    attempt(harness, &home, &logs)
                })
            });
            let result = result.and_then(|()| {
                let last = collected(&mut db)?.unwrap_or(i64::MAX);
                if state::now_ms()?.saturating_sub(last) >= IDLE {
                    collect(&control, &home, IDLE, &logs)?;
                }
                Ok(())
            });
            if let Err(err) = result {
                replication::failure(&logs, "gateway.limits_after_turn", &err);
            }
            std::thread::park_timeout(Duration::from_secs(60));
        }
    });
}

fn update_turns(
    db: &mut Handle,
    observed: &mut Option<HashMap<String, i64>>,
    control: &Control,
    at: i64,
    mut probe: impl FnMut(Harness) -> Snapshot,
) -> Result<(), String> {
    // A turn seen during the five minute gate remains eligible after the gate opens.
    let first = observed.is_none();
    let observed = observed.get_or_insert_with(HashMap::new);
    let changes = rows(db, "SELECT s.harness,sum(s.turns),coalesce(max(l.collected_at),0) FROM sessions s
        LEFT JOIN limits l ON l.node_id=s.node_id AND l.harness=s.harness
        WHERE s.node_id=(SELECT node_id FROM local_node WHERE id=1) AND s.turns>0 GROUP BY s.harness",
        &[], 3, |row| Ok((db_string(row)?,take_integer(row)?,take_integer(row)?)))?;
    for (name, turns, last) in changes {
        if first {
            observed.insert(name, turns);
            continue;
        }
        if observed.get(&name) == Some(&turns) || at.saturating_sub(last) < TURN_GATE {
            continue;
        }
        let Some(harness) = Harness::from_name(&name) else {
            continue;
        };
        let _guard = control.collecting.lock().unwrap();
        let refreshed = integer_query(db,b"SELECT collected_at FROM limits WHERE harness=? AND node_id=(SELECT node_id FROM local_node WHERE id=1)",&[&text_param(&name)])?;
        if refreshed.is_some_and(|last| at.saturating_sub(last) < TURN_GATE) {
            continue;
        }
        let snapshot = probe(harness);
        save(db, &[snapshot], state::now_ms()?, false).map_err(|(_, msg)| msg)?;
        observed.insert(name, turns);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn limits_after_turn_keeps_changes_during_the_probe_gate() {
    let Some(db) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(Path::new(&db), "libap_db").unwrap();
    let mut db = state::bootstrap::open(home.path(), &lib).unwrap();
    let control = Control::default();
    let mut observed = None;
    let at = state::now_ms().unwrap();
    execute(
        &mut db,
        DB_EXEC,
        &[b"INSERT INTO sessions(id,directory,harness,turns,node_id)
        SELECT 'chat','/test','codex',1,node_id FROM local_node"],
    )
    .unwrap();
    let mut hits = 0;
    let mut pass = |db: &mut Handle, at: i64| {
        update_turns(db, &mut observed, &control, at, |harness| {
            assert_eq!(harness, Harness::Codex);
            hits += 1;
            Snapshot {
                harness: "codex",
                state: "available",
                source: "fixture",
                observed_at: DateTime::from_timestamp_millis(at).unwrap(),
                plan: String::new(),
                error: String::new(),
                windows: Some(vec![Window {
                    id: "test".into(),
                    label: "Test".into(),
                    used_percent: Some(50.),
                    remaining_percent: Some(50.),
                    duration_seconds: None,
                    reset_at: None,
                    reset_text: String::new(),
                }]),
                free_resets: None,
                free_resets_until: None,
            }
        })
        .unwrap();
        hits
    };
    assert_eq!(pass(&mut db, at), 0);
    execute(&mut db,DB_EXEC,&[b"INSERT INTO limits(node_id,harness,snapshot,collected_at) SELECT node_id,'codex','{}',? FROM local_node",&integer(at)]).unwrap();
    execute(
        &mut db,
        DB_EXEC,
        &[b"UPDATE sessions SET turns=2 WHERE id='chat'"],
    )
    .unwrap();
    assert_eq!(pass(&mut db, at + TURN_GATE - 1), 0);
    assert_eq!(pass(&mut db, at + TURN_GATE), 1);
    assert_eq!(pass(&mut db, at + TURN_GATE + 1), 1);
    assert_eq!(
        integer_query(&mut db, b"SELECT count(*) FROM limit_samples", &[]).unwrap(),
        Some(1)
    );
}

#[cfg(test)]
#[test]
fn claude_reports_the_main_week_beside_a_model_with_exact_resets() {
    let week = |kind: &str, percent: f64, model: Value| json!({"kind":kind,"group":"weekly","percent":percent,"resets_at":"2026-12-30T07:00:00+00:00","scope":model});
    let limits = json!([{"kind":"session","group":"session","percent":20,"resets_at":null}, week("weekly_all", 40., Value::Null), week("weekly_scoped", 6.5, json!({"model":{"display_name":"Fable"}}))]);
    let windows: Vec<_> = array(&limits).map(|limit| claude(limit).unwrap()).collect();
    assert_eq!(windows.iter().map(|window| (window.id.as_str(), window.remaining_percent)).collect::<Vec<_>>(),
        [("current-session", Some(80.)), ("current-week-all-models", Some(60.)), ("current-week-fable", Some(93.5))]);
    assert_eq!(windows[1].reset_at.as_deref(), Some("2026-12-30T07:00:00Z"));
    assert_eq!(without_day("Current week (all models): 9% used · day 1 of 7 · resets Dec 30, 9am"), "Current week (all models): 9% used · resets Dec 30, 9am");
}
