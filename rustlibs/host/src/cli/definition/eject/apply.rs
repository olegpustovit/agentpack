use super::{
    BEGIN, EJECT, END, Entry, Failure, Invocation, Key, Manifest, Roots, io_detail, project_file,
    read_manifest, remove,
};
use crate::cli::definition::{home, mode_component, package::Staging, state_dir};
use crate::launch::codex::generation::Home;
use crate::launch::staging::rule::{markdown_stem, Rule};
use crate::{libraries, pm::frozen};
use jsonc_parser::{
    ParseOptions,
    cst::{CstInputValue, CstRootNode},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table};

const TARGETS: [&str; 4] = ["claude", "cursor", "codex", "agy"];
const GUIDANCE_BEGIN: &str = "<!-- agentpack:guidance:begin -->";
const GUIDANCE_END: &str = "<!-- agentpack:guidance:end -->";

pub(super) fn run(inv: &Invocation, args: &[&str], roots: &Roots) -> Result<(), Failure> {
    let mut targets = Vec::new();
    for &arg in args {
        let target = if matches!(arg, "agent" | "cursor-agent") {
            "cursor"
        } else {
            arg
        };
        if !TARGETS.contains(&target) {
            return Err(if matches!(target, "grok" | "omp" | "opencode") {
                format!("eject does not write for {target}, which runs in a terminal: start it with \x60agentpack {target}\x60")
            } else {
                format!("unknown harness target {target:?}")
            }.into());
        }
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    if targets.is_empty() {
        targets.extend(TARGETS);
    }
    let mode = match inv.global("mode") {
        "" => "default",
        mode => mode,
    };
    let workspace = &roots.workspace;
    let definition = &roots.definition;
    let checkout = fs::File::open(workspace).map_err(io_message)?;
    checkout.lock().map_err(io_message)?;
    let previous = read_manifest(workspace)?;
    let ejected_files = previous.iter().flat_map(|manifest| manifest.files.iter().flatten())
        .map(|name| project_file(workspace, name))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut pm = libraries::load_pinned("pm")?.allocate()?;
    frozen::synchronize(&mut pm, definition, workspace, mode, frozen::SyncOptions {
        ejected_files,
        ..Default::default()
    })?;
    let state = state_dir(&home()?, definition);
    let staging = Staging::read(&state, &mode_component(mode))?;
    let codex = targets
        .contains(&"codex")
        .then(|| {
            Home::current(definition, &staging.generation, &state, mode)?
                .ok_or_else(|| "no Codex home is staged".to_owned())
        })
        .transpose()?;
    let output = workspace.join(EJECT);
    let parent = output.parent().unwrap();
    fs::create_dir_all(parent).map_err(io_message)?;
    let scratch = tempfile::tempdir_in(parent).map_err(io_message)?;
    let stage = scratch.path().join("stage");
    let portable_stage = output.join("stage");
    let mut rewrites = vec![(&staging.generation, portable_stage)];
    let codex_copy = scratch.path().join("codex");
    if let Some(home) = &codex {
        rewrites.push((&home.root, output.join("codex")));
    }
    let mut visiting = BTreeSet::new();
    copy_staged(
        &staging.generation,
        &staging.generation,
        &stage,
        &rewrites,
        &mut visiting,
    )?;
    if let Some(home) = &codex {
        fs::create_dir(&codex_copy).map_err(io_message)?;
        for name in [
            "skills",
            "agents",
            "hooks",
            "hooks.json",
            "AGENTS.md",
            "config.toml",
        ] {
            copy_staged(
                &home.root,
                &home.root.join(name),
                &codex_copy.join(name),
                &rewrites,
                &mut visiting,
            )?;
        }
    }
    if previous.is_some() {
        remove(workspace).map_err(|error| format!("remove the previous eject: {error}"))?;
        fs::create_dir_all(parent).map_err(io_message)?;
    } else if output.symlink_metadata().is_ok() {
        return Err(format!("{} exists without an eject manifest", output.display()).into());
    }
    let mut plan = Plan {
        workspace,
        manifest: Manifest {
            version: 1,
            mode: mode.to_owned(),
            targets: targets.iter().map(|name| (*name).to_owned()).collect(),
            ..Manifest::default()
        },
        changes: BTreeMap::new(),
    };
    let mut overlay = None;
    for &target in &targets {
        match target {
            "claude" => plan.claude(&stage)?,
            "cursor" => plan.cursor(&stage)?,
            "codex" => plan.codex(&codex_copy)?,
            "agy" => {
                let bundle = stage.join("agy/agentpack-bundle");
                require_bundle(&bundle, "plugin.json", "Antigravity")?;
                let name = ".agents/plugins/agentpack-bundle";
                overlay = Overlay::move_aside(workspace, name, scratch.path())?;
                plan.copies(&bundle, Path::new(name))?;
            }
            _ => unreachable!(),
        }
    }
    let written = plan.written();
    plan.commit(scratch, &output)?;
    if let Some(overlay) = overlay {
        overlay.retire(&state.join("agy-overlay.manifest"))?;
    }
    if inv.global("quiet") != "true" {
        println!(
            "Ejected mode {mode} for [{}] into {EJECT}; {written} project file(s) and setting(s) written.",
            targets.join(" ")
        );
        println!(
            "Run \x60agentpack eject\x60 again after a change to agentpack.toml, and \x60agentpack eject --remove\x60 to take it out."
        );
    }
    Ok(())
}

fn io_message(error: io::Error) -> String {
    io_detail(&error)
}

struct Overlay {
    path: PathBuf,
    backup: tempfile::TempDir,
    committed: bool,
}

impl Overlay {
    fn move_aside(workspace: &Path, name: &str, scratch: &Path) -> Result<Option<Self>, String> {
        let path = workspace.join(name);
        let owned = match path.symlink_metadata() {
            Ok(info) => {
                info.is_symlink() || info.is_dir() && path.join(".agentpack-overlay").is_file()
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(io_message(error)),
        };
        if !owned {
            return Ok(None);
        }
        for parent in path.ancestors().skip(1).take(2) {
            if !parent.symlink_metadata().is_ok_and(|info| info.is_dir()) {
                return Err(format!(
                    "unsafe Antigravity overlay parent {}",
                    parent.display()
                ));
            }
        }
        let backup = tempfile::tempdir_in(scratch.parent().unwrap()).map_err(io_message)?;
        fs::rename(&path, backup.path().join("overlay")).map_err(io_message)?;
        Ok(Some(Self {
            path,
            backup,
            committed: false,
        }))
    }

    fn retire(mut self, state: &Path) -> Result<(), String> {
        self.committed = true;
        match fs::remove_file(state) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_message(error)),
            _ => Ok(()),
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if !self.committed {
            if self.path.is_dir() {
                let _ = fs::remove_dir(&self.path);
            }
            if fs::create_dir_all(self.path.parent().unwrap())
                .and_then(|()| fs::rename(self.backup.path().join("overlay"), &self.path))
                .is_err()
            {
                self.backup.disable_cleanup(true);
                crate::state::obs::command_failure(&["eject".into()]);
            }
        }
    }
}

fn copy_staged(
    boundary: &Path,
    source: &Path,
    dest: &Path,
    rewrites: &[(&PathBuf, PathBuf)],
    visiting: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    if source
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, ".rebuild.lock" | "cli-config.json" | ".system"))
    {
        return Ok(());
    }
    let metadata = match source.symlink_metadata() {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_message(error)),
    };
    if metadata.is_symlink() {
        // Staged homes can link to credentials or history outside the leased generation.
        if let Ok(resolved) = source.canonicalize() {
            if resolved.starts_with(boundary) {
                copy_staged(boundary, &resolved, dest, rewrites, visiting)?;
            }
        }
    } else if metadata.is_dir() {
        if !visiting.insert(source.to_owned()) {
            return Err(format!("cyclic staged tree: {}", source.display()));
        }
        fs::create_dir_all(dest).map_err(io_message)?;
        for entry in fs::read_dir(source).map_err(io_message)? {
            let entry = entry.map_err(io_message)?;
            copy_staged(
                boundary,
                &entry.path(),
                &dest.join(entry.file_name()),
                rewrites,
                visiting,
            )?;
        }
        visiting.remove(source);
    } else if metadata.is_file() {
        let bytes = fs::read(source).map_err(io_message)?;
        let mut bytes = bytes;
        if !bytes.contains(&0) {
            if let Ok(text) = std::str::from_utf8(&bytes) {
                let edited = rewrites.iter().fold(text.to_owned(), |text, (from, to)| {
                    text.replace(&*from.to_string_lossy(), &to.to_string_lossy())
                });
                bytes = edited.into_bytes();
            }
        }
        fs::write(dest, bytes).map_err(io_message)?;
        fs::set_permissions(dest, metadata.permissions()).map_err(io_message)?;
    }
    Ok(())
}

fn require_bundle(bundle: &Path, marker: &str, target: &str) -> Result<(), String> {
    if bundle.join(marker).is_file() {
        Ok(())
    } else {
        Err(format!("no {target} bundle is staged"))
    }
}

struct Change {
    before: Option<Vec<u8>>,
    after: Vec<u8>,
}

struct Plan<'a> {
    workspace: &'a Path,
    manifest: Manifest,
    changes: BTreeMap<String, Change>,
}

impl Plan<'_> {
    fn claude(&mut self, stage: &Path) -> Result<(), String> {
        let bundle = stage.join("plugins/agentpack-bundle");
        require_bundle(&bundle, ".claude-plugin/plugin.json", "Claude Code")?;
        self.artifacts(&bundle, ".claude", &["skills", "commands", "agents"])?;
        self.claude_rules(&bundle.join("rules"))?;
        self.mcp(&bundle.join(".mcp.json"), ".mcp.json")?;
        let settings = ".claude/settings.json";
        let prefs = json(&bundle.join("agentpack-settings.json"))?;
        if let Some(servers) = prefs["enabledMcpjsonServers"].as_array() {
            for server in servers {
                self.json(settings, &["enabledMcpjsonServers"], server, true)?;
            }
        }
        if bundle.join(".lsp.json").is_file() {
            eprintln!(
                "note: language servers are not ejected for Claude Code: only a plugin can declare them; start it with \x60agentpack claude\x60 to use them"
            );
        }
        self.hooks(&bundle.join("hooks/hooks.json"), settings, true)
    }

    fn claude_rules(&mut self, source: &Path) -> Result<(), String> {
        let mut rules = BTreeMap::new();
        for path in children(source)? {
            let Some(stem) = path.file_name().and_then(|name| name.to_str()).and_then(markdown_stem) else {
                continue;
            };
            if path.is_dir() {
                continue;
            }
            let text = fs::read_to_string(&path).map_err(io_message)?;
            let rule = Rule::parse(&text, stem);
            if !rule.always && rule.globs.is_empty() {
                continue;
            }
            if rule.name.is_empty() || rule.name.contains(['/', '\\', ':', '\0']) || matches!(rule.name.as_str(), "." | "..") {
                return Err(format!("invalid Claude rule name in {}", path.display()));
            }
            let mut output = String::new();
            if !rule.always {
                output.push_str("---\npaths:\n");
                for glob in &rule.globs {
                    let quoted = serde_json::to_string(glob).unwrap();
                    output.push_str(&format!("  - {}\n", crate::pm::go_json_escapes(&quoted)));
                }
                output.push_str("---\n\n");
            }
            output.push_str(rule.body.trim());
            output.push('\n');
            rules.insert(format!(".claude/rules/{}.md", rule.name), output);
        }
        for (name, data) in rules {
            self.new_file(&name, data.into_bytes())?;
        }
        Ok(())
    }

    fn cursor(&mut self, stage: &Path) -> Result<(), String> {
        let bundle = stage.join("cursor/agentpack-bundle");
        if !bundle.is_dir() {
            return Err("no Cursor bundle is staged".into());
        }
        self.artifacts(
            &bundle,
            ".cursor",
            &["skills", "commands", "agents", "rules"],
        )?;
        self.mcp(&bundle.join("mcp.json"), ".cursor/mcp.json")?;
        self.hooks(
            &stage.join("cursor-home/.cursor/hooks.json"),
            ".cursor/hooks.json",
            false,
        )
    }

    fn codex(&mut self, source: &Path) -> Result<(), String> {
        for skill in children(&source.join("skills"))? {
            if skill.is_dir()
                && !skill
                    .file_name()
                    .unwrap()
                    .as_encoded_bytes()
                    .starts_with(b".")
            {
                self.copies(
                    &skill,
                    &Path::new(".agents/skills").join(skill.file_name().unwrap()),
                )?;
            }
        }
        self.copies(&source.join("agents"), Path::new(".codex/agents"))?;
        let path = ".codex/config.toml";
        let staged = read_optional(&source.join("config.toml"))?.unwrap_or_default();
        let staged = std::str::from_utf8(&staged)
            .map_err(|error| error.to_string())?
            .parse::<DocumentMut>()
            .map_err(|error| format!("parse staged Codex config: {error}"))?;
        if let Some(servers) = staged.get("mcp_servers").and_then(Item::as_table_like) {
            let mut keys = Vec::new();
            let change = self.change(path)?;
            let mut config = std::str::from_utf8(&change.after)
                .map_err(|error| error.to_string())?
                .parse::<DocumentMut>()
                .map_err(|error| format!("parse {path}: {error}"))?;
            let table = config
                .entry("mcp_servers")
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()
                .ok_or(".codex/config.toml: mcp_servers must be a table")?;
            for (name, server) in servers.iter() {
                if let Some(existing) = table.get(name) {
                    if existing.to_string() != server.to_string() {
                        return Err(conflict(&format!("{path} already sets mcp_servers.{name}")));
                    }
                } else {
                    table.insert(name, server.clone());
                    keys.push(Key {
                        file: path.to_owned(),
                        path: vec!["mcp_servers".into(), name.into()],
                    });
                }
            }
            if !keys.is_empty() {
                change.after = config.to_string().into_bytes();
                self.manifest.toml_keys.extend(keys);
            }
        }
        self.hooks(&source.join("hooks.json"), ".codex/hooks.json", false)?;
        if let Some(data) = read_optional(&source.join("AGENTS.md"))? {
            let text = std::str::from_utf8(&data).map_err(|error| error.to_string())?;
            if let Some((_, rest)) = text.split_once(GUIDANCE_BEGIN) {
                if let Some((body, _)) = rest.split_once(GUIDANCE_END) {
                    let change = self.change("AGENTS.md")?;
                    let text =
                        std::str::from_utf8(&change.after).map_err(|error| error.to_string())?;
                    if text.contains(BEGIN) {
                        return Err(conflict("AGENTS.md already holds an agentpack eject block"));
                    }
                    let prefix = if text.is_empty() {
                        ""
                    } else if text.ends_with('\n') {
                        "\n"
                    } else {
                        "\n\n"
                    };
                    change.after =
                        format!("{text}{prefix}{BEGIN}\n{}\n{END}\n", body.trim()).into_bytes();
                    self.manifest.blocks.push("AGENTS.md".into());
                }
            }
        }
        Ok(())
    }

    fn artifacts(&mut self, bundle: &Path, dir: &str, kinds: &[&str]) -> Result<(), String> {
        for kind in kinds {
            self.copies(&bundle.join(kind), &Path::new(dir).join(kind))?;
        }
        Ok(())
    }

    fn copies(&mut self, source: &Path, dest: &Path) -> Result<(), String> {
        for path in children(source)? {
            let file = dest.join(path.file_name().unwrap());
            if path.is_dir() {
                self.copies(&path, &file)?;
                continue;
            }
            let name = file.to_str().ok_or("eject path must be UTF-8")?;
            self.new_file(name, fs::read(&path).map_err(io_message)?)?;
        }
        Ok(())
    }

    fn new_file(&mut self, name: &str, data: Vec<u8>) -> Result<(), String> {
        let change = self.change(name)?;
        if change.before.is_some() {
            return Err(conflict(&format!("{name} exists")));
        }
        change.after = data;
        self.manifest.files.get_or_insert_with(Vec::new).push(name.to_owned());
        Ok(())
    }

    fn mcp(&mut self, source: &Path, dest: &str) -> Result<(), String> {
        if let Some(servers) = json(source)?["mcpServers"].as_object() {
            for (name, value) in servers {
                self.json(dest, &["mcpServers", name], value, false)?;
            }
        }
        Ok(())
    }

    fn hooks(&mut self, source: &Path, dest: &str, skip_guidance: bool) -> Result<(), String> {
        let config = json(source)?;
        if let Some(events) = config["hooks"].as_object() {
            for (event, hooks) in events {
                if let Some(hooks) = hooks.as_array() {
                    for hook in hooks {
                        if skip_guidance && hook.to_string().contains("hook-exec inject-guidance") {
                            continue;
                        }
                        self.json(dest, &["hooks", event], hook, true)?;
                    }
                }
            }
            if !events.is_empty() {
                if let Some(version) = config.get("version") {
                    self.json(dest, &["version"], version, false)?;
                }
            }
        }
        Ok(())
    }

    fn json(
        &mut self,
        file: &str,
        keys: &[&str],
        value: &Value,
        append: bool,
    ) -> Result<(), String> {
        let change = self.change(file)?;
        let text = std::str::from_utf8(&change.after).map_err(|error| error.to_string())?;
        let root = CstRootNode::parse(
            if text.trim().is_empty() { "{}\n" } else { text },
            &ParseOptions::default(),
        )
        .map_err(|error| format!("parse {file}: {error}"))?;
        let mut object = root
            .object_value()
            .ok_or_else(|| format!("{file}: expected a JSON object"))?;
        let (key, ancestors) = keys.split_last().unwrap();
        for key in ancestors {
            object = match object.get(key) {
                Some(prop) => prop
                    .value()
                    .and_then(|value| value.as_object())
                    .ok_or_else(|| conflict(&format!("{file}: {key} must be an object")))?,
                None => object
                    .append(key, CstInputValue::Object(Vec::new()))
                    .value()
                    .unwrap()
                    .as_object()
                    .unwrap(),
            };
        }
        let previous = object.get(key).and_then(|property| property.value());
        if append {
            if let Some(previous) = previous {
                previous
                    .as_array()
                    .ok_or_else(|| conflict(&format!("{file}: {} is not a list", keys.join("."))))?
                    .append(cst(value));
            } else {
                object.append(key, CstInputValue::Array(vec![cst(value)]));
            }
        } else if let Some(previous) = previous {
            if *key == "version" || previous.to_serde_value().as_ref() == Some(value) {
                return Ok(());
            }
            return Err(conflict(&format!("{file} already sets {}", keys.join("."))));
        } else {
            object.append(key, cst(value));
        }
        let updated = if text.trim().is_empty() || serde_json::from_str::<Value>(text).is_ok() {
            pretty(
                &root
                    .value()
                    .and_then(|value| value.to_serde_value())
                    .unwrap(),
            )?
        } else {
            root.to_string().into_bytes()
        };
        change.after = updated;
        let key = Key {
            file: file.into(),
            path: keys.iter().map(|key| (*key).into()).collect(),
        };
        if append {
            self.manifest.json_entries.push(Entry {
                key,
                value: value.clone(),
            });
        } else {
            self.manifest.json_keys.push(key);
        }
        Ok(())
    }

    fn change(&mut self, name: &str) -> Result<&mut Change, String> {
        use std::collections::btree_map::Entry;
        Ok(match self.changes.entry(name.to_owned()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let before = read_optional(&project_file(self.workspace, name)?)?;
                let after = before.clone().unwrap_or_default();
                entry.insert(Change { before, after })
            }
        })
    }

    fn written(&self) -> usize {
        let mut written = BTreeSet::new();
        written.extend(self.manifest.files.iter().flatten().cloned());
        written.extend(self.manifest.blocks.iter().cloned());
        for key in self
            .manifest
            .json_keys
            .iter()
            .chain(&self.manifest.toml_keys)
        {
            written.insert(format!("{} {}", key.file, key.path.join(".")));
        }
        for entry in &self.manifest.json_entries {
            written.insert(format!("{} {}[]", entry.key.file, entry.key.path.join(".")));
        }
        written.len()
    }

    fn commit(mut self, scratch: tempfile::TempDir, output: &Path) -> Result<(), String> {
        if let Some(files) = &mut self.manifest.files {
            files.sort();
        }
        let copies: BTreeSet<_> = self.manifest.files.iter().flatten().collect();
        for (name, change) in &self.changes {
            if change.before.is_none() && !change.after.is_empty() && !copies.contains(name) {
                self.manifest.created.push(name.clone());
            }
        }
        fs::write(
            scratch.path().join("manifest.json"),
            pretty(&self.manifest)?,
        )
        .map_err(io_message)?;
        let mut applied = Vec::new();
        let result = (|| {
            for (name, change) in &self.changes {
                let file = project_file(self.workspace, name)?;
                if read_optional(&file)? != change.before {
                    return Err(conflict(&format!("{name} changed during eject")));
                }
                if change.before.as_deref().unwrap_or_default() != change.after
                    || copies.contains(name)
                {
                    write(&file, &change.after, change.before.is_some())?;
                    applied.push((file, change));
                }
            }
            fs::rename(scratch.path(), output).map_err(io_message)
        })();
        if result.is_err() {
            for (path, change) in applied.into_iter().rev() {
                let rolled_back = if let Some(original) = &change.before {
                    write(&path, original, true)
                } else {
                    fs::remove_file(&path).map_err(io_message).map(|()| {
                        super::prune(self.workspace, path.parent());
                    })
                };
                if rolled_back.is_err() {
                    crate::state::obs::command_failure(&["eject".into()]);
                }
            }
        }
        result
    }
}

fn conflict(message: &str) -> String {
    format!("eject would change files agentpack did not write; nothing was written:\n  {message}")
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    crate::launch::files::read_regular(path)
}

fn children(path: &Path) -> Result<Vec<PathBuf>, String> {
    let mut entries = match fs::read_dir(path) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()
            .map_err(io_message)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_message(error)),
    };
    entries.sort();
    Ok(entries)
}

fn json(source: &Path) -> Result<Value, String> {
    match read_optional(source)? {
        Some(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("parse {}: {error}", source.display())),
        None => Ok(Value::Null),
    }
}

fn cst(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => CstInputValue::Bool(*value),
        Value::Number(value) => CstInputValue::Number(value.to_string()),
        Value::String(value) => CstInputValue::String(value.clone()),
        Value::Array(values) => CstInputValue::Array(values.iter().map(cst).collect()),
        Value::Object(values) => CstInputValue::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), cst(value)))
                .collect(),
        ),
    }
}

fn pretty(value: &impl serde::Serialize) -> Result<Vec<u8>, String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    let mut data = crate::pm::go_json_escapes(&text).into_bytes();
    data.push(b'\n');
    Ok(data)
}

fn write(path: &Path, data: &[u8], replace: bool) -> Result<(), String> {
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent).map_err(io_message)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(io_message)?;
    let permissions = if replace {
        path.metadata().map_err(io_message)?.permissions()
    } else {
        fs::Permissions::from_mode(0o644)
    };
    file.as_file()
        .set_permissions(permissions)
        .map_err(io_message)?;
    file.write_all(data).map_err(io_message)?;
    file.as_file().sync_all().map_err(io_message)?;
    let saved = if replace {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    };
    saved.map(|_| ()).map_err(|error| io_message(error.error))
}
