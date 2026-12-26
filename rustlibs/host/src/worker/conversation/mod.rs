use super::*;
pub(in crate::gateway) mod blobs;
pub(crate) mod cache;
mod store;
mod terminal;
mod usage;

mod agent;
pub(in crate::gateway) mod controls;
mod daemon;
pub(in crate::gateway) mod exec;
mod goal;
mod history;
pub(in crate::gateway) mod idle;
mod options;
pub(in crate::gateway) mod prompt;
mod questions;
mod relay;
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
    // Declared before the endpoint, so it is released after the endpoint has given up the chat.
    let mut retired = None;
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
        let mut seen = String::from("no matching session row");
        bound_rows(db,DB_PREPARE,b"SELECT started_by FROM sessions WHERE id=? AND transport='acp' AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND directory=? AND (CASE harness WHEN 'agent' THEN 'cursor' ELSE harness END)=?",&[&text_param(&endpoint.id),&text_param(field(&launch.session,"directory")),&text_param(field(&launch.session,"harness"))],1,|r|{
            let stored:Value=serde_json::from_str(&state::db_string(r)?).map_err(|_|"invalid session owner")?;
            let actor=&launch.session["started_by"];
            allowed=same_actor(&stored,actor);
            seen=format!("stored {}/{} launch {}/{} same user {} same incarnation {}",field(&stored,"kind"),stored["account"],field(actor,"kind"),actor["account"],stored["user"]==actor["user"],stored["incarnation"]==actor["incarnation"]);
            Ok(())
        })?;
        if !allowed {
            return Err(format!("invalid session owner ({seen})").into());
        }
    }
    let result = (|| -> Result<()> {
        let owner = super::terminal::Worker::new(&mut launch, &endpoint, home)?;
        if !resume {
            owner.register(db)?;
        }
        let fixture = std::env::var("AGENTPACK_TEST_ACP").unwrap_or_default();
        if launch.startup_cancel.as_ref().is_some_and(|path| !path.is_file()) {
            return Err("worker startup cancelled".into());
        }
        // The gateway serves agent-env and may itself be waiting for prompt.lock.
        let env = prepare_agent(&mut launch, &endpoint, home, &fixture, None)?;
        let handoff =
            crate::gateway::lifecycle::open_lock(&endpoint.dir.join("prompt.lock"), true)?;
        handoff.lock()?;
        let mut log = Log::open(db, &endpoint.id, field(&launch.session, "harness"))?;
        log.dir = Some(endpoint.dir.clone());
        let replay = if matches!(fixture.as_str(), "1" | "2") {
            replay_fixture()?
        } else {
            Vec::new()
        };
        if fixture == "1" && log.seq == 0 {
            for e in &replay {
                log.record(
                    field(e, "kind"),
                    e["payload"].clone(),
                    e["ts"].as_i64().unwrap_or_default(),
                )?;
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
        let session = match field(&launch.session, "agent_session_id") {
            "" if fixture == "2" => "test-session", // Go's replay adapter's NewSession ID.
            id => id,
        }
        .to_owned();
        let tools_relay = if launch.session["tools"] == true
            && env.is_some()
            && home.join("network/node.json").is_file()
        {
            match relay::Relay::open(
                home,
                &endpoint,
                launch.session["crew_link"]["turn_chat"] == true,
            ) {
                Ok(relay) => Some(relay),
                Err(_) => {
                    failure("worker.chat_tools_relay", 500, "");
                    None
                }
            }
        } else {
            None
        };
        let idle_agent = idle::IdleAgent::new(&launch.session, &fixture);
        let mut chat = Chat {
            tools_relay,
            log,
            launch: &mut launch,
            home,
            endpoint: &endpoint,
            replay,
            fixture,
            session,
            agent: None,
            idle_agent,
            pending: BTreeMap::new(),
            exec_commands: exec::Commands::default(),
            current: None,
            steer: None,
            steer_wait: None,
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
            goal_used: 0,
            goal_cost: 0.,
            sign_in_lost: false,
            goal_idle: 0,
            goal_blocked: 0,
            used_tools: false,
            crew_from: 0,
        };
        chat.goal_held = matches!(field(&chat.log.goal, "state"), "blocked" | "paused");
        let interrupted = chat.log.fold.in_turn;
        chat.start(env, false)?;
        chat.restore_goal()?;
        if interrupted && resume && chat.log.queue.is_empty() {
            chat.log.append("turn_end", json!({"stopReason":"error"}))?;
            chat.continue_interrupted()?;
        }
        endpoint.publish()?;
        handoff.unlock()?;
        ready(&endpoint.id, announced)?;
        chat.launch.startup_cancel = None;
        chat.drain()?;
        retired = chat.serve()?;
        // A retired worker's chat is asleep: an exit event would date it as active just now.
        if retired.is_none() {
            chat.log.append("agent_exit", json!({}))?;
        }
        Ok(())
    })();
    // session.EndSession: the row ends idle, with the worker's exit code, as Go's worker records it.
    use crate::gateway::sessions::reaper;
    if retired.is_some() {
        reaper::retire_worker_session(db, &endpoint.id)?;
    } else {
        reaper::end_worker_session(db, &endpoint.id, if result.is_ok() { 0 } else { 1 })?;
    }
    result?;
    Ok(0)
}
fn replay_fixture() -> Result<Vec<Value>> {
    let path = std::env::var_os("AGENTPACK_TEST_ACP_FIXTURE").ok_or("missing fixture")?;
    fs::read_to_string(path)?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect()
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
pub(in crate::gateway) fn native_owner(
    db: &mut Handle,
    info: &Value,
    native: &str,
    remember: bool,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    if native.is_empty() {
        return Ok(());
    }
    let actor = &info["started_by"];
    let folder = field(info, "folder_id");
    let harness = match field(info, "harness") {
        "agent" => "cursor",
        target => target,
    };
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
        AND (archived_at>0 OR (transport='acp' AND folder_id=?3 AND node_id=(SELECT node_id FROM local_node WHERE id=1)))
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
struct PreparedAgent {
    env: BTreeMap<String, String>,
    projected: std::collections::BTreeSet<String>,
    prepared: crate::launch::PreparedLaunch,
}

#[derive(Clone, Deserialize)]
pub(in crate::gateway) struct NativeSession {
    #[serde(rename = "sessionId")]
    pub id: String,
    pub title: Option<String>,
    pub cwd: String,
}

pub(in crate::gateway) fn list_native_sessions(
    home: &Path,
    directory: &str,
    definition_root: &str,
    mode: &str,
    target: &str,
    owner_authorized: bool,
) -> Result<Vec<NativeSession>> {
    if std::env::var("AGENTPACK_TEST_ACP").as_deref() == Ok("3") {
        return Ok(vec![NativeSession {
            id: "prior-1".into(),
            title: Some("Test".into()),
            cwd: directory.into(),
        }]);
    }
    let launch = Launch {
        session: json!({"harness":target,"mode":mode,"definition_root":definition_root}),
        directory: directory.into(),
        ..Launch::default()
    };
    let (definition, workspace, mode, target) = launch_inputs(&launch)?;
    let prepared = crate::launch::prepare_for_worker(&definition, workspace, mode, target)?;
    let mut env: BTreeMap<_, _> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    for (key, value) in &prepared.environment {
        env.insert(
            key.to_str().ok_or("invalid environment key")?.into(),
            value.to_str().ok_or("invalid environment value")?.into(),
        );
    }
    let setup = PreparedAgent {
        env,
        projected: Default::default(),
        prepared,
    };
    let mut result = Agent::list(&launch, home, setup, owner_authorized)?;
    Ok(serde_json::from_value(result["sessions"].take())?)
}

fn launch_inputs(launch: &Launch) -> Result<(PathBuf, &Path, &str, &str)> {
    let workspace = launch.directory.as_path();
    let folder = match field(&launch.session, "definition_root") {
        "" => workspace,
        path => Path::new(path),
    };
    let home = libraries::agentpack_home().ok_or("missing home")?;
    let definition = crate::cli::definition::launch_definition(&home, folder)?;
    let mode = match field(&launch.session, "mode") {
        "" => "default",
        value => value,
    };
    Ok((
        definition,
        workspace,
        mode,
        field(&launch.session, "harness"),
    ))
}

fn prepare_agent(
    launch: &mut Launch,
    endpoint: &Endpoint,
    home: &Path,
    fixture: &str,
    fresh: Option<idle::AgentEnv>,
) -> Result<Option<PreparedAgent>> {
    if matches!(fixture, "1" | "2") {
        return Ok(None);
    }
    let (definition, workspace, mode, target) = launch_inputs(launch)?;
    if launch.stage_in_worker && target != "claude" {
        return Err("ACP adapter requires staging before startup".into());
    }
    let prepared = crate::launch::prepare_for_worker(&definition, workspace, mode, target)?;
    let owner = super::terminal::Worker::new(launch, endpoint, home)?;
    let (mut env, projected) = owner.env(fresh)?;
    if !prepared.environment.is_empty() {
        let mut shared: std::collections::BTreeSet<String> = env
            .remove("AGENTPACK_SHARED_ENV")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        for (key, value) in &prepared.environment {
            let key = key.to_str().ok_or("invalid environment key")?;
            if shared.insert(key.into()) {
                env.insert(
                    key.into(),
                    value.to_str().ok_or("invalid environment value")?.into(),
                );
            }
        }
        env.insert(
            "AGENTPACK_SHARED_ENV".into(),
            shared.into_iter().collect::<Vec<_>>().join(","),
        );
    }
    Ok(Some(PreparedAgent {
        env,
        projected,
        prepared,
    }))
}

struct Chat<'a> {
    log: Log<'a>,
    launch: &'a mut Launch,
    home: &'a Path,
    endpoint: &'a Endpoint,
    agent: Option<Agent>,
    idle_agent: idle::IdleAgent,
    session: String,
    fixture: String,
    replay: Vec<Value>,
    pending: BTreeMap<String, (Value, questions::Pending)>,
    exec_commands: exec::Commands,
    tools_relay: Option<relay::Relay>,
    current: Option<(u64, String)>,
    steer: Option<(u64, Value)>,
    steer_wait: Option<(Request, String, Instant)>,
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
    goal_used: i64,
    goal_cost: f64,
    sign_in_lost: bool,
    goal_idle: u32,
    goal_blocked: u32,
    used_tools: bool,
    // The log position before the current Crew attempt's prompt (Go's crewFrom).
    crew_from: i64,
}
impl Chat<'_> {
    fn connect(&mut self, fresh: Option<idle::AgentEnv>) -> Result<()> {
        self.agent = None;
        if let Some(relay) = &self.tools_relay {
            relay.revoke();
        }
        self.pending.clear();
        if let Some((_, req, _)) = self.pause.take() {
            fail(req, 409, "session unavailable");
        }
        self.steer = None;
        self.reply_steer(false);
        for (_, (req, _, _)) in std::mem::take(&mut self.config) {
            fail(req, 409, "could not set config");
        }
        if self.fixture == "2" {
            self.replay = replay_fixture()?;
        }
        let env = prepare_agent(
            self.launch,
            self.endpoint,
            self.home,
            &self.fixture,
            fresh,
        )?;
        self.start(env, true)
    }
    /// Stages the skills this chat's MCP servers publish. The first chat with a set of servers waits
    /// for them; later ones start with what is recorded and refresh it for the next.
    /// True when the agent was staged again.
    fn mcp_skills(&self, env: &mut PreparedAgent) -> Result<bool> {
        use crate::launch::global::mcp_skills;
        let workspace = &self.launch.directory;
        let servers = match fs::read(self.endpoint.dir.join("mcp-code-servers.json")) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let set = mcp_skills::server_set(&servers);
        let known = mcp_skills::record(self.home, workspace).map(|record| record.set);
        if set.is_empty() && known.as_ref().is_none_or(String::is_empty) {
            return Ok(false);
        }
        let token = zeroize::Zeroizing::new(fs::read_to_string(self.endpoint.dir.join("tools.token"))?);
        let (_, addr) = load_node(&self.home.join("network"))?;
        let ask = move |wait| -> Result<()> {
            let reply = local_client(wait)
                .post(format!("http://{addr}/mcp"))
                .header("Authorization", format!("Bearer {}", &*token))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .send(r#"{"jsonrpc":"2.0","id":1,"method":"agentpack/skills"}"#)?
                .body_mut()
                .read_to_string()?;
            match serde_json::from_str::<Value>(&reply)?["error"].is_null() {
                true => Ok(()),
                false => Err("MCP skills refused".into()),
            }
        };
        if self.idle_agent.sleeping || known.as_deref() == Some(set.as_str()) {
            thread::spawn(move || {
                if ask(Duration::from_secs(60)).is_err() {
                    failure("worker.mcp_skills", 502, "");
                }
            });
            return Ok(false);
        }
        ask(Duration::from_secs(5))?;
        if !mcp_skills::reload(self.home, workspace) {
            return Ok(false);
        }
        let (definition, workspace, mode, target) = launch_inputs(self.launch)?;
        let prepared = crate::launch::prepare_for_worker(&definition, workspace, mode, target)?;
        for (key, value) in &prepared.environment {
            let (key, value) = (
                key.to_str().ok_or("invalid environment key")?,
                value.to_str().ok_or("invalid environment value")?,
            );
            // A value that is not the staged one was set by the person and stays.
            let staged = env.prepared.environment.get(OsStr::new(key));
            if env.env.get(key).map(OsStr::new) == staged.map(|value| value.as_os_str()) {
                env.env.insert(key.into(), value.into());
            }
        }
        env.prepared = prepared;
        Ok(true)
    }
    fn start(&mut self, env: Option<PreparedAgent>, reloading: bool) -> Result<()> {
        let mut caps = Value::Null;
        if let Some(mut env) = env {
            let native = if self.session.is_empty() {
                &self.launch.fork_session_id
            } else {
                &self.session
            };
            native_owner(self.log.db, &self.launch.session, native, false)?;
            let code = self.launch.session["tools"] == true
                && self.launch.session["code_mode"] == true
                && self.tools_relay.is_some();
            let target = field(&self.launch.session, "harness");
            let dir = &self.endpoint.dir;
            options::snapshot_code_servers(dir, &env.prepared.staged, target, code)?;
            if code {
                match self.mcp_skills(&mut env) {
                    Ok(true) => {
                        options::snapshot_code_servers(dir, &env.prepared.staged, target, code)?;
                    }
                    Ok(false) => (),
                    // Skills never hold back a chat: without them it starts as staged.
                    Err(_) => failure("worker.mcp_skills", 502, ""),
                }
            }
            let mut agent = Agent::spawn(
                self.launch,
                self.home,
                env,
                &self.session,
                &mut self.log,
                self.tools_relay.as_ref(),
                self.idle_agent.sleeping,
            )?;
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
        execute(self.log.db,DB_EXEC,&[b"UPDATE sessions SET state=json_set(json_remove(state,'$.launch_step','$.agent_sleeping'),'$.running',json('true'),'$.exit_code',-1),ended_at=0,conversation_state=?,agent_session_id=?,agent_capabilities=? WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)",&text_param(self.log.fold.state.status()),&text_param(&self.session),&text_param(&caps.to_string()),&text_param(&self.log.id)])?;
        self.deferred = None;
        if let Err(e) = fs::remove_file(self.endpoint.dir.join("restart_pending")) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
        if let Some(agent) = &self.agent {
            match record_environment(&self.endpoint.dir, &agent.prepared) {
                Ok(Some(title)) if reloading => {
                    self.log.append(
                        "notice",
                        json!({"sessionUpdate":"notice","severity":"info","title":title}),
                    )?;
                }
                Ok(_) => (),
                Err(_) => failure("worker.record_environment", 500, ""),
            }
        }
        self.idle_agent.awake();
        Ok(())
    }
    fn stale(&mut self) -> Result<bool> {
        let Some(plan) = self.agent.as_mut().map(|a| &mut a.prepared) else {
            return Ok(false);
        };
        // The system's temp cleaner deletes staged files under a chat that sits idle for days.
        if !plan.staged.join(".staged.json").exists() {
            return Ok(true);
        }
        let (definition, workspace, mode, target) = launch_inputs(self.launch)?;
        let stamp = crate::launch::current_launch_stamp(&definition, workspace, mode, target)?;
        if plan.stamp == stamp {
            return Ok(false);
        }
        let selected = crate::launch::selected_environment(&definition, workspace, mode, target)?;
        if selected.digest != plan.selected.digest {
            return Ok(true);
        }
        plan.stamp = stamp;
        record_environment(&self.endpoint.dir, plan)?;
        Ok(false)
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
        self.connect(None)?;
        self.remember_restart(key.to_owned());
        Ok(())
    }
    fn remember_restart(&mut self, key: String) {
        if self.restarts.len() == 64 {
            self.restarts.pop_front();
        }
        self.restarts.push_back(key);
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
    fn serve(&mut self) -> Result<Option<fs::File>> {
        while !self.endpoint.stop.load(Ordering::Acquire) {
            self.exec_tick();
            if let Some(agent) = self.agent.as_mut() {
                for (id, result) in agent.terminals.completed() {
                    agent.answer(&id, result)?;
                }
                for _ in 0..64 {
                    let Some(agent) = self.agent.as_mut() else {
                        break;
                    };
                    match agent.frame(&mut self.log) {
                        Ok(Some(frame)) => {
                            self.idle_agent.activity();
                            self.frame(frame)?;
                        }
                        Ok(None) => break,
                        Err(_) => {
                            failure("worker.acp_agent", 500, "");
                            self.agent = None;
                            if let Some(relay) = &self.tools_relay {
                                relay.revoke();
                            }
                            let interrupted = self.current.take().is_some() && !self.cancelled;
                            self.log.append("agent_exit", json!({}))?;
                            if self.restored || self.session.is_empty() {
                                return Err("agent disconnected".into());
                            }
                            self.restored = true;
                            if self.connect(None).is_err() {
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
            if self
                .steer_wait
                .as_ref()
                .is_some_and(|(_, _, deadline)| Instant::now() >= *deadline)
            {
                self.reply_steer(false);
            }
            if self.current.is_none()
                && !self.log.fold.in_turn
                && self.log.fold.state.status() == "working"
            {
                if let Some(reason) = self.log.fold.settle.due(Instant::now()) {
                    self.log.append("turn_end", json!({"stopReason":reason}))?;
                }
            }
            if self.deferred.is_some() && !self.idle_agent.sleeping && self.idle() {
                let key = self.deferred.take().unwrap();
                if self.restart(&key).is_err() {
                    failure("worker.restart_when_idle", 500, "");
                }
            }
            self.drain()?;
            self.idle_agent_tick();
            if let Some(lock) = self.retire()? {
                return Ok(Some(lock));
            }
            let timeout = if self.current.is_some() {
                Duration::from_millis(12)
            } else if self.waking_agent() {
                Duration::from_millis(25)
            } else if self.idle_agent.sleeping {
                let second = Duration::from_secs(1);
                self.idle_agent.retire.map_or(second, |after| after.min(second))
            } else {
                Duration::from_millis(100)
            };
            if let Some(req) = self.endpoint.server.recv_timeout(timeout)? {
                self.http(req);
            }
        }
        Ok(None)
    }

    fn reply_steer(&mut self, delivered: bool) {
        if let Some((request, queued, _)) = self.steer_wait.take() {
            reply(
                request,
                json!({"accepted":true,"queued":queued,"delivered":delivered}),
            );
        }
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
                let delivered = f["result"]["outcome"] == "injected"
                    || self.agent.as_ref().is_some_and(|a| a.prompt_steers) && f["error"].is_null();
                if delivered {
                    item["steered"] = json!(true);
                    self.log.append("prompt", item)?;
                }
                self.reply_steer(delivered);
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

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Environment {
    binary: String,
    stamp: String,
    digest: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<String>,
}

fn record_environment(dir: &Path, plan: &crate::launch::PreparedLaunch) -> Result<Option<String>> {
    record_launch_environment(dir, &plan.stamp, &plan.selected)
}

pub(crate) fn record_launch_environment(
    dir: &Path,
    stamp: &str,
    selected: &crate::launch::SelectedEnvironment,
) -> Result<Option<String>> {
    store_environment(
        dir,
        Environment {
            binary: String::new(),
            stamp: stamp.to_owned(),
            digest: selected.digest.clone(),
            items: selected.items.clone(),
        },
    )
}
fn store_environment(dir: &Path, mut environment: Environment) -> Result<Option<String>> {
    let binary = std::env::current_exe()?;
    let meta = binary.metadata()?;
    environment.binary = format!(
        "{}:{}:{}",
        binary.display(),
        meta.len(),
        meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let path = dir.join("environment");
    let previous: Environment = match cache::small_file(&path, 4 << 20) {
        Ok(data) => serde_json::from_slice(&data).unwrap_or_default(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Environment::default(),
        Err(e) => return Err(e.into()),
    };
    let changed = previous.binary == environment.binary
        && !previous.digest.is_empty()
        && previous.digest != environment.digest;
    publish_private(&path, &serde_json::to_vec(&environment)?)?;
    Ok(changed.then(|| reload_notice(&previous.items, &environment.items)))
}
fn reload_notice(before: &[String], after: &[String]) -> String {
    let mut changes = Vec::new();
    for item in after.iter().filter(|item| !before.contains(item)) {
        changes.push(if item.ends_with(" connected") {
            item.to_owned()
        } else {
            format!("+{item}")
        });
    }
    for item in before.iter().filter(|item| !after.contains(item)) {
        changes.push(match item.strip_suffix(" connected") {
            Some(name) => format!("{name} disconnected"),
            None => format!("−{item}"),
        });
    }
    if changes.is_empty() {
        "Reloaded".into()
    } else {
        format!("Reloaded: {}", changes.join(", "))
    }
}
#[test]
fn report_selected_changes_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let record = |stamp: &str, digest: &str, items: &[&str]| {
        store_environment(
            dir.path(),
            Environment {
                binary: String::new(),
                stamp: stamp.into(),
                digest: digest.repeat(64),
                items: items.iter().map(|s| s.to_string()).collect(),
            },
        )
    };
    let old = ["edit", "shared", "docs connected"];
    assert_eq!(record("first", "a", &old)?, None);
    assert_eq!(record("rechecked", "a", &old)?, None);
    assert_eq!(
        record("changed", "b", &["shared", "view", "files connected"])?.as_deref(),
        Some("Reloaded: +view, files connected, −edit, docs disconnected")
    );
    assert_eq!(
        record("changed-again", "c", &["shared", "view", "files connected"])?.as_deref(),
        Some("Reloaded")
    );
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
