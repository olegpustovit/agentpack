//! What a tool call did, kept from the wire so a view can name it, count it, fold it and open it. The rules mirror the web's
//! activity.ts, mcp-call.ts, tool-title.ts and thread-view.tsx.
use super::{field, Kind, Row, ScriptCell};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;

// Enough for a source file; longer arguments are never shown whole.
const INPUT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tool {
    pub kind: Box<str>,
    /// The agent's own name for the tool, or server and tool of an MCP call.
    name: Box<str>,
    server: Box<str>,
    pub command: Box<str>,
    pub input: Value,
    pub edits: Vec<Edit>,
    /// When its last update arrived, in Unix milliseconds.
    pub end: i64,
    /// Set while the row's text is only a preview of what the tool returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<Box<Full>>,
}

/// Where the whole of a previewed output is: a file on the machine that ran the tool.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Full {
    /// Empty once the output was deleted and only the preview is left.
    pub sha: Box<str>,
    pub node: Box<str>,
}

impl Full {
    pub(super) fn of(payload: &Value) -> Option<Self> {
        let full = &payload["fullOutput"];
        full.is_object().then(|| Self { sha: field(full, "sha").into(), node: field(full, "node").into() })
    }
}

/// A full output as the thread shows it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub output: Box<str>,
    /// A script cell's result and error; empty for any other tool.
    pub result: Box<str>,
    pub error: Box<str>,
}

// shortcut: a frame lays out the whole text, so one output shows its first MiB; page it if that is ever too little.
const SHOWN_BYTES: usize = 1 << 20;

impl Loaded {
    /// Reads a stored output the way the event it came from would have been read.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let (mut text, result, error) = match super::cells::response(&value) {
            Some(response) => (response.output.into(), response.result, response.error),
            None => (output(&value), Box::default(), Box::default()),
        };
        if text.is_empty() {
            text = serde_json::to_string_pretty(&value).ok()?;
        }
        text.truncate(text.floor_char_boundary(SHOWN_BYTES.min(text.len())));
        Some(Self { output: text.into(), result, error })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub path: Box<str>,
    pub old: Box<str>,
    pub new: Box<str>,
}

pub struct Mcp<'a> {
    pub server: &'a str,
    pub tool: &'a str,
    pub args: Cow<'a, Value>,
    fallback: &'a str,
}

fn bounded(value: &Value) -> Value {
    match value {
        Value::String(text) if text.len() > INPUT_BYTES => Value::String(text[..text.floor_char_boundary(INPUT_BYTES)].into()),
        Value::Object(fields) => fields.iter().map(|(key, value)| (key.clone(), bounded(value))).collect(),
        _ => value.clone(),
    }
}

impl Tool {
    pub(super) fn heap_bytes(&self) -> usize {
        fn value_bytes(value: &Value) -> usize {
            match value {
                Value::String(text) => text.capacity(),
                Value::Array(values) => values.capacity() * size_of::<Value>()
                    + values.iter().map(value_bytes).sum::<usize>(),
                // Allow a full map node per entry as a conservative bound on its storage.
                Value::Object(fields) => fields.iter().map(|(name, value)| {
                    1024 + name.capacity() + value_bytes(value)
                }).sum(),
                _ => 0,
            }
        }
        self.kind.len() + self.name.len() + self.server.len() + self.command.len()
            + value_bytes(&self.input) + self.edits.capacity() * size_of::<Edit>()
            + self.edits.iter().map(|edit| edit.path.len() + edit.old.len() + edit.new.len()).sum::<usize>()
    }

    // ACP updates are partial: each field keeps its last value.
    pub(super) fn update(&mut self, payload: &Value, ts: i64) {
        for (target, value) in [
            (&mut self.kind, &payload["kind"]),
            (&mut self.command, &payload["command"]),
            (&mut self.name, &payload["_meta"]["claudeCode"]["toolName"]),
        ] {
            if let Some(text) = value.as_str() { *target = text.into(); }
        }
        let air = &payload["_meta"]["jetbrains"]["air"]["mcp"];
        if let (Some(server), Some(tool)) = (air["server"].as_str(), air["tool"].as_str()) {
            (self.server, self.name) = (server.into(), tool.into());
        }
        if !payload["rawInput"].is_null() { self.input = bounded(&payload["rawInput"]); }
        if let Some(content) = payload["content"].as_array() {
            self.edits = content.iter().filter(|block| block["type"] == "diff").map(|block| Edit {
                path: field(block, "path").trim().into(),
                old: field(block, "oldText").into(),
                new: if block["newTextFromInput"] == true { field(&self.input, "content") } else { field(block, "newText") }.into(),
            }).collect();
        }
        self.end = ts;
    }

    fn op(&self) -> &str { field(&self.input, "op") }

    /// The file it read or wrote.
    pub fn path(&self) -> Option<&str> {
        ["file_path", "path", "notebook_path"].iter().find_map(|key| self.input[*key].as_str())
    }

    /// The command as typed, without the shell that ran it.
    pub fn command(&self) -> &str {
        unwrap_shell(if self.command.is_empty() { field(&self.input, "command") } else { &self.command })
    }

    pub fn shell(&self) -> bool { matches!(self.kind.as_ref(), "execute" | "terminal") }

    /// The MCP call behind it, however the agent spells one.
    pub fn mcp<'a>(&'a self, title: &'a str) -> Option<Mcp<'a>> {
        let title = title.trim();
        let input = &self.input;
        let call = |server, tool, args| Some(Mcp { server, tool, args: Cow::Borrowed(args), fallback: "" });
        if !self.server.is_empty() && named(&self.server) && named(&self.name) { return call(&self.server, &self.name, input); }
        if let Some((server, tool)) = underscored(self.name.trim()) { return call(server, tool, input); }
        if let Some((server, tool)) = field(input, "path").strip_prefix("xd://").and_then(underscored) {
            return Some(Mcp { server, tool, args: Cow::Owned(serde_json::from_str(field(input, "content")).unwrap_or_default()), fallback: title });
        }
        for (server, tool, args) in [("server", "tool", "arguments"), ("ServerName", "ToolName", "Arguments"), ("providerIdentifier", "toolName", "args")] {
            if named(field(input, server)) && named(field(input, tool)) && (server != "server" || input.get(args).is_some() || title.starts_with("mcp.")) {
                return call(field(input, server), field(input, tool), &input[args]);
            }
        }
        if let Some((server, tool)) = title.strip_prefix("mcp.").and_then(|name| name.split_once('.')).filter(|(server, tool)| named(server) && named(tool)) {
            return call(server, tool, input.get("arguments").unwrap_or(input));
        }
        if let Some((server, tool)) = field(input, "tool_name").split_once("__").filter(|(server, tool)| named(server) && named(tool)) {
            return call(server, tool, &input["tool_input"]);
        }
        if let Some(tool) = title.strip_prefix("agentpack_").filter(|tool| named(tool)) { return call("agentpack", tool, input); }
        if let Some((server, tool)) = underscored(title) { return call(server, tool, input); }
        let (server, tool) = title.strip_prefix("Run mcp_")?.split_once('_').filter(|(server, tool)| named(server) && named(tool))?;
        Some(Mcp { server, tool, args: Cow::Borrowed(input), fallback: field(input, "toolSummary").trim() })
    }

    /// Its arguments on one line: a string as is, fields as key: value pairs.
    pub fn input_line(&self, title: &str) -> String {
        let args = self.mcp(title).map_or(Cow::Borrowed(&self.input), |call| call.args);
        match args.as_ref() {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Object(fields) => {
                let pairs: Vec<_> = fields.iter().map(|(key, value)| format!("{key}: {}", plain(value))).collect();
                pairs.join(", ").split_whitespace().collect::<Vec<_>>().join(" ")
            }
            other => other.to_string(),
        }
    }

    // An update whose call lies before the loaded window has no title or kind: name it from what it carries.
    pub fn title<'a>(&'a self, title: &'a str) -> &'a str {
        [title, &self.name, field(&self.input, "command"), field(&self.input, "description"), &self.kind]
            .into_iter().find(|text| !text.trim().is_empty()).unwrap_or("Tool")
    }
}

pub(crate) fn plain(value: &Value) -> Cow<'_, str> {
    match value {
        Value::Null => Cow::Borrowed(""),
        Value::String(text) => Cow::Borrowed(text),
        other => Cow::Owned(other.to_string()),
    }
}

fn named(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

// mcp__server__tool, or OMP's mcp__server_tool.
fn underscored(name: &str) -> Option<(&str, &str)> {
    let name = name.strip_prefix("mcp__")?;
    name.split_once("__").or_else(|| name.split_once('_')).filter(|(server, tool)| named(server) && named(tool))
}

/// A path's last part.
pub fn base(path: &str) -> &str { path.trim_end_matches('/').rsplit('/').next().unwrap_or(path) }

// /nix/…/bash -lc "cmd" reads as cmd, only when the whole string is one shell -c command.
fn unwrap_shell(command: &str) -> &str {
    let inner = || {
        let (shell, rest) = command.split_once(' ')?;
        matches!(base(shell), "sh" | "bash" | "zsh").then_some(())?;
        let rest = rest.strip_prefix("-lc ").or_else(|| rest.strip_prefix("-c "))?;
        if let Some(body) = rest.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')) { return (!body.contains('\'')).then_some(body); }
        let body = rest.strip_prefix('"')?.strip_suffix('"')?;
        let mut escaped = false;
        for byte in body.bytes() {
            if byte == b'"' && !escaped { return None; }
            escaped = byte == b'\\' && !escaped;
        }
        (!escaped).then_some(body)
    };
    inner().unwrap_or(command)
}

/// What a tool returned as text: its output, the agent's raw output, or its text content without the console fence.
pub(super) fn output(payload: &Value) -> String {
    if let Some(text) = payload["output"].as_str().filter(|text| !text.is_empty()) { return text.trim().into(); }
    let raw = &payload["rawOutput"];
    let error = raw["error"].as_str().or_else(|| raw["error"]["message"].as_str());
    if let Some(text) = raw.as_str().or(error).map(str::trim).filter(|text| !text.is_empty()) { return text.into(); }
    let texts = |blocks: &Value, text: fn(&Value) -> Option<&str>| {
        blocks.as_array().into_iter().flatten().filter_map(text).filter(|text| !text.trim().is_empty()).collect::<Vec<_>>().join("\n")
    };
    let raw = texts(&raw["result"]["content"], |block| block["text"].as_str());
    if !raw.is_empty() { return raw.trim().into(); }
    let text = texts(&payload["content"], |block| (block["type"] == "content" && block["content"]["type"] == "text").then(|| block["content"]["text"].as_str())?);
    let body = match text.strip_prefix("```").and_then(|rest| rest.split_once('\n')) {
        Some((language, body)) if language.bytes().all(|byte| byte.is_ascii_lowercase()) => body,
        _ => &text,
    };
    let body = body.trim_end();
    body.strip_suffix("```").unwrap_or(body).trim().into()
}

/// The first line of what a failed call said.
pub fn failure_reason(output: &str) -> &str {
    output.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with("```")).unwrap_or_default()
}

const LOOKS: [&str; 19] = ["rg", "grep", "cat", "ls", "head", "tail", "wc", "tree", "stat", "file", "pwd", "printenv", "which", "uname", "cd",
    "command -v", "go", "git", "find"];

// A shell command that only looks: no substitution, redirect, background job or mutating flag anywhere. Anything not recognised
// keeps its own row.
fn only_looks(command: &str) -> bool {
    let command = command.trim();
    if command.is_empty() || command.contains(['\r', '\n', '`']) || command.contains("$(") { return false; }
    // Quoted text is inert once substitution is ruled out; only a sed range keeps its meaning.
    let mut bare = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(at) = rest.find(['\'', '"']) {
        let (quote, body) = (rest.as_bytes()[at], &rest[at + 1..]);
        let Some(end) = body.bytes().enumerate().position(|(at, byte)| byte == quote && (quote == b'\'' || at == 0 || body.as_bytes()[at - 1] != b'\\')) else { return false };
        bare.push_str(&rest[..at]);
        let range = body[..end].strip_suffix('p').is_some_and(|range| range.starts_with(|char: char| char.is_ascii_digit())
            && range.bytes().all(|byte| byte.is_ascii_digit() || matches!(byte, b',' | b'$')));
        bare.push_str(if range && bare.ends_with("sed -n ") { "R" } else { "Q" });
        rest = &body[end + 1..];
    }
    bare.push_str(rest);
    let bare = bare.replace(" 2>&1", "").replace("2>/dev/null", "").replace("> /dev/null", "").replace(">/dev/null", "");
    if bare.contains(['<', '>', '\\']) || bare.replace("&&", ";").contains('&') { return false; }
    bare.replace("&&", ";").split([';', '|']).map(str::trim).filter(|part| !part.is_empty()).all(|part| {
        if part == "sed -n R" || part.starts_with("sed -n R ") { return true; }
        let Some(word) = LOOKS.iter().find(|word| part.strip_prefix(**word).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))) else { return false };
        let rest = part[word.len()..].trim_start();
        let first = rest.split(' ').next().unwrap_or_default();
        match *word {
            "go" => matches!(first, "version" | "doc" | "list"),
            "git" if first == "branch" => rest[6..].split_whitespace().all(|flag| matches!(flag, "--list" | "--show-current" | "-a" | "-r" | "-v" | "-vv")),
            "git" => matches!(first, "log" | "show" | "status" | "diff" | "grep" | "blame"),
            "find" => !["-delete", "-exec", "-ok", "-fprint", "-fls"].iter().any(|flag| rest.contains(flag)),
            _ => true,
        }
    })
}

impl Row {
    pub fn tool(&self) -> Option<&Tool> {
        match self.extra.as_deref() { Some(super::Extra::Tool(tool)) => Some(tool), _ => None }
    }

    pub fn failed(&self) -> bool {
        self.cell.as_ref().map_or(self.status == "failed", |cell| !cell.error.is_empty())
    }

    /// A read, search or listing, which folds with its neighbours.
    pub fn explores(&self) -> bool {
        let Some(tool) = self.tool().filter(|tool| self.cell.is_none() && self.status != "failed" && tool.mcp(&self.title).is_none()) else { return false };
        matches!(tool.kind.as_ref(), "read" | "search" | "list") || (tool.shell() && only_looks(tool.command()))
    }

    /// What an exploring row looked at.
    pub fn explored(&self) -> String {
        let Some(tool) = self.tool() else { return String::new() };
        if let Some(path) = tool.path() { return base(path).into(); }
        if tool.shell() && !tool.command().is_empty() {
            let files: Vec<_> = tool.command().split(|char: char| !(char.is_ascii_alphanumeric() || "_./-".contains(char)))
                .filter(|word| word.rsplit_once('.').is_some_and(|(name, ext)| !name.is_empty() && (1..=5).contains(&ext.len()) && ext.bytes().all(|byte| byte.is_ascii_lowercase())))
                .map(base).collect();
            return if files.is_empty() { tool.command().split(' ').next().unwrap_or_default().into() } else { files.join(", ") };
        }
        let title = tool.title(&self.title);
        let lower = title.to_ascii_lowercase();
        let cut = ["read file ", "search for ", "list files in "].iter().find(|prefix| lower.starts_with(**prefix)).map_or(0, |prefix| prefix.len());
        title[cut..].trim_matches('\'').into()
    }
}

/// "Ran 9 · read 4 · edited 2 files": what a run of tools did, by verb, each tool counted once.
pub fn activity<'a>(rows: impl Iterator<Item = &'a Row>) -> String {
    let (mut commands, mut reads, mut searches, mut other) = (0, 0, 0, 0);
    let mut files: Vec<&str> = Vec::new();
    let mut servers: Vec<(&str, usize)> = Vec::new();
    let mut count = |row: &'a Row| {
        let Some(tool) = row.tool() else { return other += 1 };
        if let Some(call) = tool.mcp(&row.title) {
            match servers.iter_mut().find(|(server, _)| *server == call.server) {
                Some((_, count)) => *count += 1,
                None => servers.push((call.server, 1)),
            }
            return;
        }
        let mut edited = |path: &'a str| if !files.contains(&path) { files.push(path) };
        match (tool.op(), tool.kind.as_ref()) {
            ("write" | "edit", _) => match tool.path() { Some(path) => edited(path), None => other += 1 },
            (_, "execute" | "terminal") => commands += 1,
            _ if tool.input["command"].is_string() => commands += 1,
            ("read", _) | (_, "read") => reads += 1,
            (_, "search" | "list") => searches += 1,
            (_, "edit") if !tool.edits.is_empty() => for edit in &tool.edits { edited(if edit.path.is_empty() { "change" } else { &edit.path }) },
            _ => other += 1,
        }
    };
    for row in rows {
        match &row.cell {
            Some(cell) => cell.calls.iter().map(|(_, call)| call).filter(|call| !waits(call)).for_each(&mut count),
            None => count(row),
        }
    }
    let plural = |count: usize, noun: &str| format!("{count} {noun}{}", if count == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    for (count, verb) in [(commands, "ran"), (reads, "read"), (searches, "searched")] {
        if count > 0 { parts.push(format!("{verb} {count}")); }
    }
    if !files.is_empty() { parts.push(format!("edited {}", plural(files.len(), "file"))); }
    parts.extend(servers.iter().map(|(server, count)| plural(*count, &format!("{server} call"))));
    if other > 0 { parts.push(plural(other, "tool")); }
    let mut text = parts.join(" · ");
    if let Some(first) = text.get_mut(..1) { first.make_ascii_uppercase(); }
    text
}

/// A script's wait for its own cell, which is not work of its own.
pub fn waits(call: &Row) -> bool {
    call.title == "wait_cell" || call.tool().and_then(|tool| tool.mcp(&call.title)).is_some_and(|call| call.server == "agentpack" && call.tool == "wait_cell")
}

/// "14.2k", "84k", "912".
pub fn compact(count: i64) -> crate::text::Text {
    match count {
        10_000.. => crate::text!("{}k", (count as f64 / 1000.0).round()),
        1000.. => crate::text!("{:.1}k", count as f64 / 1000.0),
        _ => crate::text!("{count}"),
    }
}

/// The bold headlines Codex sends as a whole thought ("**Checking logs**"); empty for prose.
pub fn thought_steps(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
        .map(|line| line.strip_prefix("**")?.strip_suffix("**").filter(|step| !step.is_empty() && !step.contains("**")))
        .collect::<Option<_>>().unwrap_or_default()
}

/// A thought's one line: its latest headline, or its first sentence.
pub fn thought_gist(text: &str) -> String {
    if let Some(step) = thought_steps(text).last() { return (*step).into(); }
    fn marker(line: &str) -> Option<&str> {
        let digits = line.trim_start_matches(|char: char| char.is_ascii_digit());
        let rest = if digits.len() < line.len() { digits.strip_prefix(['.', ')']) } else { line.strip_prefix(['-', '*', '+']) };
        rest.filter(|rest| rest.starts_with(' ')).map(str::trim_start)
    }
    let mut block = String::new();
    for raw in text.lines() {
        let line = raw.trim_start().trim_start_matches(['>', '#']).trim();
        if line.is_empty() || (!block.is_empty() && marker(line).is_some()) {
            if block.is_empty() { continue; }
            break;
        }
        if !block.is_empty() { block.push(' '); }
        block.push_str(if block.is_empty() { marker(line).unwrap_or(line) } else { line });
    }
    let plain = block.replace(['*', '_', '`'], "").split_whitespace().collect::<Vec<_>>().join(" ");
    let end = plain.char_indices().find(|(at, char)| matches!(char, '.' | '!' | '?') && plain[at + 1..].chars().next().is_none_or(char::is_whitespace));
    end.map_or(plain.as_str(), |(at, _)| &plain[..=at]).into()
}

struct Call<'a> {
    verb: &'static str,
    noun: &'static str,
    target: Cow<'a, str>,
    whole: bool,
}

fn call(row: &Row) -> Call<'_> {
    let Some(tool) = row.tool() else { return Call { verb: "Called", noun: "tool", target: row.title.as_str().into(), whole: true } };
    if let Some(call) = tool.mcp(&row.title) {
        return Call { verb: "Called", noun: "tool", target: format!("{}.{}", call.server, call.tool).into(), whole: false };
    }
    let op = if tool.op().is_empty() { &tool.kind } else { tool.op() };
    let title = tool.title(&row.title);
    if let Some(verb) = match op { "read" => Some("Read"), "write" => Some("Wrote"), "edit" => Some("Edited"), _ => None } {
        return Call { verb, noun: "file", target: tool.path().unwrap_or(title).into(), whole: tool.path().is_none() };
    }
    let command = tool.command();
    if !command.is_empty() || matches!(op, "execute" | "terminal") {
        return Call { verb: "Ran", noun: "command", target: if command.is_empty() { unwrap_shell(title) } else { command }.into(), whole: false };
    }
    Call { verb: "Called", noun: "tool", target: title.into(), whole: true }
}

impl ScriptCell {
    pub fn calls(&self) -> impl DoubleEndedIterator<Item = &Row> { self.calls.iter().map(|(_, call)| call).filter(|call| !waits(call)) }

    /// The label of the call a running script is in, or of the script itself.
    pub fn running_label(&self) -> String {
        let current = self.calls().rfind(|call| call.status == "in_progress");
        format!("Running {}", current.map_or(Cow::Borrowed("script"), |row| call(row).target))
    }

    /// "Read a.rs, Ran cargo test", or counts when it made more than three calls.
    pub fn summary(&self) -> String {
        if !self.error.is_empty() { return format!("Script failed: {}", self.error); }
        let current = self.calls().rfind(|call| self.running && call.status == "in_progress").map(|row| row.id);
        if self.running && current.is_none() { return "Running script".into(); }
        let rows: Vec<_> = self.calls().collect();
        if rows.is_empty() { return "Ran script".into(); }
        let mut labels: Vec<String> = Vec::new();
        if rows.len() <= 3 {
            labels.extend(rows.into_iter().map(|row| {
                let Call { verb, target, whole, .. } = call(row);
                if current == Some(row.id) { format!("Running {target}") } else if whole { target.into() } else { format!("{verb} {target}") }
            }));
        } else {
            let mut counts: Vec<(&str, &str, usize)> = Vec::new();
            for row in rows.into_iter().filter(|row| current != Some(row.id)) {
                let Call { verb, noun, .. } = call(row);
                match counts.iter_mut().find(|(old, ..)| *old == verb) { Some(entry) => entry.2 += 1, None => counts.push((verb, noun, 1)) }
            }
            labels.extend(counts.iter().map(|(verb, noun, count)| format!("{verb} {count} {noun}{}", if *count == 1 { "" } else { "s" })));
            if current.is_some() { labels.push(self.running_label()); }
        }
        labels.join(", ")
    }
}

/// Where a started app answers, or what a failed start says on its row.
pub fn started_app(output: &str) -> (Option<Box<str>>, String) {
    let app: Value = serde_json::from_str(output).unwrap_or_default();
    if app["state"] == "running" { return (app["url"].as_str().map(Into::into), String::new()); }
    if app["state"] != "failed" { return (None, String::new()); }
    let step = match field(&app, "error_code") {
        code if code.starts_with("prepare") => "Prepare failed".into(),
        "timeout" => "Timed out".into(),
        "port_busy" => format!("Port {} is busy", plain(&app["port"])),
        _ => String::from("Failed"),
    };
    let exit = (!app["exit_code"].is_null()).then(|| format!("exit {}", app["exit_code"]));
    let trace = app["trace_id"].as_str().map(|trace| format!("Trace {trace}"));
    (None, [Some(step), exit, trace].into_iter().flatten().collect::<Vec<_>>().join(" · "))
}

/// What a tool under way is doing, for the Working line.
pub fn running_label(row: &Row) -> String {
    if let Some(cell) = &row.cell { return cell.running_label(); }
    let Some(tool) = row.tool() else { return format!("Running {}", row.title) };
    if let Some(call) = tool.mcp(&row.title) {
        if call.server == "agentpack" && call.tool == "start_app" {
            if let Some(name) = call.args["name"].as_str() { return format!("Starting {name}"); }
        }
    }
    let command = if tool.command.is_empty() { field(&tool.input, "command") } else { &tool.command };
    let title = tool.title(&row.title);
    format!("Running {}", if !command.is_empty() { command } else if title == "Tool" { "a tool" } else { title })
}

const AGENTPACK: [(&str, &str); 39] = [
    ("get_attention", "Checked what needs you"), ("wait", "Waited for"), ("read_conversation", "Read chat"), ("send_message", "Sent a message to"),
    ("send_prompt", "Sent a message to"), ("respond_permission", "Answered a permission in"), ("answer_question", "Answered a question in"),
    ("cancel", "Cancelled the turn in"), ("fork_session", "Forked"), ("run_helper", "Started a helper"), ("get_usage", "Read usage"),
    ("get_limits", "Read plan limits"), ("show", "Showed a card"), ("ask", "Asked"), ("reply", "Replied"), ("cancel_task", "Cancelled a task"),
    ("tasks", "Read tasks"), ("list_issues", "Listed issues"), ("get_issue", "Read issue"), ("get_trace", "Read a trace"),
    ("resolve_issue", "Resolved issue"), ("list_nodes", "Listed machines"), ("list_sessions", "Listed chats"), ("list_recent_folders", "Listed recent folders"),
    ("start_session", "Started a chat in"), ("stop_session", "Stopped"), ("restart_session", "Restarted"), ("read_terminal", "Read the terminal of"),
    ("write_terminal", "Typed into"), ("list_packages", "Listed packages in"), ("install_package", "Installed"), ("list_apps", "Listed apps"),
    ("define_app", "Defined app"), ("set_project_env", "Set"), ("start_app", "Started app"), ("stop_app", "Stopped app"), ("read_app_logs", "Read logs of"),
    ("list_project_artifacts", "Listed local skills in"), ("save_project_package", "Saved"),
];

/// An MCP call's verb and its object. The lookups name chats and machines.
pub fn mcp_label(call: &Mcp<'_>, pending: bool, session: &dyn Fn(&str) -> String, machine: &dyn Fn(&str) -> String) -> (String, String) {
    let Some((_, verb)) = AGENTPACK.iter().find(|(tool, _)| call.server == "agentpack" && *tool == call.tool) else {
        let detail = if call.fallback.is_empty() { call.server.into() } else { format!("{} · {}", call.server, call.fallback) };
        return (call.tool.replace(['_', '-'], " ").split_whitespace().collect::<Vec<_>>().join(" "), detail);
    };
    let text = |key: &str| field(&call.args, key).trim();
    let list = |key: &str| call.args[key].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|id| !id.trim().is_empty()).collect::<Vec<_>>();
    let folder = ["directory", "folder", "path"].iter().map(|key| text(key)).find(|text| !text.is_empty()).unwrap_or_default();
    let mut waits: Vec<_> = list("session_ids").into_iter().map(session).collect();
    match list("task_ids").len() { 0 => {} 1 => waits.push("1 task".into()), count => waits.push(format!("{count} tasks")) }
    let spec = match call.tool {
        "install_package" if text("spec").starts_with("library/") => "a Library package".into(),
        "install_package" => text("spec").into(),
        "save_project_package" => format!("{} to the Library", text("name")),
        tool if tool.ends_with("_app") || matches!(tool, "read_app_logs" | "set_project_env") => text("name").to_owned(),
        _ => String::new(),
    };
    let mut target = Vec::new();
    let mut push = |text: String| if !text.is_empty() { target.push(text) };
    if !text("session_id").is_empty() { push(session(text("session_id"))); }
    push(waits.join(", "));
    let named = !spec.is_empty();
    push(spec);
    if !folder.is_empty() {
        push(if !named { base(folder).into() } else { format!("{} {}", if call.tool == "save_project_package" { "from" } else { "in" }, base(folder)) });
    }
    if call.tool.ends_with("issue") { push(["fingerprint", "issue_id", "id"].iter().map(|key| text(key)).find(|text| !text.is_empty()).unwrap_or_default().into()); }
    push(match call.tool { "get_trace" => text("trace_id"), "cancel_task" | "cancel" => text("task_id"), "list_issues" => text("status"), "show" => text("title"), _ => "" }.into());
    if !text("node").is_empty() { push(format!("on {}", machine(text("node")))); }
    let mut detail = target.join(" ");
    if let Some(quote) = ["text", "prompt", "answer", "task"].iter().map(|key| text(key)).find(|text| !text.is_empty()) {
        if !detail.is_empty() { detail.push_str(" · "); }
        detail.push_str(&format!("“{}”", quote.lines().next().unwrap_or_default()));
    }
    let restart = call.args["restart"] == true;
    let verb = match call.tool {
        "define_app" if call.args.get("app").is_some_and(Value::is_null) => "Removed app",
        "cancel" if !text("task_id").is_empty() => "Cancelled a task",
        "start_app" => match (pending, restart) { (true, true) => "Restarting app", (true, false) => "Starting app", (false, true) => "Restarted app", _ => "Started app" },
        _ => verb,
    };
    (verb.into(), if detail.is_empty() { call.fallback.into() } else { detail })
}

/// Whether a row belongs to its turn's work line.
pub fn work(row: &Row) -> bool { matches!(row.kind, Kind::Tool | Kind::Thought) }

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Conversation;
    use serde_json::json;

    fn row(payload: Value) -> Row {
        let mut chat = Conversation::default();
        let mut payload = payload;
        payload["toolCallId"] = "t".into();
        chat.ingest(json!({"seq": 1, "ts": 1000, "kind": "tool_call", "payload": payload}).to_string().as_bytes()).unwrap();
        chat.rows()[0].clone()
    }

    #[test]
    fn a_turns_tools_are_counted_by_verb() {
        let rows = [
            row(json!({"kind": "execute", "title": "cargo test", "command": "cargo test"})),
            row(json!({"kind": "read", "title": "Read a.rs"})),
            row(json!({"kind": "read", "title": "Read b.rs"})),
            row(json!({"kind": "search", "title": "Search x"})),
            row(json!({"kind": "edit", "title": "Edit", "content": [{"type": "diff", "path": "a.rs", "oldText": "a", "newText": "b"}]})),
            row(json!({"title": "mcp__linear__list_issues", "rawInput": {}})),
        ];
        assert_eq!(activity(rows.iter()), "Ran 1 · read 2 · searched 1 · edited 1 file · 1 linear call");
    }

    #[test]
    fn commands_that_only_look_fold_and_others_do_not() {
        for command in ["rg foo src | head -5", "git log --oneline -5", "sed -n '1,20p' a.rs", "cat a.rs 2>/dev/null; ls", "bash -lc \"ls -la\"", "git branch -a"] {
            assert!(row(json!({"kind": "execute", "title": "x", "command": command})).explores(), "{command}");
        }
        for command in ["cargo test", "echo hi > a", "cat $(ls)", "find . -delete", "git commit -m x", "sed -i s/a/b/ x", "ls & rm x", "git branch topic"] {
            assert!(!row(json!({"kind": "execute", "title": "x", "command": command})).explores(), "{command}");
        }
    }

    #[test]
    fn mcp_calls_are_named_whichever_way_the_agent_spells_them() {
        for payload in [
            json!({"title": "mcp__agentpack__read_conversation", "rawInput": {"session_id": "session-a"}}),
            json!({"title": "Read", "_meta": {"claudeCode": {"toolName": "mcp__agentpack__read_conversation"}}, "rawInput": {"session_id": "session-a"}}),
            json!({"title": "x", "rawInput": {"server": "agentpack", "tool": "read_conversation", "arguments": {"session_id": "session-a"}}}),
            json!({"title": "x", "rawInput": {"path": "xd://mcp__agentpack_read_conversation", "content": "{\"session_id\":\"session-a\"}"}}),
            json!({"title": "agentpack_read_conversation", "rawInput": {"session_id": "session-a"}}),
        ] {
            let row = row(payload.clone());
            let call = row.tool().unwrap().mcp(&row.title).unwrap_or_else(|| panic!("{payload}"));
            let label = mcp_label(&call, false, &|_| "Port fix".into(), &str::to_owned);
            assert_eq!(label, ("Read chat".into(), "Port fix".into()), "{payload}");
        }
        assert!(row(json!({"title": "Read file", "kind": "read"})).tool().unwrap().mcp("Read file").is_none());
    }

    #[test]
    fn thoughts_read_as_their_last_headline_or_first_sentence() {
        assert_eq!(thought_gist("**Checking logs**\n\n**Reading code**"), "Reading code");
        assert_eq!(thought_gist("> The client redials. It starts at 0."), "The client redials.");
        assert_eq!(thought_gist("1. First\n2. Second"), "First");
        assert_eq!((compact(912), compact(4_520), compact(84_200)), ("912".into(), "4.5k".into(), "84k".into()));
    }
}
