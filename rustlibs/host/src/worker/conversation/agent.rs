use super::*;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader},
    process::{Child, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
};

const MAX_FRAME: u64 = 4 << 20;
enum Frame {
    Data(Value),
    Oversize,
    Drained,
}
fn read_frames(reader: impl Read, tx: SyncSender<Frame>) -> Result<()> {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = reader
            .by_ref()
            .take(MAX_FRAME + 1)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(());
        }
        if size as u64 > MAX_FRAME {
            tx.send(Frame::Oversize)?;
            if !line.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
            }
            tx.send(Frame::Drained)?;
        } else if !line.iter().all(u8::is_ascii_whitespace) {
            tx.send(Frame::Data(serde_json::from_slice(&line)?))?;
        }
    }
}

pub(super) struct Agent {
    child: Child,
    group: terminal::Group,
    _lease: Option<fs::File>,
    tx: SyncSender<Value>,
    rx: Receiver<Frame>,
    drain: Option<Instant>,
    next: u64,
    pub session: String,
    pub capabilities: Value,
    pub terminals: terminal::Pool,
    pub steering: bool,
}
impl Drop for Agent {
    fn drop(&mut self) {
        if self.group.kill().is_err() || self.child.wait().is_err() {
            failure("worker.acp_agent", 500, "");
        }
    }
}

fn recipe(target: &str, op: u32, args: &[&str]) -> Result<Vec<String>> {
    let library = libraries::load_pinned(&format!("harness_{target}"))?;
    let mut handle = library.allocate()?;
    let fields: Vec<_> = args.iter().map(|s| s.as_bytes()).collect();
    let (status, [data]) = handle.invoke(op, &fields, 1 << 20)?;
    if status != ap_abi::ERR_OK {
        return Err("unsupported ACP launch recipe".into());
    }
    Ok(std::str::from_utf8(&data)?
        .split('\0')
        .map(str::to_string)
        .collect())
}
impl Agent {
    pub fn spawn(
        launch: &Launch,
        home: &Path,
        env: &BTreeMap<String, String>,
        load: &str,
        log: &mut store::Log,
    ) -> Result<Self> {
        let info = &launch.session;
        let target = field(info, "harness");
        let workspace = launch.directory.to_str().ok_or("invalid workspace")?;
        let tools = info["tools"] == true;
        let code = tools && info["replace_shell"] == true;
        let replace = (tools && info["keep_native_subagents"] != true).to_string();
        let kind = if code { "code-acp" } else { "acp" };
        let key = match target {
            "cursor" => "CURSOR_AGENT_PATH".into(),
            "claude" => "CLAUDE_CODE_PATH".into(),
            "opencode" | "codex" | "omp" | "agy" | "grok" => {
                format!("{}_PATH", target.to_ascii_uppercase())
            }
            _ => return Err("unsupported harness".into()),
        };
        let binary = env
            .get(&key)
            .map(String::as_str)
            .unwrap_or(if target == "cursor" {
                "cursor-agent"
            } else {
                target
            });
        let mut cmd = Command::new(binary);
        let mut auth = None;
        let mut lease = None;
        let mut steering = false;
        let mut extra = BTreeMap::<String, String>::new();
        match target {
            "claude" | "codex" => {
                let plan = if target == "claude" {
                    recipe(target, 11, &[&replace])?
                } else {
                    recipe(target, 12, &[&replace, &code.to_string()])?
                };
                let pin = plan.first().ok_or("empty bootstrap")?;
                let (adapter, lock) = cache::verified_adapter(home, pin)?;
                lease = Some(lock);
                cmd = Command::new("node");
                cmd.arg(adapter);
                steering = plan.get(2).is_some_and(|s| s == "true");
                if target == "claude" {
                    extra.insert("CLAUDE_CODE_EXECUTABLE".into(), binary.into());
                    if plan
                        .get(5)
                        .is_some_and(|s| s == "CLAUDE_CODE_DISABLE_WORKFLOWS=1")
                    {
                        extra.insert("CLAUDE_CODE_DISABLE_WORKFLOWS".into(), "1".into());
                    }
                } else if let [_, _, _, _, _, agents, catalog, _, _] = plan.as_slice() {
                    let mut config: Value =
                        serde_json::from_str(env.get("CODEX_CONFIG").map_or("{}", String::as_str))?;
                    if !config.is_object() {
                        return Err("invalid Codex config".into());
                    }
                    if !agents.is_empty() {
                        config[agents] = json!(false);
                    }
                    if !catalog.is_empty() && config[catalog].is_null() {
                        return Err("code mode needs a staged Codex model catalog".into());
                    }
                    extra.insert("CODEX_CONFIG".into(), config.to_string());
                } else {
                    return Err("invalid Codex bootstrap".into());
                }
            }
            "opencode" => {
                let plan = recipe(target, 3, &[])?;
                cmd.arg(plan.first().ok_or("empty OpenCode recipe")?);
            }
            _ => {
                let (plan, start) = match target {
                    "agy" => (recipe(target, 8, &[kind, "normal", workspace])?, 3),
                    "cursor" => {
                        if code {
                            extra.insert("AGENTPACK_CODE_MODE".into(), "1".into());
                        }
                        (recipe(target, 6, &["acp", workspace, "false"])?, 1)
                    }
                    "grok" => {
                        let grok = env
                            .get("GROK_HOME")
                            .map(String::as_str)
                            .ok_or("Grok home missing")?;
                        let plan =
                            recipe(target, 14, &[grok, workspace, "false", &code.to_string()])?;
                        auth = plan.get(1).cloned();
                        (plan, 4)
                    }
                    "omp" => {
                        let bundle = env.get("OMP_PLUGIN_DIR").map_or(workspace, String::as_str);
                        (
                            recipe(
                                target,
                                7,
                                &[
                                    if code && replace == "false" {
                                        "code-acp-with-task"
                                    } else {
                                        kind
                                    },
                                    bundle,
                                    "",
                                    "false",
                                ],
                            )?,
                            1,
                        )
                    }
                    _ => unreachable!(),
                };
                if plan.first().is_none_or(|tag| tag != "plan") || plan.len() <= start {
                    return Err("invalid harness recipe".into());
                }
                cmd.args(&plan[start..]);
            }
        }
        cmd.env_clear()
            .envs(env)
            .envs(extra)
            .env("PWD", workspace)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (group, mut child) = terminal::Group::spawn(&mut cmd)?;
        let mut input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (frames, rx) = mpsc::sync_channel(8);
        let (tx, writes) = mpsc::sync_channel::<Value>(4);
        thread::spawn(move || {
            if read_frames(output, frames).is_err() {
                failure("acp.adapt_later", 500, "");
            }
        });
        thread::spawn(move || {
            for frame in writes {
                if serde_json::to_writer(&mut input, &frame).is_err()
                    || input.write_all(b"\n").is_err()
                {
                    failure("acp.deliver", 500, "");
                    break;
                }
            }
        });
        let mut agent = Self {
            group,
            child,
            _lease: lease,
            tx,
            rx,
            drain: None,
            next: 0,
            session: String::new(),
            capabilities: Value::Null,
            terminals: Default::default(),
            steering,
        };
        let init=agent.rpc("initialize",json!({"protocolVersion":1,"clientCapabilities":{"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}},"fs":{"readTextFile":true,"writeTextFile":true},"terminal":true,"elicitation":{"form":{},"url":{}},"session":{"configOptions":{"boolean":{}},"notices":{},"compaction":{}},"subagents":{}}}),log)?;
        agent.capabilities = init["agentCapabilities"].clone();
        if let Some(method) = auth {
            if !init["authMethods"]
                .as_array()
                .is_some_and(|a| a.iter().any(|m| m["id"] == method))
            {
                return Err("missing authentication method".into());
            }
            agent.rpc("authenticate", json!({"methodId":method}), log)?;
        }
        let mut params = json!({"cwd":workspace,"mcpServers":[]});
        let fork = &launch.fork_session_id;
        let mut result = if !load.is_empty() {
            if agent.capabilities["loadSession"] != true {
                return Err("resume unsupported".into());
            }
            params["sessionId"] = json!(load);
            agent.session = load.into();
            agent.rpc("session/load", params, log)?
        } else {
            let method = if fork.is_empty() {
                "session/new"
            } else {
                params["sessionId"] = json!(fork);
                "session/fork"
            };
            let result = agent.rpc(method, params, log)?;
            agent.session = field(&result, "sessionId").into();
            if agent.session.is_empty() || agent.session == *fork {
                return Err("invalid native session ID".into());
            }
            result
        };
        let mut config = json!({});
        for k in ["configOptions", "modes"] {
            if let Some(v) = result.get_mut(k) {
                config[k] = v.take();
            }
        }
        log.append("agent_configuration", config)?;
        Ok(agent)
    }
    fn rpc(&mut self, method: &str, params: Value, log: &mut store::Log) -> Result<Value> {
        let id = self.request(method, params)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let Some(frame) = self.frame(log)? else {
                if Instant::now() > deadline {
                    return Err("ACP handshake timeout".into());
                }
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            if frame["method"].is_null() && frame["id"] == id {
                if !frame["error"].is_null() {
                    if frame["error"]["code"] == -32000 {
                        log.append(
                            "notice",
                            json!({"kind":"auth_required","title":"Sign in to continue"}),
                        )?;
                    }
                    return Err("ACP handshake refused".into());
                }
                return Ok(frame["result"].clone());
            }
            if !frame["id"].is_null() {
                self.reject(&frame["id"])?;
            } else if frame["method"] == "session/update"
                && (method != "session/load" || log.seq == 0)
            {
                let update = &frame["params"]["update"];
                log.append(field(update, "sessionUpdate"), update.clone())?;
            }
        }
    }
    pub fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next += 1;
        self.tx
            .try_send(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}))
            .map_err(|_| "agent unavailable")?;
        Ok(self.next)
    }
    pub fn cancel(&self, session: &str) -> Result<()> {
        self.tx
            .try_send(
                json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}),
            )
            .map_err(|_| "agent unavailable")?;
        Ok(())
    }
    pub fn answer(&self, id: &Value, result: Value) -> Result<()> {
        self.tx
            .try_send(json!({"jsonrpc":"2.0","id":id,"result":result}))
            .map_err(|_| "agent unavailable")?;
        Ok(())
    }
    pub fn reject(&self, id: &Value) -> Result<()> {
        self.tx.try_send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"request unavailable"}})).map_err(|_|"agent unavailable")?;
        Ok(())
    }
    pub fn frame(&mut self, log: &mut store::Log) -> Result<Option<Value>> {
        match self.rx.try_recv() {
            Ok(Frame::Data(v)) => return Ok(Some(v)),
            Ok(Frame::Oversize) => {
                log.loss()?;
                self.drain = Some(Instant::now() + Duration::from_secs(10));
            }
            Ok(Frame::Drained) => self.drain = None,
            Err(TryRecvError::Disconnected) => return Err("agent disconnected".into()),
            Err(TryRecvError::Empty) => {
                if self.drain.is_some_and(|d| Instant::now() >= d) {
                    self.group.kill()?;
                    return Err("oversize ACP frame timeout".into());
                }
            }
        }
        Ok(None)
    }
}
#[test]
fn oversized_frame_recovers_at_newline() -> Result<()> {
    let (sender, rx) = mpsc::sync_channel(4);
    let mut data = vec![b'x'; MAX_FRAME as usize + 1];
    data.extend(b"\n{}\n");
    read_frames(data.as_slice(), sender)?;
    assert!(matches!(rx.recv()?, Frame::Oversize));
    assert!(matches!(rx.recv()?, Frame::Drained));
    assert!(matches!(rx.recv()?, Frame::Data(_)));
    Ok(())
}
