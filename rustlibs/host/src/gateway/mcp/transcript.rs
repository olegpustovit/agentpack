// A chat's log entries as the typed transcript items agents read (network.TranscriptItem and
// network.Transcript in internal/network/chat_tools.go).
use serde_json::{json, Map, Value};

// TranscriptItems and transcriptBudget bound one page.
const ITEMS: usize = 200;
const BUDGET: usize = 256 << 10;
const DECISIONS: [&str; 4] = ["allow_once", "allow_always", "reject_once", "reject_always"];
// acp.ScriptCallPrefix: a code mode cell's own tool row.
const SCRIPT_CALL: &str = "script-cell-";

pub(super) struct Item {
    seq: i64,
    kind: &'static str,
    text: String,
    id: String,
    status: String,
    images: Vec<Value>,
    options: Vec<Value>,
    subagent: String,
}

impl Item {
    pub(super) fn json(&self) -> Value {
        let mut out = Map::new();
        out.insert("seq".into(), self.seq.into());
        out.insert("kind".into(), self.kind.into());
        for (key, value) in [
            ("text", &self.text),
            ("id", &self.id),
            ("status", &self.status),
        ] {
            if !value.is_empty() {
                out.insert(key.into(), value.as_str().into());
            }
        }
        for (key, value) in [("images", &self.images), ("options", &self.options)] {
            if !value.is_empty() {
                out.insert(key.into(), value.clone().into());
            }
        }
        if !self.subagent.is_empty() {
            out.insert("subagent".into(), self.subagent.as_str().into());
        }
        Value::Object(out)
    }

    pub(super) fn kind(&self) -> &'static str {
        self.kind
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn subagent(&self) -> &str {
        &self.subagent
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn image(value: &Value) -> Option<Value> {
    let blob = text(value, "blob");
    if blob.is_empty() {
        return None;
    }
    let mut image = json!({"blob": blob});
    if !text(value, "name").is_empty() {
        image["name"] = text(value, "name").into();
    }
    Some(image)
}

// TranscriptItem: one log entry as an item, if agents read that kind.
pub(super) fn item(entry: &Value) -> Option<Item> {
    let body = &entry["payload"];
    let mut item = Item {
        seq: entry["seq"].as_i64().unwrap_or_default(),
        kind: "",
        text: String::new(),
        id: String::new(),
        status: String::new(),
        images: Vec::new(),
        options: Vec::new(),
        subagent: text(body, "_subagent").to_owned(),
    };
    let answer = |value: &str| {
        if body["cancelled"] == true {
            "cancelled".to_owned()
        } else {
            value.to_owned()
        }
    };
    let message = body["text"]["text"].as_str().unwrap_or_default().to_owned();
    match entry["kind"].as_str().unwrap_or_default() {
        "prompt" | "user_message_chunk" => (item.kind, item.text) = ("prompt", message),
        "agent_message_chunk" => (item.kind, item.text) = ("message", message),
        "agent_thought_chunk" => (item.kind, item.text) = ("thought", message),
        "tool_call" | "tool_call_update" => {
            let id = text(body, "toolCallId");
            if id.starts_with(SCRIPT_CALL) {
                return None; // The harness's MCP row already appears in the agent-facing transcript.
            }
            (item.kind, item.id, item.text, item.status) = (
                "tool",
                id.into(),
                text(body, "title").into(),
                text(body, "status").into(),
            );
        }
        "permission_request" => {
            (item.kind, item.id, item.text) = (
                "permission",
                text(body, "requestId").into(),
                text(body, "summary").into(),
            );
            for option in body["options"].as_array().into_iter().flatten() {
                let mut out = json!({"id": text(option, "id"), "label": text(option, "label")});
                if DECISIONS.contains(&text(option, "kind")) {
                    out["decision"] = text(option, "kind").into();
                }
                item.options.push(out);
            }
        }
        "permission_result" => {
            (item.kind, item.id, item.text) = (
                "permission_result",
                text(body, "requestId").into(),
                answer(text(body, "optionId")),
            )
        }
        "elicitation" => {
            (item.kind, item.id, item.text) = (
                "question",
                text(body, "elicitationId").into(),
                text(body, "prompt").into(),
            );
            let mut choices: Vec<&str> = body["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let url = text(body, "url");
            if !url.is_empty() {
                // A URL request: the person opens it, then answers done or decline.
                let prompt = text(body, "prompt");
                item.text = format!("{} {url}", prompt.strip_suffix(url).unwrap_or(prompt))
                    .trim()
                    .to_owned();
                choices = vec!["done", "decline"];
            }
            item.options = choices
                .into_iter()
                .map(|c| json!({"id": c, "label": c}))
                .collect();
        }
        "elicitation_result" => {
            (item.kind, item.id, item.text) = (
                "answer",
                text(body, "elicitationId").into(),
                answer(text(body, "value")),
            )
        }
        "turn_end" => (item.kind, item.text) = ("turn_end", text(body, "stopReason").into()),
        "notice" => {
            (item.kind, item.text) = (
                "notice",
                format!("{}\n{}", text(body, "title"), text(body, "description"))
                    .trim()
                    .to_owned(),
            )
        }
        "rich_block" => {
            (item.kind, item.text) = (
                "card",
                format!("{}\n{}", text(body, "title"), text(body, "markdown"))
                    .trim()
                    .to_owned(),
            )
        }
        "agent_exit" => item.kind = "exit",
        _ => return None,
    }
    item.images.extend(image(&body["image"]));
    for each in body["images"].as_array().into_iter().flatten() {
        if text(each, "kind") != "file" {
            item.images.extend(image(each));
        }
    }
    Some(item)
}

// Transcript merges chunks and tool updates into items, up to a page; the cursor is the last
// sequence consumed when the page filled.
pub(super) fn transcript(entries: &[Value]) -> (Vec<Item>, String) {
    let mut items: Vec<Item> = Vec::new();
    let mut tools = std::collections::HashMap::new();
    let mut size = 0;
    for (i, entry) in entries.iter().enumerate() {
        if size > BUDGET || items.len() == ITEMS {
            return (
                items,
                entries[i - 1]["seq"]
                    .as_i64()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
        let Some(item) = item(entry) else { continue };
        size += item.text.len()
            + item
                .images
                .iter()
                .map(|i| text(i, "blob").len() + text(i, "name").len() + 32)
                .sum::<usize>();
        if item.kind == "tool" {
            if let Some(&index) = tools.get(&item.id) {
                let tool: &mut Item = &mut items[index];
                if !item.status.is_empty() {
                    tool.status = item.status;
                }
                if !item.text.is_empty() {
                    tool.text = item.text;
                }
                continue;
            }
        }
        let chunk = matches!(item.kind, "message" | "thought");
        if let Some(last) = items
            .last_mut()
            .filter(|last| chunk && last.kind == item.kind && last.subagent == item.subagent)
        {
            last.text += &item.text;
            last.images.extend(item.images);
            last.seq = item.seq;
            continue;
        }
        if item.kind == "tool" && !item.id.is_empty() {
            tools.insert(item.id.clone(), items.len());
        }
        items.push(item);
    }
    (items, String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_chunks_and_tool_updates() {
        let entries: Vec<Value> = [
            json!({"seq": 1, "kind": "prompt", "payload": {"text": {"text": "hi"}, "images": [{"blob": "sha256:a", "kind": "image"}, {"blob": "f", "kind": "file"}]}}),
            json!({"seq": 2, "kind": "agent_message_chunk", "payload": {"text": {"text": "a"}}}),
            json!({"seq": 3, "kind": "agent_message_chunk", "payload": {"text": {"text": "b"}}}),
            json!({"seq": 4, "kind": "tool_call", "payload": {"toolCallId": "t", "title": "Run", "status": "pending"}}),
            json!({"seq": 5, "kind": "tool_call_update", "payload": {"toolCallId": "t", "status": "completed"}}),
            json!({"seq": 6, "kind": "tool_call", "payload": {"toolCallId": "script-cell-1"}}),
            json!({"seq": 7, "kind": "elicitation", "payload": {"elicitationId": "e", "prompt": "Open https://x", "url": "https://x"}}),
            json!({"seq": 8, "kind": "permission_result", "payload": {"requestId": "r", "optionId": "allow", "cancelled": true}}),
            json!({"seq": 9, "kind": "unknown"}),
        ]
        .into();
        let (items, next) = transcript(&entries);
        let got: Vec<Value> = items.iter().map(Item::json).collect();
        assert_eq!(next, "");
        assert_eq!(
            Value::from(got),
            json!([
                {"seq": 1, "kind": "prompt", "text": "hi", "images": [{"blob": "sha256:a"}]},
                {"seq": 3, "kind": "message", "text": "ab"},
                {"seq": 4, "kind": "tool", "text": "Run", "id": "t", "status": "completed"},
                {"seq": 7, "kind": "question", "text": "Open https://x", "id": "e", "options": [{"id": "done", "label": "done"}, {"id": "decline", "label": "decline"}]},
                {"seq": 8, "kind": "permission_result", "text": "cancelled", "id": "r"},
            ])
        );
    }
}
