use super::super::{
    Error, Handle, Package, document, io_error, libraries, rejected, write_rendered,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const STAGE_COMMAND: u32 = 14;
const ASSETS: &str = "hooks/_packages";
const EVENTS: &[&str] = &[
    "SessionStart",
    "Setup",
    "UserPromptSubmit",
    "UserPromptExpansion",
    "PreToolUse",
    "PermissionRequest",
    "PermissionDenied",
    "PostToolUse",
    "PostToolUseFailure",
    "PostToolBatch",
    "Notification",
    "MessageDisplay",
    "SubagentStart",
    "SubagentStop",
    "TaskCreated",
    "TaskCompleted",
    "Stop",
    "StopFailure",
    "TeammateIdle",
    "InstructionsLoaded",
    "ConfigChange",
    "CwdChanged",
    "DirectoryAdded",
    "FileChanged",
    "WorktreeCreate",
    "WorktreeRemove",
    "PreCompact",
    "PostCompact",
    "PreModelSwitch",
    "PostModelSwitch",
    "Elicitation",
    "ElicitationResult",
    "SessionEnd",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Claude,
    Cursor,
    Codex,
}

fn cursor_event(name: &str) -> Option<&str> {
    Some(match name {
        "sessionStart" => "SessionStart",
        "sessionEnd" => "SessionEnd",
        "preToolUse" => "PreToolUse",
        "postToolUse" => "PostToolUse",
        "postToolUseFailure" => "PostToolUseFailure",
        "subagentStart" => "SubagentStart",
        "subagentStop" => "SubagentStop",
        "beforeSubmitPrompt" => "UserPromptSubmit",
        "preCompact" => "PreCompact",
        "stop" => "Stop",
        "beforeShellExecution"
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

fn event_name(name: &str, dialect: Dialect) -> Option<&str> {
    if dialect == Dialect::Cursor {
        return cursor_event(name);
    }
    cursor_event(name).or(Some(match name {
        "pre-tool-use" => "PreToolUse",
        "post-tool-use" => "PostToolUse",
        "user-prompt-submit" => "UserPromptSubmit",
        "subagent-stop" => "SubagentStop",
        "session-start" => "SessionStart",
        "session-end" => "SessionEnd",
        "pre-compact" => "PreCompact",
        "notification" => "Notification",
        "permission-request" => "PermissionRequest",
        _ => name,
    }))
}

#[derive(Default)]
pub(in crate::pm::frozen::unix) struct Hooks {
    events: BTreeMap<(String, bool, String, String), Vec<Value>>,
    library: Option<Handle>,
    has_selected_hooks: bool,
}

impl Hooks {
    pub(in crate::pm::frozen::unix) fn collect(
        &mut self,
        pm: &mut Handle,
        snapshot: &Path,
        stage: &Path,
        published: &Path,
        package: &Package,
    ) -> Result<bool, Error> {
        let key = &package.cache_key;
        let module = &package.module;
        let bare_skill = package.kind == "skill";
        let sources = package_sources(snapshot, module)?;
        let selected = [Dialect::Claude, Dialect::Cursor, Dialect::Codex]
            .into_iter()
            .find(|candidate| {
                sources.iter().any(|(_, root, dialect)| {
                    dialect == candidate
                        && root["hooks"].as_object().is_some_and(|events| {
                            events.iter().any(|(name, groups)| {
                                event_name(name, *dialect).is_some_and(|event| {
                                    (*dialect == Dialect::Cursor || EVENTS.contains(&event))
                                        && has_handler(groups, *dialect)
                                })
                            })
                        })
                })
            });
        if sources.is_empty() {
            return Ok(false);
        }
        let stage_assets = stage.join(ASSETS).join(key);
        let published_assets = published.join(ASSETS).join(key);
        let mut planned = Vec::new();
        let mut offset = 0;
        for (relative, root, dialect) in sources {
            let mut next_offset = offset;
            let events = root["hooks"]
                .as_object()
                .ok_or_else(|| rejected(format!("missing hooks object in {module}")))?;
            for (index, (name, groups)) in events.iter().enumerate() {
                let event_index = offset + index;
                let Some(event) = event_name(name, dialect) else {
                    continue;
                };
                let supported = EVENTS.contains(&event);
                if Some(dialect) != selected || !supported {
                    if (dialect == Dialect::Cursor || supported) && has_handler(groups, dialect) {
                        next_offset = event_index + 1;
                    }
                    continue;
                }
                let groups = groups
                    .as_array()
                    .ok_or_else(|| rejected(format!("invalid hook groups in {module}")))?;
                for (group_index, group) in groups.iter().enumerate() {
                    let mut group = group
                        .as_object()
                        .cloned()
                        .ok_or_else(|| rejected(format!("invalid matcher group in {module}")))?;
                    let matcher = group
                        .get("matcher")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned);
                    let handlers = if dialect == Dialect::Cursor {
                        group.remove("matcher");
                        group.entry("type").or_insert_with(|| "command".into());
                        let handler = std::mem::take(&mut group);
                        if let Some(matcher) = &matcher {
                            group.insert("matcher".into(), matcher.as_str().into());
                        }
                        vec![Value::Object(handler)]
                    } else {
                        if matcher.is_none() {
                            group.remove("matcher");
                        }
                        group
                            .remove("hooks")
                            .and_then(|value| value.as_array().cloned())
                            .ok_or_else(|| {
                                rejected(format!("missing matcher group hooks in {module}"))
                            })?
                    };
                    for (hook_index, handler) in handlers.into_iter().enumerate() {
                        let mut handler = handler
                            .as_object()
                            .cloned()
                            .ok_or_else(|| rejected(format!("invalid hook handler in {module}")))?;
                        let kind = handler
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        match kind {
                            "command" => {
                                let mut command = Map::new();
                                let value = handler
                                    .remove("command")
                                    .filter(Value::is_string)
                                    .ok_or_else(|| {
                                        rejected(format!("command hook has no command in {module}"))
                                    })?;
                                command.insert("command".into(), value);
                                if let Some(args) = handler
                                    .remove("args")
                                    .and_then(|value| value.as_array().cloned())
                                {
                                    if !args.iter().all(Value::is_string) {
                                        return Err(rejected(format!(
                                            "command hook arguments must be strings in {module}"
                                        )));
                                    }
                                    if !args.is_empty() {
                                        command.insert("args".into(), args.into());
                                    }
                                }
                                if let Some(timeout) =
                                    handler.get("timeout").and_then(Value::as_u64)
                                {
                                    command.insert("timeout_secs".into(), timeout.into());
                                } else {
                                    handler.remove("timeout");
                                }
                                let filename = format!(
                                    "{event_index:03}-{group_index:03}-{hook_index:03}.json"
                                );
                                let spec = published_assets.join("specs").join(&filename);
                                let mut contents = json!({"target":"claude", "event": event, "working_dir": published_assets.join("package"), "handler":{"Command":command}});
                                if let Some(matcher) = &matcher {
                                    contents["matcher"] = matcher.as_str().into();
                                }
                                let contents = crate::pm::go_json_escapes(
                                    &serde_json::to_string_pretty(&contents).unwrap(),
                                ) + "\n";
                                planned.push((filename, contents));
                                let executable = std::env::current_exe()
                                    .and_then(fs::canonicalize)
                                    .map_err(|error| io_error(published, error))?;
                                if self.library.is_none() {
                                    self.library =
                                        Some(libraries::load_pinned("harness_claude")?.allocate()?);
                                }
                                let (status, [data]) = self.library.as_mut().unwrap().invoke(
                                    STAGE_COMMAND,
                                    &[
                                        executable.as_os_str().as_encoded_bytes(),
                                        spec.as_os_str().as_encoded_bytes(),
                                    ],
                                    1 << 16,
                                )?;
                                let command = data
                                    .strip_prefix(b"plan\0")
                                    .filter(|_| status == ap_abi::ERR_OK)
                                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                                    .ok_or_else(|| {
                                        rejected("pinned Claude library cannot stage command hooks")
                                    })?;
                                if dialect != Dialect::Claude {
                                    handler.retain(|key, _| {
                                        matches!(key.as_str(), "type" | "timeout")
                                    });
                                }
                                handler.insert("command".into(), command.into());
                            }
                            "http" if handler.get("url").is_some_and(Value::is_string) => (),
                            "prompt" if handler.get("prompt").is_some_and(Value::is_string) => (),
                            "agent" => {
                                let instruction = handler.remove("instruction");
                                if !handler.get("prompt").is_some_and(Value::is_string) {
                                    let prompt =
                                        instruction.filter(Value::is_string).ok_or_else(|| {
                                            rejected(format!(
                                                "agent hook has no prompt in {module}"
                                            ))
                                        })?;
                                    handler.insert("prompt".into(), prompt);
                                }
                            }
                            "http" | "prompt" => {
                                return Err(rejected(format!(
                                    "invalid native hook payload in {module}"
                                )));
                            }
                            _ => continue,
                        }
                        let mut group = group.clone();
                        group.insert("hooks".into(), json!([handler]));
                        next_offset = event_index + 1;
                        self.events
                            .entry((event.into(), bare_skill, module.clone(), relative.clone()))
                            .or_default()
                            .push(group.into());
                    }
                }
            }
            offset = next_offset;
        }
        if selected.is_some() {
            self.has_selected_hooks = true;
            let package = stage_assets.join("package");
            fs::create_dir_all(&package).map_err(|error| io_error(&package, error))?;
            let entries = fs::read_dir(snapshot)
                .and_then(|entries| {
                    entries
                        .map(|entry| entry.map(|entry| entry.file_name()))
                        .collect::<std::io::Result<Vec<_>>>()
                })
                .map_err(|error| io_error(snapshot, error))?;
            crate::launch::copy_seed_using(pm, snapshot, &package, &entries)?;
            if !planned.is_empty() {
                let specs = stage_assets.join("specs");
                fs::create_dir(&specs).map_err(|error| io_error(&specs, error))?;
                for (name, contents) in planned {
                    write_rendered(&specs.join(name), contents)?;
                }
            }
        }
        Ok(true)
    }

    pub(in crate::pm::frozen::unix) fn write(self, stage: &Path) -> Result<(), Error> {
        if !self.has_selected_hooks {
            return Ok(());
        }
        let mut events = BTreeMap::<_, Vec<Value>>::new();
        for ((event, _, _, _), groups) in self.events {
            events.entry(event).or_default().extend(groups);
        }
        let path = stage.join("hooks/hooks.json");
        let contents = serde_json::to_string_pretty(&json!({"hooks": events})).unwrap();
        write_rendered(&path, crate::pm::go_json_escapes(&contents) + "\n")
    }
}

// Native-only hooks still reserve their positions in the package's spec filenames.
fn has_handler(groups: &Value, dialect: Dialect) -> bool {
    let Some(groups) = groups.as_array() else {
        return false;
    };
    let valid = |handler: &Value| {
        let kind = handler["type"]
            .as_str()
            .unwrap_or(if dialect == Dialect::Cursor {
                "command"
            } else {
                ""
            });
        match kind {
            "command" => handler["command"].is_string(),
            "http" => handler["url"].is_string(),
            "prompt" => handler["prompt"].is_string(),
            "agent" => handler["prompt"].is_string() || handler["instruction"].is_string(),
            _ => false,
        }
    };
    groups.iter().any(|group| {
        if dialect == Dialect::Cursor {
            valid(group)
        } else {
            group["hooks"]
                .as_array()
                .is_some_and(|handlers| handlers.iter().any(valid))
        }
    })
}

fn package_sources(snapshot: &Path, module: &str) -> Result<Vec<(String, Value, Dialect)>, Error> {
    let root = snapshot
        .canonicalize()
        .map_err(|error| io_error(snapshot, error))?;
    let mut files = BTreeSet::new();
    let read = |relative: &str, files: &mut BTreeSet<_>| -> Result<Option<Value>, Error> {
        let path = root.join(relative);
        let canonical = match path.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(&path, error)),
        };
        if !canonical.starts_with(&root) || !files.insert(canonical.clone()) {
            return Ok(None);
        }
        document(&canonical)?
            .map(|bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|_| rejected(format!("invalid hook JSON in {module}: {relative}")))
            })
            .transpose()
    };
    let mut sources = Vec::new();
    let default = "hooks/hooks.json";
    if let Some(value) = read(default, &mut files)? {
        let dialect = if value["hooks"].as_object().is_some_and(|events| {
            !events.keys().any(|name| EVENTS.contains(&name.as_str()))
                && events.keys().any(|name| cursor_event(name).is_some())
        }) {
            Dialect::Cursor
        } else {
            Dialect::Claude
        };
        sources.push((default.into(), value, dialect));
    }
    for (vendor, dialect) in [
        ("omp", Dialect::Claude),
        ("codex", Dialect::Codex),
        ("cursor", Dialect::Cursor),
        ("claude", Dialect::Claude),
    ] {
        let manifest = format!(".{vendor}-plugin/plugin.json");
        let Some(doc) = read(&manifest, &mut files)? else {
            continue;
        };
        let declared = &doc["hooks"];
        if dialect == Dialect::Codex
            && (declared.is_null() || declared.as_array().is_some_and(Vec::is_empty))
        {
            if let Some(value) = read("hooks.json", &mut files)? {
                sources.push(("hooks.json".into(), value, dialect));
            }
        }
        let items = declared
            .as_array()
            .map_or_else(|| std::slice::from_ref(declared), Vec::as_slice);
        for reference in items.iter().filter_map(Value::as_str) {
            if reference.starts_with(['/', '\\']) || reference.contains(':') {
                continue;
            }
            if let Ok(relative) =
                crate::cli::definition::mode::normalize_relative_selector(reference)
            {
                if let Some(value) = read(&relative, &mut files)? {
                    sources.push((relative, value, dialect));
                }
            }
        }
        for (index, value) in items.iter().filter(|value| value.is_object()).enumerate() {
            let value = if value["hooks"].is_object() {
                value.clone()
            } else {
                json!({"hooks": value})
            };
            sources.push((format!("{manifest}#hooks[{index}]"), value, dialect));
        }
    }
    Ok(sources)
}
