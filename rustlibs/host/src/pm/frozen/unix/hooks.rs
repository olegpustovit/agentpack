use super::{
    document, io_error, libraries, rejected, write_rendered, Error, Handle, ModeSelection,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const STAGE_COMMAND: u32 = 14;
const ASSETS: &str = "hooks/_packages";
const AUTHORED_HOOKS: &str = "hooks/hooks.json";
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
pub(super) enum Dialect {
    Claude,
    Cursor,
    Codex,
}

pub(super) struct Origin<'a> {
    pub module: &'a str,
    pub key: &'a str,
    pub layer: u8,
}

#[derive(Serialize)]
struct ExecutionSpec<'a> {
    target: &'a str,
    event: &'a str,
    handler: Value,
    working_dir: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    matcher: Option<&'a str>,
}

pub(super) fn authored_snapshot(
    pm: &mut Handle,
    workspace: &Path,
    scratch: &Path,
    selected: ModeSelection<'_>,
) -> Result<Option<(tempfile::TempDir, Value)>, Error> {
    let relative = Path::new(AUTHORED_HOOKS);
    if !selected.allows_authored_path(relative) {
        return Ok(None);
    }
    let source = workspace.join(".agents");
    if !super::exists(&source.join(relative))? {
        return Ok(None);
    }
    let stamp = super::provenance::dot_agents(&source).map_err(|error| io_error(&source, error))?;
    let snapshot = tempfile::tempdir_in(scratch).map_err(|error| io_error(scratch, error))?;
    let entries = ["hooks", "skills", "mcp.json", "commands", "agents"].map(std::ffi::OsString::from);
    crate::launch::copy_seed_using(pm, &source, snapshot.path(), &entries)?;
    for path in super::list_files(pm, snapshot.path())? {
        if !selected.allows_authored_path(&path) {
            let path = snapshot.path().join(path);
            fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
        }
    }
    if super::provenance::dot_agents(&source).map_err(|error| io_error(&source, error))? != stamp {
        return Err(rejected("authored hook inputs changed during staging"));
    }
    let bytes = super::required_document(&snapshot.path().join(relative))?;
    let hooks =
        serde_json::from_slice(&bytes).map_err(|_| rejected("invalid authored hook JSON"))?;
    if !valid_source(&hooks, Dialect::Claude) {
        return Err(rejected("invalid authored hook events"));
    }
    Ok(Some((snapshot, hooks)))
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

pub(super) struct Hooks {
    target: &'static str,
    events: BTreeMap<(u8, String, String, [usize; 3]), (String, Value)>,
    library: Option<Handle>,
    has_selected_hooks: bool,
}

impl Hooks {
    pub(super) fn new(target: &'static str) -> Self {
        Self {
            target,
            events: BTreeMap::new(),
            library: None,
            has_selected_hooks: false,
        }
    }

    pub(super) fn collect(
        &mut self,
        pm: &mut Handle,
        snapshot: &Path,
        stage: &Path,
        published: &Path,
        origin: &Origin<'_>,
        sources: &[(String, Value, Dialect)],
    ) -> Result<bool, Error> {
        let Origin { module, key, layer } = *origin;
        let own = match self.target {
            "cursor" => Dialect::Cursor,
            "codex" => Dialect::Codex,
            _ => Dialect::Claude,
        };
        let selected = [own, Dialect::Claude, Dialect::Cursor, Dialect::Codex]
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
        let assets = if self.target == "opencode" {
            "agentpack-hooks/assets"
        } else {
            ASSETS
        };
        let stage_assets = stage.join(assets).join(key);
        let published_assets = published.join(assets).join(key);
        let mut planned = Vec::new();
        let mut offset = 0;
        for (relative, root, dialect) in sources {
            let dialect = *dialect;
            let mut next_offset = offset;
            let Some(events) = root["hooks"].as_object() else { continue };
            for (index, (name, groups)) in events.iter().enumerate() {
                let event_index = offset + index;
                let Some(event) = event_name(name, dialect) else {
                    continue;
                };
                let supported = EVENTS.contains(&event)
                    || self.target == "cursor" && dialect == Dialect::Cursor;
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
                        let event_key = (
                            layer,
                            module.to_owned(),
                            relative.clone(),
                            [event_index, group_index, hook_index],
                        );
                        if self.target == "agy" {
                            let Some(payload) = execution_handler(&handler) else {
                                continue;
                            };
                            next_offset = event_index + 1;
                            if let Some((settings, spec)) = self.agy(
                                event,
                                &handler,
                                payload,
                                matcher.as_deref(),
                                &published_assets,
                            )? {
                                let filename = format!(
                                    "{event_index:03}-{group_index:03}-{hook_index:03}.json"
                                );
                                planned.push((filename, spec));
                                self.events.insert(event_key, (event.into(), settings));
                            }
                            continue;
                        }
                        if self.target == "cursor" {
                            let Some(payload) = execution_handler(&handler) else {
                                continue;
                            };
                            next_offset = event_index + 1;
                            let filename =
                                format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                            if let Some((settings, spec)) = self.cursor(
                                event,
                                handler,
                                payload,
                                matcher.as_deref(),
                                dialect,
                                &published_assets,
                                &filename,
                            )? {
                                if let Some(spec) = spec {
                                    planned.push((filename, spec));
                                }
                                self.events.insert(event_key, (event.into(), settings));
                            }
                            continue;
                        }
                        if matches!(self.target, "omp" | "opencode") {
                            let Some(payload) = execution_handler(&handler) else {
                                continue;
                            };
                            next_offset = event_index + 1;
                            let filename =
                                format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                            let path = published_assets.join("specs").join(&filename);
                            if let Some(entry) =
                                self.extension(event, &handler, matcher.as_deref(), &path)?
                            {
                                let spec = self.spec(
                                    event,
                                    payload,
                                    matcher.as_deref(),
                                    &published_assets,
                                );
                                planned.push((filename, spec));
                                self.events.insert(event_key, (event.into(), entry));
                            }
                            continue;
                        }
                        if self.target == "codex" {
                            let Some(payload) = execution_handler(&handler) else {
                                continue;
                            };
                            next_offset = event_index + 1;
                            let kind = handler["type"].as_str().unwrap();
                            let filename =
                                format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                            let path = published_assets.join("specs").join(&filename);
                            let command = self.hook_plan(
                                &path,
                                &[
                                    event.as_bytes(),
                                    kind.as_bytes(),
                                    path.as_os_str().as_encoded_bytes(),
                                ],
                            )?;
                            if command.is_empty() {
                                continue;
                            }
                            let handler = if kind == "prompt" {
                                let mut value = payload["Prompt"].clone();
                                value["type"] = "prompt".into();
                                value
                            } else {
                                planned.push((
                                    filename,
                                    self.spec(
                                        event,
                                        payload,
                                        matcher.as_deref(),
                                        &published_assets,
                                    ),
                                ));
                                json!({"type":"command","command":command})
                            };
                            let mut group = json!({"hooks":[handler]});
                            if let Some(matcher) = matcher.as_deref() {
                                group["matcher"] = matcher.into();
                            }
                            self.events.insert(event_key, (event.into(), group));
                            continue;
                        }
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
                                let contents = self.spec(
                                    event,
                                    json!({"Command":command}),
                                    matcher.as_deref(),
                                    &published_assets,
                                );
                                planned.push((filename, contents));
                                let command =
                                    self.hook_plan(&spec, &[spec.as_os_str().as_encoded_bytes()])?;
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
                        self.events.insert(event_key, (event.into(), group.into()));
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

    fn cursor(
        &mut self,
        event: &str,
        mut handler: Map<String, Value>,
        payload: Value,
        matcher: Option<&str>,
        dialect: Dialect,
        assets: &Path,
        filename: &str,
    ) -> Result<Option<(Value, Option<String>)>, Error> {
        let native = dialect == Dialect::Cursor;
        let command = handler.get("type").and_then(Value::as_str) == Some("command");
        let spec_path = assets.join("specs").join(filename);
        let argument = if native {
            spec_path.as_path()
        } else {
            assets.parent().unwrap()
        };
        let data = self.hook_plan(
            assets,
            &[
                event.as_bytes(),
                if native { b"native" } else { b"dispatch" },
                argument.as_os_str().as_encoded_bytes(),
            ],
        )?;
        if data.is_empty() {
            return Ok(None);
        }
        let (step, wrapped) = data
            .split_once('\0')
            .ok_or_else(|| rejected("invalid Cursor hook plan"))?;
        if native {
            if let Some(matcher) = matcher {
                handler.insert("matcher".into(), matcher.into());
            }
            if command {
                handler.remove("type");
                handler.remove("args");
                handler.insert("command".into(), wrapped.into());
            } else if let Some(instruction) = handler.remove("instruction") {
                handler.entry("prompt").or_insert(instruction);
            }
        } else {
            handler = Map::from_iter([
                ("type".into(), "command".into()),
                ("command".into(), wrapped.into()),
            ]);
            if matches!(event, "PreToolUse" | "PermissionRequest") {
                handler.insert("failClosed".into(), true.into());
            }
        }
        let spec = (!native || command).then(|| self.spec(event, payload, matcher, assets));
        Ok(Some((
            json!({"event":step,"entry":handler,"native":native}),
            spec,
        )))
    }

    fn library(&mut self) -> Result<&mut Handle, Error> {
        if self.library.is_none() {
            self.library =
                Some(libraries::load_pinned(&format!("harness_{}", self.target))?.allocate()?);
        }
        Ok(self.library.as_mut().unwrap())
    }

    fn extension(
        &mut self,
        event: &str,
        handler: &Map<String, Value>,
        matcher: Option<&str>,
        path: &Path,
    ) -> Result<Option<Value>, Error> {
        let omp = self.target == "omp";
        let (status, [data]) = self.library()?.invoke(13, &[event.as_bytes()], 128)?;
        let native = std::str::from_utf8(&data)
            .ok()
            .filter(|_| status == ap_abi::ERR_OK)
            .ok_or_else(|| {
                rejected(format!("pinned {} library cannot stage hooks", self.target))
            })?;
        if native.is_empty()
            || omp
                && matches!(event, "PreCompact" | "SessionEnd")
                && matcher.is_some_and(|pattern| pattern != "*")
        {
            return Ok(None);
        }
        let kind = &handler["type"];
        Ok(Some(if omp {
            let timeout = payload_timeout(handler).unwrap_or(25).min(25) * 1000;
            json!({"timeoutMs":timeout,"event":native,"canonicalEvent":event,"kind":kind,"specPath":path,"matcher":matcher.unwrap_or_default()})
        } else {
            json!({"event":native,"kind":kind,"specPath":path,"matcher":matcher,"strict":matches!(event,"PreToolUse"|"PermissionRequest")})
        }))
    }

    fn hook_plan(&mut self, path: &Path, fields: &[&[u8]]) -> Result<String, Error> {
        let executable = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|error| io_error(path, error))?;
        let args = std::iter::once(executable.as_os_str().as_encoded_bytes())
            .chain(fields.iter().copied())
            .collect::<Vec<_>>();
        let op = if self.target == "codex" {
            17
        } else {
            STAGE_COMMAND
        };
        let (status, [data]) = self.library()?.invoke(op, &args, 1 << 16)?;
        data.strip_prefix(b"plan\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(str::to_owned)
            .ok_or_else(|| rejected(format!("pinned {} library cannot stage hooks", self.target)))
    }

    fn spec(&self, event: &str, payload: Value, matcher: Option<&str>, assets: &Path) -> String {
        pretty(&ExecutionSpec {
            target: self.target,
            event,
            handler: payload,
            working_dir: assets.join("package"),
            matcher,
        })
    }

    fn agy(
        &mut self,
        event: &str,
        handler: &Map<String, Value>,
        payload: Value,
        matcher: Option<&str>,
        assets: &Path,
    ) -> Result<Option<(Value, String)>, Error> {
        let data = self.hook_plan(
            assets,
            &[
                event.as_bytes(),
                assets.parent().unwrap().as_os_str().as_encoded_bytes(),
            ],
        )?;
        if data.is_empty() {
            return Ok(None);
        }
        let [native, shape, command] = data
            .split('\0')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| rejected("invalid Antigravity hook plan"))?;
        let timeout = payload_timeout(handler);
        let settings =
            json!({"event":native,"grouped":shape=="grouped","command":command,"timeout":timeout});
        Ok(Some((settings, self.spec(event, payload, matcher, assets))))
    }

    fn write_agy(self, stage: &Path) -> Result<(), Error> {
        let mut events = BTreeMap::<String, Vec<Value>>::new();
        let mut seen = BTreeSet::new();
        let mut timeouts = BTreeMap::<String, u64>::new();
        for (event, settings) in self.events.into_values() {
            let native = settings["event"].as_str().unwrap();
            if let Some(timeout) = settings["timeout"].as_u64().filter(|timeout| *timeout > 0) {
                let limit = timeouts.entry(native.to_owned()).or_default();
                *limit = (*limit).max(timeout);
            }
            if seen.insert((native.to_owned(), event)) {
                let handler = json!({"type":"command","command":settings["command"]});
                let entry = if settings["grouped"] == true {
                    json!({"matcher":"*","hooks":[handler]})
                } else {
                    handler
                };
                events.entry(native.to_owned()).or_default().push(entry);
            }
        }
        for (event, timeout) in timeouts {
            for entry in events.get_mut(&event).unwrap() {
                let handler = if entry["hooks"].is_array() {
                    &mut entry["hooks"][0]
                } else {
                    entry
                };
                handler["timeout"] = timeout.into();
            }
        }
        if !events.is_empty() {
            write_rendered(
                &stage.join("hooks.json"),
                pretty(&json!({"agentpack":events})),
            )?;
        }
        Ok(())
    }

    fn write_extension(mut self, stage: &Path) -> Result<(), Error> {
        if self.events.is_empty() {
            return Ok(());
        }
        let omp = self.target == "omp";
        let ((subdir, script, config), (op, argument)) = if omp {
            (
                ("hooks/pre", "agentpack.js", "agentpack.json"),
                (13, b"script".as_slice()),
            )
        } else {
            (
                ("agentpack-hooks", "index.js", "config.json"),
                (10, b"plugin".as_slice()),
            )
        };
        let root = stage.join(subdir);
        fs::create_dir_all(&root).map_err(|error| io_error(&root, error))?;
        let (status, [data]) = self.library()?.invoke(op, &[argument], 1 << 20)?;
        let script = root.join(script);
        let data = String::from_utf8(data)
            .ok()
            .filter(|data| status == ap_abi::ERR_OK && !data.is_empty())
            .ok_or_else(|| {
                rejected(format!(
                    "pinned {} library cannot stage hook extension",
                    self.target
                ))
            })?;
        write_rendered(&script, data)?;
        let executable = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|error| io_error(stage, error))?;
        let entries = self
            .events
            .into_values()
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>();
        let contents = pretty(&json!({"agentpack":executable,"hooks":entries}));
        write_rendered(&root.join(config), contents)
    }

    pub(super) fn write(self, stage: &Path) -> Result<(), Error> {
        if matches!(self.target, "omp" | "opencode") {
            return self.write_extension(stage);
        }
        if self.target == "agy" {
            return self.write_agy(stage);
        }
        if self.target == "cursor" {
            let mut events = BTreeMap::<String, Vec<Value>>::new();
            let mut seen = BTreeSet::new();
            for (event, settings) in self.events.into_values() {
                let step = settings["event"].as_str().unwrap();
                if settings["native"] == true || seen.insert((step.to_owned(), event)) {
                    events
                        .entry(step.to_owned())
                        .or_default()
                        .push(settings["entry"].clone());
                }
            }
            if !events.is_empty() {
                write_rendered(
                    &stage.join("hooks/hooks.json"),
                    pretty(&json!({"version":1,"hooks":events})),
                )?;
            }
            return Ok(());
        }
        if !self.has_selected_hooks || self.target == "codex" && self.events.is_empty() {
            return Ok(());
        }
        let mut events = BTreeMap::<_, Vec<Value>>::new();
        for (event, group) in self.events.into_values() {
            events.entry(event).or_default().push(group);
        }
        let path = stage.join(if self.target == "codex" {
            "hooks.json"
        } else {
            "hooks/hooks.json"
        });
        let contents = serde_json::to_string_pretty(&json!({"hooks": events})).unwrap();
        write_rendered(&path, crate::pm::go_json_escapes(&contents) + "\n")
    }
}

fn pretty(value: &impl Serialize) -> String {
    crate::pm::go_json_escapes(&serde_json::to_string_pretty(value).unwrap()) + "\n"
}

fn payload_timeout(handler: &Map<String, Value>) -> Option<u64> {
    handler
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| *kind == "command")?;
    handler.get("timeout").and_then(Value::as_u64)
}

fn execution_handler(handler: &Map<String, Value>) -> Option<Value> {
    let text = |name| handler.get(name).and_then(Value::as_str);
    let (tag, mut fields, keys): (_, _, &[_]) = match text("type")? {
        "command" => ("Command", json!({"command":text("command")?}), &[]),
        "http" => ("Http", json!({"url":text("url")?}), &["method"]),
        "prompt" => ("Prompt", json!({"prompt":text("prompt")?}), &["model"]),
        "agent" => (
            "Agent",
            json!({"prompt":text("prompt").or_else(|| text("instruction"))?}),
            &["agent", "model"],
        ),
        _ => return None,
    };
    for &key in keys {
        if let Some(value) = text(key).filter(|value| !value.is_empty()) {
            fields[key] = value.into();
        }
    }
    if tag == "Command" {
        if let Some(args) = handler
            .get("args")
            .and_then(Value::as_array)
            .filter(|args| !args.is_empty())
        {
            if !args.iter().all(Value::is_string) {
                return None;
            }
            fields["args"] = args.clone().into();
        }
        if let Some(timeout) = payload_timeout(handler) {
            fields["timeout_secs"] = timeout.into();
        }
    } else if tag == "Http" {
        if let Some(body) = handler.get("body").filter(|value| !value.is_null()) {
            fields["body"] = body.clone();
        }
        if let Some(headers) = handler.get("headers").and_then(Value::as_object) {
            let headers = Map::from_iter(
                headers
                    .iter()
                    .filter(|(_, value)| value.is_string())
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
            if !headers.is_empty() {
                fields["headers"] = headers.into();
            }
        }
    }
    Some(Value::Object(Map::from_iter([(tag.to_owned(), fields)])))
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

fn valid_source(root: &Value, dialect: Dialect) -> bool {
    let valid_handler = |value: &Value| {
        let Some(handler) = value.as_object() else { return false };
        let kind = match handler.get("type") {
            None if dialect == Dialect::Cursor => return valid_command(handler),
            Some(Value::String(kind)) => kind.as_str(),
            _ => return false,
        };
        match kind {
            "command" => valid_command(handler),
            "http" | "prompt" | "agent" => execution_handler(handler).is_some(),
            _ => true,
        }
    };
    root["hooks"].as_object().is_some_and(|events| {
        events.iter().all(|(name, groups)| {
            let Some(event) = event_name(name, dialect) else { return true };
            if dialect != Dialect::Cursor && !EVENTS.contains(&event) {
                return true;
            }
            groups.as_array().is_some_and(|groups| groups.iter().all(|group| {
                if dialect == Dialect::Cursor {
                    valid_handler(group)
                } else {
                    group["hooks"].as_array().is_some_and(|handlers| handlers.iter().all(valid_handler))
                }
            }))
        })
    })
}

fn valid_command(handler: &Map<String, Value>) -> bool {
    handler.get("command").is_some_and(Value::is_string)
        && handler.get("args").and_then(Value::as_array).is_none_or(|args| args.iter().all(Value::is_string))
}

pub(super) fn package_sources(
    snapshot: &Path,
    module: &str,
) -> Result<Vec<(String, Value, Dialect)>, Error> {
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
        Ok(document(&canonical)?.map(|bytes| serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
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
    for (relative, value, dialect) in &mut sources {
        if !valid_source(value, *dialect) {
            eprintln!("warning: {module} {relative}: skipping invalid hook file");
            *value = Value::Null;
        }
    }
    Ok(sources)
}
