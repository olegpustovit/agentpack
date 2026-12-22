mod cells;
mod panels;
pub use panels::{Details, Earlier, Goal, GoalLimits};

use crate::chat_controls::{self, Controls, QueuedPrompt};
use crate::client::{Client, Error, ErrorKind, Timeout};
use crate::events::{Backoff, Sse};
use ap_thread::Thread;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::Cell;
use std::collections::HashMap;
use std::io;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Agent,
    User,
    Thought,
    Tool,
    Plan,
    Subagent,
    Notice,
    Permission,
    Elicitation,
    Rich,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub id: u64,
    pub ts: i64,
    pub kind: Kind,
    pub title: String,
    pub text: String,
    pub status: String,
    pub subagent: String,
    pub diffs: Vec<Box<str>>,
    pub markdown: Option<Arc<crate::markdown::Markdown>>,
    #[serde(default)]
    pub queue_id: Option<crate::intents::Id>,
    #[serde(default)]
    pub queue_key: Option<Box<str>>,
    #[serde(default)]
    pub image: Option<Attachment>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub initial_prompt: bool,
    #[serde(default)]
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<Box<ScriptCell>>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_files: Option<Box<crate::prompt::RecordedFiles>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptCell {
    pub source: Box<str>,
    pub responses: Vec<Box<str>>,
    pub calls: Vec<(Box<str>, Row)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub sha: Box<str>,
    pub name: Box<str>,
    pub size: Option<u64>,
}

fn has_markdown(text: &str) -> bool {
    text.contains(['*', '_', '~', '#', '[', '>', '|', '<', char::from(96)])
}

impl Row {
    pub fn prepare_markdown(&mut self, streaming: bool) {
        if matches!(self.kind, Kind::Agent | Kind::Rich)
            && has_markdown(&self.text)
        {
            self.markdown = Some(Arc::new(crate::markdown::Markdown::parse(
                &self.text, streaming, true,
            )));
        }
    }
}

/// How full the agent's context window is, in tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextUse {
    pub percent: u8,
    /// "42% context".
    pub label: Box<str>,
    pub used: u64,
    pub limit: u64,
}

/// One step of the agent's plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStep {
    pub text: Box<str>,
    pub state: StepState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Active,
    Completed,
}

/// A command the agent runs from the composer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    /// With its slash.
    pub name: Box<str>,
    /// What to write after it.
    pub argument: Box<str>,
    pub text: Box<str>,
}

impl From<&str> for Command {
    fn from(name: &str) -> Self { Self { name: name.into(), ..Self::default() } }
}

pub enum Patch {
    Insert(Row),
    Append {
        text: String,
        markdown: Option<Arc<crate::markdown::Markdown>>,
    },
    Update(Row),
    Tools(Vec<(usize, Row)>),
    Controls(Controls, Option<Row>),
    SignIn(crate::store::Request),
    MoveStarted(Box<str>),
    MoveEnded(Row),
    Context(ContextUse),
    Commands(Vec<Command>),
    Configuration(Vec<crate::store::ConfigSetting>),
}

pub struct RowsChanged {
    pub first: usize,
    pub count: usize,
    pub patch: Patch,
}

impl RowsChanged {
    /// A returned row carries the old allocation back to the worker for retirement.
    pub fn apply(self, rows: &mut Vec<Row>) -> Option<Row> {
        match self.patch {
            Patch::Insert(row) | Patch::MoveEnded(row) => {
                debug_assert_eq!(self.first, rows.len());
                rows.push(row);
                None
            }
            Patch::Append { text, markdown } => {
                rows[self.first].text.push_str(&text);
                let markdown = std::mem::replace(&mut rows[self.first].markdown, markdown);
                // The caller can send this storage back with other retired row allocations.
                Some(Row {
                    text,
                    markdown,
                    ..Row::default()
                })
            }
            Patch::SignIn(_) | Patch::MoveStarted(_) | Patch::Context(..) | Patch::Commands(_) | Patch::Configuration(_) => None,
            Patch::Controls(_, row) => row.map(|row| std::mem::replace(&mut rows[self.first], row)),
            Patch::Update(row) => Some(std::mem::replace(&mut rows[self.first], row)),
            Patch::Tools(changes) => {
                let mut retired = None;
                for (index, row) in changes {
                    if index == rows.len() {
                        rows.push(row);
                    } else {
                        retired = Some(std::mem::replace(&mut rows[index], row));
                    }
                }
                retired
            }
        }
    }
}

#[derive(Deserialize)]
struct TextDelta<'a> {
    seq: u64,
    kind: &'a str,
    #[serde(borrow)]
    payload: DeltaPayload<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeltaPayload<'a> {
    #[serde(default, rename = "_subagent")]
    subagent: Option<&'a str>,
    #[serde(borrow, deserialize_with = "delta_text")]
    text: &'a str,
}

fn delta_text<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<&'de str, D::Error> {
    struct Text;
    impl<'de> serde::de::Visitor<'de> for Text {
        type Value = &'de str;

        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("borrowed text or a text object")
        }

        fn visit_borrowed_str<E: serde::de::Error>(self, text: &'de str) -> Result<Self::Value, E> {
            Ok(text)
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
            #[derive(Deserialize)]
            struct Content<'a> {
                text: &'a str,
            }
            let content = Content::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
            Ok(content.text)
        }
    }
    decoder.deserialize_any(Text)
}

#[derive(Default)]
pub struct Conversation {
    reducer: Thread,
    through: u64,
    history_loaded: bool,
    rows: Vec<Row>,
    tools: HashMap<String, usize>,
    cells: cells::Cells,
    turn: u64,
    queue: Vec<QueuedPrompt>,
    plan: Vec<PlanStep>,
    start_key: Option<Box<str>>,
    requests_open: bool,
    context_percent: Option<u8>,
    configuration: crate::chat_config::LiveConfig,
    after_prompt: bool,
    current: Option<usize>,
    current_capacity: usize,
    returned: Option<mpsc::Receiver<Row>>,
}

impl Conversation {
    pub fn state(&self) -> &ap_thread::State {
        &self.reducer.state
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn ingest(&mut self, line: &[u8]) -> Result<Option<RowsChanged>, ErrorKind> {
        if let Some(first) = self.current {
            if let Ok(delta) = serde_json::from_slice::<TextDelta<'_>>(line) {
                let kind = match delta.kind {
                    "agent_message_chunk" => Some(Kind::Agent),
                    "agent_thought_chunk" => Some(Kind::Thought),
                    _ => None,
                };
                let subagent = delta.payload.subagent.unwrap_or_default();
                if kind == Some(self.rows[first].kind) && subagent == self.rows[first].subagent {
                    if delta.seq <= self.through {
                        return Ok(None);
                    }
                    self.through = delta.seq;
                    self.after_prompt = false;
                    self.reducer.agent_chunk(kind == Some(Kind::Thought), subagent.is_empty());
                    return Ok(Some(self.append(first, delta.payload.text)));
                }
            }
        }
        let event: Value = serde_json::from_slice(line).map_err(|_| ErrorKind::InvalidResponse)?;
        self.ingest_event(&event)
    }

    fn ingest_event(&mut self, event: &Value) -> Result<Option<RowsChanged>, ErrorKind> {
        let seq = event["seq"].as_u64().ok_or(ErrorKind::InvalidResponse)?;
        if seq <= self.through {
            return Ok(None);
        }
        self.through = seq;
        self.reducer.apply(event);
        let kind = field(event, "kind");
        let payload = &event["payload"];
        let move_code = if kind == "notice" && payload["_subagent"].is_null() {
            field(payload, "code")
        } else {
            ""
        };
        if move_code == "moving" {
            let title = payload["title"].as_str().unwrap_or("Moving");
            return Ok(Some(RowsChanged {
                first: self.rows.len(), count: 0,
                patch: Patch::MoveStarted(title.trim_end_matches('…').into()),
            }));
        }
        let first = self.start_key.as_deref() == Some(field(payload, "queueId"));
        let initial_prompt = first && seq == 1 && kind == "queued_prompt";
        if matches!(kind, "turn_end" | "agent_exit") && payload["_subagent"].is_null() {
            self.turn = seq;
        }
        if payload["_subagent"].is_null() && self.configuration.update(kind, payload) {
            return Ok(Some(RowsChanged {
                first: self.rows.len(), count: 0, patch: Patch::Configuration(self.configuration.options()),
            }));
        }
        if kind == "notice" && payload["code"] == "auth_required" && payload["_subagent"].is_null()
        {
            if let Some(request) = chat_controls::sign_in(payload) {
                return Ok(Some(RowsChanged {
                    first: self.rows.len(),
                    count: 0,
                    patch: Patch::SignIn(request),
                }));
            }
        }
        if kind == "available_commands_update" && payload["_subagent"].is_null() {
            if let Some(commands) = payload["availableCommands"].as_array() {
                let commands = commands.iter().filter_map(|command| {
                    let name = command["name"].as_str()?.trim_start_matches('/');
                    (!name.is_empty() && !name.chars().any(char::is_whitespace)).then(|| Command {
                        name: format!("/{name}").into(),
                        argument: command["input"]["hint"].as_str().unwrap_or_default().into(),
                        text: command["description"].as_str().unwrap_or_default().into(),
                    })
                }).collect::<Vec<_>>();
                return Ok(Some(RowsChanged { first: self.rows.len(), count: 0, patch: Patch::Commands(commands) }));
            }
        }
        if kind == "usage_update" && payload["_subagent"].is_null() {
            if let Some((fraction, used, limit)) = crate::context::usage(payload) {
                let percent = (fraction * 100.0).round() as u8;
                if self.context_percent.replace(percent) != Some(percent) {
                    return Ok(Some(RowsChanged {
                        first: self.rows.len(),
                        count: 0,
                        patch: Patch::Context(ContextUse { percent, label: format!("{percent}% context").into(), used, limit }),
                    }));
                }
            }
        }
        let controls = match kind {
            "queued_prompt" if !initial_prompt => {
                let id = field(payload, "queueId");
                if !valid_id(id) {
                    return Ok(None);
                }
                let file = |value: &Value| {
                    value["name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .map(Box::from)
                };
                let mut files: Vec<Box<str>> = payload["images"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(file)
                    .collect();
                if files.is_empty() {
                    files.extend(
                        file(&payload["resource_link"]).or_else(|| file(&payload["image"])),
                    );
                }
                let item = QueuedPrompt {
                    id: id.into(),
                    text: text_of(payload).into(),
                    files,
                    steering: payload["steer"] == true || payload["delivered"] == true,
                };
                if let Some(old) = self.queue.iter_mut().find(|old| &*old.id == id) {
                    *old = item;
                } else {
                    self.queue.push(item);
                }
                true
            }
            "dequeued_prompt" => {
                self.queue
                    .retain(|entry| &*entry.id != field(payload, "queueId"));
                true
            }
            "permission_request" | "permission_result" | "elicitation" | "elicitation_result" => {
                true
            }
            "plan" | "plan_update" | "plan_removed" if payload["_subagent"].is_null() => {
                self.plan = payload["entries"].as_array().into_iter().flatten().filter_map(|entry| Some(PlanStep {
                    text: entry["content"].as_str()?.into(),
                    state: match field(entry, "status") {
                        "completed" => StepState::Completed,
                        "in_progress" => StepState::Active,
                        _ => StepState::Pending,
                    },
                })).collect();
                true
            }
            "turn_end" | "agent_exit"
                if self.requests_open && self.reducer.state.items.is_empty() =>
            {
                true
            }
            _ => false,
        };
        if controls {
            self.requests_open = !self.reducer.state.items.is_empty();
            let finalized = if matches!(kind, "turn_end" | "agent_exit") {
                self.finalized_row()
            } else {
                None
            };
            let (first, row) =
                finalized.map_or((self.rows.len(), None), |(first, row)| (first, Some(row)));
            return Ok(Some(RowsChanged {
                first,
                count: usize::from(row.is_some()),
                patch: Patch::Controls(
                    Controls {
                        requests: self
                            .reducer
                            .state
                            .items
                            .iter()
                            .filter_map(chat_controls::request)
                            .collect(),
                        queue: self.queue.clone(),
                        plan: self.plan.clone(),
                    },
                    row,
                ),
            }));
        }
        let echo = self.after_prompt && kind == "user_message_chunk";
        self.after_prompt = kind == "prompt" || echo;
        if echo {
            return Ok(None);
        }
        if kind == "prompt" {
            self.queue
                .retain(|entry| &*entry.id != field(payload, "queueId"));
            if first {
                if let Some(row) = self.rows.first_mut().filter(|row| row.initial_prompt) {
                    update_row(row, payload, text_of(payload));
                    return Ok(Some(RowsChanged {
                        first: 0,
                        count: 1,
                        patch: Patch::Update(row.clone()),
                    }));
                }
            }
        }
        let text = text_of(payload);
        let subagent = field(payload, "_subagent");
        let kind = match kind {
            "prompt" | "user_message_chunk" => Kind::User,
            "queued_prompt" if initial_prompt => Kind::User,
            "agent_message_chunk" => Kind::Agent,
            "agent_thought_chunk" => Kind::Thought,
            "tool_call" | "tool_call_update" => Kind::Tool,
            "plan" | "plan_update" | "plan_removed" => Kind::Plan,
            "notice" | "compaction_update" | "compaction_summary_chunk" => Kind::Notice,
            "permission_request" => Kind::Permission,
            "elicitation" => Kind::Elicitation,
            "subagent_update" => Kind::Subagent,
            "rich_block" => Kind::Rich,
            "turn_end" | "agent_exit" => {
                return Ok(self.finalized_row().map(|(first, row)| RowsChanged {
                    first,
                    count: 1,
                    patch: Patch::Update(row),
                }));
            }
            _ => return Ok(None),
        };
        let chunk = matches!(
            field(event, "kind"),
            "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk"
        );
        if chunk {
            if let Some(first) = self.current.filter(|index| {
                let row = &self.rows[*index];
                row.kind == kind && row.subagent == subagent && payload["image"].is_null()
            }) {
                return Ok(Some(self.append(first, text)));
            }
        }
        self.current = None;

        let tool = field(payload, "toolCallId");
        if kind == Kind::Tool && !tool.is_empty() {
            if let Some(&first) = self.tools.get(tool) {
                if self.cells.ingest(first, seq, self.turn, payload, &self.rows[first], text) {
                    return Ok(self.project_cells(first));
                }
                let row = &mut self.rows[first];
                update_row(row, payload, text);
                return Ok(Some(RowsChanged {
                    first,
                    count: 1,
                    patch: Patch::Update(row.clone()),
                }));
            }
        }
        let first = self.rows.len();
        let mut row = Row {
            id: seq,
            ts: event["ts"].as_i64().unwrap_or_default(),
            kind,
            initial_prompt,
            subagent: subagent.into(),
            queue_key: (kind == Kind::User)
                .then(|| field(payload, "queueId"))
                .filter(|id| valid_id(id))
                .map(Box::from),
            queue_id: payload["queueId"]
                .as_str()
                .and_then(crate::intents::parse_id),
            ..Row::default()
        };
        if kind == Kind::Tool && !tool.is_empty() {
            self.tools.insert(tool.into(), first);
            if self.cells.ingest(first, seq, self.turn, payload, &row, text) {
                return Ok(self.project_cells(first));
            }
        }
        update_row(&mut row, payload, text);
        row.prepare_markdown(chunk);
        if chunk {
            self.current = Some(first);
            row.text.reserve(1024);
            self.current_capacity = row.text.capacity();
        }
        self.rows.push(row.clone());
        Ok(Some(RowsChanged {
            first,
            count: 1,
            patch: if matches!(move_code, "moved" | "move_failed") {
                Patch::MoveEnded(row)
            } else {
                Patch::Insert(row)
            },
        }))
    }

    fn append(&mut self, first: usize, text: &str) -> RowsChanged {
        let row = &mut self.rows[first];
        // Once markup appears, later text can complete or alter the existing Markdown.
        let markdown = row.markdown.is_some() || has_markdown(text);
        row.text.push_str(text);
        if markdown {
            row.prepare_markdown(true);
        }
        if row.text.len() > self.current_capacity {
            let text = std::mem::take(&mut row.text);
            let mut replacement = row.clone();
            row.text = text;
            replacement.text.reserve(row.text.len().saturating_mul(2));
            replacement.text.push_str(&row.text);
            self.current_capacity = replacement.text.capacity();
            return RowsChanged { first, count: 1, patch: Patch::Update(replacement) };
        }
        let mut delta = self.returned.as_ref().and_then(|pool| pool.try_recv().ok())
            .map_or_else(String::new, |row| row.text);
        delta.clear();
        delta.push_str(text);
        RowsChanged {
            first,
            count: 1,
            patch: Patch::Append { text: delta, markdown: row.markdown.clone() },
        }
    }

    fn project_cells(&mut self, first: usize) -> Option<RowsChanged> {
        let changes = self.cells.project(&self.rows);
        if changes.is_empty() { return None; }
        for (index, row) in &changes {
            if *index == self.rows.len() {
                self.rows.push(row.clone());
            } else {
                self.rows[*index] = row.clone();
            }
        }
        Some(RowsChanged { first, count: changes.len(), patch: Patch::Tools(changes) })
    }

    fn finalized_row(&mut self) -> Option<(usize, Row)> {
        let first = self.current.take()?;
        let row = &mut self.rows[first];
        row.markdown.as_ref()?;
        row.prepare_markdown(false);
        Some((first, row.clone()))
    }

    /// Run on the events worker. The caller cancels an active follow by shutting down its stream agent.
    pub fn follow(
        &mut self,
        client: &mut Client,
        node: &str,
        chat: &str,
        publish: &mut dyn FnMut(RowsChanged),
    ) -> Result<(), Error> {
        self.follow_with_checkpoint(
            client,
            node,
            chat,
            publish,
            &mut |_| {},
            &mut |_, _| {},
        )
        .map(|_| ())
    }

    fn follow_with_checkpoint(
        &mut self,
        client: &mut Client,
        node: &str,
        chat: &str,
        publish: &mut dyn FnMut(RowsChanged),
        checkpoint: &mut dyn FnMut(&Self),
        initial: &mut dyn FnMut(bool, Option<u64>),
    ) -> Result<bool, Error> {
        if !valid_id(chat) || (!node.is_empty() && !valid_id(node)) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        if self.through == 0 {
            self.start_key = chat.strip_prefix("session-")
                .filter(|key| crate::intents::parse_id(key).is_some())
                .map(Box::from);
        }
        let history = format!("/api/sessions/{chat}/conversation");
        if !self.history_loaded {
            let mut before = None;
            if self.through == 0 {
                let page = client.turn_page(&history, node, None)?;
                for event in page.events {
                    self.publish_event(&event, &page.trace, publish)?;
                }
                before = page.before;
            }
            initial(self.rows.is_empty(), before);
            checkpoint(self);
            self.history_loaded = true;
        }
        let mut saved = self.through;
        let mut next = Instant::now() + Duration::from_secs(5);
        let path = format!(
            "/api/events?session={chat}&owner={node}&since={}",
            self.through
        );
        let mut stream = Sse::open(client, &path, None)?;
        let mut legacy = false;
        while let Some((kind, data)) = stream.next().map_err(|_| ErrorKind::Unreachable)? {
            match kind {
                "conversation_fallback" if !legacy => {
                    drop(stream);
                    let path = format!("{history}?stream=1&since={}", self.through);
                    stream = Sse::open(client, &path, Some(node))?;
                    legacy = true;
                }
                "conversation_gap" | "gap" => {
                    let path = format!("{history}?since={}", self.through);
                    self.fetch(client, &path, node, publish)?;
                }
                kind if kind == "conversation" || (legacy && kind.is_empty()) => {
                    if let Some(change) = self.ingest(data.as_bytes())? {
                        publish(change);
                    }
                }
                _ => {}
            }
            let now = Instant::now();
            if self.through != saved && now >= next {
                checkpoint(self);
                saved = self.through;
                next = now + Duration::from_secs(5);
            }
        }
        // The fallback endpoint sends a finite SSE page for ended or archived chats.
        Ok(legacy && stream.finite)
    }

    fn fetch(
        &mut self,
        client: &mut Client,
        path: &str,
        node: &str,
        publish: &mut dyn FnMut(RowsChanged),
    ) -> Result<(), Error> {
        let body = client.read(path, Some(node), Timeout::Long)?;
        for line in body.bytes.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
            let event: Value = serde_json::from_slice(line).map_err(|_| Error {
                kind: ErrorKind::InvalidResponse,
                trace: body.trace.clone(),
            })?;
            self.publish_event(&event, &body.trace, publish)?;
        }
        Ok(())
    }

    fn publish_event(
        &mut self,
        event: &Value,
        trace: &Option<Box<str>>,
        publish: &mut dyn FnMut(RowsChanged),
    ) -> Result<(), Error> {
        if let Some(change) = self.ingest_event(event).map_err(|kind| Error { kind, trace: trace.clone() })? {
            publish(change);
        }
        Ok(())
    }
}

#[test]
fn claimed_first_prompt_keeps_its_row_when_the_worker_takes_it() {
    let key = "0123456789abcdef0123456789abcdef";
    let mut chat = Conversation { start_key: Some(key.into()), ..Default::default() };
    let payload = serde_json::json!({"queueId": key, "text": "First prompt", "images": [
        {"blob": format!("sha256:{}", "a".repeat(64)), "name": "screen.png"}
    ]});
    let queued = chat.ingest_event(&serde_json::json!({"seq":1,"kind":"queued_prompt","payload":payload})).unwrap().unwrap();
    assert!(matches!(queued.patch, Patch::Insert(ref row) if row.initial_prompt && row.attachments[0].name.as_ref() == "screen.png"));
    assert!(chat.queue.is_empty());
    let sent = chat.ingest_event(&serde_json::json!({"seq":2,"kind":"prompt","payload":payload})).unwrap().unwrap();
    assert!(matches!(sent.patch, Patch::Update(ref row) if row.id == 1 && row.text == "First prompt"));
    assert_eq!(chat.rows().len(), 1);
}

pub struct ConversationWorker<T> {
    empty_history: Arc<std::sync::atomic::AtomicBool>,
    earlier_before: Arc<std::sync::atomic::AtomicU64>,
    pub chat: Box<str>,
    agent: ureq::Agent,
    stop: mpsc::SyncSender<()>,
    pub rows: RowReceiver<T>,
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

// A slow frame can leave more than one 60 Hz window queued. Catch up in one layout
// while the usual time limit still flushes a lone or steadily arriving delta.
const STREAM_BATCH: usize = 8;
const STREAM_WAIT: Duration = Duration::from_nanos(1_000_000_000 / 60);

pub struct RowDelivery<T> {
    pub changes: [Option<RowsChanged>; STREAM_BATCH],
    pub prepared: T,
}

// The same layout worker handles stream changes and bounded requests from the viewport.
pub const PREWARM_ROWS_PER_EDGE: usize = 64;
pub type MarkdownBand = [Option<Arc<crate::markdown::Markdown>>; 2 * PREWARM_ROWS_PER_EDGE];

pub enum RowPreparation<'a> {
    Changed(Option<&'a Row>),
    Prewarm { width: f32, markdown: &'a MarkdownBand },
}

enum Pending {
    Change(Result<RowsChanged, Error>),
    Prewarm { width: f32, markdown: MarkdownBand },
}

pub struct RowReceiver<T> {
    receive: mpsc::Receiver<Result<RowDelivery<T>, Error>>,
    request: mpsc::SyncSender<Pending>,
    prewarming: Cell<bool>,
    recycle: mpsc::SyncSender<Row>,
}

pub struct RowSender {
    send: mpsc::SyncSender<Pending>,
}

pub const ROW_BATCH: usize = 16;

pub fn row_channel<T: Send + 'static>(
    wake: Wake,
    mut prepare: impl FnMut(RowPreparation<'_>) -> T + Send + 'static,
) -> io::Result<(Conversation, RowSender, RowReceiver<T>)> {
    let (send, incoming) = mpsc::sync_channel::<Pending>(ROW_BATCH);
    let (ready, receive) = mpsc::sync_channel(ROW_BATCH);
    // Buffer each delta that can be pending across ingest, layout and presentation.
    let buffers = ROW_BATCH * (STREAM_BATCH + 1) + STREAM_BATCH + 2;
    let (recycle, returned) = mpsc::sync_channel(buffers);
    for _ in 0..buffers {
        let _ = recycle.try_send(Row { text: String::with_capacity(64), ..Row::default() });
    }
    std::thread::Builder::new()
        .name("chat-layout".into())
        .spawn(move || {
            let mut next = None;
            let mut prewarm = None;
            let mut current = Row::default();
            while let Some(message) = prewarm.take().or_else(|| next.take()).or_else(|| incoming.recv().ok()) {
                let message = match message {
                    Pending::Change(message) => message,
                    Pending::Prewarm { width, markdown } => {
                        let delivery = RowDelivery {
                            changes: std::array::from_fn(|_| None),
                            prepared: prepare(RowPreparation::Prewarm { width, markdown: &markdown }),
                        };
                        if ready.send(Ok(delivery)).is_err() { break; }
                        wake();
                        continue;
                    }
                };
                let delivery = message.map(|change| {
                    let first = change.first;
                    let streaming = match &change.patch {
                        Patch::Insert(row) | Patch::Update(row) => {
                            matches!(row.kind, Kind::Agent | Kind::Thought | Kind::User)
                        }
                        Patch::Append { .. } => true,
                        _ => false,
                    };
                    let mut changes = std::array::from_fn(|_| None);
                    changes[0] = Some(change);
                    if streaming {
                        // Keep the stream cadence even when a viewport request arrives mid-batch.
                        let deadline = Instant::now() + STREAM_WAIT;
                        for slot in &mut changes[1..] {
                            let message = loop {
                                match incoming.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                                    Ok(request @ Pending::Prewarm { .. }) => prewarm = Some(request),
                                    change => break change,
                                }
                            };
                            match message {
                                Ok(Pending::Change(Ok(change))) if change.first == first && change.count == 1 => {
                                    *slot = Some(change);
                                }
                                Ok(other) => {
                                    next = Some(other);
                                    break;
                                }
                                Err(_) => break,
                            }
                        }
                    }
                    let latest = if streaming {
                        // Replay only the current row on the layout worker. The producer sends
                        // the same owned patches that will be applied to the visible transcript.
                        let mut markdown = None;
                        for change in changes.iter().flatten() {
                            match &change.patch {
                                Patch::Insert(row) | Patch::Update(row) | Patch::Controls(_, Some(row)) => {
                                    current.id = row.id;
                                    current.kind = row.kind;
                                    current.text.clone_from(&row.text);
                                    markdown = row.markdown.as_ref();
                                }
                                Patch::Append { text, markdown: value } => {
                                    current.text.push_str(text);
                                    markdown = value.as_ref();
                                }
                                _ => {}
                            }
                        }
                        current.markdown = markdown.cloned();
                        Some(&current)
                    } else {
                        match changes[0].as_ref().map(|change| &change.patch) {
                            Some(Patch::Insert(row) | Patch::Update(row) | Patch::Controls(_, Some(row))) => Some(row),
                            _ => None,
                        }
                    };
                    RowDelivery {
                        prepared: prepare(RowPreparation::Changed(latest)),
                        changes,
                    }
                });
                if ready.send(delivery).is_err() {
                    break;
                }
                wake();
            }
        })?;
    Ok((
        Conversation {
            returned: Some(returned),
            ..Conversation::default()
        },
        RowSender { send: send.clone() },
        RowReceiver { receive, recycle, request: send, prewarming: Cell::new(false) },
    ))
}

impl RowSender {
    pub fn publish(&self, change: RowsChanged) -> bool {
        self.send.send(Pending::Change(Ok(change))).is_ok()
    }
}

impl<T> RowReceiver<T> {
    pub fn try_recv(&self) -> Result<Result<RowDelivery<T>, Error>, mpsc::TryRecvError> {
        let delivery = self.receive.try_recv()?;
        if delivery.as_ref().is_ok_and(|delivery| delivery.changes[0].is_none()) {
            self.prewarming.set(false);
        }
        Ok(delivery)
    }

    pub fn prewarm(&self, width: f32, markdown: MarkdownBand) -> bool {
        if self.prewarming.get() || self.request.try_send(Pending::Prewarm { width, markdown }).is_err() {
            return false;
        }
        self.prewarming.set(true);
        true
    }

    pub fn recycle(&self, row: Row) {
        let _ = self.recycle.try_send(row);
    }
}

impl<T: Send + 'static> ConversationWorker<T> {
    pub fn empty_history_loaded(&self) -> bool {
        self.empty_history
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn earlier_before(&self) -> Option<u64> {
        let before = self
            .earlier_before
            .load(std::sync::atomic::Ordering::Acquire);
        (before > 1).then_some(before)
    }

    pub fn start(
        client: &Client,
        node: &str,
        chat: &str,
        wake: Wake,
        checkpoint: impl FnMut(&Conversation) + Send + 'static,
        prepare: impl FnMut(RowPreparation<'_>) -> T + Send + 'static,
    ) -> io::Result<Self> {
        let mut client = client.for_worker();
        let agent = client.agent.clone();
        let (mut conversation, send, rows) = row_channel(wake.clone(), prepare)?;
        let empty_history = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let loaded_empty = empty_history.clone();
        let earlier_before = Arc::new(std::sync::atomic::AtomicU64::default());
        let cursor = earlier_before.clone();
        let owner = node.to_owned();
        let session = chat.to_owned();
        let (stop, stopped) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("chat-events".into())
            .spawn(move || {
                let mut checkpoint = checkpoint;
                let mut backoff = Backoff::default();
                loop {
                    let through = conversation.through;
                    let result = conversation.follow_with_checkpoint(
                        &mut client,
                        &owner,
                        &session,
                        &mut |change| { send.publish(change); },
                        &mut checkpoint,
                        &mut |empty, before| {
                            if empty {
                                loaded_empty.store(true, std::sync::atomic::Ordering::Release);
                            }
                            if let Some(before) = before {
                                cursor.store(before, std::sync::atomic::Ordering::Release);
                            }
                            if empty || before.is_some() {
                                wake();
                            }
                        },
                    );
                    if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) { break; }
                    if conversation.through != through {
                        checkpoint(&conversation);
                        backoff = Backoff::default();
                    }
                    match result {
                        Ok(true) => break,
                        Err(error) if !matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(502..=504)) => {
                            let _ = send.send.send(Pending::Change(Err(error)));
                            break;
                        }
                        _ => {}
                    }
                    let until = backoff.retry_at(Instant::now());
                    if !matches!(stopped.recv_timeout(until.saturating_duration_since(Instant::now())),
                        Err(mpsc::RecvTimeoutError::Timeout)) { break; }
                }
            })?;
        Ok(Self {
            empty_history,
            earlier_before,
            chat: chat.into(),
            agent,
            stop,
            rows,
        })
    }
}

impl<T> Drop for ConversationWorker<T> {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        self.agent.clone().shutdown();
    }
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
        && !matches!(id, "." | "..")
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn text_of(payload: &Value) -> &str {
    let body = payload["text"]
        .as_str()
        .or_else(|| payload["text"]["text"].as_str());
    if let Some(body) = body {
        if !payload["from"].is_null() && payload["from"]["kind"] != "start" {
            return body
                .split_once("\n---\n")
                .map_or(body, |(_, message)| message);
        }
        return body;
    }
    [
        "markdown",
        "description",
        "output",
        "summary",
        "prompt",
        "content",
    ]
    .into_iter()
    .find_map(|key| payload[key].as_str())
    .unwrap_or_default()
}

fn attachment(value: &Value) -> Option<Attachment> {
    let sha = field(value, "blob").strip_prefix("sha256:")?;
    if sha.len() != 64 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let name = field(value, "name");
    Some(Attachment {
        sha: sha.into(),
        name: if name.is_empty() { "Attachment" } else { name }.into(),
        size: value["size"].as_u64(),
    })
}

fn update_row(row: &mut Row, payload: &Value, text: &str) {
    if row.kind == Kind::User {
        row.recorded_files = crate::prompt::RecordedFiles::from_prompt(payload).map(Box::new);
    }
    if let Some(images) = payload["images"]
        .as_array()
        .filter(|images| !images.is_empty())
    {
        row.image = None;
        row.attachments = images.iter().filter_map(attachment).collect();
    } else if let Some(file) =
        attachment(&payload["resource_link"]).or_else(|| attachment(&payload["image"]))
    {
        row.image = Some(file);
    }
    if row.kind == Kind::Subagent {
        row.target = field(payload, "sessionId").into();
    }
    for (field_name, target) in [("title", &mut row.title), ("status", &mut row.status)] {
        if let Some(text) = payload[field_name].as_str() {
            target.clear();
            target.push_str(text);
        }
    }
    let output = payload["rawOutput"].as_str().filter(|_| row.kind == Kind::Tool);
    let text = if text.is_empty() { output.unwrap_or_default() } else { text };
    if !text.is_empty() {
        row.text.clear();
        row.text.push_str(text);
    }
    if let Some(content) = payload["content"].as_array() {
        for item in content.iter().filter(|item| item["type"] == "diff") {
            if let Some(path) = item["path"].as_str() {
                if !row.diffs.iter().any(|other| other.as_ref() == path) {
                    row.diffs.push(path.into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_configuration_patches_carry_the_current_values_and_block_unavailable_choices() {
        use crate::chat_config::Selection;
        let mut conversation = Conversation::default();
        let payload = br#"{"seq":1,"kind":"agent_configuration","payload":{"configOptions":[{"id":"model","name":"Model","type":"select","category":"model","currentValue":"small","options":[{"value":"small","name":"Small"},{"value":"large","name":"Large"},{"value":"missing","name":"Needs sign-in","disabledReason":"No sign-in"}]}]}}"#;
        let patch = conversation.ingest(payload).unwrap().unwrap().patch;
        let Patch::Configuration(mut options) = patch else { panic!("expected chat configuration"); };
        let [model] = options.as_mut_slice() else { panic!("expected one model setting"); };
        assert!(Selection::from_option(model, 0).is_none());
        assert!(Selection::from_option(model, 2).is_none());
        let selected = Selection::from_option(model, 1).unwrap();
        assert_eq!(serde_json::to_value(&selected).unwrap(), "large");
        selected.apply(model);
        assert!(Selection::from_option(model, 1).is_none());
        assert!(conversation.ingest(br#"{"seq":2,"kind":"config_option_update","payload":{"_subagent":"helper","configOptions":[]}}"#).unwrap().is_none());
        let patch = conversation.ingest(br#"{"seq":3,"kind":"config_option_update","payload":{"configOptions":[{"type":"boolean","id":"verbose","currentValue":false}]}}"#).unwrap().unwrap().patch;
        let Patch::Configuration(options) = patch else { panic!("expected replacement options"); };
        let [toggle] = options.as_slice() else { panic!("expected one toggle"); };
        assert_eq!(serde_json::to_value(Selection::from_option(toggle, 1).unwrap()).unwrap(), true);
    }

    #[test]
    fn command_patches_carry_the_latest_parent_list_and_accept_an_empty_replacement() {
        let mut conversation = Conversation::default();
        let old = conversation.ingest(br#"{"seq":1,"kind":"available_commands_update","payload":{"availableCommands":[{"name":"old"}]}}"#).unwrap().unwrap();
        assert!(matches!(old.patch, Patch::Commands(commands) if &*commands[0].name == "/old"));
        assert!(conversation.ingest(br#"{"seq":2,"kind":"available_commands_update","payload":{"_subagent":"helper","availableCommands":[{"name":"helper-only"}]}}"#).unwrap().is_none());
        let latest = conversation.ingest(br#"{"seq":3,"kind":"available_commands_update","payload":{"availableCommands":[{"name":"compact"},{"name":"/bundle:guide"},{"name":"not a command"}]}}"#).unwrap().unwrap();
        assert!(matches!(latest.patch, Patch::Commands(commands) if commands == ["/compact".into(), "/bundle:guide".into()]));
        let empty = conversation.ingest(br#"{"seq":4,"kind":"available_commands_update","payload":{"availableCommands":[]}}"#).unwrap().unwrap();
        assert!(matches!(empty.patch, Patch::Commands(commands) if commands.is_empty()));
    }

    #[test]
    fn context_patch_tracks_parent_usage_without_building_transcript_rows() {
        let mut conversation = Conversation::default();
        let mut feed = |line: &[u8]| conversation.ingest(line).unwrap();
        let patch = feed(br#"{"seq":1,"kind":"usage_update","payload":{"used":251,"size":1000}}"#).unwrap();
        assert_eq!(patch.count, 0);
        assert!(matches!(patch.patch, Patch::Context(context) if context.percent == 25 && &*context.label == "25% context"));
        assert!(feed(br#"{"seq":2,"kind":"usage_update","payload":{"used":252,"size":1000}}"#).is_none());
        assert!(feed(br#"{"seq":3,"kind":"usage_update","payload":{"used":800,"size":1000,"_subagent":"helper"}}"#).is_none());
        let patch = feed(br#"{"seq":4,"kind":"usage_update","payload":{"contextTokens":1002,"contextLimit":1000}}"#).unwrap();
        assert!(matches!(patch.patch, Patch::Context(ContextUse { percent: 100, .. })));
        assert!(feed(br#"{"seq":5,"kind":"usage_update","payload":{"used":22,"size":0}}"#).is_none());
        assert!(conversation.rows().is_empty());
    }

    #[test]
    fn auth_notice_carries_the_gateway_harness_and_offered_methods() {
        let mut conversation = Conversation::default();
        let patch = conversation.ingest(br#"{"seq":1,"kind":"notice","payload":{"code":"auth_required","harness":"claude","methods":[{"id":"console","label":"Claude Console"}]}}"#).unwrap().unwrap().patch;
        let Patch::SignIn(request) = patch else {
            panic!("expected sign-in card")
        };
        assert_eq!(request.id.as_ref(), "claude");
        assert_eq!(request.options[0].id.as_ref(), "console");
        assert_eq!(request.options[0].label.as_ref(), "Claude Console");
        assert!(conversation.rows().is_empty());
    }

    #[test]
    fn borrowed_deltas_match_the_canonical_event_reducer() {
        let mut wire = Conversation::default();
        let mut replay = Conversation::default();
        let events: &[&[u8]] = &[
            br#"{"seq":1,"kind":"prompt","payload":{"text":"Explain"}}"#,
            br#"{"seq":2,"kind":"agent_message_chunk","payload":{"text":"First"}}"#,
            br#"{"seq":3,"kind":"agent_message_chunk","payload":{"text":{"text":" sentence"}}}"#,
            br#"{"seq":3,"kind":"agent_message_chunk","payload":{"text":" duplicate"}}"#,
            br#"{"seq":4,"kind":"agent_message_chunk","payload":{"text":"\n\n**Bold**"}}"#,
            br#"{"seq":5,"kind":"agent_message_chunk","payload":{"text":" text","_subagent":null}}"#,
            br#"{"seq":6,"kind":"agent_thought_chunk","payload":{"text":"Thought","_subagent":"helper"}}"#,
            br#"{"seq":7,"kind":"agent_thought_chunk","payload":{"text":" continues","_subagent":"helper"}}"#,
            br#"{"seq":8,"kind":"turn_end","payload":{}}"#,
        ];
        for &event in events {
            let live = wire.ingest(event).unwrap();
            let historical = replay.ingest_event(&serde_json::from_slice(event).unwrap()).unwrap();
            assert_eq!(live.map(|change| (change.first, change.count)), historical.map(|change| (change.first, change.count)));
            assert_eq!(wire.rows(), replay.rows());
            assert_eq!(wire.state().status(), replay.state().status());
        }
    }

    #[test]
    fn delayed_presentation_keeps_delta_buffers_available() {
        let (mut decoder, _sender, _rows) = row_channel(Arc::new(|| {}), |_| ()).unwrap();
        let first = br#"{"seq":1,"kind":"agent_message_chunk","payload":{"text":"start"}}"#;
        decoder.ingest(first).unwrap();
        // Begin a turn before any payload buffers have returned from the UI.
        for seq in 2..=(ROW_BATCH * (STREAM_BATCH + 1)) {
            let event = format!(r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"text":" a"}}}}"#);
            let Patch::Append { text, .. } = decoder.ingest(event.as_bytes()).unwrap().unwrap().patch else {
                panic!("expected a text delta");
            };
            assert_eq!(text, " a");
            assert!(text.capacity() >= 64, "the delta should use an existing buffer");
        }
    }

    #[test]
    fn conversation_delivery_prepares_the_rows_it_publishes_and_flushes_a_lone_delta() {
        let (woke, wake) = mpsc::channel();
        let (mut decoder, send, rows) = row_channel(
            Arc::new(move || {
                let _ = woke.send(());
            }),
            |preparation| match preparation {
                RowPreparation::Changed(row) => row.map(|row| row.text.clone()),
                RowPreparation::Prewarm { .. } => None,
            },
        )
        .unwrap();
        let mut visible = Vec::new();
        let controls = decoder.ingest(br#"{"seq":1,"kind":"queued_prompt","payload":{"queueId":"queue-1","text":"fixture"}}"#).unwrap().unwrap();
        assert!(send.publish(controls));
        wake.recv_timeout(Duration::from_secs(1)).unwrap();
        let delivery = rows.try_recv().unwrap().unwrap();
        assert!(delivery.prepared.is_none());
        assert!(matches!(
            &delivery.changes[0],
            Some(RowsChanged {
                patch: Patch::Controls(_, None),
                ..
            })
        ));
        for (i, text) in ["one", " two", " three"].into_iter().enumerate() {
            let event = serde_json::json!({"seq": i + 2, "kind": "agent_message_chunk", "payload": {"text": text}});
            let change = decoder
                .ingest(event.to_string().as_bytes())
                .unwrap()
                .unwrap();
            assert!(send.publish(change));
            wake.recv_timeout(Duration::from_secs(1)).unwrap();
            let delivery = rows.try_recv().unwrap().unwrap();
            for change in delivery.changes.into_iter().flatten() {
                if let Some(recycled) = change.apply(&mut visible) {
                    rows.recycle(recycled);
                }
            }
            assert_eq!(delivery.prepared.as_deref(), Some(visible[0].text.as_str()));
        }
        assert_eq!(visible[0].text, "one two three");
    }

    #[test]
    fn conversation_controls_fold_queue_and_resolve_permission() {
        let mut conversation = Conversation::default();
        let mut controls = |event: &[u8]| {
            let change = conversation.ingest(event).unwrap().unwrap();
            assert_eq!(change.count, 0);
            let Patch::Controls(controls, _) = change.patch else {
                panic!("expected a controls patch")
            };
            controls
        };
        let queued = controls(br#"{"seq":1,"kind":"queued_prompt","payload":{"queueId":"queue-1","text":{"text":"Review"},"images":[{"name":"report.pdf"}]}}"#);
        assert_eq!(
            (&*queued.queue[0].id, queued.queue[0].files[0].as_ref()),
            ("queue-1", "report.pdf")
        );
        let permission = controls(br#"{"seq":2,"kind":"permission_request","payload":{"requestId":"req","tool":"Read","options":[{"id":"allow","label":"Allow"}]}}"#);
        assert_eq!(
            (
                &*permission.requests[0].id,
                &*permission.requests[0].options[0].id
            ),
            ("req", "allow")
        );
        let removed =
            controls(br#"{"seq":3,"kind":"dequeued_prompt","payload":{"queueId":"queue-1"}}"#);
        assert!(removed.queue.is_empty());
        assert_eq!(removed.requests.len(), 1);
        let resolved = controls(br#"{"seq":4,"kind":"permission_result","payload":{"requestId":"req","optionId":"allow"}}"#);
        assert!(resolved.requests.is_empty());
    }

    #[test]
    fn conversation_keeps_all_named_blobs_from_a_prompt() {
        let mut conversation = Conversation::default();
        let sha = "a".repeat(64);
        let event = serde_json::json!({"seq":1, "kind":"prompt", "payload": {"images": [
            {"blob": format!("sha256:{sha}"), "name":"screen.png"},
            {"blob": format!("sha256:{sha}"), "name":"report.pdf", "size":12},
            {"blob": "sha256:invalid", "name":"invalid.pdf"},
        ]}});
        let mut rows = Vec::new();
        conversation
            .ingest(event.to_string().as_bytes())
            .unwrap()
            .unwrap()
            .apply(&mut rows);
        assert_eq!(
            rows[0]
                .attachments
                .iter()
                .map(|file| file.name.as_ref())
                .collect::<Vec<_>>(),
            ["screen.png", "report.pdf"]
        );
        assert_eq!(rows[0].attachments[1].size, Some(12));
    }

    #[test]
    fn conversation_falls_back_to_peer_stream_and_catches_up_a_gap() {
        use crate::{auth::TokenStorage, gateway::Gateway};
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(
            &format!("http://{}", server.local_addr().unwrap()),
            "",
            "test",
        )
        .unwrap();
        let server = std::thread::spawn(move || {
            let event = |seq, text| {
                format!(
                    "{{\"seq\":{seq},\"kind\":\"agent_message_chunk\",\"payload\":{{\"text\":{{\"text\":\"{text}\"}}}}}}\n"
                )
            };
            let initial = event(1, "one");
            let catch_up = event(2, " two");
            let delta = format!(
                "data: {}\n\nevent: gap\ndata: {{}}\n\n",
                event(3, " three").trim()
            );
            let legacy = format!("event: gap\ndata: {{}}\n\n{delta}");
            for (path, body) in [
                (
                    "/api/sessions/chat/conversation?node=peer",
                    initial.as_str(),
                ),
                (
                    "/api/events?session=chat&owner=peer&since=1",
                    "event: conversation_fallback\ndata: {}\n\n",
                ),
                (
                    "/api/sessions/chat/conversation?stream=1&since=1&node=peer",
                    legacy.as_str(),
                ),
                (
                    "/api/sessions/chat/conversation?since=1&node=peer",
                    catch_up.as_str(),
                ),
                ("/api/sessions/chat/conversation?since=3&node=peer", ""),
            ] {
                let (mut wire, _) = server.accept().unwrap();
                wire.set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&mut wire);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                write!(
                    wire,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let mut client = Client::new(
            gateway,
            TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            },
        )
        .unwrap();
        let mut rows = Vec::new();
        Conversation::default()
            .follow(&mut client, "peer", "chat", &mut |change| {
                change.apply(&mut rows);
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "one two three");
        server.join().unwrap();
    }

    #[test]
    fn move_progress_does_not_leave_a_transcript_row() {
        for (code, title) in [("moved", "Moved to desk"), ("move_failed", "Couldn't move to desk")] {
            let mut conversation = Conversation::default();
            let moving = serde_json::json!({"seq":1,"kind":"notice","payload":{"code":"moving","title":"Moving to desk…"}});
            let settled = serde_json::json!({"seq":2,"kind":"notice","payload":{"code":code,"title":title}});
            let mut transcript = Vec::new();
            let progress = conversation.ingest_event(&moving).unwrap().unwrap();
            assert!(matches!(&progress.patch, Patch::MoveStarted(label) if label.as_ref() == "Moving to desk"));
            progress.apply(&mut transcript);
            assert!(transcript.is_empty());
            let result = conversation.ingest_event(&settled).unwrap().unwrap();
            assert!(matches!(&result.patch, Patch::MoveEnded(_)));
            result.apply(&mut transcript);
            assert_eq!(transcript.len(), 1);
            assert_eq!(transcript[0].title, title);
            assert_eq!(transcript, conversation.rows());
        }
    }

    #[test]
    fn conversation_goldens_cover_all_thirteen_reducer_fixtures() {
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/acp"));
        let mut pairs = 0;
        for file in std::fs::read_dir(root).unwrap() {
            let path = file.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            pairs += 1;
            let lines = std::fs::read_to_string(&path).unwrap();
            let expected: Vec<Value> = serde_json::from_slice(
                &std::fs::read(path.with_extension("reduced.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(lines.lines().count(), expected.len());
            let mut conversation = Conversation::default();
            let mut rows = Vec::new();
            for (event, expected) in lines.lines().zip(expected) {
                if let Some(change) = conversation.ingest(event.as_bytes()).unwrap() {
                    change.apply(&mut rows);
                }
                let state = conversation.state();
                assert_eq!(
                    conversation.through,
                    expected["seq"].as_u64().unwrap(),
                    "{}",
                    path.display()
                );
                assert_eq!(
                    state.working,
                    expected["working"].as_bool().unwrap(),
                    "{}",
                    path.display()
                );
                assert_eq!(
                    state.needs_you,
                    expected["needs_you"].as_bool().unwrap(),
                    "{}",
                    path.display()
                );
            }
            // These fixtures record reducer state. Row projection is checked against its worker arena.
            assert_eq!(&rows, conversation.rows(), "{}", path.display());
            assert!(!rows.is_empty(), "{}", path.display());
        }
        assert_eq!(pairs, 13);
    }

    #[test]
    fn conversation_changes_only_the_active_row_for_deltas_and_ignores_replay() {
        let mut conversation = Conversation::default();
        let a = br#"{"seq":1,"kind":"agent_message_chunk","payload":{"text":{"text":"hello"}}}"#;
        let b = br#"{"seq":2,"kind":"agent_message_chunk","payload":{"text":{"text":" world"}}}"#;
        assert!(matches!(
            conversation.ingest(a).unwrap().unwrap().patch,
            Patch::Insert(_)
        ));
        let change = conversation.ingest(b).unwrap().unwrap();
        assert_eq!((change.first, change.count), (0, 1));
        assert!(matches!(change.patch, Patch::Append { .. }));
        assert!(conversation.ingest(a).unwrap().is_none());
        assert_eq!(conversation.rows()[0].text, "hello world");
        assert_eq!(conversation.rows()[0].id, 1);
    }

    #[test]
    fn conversation_grows_streaming_text_before_sending_the_patch() {
        let mut conversation = Conversation::default();
        let first = br#"{"seq":1,"kind":"agent_message_chunk","payload":{"text":"hi"}}"#;
        let mut rows = Vec::new();
        conversation
            .ingest(first)
            .unwrap()
            .unwrap()
            .apply(&mut rows);
        let chunk = "x".repeat(4096);
        let event =
            serde_json::json!({"seq":2,"kind":"agent_message_chunk","payload":{"text":chunk}});
        let patch = conversation
            .ingest(event.to_string().as_bytes())
            .unwrap()
            .unwrap();
        assert!(matches!(patch.patch, Patch::Update(_)));
        patch.apply(&mut rows);
        let capacity = rows[0].text.capacity();
        let tail = br#"{"seq":3,"kind":"agent_message_chunk","payload":{"text":" world"}}"#;
        conversation.ingest(tail).unwrap().unwrap().apply(&mut rows);
        assert_eq!(rows[0].text.capacity(), capacity);
        assert_eq!(&rows, conversation.rows());
    }
}
