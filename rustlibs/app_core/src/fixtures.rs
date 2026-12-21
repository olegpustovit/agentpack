use crate::review::{self, DiffBlock};
use crate::store::{
    Chat, ChatItem, ConfigChoice, ConfigKind, ConfigRole, ConfigSetting, Gateway, SessionRow, Store,
};
use crate::store::{Request, RequestField, RequestFieldKind, RequestKind, RequestOption};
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
            let mut commands = Vec::new();
            let mut diffs = Vec::new();
            let mut turn = 0;
            let mut move_step = None;
            let mut config = Vec::new();
            let mut context = None;
            let mut context_fraction = None;
            let mut used_tokens = None;
            let mut cost = None;
            let mut agent_session_id = None;
            let mut auth_required = None;
            let mut after_prompt = false;
            let events: Vec<Value> = log
                .lines()
                .map(|line| serde_json::from_str(line).expect("valid embedded ACP fixture"))
                .collect();
            for event in &events {
                thread.apply(event);
                let payload = &event["payload"];
                let kind = event["kind"].as_str().expect("fixture event kind");
                let prompt = kind == "prompt";
                if std::mem::replace(&mut after_prompt, prompt) && kind == "user_message_chunk" {
                    continue;
                }
                match kind {
                    "prompt" if payload["_subagent"].is_null() && payload["steered"] != true => {
                        turn += 1
                    }
                    "notice" if observe_move(&mut move_step, payload) => continue,
                    "notice" if payload["code"] == "auth_required" => {
                        auth_required = Some(Request {
                            id: session.harness.clone(),
                            kind: RequestKind::SignIn,
                            title: "Sign in again to continue this chat.".into(),
                            detail: None,
                            fields: Vec::new(),
                            options: Vec::new(),
                        })
                    }
                    "agent_message_chunk" | "tool_call" => auth_required = None,
                    _ => {}
                }
                for block in payload["content"].as_array().into_iter().flatten() {
                    if block["type"] == "diff" && block["newTextFromInput"] != true {
                        diffs.push(DiffBlock {
                            path: block["path"].as_str().unwrap_or_default(),
                            before: block["oldText"].as_str().unwrap_or_default(),
                            after: block["newText"].as_str().unwrap_or_default(),
                            turn,
                            row: event["seq"].as_u64().expect("fixture sequence"),
                        });
                    }
                }
                if payload["_subagent"].is_null() {
                    if let Some(id) = payload["agentSessionId"].as_str() {
                        agent_session_id = Some(id.into());
                    }
                    if payload["cost"]["currency"] == "USD" {
                        cost = payload["cost"]["amount"]
                            .as_f64()
                            .map(|amount| format!("${amount:.2}").into_boxed_str());
                    }
                    match event["kind"].as_str().unwrap_or_default() {
                        "available_commands_update" => {
                            commands = payload["availableCommands"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|row| row["name"].as_str())
                                .map(|name| format!("/{name}").into_boxed_str())
                                .collect()
                        }
                        "config_option_update" => {
                            config = config_settings(&payload["configOptions"])
                        }
                        "usage_update"
                            if let (Some(used), Some(limit)) =
                                (payload["used"].as_f64(), payload["size"].as_f64())
                                && limit > 0.0 =>
                        {
                            let fraction = (used / limit).clamp(0.0, 1.0);
                            context =
                                Some(format!("{:.0}% context", fraction * 100.0).into_boxed_str());
                            context_fraction = Some(fraction as f32);
                            used_tokens = Some(used.max(0.0) as u64);
                        }
                        _ => {}
                    }
                }
                let mut row = ChatItem {
                    seq: event["seq"].as_u64().expect("fixture sequence"),
                    ts: event["ts"].as_i64().expect("fixture timestamp"),
                    kind: kind.into(),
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
                    let key = (payload["_subagent"].as_str(), id);
                    if let Some(&index) = tools.get(&key) {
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
                    tools.insert(key, items.len());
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
                if project_goal(&mut items, &mut row, payload) {
                    items.push(row);
                }
            }
            session.conversation_state = if session.name.as_ref() == "Rich messages" {
                "archived"
            } else {
                thread.state.status()
            }
            .into();
            let diffs = review::files(&diffs, &session.directory);
            Chat {
                session_id: session.id.clone(),
                items,
                working: thread.state.working,
                needs_you: thread.state.needs_you,
                steering: session.harness.as_ref() == "codex",
                commands,
                file_hints: diffs.iter().map(|file| file.path.clone()).collect(),
                config,
                context,
                context_fraction,
                context_detail: used_tokens.map(|used| {
                    let [messages, tools, unattributed] = crate::context::parts(&events, used);
                    format!("Estimated tokens · {messages} messages · {tools} tool activity · {unattributed} unattributed").into_boxed_str()
                }),
                cost,
                agent_session_id,
                requests: auth_required
                    .into_iter()
                    .chain(thread.state.items.iter().filter_map(request))
                    .collect(),
                diffs,
                move_step,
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

fn project_goal(items: &mut Vec<ChatItem>, row: &mut ChatItem, payload: &Value) -> bool {
    match row.kind.as_ref() {
        "prompt" if payload["goal"] == true => false,
        "goal_update" => {
            row.text = payload["objective"].as_str().map(Box::from);
            row.status = payload["state"].as_str().map(Box::from);
            if row.status.as_deref() == Some("active")
                && items.last().is_some_and(|last| {
                    last.kind.as_ref() == "goal_update"
                        && last.text == row.text
                        && last.status.as_deref() == Some("met")
                        && last.subagent == row.subagent
                })
            {
                items.pop();
                return false;
            }
            true
        }
        _ => true,
    }
}

fn observe_move(step: &mut Option<Box<str>>, notice: &Value) -> bool {
    match notice["code"].as_str() {
        Some("moving") => {
            let title = notice["title"].as_str().unwrap_or("Moving");
            *step = Some(title.trim_end_matches('…').into());
            return true;
        }
        Some("moved" | "move_failed") => *step = None,
        _ => {}
    }
    false
}

fn request(item: &Value) -> Option<Request> {
    let data = &item["data"];
    let permission = item["kind"] == "permission";
    let id = data[if permission {
        "requestId"
    } else {
        "elicitationId"
    }]
    .as_str()?;
    let options = if permission {
        data["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let id = option["id"].as_str().or(option["optionId"].as_str())?;
                let mut label = option["label"]
                    .as_str()
                    .or(option["name"].as_str())
                    .unwrap_or(id);
                let kind = option["kind"].as_str().unwrap_or(id);
                let remembered = matches!(
                    kind,
                    "allow_always" | "allow-always" | "reject_always" | "reject-always"
                );
                let primary = matches!(kind, "allow_once" | "allow-once")
                    || matches!(label, "Yes" | "Allow once" | "Allow");
                if label == "Yes" {
                    label = if remembered {
                        "Always allow"
                    } else {
                        "Allow once"
                    };
                }
                if label == "No" {
                    label = "Reject";
                }
                Some(RequestOption {
                    id: id.into(),
                    label: label.into(),
                    primary,
                    remembered,
                })
            })
            .collect()
    } else {
        data["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, label)| {
                let label = label.as_str()?;
                Some(RequestOption {
                    id: data["optionIds"][i].as_str().unwrap_or(label).into(),
                    label: label.into(),
                    primary: false,
                    remembered: false,
                })
            })
            .collect()
    };
    let schema = &data["requestedSchema"];
    let mut fields: Vec<RequestField> = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, field)| {
            let required = schema["required"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|field| field.as_str() == Some(id)));
            let kind = if let Some(options) = field["enum"].as_array() {
                RequestFieldKind::Choices(
                    options
                        .iter()
                        .filter_map(|value| {
                            let label = value.as_str()?;
                            Some(RequestOption {
                                id: label.into(),
                                label: label.into(),
                                primary: false,
                                remembered: false,
                            })
                        })
                        .collect(),
                )
            } else {
                match field["type"].as_str() {
                    Some("boolean") => RequestFieldKind::Boolean,
                    Some("number" | "integer") => RequestFieldKind::Number,
                    _ => RequestFieldKind::Text,
                }
            };
            RequestField {
                id: id.as_str().into(),
                label: field["title"].as_str().unwrap_or(id).into(),
                kind,
                required,
            }
        })
        .collect();
    if fields.is_empty() {
        fields.extend(
            data["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|field| {
                    let id = field["key"].as_str()?;
                    let choices = field["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|choice| {
                            let value = choice["value"].as_str()?;
                            Some(RequestOption {
                                id: value.into(),
                                label: choice["label"].as_str().unwrap_or(value).into(),
                                primary: false,
                                remembered: false,
                            })
                        })
                        .collect::<Vec<_>>();
                    let kind = if choices.is_empty() {
                        RequestFieldKind::Text
                    } else {
                        RequestFieldKind::Choices(choices)
                    };
                    Some(RequestField {
                        id: id.into(),
                        label: field["title"].as_str().unwrap_or(id).into(),
                        kind,
                        required: false,
                    })
                }),
        );
    }
    Some(Request {
        id: id.into(),
        kind: if permission {
            RequestKind::Permission
        } else {
            RequestKind::Elicitation
        },
        title: data[if permission { "tool" } else { "prompt" }]
            .as_str()
            .unwrap_or(if permission {
                "Permission"
            } else {
                "Input needed"
            })
            .into(),
        detail: permission
            .then(|| data["summary"].as_str())
            .flatten()
            .map(Box::from),
        options,
        fields,
    })
}

fn config_settings(value: &Value) -> Vec<ConfigSetting> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|setting| {
            let id = setting["id"].as_str().filter(|id| !id.is_empty())?;
            let role = match setting["category"]
                .as_str()
                .unwrap_or(id)
                .to_ascii_lowercase()
                .replace(['-', '_', ' '], "")
                .as_str()
            {
                "mode" => ConfigRole::Permissions,
                "model" => ConfigRole::Model,
                "thoughtlevel" | "reasoningeffort" | "effort" => ConfigRole::Effort,
                _ => ConfigRole::Other,
            };
            let kind = match setting["type"].as_str()? {
                "boolean" => ConfigKind::Toggle(setting["currentValue"].as_bool()?),
                "select" => {
                    let mut choices = Vec::new();
                    for option in setting["options"].as_array()? {
                        if let Some(group) = option["options"].as_array() {
                            choices.extend(group.iter().filter_map(config_choice));
                        } else {
                            choices.extend(config_choice(option));
                        }
                    }
                    if choices.is_empty() {
                        return None;
                    }
                    let selected = choices
                        .iter()
                        .position(|choice| setting["currentValue"].as_str() == Some(&choice.id))
                        .unwrap_or_default();
                    ConfigKind::Choice { selected, choices }
                }
                _ => return None,
            };
            Some(ConfigSetting {
                name: setting["name"].as_str().unwrap_or(id).into(),
                id: id.into(),
                role,
                kind,
            })
        })
        .collect()
}

fn config_choice(option: &Value) -> Option<ConfigChoice> {
    let id = option["value"]
        .as_str()
        .or(option["id"].as_str())
        .filter(|id| !id.is_empty())?;
    Some(ConfigChoice {
        id: id.into(),
        name: option["name"]
            .as_str()
            .or(option["label"].as_str())
            .unwrap_or(id)
            .into(),
        unavailable: option["disabled"] == true
            || option["available"] == false
            || option["disabledReason"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    #[test]
    fn fixtures_prepare_config_roles_and_grouped_choices() {
        use super::{ConfigKind, ConfigRole};
        let rows = super::config_settings(&serde_json::json!([
            { "id": "mode", "type": "select", "currentValue": "plan", "options": [{ "value": "default" }, { "value": "plan" }] },
            { "id": "model", "type": "select", "currentValue": "sol", "options": [{ "name": "OpenAI", "options": [{ "value": "sol", "name": "Sol" }] }] },
            { "id": "reasoning", "category": "thought_level", "type": "select", "options": [{ "value": "high" }] },
            { "id": "verbose", "type": "boolean", "currentValue": false },
        ]));
        assert_eq!(
            rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            [
                ConfigRole::Permissions,
                ConfigRole::Model,
                ConfigRole::Effort,
                ConfigRole::Other
            ]
        );
        assert!(matches!(
            rows[0].kind,
            ConfigKind::Choice { selected: 1, .. }
        ));
        assert!(
            matches!(&rows[1].kind, ConfigKind::Choice { choices, .. } if choices[0].name.as_ref() == "Sol")
        );
        assert!(matches!(rows[3].kind, ConfigKind::Toggle(false)));
    }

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

#[cfg(test)]
#[test]
fn move_lines_show_progress_then_keep_the_completion_or_failure_notice() {
    use serde_json::json;
    for code in ["moved", "move_failed"] {
        let mut step = None;
        assert!(observe_move(
            &mut step,
            &json!({"code":"moving", "title":"Moving to build…"})
        ));
        assert_eq!(step.as_deref(), Some("Moving to build"));
        assert!(!observe_move(&mut step, &json!({"code":code})));
        assert_eq!(step, None);
    }
}

#[cfg(test)]
#[test]
fn goal_commands_are_hidden_and_temporary_met_lines_are_folded() {
    use serde_json::json;
    let mut items = Vec::new();
    let mut push = |kind: &str, payload: Value| {
        let mut row = ChatItem {
            seq: 1,
            ts: 0,
            kind: kind.into(),
            text: None,
            subagent: None,
            status: None,
            detail: None,
            target: None,
        };
        if project_goal(&mut items, &mut row, &payload) {
            items.push(row);
        }
    };
    push("prompt", json!({"goal": true}));
    for state in ["active", "met", "active", "paused", "active", "met"] {
        push(
            "goal_update",
            json!({"state": state, "objective": "Fixture goal"}),
        );
    }
    push("prompt", json!({}));
    assert_eq!(
        items
            .iter()
            .map(|row| row.status.as_deref())
            .collect::<Vec<_>>(),
        [
            Some("active"),
            Some("paused"),
            Some("active"),
            Some("met"),
            None
        ]
    );
    assert_eq!(items.last().unwrap().kind.as_ref(), "prompt");
}
