use crate::pm::frozen::provenance::{go_file_kind, go_mode, hex, regular};
use jsonc_parser::{ParseOptions, cst::CstRootNode};
use regex_lite::Regex;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const CONFIGS: [&str; 2] = ["opencode.json", "opencode.jsonc"];

pub(crate) fn fingerprint(workspace: &Path) -> Result<(String, Vec<PathBuf>), String> {
    let (home, global, custom) = super::config_paths()?;
    let custom = custom.as_deref().map(clean);
    let global = clean(&global);
    let config = custom.as_deref().unwrap_or(&global);
    let configured = env::var_os("OPENCODE_CONFIG")
        .filter(|value| !value.is_empty())
        .map(|value| clean(&workspace.join(value)));
    let binary = crate::launch::resolve_binary("OPENCODE_PATH", "opencode").ok();
    let version = match &binary {
        Some(binary) => super::major(binary.as_os_str(), workspace)?,
        None => 0,
    };
    let native = if version == 2 { config } else { &global };
    let inline = env::var("OPENCODE_CONFIG_CONTENT").unwrap_or_default();
    let disabled = env::var("OPENCODE_DISABLE_PROJECT_CONFIG").unwrap_or_default();
    let mut hash = Sha256::new();
    hash.update(format!("opencode_config_dir\0{}", config.display()));
    for entry in entries(config)? {
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        let kind = go_file_kind(kind);
        let mode = if kind.is_empty() { "-" } else { kind };
        hash.update(format!(
            "\0custom_entry\0{}\0{mode}---------",
            entry.file_name().to_string_lossy()
        ));
    }
    let seed = home.join(".config/opencode");
    for name in ["config.json", CONFIGS[0], CONFIGS[1]] {
        for (label, root) in [("user", config), ("global", &global), ("seed", &seed)] {
            digest_file(
                &mut hash,
                &format!("opencode_{label}_{name}"),
                &root.join(name),
            );
        }
    }
    digest_file(&mut hash, "opencode_cli_config", &config.join("cli.json"));
    for name in CONFIGS {
        digest_file(
            &mut hash,
            &format!("opencode_home_{name}"),
            &home.join(".opencode").join(name),
        );
    }
    if let Some(path) = &configured {
        digest_file(
            &mut hash,
            &format!("opencode_explicit_config\0{}", path.display()),
            path,
        );
    }
    hash.update(format!(
        "opencode_inline_config\0{inline}\0opencode_disable_project_config\0{disabled}"
    ));
    for directory in parents(workspace, false) {
        for name in [
            CONFIGS[0],
            CONFIGS[1],
            ".opencode/opencode.json",
            ".opencode/opencode.jsonc",
        ] {
            digest_file(
                &mut hash,
                &format!("opencode_project\0{}\0{name}", directory.display()),
                &directory.join(name),
            );
        }
    }
    for name in ["plugin", "plugins"] {
        hash.update(format!("\0{name}\0{}", config.join(name).is_dir()));
    }
    for name in [
        "skill", "skills", "agent", "agents", "command", "commands", "mode", "modes",
    ] {
        let root = config.join(name);
        match root.canonicalize() {
            Ok(resolved) => {
                hash.update(format!(
                    "custom_assets\0{}\0{}",
                    root.display(),
                    resolved.display()
                ));
                asset_names(&mut hash, &resolved, &resolved)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                hash.update(format!("custom_assets\0{}\0absent", root.display()));
            }
            Err(error) => {
                return Err(format!(
                    "resolve OpenCode assets {}: {error}",
                    root.display()
                ));
            }
        }
    }
    let distinct_custom = custom
        .as_ref()
        .filter(|root| *root != &global && !same_directory(root, &global));
    let mut native_inputs = String::new();
    if version != 0 {
        let paths = native_candidates(workspace, &home, native, distinct_custom.map(PathBuf::as_path), configured.clone(), &disabled, version);
        native_inputs = native_fingerprint(workspace, &home, paths, &inline, None)?;
    }
    hash.update(format!("opencode_native_inputs\0{native_inputs}"));
    if let Some(path) = binary {
        let binary = path.canonicalize().unwrap_or(path);
        if let Ok(info) = binary.metadata() {
            hash.update(format!(
                "opencode_binary\0{}\0{}\0{}",
                binary.display(),
                info.len(),
                modified(&info)
            ));
        }
    }
    let mut inherited = CONFIGS.map(|name| native.join(name)).to_vec();
    if version != 2 {
        inherited.extend(CONFIGS.map(|name| home.join(".opencode").join(name)));
        if let Some(custom) = distinct_custom {
            inherited.extend(CONFIGS.map(|name| custom.join(name)));
        }
    }
    if let Some(path) = configured {
        if !inherited.contains(&path) {
            inherited.push(path);
        }
    }
    Ok((hex(&hash.finalize()), inherited))
}

fn native_candidates(
    workspace: &Path,
    home: &Path,
    native: &Path,
    custom: Option<&Path>,
    configured: Option<PathBuf>,
    disabled: &str,
    version: u32,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if version != 2 {
        paths.push(native.join("config.json"));
    }
    paths.extend(CONFIGS.map(|name| native.join(name)));
    paths.extend(configured);
    if !matches!(disabled.to_ascii_lowercase().as_str(), "1" | "true") {
        let parents = parents(workspace, version == 2);
        for path in parents.iter().rev() {
            paths.extend(CONFIGS.map(|name| path.join(name)));
        }
        for path in parents {
            paths.extend(CONFIGS.map(|name| path.join(".opencode").join(name)));
        }
    }
    if version != 2 {
        paths.extend(CONFIGS.map(|name| home.join(".opencode").join(name)));
        if let Some(custom) = custom {
            paths.extend(CONFIGS.map(|name| custom.join(name)));
        }
    }
    paths
}

#[derive(Default)]
pub(super) struct NativeServers {
    pub lsp_disabled: bool,
    pub lsp: HashSet<String>,
    pub mcp: HashSet<String>,
}

pub(super) fn native_servers(workspace: &Path, version: u32) -> Result<NativeServers, String> {
    let (home, global, custom) = super::config_paths()?;
    let native = if version == 2 { custom.as_ref().unwrap_or(&global) } else { &global };
    let custom = custom.as_deref().filter(|root| *root != global && !same_directory(root, &global));
    let configured = env::var_os("OPENCODE_CONFIG").filter(|value| !value.is_empty()).map(|value| workspace.join(value));
    let disabled = env::var("OPENCODE_DISABLE_PROJECT_CONFIG").unwrap_or_default();
    let inline = env::var("OPENCODE_CONFIG_CONTENT").unwrap_or_default();
    let paths = native_candidates(workspace, &home, native, custom, configured, &disabled, version);
    let mut result = NativeServers::default();
    native_fingerprint(workspace, &home, paths, &inline, Some(&mut result))?;
    Ok(result)
}

fn clean(path: &Path) -> PathBuf {
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir if output.has_root() && output.parent().is_none() => (),
            Component::ParentDir => {
                output.pop();
            }
            _ => output.push(component),
        }
    }
    output
}

fn parents(workspace: &Path, above_checkout: bool) -> Vec<&Path> {
    let mut paths = Vec::new();
    for directory in workspace.ancestors() {
        paths.push(directory);
        if !above_checkout && directory.join(".git").exists() {
            break;
        }
    }
    paths
}

fn same_directory(first: &Path, second: &Path) -> bool {
    first
        .canonicalize()
        .ok()
        .zip(second.canonicalize().ok())
        .is_some_and(|(first, second)| first == second)
}

fn entries(dir: &Path) -> Result<Vec<fs::DirEntry>, String> {
    let mut entries = match fs::read_dir(dir) {
        Ok(iter) => iter
            .collect::<io::Result<Vec<_>>>()
            .map_err(|error| format!("read {}: {error}", dir.display()))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    entries.sort_unstable_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn modified(info: &fs::Metadata) -> i64 {
    use std::time::UNIX_EPOCH;
    info.modified().ok().map_or(0, |time| match time.duration_since(UNIX_EPOCH) {
        Ok(offset) => offset.as_nanos() as i64,
        Err(error) => (error.duration().as_nanos() as i64).wrapping_neg(),
    })
}

fn asset_names(hash: &mut Sha256, root: &Path, path: &Path) -> Result<(), String> {
    let info = path
        .symlink_metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?;
    let relative = path.strip_prefix(root).unwrap();
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    hash.update(format!(
        "\0{}\0{}\0{}\0{}",
        relative.display(),
        go_mode(&info),
        info.len(),
        modified(&info)
    ));
    if info.is_dir() {
        for entry in entries(path)? {
            asset_names(hash, root, &entry.path())?;
        }
    }
    Ok(())
}

fn digest_file(hash: &mut Sha256, label: &str, path: &Path) {
    hash.update(label);
    hash.update(b"\0");
    match read_source(path) {
        Ok(Some(data)) => hash.update(data),
        _ => hash.update(b"__missing__"),
    }
}

fn read_source(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut file = match regular(path, false) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(Some(data))
}

fn native_fingerprint(
    workspace: &Path,
    home: &Path,
    paths: Vec<PathBuf>,
    inline: &str,
    mut servers: Option<&mut NativeServers>,
) -> Result<String, String> {
    let mut seen = HashSet::new();
    let variables = Regex::new(r"\{env:([^}]+)\}").unwrap();
    let references = Regex::new(r"\{file:([^}]+)\}").unwrap();
    let mut variables_used = BTreeMap::new();
    let mut hash = Sha256::new();
    let mut read =
        |source: &str, parent: &Path, data: &str, hash: &mut Sha256| -> Result<(), String> {
            if data.is_empty() {
                return Ok(());
            }
            let data = variables.replace_all(data, |capture: &regex_lite::Captures<'_>| {
                let name = &capture[1];
                let value = env::var(name).unwrap_or_default();
                variables_used.insert(name.to_owned(), value.clone());
                value
            });
            let mut expanded = String::new();
            let mut cursor = 0;
            for capture in references.captures_iter(&data) {
                let token = capture.get(0).unwrap();
                expanded.push_str(&data[cursor..token.start()]);
                cursor = token.end();
                let line = data[..token.start()].rsplit('\n').next().unwrap();
                if line.trim_start_matches([' ', '\t', '\r']).starts_with("//") {
                    expanded.push_str(token.as_str());
                    continue;
                }
                let name = &capture[1];
                let path = clean(
                    &name
                        .strip_prefix("~/")
                        .map_or_else(|| parent.join(name), |name| home.join(name)),
                );
                let contents = read_source(&path)
                    .map_err(|error| {
                        format!("read OpenCode file reference {}: {error}", path.display())
                    })?
                    .ok_or_else(|| {
                        format!("OpenCode file reference does not exist: {}", path.display())
                    })?;
                hash.update(format!(
                    "{}\0true\0{}\0",
                    path.display(),
                    hex(&Sha256::digest(&contents))
                ));
                let encoded =
                    serde_json::to_string(String::from_utf8_lossy(&contents).trim()).unwrap();
                let escaped = crate::pm::go_json_escapes(&encoded);
                expanded.push_str(&escaped[1..escaped.len() - 1]);
            }
            expanded.push_str(&data[cursor..]);
            let root = CstRootNode::parse(&expanded, &ParseOptions::default())
                .map_err(|_| format!("inspect OpenCode config {source}: invalid JSON or JSONC"))?;
            let object = root.object_value().ok_or_else(|| {
                format!("inspect OpenCode config {source}: expected a JSON object")
            })?;
            for key in ["mcp", "lsp"] {
                if let Some(value) = object
                    .get(key)
                    .and_then(|property| property.value())
                    .and_then(|value| value.to_serde_value())
                {
                    if !(value.is_object() || value.is_null() || key == "lsp" && value == false) {
                        return Err(format!(
                            "inspect OpenCode config {source}: {key} must be an object"
                        ));
                    }
                    if let Some(overrides) = servers.as_deref_mut() {
                        match (key, value.as_object()) {
                            ("mcp", Some(names)) => overrides.mcp.extend(names.keys().cloned()),
                            ("lsp", Some(names)) => {
                                overrides.lsp_disabled = false;
                                overrides.lsp.extend(names.keys().cloned());
                            }
                            ("lsp", None) if value == false => overrides.lsp_disabled = true,
                            _ => {}
                        }
                    }
                }
            }
            Ok(())
        };
    for path in paths {
        let path = clean(&path);
        if !seen.insert(path.clone()) {
            continue;
        }
        let data =
            read_source(&path).map_err(|error| format!("inspect {}: {error}", path.display()))?;
        if let Some(data) = data {
            hash.update(format!(
                "{}\0true\0{}\0",
                path.display(),
                hex(&Sha256::digest(&data))
            ));
            read(
                &path.to_string_lossy(),
                path.parent().unwrap(),
                &String::from_utf8_lossy(&data),
                &mut hash,
            )?;
        } else {
            hash.update(format!("{}\0false\0\0", path.display()));
        }
    }
    read("OPENCODE_CONFIG_CONTENT", workspace, inline, &mut hash)?;
    for (name, value) in variables_used {
        hash.update(format!("{name}\0{value}\0"));
    }
    Ok(hex(&hash.finalize()))
}
