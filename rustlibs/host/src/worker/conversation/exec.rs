pub(in crate::gateway) mod file;
pub(in crate::gateway) mod shell;

use super::*;
use base64::Engine as _;
use std::net::TcpStream;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

const UNAVAILABLE: Error = (
    409,
    "Code-mode shell is unavailable. Restart the chat and try again.",
);
const PREFIX: &str = "script-cell-";
const LOG_LIMIT: usize = 64 << 10;

impl Chat<'_> {
    pub(super) fn exec_log(&mut self, path: &str, body: &Value, parent: &str) -> Api<Value> {
        if self.agent.is_none() {
            return Err(UNAVAILABLE);
        }
        let cell = field(body, "cell");
        match path {
            "/exec/script" => self.script_row(body, parent),
            "/exec/start" => {
                controls::fields(body, &["cell", "title", "input"])?;
                let id = format!("cell-{}", token().map_err(|_| FAILED)?);
                let mut row = json!({"sessionUpdate":"tool_call","toolCallId":id,"title":field(body,"title"),"kind":"other","status":"in_progress"});
                if let Some(input) = body.get("input").filter(|v| !v.is_null()) {
                    row["rawInput"] = input.clone();
                }
                self.exec_update("tool_call", row, cell)?;
                Ok(json!({"call":id}))
            }
            "/exec/done" => {
                controls::fields(body, &["cell", "call", "result", "error"])?;
                let result = &body["result"];
                let error = field(body, "error");
                let output = if error.is_empty() {
                    field(result, "output")
                } else {
                    error
                };
                let status =
                    if !error.is_empty() || result["exit_code"].as_i64().unwrap_or_default() != 0 {
                        "failed"
                    } else {
                        "completed"
                    };
                let start = output.ceil_char_boundary(output.len().saturating_sub(LOG_LIMIT));
                self.exec_update("tool_call_update", json!({"sessionUpdate":"tool_call_update","toolCallId":field(body,"call"),"status":status,"rawOutput":&output[start..]}), cell)?;
                Ok(json!({"done":true}))
            }
            _ => Err((404, "404 page not found")),
        }
    }

    fn script_row(&mut self, body: &Value, parent: &str) -> Api<Value> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Update {
            #[serde(default)]
            cell_id: String,
            code: Option<String>,
            #[serde(default)]
            result: Value,
            images: Option<Vec<Image>>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Image {
            data: Option<String>,
            mime_type: Option<String>,
        }
        #[derive(Deserialize)]
        struct ResultFields<'a> {
            cell_id: &'a str,
            running: Option<bool>,
            error: Option<&'a str>,
        }
        let update = Update::deserialize(body).map_err(|_| BAD)?;
        let id = update.cell_id;
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err((409, "invalid script cell ID"));
        }
        let call = format!("{PREFIX}{id}");
        let images = update
            .images
            .into_iter()
            .flatten()
            .map(|image| {
                let data = image.data.unwrap_or_default();
                base64::engine::general_purpose::STANDARD
                    .decode(data.replace(['\r', '\n'], ""))
                    .map(|bytes| (bytes, image.mime_type))
                    .map_err(|_| BAD)
            })
            .collect::<Api<Vec<_>>>()?;
        if let Some(code) = update.code {
            let mut row = json!({"sessionUpdate":"tool_call","toolCallId":call,"title":"execute","kind":"other","status":"in_progress"});
            if code.len() <= 512 << 10 {
                row["rawInput"] = json!({"code":code});
            }
            self.exec_update("tool_call", row, "")?;
        } else {
            let result = &update.result;
            let parsed = ResultFields::deserialize(result)
                .map_err(|_| (409, "invalid script cell result"))?;
            if parsed.cell_id != id {
                return Err((409, "invalid script cell result"));
            }
            let status = if parsed.running == Some(true) {
                "in_progress"
            } else if parsed.error.unwrap_or_default().is_empty() {
                "completed"
            } else {
                "failed"
            };
            let mut row = json!({"sessionUpdate":"tool_call_update","toolCallId":call,"title":"execute","status":status,"rawOutput":result});
            let mut content = Vec::new();
            for (bytes, mime) in images {
                let saved = if blobs::mime(&bytes).starts_with("image/") {
                    blobs::keep(&self.endpoint.dir, &bytes)
                } else {
                    Err((415, "unsupported image type"))
                };
                let block = match saved {
                    Ok(saved) => {
                        let sha = field(&saved, "sha");
                        if let Err((status, _)) =
                            blobs::advertise(self.log.db, &self.endpoint.id, sha, bytes.len())
                        {
                            failure("worker.exec.script_image", status.into(), parent);
                        }
                        let mut block = json!({"type":"image","blob":format!("sha256:{sha}")});
                        if let Some(mime) = mime.filter(|mime| !mime.is_empty()) {
                            block["mimeType"] = json!(mime);
                        }
                        block
                    }
                    Err((status, error)) => {
                        failure("worker.exec.script_image", status.into(), parent);
                        let reason = match status {
                            415 | 507 => error,
                            _ => "could not store it",
                        };
                        json!({"type":"text","text":format!("[image not shown: {reason}]")})
                    }
                };
                content.push(json!({"type":"content","content":block}));
            }
            if !content.is_empty() {
                row["content"] = Value::Array(content);
            }
            self.exec_update("tool_call_update", row, "")?;
        }
        Ok(json!({"done":true}))
    }

    fn exec_update(&mut self, kind: &str, mut row: Value, cell: &str) -> Api<()> {
        if !cell.is_empty() {
            row["_cell"] = cell.into();
        }
        self.log.append(kind, row).map_err(|_| FAILED)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CommandRequest {
    cmd: String,
    cwd: Option<PathBuf>,
    timeout_ms: Option<i64>,
    #[serde(rename = "node")]
    _node: Option<String>,
    cell: Option<String>,
    machine: Option<String>,
    #[serde(rename = "project")]
    _project: Option<String>,
    file: Option<file::FileOp>,
}

struct Work {
    req: Request,
    input: CommandRequest,
    call: String,
    title: String,
    dir: PathBuf,
    env: BTreeMap<String, String>,
    hooks: PathBuf,
    target: String,
    session: String,
    home: PathBuf,
    bypass: bool,
    ask: bool,
    socket: Option<TcpStream>,
    agent: std::sync::Weak<terminal::Group>,
}

enum Event {
    Permit {
        id: String,
        title: String,
        decision: mpsc::SyncSender<bool>,
    },
    Finish {
        work: Box<Work>,
        result: Result<(Value, Vec<Value>)>,
    },
}

pub(super) struct Commands {
    signal: mpsc::Sender<Event>,
    updates: mpsc::Receiver<Event>,
    active: Arc<AtomicUsize>,
}

impl Commands {
    pub(super) fn running(&self) -> bool {
        self.active.load(Ordering::Acquire) != 0
    }
}

impl Default for Commands {
    fn default() -> Self {
        let (signal, updates) = mpsc::channel();
        Self {
            signal,
            updates,
            active: Arc::default(),
        }
    }
}

impl Chat<'_> {
    pub(super) fn exec_command(&mut self, req: Request, body: Value, ask: bool) {
        let unavailable = |req| fail(req, UNAVAILABLE.0, UNAVAILABLE.1);
        let Some(agent) = self.agent.as_ref() else {
            return unavailable(req);
        };
        let Ok(input) = serde_json::from_value::<CommandRequest>(body) else {
            return fail(req, BAD.0, BAD.1);
        };
        let Some(slot) =
            crate::gateway::worker_conversation::DispatchSlot::take(&self.exec_commands.active, 32)
        else {
            return fail(req, 503, "too many running commands");
        };
        let Ok(call) = token() else {
            return unavailable(req);
        };
        let (prefix, kind, raw) = match &input.file {
            Some(op) if !ask => (
                "file",
                if op.mutates() { "edit" } else { "read" },
                json!(op),
            ),
            _ => ("sh", "execute", json!({"command":input.cmd})),
        };
        let call = format!("{prefix}-{call}");
        let title = if ask {
            format!(
                "{}: {}",
                input.machine.as_deref().unwrap_or_default(),
                input.cmd
            )
        } else {
            input
                .file
                .as_ref()
                .map_or_else(|| input.cmd.clone(), file::FileOp::title)
        };
        let cell = input.cell.as_deref().unwrap_or_default();
        let row = json!({"sessionUpdate":"tool_call","toolCallId":call,"title":title,"kind":kind,"status":"in_progress","rawInput":raw});
        let target = field(&self.launch.session, "harness").to_owned();
        let hooks = agent.prepared.plugin_dir.join(if target == "opencode" {
            "agentpack-hooks/assets"
        } else {
            "hooks/_packages"
        });
        let dir = input.cwd.as_deref().map_or_else(
            || self.launch.directory.clone(),
            |dir| self.launch.directory.join(dir),
        );
        let socket = req.upgrade_socket().ok();
        if let Some(socket) = &socket {
            if socket
                .set_read_timeout(Some(Duration::from_millis(15)))
                .is_err()
            {
                return unavailable(req);
            }
        }
        let env = agent.shell_env.clone();
        let bypass = agent.permission.bypassing();
        let agent = Arc::downgrade(&agent.group);
        if let Err((status, message)) = self.exec_update("tool_call", row, cell) {
            return fail(req, status, message);
        }
        let work = Work {
            req,
            input,
            call,
            title,
            dir,
            env,
            hooks,
            target,
            session: self.log.id.clone(),
            home: self.home.to_path_buf(),
            bypass,
            ask,
            socket,
            agent,
        };
        let events = self.exec_commands.signal.clone();
        if thread::Builder::new()
            .name("code-command".into())
            .spawn(move || {
                let _slot = slot;
                let result = work.run(&events);
                let _ = events.send(Event::Finish {
                    work: Box::new(work),
                    result,
                });
            })
            .is_err()
        {
            failure("worker.exec", 500, "");
        }
    }

    pub(super) fn exec_tick(&mut self) {
        while let Ok(event) = self.exec_commands.updates.try_recv() {
            match event {
                Event::Permit {
                    id,
                    title,
                    decision,
                } => {
                    let options = json!([{"id":"allow","label":"Allow","kind":"allow_once"},{"id":"reject","label":"Reject","kind":"reject_once"}]);
                    if self.log.append("permission_request", json!({"requestId":id,"toolCallId":id,"tool":"execute","summary":title,"options":options})).is_ok() {
                        self.pending.insert(id, (Value::Null, questions::Pending::Exec(decision)));
                    }
                }
                Event::Finish { work, result } => {
                    if self.pending.remove(&work.call).is_some()
                        && self
                            .log
                            .append(
                                "permission_result",
                                json!({"requestId":work.call,"optionId":""}),
                            )
                            .is_err()
                    {
                        failure("worker.exec", 500, header(&work.req, "traceparent"));
                    }
                    if !work.ask || result.is_err() {
                        let (status, text) = match &result {
                            Ok((value, _)) if value["exit_code"] == 0 => {
                                ("completed", field(value, "output").to_owned())
                            }
                            Ok((value, _)) => ("failed", field(value, "output").to_owned()),
                            Err(error) => ("failed", error.to_string()),
                        };
                        let output =
                            &text[text.ceil_char_boundary(text.len().saturating_sub(LOG_LIMIT))..];
                        let mut row = json!({"sessionUpdate":"tool_call_update","toolCallId":work.call,"status":status,"rawOutput":output});
                        if work.input.file.is_some() && !work.ask {
                            let content = match &result {
                                Ok((_, diffs)) => json!(diffs),
                                Err(_) => {
                                    json!([{"type":"content","content":{"type":"text","text":output}}])
                                }
                            };
                            row.as_object_mut().unwrap().remove("rawOutput");
                            row["content"] = content;
                        }
                        if self
                            .exec_update(
                                "tool_call_update",
                                row,
                                work.input.cell.as_deref().unwrap_or_default(),
                            )
                            .is_err()
                        {
                            failure("worker.exec", 500, header(&work.req, "traceparent"));
                        }
                    }
                    match result {
                        Ok((value, _)) => reply(work.req, value),
                        Err(error) => {
                            failure("worker.exec", 409, header(&work.req, "traceparent"));
                            respond(
                                work.req,
                                409,
                                "text/plain; charset=utf-8",
                                format!("{error}\n"),
                            );
                        }
                    }
                }
            }
        }
    }
}

impl Work {
    fn active(&self) -> bool {
        self.agent.strong_count() > 0 && shell::alive(self.socket.as_ref())
    }

    fn run(&self, events: &mpsc::Sender<Event>) -> Result<(Value, Vec<Value>)> {
        if !self.active() {
            return Err("context canceled".into());
        }
        let op = self.input.file.as_ref();
        if !self.ask {
            if let Some(op) = op {
                op.pre(&self.dir, &self.hooks, &self.target, &self.session)?;
            } else {
                crate::launch::hook::code_command(
                    &self.hooks,
                    &self.target,
                    "PreToolUse",
                    &self.dir,
                    &self.session,
                    ("Bash", json!({"command":self.input.cmd})),
                    None,
                )?;
            }
        }
        if !self.bypass && (self.ask || op.is_none_or(file::FileOp::mutates)) {
            let (decision, reply) = mpsc::sync_channel(1);
            events
                .send(Event::Permit {
                    id: self.call.clone(),
                    title: self.title.clone(),
                    decision,
                })
                .map_err(|_| "context canceled")?;
            let expires = Instant::now() + Duration::from_secs(30 * 60);
            loop {
                match reply.recv_timeout(Duration::from_millis(75)) {
                    Ok(true) => break,
                    Ok(false) => return Err("permission denied".into()),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err("context canceled".into());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout)
                        if !self.active() || Instant::now() >= expires =>
                    {
                        return Err("context canceled".into());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                }
            }
        }
        if !self.active() {
            return Err("context canceled".into());
        }
        if self.ask {
            return Ok((json!({"call":self.call}), Vec::new()));
        }
        if let Some(op) = op {
            return op.run(&self.dir, Some(&self.hooks), &self.target, &self.session);
        }
        let timeout = Duration::from_millis(
            self.input
                .timeout_ms
                .filter(|ms| *ms > 0)
                .unwrap_or(600_000)
                .min(1_800_000) as u64,
        );
        let mut env = self.env.clone();
        env.remove("AGENTPACK_MASKED_ENV");
        // Secrets given to agents and those named in this chat, masked in the output.
        env.extend(
            session_environment(&self.home, &self.session, false)
                .map_err(|_| "could not read this chat's Vault secrets and Git identity")?,
        );
        let output = shell::run(&self.dir, &env, &self.input.cmd, timeout, || self.active())?;
        let _ = crate::launch::hook::code_command(
            &self.hooks,
            &self.target,
            "PostToolUse",
            &self.dir,
            &self.session,
            ("Bash", json!({"command":self.input.cmd})),
            Some(&output),
        );
        Ok((output, Vec::new()))
    }
}
