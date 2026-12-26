use super::tools::Full;
use super::{attachment, field, update_row, Row, ScriptCell};
use serde_json::Value;
use std::collections::HashMap;

const PREFIX: &str = "script-cell-";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Execute,
    Wait,
    Child,
}

struct Response {
    seq: u64,
    cell: Box<str>,
    running: bool,
    output: Box<str>,
    result: Box<str>,
    error: Box<str>,
    full: Option<Full>,
}

/// What a script call answered, as text.
pub(super) struct Answer {
    cell: Box<str>,
    running: bool,
    pub output: Box<str>,
    pub result: Box<str>,
    pub error: Box<str>,
}

/// The cell response in a payload, under whichever key the agent put it.
pub(super) fn response(payload: &Value) -> Option<Answer> {
    let result = ["rawOutput", "content", "output"].iter().find_map(|key| result(&payload[key], 0))?;
    Some(Answer {
        cell: field(&result, "cell_id").into(),
        running: result["running"] == true,
        output: format!("{}{}", field(&result, "output"), field(&result, "cut")).into(),
        result: match &result["result"] { Value::Null => "".into(), value => serde_json::to_string_pretty(value).unwrap_or_default().into() },
        error: match (result["error"].as_str(), result["line"].as_i64()) {
            (Some(error), Some(line)) => format!("Line {line}: {error}").into(),
            (error, _) => error.unwrap_or_default().into(),
        },
    })
}

struct Projection<'a> {
    row: Row,
    responses: Vec<&'a Response>,
}

struct Call {
    row: Row,
    tool: Tool,
    id: Box<str>,
    turn: u64,
    source: Option<Box<str>>,
    owner: Box<str>,
    responses: Vec<Response>,
    refused: bool,
}

#[derive(Default)]
pub(super) struct Cells(Vec<(usize, Call)>);

impl Cells {
    pub(super) fn ingest(
        &mut self,
        index: usize,
        seq: u64,
        turn: u64,
        payload: &Value,
        row: &Row,
        text: &str,
        ts: i64,
    ) -> bool {
        let id = field(payload, "toolCallId");
        let owner = field(payload, "_cell");
        let mut decoded_args = Value::Null;
        let (tool, args) = script_call(payload, &mut decoded_args);
        let position = match self.0.binary_search_by_key(&index, |(key, _)| *key) {
            Ok(position) => position,
            Err(position) => {
                let tool = if !owner.is_empty() {
                    Some(Tool::Child)
                } else if id.starts_with(PREFIX) {
                    Some(Tool::Execute)
                } else {
                    tool
                };
                let Some(tool) = tool else { return false };
                self.0.insert(
                    position,
                    (
                        index,
                        Call {
                            row: row.clone(),
                            tool,
                            turn,
                            id: id.into(),
                            source: None,
                            owner: owner.into(),
                            responses: Vec::new(),
                            refused: false,
                        },
                    ),
                );
                position
            }
        };
        let call = &mut self.0[position].1;
        update_row(&mut call.row, payload, text, ts);
        if call.tool == Tool::Execute {
            let args = if id.starts_with(PREFIX) {
                &payload["rawInput"]
            } else {
                args
            };
            if let Some(code) = args["code"].as_str() {
                call.source = Some(code.into());
            }
            call.refused |= payload["_codeModeRefused"] == true;
        }
        if call.tool == Tool::Wait && !field(args, "cell_id").is_empty() {
            call.owner = field(args, "cell_id").into();
        }
        if call.tool != Tool::Child {
            if let Some(answer) = response(payload).filter(|answer| {
                call.id.strip_prefix(PREFIX).is_none_or(|id| answer.cell.as_ref() == id)
            }) {
                if call.id.strip_prefix(PREFIX).is_none() {
                    call.responses.clear();
                }
                call.responses.push(Response {
                    seq,
                    cell: answer.cell,
                    running: answer.running,
                    output: answer.output,
                    result: answer.result,
                    error: answer.error,
                    full: Full::of(payload),
                });
            }
        }
        for file in payload["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| attachment(&block["content"]))
        {
            if !call
                .row
                .attachments
                .iter()
                .any(|existing| existing.sha == file.sha)
            {
                call.row.attachments.push(file);
            }
        }
        true
    }

    pub(super) fn row(&self, index: usize) -> Option<&Row> {
        let position = self.0.binary_search_by_key(&index, |(key, _)| *key).ok()?;
        Some(&self.0[position].1.row)
    }

    pub(super) fn project(&self, rows: &[Row]) -> Vec<(usize, Row)> {
        let mut projected = Vec::with_capacity(self.0.len());
        let mut owners = HashMap::new();
        let mut echoes = HashMap::new();
        for (index, (_, call)) in self.0.iter().enumerate() {
            let mut row = call.row.clone();
            row.hidden = call.refused;
            let scope = call.row.subagent.as_str();
            if call.tool == Tool::Execute && !call.refused {
                let recorded = call.id.strip_prefix(PREFIX);
                let response = call.responses.last();
                if let Some(cell) = recorded.or_else(|| response.map(|entry| entry.cell.as_ref())) {
                    owners.insert((scope, cell, recorded.is_some()), index);
                }
                if let Some(source) = call.source.as_deref() {
                    let group: &mut (usize, Vec<usize>) =
                        echoes.entry((scope, call.turn, source)).or_default();
                    if recorded.is_some() {
                        group.0 += 1;
                    } else {
                        group.1.push(index);
                    }
                }
                if recorded.is_some() || response.is_some() || pending(&row) {
                    row.cell = Some(Box::new(ScriptCell {
                        source: call.source.clone().unwrap_or_default(),
                        ..ScriptCell::default()
                    }));
                }
            }
            projected.push(Projection {
                row,
                responses: Vec::new(),
            });
        }
        for (recorded, native) in echoes.into_values() {
            if recorded == native.len() {
                for index in native {
                    projected[index].row.hidden = true;
                }
            }
        }
        let mut guesses = HashMap::new();
        for (index, (_, call)) in self.0.iter().enumerate() {
            if projected[index].row.hidden || call.refused {
                continue;
            }
            let scope = call.row.subagent.as_str();
            let exact = |name, recorded| owners.get(&(scope, name, recorded)).copied();
            let response = call.responses.last();
            let mut attach = None;
            match call.tool {
                Tool::Execute => {
                    projected[index].responses.extend(&call.responses);
                    if projected[index].row.cell.is_some()
                        && response.is_none()
                        && !call.id.starts_with(PREFIX)
                    {
                        guesses.insert((scope, call.turn), index);
                    }
                }
                Tool::Child => {
                    attach = call
                        .owner
                        .strip_prefix(PREFIX)
                        .map_or_else(
                            || {
                                exact(&call.owner, false)
                                    .or_else(|| guesses.get(&(scope, call.turn)).copied())
                            },
                            |cell| exact(cell, true),
                        )
                        .map(|owner| (owner, true));
                }
                Tool::Wait => {
                    let name = if call.owner.is_empty() {
                        response.map_or("", |entry| &entry.cell)
                    } else {
                        &call.owner
                    };
                    attach = exact(name, true).map(|owner| (owner, true)).or_else(|| {
                        let entry = response?;
                        let owner = exact(&entry.cell, false)?;
                        projected[owner].responses.push(entry);
                        Some((owner, false))
                    });
                }
            }
            if let Some((owner, nested)) = attach.filter(|(owner, _)| !projected[*owner].row.hidden)
            {
                projected[index].row.hidden = true;
                let row = &mut projected[owner].row;
                if nested {
                    if let Some(cell) = row.cell.as_mut() {
                        cell.calls.push((call.id.clone(), call.row.clone()));
                    }
                }
                for file in &call.row.attachments {
                    if !row
                        .attachments
                        .iter()
                        .any(|existing| existing.sha == file.sha)
                    {
                        row.attachments.push(file.clone());
                    }
                }
            }
        }
        let mut changes = Vec::new();
        for (
            (index, _),
            Projection {
                mut row,
                mut responses,
            },
        ) in self.0.iter().zip(projected)
        {
            if row.hidden {
                // Keep the keyed slot and file hints. The owner carries the visible content.
                row = Row {
                    id: row.id,
                    ts: row.ts,
                    kind: row.kind,
                    subagent: row.subagent,
                    diffs: row.diffs,
                    hidden: true,
                    ..Row::default()
                };
            } else if let Some(cell) = row.cell.as_mut() {
                responses.sort_unstable_by_key(|entry| (!entry.running, entry.seq));
                let last = responses.last();
                cell.running = last.is_none_or(|entry| entry.error.is_empty()) && (last.is_some_and(|entry| entry.running) || row.status == "in_progress");
                cell.output = if last.is_some() { responses.iter().map(|entry| entry.output.as_ref()).collect::<String>().into() } else { row.text.as_str().into() };
                let mut at = 0;
                cell.full = responses.iter().filter_map(|entry| {
                    let start = at;
                    at += entry.output.len();
                    Some((entry.full.clone()?, start, at))
                }).collect();
                if let Some(last) = last { (cell.result, cell.error) = (last.result.clone(), last.error.clone()); }
            }
            if rows.get(*index) != Some(&row) {
                changes.push((*index, row));
            }
        }
        changes
    }
}

fn pending(row: &Row) -> bool {
    matches!(row.status.as_str(), "" | "pending" | "in_progress")
}

fn script_call<'a>(payload: &'a Value, decoded_args: &'a mut Value) -> (Option<Tool>, &'a Value) {
    let input = &payload["rawInput"];
    let air = &payload["_meta"]["jetbrains"]["air"]["mcp"];
    let name = |server, tool| {
        if server == "agentpack" {
            script_tool(tool)
        } else {
            None
        }
    };
    if let Some(server) = air["server"].as_str() {
        return (name(server, field(air, "tool")), input);
    }
    let direct = field(&payload["_meta"]["claudeCode"], "toolName");
    if !direct.is_empty() {
        return (tool_title(direct), input);
    }
    if let Some(path) = field(input, "path").strip_prefix("xd://") {
        *decoded_args = serde_json::from_slice(field(input, "content").as_bytes()).unwrap_or_default();
        return (tool_title(path), decoded_args);
    }
    for (server, tool, args) in [
        ("server", "tool", "arguments"),
        ("ServerName", "ToolName", "Arguments"),
        ("providerIdentifier", "toolName", "args"),
    ] {
        if let Some(server_name) = input[server].as_str() {
            return (name(server_name, field(input, tool)), &input[args]);
        }
    }
    if let Some((server, tool)) = field(input, "tool_name").split_once("__") {
        return (name(server, tool), &input["tool_input"]);
    }
    let tool = tool_title(field(payload, "title"));
    let args = if tool.is_some() {
        input.get("arguments").unwrap_or(input)
    } else {
        &Value::Null
    };
    (tool, args)
}

fn tool_title(title: &str) -> Option<Tool> {
    let title = title.trim();
    script_tool(
        [
            "mcp__agentpack__",
            "mcp__agentpack_",
            "mcp.agentpack.",
            "Run mcp_agentpack_",
            "agentpack_",
        ]
        .iter()
        .find_map(|prefix| title.strip_prefix(prefix))
        .unwrap_or(title),
    )
}

fn script_tool(name: &str) -> Option<Tool> {
    match name {
        "execute" | "Execute" => Some(Tool::Execute),
        "wait_cell" => Some(Tool::Wait),
        _ => None,
    }
}

fn result(value: &Value, depth: usize) -> Option<Value> {
    if depth > 4 {
        return None;
    }
    if let Some(text) = value
        .as_str()
        .filter(|text| text.trim_start().starts_with('{'))
    {
        return result(&serde_json::from_slice(text.as_bytes()).ok()?, depth + 1);
    }
    if let Some(content) = value.as_array() {
        return result_content(content, depth);
    }
    if !value.is_object() {
        return None;
    }
    if !field(value, "cell_id").is_empty() {
        return Some(value.clone());
    }
    result(&value["structuredContent"], depth + 1)
        .or_else(|| result(&value["result"], depth + 1))
        .or_else(|| result_content(value["content"].as_array()?, depth + 1))
}

fn result_content(content: &[Value], depth: usize) -> Option<Value> {
    content.iter().find_map(|block| {
        result(
            block["content"].get("text").unwrap_or(&block["text"]),
            depth,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Conversation;
    use serde_json::json;

    #[test]
    fn late_cell_discovery_keeps_original_row_indices() {
        let rows = [Row::default(), Row::default(), Row::default()];
        let mut cells = Cells::default();
        for (index, id, seq) in [(2, "script-cell-later", 3), (0, "script-cell-earlier", 4)] {
            let payload = json!({"toolCallId":id,"rawInput":{"code":"return 1"}});
            assert!(cells.ingest(index, seq, 0, &payload, &rows[index], "", 0));
        }
        let changes = cells.project(&rows);
        assert_eq!(
            changes.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            [0, 2]
        );
        assert!(changes.iter().all(|(_, row)| row.cell.is_some()));
    }

    #[test]
    fn legacy_waits_reassign_calls_and_keep_final_results_last() {
        let mut chat = Conversation::default();
        let mut rows = Vec::new();
        let events = [
            json!({"toolCallId":"a", "title":"mcp__agentpack__execute", "rawInput":{"code":"return 42"}}),
            json!({"toolCallId":"b", "title":"mcp.agentpack.execute", "rawInput":{"server":"agentpack", "tool":"execute", "arguments":{"code":"return 43"}}}),
            json!({"toolCallId":"child", "title":"Read notes", "_cell":"alpha"}),
            json!({"toolCallId":"b", "status":"completed", "rawOutput":{"structuredContent":{"cell_id":"beta", "result":43}}}),
            json!({"toolCallId":"a", "status":"completed", "rawOutput":[{"text":"{\"cell_id\":\"alpha\",\"running\":true}"}]}),
            json!({"toolCallId":"child", "status":"completed", "rawOutput":"Fixture notes"}),
            json!({"toolCallId":"wait1", "title":"agentpack_wait_cell", "rawInput":{"cell_id":"alpha"}}),
            json!({"toolCallId":"wait2", "title":"wait_cell", "rawInput":{"cell_id":"alpha"}}),
            json!({"toolCallId":"wait2", "status":"completed", "rawOutput":{"result":{"content":[{"text":"{\"cell_id\":\"alpha\",\"result\":42}"}]}},
                "content":[{"content":{"type":"image","blob":format!("sha256:{}", "a".repeat(64)),"name":"Evidence"}}]}),
            json!({"toolCallId":"wait1", "status":"completed", "rawOutput":{"cell_id":"alpha", "running":true, "output":"before"}}),
            json!({"toolCallId":"orphan", "title":"wait_cell", "rawOutput":{"cell_id":"missing", "result":true}}),
        ];
        for (i, event) in events.into_iter().enumerate() {
            let kind = if event["status"].is_null() {
                "tool_call"
            } else {
                "tool_call_update"
            };
            let entry = json!({"seq":i+1, "kind":kind, "payload":event});
            if let Some(change) = chat.ingest(entry.to_string().as_bytes()).unwrap() {
                change.apply(&mut rows);
            }
            assert_eq!(rows, chat.rows());
            if i == 2 {
                assert_eq!(
                    rows[1].cell.as_deref().unwrap().calls[0].0.as_ref(),
                    "child"
                );
            }
            if i == 3 {
                assert_eq!(
                    rows[0].cell.as_deref().unwrap().calls[0].0.as_ref(),
                    "child"
                );
            }
        }
        let visible: Vec<_> = rows.iter().filter(|row| !row.hidden).collect();
        assert_eq!(
            visible.iter().map(|row| row.id).collect::<Vec<_>>(),
            [1, 2, 11]
        );
        let a = visible[0].cell.as_deref().unwrap();
        assert_eq!(a.source.as_ref(), "return 42");
        assert_eq!((a.output.as_ref(), a.result.as_ref(), a.running), ("before", "42", false));
        assert_eq!(a.calls[0].1.text, "Fixture notes");
        assert_eq!(visible[0].attachments[0].name.as_ref(), "Evidence");
        assert_eq!(visible[1].cell.as_deref().unwrap().result.as_ref(), "43");
    }

    #[test]
    fn legacy_harness_names_and_recorded_echoes_keep_cell_identity() {
        let input = |server: &str, tool: &str, args: &str| json!({server:"agentpack", tool:"execute", args:{"code":"return 1"}});
        for raw in [
            input("providerIdentifier", "toolName", "args"),
            input("ServerName", "ToolName", "Arguments"),
            json!({"tool_name":"agentpack__execute", "tool_input":{"code":"return 1"}}),
            json!({"path":"xd://mcp__agentpack_execute", "content":"{\"code\":\"return 1\"}"}),
        ] {
            let payload = json!({"rawInput":raw});
            let mut decoded_args = Value::Null;
            let (tool, args) = script_call(&payload, &mut decoded_args);
            assert!(tool == Some(Tool::Execute));
            assert_eq!(args["code"], "return 1");
        }
        assert!(script_call(
            &json!({"title":"execute", "rawInput":{"providerIdentifier":"other","toolName":"execute"}}),
            &mut Value::Null,
        ).0.is_none());
        let mut chat = Conversation::default();
        for event in [
            r#"{"seq":1,"kind":"tool_call","payload":{"toolCallId":"native-a","title":"agentpack_execute","rawInput":{"code":"return 1"}}}"#,
            r#"{"seq":2,"kind":"tool_call","payload":{"toolCallId":"native-b","title":"agentpack_execute","rawInput":{"code":"return 1"}}}"#,
            r#"{"seq":3,"kind":"tool_call","payload":{"toolCallId":"script-cell-a","title":"execute","rawInput":{"code":"return 1"}}}"#,
            r#"{"seq":4,"kind":"tool_call","payload":{"toolCallId":"script-cell-b","title":"execute","rawInput":{"code":"return 1"}}}"#,
            r#"{"seq":5,"kind":"tool_call","payload":{"toolCallId":"wait-a","title":"wait_cell","rawInput":{"cell_id":"a"}}}"#,
            r#"{"seq":6,"kind":"tool_call","payload":{"toolCallId":"child-b","title":"Show status","_cell":"script-cell-b"}}"#,
            r#"{"seq":7,"kind":"tool_call","payload":{"toolCallId":"orphan","title":"Orphan","_cell":"script-cell-missing"}}"#,
        ] {
            chat.ingest(event.as_bytes()).unwrap();
        }
        let rows: Vec<_> = chat.rows().iter().filter(|row| !row.hidden).collect();
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [3, 4, 7]);
        assert_eq!(
            rows[0].cell.as_deref().unwrap().calls[0].0.as_ref(),
            "wait-a"
        );
        assert_eq!(
            rows[1].cell.as_deref().unwrap().calls[0].0.as_ref(),
            "child-b"
        );
        assert!(rows[2].cell.is_none());
    }
}
