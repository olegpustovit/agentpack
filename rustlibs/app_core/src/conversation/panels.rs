use super::{valid_id, Conversation, Row};
use crate::client::{Client, Error, ErrorKind, MAX_RESPONSE, Options, Timeout, trace};
use crate::review::{self, DiffBlock, DiffFile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use ureq::http::Method;

#[derive(Default)]
pub struct Details {
    /// Tokens of messages, tools and the rest, estimated.
    pub parts: Option<[u64; 3]>,
    pub files: Vec<DiffFile>,
}

pub struct Earlier {
    pub rows: Vec<Row>,
    pub before: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Goal {
    pub objective: Box<str>,
    pub checks: Box<str>,
    pub limits: GoalLimits,
    pub state: Box<str>,
    pub last_reason: Box<str>,
    pub turns: i64,
    /// Milliseconds before the current stretch, which began at resumed_at.
    pub active_ms: i64,
    pub resumed_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct GoalLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<i64>,
}

impl Client {
    pub fn conversation_details(
        &mut self,
        node: &str,
        id: &str,
        project: &str,
        review_history: bool,
    ) -> Result<Details, Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let endpoint = format!("/api/sessions/{id}/conversation");
        let mut pages = Vec::new();
        let mut before = None;
        loop {
            let page = self.history_page(&endpoint, node, before, None, Timeout::Minute)?;
            let mut events = page.events;
            if before.is_some() {
                // Older pages contribute turn boundaries and diffs. The latest page supplies inspector context.
                events.retain_mut(|event| {
                    if event["kind"] == "user_message_chunk" {
                        *event = serde_json::json!({"kind":"user_message_chunk"});
                        true
                    } else if parent_prompt(event) {
                        *event = serde_json::json!({"kind":"prompt"});
                        true
                    } else if let Some(content) = event["payload"]["content"].as_array_mut() {
                        content.retain(|block| block["type"] == "diff");
                        !content.is_empty()
                    } else {
                        false
                    }
                });
            }
            pages.push(events);
            let Some(cursor) = page.before.filter(|_| review_history) else { break; };
            before = Some(cursor);
        }
        let events: Vec<_> = pages.into_iter().rev().flatten().collect();
        Ok(details(&events, project))
    }

    pub fn conversation_file(&mut self, node: &str, id: &str, path: &str) -> Result<Box<str>, Error> {
        if !valid_id(id) || !crate::markdown::valid_text_file(path) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let path = crate::readers::project::encode(path);
        let body = self.read(&format!("/api/sessions/{id}/conversation/file?path={path}"), Some(node), Timeout::Default)?;
        let text = std::str::from_utf8(body.bytes).ok().filter(|text| text.len() <= 2 << 20)
            .ok_or(Error { kind: ErrorKind::InvalidResponse, trace: body.trace })?;
        Ok(text.into())
    }

    pub fn earlier_conversation(
        &mut self,
        node: &str,
        id: &str,
        before: u64,
    ) -> Result<Earlier, Error> {
        if !valid_id(id) || before <= 1 {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let page = self.turn_page(&format!("/api/sessions/{id}/conversation"), node, Some(before))?;
        let mut conversation = Conversation::default();
        for event in page.events {
            conversation.ingest_event(&event).map_err(|kind| Error { kind, trace: page.trace.clone() })?;
        }
        Ok(Earlier { rows: conversation.rows, before: page.before })
    }

    pub(super) fn turn_page(&mut self, path: &str, node: &str, before: Option<u64>) -> Result<HistoryPage, Error> {
        let mut page = self.history_page(path, node, before, None, Timeout::Long)?;
        if page.before.is_none() || !begins_inside_turn(&page.events) {
            return Ok(page);
        }
        let mut prefixes = Vec::new();
        let mut remaining = HISTORY_PREFIX_BYTES;
        // Bound the lookback on old or unreachable peers and on unusually large turns.
        for _ in 0..8 {
            let Some(cursor) = page.before else { break };
            let Ok(mut prefix) = self.history_page(path, node, Some(cursor), None, Timeout::Default) else { break };
            let Some(budget) = remaining.checked_sub(prefix.bytes) else { break };
            if prefix.events.is_empty() { break; }
            remaining = budget;
            let prompt = prefix.events.iter().rposition(parent_prompt);
            page.before = prefix.before;
            if let Some(first) = prompt {
                if first != 0 {
                    page.before = prefix.events[first]["seq"].as_u64();
                    prefix.events.drain(..first);
                }
            }
            prefixes.push(prefix.events);
            if prompt.is_some() { break; }
        }
        if !prefixes.is_empty() {
            page.events = prefixes.into_iter().rev().flatten().chain(page.events).collect();
        }
        Ok(page)
    }

    pub(super) fn history_page(&mut self, path: &str, node: &str, before: Option<u64>, since: Option<u64>, timeout: Timeout) -> Result<HistoryPage, Error> {
        if self.auth() != crate::auth::Auth::SignedIn {
            return Err(ErrorKind::SignedOut.into());
        }
        let query = before.map(|seq| format!("{path}?before={seq}"))
            .or_else(|| since.map(|seq| format!("{path}?since={seq}")));
        let mut response = self.open(Method::GET, query.as_deref().unwrap_or(path), None, Options {
            node: Some(node), timeout: Some(timeout.duration()), ..Options::default()
        })?;
        let trace = trace(&response);
        let truncated = response.headers().get("X-Agentpack-Truncated").is_some_and(|value| value == "true");
        let invalid = || Error { kind: ErrorKind::InvalidResponse, trace: trace.clone() };
        let mut reader = BufReader::new(response.body_mut().as_reader().take(MAX_RESPONSE + 1));
        let mut bytes = 0;
        let mut line = Vec::new();
        let mut events = Vec::new();
        let mut first = None;
        let mut previous = 0;
        loop {
            line.clear();
            let count = reader.read_until(b'\n', &mut line).map_err(|_| Error { kind: ErrorKind::Unreachable, trace: trace.clone() })?;
            if count == 0 { break; }
            bytes += count;
            if bytes as u64 > MAX_RESPONSE { return Err(invalid()); }
            if line == b"\n" { continue; }
            let event: Value = serde_json::from_slice(&line).map_err(|_| invalid())?;
            let seq = event["seq"].as_u64()
                .filter(|&seq| seq > previous && before.is_none_or(|limit| seq < limit))
                .ok_or_else(invalid)?;
            // The first event proves the missed range exceeds the response window.
            if first.is_none() && truncated && since.is_some_and(|through| seq > through.saturating_add(1)) {
                return Ok(HistoryPage { events, before: Some(seq), trace, bytes });
            }
            first.get_or_insert(seq);
            previous = seq;
            events.push(event);
        }
        Ok(HistoryPage {
            events, before: first.filter(|&seq| truncated && seq > 1), trace, bytes,
        })
    }
}

const HISTORY_PREFIX_BYTES: usize = 8 << 20;

pub(super) struct HistoryPage {
    pub events: Vec<Value>,
    pub before: Option<u64>,
    pub trace: Option<Box<str>>,
    bytes: usize,
}

fn parent_prompt(event: &Value) -> bool {
    event["kind"] == "prompt" && event["payload"]["steered"] != true && event["payload"]["_subagent"].is_null()
}

fn begins_inside_turn(events: &[Value]) -> bool {
    events.iter().take_while(|event| !parent_prompt(event)).any(|event| {
        matches!(event["kind"].as_str().unwrap_or_default(),
            "prompt" | "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk"
            | "tool_call" | "tool_call_update" | "subagent_update" | "turn_end" | "agent_exit"
            | "permission_request" | "permission_result" | "elicitation" | "elicitation_result"
            | "plan" | "plan_update" | "plan_removed" | "rich_block")
    })
}

fn details(events: &[Value], project: &str) -> Details {
    let mut details = Details::default();
    let mut used = None;
    let mut diffs = Vec::new();
    let mut repeated = HashSet::new();
    let mut turn = 0;
    let mut echo = false;
    for event in events {
        let payload = &event["payload"];
        // Turns count as the worker's revert counts them: an agent's echo of a prompt starts none.
        let kind = event["kind"].as_str().unwrap_or_default();
        if kind == "prompt" || kind == "user_message_chunk" && !echo { turn += 1; }
        echo = matches!(kind, "prompt" | "user_message_chunk");
        if !payload["_subagent"].is_null() {
            continue;
        }
        match kind {
            "usage_update" => {
                if let Some((_, amount, _)) = crate::context::usage(payload) { used = Some(amount); }
            }
            _ => {}
        }
        for block in payload["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "diff")
        {
            let path = block["path"].as_str().unwrap_or_default();
            let before = block["oldText"].as_str().unwrap_or_default();
            let after = block["newText"].as_str().unwrap_or_default();
            if block["newTextFromInput"] == true
                || payload["toolCallId"]
                    .as_str()
                    .is_some_and(|id| !repeated.insert((id, path, before, after)))
            {
                continue;
            }
            diffs.push(DiffBlock {
                path,
                before,
                after,
                turn,
                row: event["seq"].as_u64().unwrap_or_default(),
            });
        }
    }
    if let Some(used) = used {
        details.parts = Some(crate::context::parts(events, used));
    }
    details.files = review::files(&diffs, project);
    details
}

#[cfg(test)]
#[test]
fn recorded_usage_and_diff_feed_the_panels() {
    use serde_json::json;
    let details = details(
        &[
            json!({"seq":1,"kind":"prompt","payload":{"text":"hi"}}),
            json!({"seq":2,"kind":"plan","payload":{"entries":[{"content":"Update tests"}]}}),
            json!({"seq":3,"kind":"usage_update","payload":{"used":40,"size":100,"cost":{"currency":"USD","amount":0.25}}}),
            json!({"seq":4,"kind":"tool_call","payload":{"toolCallId":"edit","content":[{"type":"diff","path":"/project/test.rs","oldText":"old\n","newText":"new\n"}]}}),
            json!({"seq":5,"kind":"tool_call_update","payload":{"toolCallId":"edit","content":[{"type":"diff","path":"/project/test.rs","oldText":"old\n","newText":"new\n"}]}}),
        ],
        "/project",
    );
    assert_eq!(details.parts, Some([1, 0, 39]));
    assert_eq!(details.files[0].name.as_ref(), "test.rs");
    assert_eq!(details.files[0].lines.len(), 2);
    assert_eq!(details.files[0].lines[1].text.as_ref(), "+ new");
}

#[cfg(test)]
#[test]
fn older_pages_use_the_peer_cursor_and_keep_only_history_rows() {
    use crate::{auth::TokenStorage, gateway::Gateway};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(
        &format!("http://{}", socket.local_addr().unwrap()),
        "",
        "history-fixture",
    )
    .unwrap();
    let peer = std::thread::spawn(move || {
        let notice =
            r#"{"seq":8,"kind":"notice","payload":{"code":"auth_required","harness":"claude"}}"#;
        let prompt = r#"{"seq":9,"kind":"prompt","payload":{"text":"Earlier prompt"}}"#;
        let initial = r#"{"seq":1,"kind":"prompt","payload":{"text":"First prompt"}}"#;
        let text = r#"{"seq":10,"kind":"agent_message_chunk","payload":{"text":"Hello"}}"#;
        let chunk = r#"{"seq":11,"kind":"agent_message_chunk","payload":{"text":" world"}}"#;
        let tool = r#"{"seq":12,"kind":"tool_call","payload":{"title":"Read notes","toolCallId":"notes","status":"in_progress"}}"#;
        let done = r#"{"seq":13,"kind":"tool_call_update","payload":{"toolCallId":"notes","status":"completed"}}"#;
        for (cursor, body, truncated) in [
            (Some(12), format!("{notice}\n{prompt}\n"), true),
            (Some(8), format!("{initial}\n"), false),
            (Some(14), format!("{done}\n"), true),
            (Some(13), format!("{chunk}\n{tool}\n"), true),
            (Some(11), format!("{notice}\n{prompt}\n{text}\n"), true),
            (None, format!("{chunk}\n{tool}\n{done}\n"), true),
            (Some(11), format!("{initial}\n{prompt}\n{text}\n"), false),
        ] {
            let (mut wire, _) = socket.accept().unwrap();
            wire.set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&mut wire);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                line.trim_end(),
                cursor.map_or_else(|| "GET /api/sessions/chat/conversation?node=peer HTTP/1.1".to_owned(),
                    |cursor| format!("GET /api/sessions/chat/conversation?before={cursor}&node=peer HTTP/1.1"))
            );
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            write!(wire, "HTTP/1.1 200 OK\r\nConnection: close\r\nX-Agentpack-Truncated: {truncated}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let mut client = Client::new(
        gateway,
        TokenStorage {
            load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            save: |_, _| Ok(()),
        },
    )
    .unwrap();
    let older = client.earlier_conversation("peer", "chat", 12).unwrap();
    assert_eq!(older.before, Some(8));
    assert_eq!(older.rows.len(), 1);
    assert_eq!(older.rows[0].id, 9);
    let first = client.earlier_conversation("peer", "chat", 8).unwrap();
    assert_eq!(first.before, None);
    assert_eq!(first.rows[0].id, 1);
    let merged = client.earlier_conversation("peer", "chat", 14).unwrap();
    assert_eq!(merged.before, Some(9));
    assert_eq!(merged.rows.len(), 3);
    assert_eq!(merged.rows[1].id, 10);
    assert_eq!(merged.rows[1].text, "Hello world");
    assert_eq!(merged.rows[2].id, 12);
    assert_eq!(merged.rows[2].title, "Read notes");
    assert_eq!(merged.rows[2].status, "completed");
    let tail = client.turn_page("/api/sessions/chat/conversation", "peer", None).unwrap();
    assert_eq!(tail.before, Some(9));
    let mut rebuilt = Conversation::default();
    for event in tail.events { rebuilt.ingest_event(&event).unwrap(); }
    assert_eq!(rebuilt.rows, merged.rows);
    peer.join().unwrap();
}
