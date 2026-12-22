use super::*;
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr},
    process::{Command, Stdio},
    sync::{atomic::AtomicUsize, mpsc, LazyLock},
    thread,
    time::Duration,
};

const START_FAILED: Failure = (503, "App worker did not start");
const BUSY: Failure = (409, "Another app action is in progress");
const NOT_STOPPED: Failure = (409, "App did not stop");
const LOG_FAILED: Failure = (500, "Cannot read app logs");
const MAX_LOG: usize = 32 << 10;

#[derive(Deserialize)]
pub(super) struct Endpoint {
    id: String,
    address: SocketAddr,
    pub secret: String,
}

impl Endpoint {
    fn live(home: &Path, run_id: &str) -> Option<Self> {
        let worker = Self::load(home, run_id)?;
        let response = lifecycle::local_client(Duration::from_secs(2))
            .get(format!("http://{}/state", worker.address))
            .header("Authorization", format!("Bearer {}", worker.secret))
            .call()
            .ok()?;
        (response.status() == 204).then_some(worker)
    }

    pub(super) fn load(home: &Path, run_id: &str) -> Option<Self> {
        let path = root(home, run_id)?.join("worker.json");
        let data = checkout::metadata(&path, 4096).ok()?;
        let endpoint: Self = serde_json::from_slice(&data).ok()?;
        (endpoint.id == run_id
            && endpoint.address.ip() == Ipv4Addr::LOCALHOST
            && endpoint.address.port() != 0
            && endpoint.secret.len() == 64
            && endpoint.secret.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(endpoint)
    }
}

fn root(home: &Path, id: &str) -> Option<PathBuf> {
    if !(9..=128).contains(&id.len())
        || !id.starts_with("session-")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    let mut root = home.to_owned();
    for component in ["network", "apps", id] {
        root.push(component);
        if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return None;
        }
    }
    Some(root)
}

impl Instance {
    pub(super) fn active(&self) -> bool {
        matches!(
            self.state.as_str(),
            "preparing" | "starting" | "running" | "stopping"
        )
    }
}

fn run_id() -> Result<String, Failure> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| START_FAILED)?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("session-{id}"))
}

fn set_phase(db: &mut Handle, run: &str, phase: &str, code: &str) -> Result<(), Failure> {
    exec(db, &[b"UPDATE app_instances SET state=?2,error_code=?3,exit_code=NULL,updated_at=?4,ended_at=CASE WHEN ?2 IN ('failed','stopped') THEN ?4 ELSE 0 END WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND run_id=?1 AND state IN ('preparing','starting','running','stopping')", &text_param(run), &text_param(phase), &text_param(code), &integer(now_ms()?)])
}

pub(super) fn stop(g: &mut Gateway, instance: &Instance) -> Result<(), Failure> {
    if !instance.active() {
        return Ok(());
    }
    let home = g.archive.home;
    let Some(endpoint) = Endpoint::live(home, &instance.run_id) else {
        record_failure(g, "app worker exited without recording its final state");
        return recover_run(g.db, home, &instance.run_id).map_err(|_| NOT_STOPPED);
    };
    set_phase(g.db, &instance.run_id, "stopping", "").map_err(|_| NOT_STOPPED)?;
    let request = lifecycle::local_client(Duration::from_secs(15))
        .post(format!("http://{}/stop", endpoint.address))
        .header("Authorization", format!("Bearer {}", endpoint.secret))
        .send_empty()
        .map_err(|_| NOT_STOPPED)?;
    if request.status() != 204 {
        return Err(NOT_STOPPED);
    }
    Ok(())
}

fn recover_process(home: &Path, run: &str) -> Result<(), Failure> {
    let Some(root) = root(home, run) else {
        return Ok(());
    };
    match checkout::metadata(&root.join("child.json"), 4096) {
        Ok(data) => crate::gateway::worker::os::recover_app_process(&data).map_err(|_| NOT_STOPPED),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(NOT_STOPPED),
    }
}

fn recover_run(db: &mut Handle, home: &Path, run: &str) -> Result<(), Failure> {
    recover_process(home, run)?;
    set_phase(db, run, "failed", "worker_lost")?;
    if let Some(root) = root(home, run) {
        if std::fs::remove_file(root.join("worker.json"))
            .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
        {
            return Err(NOT_STOPPED);
        }
    }
    Ok(())
}

pub(in crate::gateway) fn reap_apps(
    db: &mut Handle,
    home: &Path,
    logs: &crate::state::obs::runtime::Runtime,
) {
    let mut runs = Vec::new();
    let now = now_ms().unwrap_or_default();
    let rows = bound_rows(db, DB_PREPARE, b"SELECT json_array(run_id,started_at,trace_id) FROM app_instances WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND state IN ('preparing','starting','running','stopping')", &[], 1, |row| {
        runs.push(serde_json::from_str::<(String,i64,String)>(&db_string(row)?).map_err(|_| "invalid active app")?);
        Ok(())
    });
    if rows.is_err() {
        let mut event = crate::state::obs::Event::new(
            &logs.node,
            "gateway",
            "background",
            "app.worker_lost",
            "",
        );
        event.fail("Cannot read active apps");
        logs.record(event);
        return;
    }
    for (run, started, trace) in runs {
        let missing = root(home, &run).is_none_or(|path| {
            path.join("worker.json")
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        });
        if (missing && now.saturating_sub(started) < 60_000) || Endpoint::live(home, &run).is_some()
        {
            continue;
        }
        let mut event = crate::state::obs::Event::new(
            &logs.node,
            "gateway",
            "background",
            "app.worker_lost",
            "",
        );
        if !trace.is_empty() {
            event.trace_id = trace;
        }
        event.fail(match recover_run(db, home, &run) {
            Ok(()) => "app worker exited without recording its final state",
            Err((_, reason)) => reason,
        });
        logs.record(event);
    }
}

pub(super) fn listening_ports(home: &Path, run: &str) -> Vec<u16> {
    root(home, run)
        .and_then(|path| checkout::metadata(&path.join("ports.json"), 4096).ok())
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

pub(super) fn stop_route(g: &mut Gateway, instance: &Instance) -> Result<Reply, Failure> {
    stop(g, instance)?;
    super::super::json(json!({"run_id":instance.run_id,"state":"stopped"}))
}

#[derive(Default, Deserialize, Serialize)]
struct Tail {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    run_id: String,
    text: String,
    truncated: bool,
}

pub(super) fn serve_logs(g: &Gateway, mut request: Request, call: &Call, instance: Instance) {
    static ACTIVE_STREAMS: LazyLock<Arc<AtomicUsize>> = LazyLock::new(Default::default);
    let limit = call
        .arg("max_bytes")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|limit| (1..=MAX_LOG).contains(limit))
        .unwrap_or(MAX_LOG);
    let home = g.archive.home;
    let follow = call.arg("follow") == Some("1");
    let live = instance
        .active()
        .then(|| Endpoint::load(home, &instance.run_id))
        .flatten();
    if let Some(worker) = live.filter(|_| !follow || request.method() == &Method::Get) {
        let Some(slot) = worker_conversation::DispatchSlot::take(&ACTIVE_STREAMS, 16) else {
            return call.finish(request, failure(g, 503, "Too many active app log streams"));
        };
        let home = home.to_owned();
        let logs = g.logs.hook.logs();
        let trace = g
            .logs
            .hook
            .current
            .borrow()
            .lock()
            .unwrap()
            .trace_id
            .clone();
        if thread::Builder::new()
            .name("app-logs".into())
            .spawn(move || {
                let _slot = slot;
                let client = follow.then(|| {
                    ureq::Agent::config_builder()
                        .proxy(None)
                        .max_redirects(0)
                        .http_status_as_error(false)
                        .timeout_connect(Some(Duration::from_secs(2)))
                        .timeout_recv_response(Some(Duration::from_secs(5)))
                        .build()
                        .new_agent()
                });
                let _disconnect = client.as_ref().and_then(|client| {
                    let cancel = client.clone();
                    http::watch_disconnect(&mut request, &logs, move || cancel.shutdown())
                });
                if let Some(client) = client {
                    let response = client
                        .get(format!(
                            "http://{}/logs?max_bytes={limit}&follow=1",
                            worker.address
                        ))
                        .header("Authorization", format!("Bearer {}", worker.secret))
                        .call();
                    if let Ok(response) = response {
                        if response.status() == 200 {
                            let body = response.into_body().into_reader();
                            let _ = forward_log_stream(request, body);
                            return;
                        }
                    }
                }

                match logs_reply(&home, &instance, (!follow).then_some(worker), limit, follow) {
                    Ok(reply) => http::respond(request, reply),
                    Err((status, message)) => {
                        let mut event = crate::state::obs::Event::new(
                            &logs.node,
                            "gateway",
                            "background",
                            "project-app-logs",
                            "",
                        );
                        event.trace_id = trace;
                        event.fail(message);
                        logs.record(event);
                        http::respond(request, error(status, message));
                    }
                }
            })
            .is_err()
        {
            record_failure(g, "Cannot start app log stream");
        }
        return;
    }
    let result = logs_reply(home, &instance, None, limit, follow);
    call.finish(
        request,
        match result {
            Ok(reply) => Ok(reply),
            Err((status, message)) => failure(g, status, message),
        },
    );
}

fn forward_log_stream(request: Request, mut body: impl Read) -> std::io::Result<()> {
    let (mut trace, request) = request.into_upgrade();
    let mut writer = request.into_writer();
    let reply = add(
        add(
            Response::from_data(Vec::new()),
            "Content-Type",
            "text/event-stream",
        ),
        "Cache-Control",
        "no-store",
    );
    let headers = trace
        .prepare(secure_headers(reply, true))
        .headers()
        .to_vec();
    writer.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n")?;
    for header in headers.iter().filter(|h| !h.field.equiv("Connection")) {
        write!(writer, "{}: {}\r\n", header.field, header.value)?;
    }
    writer.write_all(b"\r\n")?;
    writer.flush()?;
    let mut bytes = [0; 16 << 10];
    loop {
        let count = body.read(&mut bytes)?;
        if count == 0 {
            return Ok(());
        }
        writer.write_all(&bytes[..count])?;
        writer.flush()?;
        trace.response_bytes += count as u64;
    }
}

fn logs_reply(
    home: &Path,
    instance: &Instance,
    live: Option<Endpoint>,
    limit: usize,
    follow: bool,
) -> Result<Reply, Failure> {
    let tail = live.and_then(|worker| {
        let mut res = lifecycle::local_client(Duration::from_secs(5))
            .get(format!("http://{}/logs?max_bytes={limit}", worker.address))
            .header("Authorization", format!("Bearer {}", worker.secret))
            .call()
            .ok()?;
        if res.status() != 200 {
            return None;
        }
        let data = res
            .body_mut()
            .with_config()
            .limit(512 << 10)
            .read_to_vec()
            .ok()?;
        serde_json::from_slice::<Tail>(&data).ok()
    });
    let mut tail = if let Some(tail) = tail {
        tail
    } else {
        let empty = Tail {
            truncated: true,
            ..Default::default()
        };
        if let Some(root) = root(home, &instance.run_id) {
            match checkout::metadata(&root.join("tail.json"), 2 << 20) {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| LOG_FAILED)?,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => empty,
                Err(_) => return Err(LOG_FAILED),
            }
        } else {
            empty
        }
    };
    let cut = tail
        .text
        .ceil_char_boundary(tail.text.len().saturating_sub(limit));
    tail.text.drain(..cut);
    tail.truncated |= cut > 0;
    tail.run_id = instance.run_id.clone();
    if follow {
        let mut sse = String::new();
        if !tail.text.is_empty() {
            sse.push_str("event: line\n");
            for line in tail.text.split('\n') {
                sse.push_str("data: ");
                sse.push_str(line);
                sse.push('\n');
            }
            sse.push('\n');
        }
        return Ok(add(
            add(
                Response::from_data(sse.into_bytes()),
                "Content-Type",
                "text/event-stream",
            ),
            "Cache-Control",
            "no-store",
        ));
    }
    super::super::json(tail)
}

pub(super) fn start(
    g: &mut Gateway,
    request: &Request,
    call: &Call,
    project: &AppProject,
    node: &str,
    actor: &lifecycle::LocalAccount,
    name: &str,
    input: &Input,
) -> Result<Reply, Failure> {
    let previous = instance(g.db, &project.checkout, name, node)
        .map_err(|_| (500, "Cannot read app instance"))?;
    if previous
        .as_ref()
        .is_some_and(|a| a.active() && a.account_id != actor.incarnation)
    {
        return Err((409, "Another account owns this running app"));
    }
    if input.request_id.len() > 128 {
        return Err((400, "Invalid app request ID"));
    }
    if let Some(a) = previous
        .as_ref()
        .filter(|a| a.account_id == actor.incarnation)
    {
        if !input.request_id.is_empty() {
            let sql = b"SELECT request_id FROM app_start_requests WHERE directory=? AND name=? AND run_id=? AND restart=?";
            let stored = scalar(
                g.db,
                sql,
                &[
                    &text_param(&a.directory.to_string_lossy()),
                    &text_param(name),
                    &text_param(&a.run_id),
                    &integer(i64::from(input.restart)),
                ],
            )?;
            if stored.as_deref() == Some(&input.request_id) {
                return write_started(g, request, call, a);
            }
            let changed = scalar(g.db, b"SELECT request_id FROM app_start_requests WHERE directory=? AND name=? AND run_id=?", &[&text_param(&a.directory.to_string_lossy()), &text_param(name), &text_param(&a.run_id)])?;
            if changed.as_deref() == Some(&input.request_id) {
                return Err((409, "App request ID is already in use"));
            }
        }
        if a.active() && !input.restart {
            return write_started(g, request, call, a);
        }
    }
    let (source, config) = project.config(g.db)?;
    if source == "snapshot" {
        return Err((409, "This branch has no pack files to run"));
    }
    let spec = config
        .apps
        .get(name)
        .ok_or((404, "App definition not found"))?;
    let identity = vault::git(g, &actor.email, &spec.git_identity)?;
    let (_, missing) = vault::values(
        g,
        project,
        &config,
        &actor.email,
        &actor.incarnation,
        identity.is_some(),
    )?;
    if !missing.is_empty() {
        return failure(
            g,
            409,
            &format!(
                "Bind required Vault variables in the project Environment section: {}",
                missing.join(", ")
            ),
        );
    }
    drop(identity);
    let cwd = checkout::canonical(&project.checkout.join(&spec.cwd))
        .map_err(|_| (400, "app directory unavailable"))?;
    if !cwd.starts_with(&project.checkout) {
        return Err((400, "app directory escapes its checkout"));
    }
    if folder_identity(&project.checkout).as_deref() != Some(&project.folder_id) {
        return Err((400, "app checkout or directory changed"));
    }
    let cwd_id = folder_identity(&cwd).ok_or((400, "app checkout or directory changed"))?;
    if let Some(a) = &previous {
        stop(g, a)?;
        recover_process(g.archive.home, &a.run_id)
            .map_err(|_| (409, "Cannot verify the previous app process group"))?;
    }
    let worktree = checkout::git(
        &project.checkout,
        &["worktree", "list", "--porcelain", "-z"],
    )
    .and_then(|output| {
        checkout::worktrees(&output)
            .next()
            .map(|first| first.path != project.checkout)
    })
    .unwrap_or(false)
    .then(|| {
        project
            .checkout
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
    })
    .unwrap_or_default();
    let plain: BTreeMap<_, _> = config
        .env
        .iter()
        .filter_map(|(name, entry)| entry.value.as_ref().map(|value| (name, value)))
        .collect();
    let mut secrets: BTreeMap<_, _> = config
        .env
        .iter()
        .filter(|(_, entry)| entry.secret)
        .map(|(name, entry)| (name.as_str(), entry.optional))
        .collect();
    if !spec.git_identity.is_empty() {
        secrets.extend([("GH_TOKEN", false), ("GITHUB_TOKEN", false)]);
    }
    let run = run_id()?;
    let launch = json!({"transport":"app","app":{
        "RunID":run,"FolderID":project.folder_id,"CwdID":cwd_id,"Checkout":project.checkout,
        "Worktree":worktree,"Spec":spec,"Plain":plain,"Secrets":secrets,"SkipPrepare":input.restart,
    }});
    let trace = g
        .logs
        .hook
        .current
        .borrow()
        .lock()
        .unwrap()
        .trace_id
        .clone();
    let directory = text_param(&project.checkout.to_string_lossy());
    transaction(g.db, true, |db| {
        let phase = if input.restart || spec.prepare.is_empty() {
            "starting"
        } else {
            "preparing"
        };
        let sql = b"INSERT INTO app_instances(node_id,directory,name,project_key,run_id,account_id,state,port,url_path,started_at,updated_at,trace_id) VALUES (?,?,?,?,?,?,?,0,?,?9,?9,?10)
ON CONFLICT(node_id,directory,name) DO UPDATE SET project_key=excluded.project_key,run_id=excluded.run_id,account_id=excluded.account_id,state=excluded.state,port=0,url_path=excluded.url_path,started_at=excluded.started_at,updated_at=excluded.updated_at,ended_at=0,exit_code=NULL,error_code='',trace_id=excluded.trace_id
WHERE state IN ('stopped','failed') RETURNING 1";
        let started = integer(now_ms()?);
        let path = if spec.url_path.is_empty() {
            "/"
        } else {
            &spec.url_path
        };
        if integer_query(
            db,
            sql,
            &[
                &text_param(node),
                &directory,
                &text_param(name),
                &text_param(&project.key),
                &text_param(&run),
                &text_param(&actor.incarnation),
                &text_param(phase),
                &text_param(path),
                &started,
                &text_param(&trace),
            ],
        )
        .map_err(|_| BUSY)?
            != Some(1)
        {
            return Err(BUSY);
        }
        exec(db, &[b"INSERT INTO app_start_requests(directory,name,run_id,request_id,restart) VALUES (?,?,?,?,?) ON CONFLICT(directory,name) DO UPDATE SET run_id=excluded.run_id,request_id=excluded.request_id,restart=excluded.restart", &directory, &text_param(name), &text_param(&run), &text_param(&input.request_id), &integer(i64::from(input.restart))]).map_err(|_| BUSY)
    })?;
    if spawn(g.archive.home, &launch, &run, &trace).is_err() {
        set_phase(g.db, &run, "failed", "worker_start")?;
        return Err(START_FAILED);
    }
    let instance = instance(g.db, &project.checkout, name, node)?.ok_or(START_FAILED)?;
    write_started(g, request, call, &instance)
}

fn write_started(
    g: &mut Gateway,
    request: &Request,
    call: &Call,
    a: &Instance,
) -> Result<Reply, Failure> {
    let code = if a.error_code == "port_busy" {
        409
    } else if a.state == "running" {
        200
    } else {
        202
    };
    Ok(super::super::json(instance_view(a, &app_host(g, request, call))?)?.with_status_code(code))
}

fn spawn(home: &Path, launch: &Value, id: &str, trace: &str) -> Result<(), Failure> {
    let root = lifecycle::private_network(home).map_err(|_| START_FAILED)?;
    let log_path = root.join("workers.log");
    let mut log = OpenOptions::new();
    log.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        log.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    lifecycle::regular(&log_path).map_err(|_| START_FAILED)?;
    let log = log.open(log_path).map_err(|_| START_FAILED)?;
    let exe = std::env::current_exe().map_err(|_| START_FAILED)?;
    let mut cmd = Command::new(exe);
    cmd.arg("session-worker")
        .env_clear()
        .env("AGENTPACK_HOME", home)
        .env("AGENTPACK_TRACE", trace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log);
    for key in [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "TMPDIR",
        "TMP",
        "TEMP",
        "LANG",
        "LC_ALL",
        "TERM",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMFILES",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    crate::platform::detach(&mut cmd);
    let mut child = cmd.spawn().map_err(|_| START_FAILED)?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let bytes = serde_json::to_vec(launch).map_err(|_| START_FAILED)?;
    let (send, receive) = mpsc::sync_channel(1);
    let id = id.to_owned();
    thread::spawn(move || {
        let mut input = input;
        let mut line = String::new();
        let ready = input
            .write_all(&bytes)
            .and_then(|_| {
                drop(input);
                BufReader::new(output.take(4096)).read_line(&mut line)
            })
            .is_ok()
            && line.trim_end() == id;
        let _ = send.send(ready);
    });
    if receive.recv_timeout(Duration::from_secs(10)) != Ok(true) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(START_FAILED);
    }
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
