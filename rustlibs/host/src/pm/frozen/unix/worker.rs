use super::{
    check_pins, decode_manifest, document, generation, io_error, launch_state, open_package_file,
    plugin, provenance, publication, read_lock, rejected, staging_pm, staging_profile,
    validate_cache_key, verify, Error,
};
use crate::launch::SelectedEnvironment;
use rustix::fs::{openat, Mode, CWD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(crate) fn launch_stamp(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
    inherited: &[PathBuf],
) -> Result<String, String> {
    current_stamp(definition, workspace, mode, target, inherited)
        .map_err(super::super::launch_error)
}

fn current_stamp(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
    inherited: &[PathBuf],
) -> Result<String, Error> {
    let (home, state, modes) = generation::locations(definition)?;
    let component = crate::cli::definition::mode_component(mode);
    let target_component = crate::cli::definition::mode_component(target);
    let record = state.join(format!("launch-sync-{component}.{target_component}.state"));
    let owner = rustix::process::geteuid().as_raw();
    let keeps_published_path = super::by_target(target).is_some_and(|harness| harness.overlay.is_some())
        || state
            .join("cursor-overlay.manifest")
            .symlink_metadata()
            .is_ok_and(|info| info.is_file() && info.len() != 0);
    let recorded = if keeps_published_path {
        None
    } else {
        publication::private_record(&record, owner)?
            .and_then(|saved| publication::recorded_root(&saved, &modes, &component))
    };
    let recorded = match recorded {
        Some(root) => {
            generation::lease_recorded(&modes, &component, &root, owner)?.map(|lease| (root, lease))
        }
        None => None,
    };
    let generation = match recorded {
        Some(root) => Some(root),
        None => generation::lease_published(&modes, &state, &component)?,
    };
    let legacy = modes.join(&component);
    let root = generation
        .as_ref()
        .map_or(legacy.as_path(), |(root, _)| root);
    let raw = document(&definition.join("pack.lock"))?;
    let lock = launch_state::lock_metadata(raw.as_deref())?;
    let cache = launch_state::cache_stamp(&home.join("cache"), &lock.packages)?;
    let staged = provenance::staged_for(
        &home, &state, definition, workspace, root, mode, target, inherited,
    )
    .map_err(rejected)?;
    let executable = std::env::current_exe().map_err(|error| rejected(error.to_string()))?;
    let binary = launch_state::executable_stamp(&executable)?;
    if document(&definition.join("pack.lock"))? != raw {
        return Err(rejected("pack.lock changed while checking launch inputs"));
    }
    Ok(launch_state::digest(&staged, &cache, &binary))
}

pub(crate) fn selected_environment(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<SelectedEnvironment, String> {
    selected(definition, workspace, mode, target).map_err(super::super::launch_error)
}

fn selected(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<SelectedEnvironment, Error> {
    let mut pm = staging_pm()?;
    let (home, state, _) = generation::locations(definition)?;
    let raw_lock = document(&definition.join("pack.lock"))?;
    let raw_manifest = document(&definition.join("agentpack.toml"))?;
    let mut lock = read_lock(&mut pm, raw_lock.as_deref())?;
    check_pins(&mut pm, &lock.packages)?;
    let manifest = raw_manifest
        .as_deref()
        .map(|bytes| decode_manifest(&mut pm, bytes, definition))
        .transpose()?;
    let effective = staging_profile(
        workspace,
        manifest.as_ref(),
        &lock,
        mode,
        true,
        true,
    )?;
    super::validate_selectors(
        &effective,
        workspace,
        &home.join("cache"),
        manifest.as_ref(),
        &lock,
    )?;
    let mut hash = Sha256::new();
    let mut items = BTreeSet::new();
    lock.packages
        .sort_by(|left, right| left.module.cmp(&right.module));
    let disabled = &lock.config.disabled_plugins;
    let flags = super::overlay(&mut pm, &lock)?;
    let mut hooks = super::hooks::PortableHooks::default();
    let mut servers = BTreeMap::new();
    for (package, flags) in lock.packages.iter().zip(flags) {
        validate_cache_key(package)?;
        let root = home.join("cache").join(&package.cache_key);
        let fd = openat(CWD, &root, super::directory_flags(), Mode::empty())
            .map_err(|error| io_error(&root, error.into()))?;
        if !package.content_hash.is_empty() {
            verify(&mut pm, &root, &package.content_hash)?;
        }
        let is_plugin = package.kind == "plugin";
        if flags & 2 == 0 && effective.any_package(&package.module) {
            let mut sources = super::hooks::package_sources(&root, &package.module)?;
            sources.retain(|source| {
                let relative = source
                    .relative
                    .split_once("#hooks[")
                    .map_or(source.relative.as_str(), |(path, _)| path);
                effective.package(&package.module, relative)
            });
            hooks.collect(
                target,
                &package.module,
                if is_plugin { 1 } else { 2 },
                &sources,
            );
        }
        if !effective.any_package(&package.module)
            || is_plugin
                && disabled
                    .iter()
                    .any(|key| key == &package.cache_key || key == &package.cache_key[..16])
        {
            continue;
        }
        let mut entries = BTreeMap::new();
        let definitions = if is_plugin {
            crate::cli::definition::mcp::plugin_entries(&mut entries, &root, &package.module)
        } else {
            BTreeSet::new()
        };
        if effective.package(&package.module, "mcp.json") {
            servers
                .entry(&package.cache_key)
                .or_insert_with(BTreeMap::new)
                .extend(entries);
        }
        let files = plugin::files::package_files(&mut pm, &root, &package.module, is_plugin)?;
        for file in files {
            let path = &file.source;
            let virtual_path = file.output.to_str().unwrap();
            if plugin::MANIFESTS.contains(&virtual_path) {
                plugin::check_manifest_fields(
                    &root.join(path),
                    virtual_path,
                    &package.module,
                    true,
                    true,
                )?;
                continue;
            }
            if !effective.package(&package.module, path.to_str().unwrap()) {
                continue;
            }
            if matches!(path.to_str().unwrap(), "mcp.json" | ".mcp.json")
                || definitions.contains(path)
            {
                continue;
            }
            let input =
                open_package_file(&fd, path).map_err(|error| io_error(&root.join(path), error))?;
            let file = SelectedFile::read(input, &package.module, &package.name, virtual_path)
                .map_err(|error| io_error(&root.join(path), error))?;
            if let Some(item) = file.item() {
                items.insert(item);
            }
            hash_record(&mut hash, &file)?;
        }
    }
    let authored = super::authored::Authored::read(&mut pm, workspace)?;
    {
        for (path, input) in authored.files(workspace, None) {
            let relative = path.to_str().unwrap();
            if !effective.authored(relative) {
                continue;
            }
            let file = SelectedFile::read(input?, ".agents", "", relative)
                .map_err(|error| io_error(&workspace.join(".agents").join(relative), error))?;
            if let Some(item) = file.item() {
                items.insert(item);
            }
            hash_record(&mut hash, &file)?;
        }
    }
    if effective.authored("hooks/hooks.json") {
        if let Some(source) = super::hooks::authored_source(&workspace.join(".agents"))? {
            hooks.collect(target, "dot-agents", 3, &[source]);
        }
    }
    authored.validate(&mut pm, workspace)?;
    hooks.hash(&mut hash)?;
    let entries = servers.into_values().flatten().collect();
    let servers = super::mcp_stage::finish(
        entries,
        authored.mcp().as_ref(),
        manifest.as_ref(),
        &effective,
    );
    let mut pinned = servers.clone();
    for (name, entry) in &mut pinned {
        if let Some(server) = super::mcp::pin(name, &entry.server, &lock.mcp_servers, None)? {
            entry.server = server;
        }
    }
    let bridged = crate::launch::mcp::bindings::apply(&home, &state, pinned.clone(), None)?;
    #[derive(Serialize)]
    #[serde(rename_all = "PascalCase")]
    struct Record<'a> {
        name: &'a str,
        server: SelectedServer,
        #[serde(rename = "OAuth")]
        oauth: Option<crate::launch::mcp::OAuth>,
    }
    for (name, entry) in servers {
        let definition = pinned.remove(&name).unwrap().server;
        let mut server: SelectedServer = serde_json::from_value(definition)
            .map_err(|_| rejected(format!("invalid MCP server {name:?}")))?;
        let oauth = server.oauth.take();
        let bridge = bridged
            .as_ref()
            .and_then(|value| value["servers"].get(&name));
        let changed_disabled =
            bridge.is_some_and(|bridge| bridge["disabled"].as_bool() != server.disabled);
        let bridge_args = bridge
            .and_then(|bridge| bridge["args"].as_array())
            .filter(|args| {
                !args
                    .iter()
                    .map(Value::as_str)
                    .eq(server.args.iter().map(|arg| Some(arg.as_str())))
            });
        hash_record(
            &mut hash,
            &Record {
                name: &name,
                server,
                oauth,
            },
        )?;
        items.insert(format!("MCP {name}"));
        if changed_disabled {
            hash_record(&mut hash, &serde_json::json!({"Disabled": name}))?;
        }
        if let Some(args) = bridge_args {
            #[derive(Serialize)]
            #[serde(rename_all = "PascalCase")]
            struct Bridge<'a> {
                name: &'a str,
                bridge: &'a [Value],
            }
            hash_record(
                &mut hash,
                &Bridge {
                    name: &name,
                    bridge: args,
                },
            )?;
            items.insert(format!("MCP {name} connected"));
        }
        for record in lock
            .mcp_servers
            .iter()
            .filter(|record| record["name"] == name)
        {
            if let Some(spec) = crate::launch::mcp::Spec::from_record(record, &entry.server)? {
                spec.check_digest()?;
                hash_record(&mut hash, &spec)?;
            }
        }
    }
    Ok(SelectedEnvironment {
        digest: provenance::hex(&hash.finalize()),
        items: items.into_iter().collect(),
    })
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
struct SelectedServer {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disabled: Option<bool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    credential: String,
    #[serde(skip_serializing)]
    oauth: Option<crate::launch::mcp::OAuth>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SelectedFile<'a> {
    module: &'a str,
    name: &'a str,
    path: &'a str,
    executable: bool,
    digest: [u8; 32],
}

impl<'a> SelectedFile<'a> {
    fn read(
        mut input: std::fs::File,
        module: &'a str,
        name: &'a str,
        path: &'a str,
    ) -> std::io::Result<Self> {
        let info = input.metadata()?;
        if !info.is_file() {
            return Err(std::io::Error::other("nonregular selected file"));
        }
        let mut digest = Sha256::new();
        let mut buffer = [0; 8192];
        loop {
            let size = input.read(&mut buffer)?;
            if size == 0 {
                break;
            }
            digest.update(&buffer[..size]);
        }
        Ok(Self {
            module,
            name,
            path,
            executable: info.mode() & 0o111 != 0,
            digest: digest.finalize().into(),
        })
    }

    fn item(&self) -> Option<String> {
        let path = plugin::files::component_path(Path::new(self.path));
        let parts: Vec<_> = path.to_str().unwrap().split('/').collect();
        match parts.as_slice() {
            ["SKILL.md"] => {
                let name = if self.name.is_empty() {
                    self.module.rsplit('/').next().unwrap()
                } else {
                    self.name
                };
                Some(format!("skill {name}"))
            }
            ["skills", .., name, "SKILL.md"] => Some(format!("skill {name}")),
            [kind @ ("commands" | "agents" | "rules"), file] => {
                let name = file.rsplit_once('.').map_or(*file, |(stem, _)| stem);
                Some(format!("{} {name}", kind.trim_end_matches('s')))
            }
            _ => None,
        }
    }
}

fn hash_record(hash: &mut Sha256, record: &impl Serialize) -> Result<(), Error> {
    let json =
        serde_json::to_string(record).map_err(|_| rejected("encode selected environment"))?;
    hash.update(crate::pm::go_json_escapes(&json));
    hash.update(b"\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_file_record_matches_go() {
        let file = SelectedFile {
            module: "fixture/module",
            name: "Fixture <review>",
            path: "SKILL.md",
            executable: true,
            digest: Sha256::digest(b"fixture\n").into(),
        };
        let mut hash = Sha256::new();
        hash_record(&mut hash, &file).unwrap();
        assert_eq!(file.item().as_deref(), Some("skill Fixture <review>"));
        assert_eq!(
            provenance::hex(&hash.finalize()),
            "872a657e1d0dcf9fcbf346129dde4f4371c6117197204878ef9cdcb6a2d65e64"
        );
    }
}
