use super::{io_error, write_rendered, Error, Handle, Selection};
use jsonc_parser::cst::{CstNode, CstRootNode};
use serde::{
    ser::{Error as _, SerializeMap, SerializeSeq},
    Deserialize, Serialize, Serializer,
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};


#[derive(Default)]
pub(super) struct LanguageServers {
    servers: BTreeMap<String, Entry>,
    pub(super) warnings: Vec<(String, String)>,
}

struct Entry {
    value: String,
    module: String,
    key: String,
}

#[derive(Deserialize)]
struct RequiredFields {
    command: String,
    #[serde(rename = "extensionToLanguage")]
    extensions: BTreeMap<String, String>,
}

// Go sorts the server names and preserves field order inside each declaration.
struct OrderedJson(CstNode);

impl Serialize for OrderedJson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(object) = self.0.as_object() {
            let properties = object.properties();
            let mut map = serializer.serialize_map(Some(properties.len()))?;
            for property in properties {
                let key = property
                    .decoded_name()
                    .ok_or_else(|| S::Error::custom("invalid JSON key"))?;
                let value = property
                    .value()
                    .ok_or_else(|| S::Error::custom("missing JSON value"))?;
                map.serialize_entry(&key, &OrderedJson(value))?;
            }
            map.end()
        } else if let Some(array) = self.0.as_array() {
            let elements = array.elements();
            let mut sequence = serializer.serialize_seq(Some(elements.len()))?;
            for value in elements {
                sequence.serialize_element(&OrderedJson(value))?;
            }
            sequence.end()
        } else {
            RawValue::from_string(self.0.to_string())
                .map_err(S::Error::custom)?
                .serialize(serializer)
        }
    }
}

impl LanguageServers {
    pub(super) fn collect(
        &mut self,
        pm: &mut Handle,
        snapshot: &Path,
        scratch: &Path,
        package: &super::Package,
        mode: &Selection,
    ) -> Result<(), Error> {
        let first = self.warnings.len();
        let needs_tree = self.collect_sources(snapshot, package, mode)?;
        for (source, warning) in &self.warnings[first..] {
            eprintln!("warning: {source}: {warning}");
        }
        if needs_tree {
            let root = snapshot.canonicalize().map_err(|error| io_error(snapshot, error))?;
            let tree = scratch.join(&package.cache_key);
            fs::create_dir_all(&tree).map_err(|error| io_error(&tree, error))?;
            let entries = crate::launch::staging::overlay_entries(&root)?;
            crate::launch::copy_staged_packages(pm, &root, &tree, &entries)?;
            super::select_package_files(pm, &tree, package, mode, false)?;
        }
        Ok(())
    }

    pub(super) fn collect_sources(
        &mut self,
        snapshot: &Path,
        package: &super::Package,
        mode: &Selection,
    ) -> Result<bool, Error> {
        if !mode.package(&package.module, ".lsp.json") {
            return Ok(false);
        }
        let root = snapshot
            .canonicalize()
            .map_err(|error| io_error(snapshot, error))?;
        let mut files = BTreeSet::new();
        let mut sources = Vec::new();
        if let Some(value) = read_json(&root, ".lsp.json", &mut files) {
            sources.push((".lsp.json".to_owned(), value));
        }
        for path in super::plugin::MANIFESTS.into_iter().rev() {
            let Some(manifest) = read_json(&root, path, &mut files) else {
                continue;
            };
            let Some(field) = manifest
                .as_object()
                .and_then(|object| object.get("lspServers"))
                .and_then(|entry| entry.value())
            else {
                continue;
            };
            let items = field
                .as_array()
                .map_or_else(|| vec![field], |array| array.elements());
            for path in items.iter().filter_map(|item| {
                item.as_string_lit()
                    .and_then(|text| text.decoded_value().ok())
            }) {
                if let Some(value) = read_json(&root, &path, &mut files) {
                    sources.push((path.trim_start_matches("./").to_owned(), value));
                }
            }
            sources.extend(
                items
                    .into_iter()
                    .filter(|value| value.as_object().is_some())
                    .map(|value| (format!("{path} lspServers"), value)),
            );
        }
        let mut needs_tree = false;
        for (label, source) in sources {
            let label = format!("{} {label}", package.module);
            let Some(servers) = source.as_object() else {
                self.warnings.push((label, "language server source is not an object".into()));
                continue;
            };
            for property in servers.properties() {
                let (Some(name), Some(server)) = (property.decoded_name(), property.value()) else {
                    continue;
                };
                let value = serde_json::to_string(&OrderedJson(server))
                    .map_err(|_| super::rejected("invalid language server configuration"))?;
                let valid = serde_json::from_str::<RequiredFields>(&value).is_ok_and(|fields| {
                    !fields.command.is_empty() && !fields.extensions.is_empty()
                });
                if !valid {
                    self.warnings.push((label.clone(), format!("skipping invalid language server {name}: command and extensionToLanguage are required")));
                    continue;
                }
                needs_tree |= super::PLUGIN_ROOT_VARS.iter().any(|variable| value.contains(variable));
                self.servers.insert(
                    name,
                    Entry {
                        value,
                        module: package.module.clone(),
                        key: package.cache_key.clone(),
                    },
                );
            }
        }
        Ok(needs_tree)
    }

    pub(super) fn write(
        self,
        scratch: &Path,
        project: &Path,
        generation: &Path,
        targets: &[(&str, PathBuf)],
    ) -> Result<(), Error> {
        if self.servers.is_empty() {
            return Ok(());
        }
        let names = self
            .servers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let mut destinations = Vec::new();
        for (target, path) in targets {
            let file = match *target {
                "claude" | "omp" => ".lsp.json",
                "grok" | "opencode" => crate::launch::LSP_INPUT,
                _ => {
                    eprintln!("warning: skipping language server(s) {names} for {target}: it has no language server setting");
                    continue;
                }
            };
            destinations.push(path.join(file));
        }
        if destinations.is_empty() {
            return Ok(());
        }
        let contents = self.render(project, generation, Some(scratch))?;
        for output in destinations {
            let parent = output.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            write_rendered(&output, contents.clone())?;
        }
        Ok(())
    }

    pub(super) fn render(
        self,
        project: &Path,
        generation: &Path,
        scratch: Option<&Path>,
    ) -> Result<String, Error> {
        let roots = generation.join("plugin-roots");
        let mut moved = BTreeSet::new();
        let mut resolved = BTreeMap::new();
        for (
            name,
            Entry {
                mut value,
                module,
                key,
            },
        ) in self.servers
        {
            if super::PLUGIN_ROOT_VARS.iter().any(|variable| value.contains(variable)) {
                let path = roots.join(&key[..key.len().min(16)]);
                if let Some(scratch) = scratch {
                    if moved.insert(key.clone()) {
                        fs::create_dir_all(&roots).map_err(|error| io_error(&roots, error))?;
                        super::stage_member(&scratch.join(&key), &path, false)?;
                    }
                }
                replace_path(&mut value, &super::PLUGIN_ROOT_VARS, &path)?;
            }
            if super::PLUGIN_DATA_VARS.iter().any(|variable| value.contains(variable)) {
                let path = if scratch.is_some() {
                    super::plugin_data_dir(project, &module)?
                } else {
                    super::plugin_data_path(project, &module)?
                };
                replace_path(&mut value, &super::PLUGIN_DATA_VARS, &path)?;
            }
            let server = parse_json(&value).ok_or_else(|| {
                super::rejected("invalid substituted language server configuration")
            })?;
            resolved.insert(name, OrderedJson(server));
        }
        let contents = serde_json::to_string_pretty(&resolved)
            .map_err(|_| super::rejected("cannot encode staged language servers"))?;
        Ok(crate::pm::go_json_escapes(&contents) + "\n")
    }
}

fn replace_path(value: &mut String, variables: &[&str], path: &Path) -> Result<(), Error> {
    let path = path
        .to_str()
        .ok_or_else(|| super::rejected("language server path must be UTF-8"))?;
    let encoded = serde_json::to_string(path).unwrap();
    let encoded = &encoded[1..encoded.len() - 1];
    for variable in variables {
        *value = value.replace(variable, encoded);
    }
    Ok(())
}

fn read_json(root: &Path, path: &str, files: &mut BTreeSet<PathBuf>) -> Option<CstNode> {
    let relative = path.replace('\\', "/");
    if relative.starts_with('/') || relative.contains(':') {
        return None;
    }
    let path = root.join(relative).canonicalize().ok()?;
    if !path.starts_with(root) || !files.insert(path.clone()) {
        return None;
    }
    let data = crate::launch::files::read_regular(&path).ok().flatten()?;
    parse_json(std::str::from_utf8(&data).ok()?)
}

fn parse_json(text: &str) -> Option<CstNode> {
    CstRootNode::parse(text, &Default::default()).ok()?.value()
}
