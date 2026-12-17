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
    harness: Handle,
    child_updates: Option<String>,
    pub prompt_steers: bool,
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

fn recipe(handle: &mut Handle, op: u32, args: &[&str]) -> Result<Vec<String>> {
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
        let mut harness = libraries::load_pinned(&format!("harness_{target}"))?.allocate()?;
        let mut child_updates = None;
        let mut cmd = Command::new(binary);
        let mut auth = None;
        let mut lease = None;
        let mut steering = false;
        let mut extra = BTreeMap::<String, String>::new();
        match target {
            "claude" | "codex" => {
                let plan = if target == "claude" {
                    recipe(&mut harness, 11, &[&replace])?
                } else {
                    recipe(&mut harness, 12, &[&replace, &code.to_string()])?
                };
                let pin = plan.first().ok_or("empty bootstrap")?;
                let (adapter, lock) = cache::ensure_adapter(home, pin)?;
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
                let plan = recipe(&mut harness, 3, &[])?;
                cmd.arg(plan.first().ok_or("empty OpenCode recipe")?);
                child_updates = plan.get(1).cloned();
            }
            _ => {
                let (plan, start) = match target {
                    "agy" => (recipe(&mut harness, 8, &[kind, "normal", workspace])?, 3),
                    "cursor" => {
                        if code {
                            extra.insert("AGENTPACK_CODE_MODE".into(), "1".into());
                        }
                        (recipe(&mut harness, 6, &["acp", workspace, "false"])?, 1)
                    }
                    "grok" => {
                        let grok = env
                            .get("GROK_HOME")
                            .map(String::as_str)
                            .ok_or("Grok home missing")?;
                        let plan = recipe(
                            &mut harness,
                            14,
                            &[grok, workspace, "false", &code.to_string()],
                        )?;
                        auth = plan.get(1).cloned();
                        (plan, 4)
                    }
                    "omp" => {
                        let bundle = env.get("OMP_PLUGIN_DIR").map_or(workspace, String::as_str);
                        (
                            recipe(
                                &mut harness,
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
            harness,
            child_updates,
            prompt_steers: false,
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
        if code && target == "grok" {
            let method = if load.is_empty() {
                "session/new"
            } else {
                "session/load"
            };
            let plan = recipe(&mut agent.harness, 10, &[method])?;
            params["_meta"] = json!({"agentProfile":serde_json::from_str::<Value>(&plan[0])?});
        }
        if target == "agy" {
            let info = &init["agentInfo"];
            if let Ok(v) =
                semver::Version::parse(field(info, "version").trim().trim_start_matches('v'))
            {
                let meta = agent.capabilities["_meta"].get("antigravity").is_some();
                agent.prompt_steers = recipe(
                    &mut agent.harness,
                    9,
                    &[
                        field(info, "name"),
                        &meta.to_string(),
                        &v.major.to_string(),
                        &v.minor.to_string(),
                        &v.patch.to_string(),
                        &(!v.pre.is_empty()).to_string(),
                    ],
                )? == ["1"];
            }
        }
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
    pub fn refuse(&mut self, info: &Value, call: &Value) -> Result<bool> {
        if info["replace_shell"] != true || info["tools"] != true {
            return Ok(false);
        }
        match field(info, "harness") {
            "cursor" => Ok(recipe(&mut self.harness, 9, &[field(call, "kind")])? == ["1"]),
            "grok" => Ok(recipe(
                &mut self.harness,
                15,
                &[field(&call["rawInput"], "tool_name")],
            )? == ["refuse"]),
            _ => Ok(false),
        }
    }
    pub fn adapt(&mut self, target: &str, frame: &mut Value, log: &mut Log) -> Result<bool> {
        let method = field(frame, "method");
        if target == "grok" && !method.is_empty() {
            let plan = recipe(
                &mut self.harness,
                11,
                &[method, &frame["params"].is_object().to_string()],
            )?;
            match plan[0].as_str() {
                "drop" => return Ok(false),
                "session/update" => frame["method"] = json!("session/update"),
                _ => {}
            }
        }
        if frame["method"] != "session/update" {
            return Ok(true);
        }
        let p = &frame["params"];
        if target == "agy" && p["update"]["sessionUpdate"] == "agent_message_chunk" {
            let text = field(&p["update"]["content"], "text");
            if text.contains("quota reached") && recipe(&mut self.harness, 5, &[text])? == ["1"] {
                log.append("notice",json!({"severity":"error","title":"Antigravity quota reached","description":text.trim()}))?;
            }
        }
        if let Some(raw) = self
            .child_updates
            .as_ref()
            .and_then(|key| p["_meta"].get(key))
        {
            if recipe(&mut self.harness, 8, &[&raw.is_array().to_string()])? == ["drop"] {
                return Ok(false);
            }
            for item in raw.as_array().into_iter().flatten() {
                let ids = ["groupId", "groupedId", "groupedToolCallId", "toolCallId"]
                    .map(|key| field(item, key));
                let choice = recipe(&mut self.harness, 4, &ids)?;
                if let Some(id) = choice[0].parse::<usize>().ok().and_then(|i| ids.get(i)) {
                    let mut group = item.clone();
                    group["toolCallId"] = json!(id);
                    log.append("tool_call", group)?;
                }
            }
        }
        Ok(true)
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
