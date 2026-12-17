use super::*;
use crate::gateway::crew_tool_auth::Attempt;
use crate::state::obs::runtime::Runtime;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use write::Draft;

const PATH: &str = "/api/mesh/crew-builds";
const REJECTED: Failure = (422, "build start refused");
pub(super) const NO_CHECKOUT: Failure = (422, "checkout_unavailable");
pub(super) const SCOPE: Failure = (422, "build_scope");
pub(super) const BUILDS_OFF: Failure = (422, "builds_off");
pub(super) const BUILD_LIMIT: Failure = (409, "build_limit");

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Brief {
    project_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    machine: String,
    objective: String,
    done_when: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    verify: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct CrewBuild {
    #[serde(flatten)]
    brief: Brief,
    pub(super) thread_id: String,
    pub(super) agent_id: String,
    harness: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) session_id: String,
    pub(super) title: String,
    pub(super) state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) result: String,
}

pub(super) fn checkouts(
    db: &mut Handle,
    account: &[u8],
    project: &str,
    machine: &str,
) -> Result<Vec<(String, String, String)>, Failure> {
    rows(db, "SELECT project_key,node_id,directory FROM sessions
        WHERE hidden=0 AND transport<>'shell' AND project_key<>'' AND directory<>''
        AND (?2='' OR project_key=?2) AND (?3='' OR node_id=?3)
        AND (node_id=(SELECT node_id FROM local_node WHERE id=1) OR node_id IN (SELECT node_id FROM mesh_nodes))
        AND (crew_link='' AND account_private=0 OR CASE WHEN json_valid(started_by) THEN coalesce(json_extract(started_by,'$.incarnation')=nullif(?1,''),0) ELSE 0 END)
        AND directory NOT IN (SELECT directory FROM sessions WHERE crew_link LIKE '%\"turn_chat\":true%')
        GROUP BY project_key,node_id,directory ORDER BY max(last_used) DESC,project_key,node_id,directory LIMIT 2000",
        &[account, &text_param(project), &text_param(machine)], 3,
        |row| Ok((db_string(row)?, db_string(row)?, db_string(row)?)))
}

fn grant(
    db: &mut Handle,
    account: &[u8],
    agent: &agents::Agent,
    brief: &Brief,
) -> Result<String, Failure> {
    if !matches!(agent.builds.as_str(), "ask" | "auto") {
        return Err(BUILDS_OFF);
    }
    if !agent.allows_build(&brief.project_key, &brief.machine) {
        return Err(SCOPE);
    }
    let candidates = checkouts(db, account, &brief.project_key, &brief.machine)?;
    if candidates.is_empty() {
        return Err(NO_CHECKOUT);
    }
    candidates
        .into_iter()
        .find(|(project, machine, _)| agent.allows_build(project, machine))
        .map(|(_, machine, _)| machine)
        .ok_or(SCOPE)
}

fn reserve(
    db: &mut Handle,
    account: &[u8],
    agent: &agents::Agent,
    build: &mut CrewBuild,
) -> Result<(), Failure> {
    let active = integer_query(db, b"SELECT count(*) FROM crew_items WHERE account=? AND kind='build' AND author_kind='agent'
        AND author_id=? AND json_extract(body,'$.state') IN ('unknown','starting','working','needs_you')",
        &[account,&text_param(&agent.id)]).map_err(|_| crew_failure())?.unwrap_or_default();
    if active >= agent.builds_max {
        return Err(BUILD_LIMIT);
    }
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| crew_failure())?;
    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    build.session_id = format!("session-{token}");
    build.state = "unknown".into();
    Ok(())
}

pub(super) struct Reservation {
    pub(super) item: Item,
    launch: Option<CrewBuild>,
    replay: bool,
}

pub(super) fn request(
    db: &mut Handle,
    attempt: &Attempt<'_>,
    input: Value,
) -> Result<Reservation, Failure> {
    let mut brief: Brief = serde_json::from_value(input).map_err(|_| INVALID)?;
    let raw = encode(&brief)?;
    if brief.project_key.is_empty()
        || brief.objective.trim().is_empty()
        || brief.done_when.trim().is_empty()
        || raw.len() > 24 << 10
    {
        return Err(INVALID);
    }
    let account = text_param(attempt.account);
    let thread = text_param(attempt.thread);
    let mut digest = Sha256::new();
    digest.update(attempt.turn.as_bytes());
    digest.update(b"\0");
    digest.update(raw.as_bytes());
    let digest: String = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let op = format!("build:{digest}");
    let agent = agents::agent(db, &account, attempt.agent)?;
    if let Some(item) = item(db, &account, &thread, "op_id", &text_param(&op))? {
        return Ok(Reservation {
            item,
            launch: None,
            replay: true,
        });
    }
    brief.machine = grant(db, &account, &agent, &brief)?;
    let title = brief.objective.trim().lines().next().unwrap_or_default();
    let title = title.char_indices().find(|(i, _)| *i > 120).map_or_else(
        || title.trim().into(),
        |(i, _)| format!("{}…", title[..i].trim()),
    );
    let mut build = CrewBuild {
        title,
        brief,
        agent_id: attempt.agent.into(),
        thread_id: attempt.thread.into(),
        harness: agent.harness.clone(),
        state: "requested".into(),
        ..CrewBuild::default()
    };
    let kind = if agent.builds == "auto" {
        reserve(db, &account, &agent, &mut build)?;
        "build"
    } else {
        "build_request"
    };
    let (item, _) = write::append(
        db,
        &account,
        &thread,
        Draft {
            author_kind: "agent",
            author_id: attempt.agent,
            kind,
            body: &encode(&build)?,
            to: &[],
            reply_to: 0,
            op: &op,
        },
    )?;
    Ok(Reservation {
        item,
        launch: (kind == "build").then_some(build),
        replay: false,
    })
}

pub(super) fn answer(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    mut request: Item,
    op: &str,
    value: &str,
) -> Result<Reservation, Failure> {
    if request.author_kind != "agent" {
        return Err(NOT_FOUND);
    }
    let account_name = std::str::from_utf8(&account[1..]).map_err(|_| crew_failure())?;
    let value = value.trim().to_lowercase();
    let (mut answer, duplicate) = write::append(
        db,
        account,
        thread,
        Draft {
            author_kind: "owner",
            author_id: &account_name,
            kind: "answer",
            body: &encode(&serde_json::json!({"value":value}))?,
            to: &[],
            reply_to: request.seq,
            op,
        },
    )?;
    if duplicate {
        match value.as_str() {
            "start" => {
                request = item(
                    db,
                    account,
                    thread,
                    "op_id",
                    &text_param(&format!("launch:{}", request.id)),
                )?
                .ok_or(NOT_FOUND)?
            }
            "retry" => {}
            _ => {
                return Ok(Reservation {
                    item: answer,
                    launch: None,
                    replay: true,
                })
            }
        }
        answer = item(db, account, thread, "seq", &integer(request.seq))?.ok_or(NOT_FOUND)?;
    }
    let mut build: CrewBuild = decode(request.body.get()).map_err(|_| crew_failure())?;
    if duplicate && build.state != "unknown" {
        return Ok(Reservation {
            item: answer,
            launch: None,
            replay: true,
        });
    }
    let launch = match (request.kind.as_str(), build.state.as_str(), value.as_str()) {
        ("build_request", "requested", "not now") => {
            build.state = "declined".into();
            update(db, account, thread, &request, &build)?;
            None
        }
        ("build_request", "requested", "start") | ("build", "unknown", "retry" | "start") => {
            if request.kind == "build" && value == "start" && !duplicate {
                return Err(write::CONFLICT);
            }
            write::active_member(db, account, thread, &request.author_id)?;
            let agent = agents::agent(db, account, &request.author_id)?;
            grant(db, account, &agent, &build.brief)?;
            if request.kind == "build" {
                return Ok(Reservation {
                    item: request,
                    launch: Some(build),
                    replay: true,
                });
            }
            reserve(db, account, &agent, &mut build)?;
            let mut accepted = build.clone();
            accepted.state = "accepted".into();
            update(db, account, thread, &request, &accepted)?;
            (answer, _) = write::append(
                db,
                account,
                thread,
                Draft {
                    author_kind: "agent",
                    author_id: &request.author_id,
                    kind: "build",
                    body: &encode(&build)?,
                    to: &[],
                    reply_to: request.seq,
                    op: &format!("launch:{}", request.id),
                },
            )?;
            Some(build)
        }
        _ => return Err(write::CONFLICT),
    };
    Ok(Reservation {
        item: answer,
        launch,
        replay: false,
    })
}

fn encode(value: &impl Serialize) -> Result<String, Failure> {
    serde_json::to_string(value)
        .map(|s| saved_sessions::escape_json(&s))
        .map_err(|_| crew_failure())
}

fn item(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    column: &str,
    value: &[u8],
) -> Result<Option<Item>, Failure> {
    Ok(rows(
        db,
        &format!("{ITEM} AND {column}=?"),
        &[account, thread, value],
        11,
        scan_item,
    )?
    .pop())
}

fn update(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    item: &Item,
    build: &CrewBuild,
) -> Result<(), Failure> {
    write::mutate(
        db,
        &[
            b"UPDATE crew_items SET body=? WHERE account=? AND thread_id=? AND seq=?",
            &write::json_param(build)?,
            account,
            thread,
            &integer(item.seq),
        ],
    )
}

#[derive(Clone)]
pub(super) struct Launcher {
    pub(super) home: PathBuf,
    pub(super) sessions: sessions::Sessions,
    pub(super) logs: Arc<Runtime>,
    pub(super) starting: Arc<Mutex<HashSet<String>>>,
}

pub(in crate::gateway) struct CrewBuildJob {
    launcher: Launcher,
    account: String,
    reservation: Reservation,
}

impl CrewBuildJob {
    pub(super) fn new(g: &Gateway, account: String, reservation: Reservation) -> Self {
        Self {
            launcher: Launcher {
                home: g.archive.home.to_owned(),
                sessions: g.sessions.clone(),
                logs: g.logs.hook.logs(),
                starting: g.turns.builds.clone(),
            },
            account,
            reservation,
        }
    }

    pub(in crate::gateway) fn finish(self) -> Result<Value, String> {
        let item = self.run().map_err(|e| e.1)?;
        serde_json::to_value(BuildItem::from(item)).map_err(|_| "crew tool failed".into())
    }

    pub(super) fn run(self) -> Result<Item, Failure> {
        self.launcher.launch(&self.account, self.reservation)
    }
}

impl CrewBuild {
    pub(super) fn summary(&self, active: bool) -> Self {
        Self {
            brief: Brief {
                project_key: self.brief.project_key.clone(),
                machine: self.brief.machine.clone(),
                ..Brief::default()
            },
            thread_id: self.thread_id.clone(),
            agent_id: self.agent_id.clone(),
            session_id: self.session_id.clone(),
            title: self.title.clone(),
            state: self.state.clone(),
            harness: if active {
                self.harness.clone()
            } else {
                String::new()
            },
            result: if active {
                String::new()
            } else {
                self.result.clone()
            },
        }
    }
}

// The Build tool returns the stored item (milliseconds), as opposed to a route's item view.
#[derive(Serialize)]
struct BuildItem {
    thread_id: String,
    seq: i64,
    id: String,
    at: i64,
    author_kind: String,
    author_id: String,
    kind: String,
    body: Box<RawValue>,
    to: Option<Vec<String>>,
    reply_to: i64,
    op_id: String,
}
impl From<Item> for BuildItem {
    fn from(item: Item) -> Self {
        Self {
            thread_id: item.thread_id,
            seq: item.seq,
            id: item.id,
            at: chrono::DateTime::parse_from_rfc3339(&item.at)
                .map(|time| time.timestamp_millis())
                .unwrap_or_default(),
            author_kind: item.author_kind,
            author_id: item.author_id,
            kind: item.kind,
            body: item.body,
            to: item.to,
            reply_to: item.reply_to,
            op_id: item.op_id,
        }
    }
}

impl Launcher {
    pub(super) fn launch(&self, account: &str, reservation: Reservation) -> Result<Item, Failure> {
        let Reservation {
            item: reserved,
            launch,
            replay,
        } = reservation;
        let Some(build) = launch else {
            return Ok(reserved);
        };
        if !self
            .starting
            .lock()
            .map_err(|_| crew_failure())?
            .insert(build.session_id.clone())
        {
            return Ok(reserved);
        }
        let result = self.submit(account, &build, reserved, replay);
        self.starting
            .lock()
            .map_err(|_| crew_failure())?
            .remove(&build.session_id);
        result
    }

    fn submit(
        &self,
        account: &str,
        build: &CrewBuild,
        reserved: Item,
        replay: bool,
    ) -> Result<Item, Failure> {
        let mut db = sessions::connection().map_err(|_| crew_failure())?;
        let owner = text_param(account);
        let thread_id = text_param(&reserved.thread_id);
        let current =
            item(&mut db, &owner, &thread_id, "seq", &integer(reserved.seq))?.ok_or(NOT_FOUND)?;
        if decode::<CrewBuild>(current.body.get())
            .map_err(|_| crew_failure())?
            .state
            != "unknown"
        {
            return Ok(current);
        }
        let local = write::local_node(&mut db)?;
        if thread(&mut db, &owner, &thread_id)?.node_id != local {
            return Err(write::OFFLINE);
        }
        let email = owner_email(&mut db, &owner)?;
        let status = match if build.brief.machine == local {
            self.claim(&mut db, account, &email, build)
        } else {
            self.remote(&mut db, &email, account, build)
        } {
            Ok(()) => "starting",
            Err(failure) => {
                replication::failure(
                    &self.logs,
                    "crew.start_build",
                    if failure == REJECTED {
                        "build start refused"
                    } else {
                        "build start outcome unknown"
                    },
                );
                if replay || failure != REJECTED {
                    return Ok(current);
                }
                "failed"
            }
        };
        transaction(&mut db, true, |db| {
            let mut current =
                item(db, &owner, &thread_id, "seq", &integer(reserved.seq))?.ok_or(NOT_FOUND)?;
            let mut build: CrewBuild = decode(current.body.get()).map_err(|_| crew_failure())?;
            if build.state == "unknown" && thread(db, &owner, &thread_id)?.node_id == local {
                build.state = status.into();
                update(db, &owner, &thread_id, &current, &build)?;
                current.body = to_raw_value(&build).map_err(|_| crew_failure())?;
            }
            Ok(current)
        })
    }

    fn remote(
        &self,
        db: &mut Handle,
        email: &str,
        account: &str,
        build: &CrewBuild,
    ) -> Result<(), Failure> {
        let address = mesh::resolve(db)(&build.brief.machine).ok_or(write::OFFLINE)?;
        let status = lifecycle::local_client(Duration::from_secs(10))
            .post(format!("http://{address}{PATH}"))
            .header("Content-Type", "application/json")
            .header("X-Agentpack-User", email)
            .header("X-Agentpack-Incarnation", account)
            .send(encode(build)?.as_bytes())
            .map_err(|_| write::OFFLINE)?
            .status()
            .as_u16();
        match status {
            204 => Ok(()),
            422 => Err(REJECTED),
            _ => Err(write::OFFLINE),
        }
    }

    fn claim(
        &self,
        db: &mut Handle,
        account: &str,
        email: &str,
        build: &CrewBuild,
    ) -> Result<(), Failure> {
        let local = write::local_node(db)?;
        if build.brief.machine != local
            || build.thread_id.is_empty()
            || build.agent_id.is_empty()
            || build.brief.project_key.is_empty()
            || build.brief.objective.trim().is_empty()
            || build.brief.done_when.trim().is_empty()
            || !build.session_id.strip_prefix("session-").is_some_and(|id| {
                id.len() == 32
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            })
        {
            return Err(REJECTED);
        }
        #[derive(Serialize)]
        struct Link<'a> {
            thread_id: &'a str,
            agent_id: &'a str,
        }
        let link = encode(&Link {
            thread_id: &build.thread_id,
            agent_id: &build.agent_id,
        })?;
        if saved_sessions::lookup(db, &build.session_id, true, "")?.is_some() {
            let matches = integer_query(db, b"SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND node_id=? AND crew_link=?
                AND json_extract(started_by,'$.incarnation')=? AND json_extract(started_by,'$.user')=?)",
                &[&text_param(&build.session_id), &text_param(&local), &text_param(&link), &text_param(account), &text_param(email)])
                .map_err(|_| crew_failure())? == Some(1);
            return if matches { Ok(()) } else { Err(REJECTED) };
        }
        let checkouts = checkouts(db, &text_param(account), &build.brief.project_key, &local)?;
        for (project, _, directory) in checkouts {
            if !sessions::known_directory(db, &directory)
                || checkout_key(Path::new(&directory), &local) != project
            {
                continue;
            }
            let harness = match build.harness.as_str() {
                "" => "claude",
                "agent" | "cursor-agent" => "cursor",
                name => name,
            };
            if !matches!(
                harness,
                "claude" | "codex" | "opencode" | "cursor" | "grok" | "omp" | "agy"
            ) {
                return Err(REJECTED);
            }
            let mut prompt = format!(
                "Project: {}\n\nObjective: {}\n\nDone when: {}",
                project, build.brief.objective, build.brief.done_when
            );
            if !build.brief.verify.is_empty() {
                prompt.push_str(&format!("\n\nVerify: {}", build.brief.verify));
            }
            prompt.push_str("\n\nYou are the coordinator for this Agentpack Build. If parallel work helps, start Agentpack helpers with run_helper. Wait for their replies (answers in execute, or wait and tasks) and verify the combined work before giving your final result. Handle follow-ups in this Build.");
            let start = sessions::start::CrewBuildStart {
                id: &build.session_id,
                project: &project,
                prompt: &prompt,
            };
            let (_, launch) = sessions::start::crew_chat(
                db,
                &self.home,
                (account, email),
                &directory,
                harness,
                "",
                &link,
                Some(start),
            )?;
            if let Some(launch) = launch {
                launch.spawn_with(self.logs.clone(), self.sessions.clone());
            }
            return Ok(());
        }
        Err(REJECTED)
    }
}

fn checkout_key(directory: &Path, node: &str) -> String {
    // shortcut: the GitHub rename cache and SSH host aliases are not consulted until the Rust project identity port lands.
    let git = |args: &[&str]| {
        worktrees::git::run(directory, Duration::from_secs(2), args).unwrap_or_default()
    };
    let origin = git(&["remote", "get-url", "origin"]);
    let remote = credentials::git_identities::git_remote_key(origin.trim()).to_lowercase();
    if !remote.is_empty() {
        return remote
            .strip_prefix("ssh.github.com/")
            .map(|path| format!("github.com/{path}"))
            .unwrap_or(remote);
    }
    let common = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let common = Path::new(common.trim());
    if common.is_absolute() {
        if let Ok(path) = common.canonicalize() {
            return format!("local:{node}:{}", path.display());
        }
    }
    if directory.join("agentpack.toml").is_file() {
        if let Ok(path) = directory.canonicalize() {
            return format!("dir:{node}:{}", path.display());
        }
    }
    String::new()
}

fn owner_email(db: &mut Handle, account: &[u8]) -> Result<String, Failure> {
    rows(
        db,
        "SELECT email FROM users WHERE incarnation=? AND role='owner' AND disabled=0",
        &[account],
        1,
        db_string,
    )?
    .pop()
    .ok_or(NOT_FOUND)
}

// Reconcile Build sessions on the thread owner and queue a Crew turn for the first result.
pub(super) fn reconcile(db: &mut Handle, logs: &Runtime, repair: bool) -> Result<bool, Failure> {
    let cutoff = now_ms()?.saturating_sub(10 * 60 * 1000);
    let refs = rows(db, "SELECT i.account,i.thread_id,i.seq FROM crew_items i JOIN crew_threads h ON h.id=i.thread_id AND h.account=i.account
        WHERE i.kind='build' AND i.author_kind='agent' AND h.node_id=(SELECT node_id FROM local_node WHERE id=1)
        AND i.account IN (SELECT incarnation FROM users WHERE role='owner' AND disabled=0) AND (
            (json_extract(i.body,'$.state') IN ('unknown','starting','working','needs_you') AND EXISTS(SELECT 1 FROM sessions s
                WHERE s.id=json_extract(i.body,'$.session_id') AND (json_extract(i.body,'$.state')<>s.conversation_state OR s.ended_at<>0)))
            OR (json_extract(i.body,'$.state')='unknown' AND i.at<?1 AND NOT EXISTS(SELECT 1 FROM sessions s WHERE s.id=json_extract(i.body,'$.session_id')))
            OR (?2 AND json_extract(i.body,'$.state') IN ('finished','failed') AND EXISTS(SELECT 1 FROM crew_items r
                WHERE r.account=i.account AND r.thread_id=i.thread_id AND r.op_id='result:'||i.id AND json_extract(r.body,'$.state')='needs_you')))",
        &[&integer(cutoff), &integer(i64::from(repair))], 3, |row| Ok((db_string(row)?,db_string(row)?,take_integer(row)?)))?;
    let mut repaired = true;
    for (account, id, seq) in refs {
        if transaction(db, true, |db| {
            reconcile_one(db, &text_param(&account), &text_param(&id), seq, cutoff)
        })
        .is_err()
        {
            replication::failure(logs, "crew.reconcile_builds", "reconcile Build");
            repaired = false;
        }
    }
    Ok(repaired)
}

fn reconcile_one(
    db: &mut Handle,
    account: &[u8],
    id: &[u8],
    seq: i64,
    cutoff: i64,
) -> Result<(), Failure> {
    let thread = thread(db, account, id)?;
    if thread.node_id != write::local_node(db)? {
        return Err(write::OFFLINE);
    }
    let item = item(db, account, id, "seq", &integer(seq))?.ok_or(NOT_FOUND)?;
    let mut build: CrewBuild = decode(item.body.get()).map_err(|_| crew_failure())?;
    let op = format!("result:{}", item.id);
    let old = self::item(db, account, id, "op_id", &text_param(&op))?;
    if matches!(build.state.as_str(), "finished" | "failed") {
        return old.map_or(Ok(()), |old| {
            update(db, account, id, &old, &build.summary(false))
        });
    }
    let session = text_param(&build.session_id);
    let mut cursor = 0;
    let status = match rows(db, "SELECT conversation_state,ended_at FROM sessions
        WHERE id=? AND json_extract(started_by,'$.incarnation')=? AND json_extract(crew_link,'$.thread_id')=?
        AND json_extract(crew_link,'$.agent_id')=? AND coalesce(json_extract(crew_link,'$.turn_chat'),0)=0",
        &[&session,account,id,&text_param(&build.agent_id)], 2, |row| Ok((db_string(row)?,take_integer(row)?)))?.pop() {
        Some((status, ended)) if matches!(status.as_str(), "idle" | "needs_you") || ended != 0 => {
            let (prompt, end) = rows(db, "SELECT coalesce(max(seq) FILTER (WHERE kind='prompt'),0),
                coalesce(max(seq) FILTER (WHERE kind='turn_end'),0) FROM conversation_events WHERE session_id=? AND kind IN ('prompt','turn_end')",
                &[&session], 2, |row| Ok((take_integer(row)?,take_integer(row)?)))?.pop().ok_or_else(crew_failure)?;
            cursor = prompt;
            match (status.as_str(), ended) {
                (status, _) if status != "needs_you" && prompt > 0 && end > prompt => "finished",
                (_, ended) if ended != 0 => "failed",
                ("needs_you", _) => "needs_you",
                _ if build.state == "unknown" => "starting",
                _ => return Ok(()),
            }
        }
        Some((status,_)) if status == "working" => "working",
        Some((status,_)) if status == "starting" => "starting",
        None if build.state == "unknown" && chrono::DateTime::parse_from_rfc3339(&item.at).is_ok_and(|at| at.timestamp_millis() < cutoff) => "failed",
        _ => return Ok(()),
    };
    if status == build.state {
        return Ok(());
    }
    build.state = status.into();
    let publish = matches!(status, "needs_you" | "finished" | "failed");
    if publish {
        build.result = summary(db, &session, cursor)?;
    }
    let result = build.summary(false);
    if let Some(old) = old {
        update(db, account, id, &old, &result)?;
    } else if publish && thread.archived_ms == 0 {
        let (posted, _) = write::append(
            db,
            account,
            id,
            Draft {
                author_kind: "system",
                author_id: "",
                kind: "build",
                body: &encode(&result)?,
                to: &[],
                reply_to: item.seq,
                op: &op,
            },
        )?;
        match write::active_member(db, account, id, &build.agent_id) {
            Ok(()) => write::enqueue(
                db,
                account,
                id,
                &text_param(&format!("route:{}", posted.id)),
                &text_param(&build.agent_id),
                &integer(posted.seq),
                None,
            )?,
            Err(NOT_FOUND | write::CONFLICT) => {}
            Err(e) => return Err(e),
        }
    }
    update(db, account, id, &item, &build)
}

fn summary(db: &mut Handle, session: &[u8], after: i64) -> Result<String, Failure> {
    let mut text = String::new();
    crate::state::scan_bound_rows(db, DB_PREPARE, b"SELECT substr(json_extract(body,'$.payload.text.text'),1,4096) FROM conversation_events
        WHERE session_id=?1 AND seq>max(?2,coalesce((SELECT max(seq) FROM conversation_events WHERE session_id=?1 AND kind='tool_call'
            AND json_extract(body,'$.payload._subagent') IS NULL),0)) AND kind='agent_message_chunk'
        AND json_type(body,'$.payload.text.text')='text' AND json_extract(body,'$.payload._subagent') IS NULL ORDER BY seq",
        &[session,&integer(after)], 1, 16_512, |row| {
            let chunk = db_string(row)?;
            let left = 4096 - text.len();
            text.push_str(prompt::bounded(&chunk, left));
            Ok(chunk.len() < left)
        }).map_err(|_| crew_failure())?;
    Ok(text.trim().to_owned())
}

pub(in crate::gateway) fn serve(g: &mut Gateway, mut request: Request, call: &Call) {
    let prepare = (|| {
        let peer = call
            .peer
            .as_ref()
            .filter(|peer| !peer.incarnation.is_empty())
            .ok_or((403, "crew build account unavailable"))?;
        let mut body = Vec::new();
        request
            .as_reader()
            .take((64 << 10) + 1)
            .read_to_end(&mut body)
            .map_err(|_| INVALID)?;
        if body.len() > 64 << 10 {
            return Err(INVALID);
        }
        let build: CrewBuild = serde_json::from_slice(&body).map_err(|_| INVALID)?;
        let owner = account(g.db, call)?;
        let row = thread(g.db, &owner, &text_param(&build.thread_id)).map_err(|e| {
            if e == NOT_FOUND {
                (503, "crew thread owner unavailable")
            } else {
                e
            }
        })?;
        if row.node_id != peer.node {
            return Err((503, "crew thread owner unavailable"));
        }
        let slot = worker_conversation::DispatchSlot::take(&g.turns.posts, 8)
            .ok_or((503, "too many Crew builds"))?;
        Ok((
            peer.incarnation.clone(),
            peer.email.clone(),
            peer.node.clone(),
            build,
            slot,
        ))
    })();
    let (account, email, node, build, slot) = match prepare {
        Ok(prepared) => prepared,
        Err(error) => return call.finish(request, Err(error)),
    };
    let launcher = Launcher {
        home: g.archive.home.to_owned(),
        sessions: g.sessions.clone(),
        logs: g.logs.hook.logs(),
        starting: g.turns.builds.clone(),
    };
    let logs = launcher.logs.clone();
    if std::thread::Builder::new()
        .name("crew.build".into())
        .spawn(move || {
            let _slot = slot;
            let result = (|| {
                let mut db = sessions::connection().map_err(|_| crew_failure())?;
                let owner = text_param(&account);
                if owner_email(&mut db, &owner)? != email
                    || thread(&mut db, &owner, &text_param(&build.thread_id))?.node_id != node
                {
                    return Err((503, "crew thread owner unavailable"));
                }
                launcher.claim(&mut db, &account, &email, &build)
            })();
            let reply = match result {
                Ok(()) => Response::from_data(Vec::new()).with_status_code(204),
                Err((status, msg)) => {
                    replication::failure(&launcher.logs, "crew.build", msg);
                    error(status, msg)
                }
            };
            http::respond(request, reply);
        })
        .is_err()
    {
        replication::failure(&logs, "crew.build", "start Build claim");
    }
}
