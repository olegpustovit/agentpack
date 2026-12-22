use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

// Keep the checkpoint compatible with ThreadReducer. Only outstanding questions
// survive a fold, never a copy of the transcript or arguments to background work.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub state: State,
    wait_keys: Vec<String>,
    wait_tools: BTreeMap<String, String>,
    working_tools: BTreeMap<String, bool>,
    turn_task: String,
    pub in_turn: bool,
    after_prompt: bool,
    #[serde(skip)]
    pub settle: Settle,
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub working: bool,
    pub needs_you: bool,
    pub waiting: Vec<Value>,
    pub items: Vec<Value>,
    context_tokens: i64,
    context_limit: i64,
    cost_usd: f64,
    plan_kind: String,
}
impl State {
    pub fn status(&self) -> &'static str {
        if self.needs_you {
            "needs_you"
        } else if self.working {
            "working"
        } else {
            "idle"
        }
    }
}
// Antigravity can stream a background wake-up with no prompt RPC to end the turn.
#[derive(Clone, Default)]
pub struct Settle {
    delay: Duration,
    last: &'static str,
    awaiting_quiet: bool,
    deadline: Option<(Instant, &'static str)>,
}

impl Settle {
    pub fn enable(&mut self, delay: Duration) {
        self.delay = delay;
        if self.awaiting_quiet {
            self.observe("usage_update", false);
        }
    }

    fn observe(&mut self, kind: &str, in_turn: bool) {
        self.last = match kind {
            "agent_message_chunk" => "message",
            "agent_thought_chunk" => "thought",
            "usage_update" if !in_turn && !self.last.is_empty() => {
                self.awaiting_quiet = true;
                if self.delay.is_zero() {
                    return;
                }
                let quiet = if self.last == "thought" {
                    (self.delay * 8).max(Duration::from_secs(15))
                } else {
                    self.delay
                };
                self.deadline = Some((Instant::now() + quiet, "end_turn"));
                return;
            }
            "prompt" | "turn_end" | "agent_exit" | "tool_call" | "tool_call_update"
            | "permission_request" | "permission_result" | "elicitation" | "elicitation_result" => {
                ""
            }
            _ => return,
        };
        self.awaiting_quiet = false;
        self.deadline = None;
    }
    pub fn cancel(&mut self) {
        if !self.delay.is_zero() {
            self.deadline = Some((Instant::now() + self.delay, "cancelled"));
        }
    }
    pub fn due(&self, now: Instant) -> Option<&'static str> {
        self.deadline
            .filter(|(deadline, _)| now >= *deadline)
            .map(|(_, reason)| reason)
    }
}

impl Thread {
    fn working(&mut self, active: bool) {
        self.state.working = active;
        self.working_tools.clear();
    }
    /// Observe an agent text or thought delta without constructing a JSON event.
    pub fn agent_chunk(&mut self, thought: bool, parent: bool) {
        self.after_prompt = false;
        if parent {
            self.settle.observe(if thought { "agent_thought_chunk" } else { "agent_message_chunk" }, self.in_turn);
            if !self.state.needs_you {
                self.working(true);
            }
        }
        self.state.needs_you = !self.state.items.is_empty();
    }

    pub fn apply(&mut self, e: &Value) {
        let kind = field(e, "kind");
        let p = &e["payload"];
        if matches!(kind, "agent_message_chunk" | "agent_thought_chunk") {
            self.agent_chunk(kind == "agent_thought_chunk", field(p, "_subagent").is_empty());
            return;
        }
        if kind == "user_message_chunk" && self.after_prompt {
            return;
        }
        self.after_prompt = kind == "prompt";
        let parent = field(p, "_subagent").is_empty();
        let active = parent && !self.state.needs_you;
        if parent && !(kind == "prompt" && p["steered"] == true) {
            self.settle.observe(kind, self.in_turn);
        }
        match kind {
            "prompt" if p["steered"] != true => {
                self.in_turn = true;
                self.working(true);
            }
            "tool_call" | "tool_call_update" if parent => {
                let id = field(p, "toolCallId");
                if p["_codeModeRefused"] == true {
                    if self.working_tools.remove(id).is_some() {
                        self.state.working = !self.working_tools.is_empty();
                    }
                } else {
                    if kind == "tool_call" && active {
                        if id.is_empty() {
                            self.working(true);
                        } else if !self.state.working || !self.working_tools.is_empty() {
                            self.working_tools.insert(id.into(), true);
                            self.state.working = true;
                        }
                    }
                    if self.working_tools.contains_key(id)
                        && matches!(field(p, "status"), "completed" | "failed")
                    {
                        self.working(true);
                    }
                }
            }
            "permission_request" | "elicitation" => {
                let (name, key) = if kind == "elicitation" {
                    ("elicitation", "elicitationId")
                } else {
                    ("permission", "requestId")
                };
                if !field(p, key).is_empty() && p["inactive"] != true && p["resolved"] != true {
                    self.state.items.push(json!({"kind":name,"data":p}));
                }
            }
            "permission_result" | "elicitation_result" => {
                let key = if kind == "permission_result" {
                    "requestId"
                } else {
                    "elicitationId"
                };
                if let Some(i) = self
                    .state
                    .items
                    .iter()
                    .rposition(|v| !p[key].is_null() && v["data"][key] == p[key])
                {
                    self.state.items.remove(i);
                }
            }
            "turn_end" | "agent_exit" => {
                self.working(false);
                self.in_turn = false;
                if kind == "agent_exit" {
                    self.state.items.clear();
                } else if matches!(field(p, "stopReason"), "error" | "cancelled") {
                    self.state
                        .items
                        .retain(|v| !field(&v["data"], "agentElicitationId").is_empty());
                }
            }
            "session_info_update" if parent && !self.in_turn => {
                match field(&p["_meta"]["codex"]["threadStatus"], "type") {
                    "active" => self.working(active),
                    "idle" => self.working(false),
                    _ => {}
                }
            }
            "plan" => {
                if let Some(items) = p["entries"].as_array() {
                    if let Some(item) = items
                        .iter()
                        .find(|i| i["status"] == "in_progress")
                        .or_else(|| items.iter().find(|i| i["status"] == "pending"))
                        .or(items.last())
                    {
                        self.state.plan_kind = field(item, "content").trim().into();
                    }
                }
            }
            "usage_update" => {
                if !self.in_turn && parent && p["_meta"].get("_claude/origin").is_some() {
                    self.working(false);
                }
                if let Some(used) = ["used", "contextTokens"]
                    .iter()
                    .find_map(|k| p[*k].as_i64().filter(|x| *x > 0))
                {
                    self.state.context_tokens = used;
                }
                if let Some(size) = p["size"].as_i64().or(p["contextLimit"].as_i64()) {
                    self.state.context_limit = size;
                }
                if p["cost"].is_object() {
                    self.state.cost_usd = if p["cost"]["currency"] == "USD" {
                        p["cost"]["amount"].as_f64().unwrap_or_default()
                    } else {
                        0.
                    };
                } else if let Some(cost) = p["costUsd"].as_f64() {
                    self.state.cost_usd = cost;
                }
            }
            _ => {}
        }
        self.state.needs_you = !self.state.items.is_empty();
        if parent {
            self.background(kind, p, e["ts"].as_i64().unwrap_or_default());
        }
    }
    fn close(&mut self, index: usize) {
        self.wait_keys.remove(index);
        self.state.waiting.remove(index);
    }
    fn wait(&mut self, key: String, item: Value) {
        if let Some(i) = self.wait_keys.iter().position(|k| k == &key) {
            if item.is_null() {
                self.close(i);
            } else {
                self.state.waiting[i] = item;
            }
        } else if !item.is_null() {
            self.wait_keys.push(key);
            self.state.waiting.push(item);
        }
    }
    fn clear_wake(&mut self, by: i64) {
        if let Some(i) = self
            .state
            .waiting
            .iter()
            .position(|w| w["kind"] == "wake" && w["until"].as_i64().unwrap_or_default() <= by)
        {
            self.close(i);
        }
    }
    fn background(&mut self, kind: &str, p: &Value, ts: i64) {
        let task = field(p, "asyncTaskId");
        match kind {
            "async_task_spawned" if !task.is_empty() => {
                let name = field(p, "taskType").to_ascii_lowercase();
                if name == "turn" {
                    self.turn_task = task.into();
                    self.working(!self.state.needs_you);
                    self.clear_wake(ts.saturating_add(180000));
                    return;
                }
                let kind = if name.contains("monitor") {
                    "monitor"
                } else if name.contains("agent") {
                    "agent"
                } else if ["bash", "shell", "terminal", "exec"]
                    .iter()
                    .any(|k| name.contains(k))
                {
                    "shell"
                } else {
                    "task"
                };
                self.wait(format!("task:{task}"), json!({"kind":kind}));
            }
            "async_task_state_update"
                if matches!(field(p, "state"), "completed" | "failed" | "stopped") =>
            {
                if task == self.turn_task {
                    self.turn_task.clear();
                    self.working(false);
                } else {
                    self.wait(format!("task:{task}"), Value::Null);
                }
            }
            "tool_call" | "tool_call_update" => {
                let id = field(p, "toolCallId");
                if id.is_empty() {
                    return;
                }
                let mut name = field(&p["_meta"]["claudeCode"], "toolName");
                if name.is_empty() {
                    name = field(p, "title");
                }
                let lower = name.to_ascii_lowercase();
                let ask = ["ask", "send_message"].iter().any(|tool| {
                    (name == *tool && !field(p, "_cell").is_empty())
                        || lower.contains("agentpack")
                            && lower.strip_suffix(tool).is_some_and(|s| {
                                ["__", ".", "/", ": "].iter().any(|sep| s.ends_with(sep))
                            })
                });
                if ask || name == "ScheduleWakeup" {
                    self.wait_tools.insert(
                        id.into(),
                        if ask {
                            "agentpack: send_message".into()
                        } else {
                            name.into()
                        },
                    );
                }
                let key = format!("tool:{id}");
                let input = &p["rawInput"];
                if p["status"] == "failed" {
                    self.wait(key, Value::Null);
                    self.wait_tools.remove(id);
                    return;
                }
                if let Some(name) = self.wait_tools.get(id) {
                    if name == "ScheduleWakeup" {
                        let delay = input["delaySeconds"].as_f64().unwrap_or_default();
                        if input["stop"] == true {
                            self.clear_wake(i64::MAX);
                        } else if delay > 0. {
                            self.clear_wake(i64::MAX);
                            self.wait(key,json!({"kind":"wake","until":ts.saturating_add((delay*1000.) as i64).saturating_add(120000)}));
                        }
                    } else if !field(input, "session_id").is_empty() {
                        self.wait(key,json!({"kind":"reply","peer":input["session_id"],"until":ts.saturating_add(86400000)}));
                    }
                }
                if p["status"] == "completed" {
                    self.wait_tools.remove(id);
                }
            }
            "prompt" | "queued_prompt" if p["from"]["kind"] == "reply" => {
                if let Some(i) = self
                    .state
                    .waiting
                    .iter()
                    .position(|w| w["kind"] == "reply" && w["peer"] == p["from"]["session"])
                {
                    self.close(i);
                }
            }
            "agent_exit" => {
                self.turn_task.clear();
                self.wait_tools.clear();
                self.wait_keys.clear();
                self.state.waiting.clear();
            }
            _ => {}
        }
    }
}

#[test]
fn go_reducer_fixtures() -> Result<(), Box<dyn std::error::Error>> {
    use std::{ffi::OsStr, fs, path::Path};

    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/acp"));
    for file in fs::read_dir(root)? {
        let path = file?.path();
        if path.extension() != Some(OsStr::new("jsonl")) {
            continue;
        }
        let expected: Vec<Value> =
            serde_json::from_slice(&fs::read(path.with_extension("reduced.json"))?)?;
        let mut thread = Thread::default();
        let lines = fs::read_to_string(&path)?;
        assert_eq!(expected.len(), lines.lines().count());
        for (line, mut want) in lines.lines().zip(expected) {
            let e: Value = serde_json::from_str(line)?;
            thread.apply(&e);
            let s = &thread.state;
            let mut got = json!({"seq":e["seq"],"working":s.working,"needs_you":s.needs_you});
            // TestReducedTraces keeps aliased Go slices. Later deletions zero early waits.
            // Check live items here as TestThreadReducerWaitingFromRecordedLogs does.
            if path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("background-")
            {
                let seq = e["seq"].as_i64().unwrap();
                let mut live = Vec::new();
                if path.ends_with("background-claude.jsonl") {
                    if (13..104).contains(&seq) {
                        live.push(json!({"kind":"shell"}));
                    }
                    if (24..91).contains(&seq) {
                        live.push(json!({"kind":"monitor"}));
                    }
                    if (28..108).contains(&seq) {
                        live.push(json!({"kind":"wake","until":if seq<44{1795360186105_i64}else{1795361300181}}));
                    }
                } else if (21..29).contains(&seq) {
                    live.push(json!({"kind":"shell"}));
                }
                assert_eq!(s.waiting, live, "{} {seq}", path.display());
                want.as_object_mut().unwrap().remove("waiting");
            } else if !s.waiting.is_empty() {
                got["waiting"] = json!(s.waiting);
            }
            if s.context_tokens != 0 {
                got["context_tokens"] = json!(s.context_tokens);
            }
            if s.context_limit != 0 {
                got["context_limit"] = json!(s.context_limit);
            }
            if s.cost_usd != 0. {
                got["cost_usd"] = json!(s.cost_usd);
            }
            assert_eq!(got, want, "{}", path.display());
        }
    }
    Ok(())
}

#[test]
fn unprompted_usage_waits_for_quiet_parent() {
    let mut t = Thread::default();
    t.settle.enable(Duration::from_secs(2));
    let later = |seconds| Instant::now() + Duration::from_secs(seconds);
    let event = |kind| json!({"kind":kind,"payload":{}});
    for kind in ["prompt", "agent_message_chunk", "usage_update"] {
        t.apply(&event(kind));
    }
    assert_eq!(t.settle.due(later(20)), None);
    for kind in ["turn_end", "agent_thought_chunk", "usage_update"] {
        t.apply(&event(kind));
    }
    assert_eq!(t.settle.due(later(15)), None);
    assert_eq!(t.settle.due(later(17)), Some("end_turn"));
    t.apply(&event("tool_call"));
    assert_eq!(t.settle.due(later(20)), None);
    for kind in ["agent_message_chunk", "usage_update"] {
        t.apply(&event(kind));
    }
    t.apply(&json!({"kind":"tool_call","payload":{"_subagent":"child"}}));
    assert_eq!(t.settle.due(later(3)), Some("end_turn"));
    t.settle.cancel();
    assert_eq!(t.settle.due(later(3)), Some("cancelled"));
}
