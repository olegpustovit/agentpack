use super::{Error, Handle, Selection, document, io_error, libraries, rejected, write_rendered};
use crate::launch::hook::{execution_handler, payload_timeout};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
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

pub(super) struct Source {
    relative: String,
    value: Value,
    dialect: Dialect,
    digest: String,
    invalid: Option<SourceError>,
}

enum SourceError {
    File(String),
    Declaration(String),
}

pub(super) struct Origin<'a> {
    pub module: &'a str,
    pub key: &'a str,
    pub layer: u8,
    pub root: &'a Path,
}

impl Origin<'_> {
    fn allows_support(&self, selection: &Selection, path: &Path) -> bool {
        let relative = super::fsops::slash(path);
        if self.layer == 3 {
            selection.authored(&relative)
        } else {
            selection.package(self.module, &relative)
        }
    }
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
    workspace: &Path,
    scratch: &Path,
    selected: &Selection,
) -> Result<Option<(tempfile::TempDir, Source)>, Error> {
    let relative = Path::new(AUTHORED_HOOKS);
    if std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref())
        || !selected.authored(AUTHORED_HOOKS)
    {
        return Ok(None);
    }
    let source = workspace.join(".agents");
    if !super::exists(&source.join(relative))? {
        return Ok(None);
    }
    let inputs =
        super::provenance::dot_agents_files(&source).map_err(|error| io_error(&source, error))?;
    let stamp = super::provenance::dot_agents_digest(&source, &inputs)
        .map_err(|error| io_error(&source, error))?;
    let mut files = Vec::new();
    for (path, _) in inputs {
        let relative = path.strip_prefix(&source).unwrap();
        let key = relative
            .to_str()
            .ok_or_else(|| rejected("invalid authored hook input"))?;
        if selected.authored(key) {
            files.push(relative.to_owned());
        }
    }
    let snapshot = tempfile::tempdir_in(scratch).map_err(|error| io_error(scratch, error))?;
    super::copy_package_files(&source, &files, snapshot.path())?;
    if super::provenance::dot_agents(&source).map_err(|error| io_error(&source, error))? != stamp {
        return Err(rejected("authored hook inputs changed during staging"));
    }
    let hooks = authored_source(snapshot.path())?
        .ok_or_else(|| rejected("missing authored hook snapshot"))?;
    Ok(Some((snapshot, hooks)))
}

pub(super) fn authored_source(root: &Path) -> Result<Option<Source>, Error> {
    let Some(bytes) = document(&root.join(AUTHORED_HOOKS))? else {
        return Ok(None);
    };
    let value =
        serde_json::from_slice(&bytes).map_err(|_| rejected("invalid authored hook JSON"))?;
    if validate_source(&value, Dialect::Claude).is_err() {
        return Err(rejected("invalid authored hook events"));
    }
    Ok(Some(Source {
        relative: AUTHORED_HOOKS.into(),
        value,
        dialect: Dialect::Claude,
        digest: super::provenance::hex(&Sha256::digest(bytes)),
        invalid: None,
    }))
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
    cursor_event(name).or_else(|| Some(match name {
        "pre-tool-use" => "PreToolUse",
        "post-tool-use" => "PostToolUse",
        "user-prompt-submit" => "UserPromptSubmit",
        "subagent-stop" => "SubagentStop",
        "session-start" => "SessionStart",
        "session-end" => "SessionEnd",
        "pre-compact" => "PreCompact",
        "notification" => "Notification",
        "permission-request" => "PermissionRequest",
        _ if EVENTS.contains(&name) => name,
        _ => return None,
    }))
}

type Order = (u8, String, String, [usize; 3]);

struct Input<'a> {
    source: &'a Source,
    event: &'a str,
    indices: [usize; 3],
    matcher: Option<String>,
    group: Map<String, Value>,
    handler: Map<String, Value>,
    payload: Value,
}

enum HookSkip<'a> {
    Source(&'a SourceError),
    Event(&'a str),
    Handler(&'a str, &'a str),
}

fn inputs<'a>(
    sources: &'a [Source],
    mut skipped: impl FnMut(&Source, HookSkip<'_>),
) -> Vec<Input<'a>> {
    let mut inputs = Vec::new();
    let mut offset = 0;
    for source in sources {
        if let Some(error) = &source.invalid {
            skipped(source, HookSkip::Source(error));
            continue;
        }
        let Some(events) = source.value["hooks"].as_object() else {
            continue;
        };
        let mut next = offset;
        for (index, (name, groups)) in events.iter().enumerate() {
            let Some(event) = event_name(name, source.dialect) else {
                skipped(source, HookSkip::Event(name));
                continue;
            };
            for (group_index, group) in groups.as_array().unwrap().iter().enumerate() {
                let mut group = group.as_object().unwrap().clone();
                let matcher = group.remove("matcher").and_then(|value| {
                    value
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                });
                let handlers = if source.dialect == Dialect::Cursor {
                    group.entry("type").or_insert_with(|| "command".into());
                    vec![Value::Object(std::mem::take(&mut group))]
                } else {
                    group
                        .remove("hooks")
                        .and_then(|hooks| hooks.as_array().cloned())
                        .unwrap()
                };
                if let Some(matcher) = &matcher {
                    group.insert("matcher".into(), matcher.as_str().into());
                }
                for (hook_index, handler) in handlers.into_iter().enumerate() {
                    let handler = handler.as_object().unwrap().clone();
                    let Some(payload) = execution_handler(&handler) else {
                        skipped(source, HookSkip::Handler(name, handler["type"].as_str().unwrap()));
                        continue;
                    };
                    let event_index = offset + index;
                    next = event_index + 1;
                    inputs.push(Input {
                        source,
                        event,
                        indices: [event_index, group_index, hook_index],
                        matcher: matcher.clone(),
                        group: group.clone(),
                        handler,
                        payload,
                    });
                }
            }
        }
        offset = next;
    }
    inputs
}

fn dialect_for(target: &str, inputs: &[Input<'_>]) -> Option<Dialect> {
    let own = match target {
        "cursor" => Dialect::Cursor,
        "codex" => Dialect::Codex,
        _ => Dialect::Claude,
    };
    [own, Dialect::Claude, Dialect::Cursor, Dialect::Codex]
        .into_iter()
        .find(|candidate| {
            inputs
                .iter()
                .any(|entry| entry.source.dialect == *candidate)
        })
}

pub(super) struct HookArtifacts {
    records: Vec<Value>,
    outputs: BTreeMap<String, usize>,
    renderers: BTreeMap<&'static str, (PathBuf, Hooks)>,
    codex_seeds: Vec<Vec<u8>>,
}

impl HookArtifacts {
    pub(super) fn new(target: &str, stage: &Path, codex: Option<&Path>) -> Self {
        use crate::launch::registry::HARNESSES;
        let mut renderers = HARNESSES
            .iter()
            .filter(|harness| {
                harness.renders_hooks() && (target.is_empty() || harness.target() == target)
            })
            .map(|harness| {
                let target = harness.target();
                let root = match (target, codex) {
                    ("codex", Some(root)) => root.to_owned(),
                    _ => stage.join(harness.bundle),
                };
                (target, (root, Hooks::new(target)))
            })
            .collect::<BTreeMap<_, _>>();
        if let Some((_, renderer)) = renderers.get_mut(target) {
            renderer.diagnostics = Some(HookDiagnostics::default());
        }
        Self {
            records: Vec::new(),
            outputs: BTreeMap::new(),
            renderers,
            codex_seeds: Vec::new(),
        }
    }

    pub(super) fn read_codex_seeds(
        &mut self,
        pm: &mut Handle,
        workspace: &Path,
        authored: &super::authored::Authored,
        selection: &Selection,
    ) -> Result<(), Error> {
        if !self.renderers.contains_key("codex") {
            return Ok(());
        }
        let root = crate::launch::user_home()?.join(".codex");
        if let Some(bytes) = document(&root.join("hooks.json"))? {
            self.add_codex_seed(pm, &root, "seeded-codex-user", bytes, selection)?;
        }
        if let Some(bytes) = authored.codex_input("hooks.json", selection, &BTreeSet::new())? {
            self.add_codex_seed(pm, &workspace.join(".agents/codex"), "seeded-codex-workspace", bytes, selection)?;
        }
        Ok(())
    }

    fn add_codex_seed(
        &mut self,
        pm: &mut Handle,
        root: &Path,
        module: &str,
        bytes: Vec<u8>,
        selection: &Selection,
    ) -> Result<(), Error> {
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| rejected("invalid native Codex hooks"))?;
        let events = value["hooks"]
            .as_object()
            .or_else(|| value.as_object())
            .ok_or_else(|| rejected("invalid native Codex hook events"))?;
        let mut normalized = Map::new();
        for (event, groups) in events {
            if !event_name(event, Dialect::Codex).is_some_and(|event| EVENTS.contains(&event)) {
                normalized.insert(event.clone(), Value::Array(Vec::new()));
                continue;
            }
            let groups = groups
                .as_array()
                .ok_or_else(|| rejected("invalid native Codex hook groups"))?;
            let mut entries = Vec::new();
            for entry in groups {
                if entry["hooks"].is_array() {
                    entries.push(entry.clone());
                    continue;
                }
                let mut handler = entry
                    .as_object()
                    .cloned()
                    .ok_or_else(|| rejected("invalid native Codex hook"))?;
                let matcher = handler.remove("matcher");
                let mut group = json!({"hooks": [handler]});
                if let Some(matcher) = matcher {
                    group["matcher"] = matcher;
                }
                entries.push(group);
            }
            normalized.insert(event.clone(), entries.into());
        }
        let source = Source {
            relative: "hooks.json".into(),
            value: json!({"hooks": normalized}),
            dialect: Dialect::Codex,
            digest: super::provenance::hex(&Sha256::digest(&bytes)),
            invalid: None,
        };
        if validate_source(&source.value, Dialect::Codex).is_err() {
            return Err(rejected("invalid native Codex hooks"));
        }
        let origin = Origin {
            module,
            key: "",
            layer: 0,
            root,
        };
        self.add_origin(pm, &origin, &[source], selection)?;
        self.codex_seeds.push(bytes);
        Ok(())
    }

    pub(super) fn add_origin(
        &mut self,
        pm: &mut Handle,
        origin: &Origin<'_>,
        sources: &[Source],
        selection: &Selection,
    ) -> Result<(), Error> {
        let Origin {
            module, key, root, ..
        } = *origin;
        let mut diagnostics = self.renderers.values_mut().find_map(|(_, renderer)| {
            renderer.diagnostics.as_mut().map(|diagnostics| (renderer.target, diagnostics))
        });
        let inputs = inputs(sources, |source, skip| {
            if let Some((target, diagnostics)) = &mut diagnostics {
                let message = match skip {
                    HookSkip::Source(SourceError::File(error)) => format!("skipping this hook file: {error}"),
                    HookSkip::Source(SourceError::Declaration(error)) => {
                        diagnostics.skip(target, module, Path::new(""), &source.relative, &format!("skipping its hooks: {error}"));
                        return;
                    }
                    HookSkip::Handler(event, kind) => format!("skipping a {event} hook: hooks of type {kind:?} are not run by agentpack"),
                    HookSkip::Event(event) if source.dialect == Dialect::Cursor => format!("skipping its {event} hooks: {event:?} is not a Cursor hook event"),
                    HookSkip::Event(event) => format!("skipping its {event} hooks: {event:?} is not a hook event of Claude Code or Codex"),
                };
                diagnostics.skip(target, module, root, &source.relative, &message);
            }
        });
        if inputs.is_empty() {
            return Ok(());
        }
        let mut files = None;
        for (&target, (stage, renderer)) in &mut self.renderers {
            if origin.layer == 0 && target != "codex" {
                continue;
            }
            let selected = dialect_for(target, &inputs);
            let mut origins = BTreeMap::new();
            for hook in inputs
                .iter()
                .filter(|hook| Some(hook.source.dialect) == selected)
            {
                let [event, group, index] = hook.indices;
                let relative = &hook.source.relative;
                let source = relative
                    .split_once("#hooks[")
                    .map_or(relative.as_str(), |(path, _)| path);
                origins.insert(relative, source);
                self.records.push(json!({
                    "id": format!("hook:{target}:{module}:{relative}:{event}:{group}:{index}"),
                    "kind": "hook", "name": hook.event, "module": module,
                    "winner": "hook", "evidence": "generated", "properties": {
                        "target": target, "source_path": root.join(source), "handler": hook.handler["type"],
                    },
                }));
            }
            if origins.is_empty() {
                continue;
            }
            if origin.layer == 0 {
                if renderer.diagnostics.is_some() {
                    renderer.render_origin(stage, origin, sources, false)?;
                }
                continue;
            }
            if files.is_none() {
                files = Some(support_digests(pm, origin, selection)?);
            }
            let assets = asset_root(target);
            for source in origins.into_values() {
                for (file, digest) in files.as_ref().unwrap() {
                    let output = format!("{assets}/{key}/package/{file}");
                    Self::record_file(
                        &mut self.records,
                        &mut self.outputs,
                        target,
                        Path::new(&output),
                        &root.join(source),
                        module,
                        digest,
                    );
                }
            }
            let relative = Path::new(assets).join(key);
            if let Some(specs) =
                renderer.render_origin(&stage.join(&relative), origin, sources, false)?
            {
                for (file, contents) in specs {
                    Self::record_file(
                        &mut self.records,
                        &mut self.outputs,
                        target,
                        &relative.join("specs").join(file),
                        Path::new("hook-renderer"),
                        "",
                        &content_digest(contents.as_bytes()),
                    );
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self, workspace: &Path) -> Result<super::preflight::ArtifactPlan, Error> {
        let mut findings = Vec::new();
        for (target, (root, mut renderer)) in self.renderers {
            if let Some(diagnostics) = renderer.diagnostics.take() {
                findings = diagnostics.findings(target);
            }
            let seeds = if target == "codex" { self.codex_seeds.as_slice() } else { &[] };
            let mut codex_hooks = None;
            let mut did_render = false;
            let mut record = |path: &Path, contents: String| {
                let relative = path
                    .strip_prefix(&root)
                    .map_err(|_| rejected("hook projection escaped its target"))?;
                Self::record_file(
                    &mut self.records,
                    &mut self.outputs,
                    target,
                    relative,
                    Path::new("hook-renderer"),
                    "",
                    &content_digest(contents.as_bytes()),
                );
                Ok(())
            };
            renderer.render(&root, |path, contents| {
                did_render = true;
                if !seeds.is_empty() {
                    codex_hooks = Some(contents);
                    return Ok(());
                }
                record(path, contents)
            })?;
            if !seeds.is_empty() {
                let mut library = libraries::load_pinned("harness_codex")?.allocate()?;
                for seed in seeds.iter().rev() {
                    if let Some(hooks) = crate::launch::codex::render_seeded_hooks(
                        &mut library, seed, codex_hooks.as_deref().map(str::as_bytes),
                    )? {
                        codex_hooks = Some(hooks);
                    }
                }
                if let Some(hooks) = codex_hooks {
                    record(&root.join("hooks.json"), hooks)?;
                }
            }
            if target == "opencode" && did_render {
                let (path, contents) =
                    crate::launch::opencode::project_hook_settings(&root, workspace)?;
                record(&path, contents)?;
            }
        }
        Ok(super::preflight::ArtifactPlan { artifacts: self.records, findings })
    }

    fn record_file(
        records: &mut Vec<Value>,
        outputs: &mut BTreeMap<String, usize>,
        target: &str,
        output: &Path,
        source: &Path,
        module: &str,
        digest: &str,
    ) {
        let id = format!("hook-file:{target}:{}", output.display());
        let mut record = json!({
            "id": id, "kind": "hook_file", "name": output.file_name().unwrap().to_string_lossy(),
            "winner": "hook", "output_path": output, "evidence": "generated",
            "properties": {"target": target, "source_path": source, "rendered_digest": digest},
        });
        if !module.is_empty() {
            record["module"] = module.into();
        }
        if let Some(previous) = outputs.insert(id.clone(), records.len()) {
            record["properties"]["overrides"] = id.clone().into();
            let previous = &mut records[previous];
            previous["omitted"] = true.into();
            previous["winner"] = id.into();
            previous["reason"] = "overridden by later hook output".into();
        }
        records.push(record);
    }
}

fn content_digest(contents: &[u8]) -> String {
    format!(
        "sha256:{}",
        super::provenance::hex(&Sha256::digest(contents))
    )
}

fn support_digests(
    pm: &mut Handle,
    origin: &Origin<'_>,
    selection: &Selection,
) -> Result<Vec<(String, String)>, Error> {
    let root = origin.root;
    let directory = super::open_package_root(root)?;
    let files = if origin.layer == 3 {
        super::provenance::dot_agents_files(root)
            .map_err(|error| io_error(root, error))?
            .into_iter()
            .map(|(path, _)| path.strip_prefix(root).unwrap().to_owned())
            .collect()
    } else {
        super::plugin::files::local_files(pm, root)?
    };
    let mut digests = Vec::new();
    for path in files {
        if path.to_str().is_none() {
            return Err(rejected("invalid hook support path"));
        }
        if !origin.allows_support(selection, &path) {
            continue;
        }
        let full_path = root.join(&path);
        let info = full_path
            .symlink_metadata()
            .map_err(|error| io_error(&full_path, error))?;
        if !info.is_file() {
            continue;
        }
        let mut file = super::open_package_file(&directory, &path)
            .map_err(|error| io_error(&full_path, error))?;
        if !file
            .metadata()
            .map_err(|error| io_error(&full_path, error))?
            .is_file()
        {
            return Err(rejected("hook support file changed while planning"));
        }
        let mut hash = Sha256::new();
        super::provenance::hash_file(&mut file, &mut hash)
            .map_err(|error| io_error(&full_path, error))?;
        digests.push((
            super::fsops::slash(&path).into_owned(),
            format!("sha256:{}", super::provenance::hex(&hash.finalize())),
        ));
    }
    Ok(digests)
}

fn asset_root(target: &str) -> &'static str {
    if target == "opencode" {
        "agentpack-hooks/assets"
    } else {
        ASSETS
    }
}

fn handler_extra(mut handler: Map<String, Value>) -> Map<String, Value> {
    let ignored: &[&str] = match handler["type"].as_str().unwrap() {
        "command" => &["type", "command", "args", "timeout"],
        "http" => &["type", "url", "method", "headers", "body"],
        "prompt" => &["type", "prompt", "model"],
        _ => &["type", "prompt", "instruction", "agent", "model"],
    };
    handler.retain(|key, _| !ignored.contains(&key.as_str()));
    handler
}

#[derive(Serialize)]
struct PortableHook {
    event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    dialect: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matcher: Option<String>,
    handler: Value,
    origin: PortableOrigin,
    #[serde(skip_serializing_if = "Map::is_empty")]
    matcher_group_extra: Map<String, Value>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    raw_extra: Map<String, Value>,
}

#[derive(Serialize)]
struct PortableOrigin {
    layer: &'static str,
    module: String,
    source_rel: String,
    source_root: &'static str,
    source_file: &'static str,
    source_digest: String,
    package_key: &'static str,
    event_index: usize,
    matcher_group_index: usize,
    hook_index: usize,
}

#[derive(Default)]
pub(super) struct PortableHooks(BTreeMap<Order, PortableHook>);

impl PortableHooks {
    pub(super) fn collect(&mut self, target: &str, module: &str, layer: u8, sources: &[Source]) {
        let inputs = inputs(sources, |_, _| {});
        let selected = dialect_for(target, &inputs);
        for Input {
            source,
            event,
            indices,
            matcher,
            mut group,
            handler,
            payload,
        } in inputs
        {
            let dialect = match source.dialect {
                _ if Some(source.dialect) != selected => continue,
                _ if layer == 3 => None,
                Dialect::Claude => Some("claude"),
                Dialect::Cursor => Some("cursor"),
                Dialect::Codex => Some("codex"),
            };
            group.remove("matcher");
            let [event_index, matcher_group_index, hook_index] = indices;
            let origin = PortableOrigin {
                layer: match layer {
                    1 => "PackPlugin",
                    2 => "BareSkill",
                    _ => "DotAgents",
                },
                module: module.into(),
                source_rel: source.relative.clone(),
                source_root: "",
                source_file: "",
                source_digest: source.digest.clone(),
                package_key: "",
                event_index,
                matcher_group_index,
                hook_index,
            };
            let order = (layer, module.to_owned(), source.relative.clone(), indices);
            self.0.insert(
                order,
                PortableHook {
                    event: event.into(),
                    dialect,
                    matcher,
                    handler: payload,
                    origin,
                    matcher_group_extra: group,
                    raw_extra: handler_extra(handler),
                },
            );
        }
    }

    pub(super) fn hash(self, hash: &mut Sha256) -> Result<(), Error> {
        for hook in self.0.into_values() {
            let text =
                serde_json::to_string(&hook).map_err(|_| rejected("encode selected hook"))?;
            hash.update(crate::pm::go_json_escapes(&text));
            hash.update([10]);
        }
        Ok(())
    }
}

enum HookSupport {
    Native,
    Emulated,
    Degraded,
    Omitted,
}

#[derive(Default)]
struct HookDiagnostics {
    skipped: Vec<Value>,
    rendered: BTreeMap<Order, Value>,
    native: usize,
    emulated: usize,
    degraded: usize,
    omitted: usize,
}

impl HookDiagnostics {
    fn skip(&mut self, target: &str, module: &str, root: &Path, relative: &str, message: &str) {
        let relative = relative.split_once("#hooks[").map_or(relative, |(path, _)| path);
        let remedy = "correct the hook definition or remove the unsupported event/handler";
        self.skipped.push(json!({
            "code": "HOOK_SKIPPED", "severity": "warning", "target": target,
            "source": format!("{module} ({})", root.join(relative).display()),
            "message": message, "remedy": remedy, "remediation": {"message": remedy},
        }));
    }

    fn add(&mut self, target: &str, key: &Order, root: &Path, event: &str, support: HookSupport, message: &str) {
        use HookSupport::*;
        let (code, count) = match support {
            Native => ("HOOK_DIAGNOSTIC", &mut self.native),
            Emulated => ("HOOK_DIAGNOSTIC", &mut self.emulated),
            Degraded => ("HOOK_DEGRADED", &mut self.degraded),
            Omitted => ("HOOK_UNSUPPORTED", &mut self.omitted),
        };
        *count += 1;
        let (_, module, relative, _) = key;
        let relative = relative.split_once("#hooks[").map_or(relative.as_str(), |(path, _)| path);
        let message = if matches!(support, Omitted) {
            format!("skipping {event} hook: {message}")
        } else {
            message.to_owned()
        };
        let remedy = "disable the hook, choose a target with native support, or accept the finding under policy local";
        self.rendered.insert(key.clone(), json!({
            "code": code, "severity": "warning", "target": target,
            "source": format!("{module} ({})", root.join(relative).display()),
            "message": message, "remedy": remedy, "remediation": {"message": remedy},
        }));
    }

    fn findings(self, target: &str) -> Vec<Value> {
        let Self { skipped: mut findings, rendered, native, emulated, degraded, omitted } = self;
        findings.extend(rendered.into_values());
        if emulated + degraded + omitted != 0 {
            findings.push(json!({
                "code": "HOOK_SUMMARY", "severity": "info", "target": target,
                "message": format!("hooks: native={native} emulated={emulated} degraded={degraded} omitted={omitted}"),
            }));
        }
        findings
    }
}

pub(super) struct Hooks {
    target: &'static str,
    events: BTreeMap<Order, (String, Value)>,
    library: Option<Handle>,
    has_selected_hooks: bool,
    diagnostics: Option<HookDiagnostics>,
}

impl Hooks {
    pub(super) fn new(target: &'static str) -> Self {
        Self {
            target,
            events: BTreeMap::new(),
            library: None,
            has_selected_hooks: false,
            diagnostics: None,
        }
    }

    pub(super) fn collect(
        &mut self,
        pm: &mut Handle,
        snapshot: &Path,
        stage: &Path,
        published: &Path,
        origin: &Origin<'_>,
        sources: &[Source],
        selection: &Selection,
    ) -> Result<(), Error> {
        if sources.is_empty() {
            return Ok(());
        }
        let assets = asset_root(self.target);
        let stage_assets = stage.join(assets).join(origin.key);
        let published_assets = published.join(assets).join(origin.key);
        if let Some(planned) = self.render_origin(&published_assets, origin, sources, true)? {
            let package = stage_assets.join("package");
            fs::create_dir_all(&package).map_err(|error| io_error(&package, error))?;
            let mut files = super::plugin::files::local_files(pm, snapshot)?;
            files.retain(|path| origin.allows_support(selection, path));
            super::copy_package_files(snapshot, &files, &package)?;
            if !planned.is_empty() {
                let specs = stage_assets.join("specs");
                fs::create_dir(&specs).map_err(|error| io_error(&specs, error))?;
                for (name, contents) in planned {
                    write_rendered(&specs.join(name), contents)?;
                }
            }
        }
        Ok(())
    }

    fn render_origin(
        &mut self,
        published_assets: &Path,
        origin: &Origin<'_>,
        sources: &[Source],
        warn: bool,
    ) -> Result<Option<Vec<(String, String)>>, Error> {
        let Origin {
            module,
            layer,
            root,
            ..
        } = *origin;
        let inputs = inputs(sources, |_, _| {});
        let Some(selected) = dialect_for(self.target, &inputs) else {
            return Ok(None);
        };
        use HookSupport::*;
        let mut planned = Vec::new();
        for Input {
            source,
            event,
            indices,
            matcher,
            mut group,
            handler,
            payload,
        } in inputs
        {
            let dialect = source.dialect;
            if dialect != selected {
                continue;
            }
            let [event_index, group_index, hook_index] = indices;
            let event_key = (layer, module.to_owned(), source.relative.clone(), indices);
            if self.target == super::MANAGED {
                let spec = self.execution_spec(event, payload, matcher.as_deref(), published_assets);
                let spec = serde_json::to_value(spec).map_err(|_| rejected("encode managed hook"))?;
                self.events.insert(event_key, (event.into(), spec));
                continue;
            }
            let note = |this: &mut Self, support, message: &str| {
                if let Some(diagnostics) = &mut this.diagnostics {
                    diagnostics.add(this.target, &event_key, root, event, support, message);
                }
            };
            let kind = handler["type"].as_str().unwrap();
            if self.target == "agy" {
                let planned_hook = self.agy(
                    event,
                    &handler,
                    payload,
                    matcher.as_deref(),
                    published_assets,
                )?;
                let (support, message) = match (planned_hook.is_some(), event) {
                    (false, _) => (Omitted, "Antigravity has no equivalent hook event"),
                    (true, "PermissionRequest") => (Degraded, "Antigravity models permission requests as PreToolUse instead of a dedicated event"),
                    (true, "UserPromptSubmit") => (Degraded, "Antigravity has no prompt-submit event; the hook runs as PreInvocation, before each model call"),
                    _ => (Emulated, "routed via agentpack hook-exec dispatch"),
                };
                if warn && matches!(support, Degraded | Omitted) {
                    let warning = if matches!(support, Omitted) {
                        format!("skipping {event} hook: {message}")
                    } else {
                        message.to_owned()
                    };
                    let relative = source
                        .relative
                        .split_once("#hooks[")
                        .map_or(source.relative.as_str(), |(path, _)| path);
                    eprintln!(
                        "warning: {module} ({}): {warning}",
                        root.join(relative).display()
                    );
                }
                note(self, support, message);
                if let Some((settings, spec)) = planned_hook {
                    let filename =
                        format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                    planned.push((filename, spec));
                    self.events.insert(event_key, (event.into(), settings));
                }
                continue;
            }
            if self.target == "cursor" {
                let filename = format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                let kind = kind.to_owned();
                let entry = self.cursor(
                    event,
                    handler,
                    payload,
                    matcher.as_deref(),
                    dialect,
                    published_assets,
                    &filename,
                )?;
                match (entry.is_some(), dialect, event, kind.as_str()) {
                    (false, _, _, _) => note(self, Omitted, "Cursor has no equivalent hook event"),
                    (true, Dialect::Cursor, _, "command") => note(self, Native, "rendered Cursor hook natively"),
                    (true, Dialect::Cursor, _, kind) => note(self, Native, &format!("rendered Cursor {kind} hook natively")),
                    (true, _, "PermissionRequest", "http" | "agent") => note(self, Degraded, "Cursor permission hooks are decomposed into preToolUse bridge commands"),
                    (true, _, "PermissionRequest", _) => note(self, Degraded, "Cursor models permission requests as preToolUse instead of a dedicated event"),
                    (true, _, "SessionStart" | "PreCompact", "http" | "agent") => note(self, Degraded, "Cursor supports the lifecycle but requires bridge execution for this handler type"),
                    (true, _, "SessionStart" | "PreCompact", _) => note(self, Degraded, "Cursor cannot preserve Claude trigger-specific matchers for this lifecycle event"),
                    (true, _, _, "command" | "prompt") => note(self, Native, "routed via agentpack hook-exec dispatch"),
                    (true, _, _, _) => note(self, Emulated, "routed via agentpack hook-exec dispatch"),
                }
                if let Some((settings, spec)) = entry {
                    if let Some(spec) = spec {
                        planned.push((filename, spec));
                    }
                    self.events.insert(event_key, (event.into(), settings));
                }
                continue;
            }
            if matches!(self.target, "omp" | "opencode") {
                let filename = format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                let path = published_assets.join("specs").join(&filename);
                let entry = self.extension(event, &handler, matcher.as_deref(), &path)?;
                match (self.target, entry.is_some(), event, kind) {
                    ("omp", false, "PreCompact" | "SessionEnd", _) if matcher.as_deref().is_some_and(|pattern| pattern != "*") => note(self, Omitted, "OMP does not expose the source/reason required by this lifecycle matcher"),
                    ("omp", false, _, _) => note(self, Omitted, "OMP has no equivalent cancellable lifecycle hook"),
                    ("omp", true, "PermissionRequest", _) => note(self, Degraded, "OMP runs the permission hook before every tool call; allow preserves OMP's native approval policy and ask blocks the call"),
                    ("omp", true, "PreCompact", _) => note(self, Degraded, "OMP compaction hooks add summary context; decisions cannot cancel compaction"),
                    ("omp", true, "SessionStart" | "SessionEnd", _) => note(self, Degraded, "OMP session lifecycle hooks are notifications; decisions cannot cancel startup or shutdown"),
                    ("omp", true, _, _) => note(self, Emulated, "executed through an OMP extension"),
                    (_, false, _, _) => note(self, Omitted, "OpenCode has no equivalent lifecycle hook"),
                    (_, true, "UserPromptSubmit", _) => note(self, Degraded, "OpenCode exposes chat.message after receipt rather than Claude's submit hook"),
                    (_, true, _, "command") => note(self, Native, "rendered into generated OpenCode plugin"),
                    (_, true, _, _) => note(self, Emulated, "wrapped into generated OpenCode plugin"),
                }
                if let Some(entry) = entry {
                    let spec = self.spec(event, payload, matcher.as_deref(), published_assets);
                    planned.push((filename, spec));
                    self.events.insert(event_key, (event.into(), entry));
                }
                continue;
            }
            if self.target == "codex" {
                let filename = format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                let path = published_assets.join("specs").join(&filename);
                let command = self.hook_plan(
                    &path,
                    &[
                        event.as_bytes(),
                        kind.as_bytes(),
                        if layer == 0 { b"native" } else { path.as_os_str().as_encoded_bytes() },
                    ],
                )?;
                if command.is_empty() {
                    note(self, Omitted, "Codex has no such hook event");
                    continue;
                }
                if matches!(kind, "command" | "prompt") {
                    note(self, Native, "rendered into Codex native hooks.json");
                } else {
                    note(self, Emulated, "wrapped into agentpack hook-exec for Codex");
                }
                if layer == 0 {
                    continue;
                }
                let handler = if kind == "prompt" {
                    let mut value = payload["Prompt"].clone();
                    value["type"] = "prompt".into();
                    value
                } else {
                    planned.push((
                        filename,
                        self.spec(event, payload, matcher.as_deref(), published_assets),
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
            if !EVENTS.contains(&event) {
                note(self, Omitted, "Claude Code has no such hook event");
                continue;
            }
            if kind == "command" {
                note(self, Emulated, "wrapped command hook to preserve package-relative working directory");
            } else {
                note(self, Native, &format!("rendered Claude {kind} hook natively"));
            }
            let kind = kind.to_owned();
            let mut output = if kind == "command" {
                let mut fields = if dialect == Dialect::Claude {
                    handler_extra(handler)
                } else {
                    Map::new()
                };
                if let Some(timeout) = payload["Command"]["timeout_secs"].as_u64() {
                    fields.insert("timeout".into(), timeout.into());
                }
                let filename = format!("{event_index:03}-{group_index:03}-{hook_index:03}.json");
                let spec = published_assets.join("specs").join(&filename);
                let contents = self.spec(event, payload, matcher.as_deref(), published_assets);
                planned.push((filename, contents));
                let command = self.hook_plan(&spec, &[spec.as_os_str().as_encoded_bytes()])?;
                fields.insert("command".into(), command.into());
                fields
            } else {
                let mut fields = handler_extra(handler);
                let Value::Object(variants) = payload else {
                    unreachable!("execution handler object")
                };
                let (_, Value::Object(canonical)) = variants.into_iter().next().unwrap() else {
                    unreachable!("execution handler fields")
                };
                fields.extend(canonical);
                fields
            };
            output.insert("type".into(), kind.into());
            group.insert("hooks".into(), json!([output]));
            self.events.insert(event_key, (event.into(), group.into()));
        }
        self.has_selected_hooks |= layer != 0;
        Ok(Some(planned))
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
        let executable = crate::program()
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

    fn execution_spec<'a>(&self, event: &'a str, payload: Value, matcher: Option<&'a str>, assets: &Path) -> ExecutionSpec<'a> {
        ExecutionSpec {
            target: self.target,
            event,
            handler: payload,
            working_dir: assets.join("package"),
            matcher,
        }
    }

    fn spec(&self, event: &str, payload: Value, matcher: Option<&str>, assets: &Path) -> String {
        pretty(&self.execution_spec(event, payload, matcher, assets))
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

    fn write_agy(
        self,
        stage: &Path,
        mut emit: impl FnMut(&Path, String) -> Result<(), Error>,
    ) -> Result<(), Error> {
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
            emit(
                &stage.join("hooks.json"),
                pretty(&json!({"agentpack":events})),
            )?;
        }
        Ok(())
    }

    fn write_extension(
        mut self,
        stage: &Path,
        mut emit: impl FnMut(&Path, String) -> Result<(), Error>,
    ) -> Result<(), Error> {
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
        emit(&script, data)?;
        let executable = crate::program()
            .and_then(fs::canonicalize)
            .map_err(|error| io_error(stage, error))?;
        let entries = self
            .events
            .into_values()
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>();
        let contents = pretty(&json!({"agentpack":executable,"hooks":entries}));
        emit(&root.join(config), contents)
    }

    pub(super) fn write(self, stage: &Path) -> Result<(), Error> {
        self.render(stage, |path, contents| {
            let parent = path.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            write_rendered(path, contents)
        })
    }

    fn render(
        self,
        stage: &Path,
        mut emit: impl FnMut(&Path, String) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.target == super::MANAGED {
            if self.events.is_empty() {
                return Ok(());
            }
            let specs = self.events.into_values().map(|(_, spec)| spec).collect::<Vec<_>>();
            let data = pretty(&specs);
            if data.len() > 8 << 20 {
                return Err(rejected("managed hook plan exceeds 8 MiB"));
            }
            return emit(&stage.join(crate::launch::managed::HOOKS), data);
        }
        if matches!(self.target, "omp" | "opencode") {
            return self.write_extension(stage, emit);
        }
        if self.target == "agy" {
            return self.write_agy(stage, emit);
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
                emit(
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
        emit(&path, crate::pm::go_json_escapes(&contents) + "\n")
    }
}

fn pretty(value: &impl Serialize) -> String {
    crate::pm::go_json_escapes(&serde_json::to_string_pretty(value).unwrap()) + "\n"
}

fn validate_source(root: &Value, dialect: Dialect) -> Result<(), &'static str> {
    let root = root.as_object().ok_or("hook file must be a JSON object")?;
    let events = root.get("hooks").and_then(Value::as_object)
        .ok_or("hook file must contain a top-level hooks object")?;
    for (name, groups) in events {
        if event_name(name, dialect).is_none() {
            continue;
        }
        for group in groups.as_array().ok_or("event groups must be arrays")? {
            if dialect == Dialect::Cursor {
                validate_handler(group, true)?;
                continue;
            }
            if !group.is_object() {
                return Err("matcher groups must be objects");
            }
            for handler in group["hooks"].as_array().ok_or("matcher groups must contain hooks arrays")? {
                validate_handler(handler, false)?;
            }
        }
    }
    Ok(())
}

fn validate_handler(value: &Value, cursor: bool) -> Result<(), &'static str> {
    let handler = value.as_object().ok_or("hook entries must be JSON objects")?;
    let kind = match handler.get("type") {
        None if cursor => "command",
        Some(Value::String(kind)) => kind.as_str(),
        _ => return Err("hook entries must include type"),
    };
    match kind {
        "command" => {
            if !value["command"].is_string() {
                return Err("command hook missing command");
            }
            if value["args"].as_array().is_some_and(|args| args.iter().any(|arg| !arg.is_string())) {
                return Err("command hook args must be strings");
            }
        }
        "http" if !value["url"].is_string() => return Err("http hook missing url"),
        "prompt" if !value["prompt"].is_string() => return Err("prompt hook missing prompt"),
        "agent" if !value["prompt"].is_string() && !value["instruction"].is_string() => {
            return Err("agent hook missing prompt");
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn package_sources(
    snapshot: &Path,
    module: &str,
    selection: &Selection,
) -> Result<Vec<Source>, Error> {
    let root = snapshot
        .canonicalize()
        .map_err(|error| io_error(snapshot, error))?;
    let mut files = BTreeSet::new();
    let read = |relative: &str, files: &mut BTreeSet<_>| -> Result<Option<Vec<u8>>, Error> {
        let path = root.join(relative);
        let canonical = match path.canonicalize() {
            Ok(canonical) => canonical,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(&path, error)),
        };
        if !canonical.starts_with(&root) || !files.insert(canonical.clone()) {
            return Ok(None);
        }
        document(&canonical)
    };
    let read_hook = |relative: &str, files: &mut BTreeSet<_>| -> Result<Option<_>, Error> {
        Ok(read(relative, files)?.map(|bytes| {
            let digest = super::provenance::hex(&Sha256::digest(&bytes));
            let (value, invalid) = match serde_json::from_slice(&bytes) {
                Ok(value) => (value, None),
                Err(error) if error.is_eof() => {
                    (Value::Null, Some("unexpected end of JSON input".into()))
                }
                Err(error) => (Value::Null, Some(error.to_string())),
            };
            (value, digest, invalid.map(SourceError::File))
        }))
    };
    let mut sources = Vec::new();
    let default = "hooks/hooks.json";
    if let Some((value, digest, invalid)) = read_hook(default, &mut files)? {
        let dialect = if value["hooks"].as_object().is_some_and(|events| {
            !events.keys().any(|name| EVENTS.contains(&name.as_str()))
                && events.keys().any(|name| cursor_event(name).is_some())
        }) {
            Dialect::Cursor
        } else {
            Dialect::Claude
        };
        sources.push(Source {
            relative: default.into(),
            value,
            dialect,
            digest,
            invalid,
        });
    }
    for (vendor, dialect) in [
        ("omp", Dialect::Claude),
        ("codex", Dialect::Codex),
        ("cursor", Dialect::Cursor),
        ("claude", Dialect::Claude),
    ] {
        let manifest = format!(".{vendor}-plugin/plugin.json");
        let Some(bytes) = read(&manifest, &mut files)? else {
            continue;
        };
        let Some(doc) = crate::cli::definition::document::parse_jsonc(&bytes) else {
            continue;
        };
        let manifest_digest = super::provenance::hex(&Sha256::digest(&bytes));
        let declared = &doc["hooks"];
        if dialect == Dialect::Codex
            && (declared.is_null() || declared.as_array().is_some_and(Vec::is_empty))
        {
            if let Some((value, digest, invalid)) = read_hook("hooks.json", &mut files)? {
                sources.push(Source {
                    relative: "hooks.json".into(),
                    value,
                    dialect,
                    digest,
                    invalid,
                });
            }
        }
        let items = declared
            .as_array()
            .map_or_else(|| std::slice::from_ref(declared), Vec::as_slice);
        for reference in items.iter().filter_map(Value::as_str).filter(|path| !path.trim().is_empty()) {
            match declared_path(&root, reference) {
                Ok(relative) => if let Some((value, digest, invalid)) = read_hook(&relative, &mut files)? {
                    sources.push(Source {
                        relative,
                        value,
                        dialect,
                        digest,
                        invalid,
                    });
                },
                Err(error) => sources.push(Source {
                    relative: manifest.clone(),
                    value: Value::Null,
                    dialect,
                    digest: manifest_digest.clone(),
                    invalid: Some(SourceError::Declaration(error)),
                }),
            }
        }
        for (index, value) in items.iter().filter(|value| value.is_object()).enumerate() {
            let value = if value["hooks"].is_object() {
                value.clone()
            } else {
                json!({"hooks": value})
            };
            sources.push(Source {
                relative: format!("{manifest}#hooks[{index}]"),
                value,
                dialect,
                digest: manifest_digest.clone(),
                invalid: None,
            });
        }
    }
    // Discovery failures are reported even when the hook file is disabled.
    sources.retain(|source| {
        let relative = source.relative.split_once("#hooks[")
            .map_or(source.relative.as_str(), |(path, _)| path);
        source.invalid.is_some() || selection.package(module, relative)
    });
    for Source {
        relative,
        value,
        dialect,
        invalid,
        ..
    } in &mut sources
    {
        if invalid.is_none() {
            if let Err(error) = validate_source(value, *dialect) {
                let file = relative.split_once("#hooks[").map_or(relative.as_str(), |(path, _)| path);
                let file = root.join(file);
                let file = file.canonicalize().unwrap_or(file);
                *invalid = Some(SourceError::File(format!("invalid hook file {}: {error}", file.display())));
            }
        }
        if invalid.is_some() {
            eprintln!("warning: {module} {relative}: skipping invalid hook file");
            *value = Value::Null;
        }
    }
    Ok(sources)
}

fn declared_path(root: &Path, reference: &str) -> Result<String, String> {
    let relative = reference.replace('\\', "/");
    if Path::new(&relative).has_root() || Path::new(&relative).is_absolute() ||
        (cfg!(windows) && relative.as_bytes().get(1) == Some(&b':')) {
        return Err(format!("path {reference:?} is absolute; it must be relative to the package"));
    }
    if relative.split('/').any(|part| part == "..") {
        return Err(format!("path {reference:?} leaves the package"));
    }
    let canonical = root.join(&relative).canonicalize().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("path {reference:?} does not exist in the package")
        } else {
            format!("path {reference:?} cannot be resolved: {error}")
        }
    })?;
    if !canonical.starts_with(root) {
        return Err(format!("path {reference:?} resolves outside the package"));
    }
    Ok(relative.strip_prefix("./").unwrap_or(&relative).to_owned())
}
