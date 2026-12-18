use super::request::text;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Read},
};

pub(super) const EVENT_LIMIT: usize = 16 << 20;
const REPLY_LIMIT: usize = 32 << 20;

pub(super) type Event = (String, Value, usize);

pub(super) trait Events: Send {
    fn next_event(&mut self) -> Result<Option<Event>, String>;
}

pub(super) fn http_events(input: impl BufRead + Send + 'static) -> Box<dyn Events> {
    Box::new(HttpEvents(input))
}

struct HttpEvents<R>(R);

impl<R: BufRead + Send> Events for HttpEvents<R> {
    fn next_event(&mut self) -> Result<Option<Event>, String> {
        let mut line = Vec::new();
        let mut data = Vec::new();
        let mut kind = String::new();
        let mut bytes = 0;
        loop {
            line.clear();
            let read = self
                .0
                .by_ref()
                .take((EVENT_LIMIT + 1 - bytes) as u64)
                .read_until(b'\n', &mut line)
                .map_err(|_| "read upstream events")?;
            bytes += read;
            if bytes > EVENT_LIMIT {
                return Err("upstream event exceeds size limit".into());
            }
            let value = line.strip_suffix(b"\n").unwrap_or(&line);
            let value = value.strip_suffix(b"\r").unwrap_or(value);
            if value.is_empty() {
                if !data.is_empty() {
                    data.pop();
                    if data == b"[DONE]" {
                        return Ok(None);
                    }
                    if let Ok(value) = serde_json::from_slice::<Value>(&data) {
                        return Ok(Some((kind, value, data.len())));
                    }
                    data.clear();
                }
                if read == 0 {
                    return Ok(None);
                }
                bytes = 0;
                kind.clear();
                continue;
            }
            if let Some(value) = value.strip_prefix(b"data:") {
                data.extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
                data.push(b'\n');
            }
            if let Some(value) = value.strip_prefix(b"event:") {
                kind =
                    String::from_utf8_lossy(value.strip_prefix(b" ").unwrap_or(value)).into_owned();
            }
        }
    }
}

struct Block {
    index: u64,
    kind: &'static str,
    call_id: String,
    name: String,
    data: String,
    sent: bool,
}

pub(super) struct Reply {
    id: String,
    model: String,
    started: bool,
    streaming: bool,
    blocks: BTreeMap<u64, Block>,
    collected: BTreeMap<u64, Value>,
    indices: BTreeMap<String, u64>,
    next_index: u64,
    searches: u64,
    bytes: usize,
    saw_tool: bool,
    stop_reason: Option<&'static str>,
    usage: Value,
}

impl Reply {
    pub(super) fn new(id: String, model: String, streaming: bool) -> Self {
        Self {
            id,
            model,
            streaming,
            started: false,
            blocks: BTreeMap::new(),
            collected: BTreeMap::new(),
            indices: BTreeMap::new(),
            next_index: 0,
            searches: 0,
            bytes: 0,
            saw_tool: false,
            stop_reason: None,
            usage: Value::Null,
        }
    }

    pub(super) fn event(
        &mut self,
        kind: &str,
        data: Value,
        output: &mut Vec<u8>,
    ) -> Result<(), String> {
        let kind = data["type"]
            .as_str()
            .filter(|kind| !kind.is_empty())
            .unwrap_or(kind);
        let index = data["output_index"].as_u64().unwrap_or_default();
        let item = &data["item"];
        match kind {
            "codex.rate_limits" if data["rate_limits"]["limit_reached"] == true => {
                return Err("rate limit reached".into());
            }
            "response.failed" | "response.error" | "error" => {
                let message = data["response"]["error"]["message"]
                    .as_str()
                    .or_else(|| data["error"]["message"].as_str())
                    .unwrap_or("Upstream error");
                return Err(message.into());
            }
            "response.output_item.added" => {
                let kind = match text(&item["type"]) {
                    "message" => "text",
                    "function_call" => "tool_use",
                    _ => return Ok(()),
                };
                if self.blocks.len() >= 4096 || self.blocks.contains_key(&index) {
                    return Err("invalid upstream output blocks".into());
                }
                let block = Block {
                    index: self.next_index,
                    kind,
                    call_id: text(&item["call_id"]).into(),
                    name: text(&item["name"]).into(),
                    data: String::new(),
                    sent: false,
                };
                self.next_index += 1;
                if kind == "text" {
                    if let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) {
                        self.indices.insert(id.into(), index);
                    }
                } else {
                    self.saw_tool = true;
                }
                if self.streaming {
                    self.start(output)?;
                    let value = if kind == "text" {
                        json!({"type":"text","text":""})
                    } else {
                        json!({"type":"tool_use","id":block.call_id,"name":block.name,"input":{}})
                    };
                    frame(
                        output,
                        "content_block_start",
                        json!({"type":"content_block_start","index": block.index,"content_block":value}),
                    )?;
                }
                self.blocks.insert(index, block);
            }
            "response.output_text.delta" | "response.function_call_arguments.delta" => {
                let id = data["output_index"]
                    .as_u64()
                    .or_else(|| self.indices.get(text(&data["item_id"])).copied());
                let index = if kind == "response.output_text.delta" {
                    id
                } else {
                    Some(index)
                };
                let Some(block) = index.and_then(|index| self.blocks.get_mut(&index)) else {
                    return Ok(());
                };
                let delta = text(&data["delta"]);
                if delta.is_empty() {
                    return Ok(());
                }
                let is_text = kind == "response.output_text.delta";
                if is_text != (block.kind == "text") {
                    return Ok(());
                }
                self.bytes = self.bytes.saturating_add(delta.len());
                if self.bytes > REPLY_LIMIT {
                    return Err("upstream reply exceeds size limit".into());
                }
                if !self.streaming || !is_text {
                    block.data.push_str(delta);
                }
                if self.streaming && (is_text || block.name != "Read") {
                    let delta = if is_text {
                        json!({"type":"text_delta","text":delta})
                    } else {
                        json!({"type":"input_json_delta","partial_json":delta})
                    };
                    frame(
                        output,
                        "content_block_delta",
                        json!({"type":"content_block_delta","index":block.index,"delta":delta}),
                    )?;
                    block.sent = true;
                }
            }
            "response.function_call_arguments.done" => {
                if let Some(block) = self
                    .blocks
                    .get_mut(&index)
                    .filter(|block| block.data.is_empty())
                {
                    block.data = text(&data["arguments"]).into();
                }
            }
            "response.output_item.done" => {
                if item["type"] == "web_search_call" {
                    self.next_index += 2;
                    self.searches += 1;
                    return Ok(());
                }
                let Some(block) = self.blocks.remove(&index) else {
                    return Ok(());
                };
                if block.kind == "text" {
                    if !self.streaming && !block.data.is_empty() {
                        self.collected
                            .insert(block.index, json!({"type":"text","text":block.data}));
                    }
                } else {
                    let args = item["arguments"]
                        .as_str()
                        .filter(|args| !args.is_empty())
                        .unwrap_or(&block.data);
                    let args = sanitize_args(&block.name, args);
                    if self.streaming {
                        if !args.is_empty() && (block.name == "Read" || !block.sent) {
                            frame(
                                output,
                                "content_block_delta",
                                json!({"type":"content_block_delta","index":block.index,"delta":{"type":"input_json_delta","partial_json":args}}),
                            )?;
                        }
                    } else {
                        let args = if args.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_str(&args).unwrap_or_else(|_| json!({"_raw":args}))
                        };
                        self.collected.insert(block.index, json!({"type":"tool_use","id":block.call_id,"name":block.name,"input":args}));
                    }
                }
                if self.streaming {
                    frame(
                        output,
                        "content_block_stop",
                        json!({"type":"content_block_stop","index":block.index}),
                    )?;
                }
            }
            "response.completed" | "response.incomplete" | "response.done" => {
                let response = &data["response"];
                let incomplete = kind == "response.incomplete"
                    || !response["incomplete_details"]["reason"].is_null()
                    || response["status"] == "incomplete";
                self.stop_reason = Some(if incomplete {
                    "max_tokens"
                } else if self.saw_tool {
                    "tool_use"
                } else {
                    "end_turn"
                });
                self.usage = response["usage"].clone();
            }
            _ => (),
        }
        Ok(())
    }

    fn start(&mut self, output: &mut Vec<u8>) -> Result<(), String> {
        if !self.started {
            self.started = true;
            frame(
                output,
                "message_start",
                json!({"type":"message_start","message":self.message(None, vec![], usage(&Value::Null, 0))}),
            )?;
            frame(output, "ping", json!({"type":"ping"}))?;
        }
        Ok(())
    }

    fn reason(&self) -> Result<&'static str, String> {
        let reason = self
            .stop_reason
            .ok_or("upstream stream ended without a terminal response event")?;
        if !self.blocks.is_empty() {
            return Err("upstream stream ended with open output blocks".into());
        }
        Ok(reason)
    }

    fn message(&self, reason: Option<&str>, content: Vec<Value>, usage: Value) -> Value {
        json!({"id":self.id,"type":"message","role":"assistant","model":self.model,"content":content,"stop_reason":reason,"stop_sequence":null,"usage":usage})
    }

    pub(super) fn collect(mut self, input: &mut dyn Events) -> Result<Value, String> {
        while let Some((kind, data, _)) = input.next_event()? {
            self.event(&kind, data, &mut Vec::new())?;
        }
        let reason = self.reason()?;
        let values = std::mem::take(&mut self.collected).into_values().collect();
        Ok(self.message(Some(reason), values, usage(&self.usage, self.searches)))
    }

    fn finish(&mut self, output: &mut Vec<u8>) -> Result<(), String> {
        let reason = self.reason()?;
        self.start(output)?;
        frame(
            output,
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":reason,"stop_sequence":null},"usage":usage(&self.usage,self.searches)}),
        )?;
        frame(output, "message_stop", json!({"type":"message_stop"}))?;
        output.extend_from_slice(b"data: [DONE]\n\n");
        Ok(())
    }
}

fn frame(output: &mut Vec<u8>, kind: &str, data: Value) -> Result<(), String> {
    use std::io::Write;
    writeln!(
        output,
        "event: {kind}\ndata: {}\n",
        crate::pm::go_json_escapes(&data.to_string())
    )
    .map_err(|error| error.to_string())
}

fn usage(value: &Value, searches: u64) -> Value {
    let input = value["input_tokens"].as_u64().unwrap_or_default();
    let cached = value["input_tokens_details"]["cached_tokens"]
        .as_u64()
        .unwrap_or_default()
        .min(input);
    let mut usage = json!({"input_tokens":input-cached,"output_tokens":value["output_tokens"].as_u64().unwrap_or_default(),"cache_creation_input_tokens":0,"cache_read_input_tokens":cached});
    if searches != 0 {
        usage["server_tool_use"] = json!({"web_search_requests":searches});
    }
    usage
}

fn sanitize_args(name: &str, args: &str) -> String {
    if name == "Read" {
        if let Ok(mut object) = serde_json::from_str::<serde_json::Map<String, Value>>(args) {
            if object
                .get("pages")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                object.remove("pages");
                return crate::pm::go_json_escapes(&Value::Object(object).to_string());
            }
        }
    }
    args.into()
}

pub(super) struct Stream {
    reply: Reply,
    events: Box<dyn Events>,
    pending: Vec<u8>,
    offset: usize,
    done: bool,
}

impl Stream {
    pub(super) fn new(reply: Reply, events: Box<dyn Events>) -> Self {
        Self {
            reply,
            events,
            pending: Vec::new(),
            offset: 0,
            done: false,
        }
    }

    pub(super) fn prime(&mut self) -> Result<(), String> {
        while self.pending.is_empty() && !self.done {
            if let Some((kind, data, _)) = self.events.next_event()? {
                self.reply.event(&kind, data, &mut self.pending)?;
            } else {
                self.done = true;
                self.reply.finish(&mut self.pending)?;
            }
        }
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if self.offset == self.pending.len() {
            self.offset = 0;
            self.pending.clear();
            if let Err(message) = self.prime() {
                super::record_failure();
                self.done = true;
                frame(
                    &mut self.pending,
                    "error",
                    super::error("api_error", &message),
                )
                .map_err(io::Error::other)?;
            }
        }
        let count = bytes.len().min(self.pending.len() - self.offset);
        bytes[..count].copy_from_slice(&self.pending[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}
