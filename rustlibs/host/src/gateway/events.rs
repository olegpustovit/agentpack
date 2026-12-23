// The events hub: /api/events streams of change notifications. Pollers run only while a
// browser or peer relay watches, and outlast a short gap between streams.
use super::*;
use crate::state::obs;
use std::collections::HashMap;
use std::io::Write;

pub(super) mod link;
mod peers;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const BUFFER: usize = 64;
const IDLE_GRACE: Duration = Duration::from_secs(5);
const PING: Duration = Duration::from_secs(25);
const AUTH_CHECK: Duration = Duration::from_secs(30);
const MAX_STREAMS: usize = 64;
const CATCH_UP: Duration = Duration::from_secs(10);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Message {
    pub topic: String,
    #[serde(default)]
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tables: Option<Vec<String>>,
}

impl Message {
    pub(super) fn topic(topic: &str) -> Self {
        Self {
            topic: topic.into(),
            node: String::new(),
            tables: None,
        }
    }

    fn auth_changed(&self) -> bool {
        self.node.is_empty()
            && (self.topic == "auth"
                || self.topic == "state"
                    && self
                        .tables
                        .as_ref()
                        .is_some_and(|t| t.iter().any(|t| t == "users" || t == "auth_sessions")))
    }
}

// What a stream writes: a hub event, or a frame of the conversation it follows.
pub(super) enum Frame {
    Closed,
    Event(Message),
    Conversation {
        event: &'static str,
        seq: i64,
        body: String,
    },
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Kind {
    Listen,
    Peer,
    Browser,
}

#[derive(Default)]
struct Watch {
    count: usize,
    stop: Option<Arc<AtomicBool>>,
    generation: u64,
}

#[derive(Default)]
struct Inner {
    subs: HashMap<u64, (Kind, SyncSender<Frame>, Arc<AtomicBool>)>,
    next: u64,
    watchers: Watch,
    browsers: Watch,
}

#[derive(Clone)]
pub(super) struct Hub {
    inner: Arc<Mutex<Inner>>,
    home: std::path::PathBuf,
    logs: Arc<obs::runtime::Runtime>,
    streams: Arc<AtomicUsize>,
    offline: Arc<AtomicBool>,
    catching_up: Arc<AtomicUsize>,
}

/// Held while a peer's missed changes are being written: lists are read again once they are all there.
pub(super) struct CatchUp(Arc<AtomicUsize>);

impl Drop for CatchUp {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) struct Subscription {
    hub: Hub,
    id: u64,
    pub messages: Receiver<Frame>,
    send: SyncSender<Frame>,
    // Set when the hub drops a subscriber that fell behind; a follower may still hold a sender.
    closed: Arc<AtomicBool>,
    follower: Option<sessions::follow::Cancel>,
}

impl Subscription {
    // A follower writes conversation frames into the same stream; it waits while the stream is slow.
    pub(super) fn sender(&self) -> SyncSender<Frame> {
        self.send.clone()
    }

    // The next hub event; conversation frames never reach a listen-only subscription.
    pub(super) fn recv_event(&self, timeout: Duration) -> Result<Message, RecvTimeoutError> {
        match self.messages.recv_timeout(timeout)? {
            Frame::Closed => Err(RecvTimeoutError::Disconnected),
            Frame::Event(message) => Ok(message),
            Frame::Conversation { .. } => Err(RecvTimeoutError::Timeout),
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(cancel) = &self.follower {
            cancel.close();
        }
        self.hub.drop_subscriber(self.id);
    }
}

impl Hub {
    pub(super) fn new(home: &std::path::Path, logs: Arc<obs::runtime::Runtime>) -> Self {
        Self {
            inner: Arc::default(),
            home: home.to_owned(),
            logs,
            streams: Arc::default(),
            offline: Arc::default(),
            catching_up: Arc::default(),
        }
    }

    pub(super) fn catch_up(&self) -> CatchUp {
        self.catching_up.fetch_add(1, Ordering::AcqRel);
        CatchUp(self.catching_up.clone())
    }

    /// Whether this machine has no network, so that no peer can answer.
    pub(super) fn offline(&self) -> bool {
        self.offline.load(Ordering::Acquire) || !mesh::routed()
    }

    // listen hears emitted events without starting the pollers.
    pub(super) fn listen(&self) -> Subscription {
        self.subscribe(Kind::Listen, None)
    }

    fn subscribe(&self, kind: Kind, mesh: Option<&mesh::Sender>) -> Subscription {
        let (send, messages) = mpsc::sync_channel(BUFFER);
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next;
        inner.next += 1;
        let closed = Arc::new(AtomicBool::new(false));
        inner
            .subs
            .insert(id, (kind, send.clone(), Arc::clone(&closed)));
        if kind >= Kind::Peer {
            if let Some(stop) = add_watcher(&mut inner.watchers) {
                self.start_pollers(&stop);
            }
        }
        if kind == Kind::Browser {
            if let Some(stop) = add_watcher(&mut inner.browsers) {
                peers::start(self.clone(), mesh.unwrap().clone(), stop);
            }
        }
        Subscription {
            hub: self.clone(),
            id,
            messages,
            send,
            closed,
            follower: None,
        }
    }

    fn drop_subscriber(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap();
        let Some((kind, _, closed)) = inner.subs.remove(&id) else {
            return;
        };
        closed.store(true, Ordering::Release);
        if kind == Kind::Browser {
            self.drop_watcher(&mut inner, |i| &mut i.browsers);
        }
        if kind >= Kind::Peer {
            self.drop_watcher(&mut inner, |i| &mut i.watchers);
        }
    }

    fn drop_watcher(&self, inner: &mut Inner, select: fn(&mut Inner) -> &mut Watch) {
        let watch = select(inner);
        watch.count -= 1;
        if watch.count != 0 {
            return;
        }
        let generation = watch.generation;
        let hub = self.inner.clone();
        let _ = std::thread::Builder::new()
            .name("events-idle".into())
            .spawn(move || {
                std::thread::sleep(IDLE_GRACE);
                let mut inner = hub.lock().unwrap();
                let watch = select(&mut inner);
                // A returning watcher supersedes this timer.
                if watch.count == 0 && watch.generation == generation {
                    if let Some(stop) = watch.stop.take() {
                        stop.store(true, Ordering::Release);
                    }
                }
            });
    }

    pub(super) fn emit(&self, message: Message) {
        let inner = self.inner.lock().unwrap();
        let full: Vec<u64> = inner
            .subs
            .iter()
            .filter(|(_, (_, send, _))| send.try_send(Frame::Event(message.clone())).is_err())
            .map(|(id, _)| *id)
            .collect();
        drop(inner);
        // A subscriber that fell behind is closed, so its client reconnects for a fresh baseline.
        for id in full {
            self.drop_subscriber(id);
        }
    }

    fn start_pollers(&self, stop: &Arc<AtomicBool>) {
        for topic in topics::ALL {
            let hub = self.clone();
            let stop = Arc::clone(stop);
            let spawned = std::thread::Builder::new()
                .name(format!("events-{}", topic.name))
                .spawn(move || hub.poll(topic, &stop));
            if spawned.is_err() {
                self.fail(&format!("gateway.events.{}", topic.name), "start poller");
            }
        }
    }

    fn poll(&self, topic: &topics::Topic, stop: &AtomicBool) {
        // Parity tests shorten the state poll on both gateways (AGENTPACK_TEST_STATE_POLL, "<n>ms").
        let interval = std::env::var("AGENTPACK_TEST_STATE_POLL")
            .ok()
            .filter(|_| topic.name == "state")
            .and_then(|v| v.strip_suffix("ms").and_then(|n| n.parse().ok()))
            .map_or(topic.interval, Duration::from_millis);
        let name = format!("gateway.events.{}", topic.name);
        let mut db = match sessions::connection() {
            Ok(db) => db,
            Err(e) => return self.fail(&name, &e),
        };
        let mut last = String::new();
        let mut failed = false;
        let mut held = None;
        while !stop.load(Ordering::Acquire) {
            // Half of what a peer did while it was away is no state to show, though a long catch-up still shows progress.
            if topic.name == "state" && self.catching_up.load(Ordering::Acquire) > 0
                && held.get_or_insert_with(Instant::now).elapsed() < CATCH_UP
            {
                std::thread::sleep(Duration::from_millis(100).min(interval));
                continue;
            }
            held = None;
            match (topic.digest)(&mut db, &self.home) {
                Ok(digest) if digest != last => {
                    failed = false;
                    let mut message = Message::topic(topic.name);
                    if let Some(detail) = topic.detail.filter(|_| !last.is_empty()) {
                        message.tables = detail(&mut db, &last, &digest);
                    }
                    last = digest;
                    if message.tables.as_ref().is_none_or(|t| !t.is_empty()) {
                        let sessions = message
                            .tables
                            .as_ref()
                            .is_some_and(|t| t.iter().any(|t| t == "sessions"));
                        let library = topic.name == "state"
                            && message.tables.as_ref().is_none_or(|tables| {
                                tables.iter().any(|table| {
                                    matches!(
                                        table.as_str(),
                                        "registry_objects"
                                            | "registry_heads"
                                            | "registry_names"
                                            | "registry_tombstones"
                                    )
                                })
                            });
                        self.emit(message);
                        if topic.name == "state" && sessions {
                            self.emit(Message::topic("sessions"));
                        }
                        if library {
                            self.emit(Message::topic("library"));
                        }
                    }
                }
                Ok(_) => failed = false,
                // Report a failing poller once, not every interval.
                Err(e) if !failed => {
                    failed = true;
                    self.fail(&name, &e);
                }
                Err(_) => {}
            }
            let deadline = Instant::now() + interval;
            while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100).min(interval));
            }
        }
    }

    fn fail(&self, name: &str, message: &str) {
        let mut event = obs::Event::new(&self.logs.node, "gateway", "background", name, "");
        event.fail(message);
        self.logs.record(event);
    }
}

// Returns the stop flag of newly started pollers.
fn add_watcher(watch: &mut Watch) -> Option<Arc<AtomicBool>> {
    watch.count += 1;
    watch.generation += 1;
    if watch.stop.is_some() {
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    watch.stop = Some(Arc::clone(&stop));
    Some(stop)
}

// GET /api/events serves the hub as a server-sent event stream.
pub(super) fn serve(g: &mut Gateway, request: Request, call: &Call) {
    #[cfg(target_os = "linux")]
    if g.lifecycle.is_some()
        && call
            .arg("session")
            .is_some_and(|id| g.launches.stream(g.db, id, &request))
    {
        return g
            .launches
            .browser_events(g.db, request, g.archive.home, g.logs.hook.logs());
    }
    let kind = if call.peer.is_some() {
        Kind::Peer
    } else {
        Kind::Browser
    };
    let check = Access {
        peer: call.peer.as_ref().map(|p| p.node.clone()),
        hash: call.hash,
        local: call.caller == Caller::Cli,
    };
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.events.streams, MAX_STREAMS) else {
        return call.finish(request, Err((503, "too many streams")));
    };
    let mut subscription = g.events.subscribe(kind, Some(&g.mesh.sender));
    subscription.follower = sessions::follow::start(g, call, &request, &subscription);
    let logs = g.logs.hook.logs();
    let spawned = std::thread::Builder::new()
        .name("events-stream".into())
        .spawn(move || {
            let _slot = slot;
            let mut db = None;
            stream(request, &subscription, || check.allowed(&mut db, &logs));
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("could not start an event stream");
    }
}

struct Access {
    peer: Option<String>,
    hash: Option<[u8; 33]>,
    local: bool,
}

impl Access {
    fn allowed(&self, cached: &mut Option<Handle>, logs: &obs::runtime::Runtime) -> bool {
        if self.local && self.peer.is_none() {
            return true;
        }
        // Admission already checked access. Open a handle when a stream needs its first recheck.
        let db = match cached {
            Some(db) => db,
            None => match sessions::connection() {
                Ok(db) => cached.insert(db),
                Err(error) => {
                    let mut event =
                        obs::Event::new(&logs.node, "gateway", "background", "gateway.events", "");
                    event.fail(&error);
                    logs.record(event);
                    return false;
                }
            },
        };
        if let Some(peer) = &self.peer {
            return mesh::enrolled(db, peer) == Ok(true);
        }
        let Some(hash) = &self.hash else { return false };
        let Ok(now) = now_ms() else { return false };
        transaction(db, false, |db| {
            browser_auth::authenticate(db, hash, now).map_err(|_| UNAVAILABLE)
        })
        .is_ok_and(|account| account.is_some())
    }
}

// The followed chat's ID, which prefixes each conversation event ID as in Go.
fn follow_id(query: &str) -> String {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "session")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

fn stream(mut request: Request, subscription: &Subscription, mut allowed: impl FnMut() -> bool) {
    let follower = subscription.follower.clone();
    let closed = Arc::clone(&subscription.closed);
    let wake = subscription.sender();
    let _disconnect = http::watch_disconnect(&mut request, &subscription.hub.logs, move || {
        closed.store(true, Ordering::Release);
        if let Some(cancel) = follower {
            cancel.close();
        } else {
            let _ = wake.try_send(Frame::Closed);
        }
    });
    let sync = request.url().split('?').next() == Some("/api/sync/events");
    let request_query = request
        .url()
        .split_once('?')
        .map_or("", |(_, q)| q)
        .to_owned();
    let reply = add(
        add(
            Response::from_data(Vec::new()).with_chunked_threshold(0),
            "Content-Type",
            "text/event-stream",
        ),
        "Cache-Control",
        "no-store",
    );
    let version = request.http_version().clone();
    let (mut trace, raw) = request.into_upgrade();
    let mut out = raw.into_writer();
    if trace
        .prepare(secure_headers(reply, true))
        .raw_print(&mut out, version, &[], true, None)
        .and_then(|_| out.flush())
        .is_err()
    {
        return;
    }
    if sync {
        let first = "event: state\ndata: {\"topic\":\"state\"}\n\n";
        if write!(out, "{:x}\r\n{first}\r\n", first.len())
            .and_then(|_| out.flush())
            .is_err()
        {
            return;
        }
        trace.response_bytes += first.len() as u64;
    }
    let mut ping = Instant::now() + PING;
    let mut auth = Instant::now() + AUTH_CHECK;
    loop {
        if subscription.closed.load(Ordering::Acquire) {
            break;
        }
        let wait = ping.min(auth).saturating_duration_since(Instant::now());
        let frame = match subscription.messages.recv_timeout(wait) {
            Ok(Frame::Closed) => break,
            Ok(Frame::Conversation { event, seq, body }) => {
                let id = if seq > 0 {
                    format!("id: {}:{seq}\n", follow_id(&request_query))
                } else {
                    String::new()
                };
                let body = if body.is_empty() {
                    "{}".to_owned()
                } else {
                    body
                };
                format!("{id}event: {event}\ndata: {body}\n\n")
            }
            Ok(Frame::Event(message)) => {
                if message.auth_changed() && !allowed() {
                    break;
                }
                if message.topic == "auth" {
                    continue;
                }
                format!(
                    "{}data: {}\n\n",
                    if sync && message.topic == "state" {
                        "event: state\n"
                    } else {
                        ""
                    },
                    serde_json::to_string(&message).unwrap_or_default()
                )
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) if Instant::now() >= auth => {
                if !allowed() {
                    break;
                }
                auth = Instant::now() + AUTH_CHECK;
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {
                ping = Instant::now() + PING;
                ": ping\n\n".into()
            }
        };
        if write!(out, "{:x}\r\n{frame}\r\n", frame.len())
            .and_then(|_| out.flush())
            .is_err()
        {
            return;
        }
        trace.response_bytes += frame.len() as u64;
    }
    let _ = out.write_all(b"0\r\n\r\n").and_then(|_| out.flush());
}

mod topics {
    use super::*;
    use sha2::{Digest, Sha256};

    pub(super) struct Topic {
        pub name: &'static str,
        pub interval: Duration,
        pub digest: fn(&mut Handle, &std::path::Path) -> Result<String, String>,
        // None for an unknown change; an empty list for a change to skip.
        pub detail: Option<fn(&mut Handle, &str, &str) -> Option<Vec<String>>>,
    }

    pub(super) static ALL: &[Topic] = &[
        Topic {
            name: "state",
            interval: Duration::from_secs(2),
            digest: state,
            detail: Some(changed_tables),
        },
        // The fallback catches terminal-only state that workers do not persist.
        Topic {
            name: "sessions",
            interval: Duration::from_secs(30),
            digest: terminals,
            detail: None,
        },
        Topic {
            name: "projects",
            interval: Duration::from_secs(10),
            digest: projects,
            detail: None,
        },
    ];

    fn hash(data: &[u8]) -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn state(db: &mut Handle, _: &std::path::Path) -> Result<String, String> {
        integer_query(
            db,
            b"SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='sync_batches'),0)",
            &[],
        )
        .map(|v| v.unwrap_or_default().to_string())
    }

    // A streaming chat bumps these on its session row each flush; no list shows them.
    const STREAMING: [&str; 3] = ["last_seq", "last_event_at", "conversation_truncated"];

    pub(super) fn changed_tables(
        db: &mut Handle,
        previous: &str,
        current: &str,
    ) -> Option<Vec<String>> {
        let (from, to) = (previous.parse::<i64>().ok()?, current.parse::<i64>().ok()?);
        if to <= from {
            return None;
        }
        let mut tables: Vec<String> = Vec::new();
        let mut seen = false;
        bound_rows(
            db,
            DB_PREPARE,
            br#"SELECT DISTINCT "table","column" FROM sync_log WHERE batch>?1 AND batch<=?2
            UNION SELECT "table","column" FROM sync_replayed WHERE batch>?1 AND batch<=?2"#,
            &[&integer(from), &integer(to)],
            2,
            |row| {
                let (table, column) = (db_string(row)?, db_string(row)?);
                seen = true;
                if !(table == "sessions" && STREAMING.contains(&column.as_str())
                    || tables.contains(&table))
                {
                    tables.push(table);
                }
                Ok(())
            },
        )
        .ok()?;
        seen.then_some(tables)
    }

    fn terminals(db: &mut Handle, home: &std::path::Path) -> Result<String, String> {
        let mut ids = Vec::new();
        bound_rows(db, DB_PREPARE, b"SELECT id FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND ended_at=0 AND transport<>'acp' ORDER BY id", &[], 1, |row| {
            ids.push(db_string(row)?);
            Ok(())
        })?;
        let states: Vec<String> = ids
            .iter()
            .map(|id| {
                let state = worker_conversation::WorkerRecord::load(home, id)
                    .ok()
                    .and_then(|record| record.state().ok())
                    .and_then(|state| serde_json::to_string(&state).ok());
                format!("{id}={}", state.unwrap_or_default())
            })
            .collect();
        Ok(hash(states.join("\n").as_bytes()))
    }

    fn projects(db: &mut Handle, _: &std::path::Path) -> Result<String, String> {
        let mut rows = Vec::new();
        let sql = format!("SELECT {} FROM (
            SELECT *,row_number() OVER (PARTITION BY directory,harness,mode ORDER BY last_used DESC,id DESC) AS rank
            FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND hidden=0 AND transport<>'shell' AND directory<>''
            AND coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0) WHERE rank=1 ORDER BY last_used DESC,id DESC LIMIT 100", saved_sessions::COLUMNS);
        saved_sessions::query_rows(db, &sql, &[], "", |row, _| rows.push(row))
            .map_err(|(_, m)| m.to_owned())?;
        let mut parts = Vec::new();
        for mut row in rows {
            row.id.clear();
            row.state = Default::default();
            let folder = sessions::recent::RecentFolder::check(row, false);
            let lock = std::path::Path::new(&folder.session.directory).join("pack.lock");
            let stamp = (!folder.details_deferred && !sessions::paths::requires_user_access(&lock))
                .then(|| lock.metadata().ok())
                .flatten()
                .map(|m| format!("{:?}:{}", m.modified().ok(), m.len()))
                .unwrap_or_default();
            parts.push(format!(
                "{}\n{stamp}",
                serde_json::to_string(&folder).map_err(|e| e.to_string())?
            ));
        }
        Ok(hash(parts.join("\n").as_bytes()))
    }
}
