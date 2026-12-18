use super::super::{Error, Handle, document, io_error, libraries, rejected, write_rendered};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fs, path::Path};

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

#[derive(Default)]
pub(in crate::pm::frozen::unix) struct Hooks {
    events: BTreeMap<(String, String), Vec<Value>>,
    library: Option<Handle>,
}

impl Hooks {
    pub(in crate::pm::frozen::unix) fn collect(
        &mut self,
        pm: &mut Handle,
        snapshot: &Path,
        stage: &Path,
        published: &Path,
        key: &str,
        module: &str,
    ) -> Result<bool, Error> {
        let source = snapshot.join("hooks/hooks.json");
        let Some(data) = document(&source)? else {
            return Ok(false);
        };
        let stage_assets = stage.join(ASSETS).join(key);
        let published_assets = published.join(ASSETS).join(key);
        let root = serde_json::from_slice::<Value>(&data)
            .map_err(|_| rejected(format!("invalid hook JSON in {module}")))?;
        let events = root["hooks"]
            .as_object()
            .ok_or_else(|| rejected(format!("missing hooks object in {module}")))?;
        let mut planned = Vec::new();
        for (event_index, (event, groups)) in events.iter().enumerate() {
            if !EVENTS.contains(&event.as_str()) {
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
                let handlers = group
                    .remove("hooks")
                    .and_then(|value| value.as_array().cloned())
                    .ok_or_else(|| rejected(format!("missing matcher group hooks in {module}")))?;
                let matcher = group
                    .get("matcher")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned);
                if matcher.is_none() {
                    group.remove("matcher");
                }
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
                            if let Some(timeout) = handler.get("timeout").and_then(Value::as_u64) {
                                command.insert("timeout_secs".into(), timeout.into());
                            } else {
                                handler.remove("timeout");
                            }
                            let filename =
                                format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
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
                            handler.insert("command".into(), command.into());
                        }
                        "http" if handler.get("url").is_some_and(Value::is_string) => (),
                        "prompt" if handler.get("prompt").is_some_and(Value::is_string) => (),
                        "agent" => {
                            let instruction = handler.remove("instruction");
                            if !handler.get("prompt").is_some_and(Value::is_string) {
                                let prompt =
                                    instruction.filter(Value::is_string).ok_or_else(|| {
                                        rejected(format!("agent hook has no prompt in {module}"))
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
                    self.events
                        .entry((event.clone(), module.into()))
                        .or_default()
                        .push(group.into());
                }
            }
        }
        if self.events.keys().any(|(_, name)| name == module) {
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
        if self.events.is_empty() {
            return Ok(());
        }
        let mut events = BTreeMap::<_, Vec<Value>>::new();
        for ((event, _), groups) in self.events {
            events.entry(event).or_default().extend(groups);
        }
        let path = stage.join("hooks/hooks.json");
        let contents = serde_json::to_string_pretty(&json!({"hooks": events})).unwrap();
        write_rendered(&path, crate::pm::go_json_escapes(&contents) + "\n")
    }
}
