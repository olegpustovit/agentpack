// gateway.follow_conversation: /api/events?session=ID also carries that chat's conversation, read
// from its worker, its stored log, or the owning peer.
use super::*;
use crate::state::obs;
use events::{
    link::{watched, Link},
    Frame, Subscription,
};
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::time::Instant;

const RECHECK: Duration = Duration::from_secs(30);
const MAX_DELAY: Duration = Duration::from_secs(30);
const SNAPSHOT_BYTES: usize = 4 << 20;

enum Failed {
    // The chat has no stream here: the browser falls back to reading pages.
    Unsupported,
    // Nothing serves the chat now; wait for a change.
    Unavailable,
    Other(String),
    Closed,
}

struct Follow {
    readable: bool,
    id: String,
    owner: String,
    home: std::path::PathBuf,
    remote: Option<String>,
    user: (String, String),
    send: SyncSender<Frame>,
    link: Link,
    closed: Arc<AtomicBool>,
}

#[derive(Clone)]
pub(in crate::gateway) struct Cancel(Arc<Cancellation>);

struct Cancellation {
    link: Link,
    closed: Arc<AtomicBool>,
    stream: SyncSender<Frame>,
    changes: SyncSender<Frame>,
}

impl Cancel {
    pub(in crate::gateway) fn close(&self) {
        if !self.0.closed.swap(true, Ordering::AcqRel) {
            self.0.link.close();
            let _ = self.0.changes.try_send(Frame::Closed);
            let _ = self.0.stream.try_send(Frame::Closed);
        }
    }
}

pub(in crate::gateway) fn start(
    g: &mut Gateway,
    call: &Call,
    request: &Request,
    subscription: &Subscription,
) -> Option<Cancel> {
    let id = call.arg("session")?.to_owned();
    if !request.url().starts_with("/api/events") || !worker::valid_id(&id) || id.len() > 128 {
        return None;
    }
    let last = unique_header(request, "Last-Event-ID")
        .ok()
        .flatten()
        .unwrap_or_default();
    let mut since = conversation::cursor(call.arg("since").unwrap_or_default());
    if let Some(seq) = last.strip_prefix(&format!("{id}:")) {
        since = since.max(conversation::cursor(seq));
    }
    let owner = call.arg("owner").unwrap_or_default().to_owned();
    let row = saved_sessions::lookup(g.db, &id, false, "").ok().flatten();
    let viewer = account(g.db, call).ok();
    // A chat the caller cannot read falls back to its pages, which answer not found.
    let readable = row
        .as_ref()
        .is_none_or(|r| viewer.as_ref().is_some_and(|v| r.readable(v)));
    let remote = row
        .map(|row| row.node_id)
        .filter(|node| !node.is_empty())
        .or_else(|| (!owner.is_empty() && owner != "local").then(|| owner.clone()))
        .filter(|node| mesh::node_id(g.db).is_ok_and(|local| local != *node));
    let user = viewer.map(|a| (a.email, a.incarnation)).unwrap_or_default();
    let link = Link::default();
    let changes = g.events.listen();
    let cancel = Cancel(Arc::new(Cancellation {
        link: link.clone(),
        closed: Arc::default(),
        stream: subscription.sender(),
        changes: changes.sender(),
    }));
    let follow = Follow {
        readable,
        id,
        owner,
        home: g.archive.home.to_owned(),
        remote,
        user,
        send: subscription.sender(),
        link,
        closed: Arc::clone(&cancel.0.closed),
    };
    let logs = g.logs.hook.logs();
    let spawned = std::thread::Builder::new()
        .name("follow-conversation".into())
        .spawn(move || follow.run(since, &changes, &logs));
    if spawned.is_err() {
        g.logs.hook.fail_msg("start gateway.follow_conversation");
        return None;
    }
    Some(cancel)
}

impl Follow {
    fn run(&self, mut since: i64, changes: &Subscription, logs: &obs::runtime::Runtime) {
        let Ok(mut db) = connection() else {
            return self.fail(logs, "open state");
        };
        let mut delay = Duration::from_secs(1);
        let mut last_failure = String::new();
        let mut again = false;
        while !self.closed.load(Ordering::Acquire) {
            let (live, result) = self.read(&mut db, &mut since, again);
            again = true;
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            match result {
                Err(Failed::Closed) => return,
                Err(Failed::Unsupported) => {
                    let _ = self.frame("conversation_fallback", 0, String::new());
                    return;
                }
                Err(Failed::Other(message)) => {
                    if message != last_failure {
                        self.fail(logs, &message);
                    }
                    last_failure = message;
                }
                Ok(()) => {
                    last_failure.clear();
                    delay = Duration::from_secs(1);
                }
                Err(Failed::Unavailable) => {}
            }
            let waiting = if live {
                // The worker is restarting or exiting.
                self.wait(changes, Duration::from_secs(1), |_| false)
            } else if !last_failure.is_empty() {
                let waiting = self.wait(changes, delay, |m| m.topic == "nodes");
                delay = (delay * 2).min(MAX_DELAY);
                waiting
            } else {
                // Idle chats and unavailable peers wait for a state or mesh change.
                self.wait(changes, RECHECK, |m| {
                    m.topic == "nodes"
                        || m.topic == "state"
                            && m.tables.as_ref().is_none_or(|t| {
                                t.iter()
                                    .any(|t| t == "sessions" || t == "conversation_events")
                            })
                })
            };
            if !waiting {
                return;
            }
        }
    }

    fn wait(
        &self,
        changes: &Subscription,
        duration: Duration,
        changed: impl Fn(&events::Message) -> bool,
    ) -> bool {
        let deadline = Instant::now() + duration;
        while !self.closed.load(Ordering::Acquire) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return true;
            }
            match changes.recv_event(remaining) {
                Ok(message) if changed(&message) => return true,
                Ok(_) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return true,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            }
        }
        false
    }

    fn fail(&self, logs: &obs::runtime::Runtime, message: &str) {
        let mut event = obs::Event::new(
            &logs.node,
            "gateway",
            "background",
            "relay_conversation",
            "",
        );
        event.session_id.clone_from(&self.id);
        event.fail(message);
        logs.record(event);
    }

    fn frame(&self, event: &'static str, seq: i64, body: String) -> Result<(), Failed> {
        self.send
            .send(Frame::Conversation { event, seq, body })
            .map_err(|_| Failed::Closed)
    }

    // readConversationStream: live reports that an upstream stream was open.
    fn read(&self, db: &mut Handle, since: &mut i64, again: bool) -> (bool, Result<(), Failed>) {
        let row = match saved_sessions::lookup(db, &self.id, false, "") {
            Ok(row) => row,
            Err(_) => return (false, Err(Failed::Other("read session".into()))),
        };
        if !self.readable
            || row
                .as_ref()
                .is_some_and(|r| r.transport != "acp" || r.archived_at.is_some())
        {
            return (false, Err(Failed::Unsupported));
        }
        if row.as_ref().is_some_and(|r| r.ended_at.is_some()) {
            return (false, self.stored(db, since));
        }
        let Some(remote) = &self.remote else {
            let local = row
                .as_ref()
                .map(|r| r.node_id.clone())
                .filter(|n| !n.is_empty());
            let here = mesh::node_id(db).ok();
            let owner = if self.owner.is_empty() || self.owner == "local" {
                here.clone()
            } else {
                Some(self.owner.clone())
            };
            if local.or(owner) != here {
                return (false, Err(Failed::Unavailable));
            }
            let Ok(record) = worker_conversation::WorkerRecord::load(&self.home, &self.id) else {
                // A starting session can already contain prompts accepted directly by the gateway.
                return (false, self.stored(db, since));
            };
            let url = format!(
                "http://{}/conversation?since={since}&stream=1",
                record.address
            );
            return (
                true,
                self.relay(&url, Some(&format!("Bearer {}", record.secret)), since, again),
            );
        };
        // Looked up each time: a chat opened while offline finds its peer once there is a network.
        let Some(peer) = mesh::resolve(db)(remote) else {
            return (false, Err(Failed::Unavailable));
        };
        let url = format!(
            "http://{}/api/sessions/{}/conversation?since={since}&stream=1",
            peer,
            self.id
        );
        (true, self.relay(&url, None, since, again))
    }

    fn stored(&self, db: &mut Handle, since: &mut i64) -> Result<(), Failed> {
        let unavailable = |_| Failed::Unavailable;
        let truncated = integer_query(
            db,
            b"SELECT conversation_truncated FROM sessions WHERE id=?",
            &[&text_param(&self.id)],
        )
        .map_err(unavailable)?
        .ok_or(Failed::Unavailable)?
            != 0;
        let mut entries = Vec::new();
        let mut total = 0;
        let mut cut = truncated;
        bound_rows(db, DB_PREPARE, b"SELECT seq,body FROM conversation_events WHERE session_id=? AND seq>? ORDER BY seq DESC", &[&text_param(&self.id), &integer(*since)], 2, |row| {
            if cut && total > 0 || total > SNAPSHOT_BYTES {
                return Ok(());
            }
            let (seq, body) = (take_integer(row)?, db_string(row)?);
            if body.len() + 1 > SNAPSHOT_BYTES - total {
                cut = true;
                total = SNAPSHOT_BYTES + 1;
                return Ok(());
            }
            total += body.len() + 1;
            entries.push((seq, body));
            Ok(())
        })
        .map_err(unavailable)?;
        if cut {
            self.frame("conversation_truncated", 0, String::new())?;
        }
        for (seq, body) in entries.into_iter().rev() {
            let body = log_entry(&body).ok_or(Failed::Unavailable)?;
            self.frame("conversation", seq, body)?;
            *since = seq;
        }
        Ok(())
    }

    fn relay(&self, url: &str, bearer: Option<&str>, since: &mut i64, again: bool) -> Result<(), Failed> {
        let client = self.link.agent().ok_or(Failed::Closed)?;
        let mut request = client.get(url).header("Accept", "text/event-stream");
        if let Some(bearer) = bearer {
            request = request.header("Authorization", bearer);
        } else if !self.user.0.is_empty() {
            request = request
                .header("X-Agentpack-User", &self.user.0)
                .header("X-Agentpack-Incarnation", &self.user.1);
        }
        let mut response = request
            .call()
            .map_err(|e| Failed::Other(unreachable(&e.to_string())))?;
        let event_stream = response
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"));
        match response.status().as_u16() {
            404 => return Err(Failed::Unsupported),
            200 if !event_stream => return Err(Failed::Unsupported),
            200 => {}
            status => return Err(Failed::Other(format!("conversation stream: HTTP {status}"))),
        }
        if again {
            // The reader takes what it missed in one read; the entries below then only fill in what is newer.
            self.frame("conversation_gap", 0, String::new())?;
        }
        let reader = BufReader::new(watched(
            client.clone(),
            response.body_mut().with_config().limit(u64::MAX).reader(),
        ));
        let (mut id, mut kind, mut data) = (String::new(), String::new(), String::new());
        for line in reader.split(b'\n') {
            let line = line.map_err(|_| Failed::Other("peer unreachable".into()))?;
            let line =
                String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line)).into_owned();
            if !line.is_empty() {
                let (field, value) = line.split_once(':').map_or((line.as_str(), ""), |(f, v)| {
                    (f, v.strip_prefix(' ').unwrap_or(v))
                });
                match field {
                    "id" => id = value.to_owned(),
                    "event" => kind = value.to_owned(),
                    "data" => {
                        if !data.is_empty() {
                            data.push('\n');
                        }
                        data.push_str(value);
                    }
                    _ => {}
                }
                if data.len() > SNAPSHOT_BYTES + 1024 {
                    return Err(Failed::Other("conversation event too large".into()));
                }
                continue;
            }
            let (event_id, event, body) = (
                std::mem::take(&mut id),
                std::mem::take(&mut kind),
                std::mem::take(&mut data),
            );
            match event.as_str() {
                "truncated" => self.frame("conversation_truncated", 0, String::new())?,
                "gap" => self.frame("conversation_gap", 0, String::new())?,
                "derived" => self.frame("conversation_derived", 0, body)?,
                _ => {
                    let seq = if event_id.is_empty() {
                        serde_json::from_str::<Value>(&body)
                            .ok()
                            .and_then(|v| v["seq"].as_i64())
                    } else {
                        event_id.parse().ok()
                    };
                    let Some(seq) = seq.filter(|seq| !body.is_empty() && *seq > *since) else {
                        continue;
                    };
                    self.frame("conversation", seq, body)?;
                    *since = seq;
                }
            }
        }
        Ok(())
    }
}

fn unreachable(message: &str) -> String {
    if [
        "connection refused",
        "timed out",
        "unreachable",
        "no such host",
        "Connection",
        "io:",
    ]
    .iter()
    .any(|s| message.contains(s))
    {
        "peer unreachable".into()
    } else {
        message.to_owned()
    }
}

// acp.LogEntry re-encoded as Go does: seq, ts, kind and the compacted payload.
fn log_entry(body: &str) -> Option<String> {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct Entry<'a> {
        #[serde(default)]
        seq: i64,
        #[serde(default)]
        ts: i64,
        #[serde(default)]
        kind: String,
        #[serde(borrow)]
        payload: Option<&'a serde_json::value::RawValue>,
    }
    let entry: Entry = serde_json::from_str(body).ok()?;
    agents::compact_json(&serde_json::to_string(&entry).ok()?)
}
