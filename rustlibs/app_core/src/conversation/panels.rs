use super::{valid_id, Conversation, Row};
use crate::client::{Client, Error, ErrorKind, Timeout};
use crate::review::{self, DiffBlock, DiffFile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Default)]
pub struct Details {
    pub context: Option<Box<str>>,
    pub context_detail: Option<Box<str>>,
    pub cost: Option<Box<str>>,
    pub plan: Option<Box<str>>,
    pub files: Vec<DiffFile>,
}

pub struct Earlier {
    pub rows: Vec<Row>,
    pub before: Option<u64>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Goal {
    pub objective: Box<str>,
    pub checks: Box<str>,
    pub limits: GoalLimits,
    pub state: Box<str>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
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
    ) -> Result<Details, Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = self.read(
            &format!("/api/sessions/{id}/conversation"),
            Some(node),
            Timeout::Minute,
        )?;
        let events: Vec<Value> = body
            .bytes
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(serde_json::from_slice)
            .collect::<Result<_, _>>()
            .map_err(|_| Error {
                kind: ErrorKind::InvalidResponse,
                trace: body.trace,
            })?;
        Ok(details(&events, project))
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
        let body = self.read(
            &format!("/api/sessions/{id}/conversation?before={before}"),
            Some(node),
            Timeout::Minute,
        )?;
        let mut conversation = Conversation::default();
        let mut first = None;
        for line in body
            .bytes
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let trace = || Error {
                kind: ErrorKind::InvalidResponse,
                trace: body.trace.clone(),
            };
            let event: Value = serde_json::from_slice(line).map_err(|_| trace())?;
            let seq = event["seq"]
                .as_u64()
                .filter(|&seq| seq > conversation.through && seq < before)
                .ok_or_else(trace)?;
            first.get_or_insert(seq);
            let _ = conversation.ingest_event(&event).map_err(|kind| Error {
                kind,
                trace: body.trace.clone(),
            })?;
        }
        Ok(Earlier {
            rows: conversation.rows,
            before: first.filter(|&seq| body.truncated && seq > 1),
        })
    }
}

fn details(events: &[Value], project: &str) -> Details {
    let mut details = Details::default();
    let mut used = None;
    let mut diffs = Vec::new();
    let mut repeated = HashSet::new();
    let mut turn = 0;
    for event in events {
        let payload = &event["payload"];
        if !payload["_subagent"].is_null() {
            continue;
        }
        if payload["cost"]["currency"] == "USD" {
            if let Some(cost) = payload["cost"]["amount"].as_f64() {
                details.cost = Some(format!("{}{:0.2}", '$', cost).into());
            }
        }
        match event["kind"].as_str().unwrap_or_default() {
            "prompt" if payload["steered"] != true => turn += 1,
            "usage_update" => {
                if let (Some(amount), Some(size)) =
                    (payload["used"].as_f64(), payload["size"].as_f64())
                {
                    if size > 0.0 {
                        let percentage = (amount / size).clamp(0.0, 1.0) * 100.0;
                        details.context = Some(format!("{percentage:.0}% context").into());
                        used = Some(amount as u64);
                    }
                }
            }
            "plan" | "plan_update" => {
                let lines = payload["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| entry["content"].as_str())
                    .collect::<Vec<_>>();
                details.plan = (!lines.is_empty()).then(|| lines.join("\n").into());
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
        let [messages, tools, unattributed] = crate::context::parts(events, used);
        details.context_detail =
            Some(format!("Messages {messages} · Tools {tools} · Other {unattributed}").into());
    }
    details.files = review::files(&diffs, project);
    details
}

#[cfg(test)]
#[test]
fn recorded_usage_plan_and_diff_feed_the_panels() {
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
    assert_eq!(details.context.as_deref(), Some("40% context"));
    assert_eq!(details.cost.as_deref(), Some("$0.25"));
    assert_eq!(details.plan.as_deref(), Some("Update tests"));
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
        for (cursor, body, truncated) in [
            (12, format!("{notice}\n{prompt}\n"), true),
            (8, format!("{initial}\n"), false),
        ] {
            let (mut wire, _) = socket.accept().unwrap();
            wire.set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&mut wire);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                line.trim_end(),
                format!("GET /api/sessions/chat/conversation?before={cursor}&node=peer HTTP/1.1")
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
    peer.join().unwrap();
}
