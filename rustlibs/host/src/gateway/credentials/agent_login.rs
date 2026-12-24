//! Hidden login terminals for agent sign-ins (GET/POST/DELETE /api/agents/*).
//! Uses WP05 PTY runtime (worker::os::Pty) and vte for ANSI stripping.
//! Never logs login links, codes, or pasted text.

use super::agent_sync::{
    read_local_agent_sign_in, share_completed_login, shared_sign_ins, stop_sharing_agent_credential,
    SignInRevision,
};
use super::harnesses::{AccountInfo, HarnessKind, LoginFlow, ALL_HARNESSES};
use super::vault_fence::vault_authority_staged;
use crate::gateway::{self, http::Call, worker::os::Pty, Failure, Gateway, Reply, Request};
use crate::state::obs::{runtime::Runtime, Event};
use chrono::{DateTime, Utc};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const LOGIN_ROWS: u16 = 50;
const LOGIN_COLS: u16 = 1000;
const LOGIN_LINK_TIMEOUT: Duration = Duration::from_secs(30);
const LOGIN_LIFETIME: Duration = Duration::from_secs(15 * 60);
const LOGIN_OUTPUT_LIMIT: usize = 256 << 10;
const AGENT_ACCOUNTS_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Serialize)]
pub(crate) struct AgentAccountRow {
    #[serde(flatten)]
    pub(crate) account: AccountInfo,
    pub(crate) harness: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) check_required: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct LoginStep {
    pub(crate) id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) input: String,
    pub(crate) state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) vault: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<String>,
}

struct AttemptState {
    raw: Vec<u8>,
    answered: Vec<bool>,
    pasted: Vec<String>,
    step: LoginStep,
    found: bool,
    done: bool,
    cancelled: bool,
    timed_out: bool,
}

pub(crate) struct LoginAttempt {
    pty: Mutex<Option<Pty>>,
    state: Mutex<AttemptState>,
    cond: Condvar,
    verified: AtomicBool,
    code_pattern: Option<Regex>,
    answers: Vec<super::harnesses::LoginAnswer>,
    private_output: bool,
    harness: HarnessKind,
}

impl LoginAttempt {
    pub(crate) fn start(
        flow: LoginFlow,
        agentpack_home: std::path::PathBuf,
        logs: Arc<Runtime>,
    ) -> Result<Arc<Self>, String> {
        let credential_path = super::owns_agent_credentials(&agentpack_home)
            .then(|| flow.harness.credential_file(&agentpack_home))
            .flatten();
        let before = credential_path.as_deref().and_then(|path| {
            let (credential, readable) = read_local_agent_sign_in(path).ok()?;
            readable.then(|| credential.digest())
        });
        let mut cmd = Command::new(&flow.executable);
        cmd.args(&flow.args);
        for (k, v) in &flow.env {
            cmd.env(k, v);
        }
        if let Some(dir) = &flow.cwd {
            cmd.current_dir(dir);
        }
        let (pty, mut child, mut reader) = match Pty::start(cmd, LOGIN_ROWS, LOGIN_COLS, false) {
            Ok(started) => started,
            Err(e) => {
                if let Some(dir) = &flow.isolated_home {
                    let _ = std::fs::remove_dir_all(dir);
                }
                return Err(e.to_string());
            }
        };
        let id = format!("login-{}", super::secrets::random_base32_text()?);
        let expires = DateTime::<Utc>::from(SystemTime::now() + LOGIN_LIFETIME).to_rfc3339();
        let attempt = Arc::new(Self {
            pty: Mutex::new(Some(pty)),
            state: Mutex::new(AttemptState {
                raw: Vec::new(),
                answered: vec![false; flow.answers.len()],
                pasted: Vec::new(),
                step: LoginStep {
                    id,
                    url: String::new(),
                    code: String::new(),
                    input: flow.input.clone(),
                    state: "waiting".into(),
                    error: String::new(),
                    vault: None,
                    expires_at: Some(expires),
                },
                found: false,
                done: false,
                cancelled: false,
                timed_out: false,
            }),
            cond: Condvar::new(),
            verified: AtomicBool::new(false),
            code_pattern: flow.code_pattern,
            answers: flow.answers,
            private_output: flow.private_output,
            harness: flow.harness,
        });
        let runner = Arc::clone(&attempt);
        let isolated = flow.isolated_home;
        let deadline = Instant::now() + LOGIN_LIFETIME;
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut exit_code: Option<i32> = None;
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => runner.observe(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if let Ok(Some(code)) = child.status() {
                            exit_code = Some(code);
                            break;
                        }
                        if Instant::now() >= deadline {
                            {
                                let mut st = runner.state.lock().unwrap();
                                st.timed_out = true;
                            }
                            runner.stop_pty();
                            break;
                        }
                        if runner.state.lock().unwrap().cancelled {
                            runner.stop_pty();
                            break;
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
            if exit_code.is_none() {
                for _ in 0..100 {
                    if let Ok(Some(code)) = child.status() {
                        exit_code = Some(code);
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
            runner.stop_pty();
            let code = exit_code.unwrap_or(-1);
            let verified = runner.verified.load(Ordering::Acquire);
            let (cancelled, timed_out) = {
                let st = runner.state.lock().unwrap();
                (st.cancelled, st.timed_out)
            };
            let outcome = if cancelled {
                Err("sign-in was cancelled".into())
            } else if verified || code == 0 {
                runner
                    .harness
                    .finish_login(isolated.as_deref(), &agentpack_home)
            } else if timed_out {
                Err("sign-in timed out".into())
            } else {
                Err(runner.failure_message(code))
            };
            if let Some(dir) = isolated {
                let _ = std::fs::remove_dir_all(dir);
            }
            let mut ev = Event::new(&logs.node, "gateway", "gateway", "agent_login", "");
            ev.attrs["harness"] = json!(runner.harness.target_name());
            let vault = outcome.is_ok().then(|| {
                let Some(path) = credential_path else { return "local"; };
                let Some(before) = before else {
                    ev.fail("could not read the previous agent credential file");
                    return "failed";
                };
                match share_completed_login(&agentpack_home, runner.harness, &path, before, &logs) {
                    Ok(true) => "saved",
                    Ok(false) => "local",
                    Err(err) => {
                        ev.fail(&err);
                        "failed"
                    }
                }
            });
            let step = {
                let mut st = runner.state.lock().unwrap();
                st.step.vault = vault;
                match outcome {
                    Ok(()) => st.step.state = "done".into(),
                    Err(err) => {
                        st.step.state = "failed".into();
                        st.step.error = err;
                    }
                }
                st.found = true;
                st.done = true;
                st.step.clone()
            };
            runner.cond.notify_all();
            ev.attrs["state"] = json!(step.state);
            if let Some(vault) = vault {
                ev.attrs["vault"] = json!(vault);
            }
            if step.state == "failed" {
                ev.attrs["error"] = json!(step.error);
            }
            logs.record(ev);
        });
        Ok(attempt)
    }

    pub(crate) fn current(&self) -> LoginStep {
        self.state.lock().unwrap().step.clone()
    }

    pub(crate) fn wait_link(&self) -> Result<LoginStep, String> {
        let mut st = self.state.lock().unwrap();
        let deadline = Instant::now() + LOGIN_LINK_TIMEOUT;
        while !st.found {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                drop(st);
                self.cancel();
                return Err("the login command printed no sign-in link".into());
            };
            let (guard, timeout) = self.cond.wait_timeout(st, rem).unwrap();
            st = guard;
            if timeout.timed_out() && !st.found {
                drop(st);
                self.cancel();
                return Err("the login command printed no sign-in link".into());
            }
        }
        Ok(st.step.clone())
    }

    pub(crate) fn cancel(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.cancelled = true;
        }
        self.stop_pty();
    }

    fn stop_pty(&self) {
        if let Some(pty) = self.pty.lock().unwrap().take() {
            let _ = pty.stop(false, false);
            let _ = pty.stop(true, false);
        }
    }

    fn observe(&self, data: &[u8]) {
        let mut to_write: Vec<Vec<u8>> = Vec::new();
        let notify = {
            let mut st = self.state.lock().unwrap();
            st.raw.extend_from_slice(data);
            if st.raw.len() > LOGIN_OUTPUT_LIMIT {
                let extra = st.raw.len() - LOGIN_OUTPUT_LIMIT;
                st.raw.drain(..extra);
            }
            if !st.step.url.is_empty()
                && (self.code_pattern.is_none() || !st.step.code.is_empty())
            {
                return;
            }
            let screen = strip_ansi(&st.raw);
            for (i, ans) in self.answers.iter().enumerate() {
                if !st.answered[i] && screen.contains(&ans.screen) {
                    to_write.push(ans.keys.as_bytes().to_vec());
                    st.answered[i] = true;
                }
            }
            if st.step.url.is_empty() {
                let url_re = Regex::new(r#"https?://[^\s"'<>\x07\x1b]+"#).unwrap();
                if let Some(m) = url_re.find(&screen) {
                    st.step.url = m.as_str().to_owned();
                }
            }
            if !st.step.url.is_empty() && st.step.code.is_empty() {
                if let Some(re) = &self.code_pattern {
                    if let Some(m) = re.find(&screen) {
                        st.step.code = m.as_str().to_owned();
                    }
                }
            }
            let ready = !st.step.url.is_empty()
                && (self.code_pattern.is_none() || !st.step.code.is_empty());
            if ready {
                st.found = true;
            }
            ready
        };
        if !to_write.is_empty() {
            if let Some(pty) = self.pty.lock().unwrap().as_ref() {
                for keys in to_write {
                    let _ = pty.write(&keys);
                }
            }
        }
        if notify {
            self.cond.notify_all();
        }
    }

    pub(super) fn failure_message(&self, code: i32) -> String {
        let st = self.state.lock().unwrap();
        if self.private_output {
            return format!("the login command exited with code {code}");
        }
        let screen = strip_ansi(&st.raw);
        let url_re = Regex::new(r#"https?://[^\s"'<>\x07\x1b]+"#).unwrap();
        let device_code_re = Regex::new(r"\b[A-Z0-9]{4,}-[A-Z0-9]{4,}\b").unwrap();
        for line in screen.lines().rev() {
            let line = line.trim();
            let has_code = (!st.step.code.is_empty() && line.contains(&st.step.code))
                || device_code_re.is_match(line);
            let has_pasted = st.pasted.iter().any(|p| line.contains(p));
            if !line.is_empty()
                && !url_re.is_match(line)
                && !has_code
                && !has_pasted
                && line.len() < 300
            {
                return line.to_owned();
            }
        }
        format!("the login command exited with code {code}")
    }

    pub(crate) fn submit(&self, input: &str) -> Result<LoginStep, String> {
        let text = input.trim();
        if text.is_empty() || text.len() > 8192 || text.chars().any(char::is_control) {
            return Err("paste the code or address shown in your browser".into());
        }
        {
            let mut st = self.state.lock().unwrap();
            if st.step.state != "waiting" {
                return Err("this sign-in has ended".into());
            }
            st.pasted.push(text.to_owned());
        }
        if is_loopback_http_url(text) {
            replay_loopback_callback(text)?;
        } else if let Some(pty) = self.pty.lock().unwrap().as_ref() {
            let mut payload = text.as_bytes().to_vec();
            payload.push(b'\r');
            pty.write(&payload).map_err(|e| e.to_string())?;
        } else {
            return Err("this sign-in has ended".into());
        }
        Ok(self.current())
    }
}

pub(crate) fn strip_ansi(raw: &[u8]) -> String {
    struct Collector(String);
    impl vte::Perform for Collector {
        fn print(&mut self, c: char) {
            self.0.push(c);
        }
        fn execute(&mut self, byte: u8) {
            if matches!(byte, b'\n' | b'\r' | b'\t') {
                self.0.push(byte as char);
            }
        }
    }
    let mut parser = vte::Parser::new();
    let mut out = Collector(String::new());
    parser.advance(&mut out, raw);
    out.0
}

pub(crate) fn is_loopback_http_url(text: &str) -> bool {
    let Ok(parsed) = url::Url::parse(text) else {
        return false;
    };
    if parsed.scheme() != "http" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.host_str() {
        Some("localhost") => true,
        Some(h) => h
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

fn replay_loopback_callback(target: &str) -> Result<(), String> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(10)))
            .build(),
    );
    let res = agent
        .get(target)
        .call()
        .map_err(|_| "the login command is no longer waiting for that address")?;
    let code = res.status().as_u16();
    if code >= 400 {
        return Err(format!("the login command rejected that address ({code})"));
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct AgentAccountsState {
    checked: Arc<Mutex<Checked>>,
    pub(crate) cached: Arc<Mutex<Vec<AgentAccountRow>>>,
    attempts: BTreeMap<String, Arc<LoginAttempt>>,
    pub(crate) refresh_failed: Arc<Mutex<BTreeMap<SignInRevision, DateTime<Utc>>>>,
    pub(crate) wake: Option<std::sync::mpsc::SyncSender<()>>,
}

/// When the agents' own status commands last started and finished. Forgetting moves `epoch`, so a check under way is not kept.
#[derive(Default)]
struct Checked {
    started: Option<Instant>,
    finished: Option<Instant>,
    epoch: u64,
}

impl AgentAccountsState {
    pub(crate) fn forget(&mut self) {
        let mut checked = self.checked.lock().unwrap();
        *checked = Checked { epoch: checked.epoch + 1, ..Checked::default() };
        self.cached.lock().unwrap().clear();
    }

    /// What is known now, without running any agent: the last check, and which programs are installed at this moment.
    fn known(&self) -> Vec<AgentAccountRow> {
        let cached = self.cached.lock().unwrap();
        ALL_HARNESSES
            .into_iter()
            .map(|harness| {
                let installed = harness.resolve_executable().is_some();
                let last = cached.iter().find(|row| row.harness == harness.target_name() && row.account.installed == installed);
                last.cloned().unwrap_or_else(|| AgentAccountRow {
                    account: AccountInfo {
                        installed,
                        methods: if installed { harness.methods() } else { Default::default() },
                        ..AccountInfo::default()
                    },
                    harness: harness.target_name().into(),
                    check_required: installed,
                })
            })
            .collect()
    }

    /// Whether a new check is due and none started lately; the caller then runs it.
    fn claim_check(&self) -> bool {
        let recent = |at: Option<Instant>| at.is_some_and(|at| at.elapsed() < AGENT_ACCOUNTS_TTL);
        let mut checked = self.checked.lock().unwrap();
        let due = !recent(checked.finished) && !recent(checked.started);
        if due {
            checked.started = Some(Instant::now());
        }
        due
    }

    /// Runs each agent's status command, which takes seconds: never on the gateway's own thread.
    fn check(&self) -> impl FnOnce(&Path) -> Vec<AgentAccountRow> + Send + 'static {
        let (checked, cached) = (Arc::clone(&self.checked), Arc::clone(&self.cached));
        let epoch = checked.lock().unwrap().epoch;
        move |home| {
            let mut codec = super::secrets::SecretsCodec::load_pinned().ok();
            let rows: Vec<_> = ALL_HARNESSES
                .into_iter()
                .map(|harness| AgentAccountRow {
                    account: harness.probe_account(home, false, &mut codec),
                    harness: harness.target_name().into(),
                    check_required: false,
                })
                .collect();
            let mut checked = checked.lock().unwrap();
            if checked.epoch == epoch {
                checked.finished = Some(Instant::now());
                *cached.lock().unwrap() = rows.clone();
            }
            rows
        }
    }

    fn attempt(&self, harness: &str, id: &str) -> Option<Arc<LoginAttempt>> {
        self.attempts
            .get(harness)
            .filter(|a| a.current().id == id)
            .cloned()
    }
}

fn agents_reply(rows: &[AgentAccountRow]) -> Reply {
    gateway::json_response(format!("{}\n", json!({"agents": rows})))
}

pub(in crate::gateway) fn serve_agents(g: &mut Gateway, request: Request, call: &Call) {
    let agents = &g.credentials.agents;
    if call.arg("fresh") == Some("1") {
        let check = agents.check();
        return call.background(g, request, move |home, _| Ok(agents_reply(&check(home))));
    }
    // A Mac checks sign-ins only when asked: its status commands can open keychain prompts.
    let checks = !cfg!(target_os = "macos") || std::env::var("AGENTPACK_ACTIVE_PROBES").as_deref() == Ok("1");
    let rows = agents.known();
    if checks && agents.claim_check() {
        let (check, home) = (agents.check(), g.archive.home.to_path_buf());
        if std::thread::Builder::new().name("agent-accounts".into()).spawn(move || check(&home)).is_err() {
            g.logs.hook.fail_msg("could not start the agent sign-in check");
        }
    }
    call.finish(request, Ok(agents_reply(&rows)));
}

#[test]
fn agent_rows_need_no_command_and_a_forgotten_check_is_dropped() {
    let mut state = AgentAccountsState::default();
    for row in state.known() {
        let installed = HarnessKind::from_name(&row.harness).unwrap().resolve_executable().is_some();
        assert_eq!((row.account.installed, row.check_required), (installed, installed), "{}", row.harness);
    }
    assert!(state.claim_check() && !state.claim_check(), "one check at a time");
    let epoch = state.checked.lock().unwrap().epoch;
    state.forget();
    assert!(state.checked.lock().unwrap().epoch != epoch && state.claim_check(), "a sign-out checks again");
}

pub(in crate::gateway) fn serve_agents_shared(
    g: &mut Gateway,
    _request: &mut Request,
    _call: &Call,
) -> Result<Reply, Failure> {
    let mut codec = g.credentials.codec().ok();
    let rows = shared_sign_ins(
        g.db,
        g.archive.home,
        &mut codec,
        &g.credentials.agents.refresh_failed,
    )
    .map_err(|e| {
        g.logs.hook.fail_msg(&e);
        gateway::UNAVAILABLE
    })?;
    Ok(gateway::json_response(
        format!("{}\n", json!({"agents": rows})),
    ))
}

pub(in crate::gateway) fn serve_agent_login_start(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Default, Deserialize)]
    struct Input {
        #[serde(default)]
        method: String,
    }
    let input: Input = super::read_json(request)?;
    let name = call.param("harness")?;
    let Some(harness) = HarnessKind::from_name(&name) else {
        return Err((400, "unknown agent"));
    };
    if vault_authority_staged(g.db).unwrap_or(false) {
        return Err((403, "vault authority denied operation"));
    }
    let flow = harness
        .login_flow(&input.method, g.archive.home)
        .map_err(|_| (400, "invalid agent login method"))?;
    if let Some(prev) = g.credentials.agents.attempts.remove(&name) {
        prev.cancel();
    }
    let home = g.archive.home.to_path_buf();
    let logs = g.logs.hook.logs();
    let attempt = LoginAttempt::start(flow, home, logs)
    .map_err(|e| {
        g.logs.hook.fail_msg(&e);
        gateway::UNAVAILABLE
    })?;
    g.credentials
        .agents
        .attempts
        .insert(name, Arc::clone(&attempt));
    let step = attempt.wait_link().map_err(|e| {
        g.logs.hook.fail_msg(&e);
        (500, "the login command printed no sign-in link")
    })?;
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&step).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_agent_login_status(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let name = call.param("harness")?;
    let id = call.param("id")?;
    let Some(attempt) = g.credentials.agents.attempt(&name, &id) else {
        return Err((410, "sign-in not found"));
    };
    let step = attempt.current();
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&step).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_agent_login_input(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        input: String,
    }
    let body: Input = super::read_json(request)?;
    let name = call.param("harness")?;
    let id = call.param("id")?;
    let Some(attempt) = g.credentials.agents.attempt(&name, &id) else {
        return Err((410, "sign-in not found"));
    };
    let step = attempt
        .submit(&body.input)
        .map_err(|_| (409, "sign-in input rejected"))?;
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&step).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_agent_login_cancel(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let name = call.param("harness")?;
    let id = call.param("id")?;
    if let Some(attempt) = g.credentials.agents.attempt(&name, &id) {
        attempt.cancel();
    }
    Ok(tiny_http::Response::from_data(Vec::new()).with_status_code(204))
}

pub(in crate::gateway) fn serve_agent_logout(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let name = call.param("harness")?;
    let Some(harness) = HarnessKind::from_name(&name) else {
        return Err((400, "this agent can't be signed out from here"));
    };
    if !harness.has_logout() {
        return Err((400, "this agent can't be signed out from here"));
    }
    if vault_authority_staged(g.db).unwrap_or(false) {
        return Err((403, "vault authority denied operation"));
    }
    let mut codec = g.credentials.codec().ok();
    let res = stop_sharing_agent_credential(g.db, g.archive.home, &mut codec, harness);
    g.credentials.agents.forget();
    res.map_err(|e| {
        g.logs.hook.fail_msg(&e);
        gateway::UNAVAILABLE
    })?;
    Ok(gateway::json_response("{\"signed_out\":true}\n".into()))
}
