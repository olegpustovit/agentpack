use serde_json::{json, Map, Value};

pub(super) const SKILL: &[&str] = &[
    "allowed-tools",
    "agent",
    "compatibility",
    "context",
    "disallowedTools",
    "license",
    "mcpServers",
    "metadata",
    "mode",
    "model",
    "permission",
    "subtask",
    "tools",
];
const AGENT: &[&str] = &[
    "color",
    "disallowedTools",
    "hidden",
    "hooks",
    "mcpServers",
    "mode",
    "model",
    "permission",
    "subtask",
    "tools",
];
const COMMAND: &[&str] = &[
    "agent",
    "allowed-tools",
    "context",
    "disable-model-invocation",
    "model",
    "subtask",
];

pub(super) fn project(
    target: &str,
    command: bool,
    fields: &mut Map<String, Value>,
) -> (&'static [&'static str], bool) {
    match (target, command) {
        ("codex", _) => (SKILL, false),
        ("agy", _) => (&[], false),
        ("claude" | "grok", true) => (
            &[
                "agent",
                "allowed-tools",
                "argument-hint",
                "arguments",
                "context",
                "disable-model-invocation",
                "model",
                "subtask",
            ],
            false,
        ),
        ("cursor", true) => (
            &[
                "agent",
                "allowed-tools",
                "context",
                "disable-model-invocation",
                "model",
                "permission",
                "subtask",
            ],
            false,
        ),
        ("opencode", true) => (COMMAND, remove_invalid(fields, "model", provider_model)),
        (_, true) => (COMMAND, false),
        ("cursor", false) => {
            fields.remove("readonly");
            if fields.get("tools").and_then(tools).is_some_and(|tools| {
                !tools.is_empty()
                    && !tools.iter().any(|name| {
                        matches!(
                            *name,
                            "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Bash" | "*"
                        )
                    })
            }) {
                fields.insert("readonly".into(), true.into());
            }
            (
                &[
                    "color",
                    "disallowedTools",
                    "hidden",
                    "hooks",
                    "mcpServers",
                    "mode",
                    "model",
                    "permission",
                    "subtask",
                    "tools",
                    "readonly",
                ],
                false,
            )
        }
        ("opencode", false) => (AGENT, opencode(fields)),
        ("omp", false) => (
            &[
                "tools",
                "model",
                "spawns",
                "output",
                "thinkingLevel",
                "autoloadSkills",
                "readSummarize",
                "blocking",
                "structured",
                "prewalk",
                "advisor",
            ],
            omp(fields),
        ),
        _ => (AGENT, false),
    }
}

fn provider_model(value: &Value) -> bool {
    value.as_str().is_some_and(|text| text.contains('/'))
}

fn remove_invalid(
    fields: &mut Map<String, Value>,
    key: &str,
    valid: impl Fn(&Value) -> bool,
) -> bool {
    if fields.get(key).is_some_and(|value| !valid(value)) {
        fields.remove(key);
        true
    } else {
        false
    }
}

fn tools(value: &Value) -> Option<Vec<&str>> {
    let mut names = Vec::new();
    if let Some(text) = value.as_str() {
        let mut depth = 0;
        let mut start = 0;
        for (index, ch) in text.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    names.push(&text[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
        names.push(&text[start..]);
    } else {
        names.extend(value.as_array()?.iter().filter_map(Value::as_str));
    }
    Some(
        names
            .into_iter()
            .map(|name| name.split('(').next().unwrap().trim())
            .filter(|name| !name.is_empty())
            .collect(),
    )
}

const OPEN_CODE: &[&str] = &[
    "read",
    "write",
    "edit",
    "bash",
    "grep",
    "glob",
    "list",
    "webfetch",
    "websearch",
    "task",
    "todowrite",
    "skill",
];

fn opencode(fields: &mut Map<String, Value>) -> bool {
    let mut warning = remove_invalid(fields, "mode", |value| {
        matches!(value.as_str(), Some("subagent" | "primary" | "all"))
    });
    warning |= remove_invalid(fields, "model", provider_model);
    if let Some(color) = fields.get_mut("color") {
        let name = color.as_str().unwrap_or_default();
        let palette = match name.to_ascii_lowercase().as_str() {
            "red" => Some("#ef4444"),
            "blue" => Some("#3b82f6"),
            "green" => Some("#22c55e"),
            "yellow" => Some("#eab308"),
            "purple" => Some("#a855f7"),
            "orange" => Some("#f97316"),
            "pink" => Some("#ec4899"),
            "cyan" => Some("#06b6d4"),
            "primary" => Some("primary"),
            "secondary" => Some("secondary"),
            "accent" => Some("accent"),
            "success" => Some("success"),
            "warning" => Some("warning"),
            "error" => Some("error"),
            "info" => Some("info"),
            _ => None,
        };
        if let Some(hex) = palette {
            *color = hex.into();
        } else if !(name.len() == 7
            && name.starts_with('#')
            && name[1..].bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            fields.remove("color");
            warning = true;
        }
    }
    let denied = fields.remove("disallowedTools").unwrap_or(Value::Null);
    let original = fields.get("tools").unwrap_or(&Value::Null);
    let allowed = tools(original);
    let denied = tools(&denied);
    if original.is_object() {
        return warning;
    }
    if allowed.is_none() && denied.is_none() {
        fields.remove("tools");
        return warning;
    }
    let mut mapped = Map::new();
    if allowed.is_some() {
        mapped.extend(
            OPEN_CODE
                .iter()
                .map(|name| (name.to_string(), Value::Bool(false))),
        );
    }
    for (names, include) in [(allowed, true), (denied, false)] {
        for name in names.into_iter().flatten() {
            let lower = name.to_ascii_lowercase();
            let mapped_name = match lower.as_str() {
                "multiedit" | "notebookedit" => "edit",
                "ls" => "list",
                "agent" => "task",
                name => name,
            };
            if OPEN_CODE.contains(&mapped_name) {
                mapped.insert(mapped_name.into(), include.into());
            } else {
                warning = true;
            }
        }
    }
    fields.insert("tools".into(), Value::Object(mapped));
    warning
}

const OMP: &[&str] = &[
    "read",
    "bash",
    "edit",
    "ast_grep",
    "ast_edit",
    "ask",
    "debug",
    "ida",
    "eval",
    "github",
    "glob",
    "grep",
    "find",
    "lsp",
    "checkpoint",
    "rewind",
    "context_notes",
    "new_context",
    "security_scan",
    "task",
    "wait",
    "todo",
    "web_search",
    "write",
    "memory_edit",
    "retain",
    "recall",
    "reflect",
    "learn",
    "manage_skill",
];

fn omp_name(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "websearch" => "web_search",
        "webfetch" => "read",
        "todowrite" | "todoread" => "todo",
        "multiedit" | "notebookedit" => "edit",
        "ls" | "list" => "glob",
        "agent" => "task",
        "search" => "grep",
        lower => OMP
            .iter()
            .copied()
            .find(|tool| *tool == lower)
            .unwrap_or(name),
    }
}

fn omp(fields: &mut Map<String, Value>) -> bool {
    if fields.get("model").and_then(Value::as_str) == Some("inherit") {
        fields.remove("model");
    }
    let allow_value = fields.get("tools").unwrap_or(&Value::Null);
    let deny_value = fields.get("disallowedTools");
    let allowed = tools(allow_value);
    let denied = deny_value.and_then(tools).unwrap_or_default();
    if deny_value.is_some_and(|value| {
        tools(value).is_none()
            || value
                .as_array()
                .is_some_and(|items| items.iter().any(|item| !item.is_string()))
    }) || !allow_value.is_null() && allowed.is_none()
    {
        fields.remove("spawns");
        fields.insert("tools".into(), json!([]));
        return true;
    }
    if denied.is_empty() && allowed.is_none() {
        return false;
    }
    let mut warning = allowed.is_none() && !denied.is_empty();
    let allowed = allowed
        .as_deref()
        .filter(|items| !items.contains(&"*"))
        .unwrap_or(OMP);
    let mut selected = Vec::new();
    for name in allowed.iter().map(|name| omp_name(name)) {
        if !denied
            .iter()
            .any(|deny| *deny == "*" || omp_name(deny) == name)
            && !selected.contains(&name)
        {
            selected.push(name);
        }
    }
    if allow_value.to_string().contains('(') {
        selected.clear();
        warning = true;
    }
    let allows_task = selected.contains(&"task");
    let selected = json!(selected);
    if !allows_task && fields.get("spawns").is_some_and(|value| !value.is_null()) {
        fields.remove("spawns");
        warning = true;
    }
    fields.insert("tools".into(), selected);
    warning
}
