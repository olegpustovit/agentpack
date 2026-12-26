use crate::client::{Client, Error, ErrorKind, Options};
use crate::readers::{limits::Limit, sessions::Project, status::Status};
use crate::store::{Gateway, SessionRow};
use serde::Deserialize;
use std::io::{self, BufRead, BufReader, Read};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use ureq::http::Method;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Queries(u32);

impl Queries {
    pub const SESSIONS: Self = Self(1);
    pub const PROJECTS: Self = Self(2);
    pub const NODES: Self = Self(4);
    pub const STATUS: Self = Self(8);
    pub const LIMITS: Self = Self(16);
    pub const CREW: Self = Self(64);
    pub const CHECKOUT: Self = Self(128);
    pub const USAGE: Self = Self(1 << 8);
    pub const DEFAULTS: Self = Self(1 << 9);
    pub const AGENTS: Self = Self(1 << 10);
    pub const MCP: Self = Self(1 << 11);
    pub const GIT: Self = Self(1 << 12);
    pub const OMP: Self = Self(1 << 13);
    pub const ISSUES: Self = Self(1 << 14);
    pub const MEMORY: Self = Self(1 << 15);
    pub const CREW_PROGRESS: Self = Self(1 << 16);
    pub const PACKAGES: Self = Self(1 << 17);
    pub const ALL: Self = Self((Self::PACKAGES.0 << 1) - 1 - Self::SIGNED_OUT.0);
    pub const SIGNED_OUT: Self = Self(32);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn without(self, queries: Self) -> Self {
        Self(self.0 & !queries.0)
    }

    pub fn contains(self, kind: Self) -> bool {
        self.0 & kind.0 != 0
    }
}

#[derive(Deserialize)]
struct Message {
    topic: Box<str>,
    #[serde(default)]
    node: Box<str>,
    tables: Option<Vec<Box<str>>>,
}

fn state_queries(tables: Option<&[Box<str>]>) -> Queries {
    let Some(tables) = tables else {
        return Queries::ALL;
    };
    let mut dirty = Queries::default();
    for table in tables {
        dirty.0 |= match table.as_ref() {
            "sessions" => Queries::SESSIONS.0,
            "project_packs" => Queries::PROJECTS.0,
            "app_instances" | "project_app_configs" | "project_app_secret_bindings" => Queries::CHECKOUT.0,
            "node_settings" => Queries::NODES.0 | Queries::STATUS.0,
            "mesh_nodes" => Queries::NODES.0,
            // Global packages are rows of mesh_settings.
            "mesh_settings" => Queries::NODES.0 | Queries::PACKAGES.0,
            "users" | "auth_sessions" => Queries::STATUS.0,
            "limits" => Queries::LIMITS.0,
            "usage_hourly" | "limit_samples" => Queries::USAGE.0,
            "issues" | "issue_counts" => Queries::ISSUES.0,
            "mcp_credentials" | "mcp_credential_approvals" => Queries::MCP.0,
            "git_identities" | "git_identity_defaults" => Queries::GIT.0,
            "git_identity_bindings" => Queries::GIT.0 | Queries::CHECKOUT.0,
            "agent_snapshots" | "agent_credentials" | "agent_credential_installs" => Queries::AGENTS.0,
            "agent_defaults" => Queries::DEFAULTS.0,
            "omp_settings" => Queries::OMP.0,
            "crew_memories" | "crew_memory_use" => Queries::MEMORY.0,
            "conversation_events"
            | "acp_session_owners"
            | "archive_blobs"
            | "archive_edits"
            | "archive_event_clocks"
            | "blob_locations"
            | "registry_objects"
            | "registry_names"
            | "registry_heads"
            | "registry_tombstones"
            | "registry_drafts"
            | "cache_locations"
            | "push_keys"
            | "push_subscriptions" => 0,
            value if value.starts_with("crew_") => Queries::CREW.0,
            _ => return Queries::ALL,
        };
    }
    dirty
}

pub(crate) struct Sse {
    reader: BufReader<ureq::BodyReader<'static>>,
    line: String,
    event: String,
    data: String,
    pub(crate) finite: bool,
}

impl Sse {
    pub(crate) fn open(client: &mut Client, path: &str, node: Option<&str>) -> Result<Self, Error> {
        if client.token.is_none() {
            return Err(ErrorKind::SignedOut.into());
        }
        let response = client.open(
            Method::GET,
            path,
            None,
            Options {
                node,
                timeout: Some(Duration::from_secs(5)),
                stream: true,
                ..Options::default()
            },
        )?;
        let finite = response.headers().contains_key(ureq::http::header::CONTENT_LENGTH);
        Ok(Self {
            reader: BufReader::new(response.into_body().into_reader()),
            finite,
            line: String::new(),
            event: String::new(),
            data: String::new(),
        })
    }

    pub(crate) fn next(&mut self) -> io::Result<Option<(&str, &str)>> {
        const MAX_EVENT: u64 = 16 * 1024 * 1024;
        self.event.clear();
        self.data.clear();
        loop {
            self.line.clear();
            let read = self
                .reader
                .by_ref()
                .take(MAX_EVENT + 1)
                .read_line(&mut self.line)?;
            if read == 0 {
                return Ok(None);
            }
            if read as u64 > MAX_EVENT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let line = self.line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    self.data.pop();
                    return Ok(Some((&self.event, &self.data)));
                }
                self.event.clear();
            } else if let Some(event) = line.strip_prefix("event:") {
                self.event.clear();
                self.event.push_str(event.trim_start());
            } else if let Some(data) = line.strip_prefix("data:") {
                if self.data.len().saturating_add(data.len()) as u64 >= MAX_EVENT {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
                self.data.push('\n');
            }
        }
    }
}

pub struct EventStream(Sse);

impl EventStream {
    pub fn open(client: &mut Client) -> Result<Self, Error> {
        Ok(Self(Sse::open(client, "/api/events", None)?))
    }

    pub fn next_change(&mut self) -> io::Result<Option<Queries>> {
        while let Some((kind, data)) = self.0.next()? {
            if !kind.is_empty() && kind != "state" {
                continue;
            }
            let message: Message = serde_json::from_slice(data.as_bytes())?;
            let queries = match message.topic.as_ref() {
                "state" => state_queries(message.tables.as_deref()),
                "nodes" => Queries::NODES.union(Queries::SESSIONS).union(Queries::STATUS),
                "limits" => Queries::LIMITS,
                "projects" => Queries::PROJECTS,
                "crew_progress" => Queries::CREW_PROGRESS,
                // The gateway emits local sessions after the corresponding state event.
                "sessions" if !message.node.is_empty() && message.node.as_ref() != "local" => {
                    Queries::SESSIONS
                }
                _ => continue,
            };
            if queries.0 != 0 {
                return Ok(Some(queries));
            }
        }
        Ok(None)
    }
}

#[derive(Default)]
pub struct SessionRefresh {
    last_change: Option<Instant>,
    next: Option<Instant>,
    pending: bool,
}

impl SessionRefresh {
    pub fn poll(&mut self, now: Instant, changed: bool) -> bool {
        const WINDOW: Duration = Duration::from_millis(250);
        if changed {
            if self.last_change.is_none_or(|last| now - last >= WINDOW) {
                self.next = Some(now);
            }
            self.last_change = Some(now);
            self.pending = true;
        }
        if self.deadline().is_some_and(|due| now >= due) {
            self.pending = false;
            self.next = Some(now + WINDOW);
            return true;
        }
        false
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.next.filter(|_| self.pending)
    }
}

#[derive(Default)]
pub struct Backoff(usize);

impl Backoff {
    pub fn retry_at(&mut self, now: Instant) -> Instant {
        const STEPS: [u64; 7] = [500, 1000, 2000, 4000, 8000, 16000, 30000];
        let delay = STEPS[self.0];
        self.0 = (self.0 + 1).min(STEPS.len() - 1);
        now + Duration::from_millis(delay)
    }
}

pub struct EventsWorker {
    stop: EventStop,
    done: Option<JoinHandle<()>>,
}

#[derive(Clone)]
pub struct EventStop {
    agent: ureq::Agent,
    stop: mpsc::SyncSender<()>,
}

impl EventStop {
    pub fn close(&self) {
        let _ = self.stop.try_send(());
        self.agent.clone().shutdown();
    }
}

#[derive(Clone)]
pub struct Updates(Arc<Pending>);

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StreamState {
    #[default]
    Disconnected,
    Connected,
    NeedsUpdate,
    /// The gateway itself does not answer.
    Unreachable,
}

struct Pending {
    flags: AtomicU32,
    stream: AtomicU8,
    signal: Option<mpsc::SyncSender<()>>,
    worker: Option<thread::Thread>,
}

impl Updates {
    pub fn channel() -> (Self, mpsc::Receiver<()>) {
        let (send, receive) = mpsc::sync_channel(1);
        (
            Self(Arc::new(Pending {
                flags: AtomicU32::new(0),
                stream: AtomicU8::new(StreamState::Disconnected as u8),
                signal: Some(send),
                worker: None,
            })),
            receive,
        )
    }

    pub fn for_worker() -> Self {
        Self(Arc::new(Pending {
            flags: AtomicU32::new(0),
            stream: AtomicU8::new(StreamState::Disconnected as u8),
            signal: None,
            worker: Some(thread::current()),
        }))
    }

    pub fn take(&self) -> Queries {
        Queries(self.0.flags.swap(0, Ordering::AcqRel))
    }

    fn send(&self, queries: Queries) {
        self.0.flags.fetch_or(queries.0, Ordering::Release);
        self.notify();
    }

    pub fn stream_state(&self) -> StreamState {
        match self.0.stream.load(Ordering::Acquire) {
            value if value == StreamState::Connected as u8 => StreamState::Connected,
            value if value == StreamState::NeedsUpdate as u8 => StreamState::NeedsUpdate,
            value if value == StreamState::Unreachable as u8 => StreamState::Unreachable,
            _ => StreamState::Disconnected,
        }
    }

    fn set_stream_state(&self, state: StreamState) {
        if self.0.stream.swap(state as u8, Ordering::Release) != state as u8 {
            if let Some(worker) = &self.0.worker {
                worker.unpark();
            }
        }
    }

    fn notify(&self) {
        if let Some(signal) = &self.0.signal {
            let _ = signal.try_send(());
        }
        if let Some(worker) = &self.0.worker {
            worker.unpark();
        }
    }
}

impl EventsWorker {
    /// Call on foreground and drop on background to close the blocked reader.
    pub fn start(client: &Client, updates: Updates) -> io::Result<Self> {
        updates.set_stream_state(StreamState::Disconnected);
        let mut client = client.for_worker();
        let agent = client.agent.clone();
        let (stop, requested) = mpsc::sync_channel(1);
        let done = thread::Builder::new()
            .name("gateway-events".into())
            .spawn(move || {
                let mut backoff = Backoff::default();
                loop {
                    match EventStream::open(&mut client) {
                        Ok(mut stream) => {
                            updates.set_stream_state(StreamState::Connected);
                            updates.send(Queries::ALL);
                            backoff = Backoff::default();
                            while let Ok(Some(queries)) = stream.next_change() {
                                updates.send(queries);
                            }
                            updates.set_stream_state(StreamState::Disconnected);
                        }
                        Err(error)
                            if matches!(error.kind, ErrorKind::SignedOut | ErrorKind::Storage) =>
                        {
                            updates.send(Queries::SIGNED_OUT);
                            break;
                        }
                        Err(error) if error.kind == ErrorKind::NeedsUpdate => {
                            updates.set_stream_state(StreamState::NeedsUpdate);
                        }
                        Err(error) if error.kind == ErrorKind::Unreachable => {
                            updates.set_stream_state(StreamState::Unreachable);
                        }
                        Err(_) => updates.set_stream_state(StreamState::Disconnected),
                    }
                    let until = backoff.retry_at(Instant::now());
                    match requested.recv_timeout(until.saturating_duration_since(Instant::now())) {
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        _ => break,
                    }
                }
            })?;
        Ok(Self {
            stop: EventStop { agent, stop },
            done: Some(done),
        })
    }

    pub fn stop_handle(&self) -> EventStop {
        self.stop.clone()
    }
}

impl Drop for EventsWorker {
    fn drop(&mut self) {
        self.stop.close();
        if let Some(done) = self.done.take() {
            let _ = done.join();
        }
    }
}

pub enum Update {
    Sessions(Result<Vec<SessionRow>, Error>),
    Projects(Result<Vec<Project>, Error>),
    Nodes(Result<Vec<Gateway>, Error>),
    Status(Result<Status, Error>),
    Limits(Result<Vec<Limit>, Error>),
    SignedOut,
}

/// The network worker consumes coalesced event flags and publishes only affected readers.
pub fn refetch(client: &mut Client, queries: Queries, publish: &mut dyn FnMut(Update)) {
    if queries.contains(Queries::SIGNED_OUT) {
        let _ = client.invalidate_token();
    }
    if queries.contains(Queries::SESSIONS) {
        publish(Update::Sessions(client.sessions()));
    }
    if queries.contains(Queries::PROJECTS) {
        publish(Update::Projects(client.projects(None)));
    }
    // Whether this machine is offline decides what the other machines' states mean, so it is known first.
    if queries.contains(Queries::STATUS) {
        publish(Update::Status(client.status()));
    }
    if queries.contains(Queries::NODES) {
        publish(Update::Nodes(client.nodes()));
    }
    if queries.contains(Queries::LIMITS) {
        publish(Update::Limits(client.cached_limits()));
    }
    if client.auth() == crate::auth::Auth::SignedOut {
        publish(Update::SignedOut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_burst_refreshes_at_once_and_combines_the_remaining_changes() {
        let mut refresh = SessionRefresh::default();
        let start = Instant::now();
        assert!(refresh.poll(start, true));
        let mut requests = 1;
        for ms in 1..100 {
            requests += usize::from(refresh.poll(start + Duration::from_millis(ms), true));
        }
        assert!(!refresh.poll(start + Duration::from_millis(249), false));
        requests += usize::from(refresh.poll(start + Duration::from_millis(250), false));
        assert_eq!(requests, 2);
        assert_eq!(refresh.deadline(), None);
        assert!(refresh.poll(start + Duration::from_millis(350), true));
    }

    #[test]
    fn events_backoff_with_injected_time() {
        let mut retry = Backoff::default();
        let mut now = Instant::now();
        for ms in [500, 1000, 2000, 4000, 8000, 16000, 30000, 30000] {
            let deadline = retry.retry_at(now);
            assert_eq!(deadline - now, Duration::from_millis(ms));
            now = deadline;
        }
    }

    #[test]
    fn events_only_refresh_impacted_readers_and_coalesce() {
        assert_eq!(state_queries(None), Queries::ALL);
        assert_eq!(state_queries(Some(&["app_instances".into()])), Queries::CHECKOUT);
        assert_eq!(state_queries(Some(&["crew_agents".into()])), Queries::CREW);
        assert_eq!(state_queries(Some(&["mesh_settings".into()])), Queries::NODES.union(Queries::PACKAGES));
        assert!(Queries::ALL.contains(Queries::PACKAGES));
        assert_eq!(state_queries(Some(&["future_table".into()])), Queries::ALL);
        assert_eq!(
            state_queries(Some(&["sessions".into(), "conversation_events".into()])),
            Queries::SESSIONS
        );
        for (table, reader) in [
            ("usage_hourly", Queries::USAGE), ("limit_samples", Queries::USAGE),
            ("agent_defaults", Queries::DEFAULTS), ("agent_credentials", Queries::AGENTS),
            ("git_identities", Queries::GIT), ("mcp_credential_approvals", Queries::MCP),
            ("omp_settings", Queries::OMP), ("crew_memories", Queries::MEMORY),
        ] {
            assert_eq!(state_queries(Some(&[table.into()])), reader);
            assert!(Queries::ALL.contains(reader));
        }
        assert!(Queries::ALL.contains(Queries::CREW));
        assert!(Queries::ALL.contains(Queries::CHECKOUT));
        let (updates, receiver) = Updates::channel();
        updates.send(Queries::SESSIONS);
        updates.send(Queries::SESSIONS);
        updates.send(Queries::LIMITS);
        receiver.try_recv().unwrap();
        let queries = updates.take();
        assert!(queries.contains(Queries::SESSIONS) && queries.contains(Queries::LIMITS));
        assert!(!queries.contains(Queries::PROJECTS));
        assert!(receiver.try_recv().is_err());
    }
}
