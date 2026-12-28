use super::Spec;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(super) fn event_name(name: &str) -> Option<&str> {
    Some(match name {
        "pre-tool-use" | "preToolUse" => "PreToolUse",
        "post-tool-use" | "postToolUse" => "PostToolUse",
        "user-prompt-submit" | "beforeSubmitPrompt" => "UserPromptSubmit",
        "stop" => "Stop",
        "subagent-stop" | "subagentStop" => "SubagentStop",
        "session-start" | "sessionStart" => "SessionStart",
        "session-end" | "sessionEnd" => "SessionEnd",
        "pre-compact" | "preCompact" => "PreCompact",
        "notification" => "Notification",
        "permission-request" => "PermissionRequest",
        "postToolUseFailure" => "PostToolUseFailure",
        "subagentStart" => "SubagentStart",
        "SessionStart"
        | "Setup"
        | "UserPromptSubmit"
        | "UserPromptExpansion"
        | "PreToolUse"
        | "PermissionRequest"
        | "PermissionDenied"
        | "PostToolUse"
        | "PostToolUseFailure"
        | "PostToolBatch"
        | "Notification"
        | "MessageDisplay"
        | "SubagentStart"
        | "SubagentStop"
        | "TaskCreated"
        | "TaskCompleted"
        | "Stop"
        | "StopFailure"
        | "TeammateIdle"
        | "InstructionsLoaded"
        | "ConfigChange"
        | "CwdChanged"
        | "DirectoryAdded"
        | "FileChanged"
        | "WorktreeCreate"
        | "WorktreeRemove"
        | "PreCompact"
        | "PostCompact"
        | "PreModelSwitch"
        | "PostModelSwitch"
        | "Elicitation"
        | "ElicitationResult"
        | "SessionEnd"
        | "beforeShellExecution"
        | "afterShellExecution"
        | "beforeMCPExecution"
        | "afterMCPExecution"
        | "beforeReadFile"
        | "afterFileEdit"
        | "afterAgentResponse"
        | "afterAgentThought"
        | "beforeTabFileRead"
        | "afterTabFileEdit"
        | "workspaceOpen" => name,
        _ => return None,
    })
}

pub(super) fn run(
    directory: &Path,
    event: &str,
    stdin: &[u8],
    cwd: Option<&Path>,
) -> Option<Result> {
    let input: Value = serde_json::from_slice(stdin).unwrap_or_default();
    let tool = input["tool_name"]
        .as_str()
        .or_else(|| input["tool"].as_str())
        .or_else(|| input["tool"]["name"].as_str())
        .or_else(|| input["toolCall"]["name"].as_str())
        .unwrap_or_default();
    let candidates = candidate_names(tool);
    let mut paths = Vec::new();
    spec_paths(directory, &mut paths);
    paths.sort_unstable();
    let mut fired = false;
    let mut merged = Result::default();
    for path in paths {
        let Ok(spec) = Spec::load(&path) else {
            continue;
        };
        if spec.event != event
            || !compile(&spec.matcher).is_ok_and(|matcher| accepts(&matcher, &candidates))
        {
            continue;
        }
        match spec.result(stdin, cwd) {
            Ok(result) => {
                merged.merge(result);
                fired = true;
            }
            Err(error) => {
                super::record_failure();
                if tool_gate(event) {
                    merged.decision = "deny";
                    append(
                        &mut merged.message,
                        &format!("hook dispatch error ({}): {error}", path.display()),
                        "\n",
                    );
                }
            }
        }
    }
    (fired || merged.decision == "deny").then_some(merged)
}

fn spec_paths(path: &Path, paths: &mut Vec<PathBuf>) {
    let Ok(info) = path.symlink_metadata() else {
        return;
    };
    if info.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                spec_paths(&entry.path(), paths);
            }
        }
    } else if path.extension().is_some_and(|ext| ext == "json")
        && (info.is_file() || info.is_symlink())
    {
        paths.push(path.to_owned());
    }
}

fn candidate_names(raw: &str) -> Vec<String> {
    if raw.is_empty() {
        return Vec::new();
    }
    let aliases: &[&str] = match raw {
        "Shell" => &["Bash"],
        "Bash" => &["Shell"],
        "Write" => &["Edit"],
        "Edit" => &["Write"],
        "Fetch" => &["WebFetch"],
        "WebFetch" => &["Fetch"],
        "run_command" => &["Bash", "Shell"],
        "view_file" => &["Read"],
        "write_to_file" => &["Write", "Edit"],
        "replace_file_content" => &["Edit", "Write"],
        "multi_replace_file_content" => &["MultiEdit", "Edit", "Write"],
        "grep_search" => &["Grep"],
        "find_by_name" => &["Glob"],
        "list_dir" => &["LS"],
        "read_url_content" => &["WebFetch", "Fetch"],
        "search_web" => &["WebSearch"],
        _ => &[],
    };
    let mut names = vec![raw.to_owned()];
    names.extend(aliases.iter().map(|name| (*name).to_owned()));
    if let Some(name) = raw.strip_prefix("MCP:") {
        names.push(format!("mcp__{name}"));
    } else if let Some(name) = raw.strip_prefix("mcp__") {
        names.push(format!("MCP:{name}"));
    }
    names
}

fn compile(matcher: &str) -> std::result::Result<Option<Regex>, regex::Error> {
    let matcher = matcher.trim();
    (!matcher.is_empty())
        .then(|| Regex::new(&format!(r"\A(?:{matcher})\z")))
        .transpose()
}

fn accepts(matcher: &Option<Regex>, names: &[String]) -> bool {
    matcher
        .as_ref()
        .is_none_or(|matcher| names.iter().any(|name| matcher.is_match(name)))
}

fn tool_gate(event: &str) -> bool {
    matches!(event, "PreToolUse" | "PermissionRequest")
}

/// A checked command plan. Its owner holds the staging lease and authorizes each invocation.
pub struct ManagedHooks(Vec<(Spec, Option<Regex>, Duration)>);

#[derive(Debug, PartialEq, Eq)]
pub enum ManagedDecision {
    Allow,
    Deny,
    Ask,
    UpdatedInput,
}

impl ManagedHooks {
    pub fn new(bundle: &Path, specs: Vec<Value>) -> std::result::Result<Self, &'static str> {
        const INVALID: &str = "invalid managed hook plan";
        let root = bundle.join("hooks/_packages");
        let mut hooks = Vec::new();
        for value in specs {
            if value["target"] != "managed" {
                return Err(INVALID);
            }
            let seconds = match value["handler"]["Command"].get("timeout_secs") {
                Some(n) => n.as_u64().filter(|n| *n > 0).ok_or(INVALID)?.min(25),
                None => 25,
            };
            let spec: Spec = serde_json::from_value(value).map_err(|_| INVALID)?;
            let relative = spec.working_dir.strip_prefix(&root).map_err(|_| INVALID)?;
            if !root.is_absolute()
                || relative.file_name().is_none_or(|name| name != "package")
                || relative
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
                || !matches!(&spec.handler, super::spec::Handler::Command {command, ..} if !command.trim().is_empty())
                || !matches!(
                    spec.event.as_str(),
                    "UserPromptSubmit"
                        | "Stop"
                        | "PreToolUse"
                        | "PostToolUse"
                        | "PostToolUseFailure"
                )
            {
                return Err("unsupported managed hook");
            }
            let matcher = compile(&spec.matcher).map_err(|_| INVALID)?;
            if matcher.is_some() && matches!(spec.event.as_str(), "UserPromptSubmit" | "Stop") {
                return Err("unsupported managed lifecycle matcher");
            }
            hooks.push((spec, matcher, Duration::from_secs(seconds)));
        }
        Ok(Self(hooks))
    }

    /// The caller sets workspace and stdin. Only plugin roots are in the command environment.
    pub fn run(
        &self,
        event: &str,
        tool: &str,
        mut run: impl FnMut(Command, Duration) -> std::result::Result<(i32, Vec<u8>), &'static str>,
    ) -> std::result::Result<ManagedDecision, &'static str> {
        let names = candidate_names(tool);
        let mut merged = Result::default();
        for (spec, matcher, timeout) in &self.0 {
            if spec.event != event || !accepts(matcher, &names) {
                continue;
            }
            let (_, command) = spec.process(true).map_err(|_| "invalid managed hook")?;
            let (code, stdout) = run(command, *timeout)?;
            match code {
                2 => return Ok(ManagedDecision::Deny),
                0 if stdout.trim_ascii().is_empty() => continue,
                0 => (),
                _ => return Err("managed hook command failed"),
            }
            let value = extract(&stdout).map_err(|_| "invalid managed hook output")?;
            if !value.is_object() || value.get("hookSpecificOutput").is_some() {
                return Err("unsupported managed hook output");
            }
            let mut result = Result::normalize(value);
            if result.decision == "deny" {
                return Ok(ManagedDecision::Deny);
            }
            if !result.updated_tool_output.is_null() || !result.additional_context.is_empty() {
                return Err("unsupported managed hook output");
            }
            // The gateway consumes decisions only. Avoid retaining arbitrary command text.
            result.metadata.clear();
            result.message.clear();
            merged.merge(result);
        }
        Ok(if merged.decision == "ask" {
            ManagedDecision::Ask
        } else if !merged.updated_input.is_null() {
            ManagedDecision::UpdatedInput
        } else {
            ManagedDecision::Allow
        })
    }
}

pub(super) fn extract(bytes: &[u8]) -> std::result::Result<Value, String> {
    if let Ok(value) = serde_json::from_slice(bytes) {
        return Ok(value);
    }
    let (Some(first), Some(last)) = (
        bytes.iter().position(|byte| *byte == b'{'),
        bytes.iter().rposition(|byte| *byte == b'}'),
    ) else {
        return Err("no JSON object found".into());
    };
    if last < first {
        return Err("no JSON object found".into());
    }
    serde_json::from_slice(&bytes[first..=last])
        .map_err(|error| format!("parse JSON object from command output: {error}"))
}

pub(super) struct Result {
    pub decision: &'static str,
    pub message: String,
    additional_context: String,
    updated_input: Value,
    updated_tool_output: Value,
    metadata: Map<String, Value>,
}

impl Default for Result {
    fn default() -> Self {
        Self {
            decision: "allow",
            message: String::new(),
            additional_context: String::new(),
            updated_input: Value::Null,
            updated_tool_output: Value::Null,
            metadata: Map::new(),
        }
    }
}

impl Result {
    pub fn normalize(value: Value) -> Self {
        let Value::Object(mut object) = value else {
            return Self::default();
        };
        let decision = match take_text(
            &mut object,
            &["decision", "permission", "permissionDecision"],
        )
        .as_str()
        {
            "deny" | "block" => "deny",
            "ask" => "ask",
            "" if object.get("continue").is_some_and(|value| *value == false) => "deny",
            _ => "allow",
        };
        Self {
            decision,
            message: take_text(
                &mut object,
                &[
                    "message",
                    "permissionDecisionReason",
                    "user_message",
                    "agent_message",
                    "stopReason",
                ],
            ),
            additional_context: take_text(
                &mut object,
                &["additional_context", "additionalContext"],
            ),
            updated_input: take_value(&mut object, &["updated_input", "updatedInput"]),
            updated_tool_output: take_value(
                &mut object,
                &[
                    "updated_tool_output",
                    "updatedToolOutput",
                    "updated_mcp_tool_output",
                    "updatedMCPToolOutput",
                ],
            ),
            metadata: object,
        }
    }

    fn merge(&mut self, next: Self) {
        if next.decision == "deny" || self.decision == "allow" && next.decision == "ask" {
            self.decision = next.decision;
        }
        append(&mut self.message, &next.message, "\n");
        append(
            &mut self.additional_context,
            &next.additional_context,
            "\n\n",
        );
        if !next.updated_input.is_null() {
            self.updated_input = next.updated_input;
        }
        if !next.updated_tool_output.is_null() {
            self.updated_tool_output = next.updated_tool_output;
        }
        self.metadata.extend(next.metadata);
    }
}

fn take_text(object: &mut Map<String, Value>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| match object.remove(*key) {
            Some(Value::String(text)) => Some(text),
            _ => None,
        })
        .unwrap_or_default()
}

fn take_value(object: &mut Map<String, Value>, keys: &[&str]) -> Value {
    keys.iter()
        .find_map(|key| object.remove(*key))
        .unwrap_or_default()
}

fn append(text: &mut String, addition: &str, separator: &str) {
    if addition.is_empty() {
        return;
    }
    if !text.is_empty() {
        text.push_str(separator);
    }
    text.push_str(addition);
}

pub(super) fn render(target: &str, event: &str, result: Result) -> Value {
    let Result {
        decision,
        message,
        additional_context: context,
        updated_input: input,
        updated_tool_output: output,
        metadata,
    } = result;
    let continued = decision != "deny";
    match target {
        "agy" => match event {
            "PreToolUse" | "PermissionRequest" => {
                let mut value = json!({"decision":decision});
                if decision != "allow" && !message.is_empty() {
                    value["reason"] = json!(message);
                }
                if input.as_object().is_some_and(|object| !object.is_empty()) {
                    value["overwrite"] = input;
                }
                value
            }
            "SessionStart" if !context.is_empty() => {
                json!({"injectSteps":[{"systemMessage":{"systemMessage":context}}]})
            }
            "UserPromptSubmit" if !context.is_empty() => {
                json!({"injectSteps":[{"ephemeralMessage":context}]})
            }
            "Stop" if decision == "deny" && !message.is_empty() => {
                json!({"decision":"continue","reason":message})
            }
            "Stop" if decision == "deny" => json!({"decision":"continue"}),
            _ => json!({}),
        },
        "codex" | "cursor" => {
            let mut value = Map::new();
            let (reason, extra, updated_input, updated_output) = if target == "codex" {
                value.insert("permissionDecision".into(), json!(decision));
                value.insert("continue".into(), json!(continued));
                if !message.is_empty() {
                    value.insert("stopReason".into(), json!(message));
                }
                (
                    "permissionDecisionReason",
                    "additionalContext",
                    "updatedInput",
                    "updatedMCPToolOutput",
                )
            } else {
                if tool_gate(event) {
                    value.insert("permission".into(), json!(decision));
                } else {
                    value.insert("continue".into(), json!(continued));
                }
                (
                    "user_message",
                    "additional_context",
                    "updated_input",
                    "updated_mcp_tool_output",
                )
            };
            for (key, item) in [
                (reason, nonempty(message)),
                (extra, nonempty(context)),
                (updated_input, input),
                (updated_output, output),
            ] {
                if !item.is_null() {
                    value.insert(key.into(), item);
                }
            }
            value.extend(metadata);
            Value::Object(value)
        }
        "opencode" => {
            let mut value = json!({"decision":decision});
            for (key, item) in [
                ("message", nonempty(message)),
                ("additional_context", nonempty(context)),
                ("updated_input", input),
                ("updated_tool_output", output),
            ] {
                if !item.is_null() {
                    value[key] = item;
                }
            }
            if !metadata.is_empty() {
                value["metadata"] = Value::Object(metadata);
            }
            value
        }
        _ => {
            json!({"decision":decision,"message":nonempty(message),"additional_context":nonempty(context),"updated_input":input,"updated_tool_output":output,"metadata":metadata})
        }
    }
}

fn nonempty(text: String) -> Value {
    if text.is_empty() {
        Value::Null
    } else {
        json!(text)
    }
}

#[test]
fn managed_hooks_use_staged_order_aliases_and_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("hooks/_packages/fixture/package");
    let spec = |name: &str| {
        json!({
            "target":"managed", "event":"PreToolUse", "matcher":"Bash", "working_dir":root,
            "handler":{"Command":{"command":name, "args":["${PLUGIN_ROOT}"], "timeout_secs":3}}
        })
    };
    let hooks = ManagedHooks::new(
        dir.path(),
        vec![spec("first"), spec("second"), spec("third")],
    )
    .unwrap();
    let mut order = Vec::new();
    assert_eq!(
        hooks.run("PreToolUse", "Shell", |cmd, limit| {
            order.push(cmd.get_program().to_owned());
            assert_eq!(cmd.get_args().next(), Some(root.as_os_str()));
            assert_eq!(limit, Duration::from_secs(3));
            assert_eq!(cmd.get_envs().count(), 4);
            Ok((
                if order.len() == 2 { 2 } else { 0 },
                br#"{"decision":"ask"}"#.to_vec(),
            ))
        }),
        Ok(ManagedDecision::Deny)
    );
    assert_eq!(order, ["first", "second"]);
    assert_eq!(
        hooks.run("PreToolUse", "Read", |_, _| unreachable!()),
        Ok(ManagedDecision::Allow)
    );
    assert_eq!(
        hooks.run("PreToolUse", "Bash", |_, _| Err("cancelled")),
        Err("cancelled")
    );
    for (out, expected) in [
        ("", ManagedDecision::Allow),
        (r#"{"permission":"ask"}"#, ManagedDecision::Ask),
        (r#"{"updatedInput":{}}"#, ManagedDecision::UpdatedInput),
        (r#"{"continue":false}"#, ManagedDecision::Deny),
    ] {
        assert_eq!(
            hooks.run("PreToolUse", "Bash", |_, _| Ok((0, out.into()))),
            Ok(expected)
        );
    }
    for (key, value) in [
        ("handler", json!({"Prompt":{}})),
        ("handler", json!({"Agent":{}})),
        ("handler", json!({"Http":{}})),
        ("event", json!("SessionEnd")),
        ("working_dir", json!("/tmp")),
        ("matcher", json!("[")),
    ] {
        let mut bad = spec("invalid");
        bad[key] = value;
        assert!(ManagedHooks::new(dir.path(), vec![bad]).is_err());
    }
}
