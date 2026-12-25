use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader},
    process::{Child, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
};

const MAX_FRAME: u64 = 4 << 20;
enum Frame {
    Data(Value),
    Oversize,
}
pub(super) fn auth_required(error: &Value) -> bool {
    fn revoked(message: &str) -> bool {
        message.contains("access token could not be refreshed")
            || message.contains("refresh token was revoked")
    }
    error["code"] == -32000
        || revoked(field(error, "message"))
        || (!error["data"].is_null() && revoked(&error["data"].to_string()))
}

pub(super) fn sign_in_notice(target: &str, title: &str) -> Value {
    use crate::gateway::credentials::harnesses::HarnessKind;
    let methods = HarnessKind::from_name(target)
        .map(|h| h.methods())
        .unwrap_or_default();
    let description = if target == "opencode" {
        "Sign in again or choose a model you are already signed in to.".into()
    } else {
        format!("{} needs you to sign in again.", display_name(target))
    };
    json!({"sessionUpdate":"notice","severity":"error","code":"auth_required","title":title,"harness":target,"methods":methods,"description":description})
}
fn read_frames(
    reader: impl Read,
    tx: SyncSender<Frame>,
    group: std::sync::Weak<terminal::Group>,
    deadline: Duration,
) -> Result<()> {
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
                // The worker can be serving a slow HTTP upload while the reader is stuck.
                let (done, timer) = mpsc::channel::<()>();
                let target = group.clone();
                thread::spawn(move || {
                    if matches!(
                        timer.recv_timeout(deadline),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        if let Some(group) = target.upgrade() {
                            failure("acp.frame_timeout", 408, "");
                            if group.kill().is_err() {
                                failure("acp.frame_kill", 500, "");
                            }
                        }
                    }
                });
                reader.skip_until(b'\n')?;
                drop(done);
            }
        } else if !line.iter().all(u8::is_ascii_whitespace) {
            tx.send(Frame::Data(serde_json::from_slice(&line)?))?;
        }
    }
}

pub(super) struct Agent {
    child: Child,
    harness: Handle,
    child_updates: Option<String>,
    codex_index: Option<PathBuf>,
    retry: Option<history::Retry>,
    pub children: BTreeMap<String, bool>,
    pub goals: goal::Support,
    pub permission: options::Permissions,
    pub config: Value,
    pub commands: Value,
    version: String,
    pub repaired: bool,
    pub prompt_steers: bool,
    pub(super) group: Arc<terminal::Group>,
    pub(super) shell_env: BTreeMap<String, String>,
    dir: PathBuf,
    _lease: Option<fs::File>,
    startup_cancel: Option<PathBuf>,
    pub prepared: crate::launch::PreparedLaunch,
    tx: SyncSender<Value>,
    rx: Receiver<Frame>,
    next: u64,
    pub session: String,
    pub capabilities: Value,
    pub terminals: terminal::Pool,
    pub steering: bool,
}
impl Drop for Agent {
    fn drop(&mut self) {
        if self.group.kill().is_err() {
            failure("worker.acp_agent", 500, "");
            let _ = self.child.kill();
        }
        if self.child.wait().is_err() {
            failure("worker.acp_agent", 500, "");
        } else if self.prepared.after_exit().is_err() {
            failure("worker.acp_finish", 500, "");
        }
    }
}

pub(super) fn recipe(handle: &mut Handle, op: u32, args: &[&str]) -> Result<Vec<String>> {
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
struct Connected {
    agent: Agent,
    params: Value,
    init: Value,
    code: bool,
    native: Option<PathBuf>,
    staged_codex: Option<PathBuf>,
}

impl Agent {
    fn connect(
        launch: &Launch,
        home: &Path,
        setup: PreparedAgent,
        mut log: Option<&mut store::Log>,
        relay: Option<&relay::Relay>,
        owner_authorized: bool,
    ) -> Result<Connected> {
        let PreparedAgent {
            mut env,
            projected,
            mut prepared,
        } = setup;
        let info = &launch.session;
        let target = field(info, "harness");
        if let Some(log) = log.as_deref_mut() {
            crate::gateway::sessions::launch_step(log.db, &log.id, "sign_in")?;
        }
        prepared.before_spawn(home, owner_authorized, &mut env)?;
        let env = &env;
        let workspace = launch.directory.to_str().ok_or("invalid workspace")?;
        let tools = info["tools"] == true && relay.is_some();
        let code = tools && info["replace_shell"] == true;
        let replace = (tools && info["keep_native_subagents"] != true).to_string();
        let kind = if code { "code-acp" } else { "acp" };
        let key = match target {
            "cursor" => "CURSOR_AGENT_PATH".into(),
            "claude"
                if env
                    .get("CLAUDE_CODE_EXECUTABLE")
                    .is_some_and(|s| !s.trim().is_empty()) =>
            {
                "CLAUDE_CODE_EXECUTABLE".into()
            }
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
        #[cfg(windows)]
        if target == "cursor" {
            let executable = if env.contains_key(&key) {
                crate::launch::resolve_binary("", binary)?
            } else {
                crate::gateway::credentials::harnesses::HarnessKind::Cursor
                    .resolve_executable()
                    .ok_or("Cursor is not installed")?
            };
            cmd = Command::new(executable);
        }
        let mut auth = None;
        let mut lease = None;
        let mut steering = false;
        let mut params = json!({"cwd":workspace,"mcpServers":[]});
        let plugin = prepared.plugin_dir.as_path();
        let mut extra = BTreeMap::<String, String>::new();
        match options::claude_sign_in(home, env, target, binary, &mut harness) {
            Ok(Some((key, value))) => {
                extra.insert(key, value);
            }
            Ok(None) => (),
            Err(_) => failure("acp.claude_auth", 500, ""),
        }
        let native = std::env::home_dir().map(|dir| dir.join(format!(".{target}")));
        let mut codex_index = native.clone().filter(|_| target == "codex");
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
                cmd.arg(&adapter);
                steering = plan.get(2).is_some_and(|s| s == "true");
                if target == "claude" {
                    let options = options::claude(&mut harness, plugin, &replace, code)?;
                    if options != json!({}) {
                        params["_meta"]["claudeCode"]["options"] = options;
                    }
                    extra.insert("CLAUDE_CODE_EXECUTABLE".into(), binary.into());
                    if plan
                        .get(5)
                        .is_some_and(|s| s == "CLAUDE_CODE_DISABLE_WORKFLOWS=1")
                    {
                        extra.insert("CLAUDE_CODE_DISABLE_WORKFLOWS".into(), "1".into());
                    }
                } else if let [_, _, _, _, _, agents, catalog, prefix, suffix] = plan.as_slice() {
                    let mut config: Value =
                        serde_json::from_str(env.get("CODEX_CONFIG").map_or("{}", String::as_str))?;
                    if !config.is_object() {
                        return Err("invalid Codex config".into());
                    }
                    if let Some(path) = config["sqlite_home"].as_str() {
                        codex_index = Some(PathBuf::from(path));
                    } else {
                        config["sqlite_home"] = json!(codex_index);
                    }
                    if !agents.is_empty() {
                        config[agents] = json!(false);
                    }
                    if !catalog.is_empty() {
                        let root = env.get("CODEX_HOME").ok_or("missing Codex home")?;
                        config[catalog] = json!(options::catalog(
                            &mut harness,
                            &adapter,
                            Path::new(root),
                            env
                        )?);
                        for name in options::code_servers(
                            &prepared.staged.join("plugins/agentpack-bundle"),
                            "codex",
                        )? {
                            config[format!("{prefix}{name}{suffix}")] = json!(false);
                        }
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
                    "agy" => {
                        let plan = recipe(&mut harness, 8, &[kind, "normal", workspace])?;
                        let seconds = plan
                            .get(2)
                            .and_then(|delay| delay.strip_suffix('s'))
                            .ok_or("invalid settle delay")?
                            .parse::<u32>()?;
                        if let Some(log) = log.as_deref_mut() {
                            log.fold.settle.enable(Duration::from_secs(seconds.into()));
                        }
                        (plan, 3)
                    }
                    "cursor" => {
                        if code {
                            extra.insert("AGENTPACK_CODE_MODE".into(), "1".into());
                        }
                        let mut plan = recipe(&mut harness, 6, &["acp", workspace, "false"])?;
                        // A chat has no terminal to ask in; the person chose the folder.
                        if !plan.is_empty() {
                            plan.insert(1, "--trust".into());
                        }
                        (plan, 1)
                    }
                    "grok" => {
                        let grok = env
                            .get("GROK_HOME")
                            .map(String::as_str)
                            .ok_or("Grok home missing")?;
                        if !options::grok_login(home, Path::new(grok))? {
                            if let Some(log) = log.as_deref_mut() {
                                log.append(
                                    "notice",
                                    sign_in_notice(target, "Sign in to continue"),
                                )?;
                            }
                            return Err("Grok ACP requires a stored login".into());
                        }
                        let plan = recipe(
                            &mut harness,
                            14,
                            &[grok, workspace, "false", &code.to_string()],
                        )?;
                        auth = plan.get(1).cloned();
                        (plan, 4)
                    }
                    "omp" => {
                        let bundle = plugin.to_str().ok_or("invalid OMP bundle path")?;
                        let overlay = home.join("omp/settings.yml");
                        let settings = if overlay.try_exists()? {
                            overlay.to_str().ok_or("invalid OMP overlay")?
                        } else {
                            ""
                        };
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
                                    settings,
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
        // A gateway launched by the agent must discard the harness overlay and account secrets.
        extra.insert("PWD".into(), workspace.into());
        let worker_key = |key: &str| {
            key.eq_ignore_ascii_case("AGENTPACK_SESSION_WORKER")
                || key.eq_ignore_ascii_case("AGENTPACK_SESSION_ID")
        };
        let mut shared: BTreeSet<&str> = env
            .get("AGENTPACK_SHARED_ENV")
            .into_iter()
            .flat_map(|s| s.split(','))
            .filter(|s| !s.is_empty() && !worker_key(s))
            .collect();
        for (key, value) in &extra {
            if env.get(key) != Some(value) {
                shared.insert(key);
            }
        }
        let names = shared.into_iter().collect::<Vec<_>>().join(",");
        // Masked Vault values reach code mode commands from the gateway on each command, not from this snapshot.
        let masked = env.get("AGENTPACK_MASKED_ENV");
        let shell_env = env
            .iter()
            .filter(|(key, _)| {
                !worker_key(key)
                    && !projected.contains(key.as_str())
                    && !masked.is_some_and(|s| s.split(',').any(|name| name == *key))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        cmd.env_clear()
            .envs(env.iter().filter(|(k, _)| !worker_key(k)))
            .envs(extra)
            .env("AGENTPACK_SHARED_ENV", names)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(log) = log.as_deref_mut() {
            crate::gateway::sessions::launch_step(log.db, &log.id, "startup")?;
        }
        let (group, mut child) = terminal::Group::spawn(&mut cmd)?;
        let group = Arc::new(group);
        let watched = Arc::downgrade(&group);
        let mut input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (frames, rx) = mpsc::sync_channel(8);
        let (tx, writes) = mpsc::sync_channel::<Value>(4);
        thread::spawn(move || {
            if read_frames(output, frames, watched, Duration::from_secs(10)).is_err() {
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
            shell_env,
            child,
            harness,
            child_updates,
            codex_index,
            retry: None,
            children: BTreeMap::new(),
            goals: Default::default(),
            permission: Default::default(),
            config: json!({}),
            commands: Value::Null,
            version: String::new(),
            repaired: false,
            prompt_steers: false,
            _lease: lease,
            startup_cancel: launch.startup_cancel.clone(),
            prepared,
            tx,
            rx,
            dir: log.as_ref().map_or_else(PathBuf::new, |log| {
                home.join("network/sessions").join(&log.id)
            }),
            next: 0,
            session: String::new(),
            capabilities: Value::Null,
            terminals: Default::default(),
            steering,
        };
        let deadline = Instant::now() + Duration::from_secs(45);
        let capabilities = json!({"protocolVersion":1,"clientCapabilities":{"_meta":{"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}},"fs":{"readTextFile":true,"writeTextFile":true},"terminal":true,"elicitation":{"form":{},"url":{}},"session":{"configOptions":{"boolean":{}},"notices":{},"compaction":{}},"subagents":{}}});
        let init = if let Some(log) = log.as_deref_mut() {
            crate::gateway::sessions::launch_step(log.db, &log.id, "handshake")?;
            agent.rpc("initialize", capabilities, log, false)?
        } else {
            agent.probe_rpc("initialize", capabilities, deadline)?
        };
        agent.goals = goal::Support::from_init(&init);
        agent.version = field(&init["agentInfo"], "version").into();
        agent.capabilities = init["agentCapabilities"].clone();
        if let Some(relay) = relay {
            params["mcpServers"] =
                relay.servers(agent.capabilities["mcpCapabilities"]["http"] == true);
        }
        if let Some(method) = auth {
            if !init["authMethods"]
                .as_array()
                .is_some_and(|a| a.iter().any(|m| m["id"] == method))
            {
                return Err("missing authentication method".into());
            }
            let params = json!({"methodId":method});
            if let Some(log) = log {
                agent.rpc("authenticate", params, log, false)?;
            } else {
                agent.probe_rpc("authenticate", params, deadline)?;
            }
        }
        let staged_codex = env.get("CODEX_HOME").map(PathBuf::from);
        Ok(Connected {
            agent,
            params,
            init,
            code,
            native,
            staged_codex,
        })
    }

    pub(super) fn list(
        launch: &Launch,
        home: &Path,
        setup: PreparedAgent,
        owner_authorized: bool,
    ) -> Result<Value> {
        let Connected { mut agent, .. } =
            Self::connect(launch, home, setup, None, None, owner_authorized)?;
        let params = json!({"cwd": launch.directory});
        agent.probe_rpc(
            "session/list",
            params,
            Instant::now() + Duration::from_secs(45),
        )
    }

    fn probe_rpc(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value> {
        let id = self.request(method, params)?;
        loop {
            match self
                .rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
            {
                Frame::Data(frame) if frame["method"].is_null() && frame["id"] == id => {
                    return frame
                        .get("result")
                        .cloned()
                        .ok_or_else(|| "ACP session probe refused".into());
                }
                Frame::Data(frame) if !frame["id"].is_null() => self.reject(&frame["id"])?,
                Frame::Data(_) => (),
                Frame::Oversize => return Err("oversized ACP session probe frame".into()),
            }
        }
    }

    pub fn spawn(
        launch: &Launch,
        home: &Path,
        setup: PreparedAgent,
        load: &str,
        log: &mut store::Log,
        relay: Option<&relay::Relay>,
        resume_only: bool,
    ) -> Result<Self> {
        let info = &launch.session;
        let target = field(info, "harness");
        let owner_authorized = matches!(target, "codex" | "grok" | "cursor")
            && crate::gateway::conversation::owns_worker_credentials(log.db, &log.id)
                .map_err(|_| "worker account lookup failed")?;
        let Connected {
            mut agent,
            mut params,
            init,
            code,
            native,
            staged_codex,
        } = Self::connect(launch, home, setup, Some(log), relay, owner_authorized)?;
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
        if info["crew_link"]["turn_chat"] == true {
            agent.steering = false;
            agent.prompt_steers = false;
        }
        if agent.steering || agent.prompt_steers {
            agent.capabilities["steering"] = json!(true);
        }
        let fork = &launch.fork_session_id;
        let thread = if load.is_empty() { fork.as_str() } else { load };
        if let (Some(native), Some(index)) = (&native, &agent.codex_index) {
            let staged = staged_codex.as_deref().unwrap_or(native);
            if let Some(message) =
                rollout::repair(&mut agent.harness, native, staged, index, thread)?
            {
                agent.repaired = true;
                log.append(
                    "notice",
                    json!({"title":"Recovered Codex conversation history","description":message}),
                )?;
            }
        }
        let mut result = if !load.is_empty() {
            if agent.capabilities["loadSession"] != true {
                return Err("resume unsupported".into());
            }
            params["sessionId"] = json!(load);
            agent.session = load.into();
            agent.rpc("session/load", params, log, !resume_only)?
        } else {
            let method = if fork.is_empty() {
                "session/new"
            } else {
                if !agent.capabilities["sessionCapabilities"]["fork"].is_object() {
                    return Err("fork unsupported".into());
                }
                params["sessionId"] = json!(fork);
                "session/fork"
            };
            let mut result = agent.rpc(method, params.clone(), log, false)?;
            agent.session = field(&result, "sessionId").into();
            if agent.session.is_empty() || agent.session == *fork {
                return Err("invalid native session ID".into());
            }
            if !fork.is_empty() && agent.capabilities["loadSession"] == true {
                params["sessionId"] = json!(agent.session);
                let loaded = agent.rpc("session/load", params, log, true)?;
                for key in ["configOptions", "modes"] {
                    if let Some(value) = loaded.get(key) {
                        result[key] = value.clone();
                    }
                }
            }
            result
        };
        let mut config = json!({});
        for k in ["configOptions", "modes"] {
            if let Some(v) = result.get_mut(k) {
                config[k] = v.take();
            }
        }
        agent.restore_config(log, &mut config, info, load.is_empty())?;
        agent.config = config;
        agent.snapshot(log)?;
        agent.startup_cancel = None;
        Ok(agent)
    }

    pub fn snapshot(&self, log: &mut Log) -> Result<()> {
        let config = self.permission.display(&self.config);
        let mut snapshot = json!({"config":config,"capabilities":self.capabilities});
        if !self.commands.is_null() {
            snapshot["commands"] = self.commands.clone();
        }
        // What the next chat in the folder starts from: a helper's model is not the person's choice.
        if execute(log.db,DB_EXEC,&[b"INSERT INTO agent_snapshots(node_id,harness,definition_root,mode,agent_version,snapshot,updated_at)
            SELECT node_id,harness,coalesce(nullif(definition_root,''),directory),coalesce(nullif(mode,''),'default'),?,?,? FROM sessions WHERE id=? AND parent_id=''
            ON CONFLICT DO UPDATE SET snapshot=excluded.snapshot,updated_at=excluded.updated_at WHERE snapshot<>excluded.snapshot",
            &text_param(&self.version),&text_param(&snapshot.to_string()),&integer(now()/1_000_000),&text_param(&log.id)]).is_err(){failure("worker.save_agent_snapshot",500,"");}
        log.append("agent_configuration", config)
    }
    pub fn config_call(&self, key: &str, value: &Value) -> (&'static str, Value) {
        if key == "mode" {
            (
                "session/set_mode",
                json!({"sessionId":self.session,"modeId":value}),
            )
        } else {
            (
                "session/set_config_option",
                json!({"sessionId":self.session,"configId":key,"value":value}),
            )
        }
    }
    fn apply_config(
        &mut self,
        log: &mut Log,
        config: &mut Value,
        key: &str,
        value: &Value,
    ) -> Result<()> {
        if self.permission.local(key, value) {
            self.permission.select(key, value);
            return Ok(());
        }
        if let Some(opt) = config["configOptions"]
            .as_array()
            .and_then(|a| a.iter().find(|o| o["id"] == key))
        {
            let valid = match field(opt, "type") {
                "boolean" => value.is_boolean(),
                "select" => value.is_string() && options::has_choice(&opt["options"], value),
                _ => false,
            };
            if !valid {
                return Err("unknown config choice".into());
            }
            if opt["currentValue"] == *value {
                return Ok(());
            }
        } else if key == "mode"
            && value.is_string()
            && options::has_choice(&config["modes"]["availableModes"], value)
        {
            if config["modes"]["currentModeId"] == *value {
                return Ok(());
            }
        } else {
            return Err("unavailable config".into());
        }
        let (method, params) = self.config_call(key, value);
        let result = self.rpc(method, params, log, false)?;
        self.permission.select(key, value);
        if key == "mode" {
            config["modes"]["currentModeId"] = value.clone();
        }
        if let Some(v) = result.get("configOptions") {
            config["configOptions"] = v.clone();
        }
        Ok(())
    }
    fn restore_config(
        &mut self,
        log: &mut Log,
        config: &mut Value,
        info: &Value,
        fresh: bool,
    ) -> Result<()> {
        self.permission = options::Permissions::from_config(
            config,
            matches!(field(info, "harness"), "cursor" | "agy"),
        );
        let (mode, exclude) = self.permission.defaults(log.db, info, config)?;
        let key = self.permission.key.clone();
        let mut wanted =
            options::restore_choices(log.db, &log.id, if exclude { &key } else { "" }, fresh)?;
        if !mode.is_empty()
            && !wanted.contains_key(&key)
            && self.apply_config(log, config, &key, &json!(mode)).is_err()
        {
            failure("worker.apply_permissions", 409, "")
        }
        if wanted.is_empty() {
            return Ok(());
        }
        fn role_key(config: &Value, role: &str) -> Option<String> {
            config["configOptions"]
                .as_array()?
                .iter()
                .find(|o| {
                    let mut category = field(o, "category");
                    if category.is_empty() {
                        category = field(o, "id");
                    }
                    let category = category.to_ascii_lowercase().replace([' ', '_', '-'], "");
                    o["type"] == "select"
                        && if role == "model" {
                            category == "model"
                        } else {
                            matches!(
                                category.as_str(),
                                "effort" | "reasoningeffort" | "thoughtlevel"
                            )
                        }
                })
                .map(|o| field(o, "id").to_owned())
        }
        if let Some(start) = wanted.remove("$start") {
            let mut patch = json!({"$start":null});
            for role in ["model", "effort"] {
                if field(&start, role).is_empty() {
                    continue;
                }
                let key = role_key(config, role).ok_or("selected chat option unavailable")?;
                let value = wanted.remove(&key).unwrap_or_else(|| start[role].clone());
                self.apply_config(log, config, &key, &value)?;
                patch[key] = value;
            }
            execute(log.db,DB_EXEC,&[b"UPDATE sessions SET wanted_config=json_patch(wanted_config,?) WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND archived_at=0",&text_param(&patch.to_string()),&text_param(&log.id)])?;
        }
        let model = role_key(config, "model");
        let mut choices: Vec<_> = wanted.into_iter().collect();
        choices.sort_by_key(|(key, _)| model.as_ref() != Some(key));
        for (key, value) in choices {
            if self.apply_config(log, config, &key, &value).is_err() {
                failure("worker.apply_saved_config", 409, "");
                log.append("notice",json!({"sessionUpdate":"notice","severity":"info","title":"A saved agent option could not be applied","description":key}))?;
            }
        }
        Ok(())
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
        if target == "cursor" && method.starts_with("cursor/") {
            let plan = recipe(
                &mut self.harness,
                5,
                &[method, &(!frame["id"].is_null()).to_string()],
            )?;
            if plan[0] == "drop" {
                return Ok(false);
            }
            log.append(
                &plan[0],
                frame.get("params").cloned().unwrap_or_else(|| json!({})),
            )?;
            let Some(forward) = plan.get(1) else {
                return Ok(false);
            };
            frame["method"] = json!(forward);
            return Ok(true);
        }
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
        let err = &p["update"]["_meta"]["codex"]["error"];
        if target == "codex"
            && p["update"]["sessionUpdate"] == "session_info_update"
            && err["willRetry"] == true
        {
            let info = &err["codexErrorInfo"];
            let name = if let Some((key, value)) = info.as_object().and_then(|o| o.iter().next()) {
                match value["httpStatusCode"].as_u64() {
                    Some(429) => "rateLimitExceeded",
                    Some(500..) => "internalServerError",
                    _ => key,
                }
            } else {
                info.as_str().unwrap_or_default()
            };
            let message = field(err, "message");
            let details = err["additionalDetails"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(message);
            let condition = if details.contains("Selected model is at capacity") {
                "capacity"
            } else {
                ""
            };
            let plan = recipe(&mut self.harness, 7, &[name, condition, message])?;
            let mut status =
                json!({"sessionUpdate":"retry_status","title":plan[0],"details":details});
            if let [_, title, n, max] = plan.as_slice() {
                let attempt = n.parse::<u32>()?;
                let limit = max.parse::<u32>()?;
                status["title"] = json!(title);
                status["attempt"] = json!(attempt);
                status["maxAttempts"] = json!(limit);
                if let Some(dir) = self.codex_index.clone() {
                    self.retry = Some(history::Retry::start(
                        dir,
                        field(p, "sessionId").to_owned(),
                        attempt,
                        limit,
                        status.clone(),
                    ));
                }
            }
            log.append("retry_status", status)?;
        }
        if target == "cursor" && p["update"]["sessionUpdate"] == "agent_message_chunk" {
            let line = field(&p["update"]["content"], "text")
                .rsplit('\n')
                .next()
                .unwrap_or_default();
            if line.starts_with("Error: ") && recipe(&mut self.harness, 8, &[line])? == ["1"] {
                log.append("notice",json!({"severity":"error","title":"Cursor's run failed","description":line.trim()}))?;
            }
        }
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
    pub(super) fn update(&mut self, p: &Value, log: &mut Log) -> Option<(String, Value)> {
        let mut u = p["update"].clone();
        let mut kind = field(&u, "sessionUpdate").to_owned();
        if matches!(kind.as_str(), "subagent_spawned" | "subagent_state_update") {
            let id = field(&u, "subagentSessionId");
            if id.is_empty() {
                return None;
            }
            let mut item = json!({"sessionUpdate":"subagent_update","sessionId":id});
            if kind == "subagent_spawned" {
                if !field(&u, "name").is_empty() {
                    item["title"] = u["name"].clone();
                }
                if !field(&u, "task").is_empty() {
                    item["description"] = u["task"].clone();
                }
                item["state"] = json!({"state":"running"});
            } else {
                item["state"] = json!({"state":"idle"});
                if !matches!(field(&u, "state"), "" | "completed") {
                    item["state"]["stopReason"] = u["state"].clone();
                }
            }
            u = item;
            kind = "subagent_update".into();
        }
        if kind == "subagent_update" {
            let id = field(&u, "sessionId");
            if id.is_empty() {
                return None;
            }
            let cancellable = self.children.entry(id.to_owned()).or_default();
            if let Some(caps) = u.get("capabilities") {
                *cancellable = !caps["cancel"].is_null();
            }
        }
        if kind.is_empty()
            || matches!(
                kind.as_str(),
                "prompt"
                    | "queued_prompt"
                    | "dequeued_prompt"
                    | "agent_exit"
                    | "turn_end"
                    | "turn_start"
                    | "goal_update"
                    | "agent_configuration"
                    | "elicitation"
                    | "elicitation_result"
                    | "revert"
                    | "permission_request"
                    | "permission_result"
            )
        {
            return None;
        }
        if matches!(
            kind.as_str(),
            "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk"
        ) {
            let block = &u["content"];
            let message = u["messageId"].clone();
            u = match field(block, "type") {
                "image" => {
                    use base64::{Engine, engine::general_purpose::STANDARD};
                    let saved = STANDARD
                        .decode(field(block, "data"))
                        .ok()
                        .and_then(|b| blobs::save(log.db, &self.dir, &b).ok());
                    if let Some(image) = saved {
                        json!({"image":{"blob":format!("sha256:{}",field(&image,"sha")),"mime":image["mime"]}})
                    } else {
                        failure("acp.image", 400, "");
                        json!({"text":{"text":"[image unavailable]"}})
                    }
                }
                "resource_link" => {
                    json!({"resource_link":{"uri":field(block,"uri"),"name":field(block,"name"),"mime":field(block,"mimeType")}})
                }
                _ => json!({"text":{"text":field(block,"text")}}),
            };
            // The log drops it after separating this message from the one before.
            if message.is_string() {
                u["messageId"] = message;
            }
        }
        let child = field(p, "sessionId");
        let meta = &p["update"]["_meta"];
        let parent = field(&meta["claudeCode"], "parentToolUseId");
        let open = &meta["opencode/child-session"];
        if self.children.contains_key(child) {
            u["_subagent"] = json!(child);
        } else if !parent.is_empty() {
            u["_subagent"] = json!(format!("tool:{parent}"));
        } else if let Some(id) = open
            .as_str()
            .or_else(|| open["sessionId"].as_str())
            .filter(|s| !s.is_empty())
        {
            u["_subagent"] = json!(id);
        } else if let Some(map) = u.as_object_mut() {
            map.remove("_subagent");
        }
        Some((kind, u))
    }
    fn rpc(
        &mut self,
        method: &str,
        params: Value,
        log: &mut store::Log,
        load_fallback: bool,
    ) -> Result<Value> {
        let replay = method != "session/load" || log.seq == 0;
        let fallback = (load_fallback && method == "session/load" && !replay).then(|| params.clone());
        let id = self.request(method, params)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if self.startup_cancel.as_ref().is_some_and(|path| !path.is_file()) {
                return Err("worker startup cancelled".into());
            }
            if Instant::now() > deadline {
                return Err("ACP handshake timeout".into());
            }
            let Some(frame) = self.frame(log)? else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            if frame["method"].is_null() && frame["id"] == id {
                if !frame["error"].is_null() {
                    let error = &frame["error"];
                    if error["code"] == -32002
                        || error["code"] == -32602
                            && error["data"].to_string().contains("not found")
                    {
                        if let Some(mut new_params) = fallback {
                            new_params.as_object_mut().unwrap().remove("sessionId");
                            self.session.clear();
                            let new = self.rpc("session/new", new_params, log, false)?;
                            self.session = field(&new, "sessionId").into();
                            if self.session.is_empty() {
                                return Err("invalid native session ID".into());
                            }
                            return Ok(new);
                        }
                    }
                    if auth_required(error) {
                        log.append(
                            "notice",
                            sign_in_notice(&log.harness, "Sign in to continue"),
                        )?;
                    }
                    let reason: String = error["message"].as_str().unwrap_or("no reason given").chars().take(300).collect();
                    return Err(format!("ACP handshake refused: {reason}").into());
                }
                return Ok(frame["result"].clone());
            }
            if !frame["id"].is_null() {
                self.reject(&frame["id"])?;
            } else if frame["method"] == "session/update" {
                if let Some((kind, update)) = self.update(&frame["params"], log) {
                    if kind == "available_commands_update" {
                        self.goals.commands(&update);
                        self.commands = update["availableCommands"].clone();
                    }
                    let native = update["_meta"]["jetbrains"]["air"].get("goal");
                    if kind == "session_info_update"
                        && (replay || self.goals.reports)
                        && native.is_some()
                    {
                        self.goals.initial = native.cloned();
                    }
                    if replay || self.goals.reports && native.is_some() {
                        log.append(&kind, update)?;
                    }
                }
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
        if let Some(status) = self.retry.as_ref().and_then(history::Retry::poll) {
            log.append("retry_status", status)?;
            self.retry = None;
        }
        match self.rx.try_recv() {
            Ok(Frame::Data(v)) => return Ok(Some(v)),
            Ok(Frame::Oversize) => log.loss()?,
            Err(TryRecvError::Disconnected) => return Err("agent disconnected".into()),
            Err(TryRecvError::Empty) => {}
        }
        Ok(None)
    }
}
#[test]
fn oversized_frame_recovers_at_newline() -> Result<()> {
    let (sender, rx) = mpsc::sync_channel(4);
    let mut data = vec![b'x'; MAX_FRAME as usize + 1];
    data.extend(b"\n{}\n");
    read_frames(
        data.as_slice(),
        sender,
        std::sync::Weak::new(),
        Duration::from_secs(10),
    )?;
    assert!(matches!(rx.recv()?, Frame::Oversize));
    assert!(matches!(rx.recv()?, Frame::Data(_)));
    Ok(())
}

#[cfg(unix)]
#[test]
fn unterminated_frame_stops_blocked_reader() -> Result<()> {
    let (group, mut child) =
        terminal::Group::spawn(Command::new("sleep").arg("2").stdout(Stdio::piped()))?;
    let group = Arc::new(group);
    let (tx, rx) = mpsc::sync_channel(2);
    let input = io::repeat(b'x')
        .take(MAX_FRAME + 1)
        .chain(child.stdout.take().unwrap());
    read_frames(input, tx, Arc::downgrade(&group), Duration::from_millis(20))?;
    assert!(matches!(rx.recv()?, Frame::Oversize));
    assert!(!child.wait()?.success());
    Ok(())
}

#[test]
fn expired_sign_in_is_actionable_without_echoing_the_failure() {
    assert!(auth_required(&json!({"code":-32000})));
    assert!(auth_required(
        &json!({"code":-32603,"data":{"reason":"refresh token was revoked"}})
    ));
    assert!(!auth_required(&json!({"code":-32603,"message":"timeout"})));
    let notice = sign_in_notice("codex", "Sign in to continue");
    assert_eq!(notice["harness"], "codex");
    assert_eq!(notice["description"], "Codex needs you to sign in again.");
    assert_eq!(notice["code"], "auth_required");
}
