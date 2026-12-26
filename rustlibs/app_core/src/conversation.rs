pub mod body;
mod cells;
mod panels;
pub mod tools;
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
    /// The brief a subagent works from.
    Task,
    Goal,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_turn: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steered: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Box<Extra>>,
}

/// What only one kind of row carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Extra {
    Tool(tools::Tool),
    Helper(Helper),
    Sender(Sender),
    Notice(Notice),
    Turn(Turn),
    Table(Table),
    Retry(Retry),
    /// The goal as last reported; the newest goal row has the current one.
    Goal(Goal),
}

/// A model request the agent is trying again, until it moves on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    pub title: Box<str>,
    pub details: Box<str>,
    /// Which try of how many, when the agent counts them.
    pub attempt: Option<(i64, i64)>,
    /// When the next try starts, as a Unix time in milliseconds.
    pub at: Option<i64>,
}

/// A subagent, on the row that started it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Helper {
    pub title: Box<str>,
    #[serde(default, skip_serializing_if = "str::is_empty")]
    pub harness: Box<str>,
    pub idle: bool,
    pub stop: Box<str>,
    pub cancellable: bool,
    pub needs_you: bool,
    pub started: i64,
    pub end: i64,
    pub tools: u32,
    pub last_tool: Box<str>,
    pub tokens: i64,
}

/// The chat whose agent sent this message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sender {
    pub label: Box<str>,
    pub node: Box<str>,
    pub session: Box<str>,
    pub reply: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub code: Box<str>,
    pub trace: Box<str>,
}

/// What the turn that ended with this reply took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub ms: i64,
    pub tokens: i64,
    pub cents: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    pub columns: Vec<Box<str>>,
    pub rows: Vec<Vec<Box<str>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptCell {
    pub source: Box<str>,
    pub output: Box<str>,
    pub result: Box<str>,
    pub error: Box<str>,
    pub running: bool,
    pub calls: Vec<(Box<str>, Row)>,
    /// Responses shown as previews, with the part of `output` each one is.
    pub full: Vec<(tools::Full, usize, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub sha: Box<str>,
    pub name: Box<str>,
    pub size: Option<u64>,
    /// Offered as a file, not shown as a picture.
    #[serde(default)]
    pub file: bool,
}

fn has_markdown(text: &str) -> bool {
    text.contains(['*', '_', '~', '#', '[', '>', '|', '<', char::from(96)])
}

impl Row {
    pub(crate) fn heap_bytes(&self) -> usize {
        let strings = self.title.capacity() + self.text.capacity() + self.status.capacity()
            + self.subagent.capacity() + self.target.capacity();
        let diffs = self.diffs.capacity() * size_of::<Box<str>>()
            + self.diffs.iter().map(|diff| diff.len()).sum::<usize>();
        let attachments = self.attachments.capacity() * size_of::<Attachment>()
            + self.attachments.iter().chain(self.image.iter())
                .map(|file| file.sha.len() + file.name.len()).sum::<usize>();
        let markdown = self.markdown.as_ref().map_or(0, |md| md.heap_bytes());
        let cell = self.cell.as_ref().map_or(0, |cell| {
            size_of::<ScriptCell>() + cell.source.len() + cell.output.len() + cell.result.len() + cell.error.len()
                + cell.calls.capacity() * size_of::<(Box<str>, Row)>()
                + cell.calls.iter().map(|(key, row)| key.len() + row.heap_bytes()).sum::<usize>()
        });
        let extra = self.extra.as_ref().map_or(0, |extra| size_of::<Extra>() + match extra.as_ref() {
            Extra::Tool(tool) => tool.heap_bytes(),
            Extra::Helper(helper) => helper.title.len() + helper.harness.len() + helper.stop.len() + helper.last_tool.len(),
            Extra::Sender(sender) => sender.label.len() + sender.node.len() + sender.session.len(),
            Extra::Notice(notice) => notice.code.len() + notice.trace.len(),
            Extra::Turn(_) => 0,
            Extra::Table(table) => {
                fn cells(values: &Vec<Box<str>>) -> usize {
                    values.capacity() * size_of::<Box<str>>() + values.iter().map(|cell| cell.len()).sum::<usize>()
                }
                cells(&table.columns) + table.rows.capacity() * size_of::<Vec<Box<str>>>()
                    + table.rows.iter().map(cells).sum::<usize>()
            }
            Extra::Retry(retry) => retry.title.len() + retry.details.len(),
            Extra::Goal(goal) => goal.objective.len() + goal.checks.len() + goal.state.len() + goal.last_reason.len(),
        });
        strings + diffs + attachments + markdown + cell + extra
            + self.queue_key.as_ref().map_or(0, |key| key.len())
            + self.prepared_turn.as_ref().map_or(0, |key| key.len())
            + self.recorded_files.as_ref().map_or(0, |files| files.heap_bytes())
    }

    pub fn prepare_markdown(&mut self, streaming: bool) {
        if self.kind == Kind::User { self.markdown = crate::markdown::tagged(&self.text).map(Arc::new); }
        let reply = matches!(self.extra.as_deref(), Some(Extra::Sender(sender)) if sender.reply);
        if (reply || matches!(self.kind, Kind::Agent | Kind::Rich | Kind::Task))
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
    Controls(Controls, Vec<(usize, Row)>),
    SignIn(crate::store::Request),
    MoveStarted(Box<str>),
    MoveEnded(Row),
    Context(ContextUse),
    Commands(Vec<Command>),
    Configuration(Vec<crate::store::ConfigSetting>),
    /// All of the saved history at once: it takes the place of what was shown.
    History { changes: Vec<RowsChanged>, before: Option<u64> },
    /// What a gap in the stream missed, applied in one frame.
    CaughtUp(Vec<RowsChanged>),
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
            Patch::History { changes, .. } => {
                rows.clear();
                for change in changes { change.apply(rows); }
                None
            }
            Patch::CaughtUp(changes) => {
                for change in changes { change.apply(rows); }
                None
            }
            Patch::Update(row) => Some(std::mem::replace(&mut rows[self.first], row)),
            Patch::Tools(changes) | Patch::Controls(_, changes) => {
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
    unsaved: bool,
    start_key: Option<Box<str>>,
    requests_open: bool,
    context_percent: Option<u8>,
    configuration: crate::chat_config::LiveConfig,
    after_prompt: bool,
    current: Option<usize>,
    current_capacity: usize,
    returned: Option<mpsc::Receiver<Row>>,
    goal: Option<(Box<str>, Box<str>, bool)>,
    context_tokens: i64,
    cost_cents: i64,
    /// The prompt under way: when it started, and the context and cost before it.
    prompt: Option<Turn>,
    /// The row that holds the retry the agent reported last.
    retry: Option<usize>,
    /// While a page is read: the rows whose Markdown waits for its end, and whether each still streams.
    page: Option<Vec<(usize, bool)>>,
}

impl Conversation {
    pub fn state(&self) -> &ap_thread::State {
        &self.reducer.state
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn ingest(&mut self, line: &[u8]) -> Result<Option<RowsChanged>, ErrorKind> {
        if let Some(first) = self.current.filter(|_| self.retry.is_none()) {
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
        let mut also = self.note(event, seq);
        let change = self.reduce(event, seq)?;
        if also.is_empty() { return Ok(change); }
        also.sort_unstable();
        also.dedup();
        let row = |index: usize| (index, self.rows[index].clone());
        let Some(change) = change else {
            return Ok(Some(RowsChanged { first: also[0], count: also.len(), patch: Patch::Tools(also.into_iter().map(row).collect()) }));
        };
        let patch = match change.patch {
            Patch::Insert(_) | Patch::Append { .. } | Patch::Update(_) => {
                also.retain(|index| *index != change.first);
                also.push(change.first);
                also.sort_unstable();
                Patch::Tools(also.into_iter().map(row).collect())
            }
            Patch::Tools(mut changes) => {
                also.retain(|index| !changes.iter().any(|(changed, _)| changed == index));
                changes.extend(also.into_iter().map(row));
                changes.sort_unstable_by_key(|(index, _)| *index);
                Patch::Tools(changes)
            }
            Patch::Controls(controls, mut changes) => {
                also.retain(|index| !changes.iter().any(|(changed, _)| changed == index));
                changes.extend(also.into_iter().map(row));
                changes.sort_unstable_by_key(|(index, _)| *index);
                Patch::Controls(controls, changes)
            }
            patch => patch,
        };
        let count = match &patch { Patch::Tools(changes) | Patch::Controls(_, changes) => changes.len(), _ => change.count };
        Ok(Some(RowsChanged { first: change.first, count, patch }))
    }

    /// Rows an event changes besides its own: the cards of subagents, the settled request, the turn's cost. Returns their indices.
    fn note(&mut self, event: &Value, seq: u64) -> Vec<usize> {
        let (kind, payload, ts) = (field(event, "kind"), &event["payload"], event["ts"].as_i64().unwrap_or_default());
        let mut changed = Vec::new();
        let settled = match kind {
            "permission_result" => self.settled("requestId", payload).map(|text| (Kind::Permission, text)),
            "elicitation_result" => self.settled("elicitationId", payload).map(|text| (Kind::Elicitation, text)),
            _ => None,
        };
        self.reducer.apply(event);
        let settled_child = settled.as_ref().map(|(_, (subagent, _))| subagent.clone());
        if let Some((kind, (subagent, text))) = settled {
            changed.push(self.rows.len());
            self.rows.push(Row { id: seq, ts, kind, subagent, text, ..Row::default() });
        }
        let child = settled_child.as_deref().unwrap_or_else(|| field(payload, "_subagent"));
        if child.is_empty() {
            if matches!(kind, "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update" | "turn_end" | "agent_exit" | "prompt") {
                if let Some(at) = self.retry.take() { self.rows[at].extra = None; changed.push(at); }
            }
            match kind {
                "retry_status" => {
                    let attempt = payload["attempt"].as_i64();
                    match (payload["retryAt"].as_i64(), self.retry) {
                        // The wait of a try the agent has moved on from stays out.
                        (Some(starts), Some(at)) => if let Some(Extra::Retry(retry)) = self.rows[at].extra.as_deref_mut().filter(|extra| matches!(extra, Extra::Retry(retry) if retry.attempt.map(|(n, _)| n) == attempt)) {
                            retry.at = Some(starts);
                            changed.push(at);
                        },
                        (Some(_), None) => {}
                        (None, last) => {
                            if let Some(at) = last { self.rows[at].extra = None; changed.push(at); }
                            let retry = Retry { title: field(payload, "title").into(), details: field(payload, "details").into(), attempt: attempt.zip(payload["maxAttempts"].as_i64()), at: None };
                            self.retry = Some(self.rows.len());
                            changed.push(self.rows.len());
                            self.rows.push(Row { id: seq, ts, kind: Kind::Notice, hidden: true, extra: Some(Box::new(Extra::Retry(retry))), ..Row::default() });
                        }
                    }
                }
                "prompt" if payload["steered"] != true => self.prompt = Some(Turn { ms: ts, tokens: self.context_tokens, cents: self.cost_cents }),
                "usage_update" => {
                    if let Some(used) = ["used", "contextTokens"].iter().find_map(|key| payload[*key].as_i64()).filter(|used| *used > 0) { self.context_tokens = used; }
                    let cost = if payload["cost"].is_object() { payload["cost"]["amount"].as_f64().filter(|_| payload["cost"]["currency"] == "USD") } else { payload["costUsd"].as_f64() };
                    if let Some(cost) = cost { self.cost_cents = (cost * 100.0).round() as i64; }
                }
                "turn_end" => {
                    if let (Some(start), Some(at)) = (self.prompt.take(), self.rows.iter().rposition(|row| row.kind == Kind::Agent && row.subagent.is_empty())) {
                        self.rows[at].extra = Some(Box::new(Extra::Turn(Turn {
                            ms: ts - start.ms,
                            tokens: if start.tokens > 0 { self.context_tokens - start.tokens } else { 0 },
                            cents: if start.cents > 0 { self.cost_cents - start.cents } else { 0 },
                        })));
                        changed.push(at);
                    }
                    // A flattened subagent gets no end of its own; the parent's turn waits for it.
                    for (at, row) in self.rows.iter_mut().enumerate().filter(|(_, row)| row.target.starts_with("tool:")) {
                        if let Some(Extra::Helper(helper)) = row.extra.as_deref_mut().filter(|extra| matches!(extra, Extra::Helper(helper) if !helper.idle)) {
                            (helper.idle, helper.end) = (true, ts);
                            changed.push(at);
                        }
                    }
                }
                "agent_exit" => self.prompt = None,
                "subagent_update" if !field(payload, "sessionId").is_empty() => {
                    let id = field(payload, "sessionId");
                    let at = self.helper(id, seq, ts, &mut changed);
                    changed.push(at);
                    let Some(Extra::Helper(helper)) = self.rows[at].extra.as_deref_mut() else { return changed };
                    if let Some(title) = payload["title"].as_str() { helper.title = title.into(); }
                    if let Some(harness) = payload["harness"].as_str() { helper.harness = harness.into(); }
                    if payload.get("capabilities").is_some() { helper.cancellable = !payload["capabilities"]["cancel"].is_null(); }
                    if payload.get("state").is_some() {
                        helper.idle = payload["state"]["state"] == "idle";
                        helper.stop = field(&payload["state"], "stopReason").into();
                        helper.end = if helper.idle { ts } else { 0 };
                    }
                    if let Some(brief) = payload["description"].as_str().filter(|brief| !brief.is_empty()) { self.brief(at, brief); }
                }
                "tool_call" | "tool_call_update" => {
                    let linked = payload["content"].as_array().into_iter().flatten().find(|block| block["type"] == "session").map(|block| field(block, "sessionId"));
                    if let Some(id) = linked.filter(|id| !id.is_empty()) { self.helper(id, seq, ts, &mut changed); }
                }
                _ => {}
            }
            return changed;
        }
        let key = format!("subagent:{child}");
        // A settings broadcast is not activity.
        if matches!(kind, "config_option_update" | "available_commands_update" | "usage_update") && !self.tools.contains_key(&key) { return changed; }
        let fresh = matches!(kind, "tool_call" | "tool_call_update") && !self.tools.contains_key(field(payload, "toolCallId"));
        let at = self.helper(child, seq, ts, &mut changed);
        let waits = self.reducer.state.items.iter().any(|item| item["data"]["_subagent"] == child);
        if let Some(Extra::Helper(helper)) = self.rows[at].extra.as_deref_mut() {
            let before = helper.clone();
            helper.needs_you = waits;
            if fresh {
                helper.tools += 1;
                helper.last_tool = field(payload, "title").into();
            } else if kind == "tool_call_update" && !field(payload, "title").is_empty() {
                helper.last_tool = field(payload, "title").into();
            }
            if let Some(used) = payload["used"].as_i64().filter(|used| kind == "usage_update" && *used > 0) { helper.tokens = used; }
            if *helper != before { changed.push(at); }
        }
        changed
    }

    /// The row of a subagent's card, made at its first sight. The tool call that started it becomes the card.
    fn helper(&mut self, id: &str, seq: u64, ts: i64, changed: &mut Vec<usize>) -> usize {
        let key = format!("subagent:{id}");
        let known = self.tools.get(&key).copied();
        let tool = id.strip_prefix("tool:").and_then(|id| self.tools.get(id)).copied().filter(|at| self.rows[*at].kind == Kind::Tool);
        let at = match (known, tool) {
            (Some(at), _) => at,
            (None, Some(at)) => {
                let row = &mut self.rows[at];
                let started = row.ts;
                let brief = row.tool().map(|tool| field(&tool.input, "prompt").to_owned()).unwrap_or_default();
                (row.kind, row.target) = (Kind::Subagent, id.into());
                row.extra = Some(Box::new(Extra::Helper(Helper { started, ..Helper::default() })));
                self.brief(at, &brief);
                at
            }
            (None, None) => {
                self.current = None;
                self.rows.push(Row {
                    id: seq, ts, kind: Kind::Subagent, target: id.into(),
                    extra: Some(Box::new(Extra::Helper(Helper { started: ts, ..Helper::default() }))), ..Row::default()
                });
                self.rows.len() - 1
            }
        };
        if known.is_none() {
            self.tools.insert(key, at);
            changed.push(at);
        }
        at
    }

    // The card's row keeps what the helper was asked, which its own thread shows first.
    fn brief(&mut self, at: usize, text: &str) {
        let row = &mut self.rows[at];
        if row.markdown.is_some() { return; }
        row.text = text.into();
        row.markdown = Some(Arc::new(crate::markdown::Markdown::parse(text, false, false)));
    }

    /// The line an answered request leaves in the thread, with the subagent it came from.
    fn settled(&self, key: &str, result: &Value) -> Option<(String, String)> {
        let item = &self.reducer.state.items.iter().find(|item| item["data"][key].is_string() && item["data"][key] == result[key])?["data"];
        let options = item["options"].as_array().map_or(&[][..], Vec::as_slice);
        let id = field(result, if key == "requestId" { "optionId" } else { "value" });
        let option = options.iter().find(|option| option["id"] == id);
        let label = match serde_json::from_str::<serde_json::Map<String, Value>>(id) {
            // A form's answers, in the order its fields were asked, each choice by its label.
            Ok(answers) => item["fields"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(|form| {
                let value = answers.get(field(form, "key"))?.as_str().filter(|value| !value.trim().is_empty())?;
                let choices = form["options"].as_array().map_or(&[][..], Vec::as_slice);
                Some(choices.iter().find(|choice| choice["value"] == value).map_or(value, |choice| field(choice, "label")))
            }).collect::<Vec<_>>().join(" · "),
            Err(_) => option.map_or(id, |option| field(option, "label")).to_owned(),
        };
        let text = if result["cancelled"] == true {
            "No longer active".into()
        } else if key == "requestId" {
            match option.map_or("", |option| field(option, "kind")) {
                kind if kind.starts_with("allow") => "Allowed".into(),
                kind if kind.starts_with("reject") => "Denied".into(),
                _ if label.is_empty() => "Answered".into(),
                _ => format!("Answered {label}"),
            }
        } else {
            format!("Answered: {}", if label.is_empty() { "—" } else { &label })
        };
        let summary = field(item, "summary");
        Some((field(item, "_subagent").into(), if summary.is_empty() || key != "requestId" { text } else { format!("{text}: {summary}") }))
    }

    fn reduce(&mut self, event: &Value, seq: u64) -> Result<Option<RowsChanged>, ErrorKind> {
        let ts = event["ts"].as_i64().unwrap_or_default();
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
                return Ok(Some(RowsChanged { first: self.rows.len(), count: 0, patch: Patch::Commands(offered_commands(commands)) }));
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
                    from_agent: !payload["from"].is_null(),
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
            "persistence" => {
                self.unsaved = payload["failing"] == true;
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
            let first = finalized.as_ref().map_or(self.rows.len(), |(first, _)| *first);
            return Ok(Some(RowsChanged {
                first,
                count: usize::from(finalized.is_some()),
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
                        unsaved: self.unsaved,
                    },
                    finalized.into_iter().collect(),
                ),
            }));
        }
        let echo = self.after_prompt && kind == "user_message_chunk";
        self.after_prompt = kind == "prompt" || echo;
        if echo {
            return Ok(None);
        }
        let steered = kind == "prompt" && payload["steered"] == true;
        let prepared_turn = if kind == "prompt" && !steered && payload["_subagent"].is_null() {
            payload["preparedTurnId"].as_str().filter(|id| crate::intents::valid_prepared_turn(id)).map(Box::from)
        } else {
            None
        };
        if kind == "prompt" {
            self.queue
                .retain(|entry| &*entry.id != field(payload, "queueId"));
            if first {
                if let Some(row) = self.rows.first_mut().filter(|row| row.initial_prompt) {
                    row.prepared_turn = prepared_turn;
                    row.steered = steered;
                    update_row(row, payload, text_of(payload), ts);
                    return Ok(Some(RowsChanged {
                        first: 0,
                        count: 1,
                        patch: Patch::Update(row.clone()),
                    }));
                }
            }
        }
        // The goal line records a goal command; it is not the person's message.
        if kind == "prompt" && payload["goal"] == true { return Ok(None); }
        if kind == "goal_update" && payload["_subagent"].is_null() { return Ok(self.goal_line(seq, ts, payload)); }
        if kind == "notice" && silent(payload) { return Ok(None); }
        let brief;
        let text = if matches!(kind, "session_message" | "session_message_chunk") {
            brief = content_text(&payload["content"]);
            &brief
        } else {
            text_of(payload)
        };
        let subagent = field(payload, "_subagent");
        let kind = match kind {
            "session_message" | "session_message_chunk" if !subagent.is_empty() && !text.is_empty() => Kind::Task,
            "prompt" | "user_message_chunk" => Kind::User,
            "queued_prompt" if initial_prompt => Kind::User,
            "agent_message_chunk" => Kind::Agent,
            "agent_thought_chunk" => Kind::Thought,
            "tool_call" | "tool_call_update" => Kind::Tool,
            "plan" | "plan_update" | "plan_removed" => Kind::Plan,
            "notice" | "compaction_update" => Kind::Notice,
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
            "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk" | "session_message_chunk"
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

        // One row follows each tool call and each compaction.
        let tool = field(payload, if kind == Kind::Notice { "compactionId" } else { "toolCallId" });
        if matches!(kind, Kind::Tool | Kind::Notice) && !tool.is_empty() {
            if let Some(&first) = self.tools.get(tool) {
                if kind == Kind::Tool && self.cells.ingest(first, seq, self.turn, payload, &self.rows[first], text, ts) {
                    return Ok(self.project_cells(first));
                }
                let row = &mut self.rows[first];
                update_row(row, payload, text, ts);
                helper_chat(row);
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
            ts,
            kind,
            initial_prompt,
            prepared_turn,
            steered,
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
        if matches!(kind, Kind::Tool | Kind::Notice) && !tool.is_empty() {
            self.tools.insert(tool.into(), first);
            if kind == Kind::Tool && self.cells.ingest(first, seq, self.turn, payload, &row, text, ts) {
                return Ok(self.project_cells(first));
            }
        }
        update_row(&mut row, payload, text, ts);
        helper_chat(&mut row);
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

    // One line per change of state, not per clock tick. An agent that goes quiet reads as met and picks the same goal up again
    // when it wakes: that pair is one pursuit, so the met line goes.
    fn goal_line(&mut self, seq: u64, ts: i64, goal: &Value) -> Option<RowsChanged> {
        let state = field(goal, "state");
        if state.is_empty() { return None; }
        let (objective, reason) = (field(goal, "objective"), field(goal, "last_reason"));
        let next = (state.into(), objective.into(), reason == "the agent finished");
        let old = if state == "cleared" { self.goal.take() } else { self.goal.replace(next) };
        let resumed = state == "active" && old.as_ref().is_some_and(|(state, goal, quiet)| state.as_ref() == "met" && *quiet && goal.as_ref() == objective);
        let extra = Goal::deserialize(goal).ok().map(|goal| Box::new(Extra::Goal(goal)));
        if resumed || old.is_some_and(|(old, ..)| old.as_ref() == state) {
            let first = self.rows.iter().rposition(|row| row.kind == Kind::Goal)?;
            let row = &mut self.rows[first];
            row.hidden |= resumed;
            row.extra = extra;
            return Some(RowsChanged { first, count: 1, patch: Patch::Update(row.clone()) });
        }
        let (ms, turns) = (goal["active_ms"].as_i64().unwrap_or_default(), goal["turns"].as_i64().unwrap_or_default());
        let elapsed = if ms > 0 { format!(" in {}", crate::time::clock(ms as u64)) } else { String::new() };
        let count = if turns > 0 && state != "cleared" { format!(" · {turns} turn{}", if turns == 1 { "" } else { "s" }) } else { String::new() };
        let title = match state {
            "active" if turns > 0 || ms > 0 => "Goal resumed".into(),
            "active" => format!("Goal: {objective}"),
            "paused" => format!("Goal paused{count}"),
            "cleared" => "Goal cleared".into(),
            "blocked" => format!("Goal blocked{elapsed}{count}"),
            "limited" => format!("Goal limit reached{elapsed}{count}"),
            "met" => format!("Goal met{elapsed}{count}"),
            _ => return None,
        };
        self.current = None;
        let text = if matches!(state, "active" | "cleared") { "" } else { reason };
        let row = Row { id: seq, ts, kind: Kind::Goal, title, text: text.into(), extra, ..Row::default() };
        self.rows.push(row.clone());
        Some(RowsChanged { first: self.rows.len() - 1, count: 1, patch: Patch::Insert(row) })
    }

    fn append(&mut self, first: usize, text: &str) -> RowsChanged {
        let row = &mut self.rows[first];
        if let Some(page) = &mut self.page {
            row.text.push_str(text);
            if page.last() != Some(&(first, true)) { page.push((first, true)); }
            return RowsChanged { first, count: 1, patch: Patch::Append { text: String::new(), markdown: None } };
        }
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
        if self.page.is_some() {
            // Projection reads every call of the chat, so a page projects once at its end.
            if first == self.rows.len() { self.rows.push(self.cells.row(first)?.clone()); }
            return None;
        }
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
        if let Some(page) = &mut self.page {
            page.push((first, false));
            return None;
        }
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
    ) -> Result<bool, Error> {
        if !valid_id(chat) || (!node.is_empty() && !valid_id(node)) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let history = format!("/api/sessions/{chat}/conversation");
        if !self.history_loaded {
            self.load_newest(client, &history, node, publish)?;
            checkpoint(self);
        } else {
            match self.catch_up(client, &history, node, publish) {
                // The stream can still serve a chat whose missed page cannot be read now.
                Err(error) if matches!(error.kind, ErrorKind::Status(_) | ErrorKind::NeedsUpdate) => {}
                result => result?,
            }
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
                // The stream is already past the gap, so a refused page means connecting again.
                "conversation_gap" | "gap" => self.catch_up(client, &history, node, publish).map_err(|error| match error.kind {
                    ErrorKind::Status(_) | ErrorKind::NeedsUpdate => ErrorKind::Unreachable.into(),
                    _ => error,
                })?,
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

    fn load_newest(&mut self, client: &mut Client, history: &str, node: &str, publish: &mut dyn FnMut(RowsChanged)) -> Result<(), Error> {
        let page = client.turn_page(history, node, None)?;
        let mut next = Self {
            start_key: history.strip_prefix("/api/sessions/session-")
                .and_then(|path| path.strip_suffix("/conversation"))
                .filter(|key| crate::intents::parse_id(key).is_some())
                .map(Box::from),
            history_loaded: true,
            ..Self::default()
        };
        let mut changes = next.ingest_page(&page.events).map_err(|kind| Error { kind, trace: page.trace.clone() })?;
        if next.through < self.through {
            return Err(ErrorKind::Unreachable.into());
        }
        next.returned = self.returned.take();
        *self = next;
        // The layout worker prepares transcript rows before releasing History.
        for change in changes.extract_if(.., |change| matches!(change.patch, Patch::Configuration(_) | Patch::Context(_))) {
            publish(change);
        }
        publish(RowsChanged { first: 0, count: 0, patch: Patch::History { changes, before: page.before } });
        Ok(())
    }

    /// Reads everything after the last event seen and publishes it as one change, so what was missed is not played back.
    fn catch_up(&mut self, client: &mut Client, history: &str, node: &str, publish: &mut dyn FnMut(RowsChanged)) -> Result<(), Error> {
        let through = self.through;
        let page = client.history_page(history, node, None, Some(through), Timeout::Long)?;
        if page.before.is_some_and(|before| before > through.saturating_add(1)) {
            return self.load_newest(client, history, node, publish);
        }
        let changes = self.ingest_page(&page.events).map_err(|kind| Error { kind, trace: page.trace.clone() })?;
        if !changes.is_empty() { publish(RowsChanged { first: 0, count: 0, patch: Patch::CaughtUp(changes) }); }
        Ok(())
    }

    /// Reads recorded events and returns each changed row once, in its final state.
    fn ingest_page(&mut self, events: &[Value]) -> Result<Vec<RowsChanged>, ErrorKind> {
        let shown = self.rows.len();
        let mut touched = std::collections::BTreeSet::new();
        let mut sides = Vec::new();
        let mut move_ended = None;
        self.page = Some(Vec::new());
        let result = events.iter().try_for_each(|event| {
            if matches!(field(event, "kind"), "agent_message_chunk" | "tool_call" | "tool_call_update") && event["payload"]["_subagent"].is_null() {
                sides.retain(|patch| !matches!(patch, Patch::SignIn(_)));
            }
            let Some(change) = self.ingest_event(event)? else { return Ok(()) };
            match change.patch {
                Patch::Insert(_) | Patch::Update(_) | Patch::Append { .. } => { touched.insert(change.first); }
                Patch::Tools(rows) => touched.extend(rows.into_iter().map(|(index, _)| index)),
                Patch::Controls(controls, rows) => {
                    touched.extend(rows.into_iter().map(|(index, _)| index));
                    sides.retain(|patch| !matches!(patch, Patch::Controls(..)));
                    sides.push(Patch::Controls(controls, Vec::new()));
                }
                Patch::MoveEnded(_) => {
                    sides.retain(|patch| !matches!(patch, Patch::MoveStarted(_)));
                    move_ended = Some(change.first);
                }
                patch => {
                    sides.retain(|old| std::mem::discriminant(old) != std::mem::discriminant(&patch));
                    sides.push(patch);
                }
            }
            Ok(())
        });
        for (index, streaming) in self.page.take().unwrap_or_default().into_iter().collect::<std::collections::BTreeMap<_, _>>() {
            self.rows[index].prepare_markdown(streaming);
            touched.insert(index);
        }
        for (index, row) in self.cells.project(&self.rows) {
            self.rows[index] = row;
            touched.insert(index);
        }
        // The window's copy of a row has no spare room, so its next text replaces it.
        self.current_capacity = 0;
        let old = touched.into_iter().take_while(|index| *index < shown)
            .map(|first| RowsChanged { first, count: 1, patch: Patch::Update(self.rows[first].clone()) });
        let new = self.rows.iter().enumerate().skip(shown)
            .map(|(first, row)| RowsChanged { first, count: 1, patch: if move_ended == Some(first) { Patch::MoveEnded(row.clone()) } else { Patch::Insert(row.clone()) } });
        // A prompt later in the page left the queue without a change of its own.
        for patch in &mut sides { if let Patch::Controls(controls, _) = patch { controls.queue.clone_from(&self.queue); } }
        let sides = sides.into_iter().map(|patch| RowsChanged { first: 0, count: 0, patch });
        let changes = old.chain(new).chain(sides).collect();
        result.map(|()| changes)
    }
}

#[test]
fn a_page_reads_like_its_events_and_projects_the_cells_once() {
    let mut events = vec![serde_json::json!({"seq": 1, "kind": "prompt", "payload": {"text": "Go"}})];
    let mut add = |kind: &str, payload: Value| events.push(serde_json::json!({"seq": events.len() + 1, "kind": kind, "payload": payload}));
    for cell in 0..300 {
        add("agent_message_chunk", serde_json::json!({"text": {"text": "Some **bo"}}));
        add("agent_message_chunk", serde_json::json!({"text": {"text": "ld** text"}}));
        let id = format!("script-cell-{cell}");
        add("tool_call", serde_json::json!({"toolCallId": id, "title": "execute", "status": "in_progress", "rawInput": {"code": "text(1)"}}));
        add("tool_call", serde_json::json!({"toolCallId": format!("child-{cell}"), "_cell": id, "title": "sh", "status": "completed", "rawOutput": "x".repeat(4096)}));
        add("tool_call_update", serde_json::json!({"toolCallId": id, "status": "completed", "rawOutput": {"cell_id": cell.to_string(), "output": "done"}}));
    }
    add("turn_end", serde_json::json!({}));
    let (mut page, mut single) = (Conversation::default(), Conversation::default());
    let mut shown = Vec::new();
    let started = Instant::now();
    for change in page.ingest_page(&events[..700]).unwrap().into_iter().chain(page.ingest_page(&events[700..]).unwrap()) { change.apply(&mut shown); }
    // One projection per event took seconds here.
    assert!(started.elapsed() < Duration::from_millis(500), "{:?}", started.elapsed());
    for event in &events { single.ingest_event(event).unwrap(); }
    assert!(shown == single.rows && page.rows == single.rows);
}

#[test]
fn a_page_leaves_no_delivered_message_waiting() {
    let events = [
        serde_json::json!({"seq": 1, "kind": "queued_prompt", "payload": {"queueId": "sent", "steer": true, "text": {"text": "Delivered"}}}),
        serde_json::json!({"seq": 2, "kind": "queued_prompt", "payload": {"queueId": "held", "text": {"text": "Waiting"}}}),
        serde_json::json!({"seq": 3, "kind": "prompt", "payload": {"queueId": "sent", "steered": true, "text": {"text": "Delivered"}}}),
    ];
    let queue = Conversation::default().ingest_page(&events).unwrap().into_iter().rev().find_map(|change| match change.patch {
        Patch::Controls(controls, _) => Some(controls.queue),
        _ => None,
    }).unwrap();
    assert_eq!(queue.iter().map(|item| &*item.id).collect::<Vec<_>>(), ["held"]);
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
                if let Ok(RowsChanged { patch: Patch::History { changes, .. } | Patch::CaughtUp(changes), .. }) = &message {
                    // The rows a chat opens on or catches up to are laid out before it shows them.
                    let texts = changes.iter().rev().filter_map(|change| match &change.patch {
                        Patch::Insert(row) | Patch::Update(row) if matches!(row.kind, Kind::Agent | Kind::User) => Some(row),
                        _ => None,
                    });
                    for row in texts.take(ROW_BATCH / 2) {
                        let prepared = prepare(RowPreparation::Changed(Some(row)));
                        if ready.send(Ok(RowDelivery { changes: std::array::from_fn(|_| None), prepared })).is_err() { return; }
                    }
                }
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
                                Patch::Insert(row) | Patch::Update(row) => {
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
                            Some(Patch::Insert(row) | Patch::Update(row)) => Some(row),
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
                    let opened = Instant::now();
                    let result = conversation.follow_with_checkpoint(
                        &mut client,
                        &owner,
                        &session,
                        &mut |change| { send.publish(change); },
                        &mut checkpoint,
                    );
                    if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) { break; }
                    if conversation.through != through {
                        checkpoint(&conversation);
                    }
                    // A stream that held for a while had connected, though a quiet chat sent nothing.
                    if conversation.through != through || opened.elapsed() > Duration::from_secs(15) {
                        backoff = Backoff::default();
                    }
                    match result {
                        Ok(true) => break,
                        Err(error) if !matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(500..=599)) => {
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

/// The commands an agent offers, each with its slash.
pub(crate) fn offered_commands(commands: &[Value]) -> Vec<Command> {
    commands.iter().filter_map(|command| {
        let name = command["name"].as_str()?.trim_start_matches('/');
        (!name.is_empty() && !name.chars().any(char::is_whitespace)).then(|| Command {
            name: format!("/{name}").into(),
            argument: command["input"]["hint"].as_str().unwrap_or_default().into(),
            text: command["description"].as_str().unwrap_or_default().into(),
        })
    }).collect()
}

/// Loads the whole of a previewed output; the gateway asks the machine that ran the tool.
pub fn full_output(client: &mut Client, node: &str, session: &str, full: &tools::Full) -> Option<tools::Loaded> {
    let tools::Full { sha, node: ran } = full;
    if !valid_id(session) || !valid_id(sha) || !(ran.is_empty() || valid_id(ran)) { return None; }
    let path = format!("/api/sessions/{session}/outputs/{sha}?on={ran}");
    let loaded = client.read(&path, Some(node), Timeout::Long).ok().and_then(|body| tools::Loaded::parse(body.bytes));
    client.release_large_response(256 << 10);
    loaded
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
        file: value["kind"] == "file",
    })
}

// Notices the thread leaves out: older gateways logged a reaped worker and a save failure, and a compaction has its own row.
fn silent(notice: &Value) -> bool {
    matches!(field(notice, "title"), "Chat history is not being saved" | "Context compacted")
        || field(notice, "description").starts_with("Its process ended before the turn finished")
}

fn content_text(content: &Value) -> String {
    let blocks = content.as_array().map_or(std::slice::from_ref(content), Vec::as_slice);
    blocks.iter().filter(|block| block["type"] == "text").filter_map(|block| block["text"].as_str()).collect()
}

// Agent errors arrive as JSON-RPC error objects; show their words, not the JSON.
fn notice_text(text: &str) -> String {
    if text.contains("waiting for a permission or question answer") {
        return "This message wasn't delivered because the agent was waiting for your answer. Send it again.".into();
    }
    let error: Value = serde_json::from_str(text).unwrap_or_default();
    let Some(message) = error["message"].as_str() else { return text.into() };
    match error["data"]["details"].as_str().or_else(|| error["data"]["error"].as_str()) {
        Some(detail) if detail != message => format!("{message}: {detail}"),
        _ => message.into(),
    }
}

/// A call that started a helper chat becomes that chat's card. Its target is "helper:" and the chat's ID; the session list knows how it is doing.
fn helper_chat(row: &mut Row) {
    let Some(tool) = row.tool().filter(|_| row.kind == Kind::Tool && row.subagent.is_empty() && row.status != "failed") else { return };
    let Some(call) = tool.mcp(&row.title).filter(|call| call.server == "agentpack") else { return };
    if call.tool != "run_helper" && (call.tool != "start_session" || call.args["top_level"] == true) { return; }
    // The result can also name the folder and the parent chat.
    let Some(id) = row.text.match_indices("session-").find_map(|(at, _)| {
        row.text[..at].trim_end_matches([' ', ':', '"', '\\']).strip_suffix("id")?.strip_suffix('"')?;
        row.text[at..].split(|c: char| !c.is_ascii_alphanumeric() && c != '-').next()
    }) else { return };
    let helper = Helper { title: field(&call.args, "name").into(), harness: field(&call.args, "agent").into(), idle: true, started: row.ts, ..Helper::default() };
    row.target = format!("helper:{id}");
    row.kind = Kind::Subagent;
    row.extra = Some(Box::new(Extra::Helper(helper)));
    row.text.clear();
}

fn update_row(row: &mut Row, payload: &Value, text: &str, ts: i64) {
    let words;
    let mut text = text;
    match row.kind {
        Kind::User => {
            row.recorded_files = crate::prompt::RecordedFiles::from_prompt(payload).map(Box::new);
            let from = &payload["from"];
            if !from.is_null() {
                let name = Some(field(from, "name")).filter(|name| !name.is_empty()).unwrap_or("another chat");
                let reply = from["kind"] == "reply";
                let label = match from["state"].as_str() {
                    _ if !reply => format!("Message from {name}"),
                    Some("input_required") => format!("Question from {name}"),
                    state => format!("Reply from {name} · {}", state.unwrap_or("completed")),
                };
                row.extra = Some(Box::new(Extra::Sender(Sender { label: label.into(), node: field(from, "node").into(), session: field(from, "session").into(), reply })));
            }
        }
        Kind::Tool => {
            if row.extra.is_none() { row.extra = Some(Box::new(Extra::Tool(tools::Tool::default()))); }
            if let Some(Extra::Tool(tool)) = row.extra.as_deref_mut() { tool.update(payload, ts); }
            // The card of the helper it started stands in for the call.
            if payload["content"].as_array().is_some_and(|content| content.iter().any(|block| block["type"] == "session" && !field(block, "sessionId").is_empty())) { row.hidden = true; }
            words = tools::output(payload);
            if !words.is_empty() { text = &words; }
            // An update that replaces the text also says whether that text is whole.
            let full = tools::Full::of(payload);
            if full.is_some() || !words.is_empty() {
                if let Some(Extra::Tool(tool)) = row.extra.as_deref_mut() { tool.full = full.map(Box::new); }
            }
        }
        Kind::Notice if !field(payload, "compactionId").is_empty() => {
            // A compaction shows only when it fails; its status names what the agent is doing.
            if let Some(status) = payload["status"].as_str() { row.status = status.into(); }
            row.title = match payload["error"].as_str() {
                Some(error) => format!("Context compaction failed: {error}"),
                None => String::new(),
            };
            row.hidden = row.title.is_empty();
            row.extra = Some(Box::new(Extra::Notice(Notice { code: "compaction".into(), trace: "".into() })));
            return;
        }
        Kind::Notice => {
            words = notice_text(text);
            text = &words;
            row.extra = Some(Box::new(Extra::Notice(Notice { code: field(payload, "code").into(), trace: field(payload, "trace_id").into() })));
        }
        Kind::Rich => {
            let cells = |value: &Value| value.as_array().into_iter().flatten().map(|cell| tools::plain(cell).into()).collect::<Vec<Box<str>>>();
            let columns = cells(&payload["table"]["columns"]);
            if !columns.is_empty() {
                let rows = payload["table"]["rows"].as_array().into_iter().flatten().map(cells).collect();
                row.extra = Some(Box::new(Extra::Table(Table { columns, rows })));
            }
        }
        // The call that started a helper is its card now; only the name it falls back to can change.
        Kind::Subagent => {
            if let Some(title) = payload["title"].as_str() { row.title = title.into(); }
            return;
        }
        _ => {}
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
    for (field_name, target) in [("title", &mut row.title), ("status", &mut row.status)] {
        if let Some(text) = payload[field_name].as_str() {
            target.clear();
            target.push_str(text);
        }
    }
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
        // Pictures a tool returned, such as a browser screenshot, named after the call.
        for file in content.iter().filter_map(|block| attachment(&block["content"])) {
            if !row.attachments.iter().any(|old| old.sha == file.sha) {
                row.attachments.push(Attachment { name: if row.title.is_empty() || file.name.as_ref() != "Attachment" { file.name } else { row.title.as_str().into() }, ..file });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_configuration_patches_carry_the_current_values_and_block_unavailable_choices() {
        use crate::{chat_config::Selection, store::ConfigKind};
        let mut conversation = Conversation::default();
        let payload = br#"{"seq":1,"kind":"agent_configuration","payload":{"configOptions":[{"id":"model","name":"Model","type":"select","category":"model","currentValue":"small","options":[{"value":"small","name":"Small"},{"value":"large","name":"Large"},{"value":"missing","name":"Needs sign-in","disabledReason":"No sign-in"}]}]}}"#;
        let patch = conversation.ingest(payload).unwrap().unwrap().patch;
        let Patch::Configuration(mut options) = patch else { panic!("expected chat configuration"); };
        let [model] = options.as_mut_slice() else { panic!("expected one model setting"); };
        assert!(Selection::from_option(model, 0, None).is_none());
        assert!(Selection::from_option(model, 2, None).is_none());
        let ConfigKind::Choice { choices, .. } = &model.kind else { panic!("expected model options") };
        assert_eq!(choices[2].disabled_reason.as_deref(), Some("No sign-in"));
        let selected = Selection::from_option(model, 1, None).unwrap();
        assert_eq!(serde_json::to_value(&selected).unwrap(), "large");
        selected.apply(model);
        assert!(Selection::from_option(model, 1, None).is_none());
        assert!(conversation.ingest(br#"{"seq":2,"kind":"config_option_update","payload":{"_subagent":"helper","configOptions":[]}}"#).unwrap().is_none());
        let patch = conversation.ingest(br#"{"seq":3,"kind":"config_option_update","payload":{"configOptions":[{"type":"boolean","id":"verbose","currentValue":false}]}}"#).unwrap().unwrap().patch;
        let Patch::Configuration(options) = patch else { panic!("expected replacement options"); };
        let [toggle] = options.as_slice() else { panic!("expected one toggle"); };
        assert_eq!(serde_json::to_value(Selection::from_option(toggle, 1, None).unwrap()).unwrap(), true);
        assert!(matches!(Selection::from_option(toggle, 0, Some(1)), Some(Selection::Toggle(false))));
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
                patch: Patch::Controls(_, ref rows),
                ..
            }) if rows.is_empty()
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
        let mut settled = Vec::new();
        let mut controls = |event: &[u8]| {
            let change = conversation.ingest(event).unwrap().unwrap();
            let Patch::Controls(controls, rows) = change.patch else {
                panic!("expected a controls patch")
            };
            settled.extend(rows.into_iter().filter(|(_, row)| row.kind == Kind::Permission).map(|(_, row)| row.text));
            controls
        };
        let queued = controls(br#"{"seq":1,"kind":"queued_prompt","payload":{"queueId":"queue-1","text":{"text":"Review"},"images":[{"name":"report.pdf"}]}}"#);
        assert_eq!(
            (&*queued.queue[0].id, queued.queue[0].files[0].as_ref()),
            ("queue-1", "report.pdf")
        );
        assert!(!queued.queue[0].from_agent);
        let replies = controls(br#"{"seq":2,"kind":"queued_prompt","payload":{"queueId":"reply-1","steer":true,"from":{"kind":"reply","name":"Helper"},"text":{"text":"Done"}}}"#);
        assert!(replies.queue[1].from_agent);
        controls(br#"{"seq":3,"kind":"dequeued_prompt","payload":{"queueId":"reply-1"}}"#);
        let permission = controls(br#"{"seq":4,"kind":"permission_request","payload":{"requestId":"req","_subagent":"sub-explore","tool":"Read","summary":"notes.md","options":[{"id":"allow","label":"Allow","kind":"allow_once"}]}}"#);
        assert_eq!(
            (
                &*permission.requests[0].id,
                &*permission.requests[0].options[0].id
            ),
            ("req", "allow")
        );
        assert_eq!(&*permission.requests[0].subagent, "sub-explore");
        let removed =
            controls(br#"{"seq":5,"kind":"dequeued_prompt","payload":{"queueId":"queue-1"}}"#);
        assert!(removed.queue.is_empty());
        assert_eq!(removed.requests.len(), 1);
        let resolved = controls(br#"{"seq":6,"kind":"permission_result","payload":{"requestId":"req","optionId":"allow"}}"#);
        assert!(resolved.requests.is_empty() && !resolved.unsaved);
        assert!(controls(br#"{"seq":7,"kind":"persistence","payload":{"failing":true}}"#).unsaved);
        assert_eq!(settled, ["Allowed: notes.md"], "an answered request leaves one line");
        assert!(conversation.rows().iter().any(|row| matches!(row.extra.as_deref(), Some(Extra::Helper(helper)) if !helper.needs_you)));
    }

    #[test]
    fn an_answered_form_shows_its_choices_not_json() {
        let mut chat = Conversation::default();
        let mut mirror = Vec::new();
        let answers = serde_json::json!({"question_0": "give", "question_0_custom": ""}).to_string();
        for event in [
            serde_json::json!({"seq": 1, "kind": "elicitation", "payload": {"elicitationId": "e", "prompt": "How?", "fields": [
                {"key": "question_0", "options": [{"label": "Give to agents", "value": "give"}]}, {"key": "question_0_custom", "title": "Other"}]}}),
            serde_json::json!({"seq": 2, "kind": "elicitation_result", "payload": {"elicitationId": "e", "value": answers}}),
        ] {
            if let Some(change) = chat.ingest(event.to_string().as_bytes()).unwrap() { change.apply(&mut mirror); }
        }
        assert!(chat.rows().iter().any(|row| row.kind == Kind::Elicitation && row.text == "Answered: Give to agents"),
            "{:?}", chat.rows().iter().map(|row| &row.text).collect::<Vec<_>>());
    }

    #[test]
    fn helpers_goals_and_turns_become_their_own_rows() {
        let mut chat = Conversation::default();
        let mut mirror = Vec::new();
        let mut seq = 0;
        let mut feed = |kind: &str, payload: Value| {
            seq += 1;
            let event = serde_json::json!({"seq": seq, "ts": 1000 * seq, "kind": kind, "payload": payload});
            if let Some(change) = chat.ingest(event.to_string().as_bytes()).unwrap() { change.apply(&mut mirror); }
        };
        feed("prompt", serde_json::json!({"text": {"text": "Go"}}));
        feed("tool_call", serde_json::json!({"toolCallId": "task-1", "title": "Review", "status": "in_progress", "rawInput": {"prompt": "Read the **patch**"}}));
        feed("tool_call", serde_json::json!({"toolCallId": "child", "title": "Read a.rs", "_subagent": "tool:task-1"}));
        feed("goal_update", serde_json::json!({"state": "active", "objective": "Ship it"}));
        feed("goal_update", serde_json::json!({"state": "met", "objective": "Ship it", "last_reason": "the agent finished", "turns": 1, "active_ms": 5000}));
        feed("goal_update", serde_json::json!({"state": "active", "objective": "Ship it", "turns": 1}));
        feed("tool_call", serde_json::json!({"toolCallId": "task-2", "title": "Check", "content": [{"type": "session", "sessionId": "child-2"}]}));
        feed("notice", serde_json::json!({"title": "Context compacted"}));
        feed("retry_status", serde_json::json!({"title": "Overloaded", "attempt": 1, "maxAttempts": 5}));
        feed("retry_status", serde_json::json!({"attempt": 2, "retryAt": 9}));
        feed("retry_status", serde_json::json!({"attempt": 1, "retryAt": 12000}));
        feed("goal_update", serde_json::json!({"state": "active", "objective": "Ship it", "turns": 2}));
        feed("agent_message_chunk", serde_json::json!({"text": {"text": "Done."}}));
        feed("turn_end", serde_json::json!({}));
        assert_eq!(chat.rows(), mirror);
        let Some(Extra::Helper(helper)) = mirror[1].extra.as_deref() else { panic!("the call became a card") };
        assert_eq!((mirror[1].kind, mirror[1].title.as_str(), mirror[1].text.as_str()), (Kind::Subagent, "Review", "Read the **patch**"));
        assert_eq!((helper.tools, helper.last_tool.as_ref(), helper.idle, helper.started, helper.end), (1, "Read a.rs", true, 2000, 14000));
        let goals: Vec<_> = mirror.iter().filter(|row| row.kind == Kind::Goal && !row.hidden).map(|row| row.title.as_str()).collect();
        assert_eq!(goals, ["Goal: Ship it"], "a quiet stop and its resume read as one pursuit");
        assert!(mirror.iter().all(|row| row.kind != Kind::Notice || row.hidden && row.extra.is_none()), "the reply ended the retry");
        assert!(mirror.iter().any(|row| row.kind == Kind::Tool && row.hidden), "a card stands in for the call it is linked to");
        assert_eq!(mirror.last().unwrap().extra.as_deref(), Some(&Extra::Turn(Turn { ms: 13000, tokens: 0, cents: 0 })));
    }

    #[test]
    fn a_call_that_starts_a_helper_chat_becomes_its_card() {
        let mut chat = Conversation::default();
        let mut seq = 0;
        let mut feed = |kind: &str, payload: Value| {
            seq += 1;
            chat.ingest(serde_json::json!({"seq": seq, "ts": seq, "kind": kind, "payload": payload}).to_string().as_bytes()).unwrap();
        };
        let result = serde_json::json!({"session": {"directory": "/worktrees/session-dir", "id": "session-h1", "parent_id": "session-p"}}).to_string();
        for (id, title, input) in [
            ("run", "mcp__agentpack__run_helper", serde_json::json!({"name": "Find the bug", "agent": "codex"})),
            ("top", "mcp__agentpack__start_session", serde_json::json!({"top_level": true})),
            ("list", "mcp__agentpack__list_sessions", serde_json::json!({})),
        ] {
            feed("tool_call", serde_json::json!({"toolCallId": id, "title": title, "status": "in_progress", "rawInput": input}));
            feed("tool_call_update", serde_json::json!({"toolCallId": id, "status": "completed", "rawOutput": result}));
        }
        let rows = chat.rows();
        assert_eq!(rows.iter().map(|row| row.kind).collect::<Vec<_>>(), [Kind::Subagent, Kind::Tool, Kind::Tool]);
        let Some(Extra::Helper(helper)) = rows[0].extra.as_deref() else { panic!("a card") };
        assert_eq!((rows[0].target.as_str(), helper.title.as_ref(), helper.harness.as_ref()), ("helper:session-h1", "Find the bug", "codex"));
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
            let mut paged = Vec::new();
            for change in Conversation::default().ingest_page(&[moving, settled]).unwrap() { change.apply(&mut paged); }
            assert_eq!(paged, transcript);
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

#[test]
fn prepared_prompt_keeps_its_delivery_patch_and_queue_id() {
    let mut chat = Conversation::default();
    let id = "a".repeat(32);
    let queue_id = "b".repeat(32);
    for (seq, attributes, prepared, steered) in [
        (1, serde_json::json!({}), Some(id.as_str()), false),
        (2, serde_json::json!({"steered":true}), None, true),
        (3, serde_json::json!({"_subagent":"helper"}), None, false),
    ] {
        let mut payload = serde_json::json!({"text":"fixture","preparedTurnId":id,"queueId":queue_id});
        payload.as_object_mut().unwrap().extend(attributes.as_object().unwrap().clone());
        let change = chat.ingest_event(&serde_json::json!({"seq":seq,"kind":"prompt","payload":payload})).unwrap().unwrap();
        if seq == 1 {
            assert!(matches!(change.patch, Patch::Insert(row) if row.queue_id == Some([0xbb; 16])));
        }
        let row = chat.rows().iter().find(|row| row.id == seq && row.kind == Kind::User).unwrap();
        assert_eq!(row.prepared_turn.as_deref(), prepared);
        assert_eq!(row.steered, steered);
    }
}
