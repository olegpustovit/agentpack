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
        include_str!("../../../testdata/acp/rich.jsonl"),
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
            let items = log
                .lines()
                .map(|line| {
                    let event: Value =
                        serde_json::from_str(line).expect("valid embedded ACP fixture");
                    thread.apply(&event);
                    let payload = &event["payload"];
                    ChatItem {
                        seq: event["seq"].as_u64().expect("fixture sequence"),
                        ts: event["ts"].as_i64().expect("fixture timestamp"),
                        kind: event["kind"].as_str().expect("fixture event kind").into(),
                        text: ["text", "markdown", "title", "summary", "prompt", "content"]
                            .iter()
                            .find_map(|key| payload[*key].as_str())
                            .map(Box::from),
                        subagent: payload["_subagent"].as_str().map(Box::from),
                    }
                })
                .collect();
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
            name: seed.name.clone(),
            node_id: seed.node_id.clone(),
            directory: seed.directory.clone(),
            project_key: seed.project_key.clone(),
            harness: seed.harness.clone(),
            mode: seed.mode.clone(),
            transport: seed.transport.clone(),
            conversation_state: seed.conversation_state.clone(),
            running: seed.running,
            reachable: seed.reachable,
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
