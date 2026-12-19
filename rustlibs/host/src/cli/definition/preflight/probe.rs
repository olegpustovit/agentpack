mod claude;
mod codex;
mod opencode;

use super::{Options, executable_identity, finding, inspect, remedy, write_report};
use crate::cli::definition::{
    Failure, Invocation, Roots, home, mode_component, package::Staging, receipts, state_dir,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) fn observe(
    inv: &Invocation,
    roots: &Roots,
    options: Options<'_>,
    report: &Value,
) -> Result<(), Failure> {
    let state = state_dir(&home()?, &roots.definition);
    let component = mode_component(report["mode"].as_str().unwrap());
    let stage = Staging::read(&state, &component).map_err(operational)?;
    let config = stage
        .harness_root(&state, &component, options.target)
        .map_err(operational)?;
    let _codex = if options.target == "codex" {
        crate::launch::codex::generation::lease_for_observation(
            &roots.definition,
            report["mode"].as_str().unwrap(),
            &stage.generation,
            &config,
        )
        .map_err(operational)?
    } else {
        None
    };
    let executable = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["code"] == "BINARY_FOUND")
        .and_then(|item| item["source"].as_str())
        .ok_or_else(|| operational("native executable is unavailable"))?;
    if report["expected_target"]["executable_identity"]
        .as_str()
        .is_none_or(str::is_empty)
    {
        return Err(operational("native executable identity is unavailable"));
    }
    let (verified, plan_ready) = inspect(roots, options)?;
    if !plan_ready
        || !same_inputs(report, &verified)
        || config
            != Staging::read(&state, &component)
                .map_err(operational)?
                .harness_root(&state, &component, options.target)
                .map_err(operational)?
    {
        return Err(operational(
            "environment inputs changed before native observation",
        ));
    }
    let root = state_dir(&home()?, &roots.workspace);
    let diagnostics = root.join("probe-diagnostics");
    private_directory(&diagnostics).map_err(operational)?;
    let temporary = tempfile::tempdir_in(&diagnostics).map_err(operational)?;
    let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now());
    let id = format!(
        "{}-{}",
        options.target,
        now.timestamp_nanos_opt().unwrap_or_default()
    );
    let evidence = diagnostics.join(&id);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&evidence)
        .map_err(operational)?;
    let mut probe = Probe {
        executable: Path::new(executable),
        workspace: &roots.workspace,
        diagnostic_home: temporary.path(),
        evidence,
        config_home: None,
        receipt: json!({
            "schema_version": 1, "phase": "probe", "receipt_id": id,
            "source_id": report["source_identity"], "lock_digest": report["lock_digest"],
            "workspace_digest": report["workspace_digest"], "generation_id": report["generation_id"],
            "policy_digest": report["policy_digest"], "mode": report["mode"],
            "target": report["expected_target"], "created_at": now,
            "coverage": [], "properties": [], "findings": [], "diagnostic_refs": [],
            "effects": {"model_calls": false, "network": "not_measured", "write_scope": "managed_diagnostic_home; native_other_effects_unmeasured"},
            "termination": {"status": "completed", "native_exit_code": 0},
        }),
    };
    match options.target {
        "claude" => claude::observe(&mut probe, &config, report),
        "codex" => codex::observe(&mut probe, &config, report),
        "opencode" => opencode::observe(&mut probe, &config, report),
        _ => unreachable!("unregistered native probe"),
    }
    .map_err(operational)?;
    let (after, plan_ready) = inspect(roots, options)?;
    if !plan_ready
        || !same_inputs(report, &after)
        || after["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["severity"] == "error")
    {
        probe.receipt["overall_status"] = "error".into();
        probe.receipt["termination"]["status"] = "failed".into();
        let mut item = finding(
            "INPUTS_CHANGED",
            "error",
            "environment inputs changed during native observation",
            "unknown",
        );
        remedy(&mut item, "restore and probe again");
        push(&mut probe.receipt, "findings", item);
    }
    let receipts_dir = root.join("probe-receipts");
    private_directory(&receipts_dir).map_err(|error| Failure::command(1, error))?;
    let path = receipts_dir.join(format!("{id}.json"));
    let serialized = receipts::json_text(&probe.receipt, true)?;
    write_new(&path, serialized.as_bytes()).map_err(|error| Failure::command(1, error))?;
    let receipt = probe.receipt;
    let status = receipt["overall_status"].as_str().unwrap();
    let field = |key| receipt["target"][key].as_str().unwrap_or_default();
    if inv.flag("json") == "true" {
        write_report(&receipt)?;
    } else if inv.global("quiet") != "true" {
        println!("probe status={status} receipt={}", path.display());
        println!(
            "target\t{}\tversion={}",
            field("adapter"),
            field("native_version")
        );
        for note in receipt["coverage"].as_array().unwrap() {
            let get = |key| note[key].as_str().unwrap_or_default();
            println!(
                "coverage\t{}\t{}\t{}",
                get("category"),
                get("completeness"),
                get("reason")
            );
        }
        for item in receipt["findings"].as_array().unwrap() {
            let get = |key| item[key].as_str().unwrap_or_default();
            println!("{}\t{}\t{}", get("severity"), get("code"), get("message"));
        }
    }
    match status {
        "ready" | "ready_with_warnings" => Ok(()),
        "violated" => Err(Failure::command(3, "probe policy violated")),
        "unknown" => Err(Failure::command(4, "probe observation unknown")),
        "error" => Err(Failure::command(5, "probe operational failure")),
        _ => Err(Failure::command(1, "probe failed")),
    }
}

fn operational(error: impl ToString) -> Failure {
    Failure::command(5, error.to_string())
}

fn same_inputs(initial: &Value, current: &Value) -> bool {
    [
        "source_identity",
        "lock_digest",
        "workspace_digest",
        "generation_id",
        "policy_digest",
        "expected_target",
    ]
    .into_iter()
    .all(|key| initial[key] == current[key])
}

fn private_directory(path: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path)
        .map_err(|error| error.to_string())?;
    let info = path.symlink_metadata().map_err(|error| error.to_string())?;
    if !info.is_dir()
        || info.uid() != rustix::process::geteuid().as_raw()
        || info.mode() & 0o077 != 0
    {
        return Err(format!(
            "probe storage {} must be a private managed directory",
            path.display()
        ));
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut output = tempfile::NamedTempFile::new_in(path.parent().unwrap())
        .map_err(|error| error.to_string())?;
    output
        .write_all(bytes)
        .and_then(|()| output.as_file().sync_all())
        .map_err(|error| error.to_string())?;
    output
        .persist_noclobber(path)
        .map_err(|error| error.error.to_string())?;
    Ok(())
}

fn packaged_names(plan: &Value) -> [Vec<String>; 3] {
    let mut names = std::array::from_fn(|_| Vec::new());
    for artifact in plan["artifacts"].as_array().into_iter().flatten() {
        if matches!(artifact["module"].as_str(), Some("user" | "project")) {
            continue;
        }
        let Some(name) = artifact["name"].as_str() else {
            continue;
        };
        for (index, kind) in ["skill", "command", "agent"].into_iter().enumerate() {
            if artifact["kind"] == kind
                || artifact["kind"] == "skill" && artifact["properties"]["source_kind"] == kind
            {
                names[index].push(name.to_owned());
            }
        }
    }
    names
}

fn push(receipt: &mut Value, key: &str, value: Value) {
    receipt[key].as_array_mut().unwrap().push(value);
}

struct Probe<'a> {
    executable: &'a Path,
    workspace: &'a Path,
    diagnostic_home: &'a Path,
    evidence: PathBuf,
    config_home: Option<(&'static str, PathBuf)>,
    receipt: Value,
}

impl Probe<'_> {
    fn command(&self, args: &[&str], timeout: u64) -> Result<Output, String> {
        let directory = self.diagnostic_home;
        let mut command = Command::new(self.executable);
        command
            .args(args)
            .current_dir(self.workspace)
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default())
            .env("HOME", directory)
            .env("CLAUDE_CONFIG_DIR", directory.join("claude"))
            .env("XDG_CONFIG_HOME", directory.join("config"))
            .env("XDG_DATA_HOME", directory.join("data"))
            .env("XDG_CACHE_HOME", directory.join("cache"))
            .env("XDG_STATE_HOME", directory.join("state"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some((variable, config)) = &self.config_home {
            command.env(variable, config);
        }
        capture(command, Duration::from_secs(timeout))
    }

    fn evidence(&mut self, phase: &str, output: &Output) -> Result<(PathBuf, String), String> {
        let path = self.evidence.join(format!("{phase}.json"));
        write_new(&path, receipts::json_text(output, false)?.as_bytes())?;
        let digest = executable_identity(&path).map_err(|error| error.to_string())?;
        push(&mut self.receipt, "diagnostic_refs", json!(path));
        Ok((path, digest))
    }

    fn coverage(&mut self, scope: &str, category: &str, completeness: &str, reason: &str) {
        let mut note = json!({"scope": scope, "category": category, "completeness": completeness});
        if !reason.is_empty() {
            note["reason"] = reason.into();
        }
        push(&mut self.receipt, "coverage", note);
    }

    fn finding(&mut self, code: &str, severity: &str, message: &str, evidence: &str, fix: &str) {
        let mut item = finding(code, severity, message, evidence);
        item["target"] = self.receipt["target"]["adapter"].clone();
        if code == "OBSERVATION_UNAVAILABLE" {
            item["consequence"] = "The required native evidence is unavailable or changed.".into();
            item["property"] = "evidence".into();
        }
        if !fix.is_empty() {
            remedy(&mut item, fix);
        }
        push(&mut self.receipt, "findings", item);
    }

    fn property(
        &mut self,
        scope: &str,
        category: &str,
        id: &str,
        key: &str,
        value: Value,
        method: &str,
        evidence: &(PathBuf, String),
    ) {
        let mut item = json!({"scope": scope, "category": category, "property": key, "value": value,
            "evidence": "observed", "method": method, "evidence_ref": evidence.0, "evidence_digest": evidence.1});
        if !id.is_empty() {
            item["artifact_id"] = id.into();
        }
        push(&mut self.receipt, "properties", item);
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Output {
    stdout: String,
    stderr: String,
    exit_code: i32,
    timed_out: bool,
    canceled: bool,
    truncated: bool,
    duration: u64,
}

impl Output {
    fn failure(&self, seconds: u64) -> String {
        if self.timed_out {
            format!("probe timed out after {seconds}s")
        } else if self.truncated {
            "native probe output exceeded capture limit".into()
        } else {
            format!("native probe exited with status {}", self.exit_code)
        }
    }
    fn succeeded(&self) -> bool {
        self.exit_code == 0 && !self.timed_out && !self.truncated
    }
}

const CAPTURE_STDOUT: usize = 256 << 10;

fn capture(mut command: Command, timeout: Duration) -> Result<Output, String> {
    use rustix::fs::{OFlags, fcntl_setfl};

    const STDOUT: usize = CAPTURE_STDOUT;
    const STDERR: usize = 64 << 10;
    let start = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|error| format!("start native probe: {error}"))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = (|| -> io::Result<Option<i32>> {
        fcntl_setfl(&stdout, OFlags::NONBLOCK)?;
        fcntl_setfl(&stderr, OFlags::NONBLOCK)?;
        loop {
            let out_read = read_available(&mut stdout, &mut out, STDOUT)?;
            let err_read = read_available(&mut stderr, &mut err, STDERR)?;
            if out.len() > STDOUT || err.len() > STDERR {
                return Ok(None);
            }
            // Until both pipes close, retain the leader's PID to signal the entire group on timeout.
            if out_read == Some(0) && err_read == Some(0) {
                if let Some(status) = child.try_wait()? {
                    return Ok(Some(status.code().unwrap_or(-1)));
                }
            }
            if start.elapsed() >= timeout {
                return Ok(None);
            }
            if out_read.unwrap_or(0) == 0 && err_read.unwrap_or(0) == 0 {
                thread::sleep(Duration::from_millis(5));
            }
        }
    })();
    if !matches!(result, Ok(Some(_))) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(child.id() as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
        let _ = child.wait();
    }
    let status = result.map_err(|error| format!("read native probe output: {error}"))?;
    let truncated = out.len() > STDOUT || err.len() > STDERR;
    Ok(Output {
        stdout: bounded_text(&out, STDOUT),
        stderr: bounded_text(&err, STDERR),
        exit_code: status.unwrap_or(-1),
        timed_out: status.is_none() && !truncated,
        canceled: false,
        truncated,
        duration: start.elapsed().as_nanos().try_into().unwrap_or(u64::MAX),
    })
}

fn read_available(
    pipe: &mut impl Read,
    bytes: &mut Vec<u8>,
    limit: usize,
) -> io::Result<Option<usize>> {
    let mut buffer = [0; 8192];
    let count = buffer.len().min(limit + 1 - bytes.len());
    match pipe.read(&mut buffer[..count]) {
        Ok(size) => {
            bytes.extend_from_slice(&buffer[..size]);
            Ok(Some(size))
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn bounded_text(bytes: &[u8], limit: usize) -> String {
    let mut output = String::from_utf8_lossy(&bytes[..bytes.len().min(limit)]).into_owned();
    output.truncate(output.floor_char_boundary(limit));
    output
}
