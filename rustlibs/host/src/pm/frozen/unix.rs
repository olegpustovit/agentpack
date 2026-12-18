use crate::cli::definition::lock::Package;
mod authored;
mod claude;
mod generation;
mod hooks;
pub(crate) use generation::lease_published;
#[cfg(target_os = "linux")]
pub(crate) use generation::lock_publication_reader;
pub(super) mod launch;
mod launch_state;
mod lsp;
mod mcp;
mod mcp_stage;
mod plugin;
pub(super) mod preflight;
pub(crate) mod provenance;
mod publication;
pub(crate) mod transaction;
pub(super) mod records;
pub(super) mod sync;
pub(super) mod worker;

use super::super::{digest, valid_digest, verify};
use crate::libraries::{self, Handle};
use ap_abi::{
    ERR_OK, ERR_UNSUPPORTED, OP_PM_CACHE_VERIFY, OP_PM_DECODE_PROJECT_LOCK,
    OP_PM_DECODE_PROJECT_MANIFEST, OP_PM_DIGEST, OP_PM_LOCK_PINS, OP_PM_PREPARE_PROJECT_TREE,
    OP_PM_STAGE_FILES, OP_PM_STAGE_OVERLAY,
};
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, openat, renameat_with};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        io::OwnedFd,
    },
    path::{Component, Path, PathBuf},
};

const MAX_WIRE: usize = 16 * 1024 * 1024;
const PLUGIN_ROOT_VARS: [&str; 3] = ["${CLAUDE_PLUGIN_ROOT}", "${CURSOR_PLUGIN_ROOT}", "${PLUGIN_ROOT}"];
const PLUGIN_DATA_VARS: [&str; 2] = ["${CLAUDE_PLUGIN_DATA}", "${PLUGIN_DATA}"];
const PREPARE_MISMATCH: i32 = 3;
const PREPARE_NEEDS_MANIFEST: i32 = 5;

#[derive(Debug)]
pub(crate) enum Error {
    Unsupported(String),
    Refused(String),
}

impl From<String> for Error {
    fn from(reason: String) -> Self {
        Self::Refused(reason)
    }
}

fn unsupported(reason: impl Into<String>) -> Error {
    Error::Unsupported(reason.into())
}
fn rejected(reason: impl Into<String>) -> Error {
    Error::Refused(reason.into())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lock {
    #[serde(default)]
    packages: Vec<Package>,
    #[serde(default)]
    config: Config,
    #[serde(default)]
    legacy_content_hashes: usize,
    #[serde(default)]
    mcp_servers: Vec<serde_json::Value>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(default)]
    disabled_plugins: Vec<String>,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    dependencies: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
    #[serde(default)]
    mcp: Option<serde_json::Value>,
    #[serde(default)]
    modes: std::collections::BTreeMap<String, ModeDefinition>,
}

#[derive(Deserialize)]
struct ModeDefinition {
    base: String,
    #[serde(default)]
    enable: Vec<String>,
    #[serde(default)]
    disable: Vec<String>,
}

#[derive(Clone, Copy)]
struct ModeSelection<'a>(Option<&'a ModeDefinition>);

impl ModeSelection<'_> {
    fn all(&self) -> bool {
        self.0.is_none_or(|definition| definition.base == "all")
    }

    fn allows(&self, prefix: &str, name: &str) -> bool {
        self.allows_matching(|selector| selection_name(selector, prefix) == Some(name))
    }

    fn package_paths<'a>(&'a self, module: &'a str) -> impl Iterator<Item = &'a str> {
        self.0.into_iter().flat_map(|mode| mode.enable.iter().chain(&mode.disable))
            .filter_map(|selector| package_path_selector(selector))
            .filter(move |(selected_module, _)| *selected_module == module)
            .map(|(_, path)| path)
    }

    fn allows_package_path(&self, module: &str, relative: &Path) -> bool {
        let Some(mode) = self.0 else { return true };
        let specificity = |selectors: &[String]| {
            selectors.iter().filter_map(|selector| {
                if selection_name(selector, "package:") == Some(module) {
                    return Some(0);
                }
                let (selected_module, path) = package_path_selector(selector)?;
                if selected_module != module {
                    return None;
                }
                let path = crate::cli::definition::mode::normalize_relative_selector(path).ok()?;
                let path = Path::new(&path);
                relative.starts_with(path).then(|| path.components().count())
            }).max()
        };
        match (specificity(&mode.enable), specificity(&mode.disable)) {
            (Some(enabled), Some(disabled)) => enabled > disabled,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => self.all(),
        }
    }

    fn allows_authored_skill(&self, relative: &Path) -> bool {
        self.allows_matching(|selector| {
            selection_name(selector, ".agents:")
                .and_then(|path| crate::cli::definition::mode::normalize_relative_selector(path).ok())
                .is_some_and(|path| Path::new(&path).strip_prefix("skills").ok() == Some(relative))
        })
    }

    fn allows_authored_path(&self, relative: &Path) -> bool {
        self.allows_matching(|selector| {
            selection_name(selector, ".agents:")
                .and_then(|path| crate::cli::definition::mode::normalize_relative_selector(path).ok())
                .is_some_and(|path| Path::new(&path) == relative)
        })
    }

    fn allows_matching(&self, matches: impl Fn(&str) -> bool) -> bool {
        let Some(definition) = self.0 else {
            return true;
        };
        !definition.disable.iter().any(|selector| matches(selector))
            && (self.all() || definition.enable.iter().any(|selector| matches(selector)))
    }
}

fn selection_name<'a>(selector: &'a str, prefix: &str) -> Option<&'a str> {
    selector.trim().strip_prefix(prefix).map(str::trim).filter(|name| !name.is_empty())
}

fn package_path_selector(selector: &str) -> Option<(&str, &str)> {
    let (module, path) = selection_name(selector, "package-path:")?.split_once(':')?;
    Some((module.trim(), path.trim()))
}

fn plugin_data_dir(project: &Path, module: &str) -> Result<PathBuf, Error> {
    let (_, state, _) = generation::locations(project)?;
    let directory: String = module.chars().map(|ch| {
        if ch.is_ascii_alphanumeric() { ch.to_ascii_lowercase() } else { '-' }
    }).collect();
    let data = state.join("plugin-data").join(directory.trim_matches('-'));
    fs::create_dir_all(&data).map_err(|error| io_error(&data, error))?;
    Ok(data)
}

struct Input<'a> {
    package: &'a Package,
    source: PathBuf,
    files: Vec<PathBuf>,
    stage: bool,
    restore: bool,
}

fn staging_pm() -> Result<Handle, Error> {
    let library = libraries::load_pinned("pm")?;
    for (op, purpose) in [
        (OP_PM_DIGEST, "tree digest"),
        (OP_PM_CACHE_VERIFY, "tree verification"),
        (OP_PM_STAGE_FILES, "package file listing"),
        (OP_PM_STAGE_OVERLAY, "package selection"),
        (OP_PM_LOCK_PINS, "lock pin check"),
        (OP_PM_PREPARE_PROJECT_TREE, "package preparation"),
        (OP_PM_DECODE_PROJECT_LOCK, "raw project lock decode"),
        (OP_PM_DECODE_PROJECT_MANIFEST, "raw project manifest decode"),
    ] {
        if library.info.caps & (1 << (op - 1)) == 0 {
            return Err(unsupported(format!("pinned PM lacks {purpose} (op {op})")));
        }
    }
    Ok(library.allocate()?)
}

pub(super) fn sync(project: &Path, output: super::Output<'_>) -> Result<serde_json::Value, Error> {
    sync_with_pm(project, project, "default", output, &mut staging_pm()?)
}

pub(crate) fn sync_with_pm(
    project: &Path,
    workspace: &Path,
    mode: &str,
    output: super::Output<'_>,
    pm: &mut Handle,
) -> Result<serde_json::Value, Error> {
    let project = fs::canonicalize(project).map_err(|error| io_error(project, error))?;
    let lock_path = project.join("pack.lock");
    let manifest_path = project.join("agentpack.toml");
    let launching = matches!(
        output,
        super::Output::ClaudeLaunch(_, _) | super::Output::LaunchOverlay(_, _) | super::Output::CodexLaunch(_, _)
    );
    let builder = if matches!(output, super::Output::CheckGeneration) {
        Some(generation::Builder::open(&project)?)
    } else {
        None
    };
    let raw_lock = if launching {
        document(&lock_path)?
    } else {
        Some(required_document(&lock_path)?)
    };
    let raw_manifest = document(&manifest_path)?;
    render_packages(&project, workspace, mode, output, pm, builder.as_ref(), raw_manifest.as_deref(), raw_lock.as_deref(), None, || {
        if document(&lock_path)? != raw_lock || document(&manifest_path)? != raw_manifest {
            return Err(rejected("project definition changed during frozen sync"));
        }
        Ok(())
    })
}

fn render_packages(
    project: &Path,
    workspace: &Path,
    mode: &str,
    output: super::Output<'_>,
    pm: &mut Handle,
    builder: Option<&generation::Builder>,
    raw_manifest: Option<&[u8]>,
    raw_lock: Option<&[u8]>,
    mut plugin_mcp: Option<&mut std::collections::BTreeMap<String, crate::cli::definition::mcp::Entry>>,
    validate: impl FnOnce() -> Result<(), Error>,
) -> Result<serde_json::Value, Error> {
    use super::Output;
    let destination = match output {
        Output::Overlay(path)
        | Output::ClaudeBundle(path)
        | Output::ClaudeLaunch(path, _)
        | Output::ModeOverlay(path, _, _)
        | Output::CodexLaunch(path, _)
        | Output::LaunchOverlay(path, _) => Some(path),
        Output::CheckGeneration => None,
    };
    let lock = read_lock(pm, raw_lock)?;
    check_pins(pm, &lock.packages)?;
    let manifest = raw_manifest
        .map(|bytes| decode_manifest(pm, bytes, project))
        .transpose()?;
    let target = match output {
        Output::ClaudeLaunch(_, _) => Some("claude"),
        Output::CodexLaunch(_, _) => Some("codex"),
        Output::LaunchOverlay(_, target) => Some(target),
        _ => None,
    };
    let supports_mcp = target.is_some() || matches!(output, Output::ModeOverlay(..));
    let effective = staging_profile(
        workspace,
        manifest.as_ref(),
        &lock,
        mode,
        supports_mcp,
    )?;
    let selections = overlay(pm, &lock)?;
    let cache = libraries::agentpack_home()
        .ok_or_else(|| rejected("cannot find the Agentpack home"))?
        .join("cache");
    let inputs = plan_inputs(pm, &cache, &lock.packages, &selections, effective)?;
    let parent = match (destination, builder) {
        (Some(path), _) => path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
        (None, Some(builder)) => &builder.modes,
        (None, None) => unreachable!("generation builder required"),
    };
    let parent = fs::canonicalize(parent).map_err(|error| io_error(parent, error))?;
    if fs::canonicalize(&cache).is_ok_and(|cache| parent.starts_with(cache))
        || inputs.iter().any(|entry| parent.starts_with(&entry.source))
        || builder.is_some() && parent.starts_with(project)
    {
        return Err(rejected(
            "output directory lies within a package input or the cache",
        ));
    }

    let reservation = builder.map(generation::Builder::reserve).transpose()?;
    let result = (|| {
        let destination = if let Some(reservation) = &reservation {
            let plugins = reservation.root.join("plugins");
            fs::create_dir(&plugins).map_err(|error| io_error(&plugins, error))?;
            plugins.join("agentpack-bundle")
        } else {
            parent.join(
                destination
                    .and_then(Path::file_name)
                    .ok_or_else(|| rejected("output directory must have a name"))?,
            )
        };
        if exists(&destination)? {
            return Err(rejected("output directory already exists"));
        }
        let scratch = tempfile::Builder::new()
            .prefix(".ap-frozen-")
            .tempdir_in(
                reservation
                    .as_ref()
                    .map_or(parent.as_path(), |reservation| reservation.root.as_path()),
            )
            .map_err(|error| io_error(&destination, error))?;
        let stage = scratch.path().join("stage");
        fs::create_dir(&stage).map_err(|error| io_error(&stage, error))?;
        let mut staged = 0;
        let mut staged_plugins = 0;
        let mut restored = 0;
        let mut language_servers = lsp::LanguageServers::default();
        let lsp_roots = scratch.path().join("lsp-roots");
        let mut guidance = plugin::rules::Guidance::default();
        use crate::launch::staging::{MODE_ARTIFACTS, MODE_HOOKS, TARGETS};
        let mut hooks = Vec::new();
        match output {
            Output::ModeOverlay(_, root, codex) => {
                for (target, relative) in TARGETS.into_iter().filter(|(target, _)| *target != "grok") {
                    let published = if target == "codex" { codex.to_owned() } else { root.join(relative) };
                    hooks.push((hooks::Hooks::new(target), stage.join(MODE_HOOKS).join(target), published));
                }
            }
            Output::CodexLaunch(_, root) => hooks.push((hooks::Hooks::new("codex"), stage.clone(), root.to_owned())),
            _ => if let Some(target) = target.filter(|target| *target != "grok") {
                hooks.push((hooks::Hooks::new(target), stage.clone(), destination.clone()));
            },
        }
        let mut servers = std::collections::BTreeMap::new();
        let mut inputs = inputs;
        inputs.sort_by_key(|entry| &entry.package.cache_key);
        for entry in inputs {
            if !entry.stage && !entry.restore {
                continue;
            }
            let snapshot = tempfile::tempdir_in(scratch.path())
                .map_err(|error| io_error(scratch.path(), error))?;
            copy_input(&entry, snapshot.path())?;
            if entry.restore {
                prepare_local(pm, snapshot.path(), entry.package)?;
                restored += 1;
            } else {
                // Verify the exact private bytes the projection will consume.
                verify(pm, snapshot.path(), &entry.package.content_hash)?;
            }
            if entry.stage {
                let mut default_hooks = target == Some("grok") || matches!(output, Output::ModeOverlay(..));
                if !hooks.is_empty() {
                    let mut sources = hooks::package_sources(snapshot.path(), &entry.package.module)?;
                    sources.retain(|(relative, _, _)| {
                        let relative = relative.split_once("#hooks[").map_or(relative.as_str(), |(path, _)| path);
                        effective.allows_package_path(&entry.package.module, Path::new(relative))
                    });
                    let origin = hooks::Origin { module: &entry.package.module, key: &entry.package.cache_key, layer: if entry.package.kind == "skill" { 2 } else { 1 } };
                    for (hooks, path, published) in &mut hooks {
                        default_hooks |= hooks.collect(pm, snapshot.path(), path, published, &origin, &sources)?;
                    }
                }
                if entry.package.kind == "plugin" {
                    if supports_mcp {
                        language_servers.collect(pm, snapshot.path(), &lsp_roots, entry.package, effective)?;
                    }
                    let layout = match output {
                        Output::ModeOverlay(..) => {
                            if effective.allows_package_path(&entry.package.module, Path::new("mcp.json")) {
                                if let Some(servers) = plugin_mcp.as_deref_mut() {
                                    crate::cli::definition::mcp::plugin_entries(servers, snapshot.path(), &entry.package.module);
                                }
                            }
                            plugin::Layout::Mode
                        }
                        Output::LaunchOverlay(_, target) => plugin::Layout::Target(target),
                        Output::CodexLaunch(_, _) => plugin::Layout::Target("codex"),
                        _ => plugin::Layout::Claude,
                    };
                    if target.is_some() && effective.allows_package_path(&entry.package.module, Path::new("mcp.json")) {
                        crate::cli::definition::mcp::plugin_entries(&mut servers, snapshot.path(), &entry.package.module);
                    }
                    select_package_files(pm, snapshot.path(), entry.package, effective, true)?;
                    staged += plugin::stage(pm, snapshot.path(), &stage, &entry.package.module, layout, supports_mcp, default_hooks, &mut guidance)?;
                    staged_plugins += 1;
                } else {
                    select_package_files(pm, snapshot.path(), entry.package, effective, true)?;
                    staged += usize::from(stage_skill(snapshot.path(), &stage, entry.package)?);
                }
            }
        }
        if !hooks.is_empty() {
            if let Some((authored, source)) = hooks::authored_snapshot(pm, workspace, scratch.path(), effective)? {
                let origin = hooks::Origin { module: "dot-agents", key: "dot-agents-dot-agents", layer: 3 };
                let sources = [("hooks/hooks.json".into(), source, hooks::Dialect::Claude)];
                for (hooks, path, published) in &mut hooks {
                    hooks.collect(pm, authored.path(), path, published, &origin, &sources)?;
                }
            }
        }
        let launch_root = target.map(|target| match target {
            "claude" | "agy" | "grok" | "cursor" => destination.parent().and_then(Path::parent).unwrap(),
            _ => destination.parent().unwrap(),
        });
        match output {
            Output::ModeOverlay(_, root, _) => {
                let targets = TARGETS.map(|(target, _)| {
                    (target, stage.join(crate::launch::staging::MODE_ARTIFACTS).join(target))
                });
                language_servers.write(&lsp_roots, project, root, &targets)?;
            }
            _ => if let (Some(target), Some(root)) = (target, launch_root) {
                language_servers.write(&lsp_roots, project, root, &[(target, stage.clone())])?;
            },
        }
        if let Some(root) = launch_root {
            let mut servers = mcp_stage::finish(servers, workspace, manifest.as_ref(), &effective);
            let mut trees = mcp::Trees::new(root);
            for (name, entry) in &mut servers {
                if let Some(server) = mcp::pin(name, &entry.server, &lock.mcp_servers, Some(&mut trees))? {
                    entry.server = server;
                }
            }
            mcp_stage::resolve_plugin_paths(pm, &mut servers, &lock, effective, project, root)?;
            trees.write((target == Some("claude")).then_some(stage.as_path()))?;
            let (home, state, _) = generation::locations(project)?;
            mcp_stage::write_native_config(&stage, &home, &state, servers, manifest.as_ref().and_then(|manifest| manifest.mcp.as_ref()))?;
        }
        validate()?;
        for (hooks, path, _) in hooks {
            hooks.write(&path)?;
        }
        if matches!(target, Some("claude" | "codex" | "opencode" | "grok" | "omp")) || matches!(output, Output::ModeOverlay(..)) {
            guidance.authored(pm, workspace, effective)?;
        }
        match output {
            Output::ClaudeLaunch(..) => guidance.write_claude(&stage, &destination)?,
            Output::ModeOverlay(_, root, _) => {
                guidance.write_claude(&stage.join(MODE_HOOKS).join("claude"), &root.join("plugins/agentpack-bundle"))?;
                for target in ["codex", "opencode"] {
                    let source = authored::guidance_path(workspace, target, effective);
                    guidance.write_markdown(&stage.join(MODE_ARTIFACTS).join(target), source.as_deref())?;
                }
                for target in ["grok", "omp"] {
                    guidance.write_input(&stage.join(MODE_ARTIFACTS).join(target))?;
                }
            }
            Output::CodexLaunch(..) => {
                let source = authored::guidance_path(workspace, "codex", effective);
                guidance.write_markdown(&stage, source.as_deref())?;
            }
            Output::LaunchOverlay(_, "opencode") => guidance.write_markdown(&stage, None)?,
            Output::LaunchOverlay(_, "grok" | "omp") => guidance.write_input(&stage)?,
            _ => (),
        }
        match output {
            Output::CodexLaunch(..) => authored::write_named(pm, workspace, &stage, effective, "codex")?,
            Output::ModeOverlay(..) => authored::write_named(
                pm, workspace, &stage.join(crate::launch::staging::MODE_ARTIFACTS).join("codex"), effective, "codex",
            )?,
            _ => (),
        }
        let stage_digest = digest(pm, stage.as_os_str().as_encoded_bytes())?;
        let bundle_digest = if matches!(output, Output::Overlay(_) | Output::LaunchOverlay(_, _) | Output::CodexLaunch(_, _) | Output::ModeOverlay(..)) {
            None
        } else {
            let companions = match output {
                Output::ClaudeLaunch(_, bytes) => Some(bytes),
                _ => None,
            };
            claude::write_companions(&stage, companions)?;
            Some(digest(pm, stage.as_os_str().as_encoded_bytes())?)
        };
        renameat_with(CWD, &stage, CWD, &destination, RenameFlags::NOREPLACE)
            .map_err(|error| io_error(&destination, error.into()))?;
        let lock_hex: String = Sha256::digest(raw_lock.unwrap_or_default())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let mut receipt = serde_json::json!({
            "lockDigest": format!("sha256:{lock_hex}"),
            "stageDigest": stage_digest,
            "stagedSkills": staged,
            "stagedPlugins": staged_plugins,
            "localRestores": restored,
        });
        if let Some(bundle_digest) = bundle_digest {
            receipt["bundleDigest"] = serde_json::json!(bundle_digest);
        }
        if let Some(reservation) = &reservation {
            crate::pm::inventory::write_and_verify(
                &reservation.root,
                rustix::process::geteuid().as_raw(),
            )
            .map_err(|(code, error)| {
                if code == 2 {
                    unsupported(error)
                } else {
                    rejected(error)
                }
            })?;
            receipt["checkedGeneration"] =
                serde_json::json!(reservation.root.file_name().unwrap().to_str().unwrap());
        }
        Ok(receipt)
    })();
    if let Some(reservation) = reservation {
        reservation.discard()?;
    }
    result
}

pub(crate) fn check_artifact_providers<'a>(
    pm: &mut Handle,
    home: &Path,
    bytes: &[u8],
    selection: impl IntoIterator<Item = &'a str>,
) -> Result<(), String> {
    let lock = read_lock(pm, Some(bytes)).map_err(super::launch_error)?;
    if lock.packages.is_empty() {
        return Ok(());
    }
    let names = selection.into_iter()
        .map(|id| id.strip_prefix("skill:").map(str::to_uppercase))
        .collect::<Option<std::collections::BTreeSet<_>>>()
        .ok_or("cannot check non-skill artifact providers")?;
    check_pins(pm, &lock.packages).map_err(super::launch_error)?;
    let cache = home.join("cache");
    for entry in &lock.packages {
        validate_cache_key(entry).map_err(super::launch_error)?;
        let root = cache.join(&entry.cache_key);
        verify(pm, &root, &entry.content_hash)?;
        let found = if entry.kind == "skill" {
            names.contains(&skill_folder(entry).map_err(super::launch_error)?.to_uppercase())
        } else {
            list_files(pm, &root).map_err(super::launch_error)?.iter().any(|path| {
                let mut parts = path.iter().map(|part| part.to_str().unwrap());
                let root = parts.next();
                let component = match root {
                    Some(".agents" | ".claude" | ".cursor" | ".codex" | ".opencode" | ".grok" | ".agy" | ".omp") => parts.next(),
                    other => other,
                };
                component == Some("skills") && parts.next().is_some_and(|name| names.contains(&name.to_uppercase()))
                    && parts.next() == Some("SKILL.md") && parts.next().is_none()
            })
        };
        if found {
            return Err("an installed package already provides the selected skill".into());
        }
    }
    Ok(())
}

fn read_lock(pm: &mut Handle, input: Option<&[u8]>) -> Result<Lock, Error> {
    match input {
        Some(input) => decode(pm, OP_PM_DECODE_PROJECT_LOCK, &[input], "pack.lock"),
        None => Ok(Lock::default()),
    }
}

fn read_artifact_file(file: &mut File, path: &Path) -> Result<Vec<u8>, Error> {
    let meta = file.metadata().map_err(|error| io_error(path, error))?;
    if !meta.is_file() || meta.len() > MAX_WIRE as u64 {
        return Err(unsupported(
            "artifact source must be a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_WIRE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_error(path, error))?;
    if bytes.len() > MAX_WIRE {
        return Err(unsupported(
            "artifact source must be a bounded regular file",
        ));
    }
    Ok(bytes)
}

fn required_document(path: &Path) -> Result<Vec<u8>, Error> {
    document(path)?.ok_or_else(|| rejected(format!("missing {}", path.display())))
}

fn document(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    let file = match openat(CWD, path, input_flags(), Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(io_error(path, error.into())),
    };
    if !file
        .metadata()
        .map_err(|error| io_error(path, error))?
        .is_file()
    {
        return Err(unsupported(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut data = Vec::new();
    file.take((MAX_WIRE + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|error| io_error(path, error))?;
    if data.len() > MAX_WIRE {
        return Err(unsupported(format!(
            "{} exceeds the native input limit",
            path.display()
        )));
    }
    Ok(Some(data))
}

fn decode<T: serde::de::DeserializeOwned>(
    pm: &mut Handle,
    op: u32,
    parts: &[&[u8]],
    label: &str,
) -> Result<T, Error> {
    let (status, [data]) = pm.invoke(op, parts, MAX_WIRE)?;
    match status {
        ERR_OK => serde_json::from_slice(&data)
            .map_err(|_| rejected(format!("native PM returned an invalid {label} record"))),
        ERR_UNSUPPORTED => Err(unsupported(format!(
            "{label} requires the full TOML decoder"
        ))),
        _ => {
            let kind = serde_json::from_slice::<serde_json::Value>(&data)
                .ok()
                .and_then(|value| match value["error"].as_str() {
                    Some("malformedHash") => Some("invalid content_hash"),
                    Some("invalidKind") => Some("invalid package kind"),
                    Some("invalidModeBase") => Some("invalid mode base"),
                    Some("versionConflict" | "unsupportedVersion") => {
                        Some("invalid lockfile_version")
                    }
                    _ => None,
                })
                .unwrap_or("invalid input");
            Err(rejected(format!("{label}: {kind}")))
        }
    }
}

fn decode_manifest(pm: &mut Handle, data: &[u8], root: &Path) -> Result<Manifest, Error> {
    let basename = root
        .file_name()
        .unwrap_or(root.as_os_str())
        .to_str()
        .ok_or_else(|| unsupported("project directory name requires UTF-8"))?;
    decode(
        pm,
        OP_PM_DECODE_PROJECT_MANIFEST,
        &[data, basename.as_bytes()],
        "agentpack.toml",
    )
}

fn nul_field(wire: &mut Vec<u8>, field: &str) -> Result<(), Error> {
    if field.as_bytes().contains(&0) {
        return Err(unsupported("pin fields containing NUL"));
    }
    wire.extend_from_slice(field.as_bytes());
    wire.push(0);
    Ok(())
}

fn check_pins(pm: &mut Handle, packages: &[Package]) -> Result<(), Error> {
    let mut wire = vec![0];
    for entry in packages {
        wire.push(if entry.content_hash.is_empty() {
            b'0'
        } else {
            b'1'
        });
        for field in [
            &entry.module,
            &entry.kind,
            &entry.url,
            &entry.owner,
            &entry.repo,
            &entry.path,
            &entry.commit,
            &entry.cache_key,
            &entry.content_hash,
        ] {
            nul_field(&mut wire, field)?;
        }
    }
    let (status, [result]) = pm.invoke(OP_PM_LOCK_PINS, &[&wire], 73)?;
    if status == ERR_UNSUPPORTED {
        return Err(unsupported("pin identity requires host canonicalization"));
    }
    if status != ERR_OK || result.len() < 9 {
        return Err(rejected("invalid native pin check result"));
    }
    if result == [0; 9] {
        return Ok(());
    }
    let index = usize::try_from(u64::from_le_bytes(result[1..9].try_into().unwrap())).ok();
    let Some(entry) = index.and_then(|index| packages.get(index)) else {
        return Err(rejected("invalid native pin check index"));
    };
    match (result[0], result.len()) {
        (1, 9) => Err(rejected(format!(
            "missing GitHub pins for {}",
            entry.module
        ))),
        (2, 73) => {
            let expected = std::str::from_utf8(&result[9..])
                .map_err(|_| rejected("invalid expected cache key"))?;
            Err(rejected(format!(
                "pack.lock entry for {} has cache_key {}, expected {expected}",
                entry.module, entry.cache_key
            )))
        }
        _ => Err(rejected("invalid native pin decision")),
    }
}

fn staging_profile<'a>(
    project: &Path,
    manifest: Option<&'a Manifest>,
    lock: &Lock,
    mode: &str,
    direct_mcp: bool,
) -> Result<ModeSelection<'a>, Error> {
    check_dot_agents(project)?;
    if lock.mcp_servers.iter().any(|server| {
        !direct_mcp
            || !(matches!(server["status"].as_str(), Some("unpinnable" | "unpinned"))
                || server["status"] == "pinned"
                    && server["launcher"] == "npm")
    }) || !direct_mcp && (manifest.is_some_and(|manifest| manifest.mcp.is_some()) || project.join(".agents/mcp.json").exists())
    {
        return Err(unsupported("MCP staging"));
    }
    if lock.legacy_content_hashes != 0 {
        return Err(unsupported("pack.lock contains legacy content hashes"));
    }
    if lock.packages.iter().any(|entry| {
        !matches!(entry.kind.as_str(), "skill" | "plugin") || !valid_digest(&entry.content_hash)
    }) {
        return Err(unsupported(
            "frozen staging requires content-hashed skill or plugin packages",
        ));
    }
    let Some(definition) = manifest.and_then(|manifest| manifest.modes.get(mode)) else {
        return if mode == "default" {
            Ok(ModeSelection(None))
        } else {
            Err(rejected(format!("unknown mode: {mode}")))
        };
    };
    if !matches!(definition.base.as_str(), "all" | "none") {
        return Err(rejected("invalid mode base"));
    }
    for selector in definition.enable.iter().chain(&definition.disable) {
        if let Some((module, path)) = package_path_selector(selector) {
            crate::cli::definition::mode::normalize_relative_selector(path).map_err(rejected)?;
            if !lock.packages.iter().any(|entry| entry.module == module)
                && !manifest.is_some_and(|manifest| manifest.dependencies.contains_key(module))
            {
                return Err(rejected(format!("mode: unknown package selector target: {module}")));
            }
        } else if let Some(module) = selection_name(selector, "package:") {
            if !lock.packages.iter().any(|entry| entry.module == module)
                && !manifest.is_some_and(|manifest| manifest.dependencies.contains_key(module))
            {
                return Err(rejected(format!("mode: unknown package selector target: {module}")));
            }
        } else if direct_mcp && selection_name(selector, "mcp:").is_some() {
            // Package and authored MCP definitions are collected from verified inputs.
        } else if let Some(path) = selection_name(selector, ".agents:") {
            let path = crate::cli::definition::mode::normalize_relative_selector(path)
                .map_err(rejected)?;
                if !Path::new(&path).components().next().is_some_and(|part| {
                    matches!(part.as_os_str().to_str(), Some("skills" | "hooks" | "commands" | "agents" | "rules" | "AGENTS.md" | "CLAUDE.md" | "mcp.json"))
                })
                || !project.join(".agents").join(&path)
                    .symlink_metadata().is_ok_and(|info| info.is_file())
            {
                return Err(rejected(format!("mode: unknown .agents selector target: {path}")));
            }
        } else {
            return Err(unsupported("mode selector outside package, direct MCP and authored skill selection"));
        }
    }
    Ok(ModeSelection(Some(definition)))
}

fn check_dot_agents(project: &Path) -> Result<(), Error> {
    let agents = project.join(".agents");
    let plugins = agents.join("plugins");
    for (directory, allowed) in [(&agents, "plugins"), (&plugins, "agentpack-bundle")] {
        match directory.symlink_metadata() {
            Ok(info) if info.is_dir() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(directory, error)),
            _ => return Err(unsupported("workspace .agents inputs")),
        }
        for entry in fs::read_dir(directory).map_err(|error| io_error(directory, error))? {
            let entry = entry.map_err(|error| io_error(directory, error))?;
            let name = entry.file_name();
            if directory == &agents && matches!(name.to_str(), Some("mcp.json" | "AGENTS.md" | "CLAUDE.md"))
                && entry.file_type().map_err(|error| io_error(&entry.path(), error))?.is_file()
            {
                continue;
            }
            if directory == &agents
                && (matches!(name.to_str(), Some("skills" | "hooks" | "commands" | "agents" | "rules")) || name.as_encoded_bytes().starts_with(b".agentpack-bundle-"))
                && entry.file_type().map_err(|error| io_error(&entry.path(), error))?.is_dir()
            {
                continue;
            }
            if name != allowed {
                return Err(unsupported("workspace .agents inputs"));
            }
        }
    }
    Ok(())
}

fn overlay(pm: &mut Handle, lock: &Lock) -> Result<Vec<u8>, Error> {
    if lock.packages.is_empty() {
        return Ok(Vec::new());
    }
    let mut packages = Vec::new();
    let mut disabled = Vec::new();
    for entry in &lock.packages {
        packages.push(if entry.kind == "plugin" { b'p' } else { b's' });
        for field in [
            &entry.cache_key,
            &entry.owner,
            &entry.repo,
            &entry.commit,
            &entry.path,
        ] {
            nul_field(&mut packages, field)?;
        }
    }
    for key in &lock.config.disabled_plugins {
        nul_field(&mut disabled, key)?;
    }
    let (status, [flags]) = pm.invoke(
        OP_PM_STAGE_OVERLAY,
        &[&packages, &disabled],
        lock.packages.len(),
    )?;
    if status != ERR_OK
        || flags.len() != lock.packages.len()
        || flags.iter().any(|flag| flag & !7 != 0)
    {
        return Err(rejected("invalid native package overlay decision"));
    }
    Ok(flags)
}

fn plan_inputs<'a>(
    pm: &mut Handle,
    cache: &Path,
    packages: &'a [Package],
    selections: &[u8],
    mode: ModeSelection<'_>,
) -> Result<Vec<Input<'a>>, Error> {
    let mut entries = Vec::new();
    for (entry, flags) in packages.iter().zip(selections) {
        validate_cache_key(entry)?;
        let paths = mode.package_paths(&entry.module).collect::<Vec<_>>();
        let stage = (mode.allows("package:", &entry.module) || !paths.is_empty()) && *flags == 0;
        let cached = cache.join(&entry.cache_key);
        let (source, restore) = match fs::symlink_metadata(&cached) {
            Ok(info) if info.is_dir() => {
                if fs::read_dir(&cached)
                    .map_err(|error| io_error(&cached, error))?
                    .next()
                    .is_none()
                {
                    (local_source(entry)?, true)
                } else {
                    verify(pm, &cached, &entry.content_hash)?;
                    (cached, false)
                }
            }
            Ok(_) => {
                return Err(rejected(format!(
                    "cache entry {} is not a directory",
                    cached.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (local_source(entry)?, true),
            Err(error) => return Err(io_error(&cached, error)),
        };
        let files = if restore || stage || !paths.is_empty() {
            let files = list_files(pm, &source)?;
            if restore {
                check_local_files(entry, &files)?;
            }
            files
        } else {
            Vec::new()
        };
        for path in &paths {
            let path = crate::cli::definition::mode::normalize_relative_selector(path).map_err(rejected)?;
            if !files.iter().any(|file| file == Path::new(&path)) {
                return Err(rejected(format!("mode: unknown package path selector target: {}:{path}", entry.module)));
            }
        }
        let stage = stage && (paths.is_empty() || files.iter().any(|path| mode.allows_package_path(&entry.module, path)));
        let markers: &[&str] = if entry.kind == "plugin" {
            &plugin::MANIFESTS
        } else {
            &["SKILL.md"]
        };
        if (!restore || entry.kind == "skill")
            && !markers.iter().any(|marker| {
                if stage || restore {
                    files.iter().any(|file| file == Path::new(marker))
                } else {
                    fs::symlink_metadata(source.join(marker)).is_ok_and(|info| info.is_file())
                }
            })
        {
            return Err(unsupported(format!(
                "{} has no regular package marker",
                entry.module
            )));
        }
        entries.push(Input {
            package: entry,
            source,
            files,
            stage,
            restore,
        });
    }
    Ok(entries)
}

fn check_local_files(package: &Package, files: &[PathBuf]) -> Result<(), Error> {
    if files.iter().any(|path| {
        path.components().any(|part| matches!(part.as_os_str().to_str(), Some(".git" | ".gitignore")))
    }) {
        return Err(unsupported(format!("local Git ignore evaluation for {}", package.module)));
    }
    Ok(())
}

fn validate_cache_key(entry: &Package) -> Result<(), Error> {
    if entry.cache_key.len() != 64
        || !entry
            .cache_key
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(rejected(format!("invalid cache_key for {}", entry.module)));
    }
    Ok(())
}

fn skill_folder(entry: &Package) -> Result<String, Error> {
    let tail = entry.path.trim_end_matches('/').rsplit('/').next().unwrap();
    let name = if matches!(tail, "" | ".") {
        &entry.repo
    } else {
        tail
    };
    if name.is_empty()
        || matches!(name, "." | "..")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(unsupported(format!(
            "skill folder name for {}",
            entry.module
        )));
    }
    Ok(name.to_owned())
}

fn local_source(entry: &Package) -> Result<PathBuf, Error> {
    let source = entry
        .url
        .strip_prefix("file://")
        .filter(|path| path.starts_with('/') && !path.contains(['?', '#', '\\']))
        .and_then(|path| {
            percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .ok()
        })
        .filter(|path| {
            !path.contains(['%', '\0']) && !path.split('/').any(|part| matches!(part, "." | ".."))
        })
        .map(|path| PathBuf::from(path.as_ref()))
        .ok_or_else(|| {
            unsupported(format!(
                "{} needs a restore outside the supported local file URL form",
                entry.module
            ))
        })?;
    let source = fs::canonicalize(&source).map_err(|error| io_error(&source, error))?;
    if !source.is_dir() {
        return Err(rejected(format!(
            "local source for {} is not a directory",
            entry.module
        )));
    }
    for ancestor in source.ancestors() {
        if exists(&ancestor.join(".git"))? {
            return Err(unsupported(format!(
                "local Git worktree restore for {}",
                entry.module
            )));
        }
    }
    Ok(source)
}

fn list_files(pm: &mut Handle, source: &Path) -> Result<Vec<PathBuf>, Error> {
    let (status, [data]) = pm.invoke(
        OP_PM_STAGE_FILES,
        &[source.as_os_str().as_encoded_bytes()],
        MAX_WIRE,
    )?;
    if status == ERR_UNSUPPORTED {
        return Err(unsupported(format!(
            "nonregular file or unsupported listing in {}",
            source.display()
        )));
    }
    if status != ERR_OK {
        return Err(rejected(format!("cannot list {}", source.display())));
    }
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let data = data
        .strip_suffix(b"\0")
        .ok_or_else(|| rejected("invalid PM file listing"))?;
    std::str::from_utf8(data)
        .map_err(|_| unsupported("non-UTF-8 package filename"))?
        .split('\0')
        .map(|value| {
            if value.contains('\\') || value.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                Err(unsupported("unsafe package relative path"))
            } else {
                Ok(PathBuf::from(value))
            }
        })
        .collect()
}

fn copy_input(entry: &Input<'_>, output: &Path) -> Result<(), Error> {
    let root = openat(CWD, &entry.source, directory_flags(), Mode::empty())
        .map_err(|error| io_error(&entry.source, error.into()))?;
    for relative in &entry.files {
        let mut input = open_package_file(&root, relative)
            .map_err(|error| io_error(&entry.source.join(relative), error))?;
        let meta = input
            .metadata()
            .map_err(|error| io_error(&entry.source.join(relative), error))?;
        if !meta.is_file() {
            return Err(unsupported("nonregular package file"));
        }
        let mode = 0o644 | meta.permissions().mode() & 0o111;
        let target = output.join(relative);
        let parent = target.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(mode)
            .open(&target)
            .map_err(|error| io_error(&target, error))?;
        io::copy(&mut input, &mut file).map_err(|error| io_error(&target, error))?;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|error| io_error(&target, error))?;
    }
    Ok(())
}

fn open_package_file(root: &OwnedFd, path: &Path) -> io::Result<File> {
    let mut components = path.components().peekable();
    let mut directory = None;
    while let Some(Component::Normal(name)) = components.next() {
        let parent = directory.as_ref().unwrap_or(root);
        if components.peek().is_none() {
            return Ok(File::from(openat(
                parent,
                name,
                input_flags(),
                Mode::empty(),
            )?));
        }
        directory = Some(openat(parent, name, directory_flags(), Mode::empty())?);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid package relative path",
    ))
}

fn input_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}
fn directory_flags() -> OFlags {
    input_flags() | OFlags::DIRECTORY
}

fn prepare_local(pm: &mut Handle, root: &Path, package: &Package) -> Result<(), Error> {
    let args = [
        root.as_os_str().as_encoded_bytes(),
        package.content_hash.as_bytes(),
    ];
    let (status, [data]) = pm.invoke(OP_PM_PREPARE_PROJECT_TREE, &args, MAX_WIRE)?;
    if matches!(status, ERR_UNSUPPORTED | PREPARE_NEEDS_MANIFEST) {
        return Err(unsupported(format!(
            "local package layout for {}",
            package.module
        )));
    }
    if status == PREPARE_MISMATCH {
        let actual = data
            .get(1..)
            .and_then(|digest| std::str::from_utf8(digest).ok())
            .filter(|digest| valid_digest(digest))
            .ok_or_else(|| rejected("invalid prepared digest"))?;
        return Err(rejected(format!(
            "{}: expected {}, got {actual}",
            package.module, package.content_hash
        )));
    }
    if status != ERR_OK {
        return Err(rejected(format!(
            "cannot prepare local package {} (native PM status {status})",
            package.module
        )));
    }
    let expected_kind = if package.kind == "plugin" { 2 } else { 1 };
    if data.first() != Some(&expected_kind) {
        return Err(unsupported(format!(
            "local package {} does not match the locked {} kind",
            package.module, package.kind
        )));
    }
    if data.get(1..) != Some(package.content_hash.as_bytes()) {
        return Err(rejected("invalid prepared digest"));
    }
    Ok(())
}

fn select_package_files(pm: &mut Handle, snapshot: &Path, package: &Package, mode: ModeSelection<'_>, preserve_manifest: bool) -> Result<(), Error> {
    if mode.allows("package:", &package.module) && mode.package_paths(&package.module).next().is_none() {
        return Ok(());
    }
    for path in list_files(pm, snapshot)? {
        if !(preserve_manifest && plugin::MANIFESTS.iter().any(|marker| path == Path::new(marker)))
            && !mode.allows_package_path(&package.module, &path)
        {
            let path = snapshot.join(path);
            fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
        }
    }
    Ok(())
}

fn stage_skill(snapshot: &Path, stage: &Path, entry: &Package) -> Result<bool, Error> {
    let skill = snapshot.join("SKILL.md");
    let has_skill = exists(&skill)?;
    if has_skill {
        render_markdown_file(&skill, &skill, &entry.module, MarkdownKind::Skill)?;
    }
    fs::set_permissions(snapshot, fs::Permissions::from_mode(0o755))
        .map_err(|error| io_error(snapshot, error))?;
    let target = stage.join("skills").join(skill_folder(entry)?);
    stage_member(snapshot, &target)?;
    Ok(has_skill)
}

#[derive(Clone, Copy)]
enum MarkdownKind {
    Skill,
    Command,
    Agent,
}

fn render_markdown_file(
    source: &Path,
    target: &Path,
    module: &str,
    kind: MarkdownKind,
) -> Result<(), Error> {
    let data = required_document(source)?;
    let filename = source.file_name().unwrap().to_str().unwrap();
    let rendered = render_markdown(&data, kind, filename)
        .ok_or_else(|| unsupported(format!("frontmatter in {filename} for {module}")))?;
    write_rendered(target, rendered)
}

fn write_rendered(target: &Path, rendered: String) -> Result<(), Error> {
    fs::write(target, rendered).map_err(|error| io_error(target, error))?;
    fs::set_permissions(target, fs::Permissions::from_mode(0o644))
        .map_err(|error| io_error(target, error))
}

fn stage_member(source: &Path, target: &Path) -> Result<(), Error> {
    let parent = target.parent().unwrap();
    fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    match renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::EXIST) => Err(unsupported(format!(
            "multiple packages own output {}",
            target.display()
        ))),
        Err(error) => Err(io_error(target, error.into())),
    }
}

// shortcut: render two plain scalar fields, defer richer frontmatter until the YAML renderer moves.
struct Markdown<'a> {
    name: &'a str,
    description: &'a str,
    body: &'a str,
}

fn parse_markdown<'a>(bytes: &'a [u8], kind: MarkdownKind, filename: &'a str) -> Option<Markdown<'a>> {
    let text = std::str::from_utf8(bytes).ok()?.strip_prefix("---\n")?;
    let (header, body) = text.split_once("\n---\n")?;
    let (name, description) = match header.split_once('\n') {
        Some((first, second)) if first.starts_with("name: ") => (
            first.strip_prefix("name: ")?,
            second.strip_prefix("description: ")?,
        ),
        Some((first, second)) => (
            second.strip_prefix("name: ")?,
            first.strip_prefix("description: ")?,
        ),
        None if matches!(kind, MarkdownKind::Command | MarkdownKind::Agent) => (
            filename.rsplit_once('.')?.0,
            header.strip_prefix("description: ")?,
        ),
        None => return None,
    };
    if !plain_scalar(name) || !plain_scalar(description) {
        return None;
    }
    Some(Markdown { name, description, body: body.trim_start_matches('\n') })
}

fn render_markdown(bytes: &[u8], kind: MarkdownKind, filename: &str) -> Option<String> {
    let Markdown { name, description, body } = parse_markdown(bytes, kind, filename)?;
    let fields = match kind {
        MarkdownKind::Skill | MarkdownKind::Agent => {
            format!("name: {name}\ndescription: {description}")
        }
        MarkdownKind::Command => format!("description: {description}\nname: {name}"),
    };
    Some(markdown_output(&fields, body))
}

fn markdown_output(fields: &str, body: &str) -> String {
    let newline = if body.is_empty() || body.ends_with('\n') { "" } else { "\n" };
    format!("---\n{fields}\n---\n\n{body}{newline}")
}

fn plain_scalar(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-'))
        && !value.ends_with(' ')
        && !matches!(
            value.to_ascii_lowercase().as_str(),
            "null" | "true" | "false" | "yes" | "no" | "on" | "off" | "y" | "n"
        )
}

fn exists(path: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(path, error)),
    }
}

fn io_error(path: &Path, error: io::Error) -> Error {
    rejected(format!("{}: {error}", path.display()))
}

pub(super) fn claude_settings(bundle: &Path) -> Result<String, String> {
    required_document(&bundle.join("agentpack-settings.json"))
        .map_err(|error| match error {
            Error::Unsupported(reason) | Error::Refused(reason) => reason,
        })
        .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()))
}
