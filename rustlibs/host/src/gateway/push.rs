pub(crate) mod apns;

use super::*;
use crate::state::{self, obs::runtime::Runtime};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const EXPIRED: Failure = (410, "This device needs to register for push notifications again.");
const SUBSCRIPTIONS: Failure = (500, "push subscription unavailable");
const REFUSED: Failure = (
    502,
    "The push service refused the notification. Turn push off and on again on this device.",
);
#[derive(Deserialize)]
struct Endpoint {
    #[serde(default)]
    endpoint: String,
}

fn email(g: &mut Gateway, call: &Call) -> Result<String, Failure> {
    if call.caller != Caller::Browser {
        return Err((403, "push notifications need a signed-in account"));
    }
    Ok(account(g.db, call)?.email)
}

fn empty() -> Reply {
    Response::from_data(Vec::new()).with_status_code(204)
}

pub(super) fn read_apns_endpoint(request: &mut Request) -> Result<String, Failure> {
    let input: Endpoint = read_input(request)?;
    if apns::endpoint(&input.endpoint).is_none() {
        return Err((400, "invalid push subscription"));
    }
    Ok(input.endpoint)
}

pub(super) fn subscribe(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let email = email(g, call)?;
    if request.method() == &Method::Delete {
        let input: Endpoint = read_input(request)?;
        unsubscribe(g.db, &input.endpoint, &email).map_err(|_| SUBSCRIPTIONS)?;
        return Ok(empty());
    }
    let endpoint = read_apns_endpoint(request)?;
    let node = usage::local(g.db).map_err(|_| SUBSCRIPTIONS)?;
    execute(g.db, DB_EXEC, &[b"INSERT INTO push_subscriptions(endpoint,email,p256dh,auth,public_key,created_node,created_at)
        VALUES (?,?,'','','',?,?) ON CONFLICT(endpoint) DO UPDATE SET email=excluded.email,p256dh='',
        auth='',public_key='',created_node=excluded.created_node,created_at=excluded.created_at,
        event_mask=CASE WHEN push_subscriptions.email=excluded.email THEN push_subscriptions.event_mask ELSE 3 END",
        &text_param(&endpoint), &text_param(&email), &text_param(&node), &integer(now_ms()?)])
        .map_err(|_| SUBSCRIPTIONS)?;
    Ok(empty())
}

pub(super) fn preferences(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        endpoint: String,
        needs_you: bool,
        finished: bool,
    }
    let email = email(g, call)?;
    let input: Input = read_input(request)?;
    if apns::endpoint(&input.endpoint).is_none() {
        return Err((400, "invalid Apple push subscription"));
    }
    let mask = i64::from(input.needs_you) | (i64::from(input.finished) << 1);
    if integer_query(g.db, b"UPDATE push_subscriptions SET event_mask=? WHERE endpoint=? AND email=? RETURNING 1", &[
        &integer(mask), &text_param(&input.endpoint), &text_param(&email),
    ]).map_err(|_| SUBSCRIPTIONS)? != Some(1) {
        return Err((404, "push subscription not found"));
    }
    Ok(empty())
}

pub(super) fn unsubscribe(db: &mut Handle, endpoint: &str, email: &str) -> Result<(), String> {
    execute(
        db,
        DB_EXEC,
        &[
            b"DELETE FROM push_subscriptions WHERE endpoint=?1 AND (?2='' OR email=?2)",
            &text_param(endpoint),
            &text_param(email),
        ],
    )
}

struct Subscription {
    endpoint: String,
    node: String,
    public: String,
    private: zeroize::Zeroizing<String>,
    created_at: i64,
    event_mask: i64,
}
fn subscribers(
    db: &mut Handle,
    endpoint: &str,
    email: &str,
    scope: &str,
    owner: Option<&str>,
) -> Result<Vec<Subscription>, String> {
    usage::rows(db, "SELECT s.endpoint,s.created_node,coalesce(k.public_key,''),coalesce(k.private_key,''),s.created_at,s.event_mask FROM push_subscriptions s
        JOIN users u ON u.email=s.email LEFT JOIN push_keys k ON k.public_key=
            (SELECT public_key FROM push_keys WHERE public_key LIKE 'apns:%' ORDER BY created_at DESC,public_key LIMIT 1)
        WHERE s.endpoint LIKE 'apns:%' AND u.disabled=0 AND s.created_at>=u.sessions_valid_after
        AND (?1='' OR s.endpoint=?1) AND (?2='' OR s.email=?2) AND (?3='' OR s.created_node=?3)
        AND (?4 OR s.email=?5 OR (?5='' AND u.role='owner'))",
        &[&text_param(endpoint), &text_param(email), &text_param(scope), &integer(i64::from(owner.is_none())), &text_param(owner.unwrap_or_default())],
        6, |row| Ok(Subscription { endpoint: db_string(row)?, node: db_string(row)?, public: db_string(row)?,
            private: zeroize::Zeroizing::new(db_string(row)?), created_at: take_integer(row)?, event_mask: take_integer(row)? }))
}

pub(super) fn test(g: &mut Gateway, mut request: Request, call: &Call) {
    let subscription = (|| {
        let email = email(g, call)?;
        let Endpoint { endpoint } = read_input(&mut request)?;
        subscribers(g.db, &endpoint, &email, "", None)
            .map_err(|_| SUBSCRIPTIONS)?
            .into_iter()
            .next()
            .ok_or(EXPIRED)
    })();
    let subscription = match subscription {
        Ok(subscription) => subscription,
        Err(err) => return call.finish(request, Err(err)),
    };
    let jobs = g.push_tests.clone();
    if jobs.fetch_add(1, Ordering::AcqRel) >= 8 {
        jobs.fetch_sub(1, Ordering::AcqRel);
        return call.finish(request, Err((503, "push delivery is busy")));
    }
    let home = g.archive.home.to_owned();
    let observation = g.logs.hook.current.borrow().clone();
    std::thread::spawn(move || {
        let message = json!({"title":"agentpack","body":"Notifications from this gateway reach this device.","tag":"agentpack-test","url":"/sessions"});
        let result = apns::send(&subscription, &message)
            .and_then(|gone| test_delivery(gone, || subscription.forget(&mut open(&home)?)));
        let reply = match result {
            Ok(reply) => reply,
            Err(err) => {
                observation.lock().unwrap().fail(&err);
                error(REFUSED.0, REFUSED.1)
            }
        };
        http::respond(request, reply);
        jobs.fetch_sub(1, Ordering::AcqRel);
    });
}

fn test_delivery(gone: bool, forget: impl FnOnce() -> Result<(), String>) -> Result<Reply, String> {
    if gone {
        forget()?;
        return Ok(error(EXPIRED.0, EXPIRED.1));
    }
    Ok(empty())
}

#[test]
fn expired_test_push_forgets_subscription_and_returns_gone() {
    let mut forgotten = false;
    let reply = test_delivery(true, || {
        forgotten = true;
        Ok(())
    }).unwrap();
    assert!(forgotten);
    assert_eq!(reply.status_code().0, 410);
    assert_eq!(test_delivery(false, || panic!("a delivered test cannot expire the subscription")).unwrap().status_code().0, 204);
}

impl Subscription {
    fn forget(&self, db: &mut Handle) -> Result<(), String> {
        execute(db, DB_EXEC, &[b"DELETE FROM push_subscriptions WHERE endpoint=? AND created_at=? AND public_key='' AND p256dh='' AND auth=''",
            &text_param(&self.endpoint), &integer(self.created_at)])
    }
}

// A peer on an older release can still replicate retired rows after startup.
fn remove_browser_push(db: &mut Handle) -> Result<(), String> {
    if integer_query(
        db,
        b"SELECT EXISTS(SELECT 1 FROM push_subscriptions WHERE endpoint LIKE 'https:%')
        OR EXISTS(SELECT 1 FROM push_keys WHERE public_key NOT LIKE 'apns:%')",
        &[],
    )? == Some(1)
    {
        execute(
            db,
            DB_EXEC,
            &[b"DELETE FROM push_subscriptions WHERE endpoint LIKE 'https:%'"],
        )?;
        execute(
            db,
            DB_EXEC,
            &[b"DELETE FROM push_keys WHERE public_key NOT LIKE 'apns:%'"],
        )?;
    }
    Ok(())
}

fn open(home: &std::path::Path) -> Result<Handle, String> {
    state::bootstrap::open(home, &libraries::load_pinned("db")?)
}
#[derive(Default)]
struct Watch {
    scope: Option<String>,
    seen: HashMap<String, String>,
    sent: HashMap<String, (&'static str, i64)>,
}

pub(super) fn spawn(home: PathBuf, logs: Arc<Runtime>, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut db = match open(&home) {
            Ok(db) => db,
            Err(err) => return replication::failure(&logs, "gateway.push", &err),
        };
        let mut watcher = Watch::default();
        while !stop.load(Ordering::Acquire) {
            if let Err(err) = watcher.pass(&mut db, &stop, apns::send) {
                replication::failure(&logs, "gateway.push", &err);
            }
            std::thread::park_timeout(Duration::from_secs(3));
        }
    });
}

fn delivery_scope(db: &mut Handle) -> Result<Option<String>, String> {
    let (local, main, released) = usage::rows(
        db,
        "SELECT node_id,
        coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),''),
        EXISTS(SELECT 1 FROM main_release WHERE epoch>=coalesce((SELECT CAST(value AS INTEGER)
        FROM mesh_settings WHERE key='main_epoch'),0)) FROM local_node WHERE id=1",
        &[],
        3,
        |row| Ok((db_string(row)?, db_string(row)?, take_integer(row)? != 0)),
    )?
    .pop()
    .ok_or("missing local node")?;
    if main.is_empty() {
        Ok(Some(local))
    } else if main == local && !released {
        Ok(Some(String::new()))
    } else {
        Ok(None)
    }
}

struct Session {
    id: String,
    node: String,
    name: String,
    project: String,
    harness: String,
    state: String,
    owner: String,
    seq: i64,
    waiting: String,
    incarnation: String,
    crew: Value,
}
fn sessions(db: &mut Handle) -> Result<Vec<Session>, String> {
    usage::rows(db, "SELECT id,node_id,name,directory,worktree_of,definition_root,harness,conversation_state,owner_email,last_seq,waiting,
        CASE WHEN json_valid(started_by) THEN coalesce(json_extract(started_by,'$.incarnation'),'') ELSE '' END,crew_link FROM sessions
        WHERE transport='acp' AND ended_at=0 AND archived_at=0 AND hidden=0 AND parent_id=''", &[], 13, |row| {
        let (id, node, name, directory, main, root) = (db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?);
        let project = usage::project(&directory, &main, &root).to_owned();
        Ok(Session { id, node, name, project, harness: db_string(row)?, state: db_string(row)?, owner: db_string(row)?, seq: take_integer(row)?,
            waiting: db_string(row)?, incarnation: db_string(row)?, crew: serde_json::from_str(&db_string(row)?).unwrap_or_default() })
    })
}

fn waiting(raw: &str, now: i64) -> bool {
    #[derive(Deserialize)]
    struct Wait {
        #[serde(default)]
        until: i64,
    }
    serde_json::from_str::<Vec<Wait>>(raw)
        .is_ok_and(|items| items.iter().any(|item| item.until == 0 || item.until > now))
}

impl Watch {
    fn pass(
        &mut self,
        db: &mut Handle,
        stop: &AtomicBool,
        mut send: impl FnMut(&Subscription, &Value) -> Result<bool, String>,
    ) -> Result<(), String> {
        remove_browser_push(db)?;
        let Some(scope) = delivery_scope(db)? else {
            self.scope = None;
            return Ok(());
        };
        if integer_query(
            db,
            b"SELECT EXISTS(SELECT 1 FROM push_subscriptions WHERE endpoint LIKE 'apns:%' AND (?1='' OR created_node=?1))",
            &[&text_param(&scope)],
        )? != Some(1)
        {
            self.scope = None;
            return Ok(());
        }
        let now = state::now_ms()?;
        let rows = sessions(db)?;
        let baseline = self.scope.as_deref() != Some(scope.as_str());
        self.scope = Some(scope.clone());
        let previous = std::mem::take(&mut self.seen);
        let mut failures = Vec::new();
        'sessions: for mut session in rows {
            if session.state == "idle" && waiting(&session.waiting, now) {
                session.state = "waiting".into();
            }
            let before = previous.get(&session.id).map_or("", String::as_str);
            self.seen.insert(session.id.clone(), session.state.clone());
            let kind = match (baseline, session.state.as_str(), before) {
                (false, "needs_you", prior) if prior != "needs_you" => "needs_you",
                (false, "idle", "working" | "waiting") => "finished",
                _ => continue,
            };
            let stamp = (kind, session.seq);
            if self.sent.get(&session.id) == Some(&stamp) {
                continue;
            }
            self.sent.insert(session.id.clone(), stamp);
            let subscriptions = subscribers(db, "", "", &scope, Some(&session.owner))?;
            for sub in subscriptions {
                let bit = if kind == "needs_you" { 1 } else { 2 };
                if sub.event_mask & bit == 0 { continue; }
                if stop.load(Ordering::Acquire) || self.scope != delivery_scope(db)? {
                    break 'sessions;
                }
                let result = message(db, &session, kind, &sub.node, now)
                    .and_then(|message| send(&sub, &message))
                    .and_then(|gone| if gone { sub.forget(db) } else { Ok(()) });
                if let Err(err) = result {
                    failures.push(err);
                }
            }
        }
        self.sent.retain(|id, _| self.seen.contains_key(id));
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }
}

fn message(
    db: &mut Handle,
    session: &Session,
    kind: &str,
    subscribed_node: &str,
    now: i64,
) -> Result<Value, String> {
    let machine = if session.node.is_empty() || session.node == subscribed_node {
        "local"
    } else {
        &session.node
    };
    let mut agent = match session.harness.as_str() {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "cursor" => "Cursor",
        "grok" => "Grok",
        "agy" => "Antigravity",
        "opencode" => "OpenCode",
        "omp" => "Oh My Pi",
        other => other,
    }
    .to_owned();
    if machine != "local" {
        if let Some(name) = usage::rows(
            db,
            "SELECT name FROM mesh_nodes WHERE node_id=? AND name<>''",
            &[&text_param(machine)],
            1,
            db_string,
        )?
        .pop()
        {
            agent.push_str(" on ");
            agent.push_str(&name);
        }
    }
    if !session.name.is_empty() {
        agent.push_str(" · ");
        agent.push_str(&session.name);
    }
    let escape = |value: &str| {
        url::form_urlencoded::byte_serialize(value.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    };
    let turn = session.crew["turn_chat"] == true;
    let (title, href) = if turn {
        let id = session.crew["agent_id"].as_str().unwrap_or_default();
        let name = usage::rows(db, "SELECT coalesce(json_extract(spec,'$.name'),'') FROM crew_agents WHERE account=? AND id=?",
            &[&text_param(&session.incarnation), &text_param(id)], 1, db_string).ok().and_then(|mut names| names.pop())
            .filter(|name| !name.trim().is_empty()).unwrap_or_else(|| "Agent".into());
        (
            name,
            format!(
                "/agents/t/{}",
                escape(session.crew["thread_id"].as_str().unwrap_or_default())
            ),
        )
    } else {
        let path = std::path::Path::new(&session.project);
        let title = path.file_name().unwrap_or_else(|| {
            if path.has_root() {
                std::ffi::OsStr::new(std::path::MAIN_SEPARATOR_STR)
            } else {
                std::ffi::OsStr::new(".")
            }
        });
        (
            title.to_string_lossy().into_owned(),
            format!("/sessions/{}/{}", escape(machine), escape(&session.id)),
        )
    };
    let mut message = json!({"title":title,"tag":format!("session:{}",session.id),"url":href,"session":session.id,"machine":machine,"timestamp":now});
    let mut detail = if kind == "finished" {
        "Finished · ready for review"
    } else {
        "Has a question for you"
    }
    .to_owned();
    if kind == "needs_you" {
        let request = usage::rows(db, "SELECT json_extract(body,'$.payload') FROM conversation_events e
            WHERE session_id=? AND kind='permission_request' AND NOT EXISTS(SELECT 1 FROM conversation_events r
            WHERE r.session_id=e.session_id AND r.seq>e.seq AND r.kind='permission_result'
            AND json_extract(r.body,'$.payload.requestId')=json_extract(e.body,'$.payload.requestId')) ORDER BY seq DESC LIMIT 1",
            &[&text_param(&session.id)], 1, |row| serde_json::from_str::<Value>(&db_string(row)?).map_err(|_| "invalid permission request".into()))?.pop();
        if let Some(request) =
            request.filter(|r| r["requestId"].as_str().is_some_and(|id| !id.is_empty()))
        {
            let verb = match request["tool"].as_str().unwrap_or_default() {
                "execute" => "run a command",
                "edit" => "edit files",
                "delete" => "delete files",
                "move" => "move files",
                "fetch" => "fetch a URL",
                "read" => "read files",
                _ => "use a tool",
            };
            detail = format!("Wants to {verb}");
            message["request_id"] = request["requestId"].clone();
            let actions: Vec<_> = request["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let (action, title) = match option["kind"].as_str()? {
                        "allow_once" => ("allow", "Allow once"),
                        "reject_once" => ("deny", "Deny"),
                        _ => return None,
                    };
                    Some(json!({"action":action,"title":title,"option_id":option["id"]}))
                })
                .collect();
            if !actions.is_empty() {
                message["actions"] = json!(actions);
            }
        }
    }
    message["body"] = json!(format!("{agent}\n{detail}"));
    Ok(message)
}

#[cfg(test)]
#[test]
fn push_watch_matches_go_transition_and_main_fixtures() {
    let Some(db) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(std::path::Path::new(&db), "libap_db").unwrap();
    let mut db = state::bootstrap::open(fixture.path(), &lib).unwrap();
    let local = usage::local(&mut db).unwrap();
    let write = |db: &mut Handle, sql: &[u8], args: &[&[u8]]| {
        let mut query = vec![sql];
        query.extend_from_slice(args);
        execute(db, DB_EXEC, &query).unwrap();
    };
    write(&mut db,b"INSERT INTO users(email,password_hash,role,incarnation) VALUES ('owner@example.com','fixture','owner','fixture')",&[]);
    write(
        &mut db,
        b"INSERT INTO push_keys(public_key,private_key,created_at) VALUES ('apns:KEY1234567:TEAM123456:space.microapps.agentpack','fixture',0),('web-key','fixture',1)",
        &[],
    );
    let local_device = format!("apns:development:{}", "01".repeat(32));
    let other_device = format!("apns:development:{}", "23".repeat(32));
    let device = format!("apns:development:{}", "ab".repeat(32));
    write(&mut db,b"INSERT INTO push_subscriptions(endpoint,email,public_key,created_node,created_at)
        VALUES (?1,'owner@example.com','',?2,10),(?3,'owner@example.com','','peer',11),
        (?4,'owner@example.com','','peer',12),('https://fcm.googleapis.com/device','owner@example.com','web-key',?2,13)",
        &[&text_param(&local_device), &text_param(&local), &text_param(&other_device), &text_param(&device)]);
    write(&mut db,b"INSERT INTO sessions(id,directory,harness,transport,conversation_state,node_id,parent_id)
        VALUES ('session-a','/work/api','claude','acp','working',?1,''),('helper','/work/api','claude','acp','working',?1,'session-a')",&[&text_param(&local)]);
    let mut watch = Watch::default();
    let stop = AtomicBool::new(false);
    let pass = |watch: &mut Watch, db: &mut Handle| {
        let mut delivered = Vec::new();
        watch
            .pass(db, &stop, |sub, message| {
                delivered.push((sub.endpoint.clone(), message.clone()));
                Ok(false)
            })
            .unwrap();
        delivered
    };
    assert!(pass(&mut watch, &mut db).is_empty());
    for (table, count) in [("push_subscriptions", 3), ("push_keys", 1)] {
        assert_eq!(
            integer_query(
                &mut db,
                format!("SELECT count(*) FROM {table}").as_bytes(),
                &[]
            )
            .unwrap(),
            Some(count)
        );
        assert_eq!(
            integer_query(
                &mut db,
                br#"SELECT count(*) FROM sync_log WHERE "table"=? AND op='delete'"#,
                &[&text_param(table)]
            )
            .unwrap(),
            Some(1)
        );
    }
    write(&mut db,br#"INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-a',4,
        '{"seq":4,"kind":"permission_request","payload":{"requestId":"p1","tool":"execute","summary":"private arguments","options":[{"id":"yes","kind":"allow_once"},{"id":"always","kind":"allow_always"},{"id":"no","kind":"reject_once"}]}}')"#,&[]);
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='needs_you',last_seq=4,title='private prompt'",
        &[],
    );
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 1);
    let (endpoint, message) = &messages[0];
    assert_eq!(endpoint, &local_device);
    assert_eq!(message["title"], "api");
    assert_eq!(message["body"], "Claude Code\nWants to run a command");
    assert_eq!(message["url"], "/sessions/local/session-a");
    assert_eq!(message["actions"].as_array().unwrap().len(), 2);
    assert!(!message.to_string().contains("private"));
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='working',last_seq=5",
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        br#"UPDATE sessions SET conversation_state='idle',last_seq=6,waiting='[{"kind":"task"}]'"#,
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(&mut db, b"UPDATE sessions SET waiting=''", &[]);
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].1["body"],
        "Claude Code\nFinished · ready for review"
    );
    write(
        &mut db,
        b"INSERT INTO mesh_settings(key,value) VALUES ('main_node',?1),('main_epoch','1')",
        &[&text_param(&local)],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='needs_you',last_seq=7",
        &[],
    );
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 3);
    assert!(messages
        .iter()
        .any(|(endpoint, _)| endpoint == &other_device));
    assert!(messages.iter().any(|(endpoint, _)| endpoint == &device));
    write(&mut db, b"UPDATE push_subscriptions SET event_mask=2 WHERE endpoint=?", &[&text_param(&device)]);
    write(&mut db, b"UPDATE sessions SET conversation_state='working',last_seq=8", &[]);
    assert!(pass(&mut watch, &mut db).is_empty());
    write(&mut db, b"UPDATE sessions SET conversation_state='needs_you',last_seq=9", &[]);
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 2);
    assert!(!messages.iter().any(|(endpoint, _)| endpoint == &device));
    write(&mut db, b"UPDATE sessions SET conversation_state='working',last_seq=10", &[]);
    assert!(pass(&mut watch, &mut db).is_empty());
    write(&mut db, b"UPDATE sessions SET conversation_state='idle',last_seq=11", &[]);
    let messages = pass(&mut watch, &mut db);
    assert!(messages.iter().any(|(endpoint, _)| endpoint == &device));
    write(&mut db, b"INSERT INTO main_release(epoch) VALUES (1)", &[]);
    assert!(delivery_scope(&mut db).unwrap().is_none());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='working',last_seq=12",
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='idle',last_seq=13",
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
}
