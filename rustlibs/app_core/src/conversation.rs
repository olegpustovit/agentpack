mod panels;
pub use panels::{Details, Earlier, Goal, GoalLimits};

use crate::chat_controls::{self, Controls, QueuedPrompt};
use crate::client::{Client, Error, ErrorKind, Timeout};
use crate::events::Sse;
use ap_thread::Thread;
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
    pub markdown: Option<crate::markdown::Markdown>,
    #[serde(default)]
    pub queue_id: Option<crate::intents::Id>,
    #[serde(default)]
    pub queue_key: Option<Box<str>>,
    #[serde(default)]
    pub image: Option<Attachment>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<Box<ScriptCell>>,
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

impl Row {
    pub fn prepare_markdown(&mut self, streaming: bool) {
        if matches!(self.kind, Kind::Agent | Kind::Rich)
            && self
                .text
                .contains(['*', '_', '~', '#', '[', '>', '|', '<', char::from(96)])
        {
            self.markdown = Some(crate::markdown::Markdown::parse(
                &self.text, streaming, true,
            ));
        }
    }
}

pub enum Patch {
    Insert(Row),
    Append {
        text: String,
        markdown: Option<crate::markdown::Markdown>,
    },
    Update(Row),
    Controls(Controls, Option<Row>),
    SignIn(crate::store::Request),
    Context(u8, Box<str>),
    Commands(Vec<Box<str>>),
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
            Patch::Insert(row) => {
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
            Patch::SignIn(_) | Patch::Context(..) | Patch::Commands(_) | Patch::Configuration(_) => None,
            Patch::Controls(_, row) => row.map(|row| std::mem::replace(&mut rows[self.first], row)),
            Patch::Update(row) => Some(std::mem::replace(&mut rows[self.first], row)),
        }
    }
}

#[derive(Default)]
pub struct Conversation {
    reducer: Thread,
    through: u64,
    rows: Vec<Row>,
    tools: HashMap<String, usize>,
    queue: Vec<QueuedPrompt>,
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
                    (!name.is_empty() && !name.chars().any(char::is_whitespace)).then(|| format!("/{name}").into_boxed_str())
                }).collect::<Vec<_>>();
                return Ok(Some(RowsChanged { first: self.rows.len(), count: 0, patch: Patch::Commands(commands) }));
            }
        }
        if kind == "usage_update" && payload["_subagent"].is_null() {
            if let Some((fraction, _)) = crate::context::usage(payload) {
                let percent = (fraction * 100.0).round() as u8;
                if self.context_percent.replace(percent) != Some(percent) {
                    return Ok(Some(RowsChanged {
                        first: self.rows.len(),
                        count: 0,
                        patch: Patch::Context(percent, format!("{percent}% context").into()),
                    }));
                }
            }
        }
        let controls = match kind {
            "queued_prompt" => {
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
        }
        let text = text_of(payload);
        let subagent = field(payload, "_subagent");
        let kind = match kind {
            "prompt" | "user_message_chunk" => Kind::User,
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
                let row = &mut self.rows[first];
                row.text.push_str(text);
                row.prepare_markdown(true);
                if row.text.len() > self.current_capacity {
                    let mut replacement = row.clone();
                    replacement.text.reserve(row.text.len());
                    self.current_capacity = replacement.text.capacity();
                    return Ok(Some(RowsChanged {
                        first,
                        count: 1,
                        patch: Patch::Update(replacement),
                    }));
                }
                let markdown = row.markdown.clone();
                let mut delta = self
                    .returned
                    .as_ref()
                    .and_then(|pool| pool.try_recv().ok())
                    .map_or_else(String::new, |row| row.text);
                delta.clear();
                delta.push_str(text);
                return Ok(Some(RowsChanged {
                    first,
                    count: 1,
                    patch: Patch::Append {
                        text: delta,
                        markdown,
                    },
                }));
            }
        }
        self.current = None;

        let tool = field(payload, "toolCallId");
        if kind == Kind::Tool && !tool.is_empty() {
            if let Some(&first) = self.tools.get(field(payload, "_cell")) {
                let row = &mut self.rows[first];
                if row.subagent == subagent {
                    if let Some(cell) = row.cell.as_mut() {
                        let child = cell.calls.iter().position(|(id, _)| id.as_ref() == tool).unwrap_or_else(|| {
                            cell.calls.push((tool.into(), Row { id: seq, kind: Kind::Tool, ..Row::default() }));
                            cell.calls.len() - 1
                        });
                        update_row(&mut cell.calls[child].1, payload, text);
                        return Ok(Some(RowsChanged { first, count: 1, patch: Patch::Update(row.clone()) }));
                    }
                }
            }
            if let Some(&first) = self.tools.get(tool) {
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
        update_row(&mut row, payload, text);
        row.prepare_markdown(chunk);
        if kind == Kind::Tool && !tool.is_empty() {
            self.tools.insert(tool.into(), first);
        }
        if chunk {
            self.current = Some(first);
            row.text.reserve(1024);
            self.current_capacity = row.text.capacity();
        }
        self.rows.push(row.clone());
        Ok(Some(RowsChanged {
            first,
            count: 1,
            patch: Patch::Insert(row),
        }))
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
            &mut |change, _| publish(change),
            &mut |_| {},
            &mut |_, _| {},
        )
    }

    fn follow_with_checkpoint(
        &mut self,
        client: &mut Client,
        node: &str,
        chat: &str,
        publish: &mut dyn FnMut(RowsChanged, Option<&Row>),
        checkpoint: &mut dyn FnMut(&Self),
        initial: &mut dyn FnMut(bool, Option<u64>),
    ) -> Result<(), Error> {
        if !valid_id(chat) || (!node.is_empty() && !valid_id(node)) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let history = format!("/api/sessions/{chat}/conversation");
        let before = if self.through == 0 {
            let page = client.turn_page(&history, node, None)?;
            for event in page.events {
                self.publish_event(&event, &page.trace, publish)?;
            }
            page.before
        } else {
            None
        };
        initial(self.rows.is_empty(), before);
        checkpoint(self);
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
                        let row = self.rows.get(change.first);
                        publish(change, row);
                    }
                }
                _ => {}
            }
            let now = Instant::now();
            if now >= next {
                checkpoint(self);
                next = now + Duration::from_secs(5);
            }
        }
        Ok(())
    }

    fn fetch(
        &mut self,
        client: &mut Client,
        path: &str,
        node: &str,
        publish: &mut dyn FnMut(RowsChanged, Option<&Row>),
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
        publish: &mut dyn FnMut(RowsChanged, Option<&Row>),
    ) -> Result<(), Error> {
        if let Some(change) = self.ingest_event(event).map_err(|kind| Error { kind, trace: trace.clone() })? {
            let row = self.rows.get(change.first);
            publish(change, row);
        }
        Ok(())
    }
}

pub struct ConversationWorker<T> {
    empty_history: std::sync::Arc<std::sync::atomic::AtomicBool>,
    earlier_before: Arc<std::sync::atomic::AtomicU64>,
    pub chat: Box<str>,
    agent: ureq::Agent,
    pub rows: RowReceiver<T>,
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

const STREAM_BATCH: usize = 3;
const STREAM_WAIT: Duration = Duration::from_millis(12);

pub struct RowDelivery<T> {
    pub changes: [Option<RowsChanged>; STREAM_BATCH],
    pub prepared: T,
}

type Pending = Result<(RowsChanged, Option<Row>), Error>;

pub struct RowReceiver<T> {
    receive: mpsc::Receiver<Result<RowDelivery<T>, Error>>,
    recycle: mpsc::SyncSender<Row>,
}

pub struct RowSender {
    send: mpsc::SyncSender<Pending>,
}

pub const ROW_BATCH: usize = 16;

pub fn row_channel<T: Send + 'static>(
    wake: Wake,
    mut prepare: impl FnMut(Option<&Row>) -> T + Send + 'static,
) -> io::Result<(Conversation, RowSender, RowReceiver<T>)> {
    let (send, incoming) = mpsc::sync_channel::<Pending>(ROW_BATCH);
    let (ready, receive) = mpsc::sync_channel(ROW_BATCH);
    let (recycle, returned) = mpsc::sync_channel(ROW_BATCH * STREAM_BATCH);
    std::thread::Builder::new()
        .name("chat-layout".into())
        .spawn(move || {
            let mut next = None;
            while let Some(message) = next.take().or_else(|| incoming.recv().ok()) {
                let delivery = message.map(|(change, mut row)| {
                    let first = change.first;
                    let mut changes = [Some(change), None, None];
                    if row
                        .as_ref()
                        .is_some_and(|row| matches!(row.kind, Kind::Agent | Kind::Thought))
                    {
                        // Bound the delay even if the gateway stops sending mid-paragraph.
                        let deadline = Instant::now() + STREAM_WAIT;
                        for slot in &mut changes[1..] {
                            match incoming
                                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                            {
                                Ok(Ok((change, latest))) if change.first == first => {
                                    *slot = Some(change);
                                    row = latest;
                                }
                                Ok(other) => {
                                    next = Some(other);
                                    break;
                                }
                                Err(_) => break,
                            }
                        }
                    }
                    RowDelivery {
                        changes,
                        prepared: prepare(row.as_ref()),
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
        RowSender { send },
        RowReceiver { receive, recycle },
    ))
}

impl RowSender {
    pub fn publish(&self, change: RowsChanged, row: Option<&Row>) -> bool {
        self.send.send(Ok((change, row.cloned()))).is_ok()
    }
}

impl<T> RowReceiver<T> {
    pub fn try_recv(&self) -> Result<Result<RowDelivery<T>, Error>, mpsc::TryRecvError> {
        self.receive.try_recv()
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
        prepare: impl FnMut(Option<&Row>) -> T + Send + 'static,
    ) -> io::Result<Self> {
        let mut client = client.for_stream();
        let agent = client.agent.clone();
        let (mut conversation, send, rows) = row_channel(wake.clone(), prepare)?;
        let empty_history = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let loaded_empty = empty_history.clone();
        let earlier_before = Arc::new(std::sync::atomic::AtomicU64::default());
        let cursor = earlier_before.clone();
        let owner = node.to_owned();
        let session = chat.to_owned();
        std::thread::Builder::new()
            .name("chat-events".into())
            .spawn(move || {
                let mut checkpoint = checkpoint;
                let result = conversation.follow_with_checkpoint(
                    &mut client,
                    &owner,
                    &session,
                    &mut |change, row| {
                        send.publish(change, row);
                    },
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
                checkpoint(&conversation);
                if let Err(error) = result {
                    let _ = send.send.send(Err(error));
                }
            })?;
        Ok(Self {
            empty_history,
            earlier_before,
            chat: chat.into(),
            agent,
            rows,
        })
    }
}

impl<T> Drop for ConversationWorker<T> {
    fn drop(&mut self) {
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
    if row.kind == Kind::Tool {
        if let Some(id) = field(payload, "toolCallId").strip_prefix("script-cell-") {
            let cell = row.cell.get_or_insert_with(Default::default);
            if let Some(code) = payload["rawInput"]["code"].as_str() {
                cell.source = code.into();
            }
            let output = &payload["rawOutput"];
            if output["cell_id"].as_str() == Some(id) {
                let mut response = Vec::new();
                for key in ["output", "error", "result"] {
                    if let Some(value) = output.get(key).filter(|value| !value.is_null()) {
                        response.push(value.as_str().map_or_else(|| value.to_string(), str::to_owned));
                    }
                }
                if !response.is_empty() {
                    cell.responses.push(response.join("\n").into());
                }
                for file in payload["content"].as_array().into_iter().flatten().filter_map(|block| attachment(&block["content"])) {
                    if !row.attachments.iter().any(|existing| existing.sha == file.sha) {
                        row.attachments.push(file);
                    }
                }
            }
        }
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
        assert!(matches!(old.patch, Patch::Commands(commands) if commands[0].as_ref() == "/old"));
        assert!(conversation.ingest(br#"{"seq":2,"kind":"available_commands_update","payload":{"_subagent":"helper","availableCommands":[{"name":"helper-only"}]}}"#).unwrap().is_none());
        let latest = conversation.ingest(br#"{"seq":3,"kind":"available_commands_update","payload":{"availableCommands":[{"name":"compact"},{"name":"/bundle:guide"},{"name":"not a command"}]}}"#).unwrap().unwrap();
        assert!(matches!(latest.patch, Patch::Commands(commands) if commands == [Box::from("/compact"), Box::from("/bundle:guide")]));
        let empty = conversation.ingest(br#"{"seq":4,"kind":"available_commands_update","payload":{"availableCommands":[]}}"#).unwrap().unwrap();
        assert!(matches!(empty.patch, Patch::Commands(commands) if commands.is_empty()));
    }

    #[test]
    fn context_patch_tracks_parent_usage_without_building_transcript_rows() {
        let mut conversation = Conversation::default();
        let mut feed = |line: &[u8]| conversation.ingest(line).unwrap();
        let patch = feed(br#"{"seq":1,"kind":"usage_update","payload":{"used":251,"size":1000}}"#).unwrap();
        assert_eq!(patch.count, 0);
        assert!(matches!(patch.patch, Patch::Context(25, label) if label.as_ref() == "25% context"));
        assert!(feed(br#"{"seq":2,"kind":"usage_update","payload":{"used":252,"size":1000}}"#).is_none());
        assert!(feed(br#"{"seq":3,"kind":"usage_update","payload":{"used":800,"size":1000,"_subagent":"helper"}}"#).is_none());
        let patch = feed(br#"{"seq":4,"kind":"usage_update","payload":{"contextTokens":1002,"contextLimit":1000}}"#).unwrap();
        assert!(matches!(patch.patch, Patch::Context(100, _)));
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
    fn conversation_delivery_prepares_the_rows_it_publishes_and_flushes_a_lone_delta() {
        let (woke, wake) = mpsc::channel();
        let (mut decoder, send, rows) = row_channel(
            Arc::new(move || {
                let _ = woke.send(());
            }),
            |row| row.map(|row| row.text.clone()),
        )
        .unwrap();
        let mut visible = Vec::new();
        let controls = decoder.ingest(br#"{"seq":1,"kind":"queued_prompt","payload":{"queueId":"queue-1","text":"fixture"}}"#).unwrap().unwrap();
        assert!(send.publish(controls, decoder.rows().first()));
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
            let row = decoder.rows().get(change.first);
            assert!(send.publish(change, row));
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
