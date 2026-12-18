use super::*;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const MAX_STREAMS: usize = 8;
const HEARTBEAT: Duration = Duration::from_secs(10);
const STATE: &[u8] = b"data: {\"topic\":\"state\",\"node\":\"\",\"tables\":[\"sessions\",\"conversation_events\"]}\n\n";
const STREAM_UNAVAILABLE: Failure = (409, "prepared Claude stream unavailable");

#[derive(Clone, Copy, Default)]
struct Stamp {
    events: u64,
    state: u64,
    closed: bool,
}

#[derive(Default)]
pub(super) struct Events {
    current: Mutex<Stamp>,
    changed: Condvar,
    // Plain /api/events streams are served by the gateway's events hub.
    pub(super) hub: std::sync::OnceLock<events::Hub>,
}

impl Events {
    pub(super) fn publish(&self, refresh_sessions: bool) {
        if let Some(hub) = self.hub.get().filter(|_| refresh_sessions) {
            let mut message = events::Message::topic("state");
            message.tables = Some(vec!["sessions".into(), "conversation_events".into()]);
            hub.emit(message);
        }
        let mut current = self.current.lock().unwrap();
        current.events = current.events.wrapping_add(1);
        if refresh_sessions {
            current.state = current.state.wrapping_add(1);
        }
        self.changed.notify_all();
    }

    pub(super) fn close(&self) {
        self.current.lock().unwrap().closed = true;
        self.changed.notify_all();
    }

    fn snapshot(&self) -> Stamp {
        *self.current.lock().unwrap()
    }

    fn wait(&self, stamp: Stamp, state_only: bool, disconnected: &AtomicBool) -> bool {
        let (_guard, timeout) = self
            .changed
            .wait_timeout_while(self.current.lock().unwrap(), HEARTBEAT, |current| {
                !current.closed
                    && !disconnected.load(Ordering::Acquire)
                    && if state_only {
                        current.state == stamp.state
                    } else {
                        current.events == stamp.events
                    }
            })
            .unwrap();
        timeout.timed_out()
    }
}

pub(super) fn requested(request: &Request) -> bool {
    request.method() == &Method::Get
        && (unique_header(request, "Accept")
            .ok()
            .flatten()
            .is_some_and(|accept| accept.contains("text/event-stream"))
            || arguments(request).any(|(key, value)| key == "stream" && value == "1"))
}

fn arguments(request: &Request) -> url::form_urlencoded::Parse<'_> {
    let query = request.url().split_once('?').map_or("", |(_, query)| query);
    url::form_urlencoded::parse(query.as_bytes())
}

pub(super) fn respond(
    db: &mut Handle,
    request: Request,
    home: &Path,
    id: Option<String>,
    events: Arc<Events>,
    slots: &Arc<()>,
    logs: Arc<crate::state::obs::runtime::Runtime>,
) {
    let prepared = (|| {
        if request.method() != &Method::Get {
            return Err((405, "method not allowed"));
        }
        let browser = id.is_none();
        let mut id = id.unwrap_or_default();
        let hash = browser_auth::cookie_hash(&request).ok_or(LOGIN)?;
        let mut node = None;
        let mut since = None;
        for (key, value) in arguments(&request) {
            match key.as_ref() {
                "session" if browser && id.is_empty() && valid_session_id(&value) => {
                    id = value.into_owned()
                }
                "owner" if browser && node.is_none() => node = Some(value.into_owned()),
                "node" if !browser && node.is_none() => node = Some(value.into_owned()),
                "since" if since.is_none() => since = Some(conversation::cursor(&value)),
                _ => {}
            }
        }
        let last =
            unique_header(&request, "Last-Event-ID").map_err(|_| (400, "invalid Last-Event-ID"))?;
        let last = last.unwrap_or_default();
        let last = if browser {
            last.split_once(':')
                .filter(|(session, _)| *session == id)
                .map_or("", |(_, seq)| seq)
        } else {
            last
        };
        let since = since
            .unwrap_or_default()
            .max(conversation::cursor(last))
            .min(i64::MAX - 1);
        let access = Subscription {
            hash,
            browser,
            node,
            id,
            home: home.into(),
        };
        if !browser {
            transaction(db, false, |db| access.check(db))?;
        }
        if *request.http_version() <= (1, 0) {
            return Err((505, "Claude streaming requires HTTP/1.1"));
        }
        if Arc::strong_count(slots) > MAX_STREAMS {
            return Err((503, "too many Claude conversation streams"));
        }
        Ok((access, since))
    })();
    let (access, since) = match prepared {
        Ok(value) => value,
        Err((status, message)) => {
            let mut reply = error(status, message);
            if status == 405 {
                reply = add(reply, "Allow", "GET");
            }
            let _ = request.respond(secure_headers(reply, true));
            return;
        }
    };
    // The listener is the only slot allocator. A stalled reader cannot block delivery or allocate a queue.
    let slot = Arc::clone(slots);
    if thread::Builder::new()
        .name("claude-events".into())
        .spawn(move || {
            let _slot = slot;
            follow(access, since, request, &events, &logs);
        })
        .is_err()
    {
        eprintln!("ap-host: could not start Claude conversation stream");
    }
}

struct Subscription {
    hash: [u8; 33],
    browser: bool,
    node: Option<String>,
    id: String,
    home: PathBuf,
}

impl Subscription {
    fn check(&self, db: &mut Handle) -> Result<(), Failure> {
        let session = browser_auth::authenticate(db, &self.hash, now_ms()?)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        let viewer = lifecycle::LocalAccount {
            owner: session.owner,
            email: session.email,
            incarnation: session.incarnation,
        };
        let row = conversation::readable_session(db, &viewer, &self.id)?;
        if self.node.as_ref().is_some_and(|node| {
            !node.is_empty() && !(self.browser && node == "local") && *node != row.node_id
        }) {
            return Err((400, "session belongs to another node"));
        }
        if row.harness != "claude"
            || row.transport != "acp"
            || row.archived_at.is_some()
            || row.closed_at.is_some()
            || row.ended_at.is_some()
            || integer_query(
                db,
                b"SELECT node_id=? FROM local_node WHERE id=1",
                &[&text_param(&row.node_id)],
            )
            .map_err(|_| UNAVAILABLE)?
                != Some(1)
        {
            return Err(STREAM_UNAVAILABLE);
        }
        let worker = self
            .home
            .join("network/sessions")
            .join(&self.id)
            .join("worker.json");
        if !matches!(worker.symlink_metadata(), Err(err) if err.kind() == io::ErrorKind::NotFound) {
            return Err(STREAM_UNAVAILABLE);
        }
        Ok(())
    }

    fn page(&mut self, db: &mut Handle, since: i64) -> Result<(Vec<u8>, bool, i64, bool), Failure> {
        transaction(db, false, |db| {
            if self.browser {
                browser_auth::authenticate(db, &self.hash, now_ms()?)
                    .map_err(|_| LOGIN)?
                    .ok_or(LOGIN)?;
                if self.id.is_empty() {
                    return Ok((Vec::new(), false, since, false));
                }
            }
            if let Err(failure) = self.check(db) {
                if self.browser && matches!(failure.0, 400 | 404 | 409) {
                    self.id.clear();
                    return Ok((
                        b"event: conversation_fallback\ndata: {}\n\n".to_vec(),
                        false,
                        since,
                        false,
                    ));
                }
                return Err(failure);
            }
            conversation::live_page(db, &self.id, since, self.browser)
        })
    }
}

fn follow(
    mut access: Subscription,
    mut since: i64,
    mut request: Request,
    events: &Arc<Events>,
    logs: &crate::state::obs::runtime::Runtime,
) {
    let disconnected = Arc::new(AtomicBool::new(false));
    let _disconnect = http::watch_disconnect(&mut request, logs, {
        let disconnected = Arc::clone(&disconnected);
        let events = Arc::clone(events);
        move || {
            let _current = events.current.lock().unwrap();
            disconnected.store(true, Ordering::Release);
            events.changed.notify_all();
        }
    });
    let initialized = (|| {
        let library = libraries::load_pinned("db").map_err(|_| stream_failure())?;
        let mut db =
            crate::state::bootstrap::open(&access.home, &library).map_err(|_| stream_failure())?;
        let seen = events.snapshot();
        let page = access.page(&mut db, since)?;
        Ok::<_, Failure>((db, seen, page))
    })();
    let (mut db, mut seen, mut page) = match initialized {
        Ok(initialized) => initialized,
        Err((status, message)) => {
            let _ = request.respond(secure_headers(error(status, message), true));
            return;
        }
    };
    let mut reply = add(
        Response::from_data(Vec::new()).with_chunked_threshold(0),
        "Content-Type",
        "text/event-stream",
    );
    if page.1 {
        reply = add(reply, "X-Agentpack-Truncated", "true");
    }
    let version = request.http_version().clone();
    let (mut trace, mut out) = request.into_stream();
    // tiny_http buffers ordinary bodies. Flush the headers and each chunk so the first token reaches idle clients.
    if trace
        .prepare(secure_headers(reply, true))
        .raw_print(&mut out, version, &[], true, None)
        .and_then(|_| out.flush())
        .is_err()
    {
        return;
    }
    let mut emit = |data: &[u8]| {
        write!(out, "{:x}\r\n", data.len())?;
        out.write_all(data)?;
        trace.response_bytes += data.len() as u64;
        out.write_all(b"\r\n")?;
        out.flush()
    };
    let mut state_seen = seen.state;
    let mut truncated = false;
    let mut ping = false;
    loop {
        let (data, loss, last, budget_cut) = page;
        if access.browser && seen.state != state_seen {
            if emit(STATE).is_err() {
                return;
            }
            state_seen = seen.state;
        }
        let gap: &[u8] = if access.browser {
            b"event: conversation_gap\ndata: {}\n\n"
        } else {
            b"event: gap\n\n"
        };
        let truncated_event: &[u8] = if access.browser {
            b"event: conversation_truncated\ndata: {}\n\n"
        } else {
            b"event: truncated\n\n"
        };
        if since > 0 && budget_cut && emit(gap).is_err() {
            return;
        }
        if !data.is_empty() && emit(&data).is_err() {
            return;
        }
        if loss && !truncated && emit(truncated_event).is_err() {
            return;
        }
        truncated |= loss;
        since = last;
        if seen.closed {
            break;
        }
        if ping && emit(b": ping\n\n").is_err() {
            return;
        }
        ping = events.wait(seen, access.browser && access.id.is_empty(), &disconnected);
        if disconnected.load(Ordering::Acquire) {
            return;
        }
        // Observe the signal before querying so appends during the query cannot be lost.
        seen = events.snapshot();
        match access.page(&mut db, since) {
            Ok(next) => page = next,
            Err((status, _)) => {
                if status >= 500 {
                    stream_failure();
                }
                break;
            }
        }
    }
    let _ = out.write_all(b"0\r\n\r\n").and_then(|_| out.flush());
}

fn stream_failure() -> Failure {
    eprintln!("ap-host: Claude conversation stream storage failed");
    UNAVAILABLE
}
