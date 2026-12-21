use crate::store::{Chat, ChatItem, Gateway, SessionRow, Store};
use ap_thread::Thread;
use serde_json::Value;

const CHATS: [(&str, &str); 3] = [
    (
        "Conversation tools",
        include_str!("../../../testdata/acp/full.jsonl"),
    ),
    (
        "Rich messages",
        concat!(
            include_str!("../../../testdata/acp/rich.jsonl"),
            r#"{"seq":7,"ts":2007,"kind":"prompt","payload":{"text":"Fixture prompt"}}
{"seq":8,"ts":2008,"kind":"tool_call","payload":{"toolCallId":"fixture-diff","title":"Fixture edit","status":"completed","content":[{"type":"diff","path":"fixture.rs","oldText":"before","newText":"after"}]}}
{"seq":9,"ts":2009,"kind":"plan","payload":{"entries":[{"content":"Fixture step","status":"completed"}]}}
{"seq":10,"ts":2010,"kind":"subagent_update","payload":{"sessionId":"fixture-helper","title":"Fixture helper","state":{"state":"finished"}}}
{"seq":11,"ts":2011,"kind":"tool_call","payload":{"toolCallId":"fixture-mcp","title":"mcp.fixture.list","status":"completed"}}
{"seq":12,"ts":2012,"kind":"tool_call","payload":{"toolCallId":"script-cell-fixture","title":"execute","status":"completed"}}
{"seq":13,"ts":2013,"kind":"session_card","payload":{"title":"Related chat","sessionId":"session-fixture-00"}}
{"seq":14,"ts":2014,"kind":"notice","payload":{"title":"Fixture notice"}}
{"seq":15,"ts":2015,"kind":"turn_end","payload":{"stopReason":"end_turn"}}
"#,
        ),
    ),
    (
        "Helper threads",
        include_str!("../../../testdata/acp/subagents.jsonl"),
    ),
];

pub fn store() -> Store {
    let gateways: Vec<Gateway> = [
        ("fixture-desk", "Desk Mac", true, true),
        ("fixture-build", "Build Mac", true, false),
        ("fixture-linux", "Linux", false, false),
    ]
    .into_iter()
    .map(|(id, name, online, main)| Gateway {
        id: id.into(),
        name: name.into(),
        online,
        main,
        ..Gateway::default()
    })
    .collect();
    let projects = ["agentpack", "notes", "tools", "site"];
    let mut sessions: Vec<SessionRow> = (0..30)
        .map(|index| {
            let gateway = &gateways[index % gateways.len()];
            let project = projects[index % projects.len()];
            SessionRow {
                id: format!("session-fixture-{index:02}").into(),
                node_id: gateway.id.clone(),
                name: CHATS.get(index).map_or_else(
                    || format!("Session {}", index + 1).into(),
                    |(name, _)| (*name).into(),
                ),
                directory: format!("/projects/{project}").into(),
                project_key: project.into(),
                harness: ["claude", "codex", "grok"][index % 3].into(),
                mode: "default".into(),
                transport: if index >= 5 && index % 5 == 0 {
                    "terminal"
                } else {
                    "acp"
                }
                .into(),
                conversation_state: ["idle", "working", "needs_you"][index % 3].into(),
                running: index % 4 != 3,
                reachable: gateway.online,
                ..SessionRow::default()
            }
        })
        .collect();
    let chats = CHATS
        .iter()
        .zip(&mut sessions)
        .map(|((_, log), session)| {
            let mut thread = Thread::default();
            // The reducer tracks turn and permission state; the log owns the transcript.
            let mut items: Vec<ChatItem> = Vec::new();
            let mut tools = std::collections::BTreeMap::new();
            for line in log.lines() {
                let event: Value = serde_json::from_str(line).expect("valid embedded ACP fixture");
                thread.apply(&event);
                let payload = &event["payload"];
                let mut row = ChatItem {
                    seq: event["seq"].as_u64().expect("fixture sequence"),
                    ts: event["ts"].as_i64().expect("fixture timestamp"),
                    kind: event["kind"].as_str().expect("fixture event kind").into(),
                    text: ["text", "title", "markdown", "summary", "prompt", "content"]
                        .iter()
                        .find_map(|key| payload[*key].as_str().or(payload[*key]["text"].as_str()))
                        .map(Box::from),
                    subagent: payload["_subagent"].as_str().map(Box::from),
                    status: payload["status"].as_str().map(Box::from),
                    detail: payload["output"]
                        .as_str()
                        .or(payload["rawOutput"].as_str())
                        .or(payload["rawOutput"]["output"].as_str())
                        .or(payload["description"].as_str())
                        .map(Box::from),
                    target: payload["sessionId"].as_str().map(Box::from),
                };
                if let Some(id) = payload["toolCallId"]
                    .as_str()
                    .filter(|_| matches!(row.kind.as_ref(), "tool_call" | "tool_call_update"))
                {
                    if let Some(&index) = tools.get(id) {
                        let previous: &mut ChatItem = &mut items[index];
                        if row.status.is_some() {
                            previous.status = row.status;
                        }
                        if previous.text.is_none() {
                            previous.text = row.text;
                        }
                        if row.detail.is_some() {
                            previous.detail = row.detail;
                        }
                        continue;
                    }
                    tools.insert(id.to_owned(), items.len());
                    row.kind =
                        if id.starts_with("script-cell-") || row.text.as_deref() == Some("execute")
                        {
                            "script"
                        } else if payload["content"].as_array().is_some_and(|blocks| {
                            blocks.iter().any(|block| block["type"] == "diff")
                        }) {
                            "diff"
                        } else if row.text.as_deref().is_some_and(|text| {
                            text.starts_with("mcp.") || text.starts_with("mcp__")
                        }) {
                            "mcp"
                        } else {
                            "tool_call"
                        }
                        .into();
                }
                if row.kind.as_ref() == "plan" {
                    row.text = payload["entries"].as_array().map(|entries| {
                        entries
                            .iter()
                            .filter_map(|entry| entry["content"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                            .into_boxed_str()
                    });
                }
                if row.kind.as_ref() == "subagent_update" {
                    if let Some(previous) = items
                        .iter_mut()
                        .find(|item| item.kind == row.kind && item.target == row.target)
                    {
                        previous.status = payload["state"]["state"].as_str().map(Box::from);
                        continue;
                    }
                }
                items.push(row);
            }
            session.conversation_state = thread.state.status().into();
            Chat {
                session_id: session.id.clone(),
                items,
                working: thread.state.working,
                needs_you: thread.state.needs_you,
            }
        })
        .collect();
    Store {
        gateways,
        sessions,
        chats,
        ..Store::default()
    }
}

pub fn push_started_session(store: &mut crate::store::Store, directory: &str) {
    use crate::store::SessionRow;
    let node = store
        .gateways
        .first()
        .map(|gateway| gateway.id.clone())
        .unwrap_or_else(|| "fixture-desk".into());
    let index = store.sessions.len();
    store.sessions.push(SessionRow {
        id: format!("session-started-{index}").into_boxed_str(),
        node_id: node,
        name: "Started chat".into(),
        directory: directory.into(),
        project_key: "agentpack".into(),
        harness: "claude".into(),
        mode: "default".into(),
        transport: "acp".into(),
        conversation_state: "idle".into(),
        running: true,
        reachable: true,
        ..SessionRow::default()
    });
}

pub fn store_with_session_rows(target: usize) -> crate::store::Store {
    let mut store = store();
    let template = store.sessions.clone();
    while store.sessions.len() < target {
        let index = store.sessions.len();
        let seed = &template[index % template.len()];
        store.sessions.push(SessionRow {
            id: format!("session-bulk-{index:04}").into_boxed_str(),
            ..seed.clone()
        });
    }
    store
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    #[test]
    fn fixtures_cover_sessions_and_populate_recorded_chats() {
        let store = super::store();
        assert_eq!(store.gateways.len(), 3);
        assert_eq!(store.sessions.len(), 30);
        assert_eq!(
            store
                .sessions
                .iter()
                .map(|row| row.project_key.as_ref())
                .collect::<BTreeSet<_>>()
                .len(),
            4
        );
        assert_eq!(
            store
                .sessions
                .iter()
                .map(|row| row.node_id.as_ref())
                .collect::<BTreeSet<_>>()
                .len(),
            3
        );
        assert_eq!(store.chats.len(), 3);
        for (chat, session) in store.chats.iter().zip(&store.sessions) {
            assert_eq!(chat.session_id, session.id);
            assert!(chat.items.iter().any(|item| item.text.is_some()));
            assert!(chat.items.windows(2).all(|pair| pair[0].seq < pair[1].seq));
            assert_eq!(
                chat.needs_you,
                session.conversation_state.as_ref() == "needs_you"
            );
        }
    }

    #[test]
    fn started_session_row_appears() {
        let mut store = super::store();
        let before = store.sessions.len();
        super::push_started_session(&mut store, "/tmp/agentpack-contract");
        assert_eq!(store.sessions.len(), before + 1);
    }
}
