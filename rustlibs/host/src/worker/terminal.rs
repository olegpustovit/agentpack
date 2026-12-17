use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) fn valid_size(rows: u16, cols: u16) -> bool {
    (1..=1000).contains(&rows) && (1..=1000).contains(&cols)
}

pub(super) struct Session {
    pub pty: os::Pty,
    pub shell: bool,
    pub output: Mutex<Output>,
    pub changed: Condvar,
    input: Mutex<()>,
    finished: AtomicBool,
    turn: Mutex<Option<&'static str>>,
}
impl Session {
    pub fn state(&self, output: &Output) -> Value {
        let mut state = output.state();
        if self.shell && output.exit.is_none() {
            if let Some(cmd) = self.pty.shell_command() {
                state["shell_command"] = json!(cmd);
            }
        }
        state
    }
    pub fn input(&self, id: Option<u64>, data: &[u8]) -> Result<(), &'static str> {
        let _guard = self.input.lock().unwrap();
        let output = self.output.lock().unwrap();
        if output.exit.is_some() {
            return Err("terminal session has ended");
        }
        if id.is_some_and(|id| !output.active(id)) {
            return Err("terminal operation failed");
        }
        drop(output);
        self.pty.write(data).map_err(|_| "terminal input failed")
    }
    fn publish(&self, data: &[u8], tail: &mut Vec<u8>) {
        let mut output = self.output.lock().unwrap();
        output.publish(data);
        let unattended = output.responder().is_none();
        drop(output);
        self.changed.notify_all();
        if unattended
            && (data.windows(3).any(|s| s == b"\x1b[c") || data.windows(4).any(|s| s == b"\x1b[0c"))
        {
            let _ = self.input(None, b"\x1b[?1;2c");
        }
        if let Some(state) = scan(tail, data) {
            *self.turn.lock().unwrap() = Some(state);
        }
    }
}
fn scan(tail: &mut Vec<u8>, data: &[u8]) -> Option<&'static str> {
    const PREFIX: &[u8] = b"\x1b]7501;state=";
    tail.extend_from_slice(data);
    let mut report = None;
    let mut bytes = tail.as_slice();
    while let Some(i) = bytes.windows(PREFIX.len()).position(|w| w == PREFIX) {
        let rest = &bytes[i + PREFIX.len()..];
        let Some(end) = rest.iter().position(|c| matches!(c, 7 | 27)) else {
            break;
        };
        match rest[..end].split(|b| *b == b':').next().unwrap() {
            b"working" => report = Some("working"),
            b"idle" | b"done" => report = Some("idle"),
            _ => {}
        }
        bytes = &rest[end..];
    }
    tail.drain(..tail.len() - bytes.len().min(PREFIX.len() + 64));
    report
}

struct Running {
    session: Arc<Session>,
    child: os::Child,
    reader: Option<thread::JoinHandle<io::Result<()>>>,
}
impl Running {
    fn reap(&mut self, stop: bool) -> Result<Option<i32>> {
        let s = &self.session;
        if let Some(code) = s.output.lock().unwrap().exit {
            return Ok(Some(code));
        }
        let mut code = self.child.status()?;
        if code.is_none() && !stop {
            return Ok(None);
        }
        if code.is_none() {
            s.pty.stop(false, s.shell)?;
            let end = Instant::now() + Duration::from_secs(75);
            while code.is_none() && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
                code = self.child.status()?;
            }
        }
        s.pty.stop(true, s.shell)?;
        let end = Instant::now() + Duration::from_secs(3);
        while code.is_none() {
            if Instant::now() > end {
                return Err("worker did not exit".into());
            }
            thread::sleep(Duration::from_millis(10));
            code = self.child.status()?;
        }
        s.finished.store(true, Ordering::Release);
        let read = self.reader.take().unwrap().join();
        s.output.lock().unwrap().exit = code;
        s.changed.notify_all();
        read.map_err(|_| "terminal reader failed")??;
        Ok(code)
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if self.reader.is_some() {
            let _ = self.session.pty.stop(true, self.session.shell);
            self.session.finished.store(true, Ordering::Release);
        }
    }
}

pub(super) struct Worker<'a> {
    endpoint: &'a Endpoint,
    home: &'a Path,
    launch: &'a Launch,
    folder: String,
    running: Option<Running>,
    state: String,
    agent_id: String,
    restarts: VecDeque<(String, bool)>,
}
impl<'a> Worker<'a> {
    pub fn new(launch: &'a mut Launch, endpoint: &'a Endpoint, home: &'a Path) -> Result<Self> {
        let folder = os::identity(&launch.directory)?;
        let info = &mut launch.session;
        if !info.is_object() && !info.is_null() {
            return Err("invalid session".into());
        }
        let directory = field(info, "directory");
        if !directory.is_empty() {
            let current = os::identity(Path::new(directory))?;
            let expected = field(info, "folder_id");
            if !expected.is_empty() && expected != current {
                return Err("workspace changed".into());
            }
            info["folder_id"] = json!(current);
        }
        if info["started_by"].is_null() {
            info["started_by"] = json!({
                "kind":"local",
                "user":std::env::var(if cfg!(windows){"USERNAME"}else{"USER"}).unwrap_or_default(),
                "node":hostname::get()?.to_string_lossy()
            });
        }
        info["id"] = json!(endpoint.id);
        if launch.transport == "shell" {
            info["transport"] = json!("shell");
        }
        Ok(Self {
            endpoint,
            home,
            launch,
            folder,
            running: None,
            state: String::new(),
            agent_id: String::new(),
            restarts: VecDeque::new(),
        })
    }
    pub fn register(&self, db: &mut Handle) -> Result<()> {
        let info = &self.launch.session;
        let at = now();
        let started = field(info, "started_at")
            .parse::<chrono::DateTime<chrono::Utc>>()
            .ok()
            .and_then(|d| d.timestamp_nanos_opt())
            .unwrap_or(at);
        let mut inserted = false;
        bound_rows(
            db,
            DB_PREPARE,
            br#"INSERT INTO sessions (id, node_id, last_used, folder_id, name, directory,
             definition_root, harness, mode, transport, agent_capabilities, conversation_state,
             state, started_at, started_by, title, worktree_of, project_origin, project_key,
             owner_email, parent_id, tools, keep_native_subagents, code_mode, replace_shell,
             git_identity, account_private, origin_id, crew_link)
             SELECT j->>'id',(SELECT node_id FROM local_node
             WHERE id=1), ?2, coalesce(j->>'folder_id',''), coalesce(j->>'name',''),
             coalesce(j->>'directory',''), coalesce(j->>'definition_root',''),
             coalesce(j->>'harness',''), coalesce(j->>'mode',''), coalesce(j->>'transport',''),
             coalesce(j->>'agent_capabilities','null'), coalesce(j->>'conversation_state',''),
             coalesce(j->>'state','{}'), ?3, j->>'started_by', coalesce(j->>'title',''),
             coalesce(j->>'worktree_of',''), coalesce(j->>'project_origin',''),
             coalesce(j->>'project_key',''),
             lower(coalesce(json_extract(j,'$.started_by.user'),'')),
             coalesce(j->>'parent_id',''), coalesce(j->>'tools',0),
             coalesce(j->>'keep_native_subagents',0), coalesce(j->>'code_mode',0),
             coalesce(j->>'replace_shell',0), coalesce(j->>'git_identity',''),
             coalesce(j->>'account_private',0), coalesce(j->>'origin_id',''),
             coalesce(j->>'crew_link','') FROM (SELECT ?1 AS j)
             WHERE true ON CONFLICT(id) DO UPDATE SET last_used=excluded.last_used,
             folder_id=excluded.folder_id, directory=excluded.directory,
             definition_root=excluded.definition_root, harness=excluded.harness,
             mode=excluded.mode, transport=excluded.transport,
             conversation_state=excluded.conversation_state, started_at=excluded.started_at,
             started_by=excluded.started_by, owner_email=excluded.owner_email, ended_at=0
             WHERE archived_at=0 AND node_id=excluded.node_id
             AND sessions.transport<>'acp' RETURNING 1"#,
            &[
                &text_param(&info.to_string()),
                &integer(at),
                &integer(started),
            ],
            1,
            |r| {
                inserted = take_integer(r)? == 1;
                Ok(())
            },
        )?;
        if !inserted {
            return Err("session unavailable".into());
        }
        Ok(())
    }
    fn validate(&self) -> Result<()> {
        let info = &self.launch.session;
        let workspace = field(info, "directory");
        if os::identity(&self.launch.directory)? != self.folder
            || !workspace.is_empty()
                && os::identity(Path::new(workspace))? != field(info, "folder_id")
        {
            return Err("workspace changed".into());
        }
        Ok(())
    }
    fn agent_secrets(&self) -> Result<BTreeMap<String, String>> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Secrets {
            env: BTreeMap<String, String>,
            masked: Vec<String>,
        }
        let network = self.home.join("network");
        if !network.join("node.json").try_exists()? {
            return Ok(BTreeMap::new());
        }
        let (node, addr) = load_node(&network)?;
        let mut response = local_client(Duration::from_secs(5))
            .get(format!(
                "http://{addr}/api/sessions/{}/agent-env?masked=1",
                self.endpoint.id
            ))
            .header("Authorization", format!("Bearer {}", node.secret))
            .call()?;
        if response.status() != 200 {
            return Err("agent environment refused".into());
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(1 << 20)
            .read_to_vec()?;
        let Secrets { mut env, masked } = serde_json::from_slice(&bytes)?;
        if !masked.is_empty() {
            env.insert("AGENTPACK_MASKED_ENV".into(), masked.join(","));
        }
        Ok(env)
    }
    pub(super) fn env(&self) -> Result<BTreeMap<String, String>> {
        let mut env: BTreeMap<String, String> = match &self.launch.environment {
            None => std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
            Some(entries) => entries
                .iter()
                .filter_map(|v| v.split_once('='))
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        };
        let mut shared: BTreeSet<String> = env
            .remove("AGENTPACK_SHARED_ENV")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let mut extra = BTreeMap::from([
            ("AGENTPACK_SESSION".into(), "1".into()),
            ("AGENTPACK_SESSION_ID".into(), self.endpoint.id.clone()),
            (
                "AGENTPACK_TRACE".into(),
                SESSION.get().unwrap().trace_id.clone(),
            ),
        ]);
        if self.launch.transport != "shell" {
            match self.agent_secrets() {
                Ok(vars) => extra.extend(vars),
                Err(_) => failure("worker.agent_env", 1, ""),
            }
        }
        shared.extend(
            extra
                .keys()
                .filter(|k| env.get(*k) != extra.get(*k))
                .cloned(),
        );
        env.extend(extra);
        env.insert(
            "AGENTPACK_SHARED_ENV".into(),
            shared.into_iter().collect::<Vec<_>>().join(","),
        );
        Ok(env)
    }
    pub fn spawn(&mut self) -> Result<()> {
        self.validate()?;
        let l = self.launch;
        let (rows, columns) = if let Some(old) = &self.running {
            let out = old.session.output.lock().unwrap();
            (out.rows, out.columns)
        } else {
            (l.rows, l.columns)
        };
        let mut cmd = Command::new(&l.program);
        cmd.current_dir(&l.directory)
            .env_clear()
            .envs(self.env()?)
            .args(l.arguments.as_deref().unwrap_or_default());
        if !self.agent_id.is_empty() && l.transport != "shell" {
            match field(&l.session, "harness") {
                "codex" => {
                    cmd.args(["resume", &self.agent_id]);
                }
                "claude" => {
                    cmd.args(["--resume", &self.agent_id]);
                }
                _ => {}
            }
        }
        remove(&self.endpoint.dir.join("environment"))?;
        let (pty, child, mut reader) = os::Pty::start(cmd, rows, columns, true)?;
        let session = Arc::new(Session {
            pty,
            shell: l.transport == "shell",
            output: Mutex::new(Output::new(rows, columns)),
            changed: Condvar::new(),
            input: Mutex::new(()),
            finished: AtomicBool::new(false),
            turn: Mutex::new(None),
        });
        let s = session.clone();
        let reader = thread::spawn(move || {
            let mut buf = [0; CHUNK];
            let mut tail = Vec::new();
            loop {
                let n = os::read(&mut reader, &mut buf, &s.finished)
                    .inspect_err(|_| failure("worker.read_output", 1, ""))?;
                if n == 0 {
                    return Ok(());
                }
                s.publish(&buf[..n], &mut tail);
            }
        });
        self.running = Some(Running {
            session,
            child,
            reader: Some(reader),
        });
        Ok(())
    }
    fn session(&self) -> &Arc<Session> {
        &self.running.as_ref().unwrap().session
    }
    pub fn publish(&self, db: &mut Handle) -> Result<()> {
        let state = self.session().output.lock().unwrap().state();
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE sessions SET state=?, last_used=? WHERE id=?
             AND archived_at=0 AND node_id=(SELECT node_id FROM local_node
             WHERE id=1)",
                &text_param(&state.to_string()),
                &integer(now()),
                &text_param(&self.endpoint.id),
            ],
        )?;
        Ok(())
    }
    pub fn finish(&mut self, db: &mut Handle) -> Result<()> {
        let mut state = if let Some(r) = &mut self.running {
            r.reap(true)?;
            r.session.output.lock().unwrap().state()
        } else {
            json!({"running":false,"exit_code":1})
        };
        state["restarting"] = json!(false);
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE sessions SET state=?, ended_at=?, waiting='', subagents=''
             WHERE id=? AND ended_at=0 AND node_id=(SELECT node_id
             FROM local_node WHERE id=1)",
                &text_param(&state.to_string()),
                &integer(now()),
                &text_param(&self.endpoint.id),
            ],
        )?;
        if let Some(r) = &self.running {
            let _drain = r
                .session
                .changed
                .wait_timeout_while(
                    r.session.output.lock().unwrap(),
                    Duration::from_secs(5),
                    |o| o.has_viewers(),
                )
                .unwrap();
        }
        Ok(())
    }

    fn restart(&mut self, db: &mut Handle, key: &str) -> Result<()> {
        if let Some((_, success)) = self.restarts.iter().find(|(k, _)| k == key) {
            return if *success {
                Ok(())
            } else {
                Err("restart failed".into())
            };
        }
        let result = (|| {
            self.validate()?;
            let current = self.running.as_mut().unwrap();
            if current.reap(false)?.is_some() {
                return Err("session ended".into());
            }
            current.session.output.lock().unwrap().restarting = true;
            current.reap(true)?;
            self.spawn()?;
            self.publish(db)?;
            remove(&self.endpoint.dir.join("restart_pending"))
        })();
        if result.is_err() {
            self.session().output.lock().unwrap().restarting = false;
        }
        if self.restarts.len() == 128 {
            self.restarts.pop_front();
        }
        self.restarts.push_back((key.into(), result.is_ok()));
        result
    }
    fn report(&mut self, db: &mut Handle, state: &str) -> Result<()> {
        if state != self.state {
            execute(
                db,
                DB_EXEC,
                &[
                    b"UPDATE sessions SET conversation_state=?1 WHERE id=?2
             AND archived_at=0 AND ended_at=0 AND node_id=(SELECT node_id
             FROM local_node WHERE id=1) AND conversation_state<>?1",
                    &text_param(state),
                    &text_param(&self.endpoint.id),
                ],
            )?;
            self.state = state.into();
        }
        if state == "idle" && self.endpoint.dir.join("restart_pending").exists() {
            self.restart(db, &token()?)?;
        }
        Ok(())
    }
    pub fn serve(&mut self, db: &mut Handle) -> Result<i32> {
        let mut ended = None;
        loop {
            let turn = self.session().turn.lock().unwrap().take();
            if let Some(state) = turn {
                self.report(db, state)?;
            }
            if self.endpoint.stop.load(Ordering::Acquire) {
                return Ok(1);
            }
            if let Some(code) = self.running.as_mut().unwrap().reap(false)? {
                let since = ended.get_or_insert_with(Instant::now);
                if self.session().output.lock().unwrap().attached
                    || since.elapsed() >= Duration::from_secs(10)
                {
                    if code != 0 {
                        failure("worker.watch", code.into(), "");
                    }
                    return Ok(code);
                }
            }
            let Some(mut req) = self
                .endpoint
                .server
                .recv_timeout(Duration::from_millis(50))?
            else {
                continue;
            };
            if req
                .headers()
                .iter()
                .any(|h| h.field.equiv("Origin") && !h.value.is_empty())
            {
                fail(req, 403, "worker does not accept browser origins");
                continue;
            }
            if !self.endpoint.authorized(&req) {
                fail(req, 401, "worker authentication required");
                continue;
            }
            let s = self.session().clone();
            let path = req.url().split('?').next().unwrap();
            match (req.method().as_str(), path) {
                ("GET" | "HEAD", "/state") => {
                    let state = s.state(&s.output.lock().unwrap());
                    reply(req, state);
                }
                ("GET" | "HEAD", "/output") => {
                    let result = s.output.lock().unwrap().range(req.url());
                    match result {
                        Ok(value) => reply(req, value),
                        Err(e) => fail(req, 400, e),
                    }
                }
                ("GET", "/attach") => socket::attach(req, s),
                ("POST", "/input") => {
                    thread::spawn(move || {
                        let mut data = Vec::new();
                        if req
                            .as_reader()
                            .take(CHUNK as u64 + 1)
                            .read_to_end(&mut data)
                            .is_err()
                            || data.is_empty()
                            || data.len() > CHUNK
                        {
                            fail(req, 400, "input must contain 1 to 32768 bytes");
                            return;
                        }
                        match s.input(None, &data) {
                            Ok(()) => reply(req, json!({"accepted":data.len()})),
                            Err(e) => fail(req, 409, e),
                        }
                    });
                }
                ("POST", "/agent-state") => {
                    let mut bytes = Vec::new();
                    let data = req
                        .as_reader()
                        .take(1025)
                        .read_to_end(&mut bytes)
                        .ok()
                        .filter(|n| *n <= 1024)
                        .and_then(|_| serde_json::from_slice::<Value>(&bytes).ok())
                        .unwrap_or_default();
                    let state = field(&data, "state");
                    if !matches!(state, "working" | "needs_you" | "idle")
                        || !(data["agent_session_id"].is_null()
                            || data["agent_session_id"].is_string())
                    {
                        fail(req, 400, "invalid agent state");
                        continue;
                    }
                    let id = field(&data, "agent_session_id");
                    if !id.is_empty() {
                        self.agent_id = id.into();
                    }
                    if self.report(db, state).is_err() {
                        fail(req, 500, "could not record agent state");
                    } else {
                        respond(req, 204, "text/plain", String::new());
                    }
                }
                ("POST", "/restart") => {
                    let key = header(&req, "Idempotency-Key");
                    if !(16..=128).contains(&key.len())
                        || !key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    {
                        fail(req, 400, "restart requires a valid Idempotency-Key");
                        continue;
                    }
                    let defer = query(req.url(), "when").as_deref() == Some("idle")
                        && matches!(self.state.as_str(), "working" | "needs_you");
                    let result = if defer {
                        publish_private(&self.endpoint.dir.join("restart_pending"), b"")
                            .map_err(Into::into)
                    } else {
                        self.restart(db, key)
                    };
                    if result.is_err() {
                        fail(req, 409, "could not restart session");
                    } else if defer {
                        reply(req, json!({"deferred":true}));
                    } else {
                        reply(req, json!({"restarted":true}));
                    }
                }
                ("POST", "/stop") => {
                    let stopped = self.running.as_mut().unwrap().reap(true);
                    match stopped {
                        Ok(Some(code)) => {
                            reply(req, json!({"stopped":true}));
                            return Ok(code);
                        }
                        _ => fail(req, 500, "could not stop session"),
                    }
                }
                _ => unknown(req),
            }
        }
    }
}
fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
fn unknown(req: Request) {
    let allow = match req.url().split('?').next().unwrap() {
        "/state" | "/output" | "/attach" => "GET, HEAD",
        "/stop" | "/input" | "/restart" | "/agent-state" => "POST",
        _ => return fail(req, 404, "404 page not found"),
    };
    let _ = req.respond(
        Response::from_string("Method Not Allowed\n")
            .with_status_code(405)
            .with_header(tiny_http::Header::from_bytes("Allow", allow).unwrap()),
    );
}
