use super::*;
pub(in crate::gateway) mod blobs;
pub(crate) mod cache;
mod reduce;
mod store;
mod terminal;
mod usage;

mod agent;
pub(in crate::gateway) mod controls;
mod daemon;
mod goal;
mod history;
mod options;
pub(in crate::gateway) mod prompt;
mod questions;
mod rollout;
use agent::Agent;
use std::collections::{BTreeMap, VecDeque};
use store::Log;

type Error = (u16, &'static str);
type Api<T> = Result<T, Error>;
const FAILED: Error = (409, "session unavailable");
const BAD: Error = (400, "invalid request");

use crate::gateway::sessions::valid_operation_id;

pub(in crate::gateway) fn display_name(name: &str) -> &str {
    match name {
        "claude" => "Claude Code",
        "opencode" => "OpenCode",
        "codex" => "Codex",
        "agent" | "cursor" => "Cursor",
        "grok" => "Grok",
        "omp" => "Oh My Pi",
        "agy" => "Antigravity",
        other => other,
    }
}

// A probe failure keeps the generation. Only a confirmed idle daemon can be stopped.
pub(crate) fn can_retire_codex(home: &Path) -> bool {
    let socket = home.join("app-server-control/app-server-control.sock");
    match socket.try_exists() {
        Ok(false) => return true,
        Ok(true) => (),
        Err(_) => return false,
    }
    match daemon::stop_idle(&socket, home) {
        Ok(idle) => idle,
        Err(_) => {
            failure("acp.codex_daemon", 500, "");
            false
        }
    }
}

pub(super) fn claim(dir: &Path) -> Result<fs::File> {
    if !dir.symlink_metadata()?.is_dir() {
        return Err("invalid session directory".into());
    }
    let file = crate::gateway::lifecycle::open_lock(&dir.join("acp.lock"), true)?;
    file.try_lock()?;
    let path = dir.join("worker.json");
    if path.try_exists()? {
        let record: Value = serde_json::from_slice(&fs::read(path)?)?;
        let address = field(&record, "address").parse::<std::net::SocketAddr>()?;
        if !address.ip().is_loopback()
            || !std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1))
                .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
        {
            return Err("chat already has a worker".into());
        }
    }
    Ok(file)
}
pub(super) fn run(
    db: &mut Handle,
    home: &Path,
    mut launch: Launch,
    announced: &mut bool,
) -> Result<i32> {
    if !launch.directory.is_absolute() || !launch.session.is_object() {
        return Err("invalid launch".into());
    }
    if launch.session["harness"] == "agent" {
        launch.session["harness"] = json!("cursor");
    }
    let claimed = field(&launch.session, "id");
    let resume = !claimed.is_empty() && field(&launch.session, "conversation_state") == "starting";
    let id = if resume {
        claimed.to_owned()
    } else {
        format!("session-{}", &token()?[..26])
    };
    let endpoint = Endpoint::create(db, home, "acp", id)?;
    launch.session["transport"] = json!("acp");
    if field(&launch.session, "directory").is_empty() {
        launch.session["directory"] = json!(launch.directory);
    }
    if os::identity(&launch.directory)?
        != os::identity(Path::new(field(&launch.session, "directory")))?
    {
        return Err("workspace mismatch".into());
    }
    if resume {
        let mut allowed = false;
        bound_rows(db,DB_PREPARE,b"SELECT started_by FROM sessions WHERE id=? AND transport='acp' AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND directory=? AND (CASE harness WHEN 'agent' THEN 'cursor' ELSE harness END)=?",&[&text_param(&endpoint.id),&text_param(field(&launch.session,"directory")),&text_param(field(&launch.session,"harness"))],1,|r|{
            let stored:Value=serde_json::from_str(&state::db_string(r)?).map_err(|_|"invalid session owner")?;
            allowed=same_actor(&stored,&launch.session["started_by"]);Ok(())
        })?;
        if !allowed {
            return Err("invalid session owner".into());
        }
    }
    let result = (|| -> Result<()> {
        let owner = super::terminal::Worker::new(&mut launch, &endpoint, home)?;
        if !resume {
            owner.register(db)?;
        }
        let fixture = std::env::var("AGENTPACK_TEST_ACP").unwrap_or_default();
        // The gateway serves agent-env and may itself be waiting for prompt.lock.
        let env = prepare_agent(&mut launch, &endpoint, home, &fixture)?;
        let handoff =
            crate::gateway::lifecycle::open_lock(&endpoint.dir.join("prompt.lock"), true)?;
        handoff.lock()?;
        let mut log = Log::open(db, &endpoint.id, field(&launch.session, "harness"))?;
        let mut replay = Vec::new();
        if matches!(fixture.as_str(), "1" | "2") {
            for line in fs::read_to_string(
                std::env::var_os("AGENTPACK_TEST_ACP_FIXTURE").ok_or("missing fixture")?,
            )?
            .lines()
            {
                if !line.trim().is_empty() {
                    replay.push(serde_json::from_str::<Value>(line)?);
                }
            }
            if fixture == "1" && log.seq == 0 {
                for e in &replay {
                    log.record(
                        field(e, "kind"),
                        e["payload"].clone(),
                        e["ts"].as_i64().unwrap_or_default(),
                    )?;
                }
            }
        }
        if fixture == "1" {
            let mut config = json!({});
            for e in &replay {
                for k in ["configOptions", "modes"] {
                    if let Some(v) = e["payload"].get(k) {
                        config[k] = v.clone();
                    }
                }
            }
            log.append("agent_configuration", config)?;
        }
        let session = field(&launch.session, "agent_session_id").to_owned();
        let mut chat = Chat {
            log,
            launch: &mut launch,
            home,
            endpoint: &endpoint,
            replay,
            fixture,
            session,
            agent: None,
            pending: BTreeMap::new(),
            current: None,
            steer: None,
            config: BTreeMap::new(),
            last: String::new(),
            cancelled: false,
            retries: 0,
            due: None,
            restored: false,
            restarts: VecDeque::new(),
            deferred: None,
            pause: None,
            goal_held: false,
            cleared_goal: None,
            goal_used: 0,
            goal_cost: 0.,
            sign_in_lost: false,
            goal_idle: 0,
            goal_blocked: 0,
            used_tools: false,
        };
        chat.goal_held = matches!(field(&chat.log.goal, "state"), "blocked" | "paused");
        let interrupted = chat.log.fold.in_turn;
        chat.start(env)?;
        if interrupted && resume && chat.log.queue.is_empty() {
            chat.log.append("turn_end", json!({"stopReason":"error"}))?;
            chat.continue_interrupted()?;
        }
        endpoint.publish()?;
        handoff.unlock()?;
        ready(&endpoint.id, announced)?;
        chat.drain()?;
        chat.serve()?;
        chat.log.append("agent_exit", json!({}))?;
        Ok(())
    })();
    execute(db,DB_EXEC,&[b"UPDATE sessions SET ended_at=?,state=json_set(state,'$.running',json('false')),waiting='',subagents='' WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)",&integer(now()),&text_param(&endpoint.id)])?;
    result?;
    Ok(0)
}
fn same_actor(owner: &Value, actor: &Value) -> bool {
    if actor["kind"] == "local"
        && actor["account"] == true
        && owner["account"] != true
        && matches!(field(owner, "kind"), "local" | "cli")
        && field(owner, "incarnation").is_empty()
    {
        return !field(actor, "native_user").is_empty()
            && actor["native_user"] == owner["user"]
            && actor["node"] == owner["node"];
    }
    if field(owner, "user").is_empty() || owner["user"] != actor["user"] {
        return false;
    }
    let account = |a: &Value| a["account"] == true || matches!(field(a, "kind"), "browser" | "mcp");
    if owner["account"] == true
        || actor["account"] == true
        || !field(owner, "incarnation").is_empty()
    {
        return account(owner)
            && account(actor)
            && (field(owner, "incarnation").is_empty()
                || owner["incarnation"] == actor["incarnation"]);
    }
    if owner["kind"] == "peer" || actor["kind"] == "peer" {
        return owner["kind"] == actor["kind"]
            && !field(owner, "stable_node_id").is_empty()
            && owner["stable_node_id"] == actor["stable_node_id"];
    }
    owner["kind"] == "browser"
        || actor["kind"] == "browser"
        || !field(owner, "node").is_empty() && owner["node"] == actor["node"]
}
// Check the permanent native binding as well as archived aliases, including in other folders.
fn native_owner(db: &mut Handle, info: &Value, native: &str, remember: bool) -> Result<()> {
    use sha2::{Digest, Sha256};
    if native.is_empty() {
        return Ok(());
    }
    let actor = &info["started_by"];
    let folder = field(info, "folder_id");
    let harness = field(info, "harness");
    if folder.is_empty()
        || field(actor, "user").is_empty()
        || field(actor, "node").is_empty() && field(actor, "stable_node_id").is_empty()
    {
        return Err("invalid session owner".into());
    }
    let key = Sha256::digest(format!("{folder}\0{harness}\0{native}"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let key = text_param(&key);
    let folder = text_param(folder);
    let target = text_param(harness);
    let mut found = false;
    bound_rows(db,DB_PREPARE,br#"SELECT started_by,owner_email,archived_at FROM sessions
        WHERE agent_session_id=?1 AND (CASE harness WHEN 'agent' THEN 'cursor' ELSE harness END)=?2
        AND (archived_at>0 OR (folder_id=?3 AND node_id=(SELECT node_id FROM local_node WHERE id=1)))
        UNION ALL SELECT started_by,owner_email,0 FROM acp_session_owners
        WHERE key=?4 AND node_id=(SELECT node_id FROM local_node WHERE id=1)"#,
        &[&text_param(native),&target,&folder,&key],3,|row|{
        let body=state::db_string(row)?;let email=state::db_string(row)?;
        if take_integer(row)?!=0{return Err("archived".into());}
        if body.is_empty()||body=="null"{return Ok(());}
        let owner:Value=serde_json::from_str(&body).map_err(|_|"invalid owner")?;
        if !same_actor(&owner,actor)|| !email.is_empty() && email!=field(&owner,"user").to_lowercase(){return Err("session owner mismatch".into());}
        found=true;Ok(())
    })?;
    if !remember && !found && actor["kind"] == "peer" {
        return Err("unknown peer session".into());
    }
    if remember {
        let user = field(actor, "user");
        let email = if user.contains('@') {
            user.to_lowercase()
        } else {
            String::new()
        };
        execute(db,DB_EXEC,&[b"INSERT OR IGNORE INTO acp_session_owners(node_id,key,folder_id,harness,started_by,owner_email) VALUES ((SELECT node_id FROM local_node WHERE id=1),?,?,?,?,?)",&key,&folder,&target,&text_param(&actor.to_string()),&text_param(&email)])?;
        native_owner(db, info, native, false)?;
    }
    Ok(())
}
fn prepare_agent(
    launch: &mut Launch,
    endpoint: &Endpoint,
    home: &Path,
    fixture: &str,
) -> Result<Option<BTreeMap<String, String>>> {
    if matches!(fixture, "1" | "2") {
        return Ok(None);
    }
    let owner = super::terminal::Worker::new(launch, endpoint, home)?;
    Ok(Some(owner.env()?))
}

struct Chat<'a> {
    log: Log<'a>,
    launch: &'a mut Launch,
    home: &'a Path,
    endpoint: &'a Endpoint,
    agent: Option<Agent>,
    session: String,
    fixture: String,
    replay: Vec<Value>,
    pending: BTreeMap<String, (Value, questions::Pending)>,
    current: Option<(u64, String)>,
    steer: Option<(u64, Value)>,
    config: BTreeMap<u64, (Request, Value, Instant)>,
    last: String,
    cancelled: bool,
    retries: usize,
    due: Option<Instant>,
    restored: bool,
    restarts: VecDeque<String>,
    deferred: Option<String>,
    pause: Option<(u64, Request, Instant)>,
    goal_held: bool,
    cleared_goal: Option<String>,
    goal_used: i64,
    goal_cost: f64,
    sign_in_lost: bool,
    goal_idle: u32,
    goal_blocked: u32,
    used_tools: bool,
}
impl Chat<'_> {
    fn connect(&mut self) -> Result<()> {
        self.agent = None;
        self.pending.clear();
        if let Some((_, req, _)) = self.pause.take() {
            fail(req, 409, "session unavailable");
        }
        self.steer = None;
        for (_, (req, _, _)) in std::mem::take(&mut self.config) {
            fail(req, 409, "could not set config");
        }
        let env = prepare_agent(self.launch, self.endpoint, self.home, &self.fixture)?;
        self.start(env)
    }
    fn start(&mut self, env: Option<BTreeMap<String, String>>) -> Result<()> {
        let mut caps = Value::Null;
        if let Some(env) = env {
            let native = if self.session.is_empty() {
                &self.launch.fork_session_id
            } else {
                &self.session
            };
            native_owner(self.log.db, &self.launch.session, native, false)?;
            let mut agent =
                Agent::spawn(self.launch, self.home, &env, &self.session, &mut self.log)?;
            native_owner(self.log.db, &self.launch.session, &agent.session, true)?;
            self.session.clone_from(&agent.session);
            caps = agent.capabilities.clone();
            let snapshot = agent.goals.initial.take();
            self.agent = Some(agent);
            if let Some(snapshot) = snapshot {
                self.native_goal(&snapshot)?;
            }
            if self.sign_in_lost && self.log.queue.is_empty() {
                self.log.append("queued_prompt",json!({"text":{"text":"Your sign-in stopped working during your last turn and has been renewed. Continue where you left off."},"queueId":token()?}))?;
                self.sign_in_lost = false;
            }
        }
        execute(self.log.db,DB_EXEC,&[b"UPDATE sessions SET state=json_set(state,'$.running',json('true'),'$.exit_code',-1),ended_at=0,conversation_state=?,agent_session_id=?,agent_capabilities=? WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)",&text_param(self.log.fold.state.status()),&text_param(&self.session),&text_param(&caps.to_string()),&text_param(&self.log.id)])?;
        self.deferred = None;
        if let Err(e) = fs::remove_file(self.endpoint.dir.join("restart_pending")) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
        let directory = self.endpoint.dir.clone();
        let root = field(&self.launch.session, "definition_root").to_owned();
        if self.fixture.is_empty() {
            let root = if root.is_empty() {
                self.launch
                    .directory
                    .ancestors()
                    .find(|dir| dir.join("agentpack.toml").is_file())
                    .unwrap_or(&self.launch.directory)
                    .to_owned()
            } else {
                PathBuf::from(root)
            };
            thread::spawn(move || {
                if record_environment(&directory, &root).is_err() {
                    failure("worker.record_environment", 500, "");
                }
            });
        }
        Ok(())
    }
    fn idle(&self) -> bool {
        self.current.is_none()
            && self.log.fold.state.status() == "idle"
            && self.log.queue.is_empty()
            && self.log.fold.state.waiting.is_empty()
            && !self.goal_wants_turn()
    }
    fn restart(&mut self, key: &str) -> Result<()> {
        if self.current.is_some() {
            self.cancel()?;
            self.current = None;
            self.log
                .append("turn_end", json!({"stopReason":"cancelled"}))?;
        }
        self.connect()?;
        if self.restarts.len() == 64 {
            self.restarts.pop_front();
        }
        self.restarts.push_back(key.to_owned());
        Ok(())
    }
    fn continue_interrupted(&mut self) -> Result<()> {
        let stamp = self.endpoint.dir.join("resume_at");
        let time = now();
        if fs::read_to_string(&stamp)
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .is_some_and(|t| time.saturating_sub(t) < 600_000_000_000)
        {
            return Ok(());
        }
        publish_private(&stamp, time.to_string().as_bytes())?;
        self.log.append("queued_prompt",json!({"queueId":token()?,"text":{"text":"Your last turn was cut off because this machine went offline or restarted. Continue where you left off."}}))
    }
    fn serve(&mut self) -> Result<()> {
        while !self.endpoint.stop.load(Ordering::Acquire) {
            if let Some(agent) = self.agent.as_mut() {
                for (id, result) in agent.terminals.completed() {
                    agent.answer(&id, result)?;
                }
                for _ in 0..64 {
                    let Some(agent) = self.agent.as_mut() else {
                        break;
                    };
                    match agent.frame(&mut self.log) {
                        Ok(Some(frame)) => self.frame(frame)?,
                        Ok(None) => break,
                        Err(_) => {
                            failure("worker.acp_agent", 500, "");
                            self.agent = None;
                            let interrupted = self.current.take().is_some() && !self.cancelled;
                            self.log.append("agent_exit", json!({}))?;
                            if self.restored || self.session.is_empty() {
                                return Err("agent disconnected".into());
                            }
                            self.restored = true;
                            if self.connect().is_err() {
                                failure("worker.replace_lost_agent", 500, "");
                                return Err("agent unavailable".into());
                            }
                            if interrupted {
                                self.continue_interrupted()?;
                            }
                            break;
                        }
                    }
                }
            }
            while self
                .config
                .first_key_value()
                .is_some_and(|(_, (_, _, deadline))| Instant::now() >= *deadline)
            {
                let (_, (req, _, _)) = self.config.pop_first().unwrap();
                fail(req, 409, "could not set config");
            }
            if self
                .pause
                .as_ref()
                .is_some_and(|(_, _, deadline)| Instant::now() >= *deadline)
            {
                let (_, req, _) = self.pause.take().unwrap();
                failure("acp.goal_pause", 408, "");
                fail(req, 409, "session unavailable");
            }
            if self.current.is_none()
                && !self.log.fold.in_turn
                && self.log.fold.state.status() == "working"
            {
                if let Some(reason) = self.log.fold.settle.due(Instant::now()) {
                    self.log.append("turn_end", json!({"stopReason":reason}))?;
                }
            }
            if self.deferred.is_some() && self.idle() {
                let key = self.deferred.take().unwrap();
                if self.restart(&key).is_err() {
                    failure("worker.restart_when_idle", 500, "");
                }
            }
            self.drain()?;
            let timeout = if self.current.is_some() {
                Duration::from_millis(12)
            } else {
                Duration::from_millis(100)
            };
            if let Some(req) = self.endpoint.server.recv_timeout(timeout)? {
                self.http(req);
            }
        }
        Ok(())
    }
    fn frame(&mut self, mut f: Value) -> Result<()> {
        if !self.agent.as_mut().unwrap().adapt(
            field(&self.launch.session, "harness"),
            &mut f,
            &mut self.log,
        )? {
            return Ok(());
        }
        let id = &f["id"];
        let p = &f["params"];
        let method = field(&f, "method");
        if method.is_empty() {
            let Some(number) = id.as_u64() else {
                return Ok(());
            };
            if self.current.as_ref().is_some_and(|(i, _)| *i == number) {
                self.finish(&f)?;
            } else if self.pause.as_ref().is_some_and(|(id, _, _)| *id == number) {
                let (_, req, _) = self.pause.take().unwrap();
                if f["error"].is_null() {
                    reply(req, json!({"accepted":true}));
                } else {
                    failure("acp.goal_pause", 409, "");
                    fail(req, 409, "session unavailable");
                }
            } else if self.steer.as_ref().is_some_and(|(i, _)| *i == number) {
                let (_, mut item) = self.steer.take().unwrap();
                if f["result"]["outcome"] == "injected"
                    || self.agent.as_ref().is_some_and(|a| a.prompt_steers) && f["error"].is_null()
                {
                    item["steered"] = json!(true);
                    self.log.append("prompt", item)?;
                }
            } else if let Some((req, change, _)) = self.config.remove(&number) {
                if let Some(options) = f["result"].get("configOptions") {
                    self.agent.as_mut().unwrap().config["configOptions"] = options.clone();
                }
                if f["error"].is_null() && self.save_config(&change).is_ok() {
                    if !f["result"]["configOptions"].is_null() {
                        self.log
                            .append("config_option_update", f["result"].clone())?;
                    }
                    reply(req, json!({"accepted":true}));
                } else {
                    fail(req, 409, "could not set config");
                }
            }
            return Ok(());
        }
        let agent = self.agent.as_mut().unwrap();
        if method == "session/update" {
            let Some((kind, u)) = agent.update(p, &mut self.log) else {
                return Ok(());
            };
            if u.get("_subagent").is_none() && kind == "agent_message_chunk" {
                let text = field(&u["text"], "text");
                self.last.push_str(text);
                if self.last.len() > 8192 {
                    let cut = self.last.ceil_char_boundary(self.last.len() - 4096);
                    self.last.drain(..cut);
                }
            } else if u.get("_subagent").is_none() && kind == "tool_call" {
                self.used_tools = true;
            }
            let native = if u.get("_subagent").is_none() {
                match kind.as_str() {
                    "available_commands_update" => {
                        agent.goals.commands(&u);
                        agent.commands = u["availableCommands"].clone();
                        agent.snapshot(&mut self.log)?;
                        None
                    }
                    "session_info_update" => u["_meta"]["jetbrains"]["air"].get("goal").cloned(),
                    "usage_update" => {
                        self.goal_used = u["used"].as_i64().unwrap_or_default();
                        if let Some(cost) = u["cost"]["amount"].as_f64() {
                            self.goal_cost = cost;
                        }
                        None
                    }
                    _ => None,
                }
            } else {
                None
            };
            self.log.append(&kind, u)?;
            if let Some(snapshot) = native {
                self.native_goal(&snapshot)?;
            }
        } else if method == "session/request_permission" {
            let key = token()?;
            let call = &p["toolCall"];
            let Some(choices) = p["options"].as_array() else {
                return agent.reject(id);
            };
            if field(call, "toolCallId").is_empty()
                || choices.is_empty()
                || choices.iter().any(|o| field(o, "optionId").is_empty())
            {
                return agent.reject(id);
            }
            if agent.refuse(&self.launch.session, call)? {
                self.log.append("tool_call_update",json!({"toolCallId":call["toolCallId"],"status":"failed","_codeModeRefused":true}))?;
                let reject = ["reject_once", "reject_always"]
                    .into_iter()
                    .find_map(|kind| choices.iter().find(|o| o["kind"] == kind));
                let answer = match reject {
                    Some(option) => json!({"outcome":"selected","optionId":option["optionId"]}),
                    None => json!({"outcome":"cancelled"}),
                };
                return agent.answer(id, json!({"outcome":answer}));
            }
            if agent.permission.bypassing() {
                if let Some(selected) = ["allow_once", "allow_always"]
                    .into_iter()
                    .find_map(|k| choices.iter().find(|v| v["kind"] == k))
                {
                    return agent.answer(
                        id,
                        json!({"outcome":{"outcome":"selected","optionId":selected["optionId"]}}),
                    );
                }
            }
            let options: Vec<_> = choices
                .iter()
                .map(|o| json!({"id":o["optionId"],"label":o["name"],"kind":o["kind"]}))
                .collect();
            self.log.append("permission_request", json!({"requestId":key,"toolCallId":call["toolCallId"],"tool":field(call,"kind"),"summary":field(call,"title"),"options":options}))?;
            let ids = choices
                .iter()
                .map(|o| field(o, "optionId").to_owned())
                .collect();
            self.pending
                .insert(key, (id.clone(), questions::Pending::Permission(ids)));
        } else if matches!(
            method,
            "elicitation/create"
                | "_session/elicitation"
                | "_agentpack/cursor/ask_question"
                | "_agentpack/cursor/create_plan"
        ) {
            self.elicit(id, method, p)?;
        } else if !id.is_null() {
            let result = if method.starts_with("terminal/") {
                agent.terminals.call(&self.launch.directory, id, method, p)
            } else {
                terminal::files(&self.launch.directory, method, p).map(Some)
            };
            match result {
                Ok(Some(v)) => agent.answer(id, v)?,
                Ok(None) => {}
                Err(_) => {
                    failure("acp.client", 400, "");
                    agent.reject(id)?;
                }
            }
        }
        Ok(())
    }
}
fn record_environment(dir: &Path, root: &Path) -> Result<()> {
    use sha2::{Digest, Sha256};
    let binary = std::env::current_exe()?;
    let meta = binary.metadata()?;
    let tag = format!(
        "{}:{}:{}",
        binary.display(),
        meta.len(),
        meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let mut sha = Sha256::new();
    for name in ["agentpack.toml", "pack.lock"] {
        let path = root.join(name);
        if path.try_exists()? {
            if !path.symlink_metadata()?.is_file() {
                return Err("invalid environment file".into());
            }
            let mut f = fs::File::open(path)?;
            if !f.metadata()?.is_file() {
                return Err("invalid environment file".into());
            }
            sha.update(name);
            let mut buf = [0; 8192];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                sha.update(&buf[..n]);
            }
        }
    }
    let digest: String = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
    publish_private(
        &dir.join("environment"),
        &serde_json::to_vec(&json!({"binary":tag,"digest":digest}))?,
    )?;
    Ok(())
}
#[test]
fn peer_identity_is_stable() {
    let owner = json!({"kind":"peer","user":"u","node":"node","stable_node_id":"p"});
    assert!(same_actor(&owner, &owner));
    let mut actor = owner.clone();
    actor["stable_node_id"] = json!("q");
    assert!(!same_actor(&owner, &actor));
    actor["user"] = json!("v");
    assert!(!same_actor(&owner, &actor));
}
