use super::*;
use crate::gateway::credentials::harnesses::HarnessKind;
use agent::recipe;

pub(super) fn code_servers(root: Option<&Path>, target: &str) -> Result<Vec<String>> {
    let Some(root) = root else {
        return Ok(Vec::new());
    };
    let path = root.join("plugins/agentpack-bundle/mcp-code-servers.json");
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let servers: BTreeMap<String, BTreeMap<String, Value>> =
        serde_json::from_slice(&cache::small_file(&path, 4 << 20)?)?;
    Ok(servers
        .into_iter()
        .find(|(k, _)| k == target)
        .map(|(_, map)| map.into_keys().collect())
        .unwrap_or_default())
}

pub(super) fn claude(
    harness: &mut Handle,
    root: Option<&Path>,
    replace: &str,
    code: bool,
) -> Result<Value> {
    let mut options = json!({});
    let tools = recipe(harness, 6, &[replace, &code.to_string()])?;
    if tools.first().is_none_or(|v| v != "tools") {
        return Err("invalid Claude tool policy".into());
    }
    let mut denied = tools.into_iter().skip(1).collect::<Vec<_>>();
    if code {
        for server in code_servers(root, "claude")? {
            let name = server.replace(
                |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'),
                "_",
            );
            denied.push(format!("mcp__plugin_agentpack-bundle_{name}"));
        }
    }
    if !denied.is_empty() {
        options["disallowedTools"] = json!(denied);
    }
    let Some(root) = root else { return Ok(options) };
    let plugins = root.join("plugins");
    if !plugins.try_exists()? {
        return Ok(options);
    }
    let settings = plugins.join("agentpack-bundle/agentpack-settings.json");
    match settings.symlink_metadata() {
        Ok(m) if m.is_file() => options["settings"] = json!(settings),
        Ok(_) => return Err("invalid staged Claude settings".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(plugins)? {
        let path = entry?.path();
        if path.join(".claude-plugin/plugin.json").is_file() {
            paths.push(
                path.into_os_string()
                    .into_string()
                    .map_err(|_| "invalid Claude plugin path")?,
            );
        }
    }
    paths.sort();
    let mut fields = vec!["0"];
    fields.extend(paths.iter().map(String::as_str));
    let plan = recipe(harness, 9, &fields)?;
    if !plan.starts_with(&["plan".into(), "plugins".into()]) {
        return Err("invalid Claude plugin plan".into());
    }
    let mut selected = Vec::new();
    for index in &plan[2..] {
        let path = paths
            .get(index.parse::<usize>()?)
            .ok_or("invalid Claude plugin index")?;
        selected.push(json!({"type":"local","path":path}));
    }
    if !selected.is_empty() {
        options["plugins"] = json!(selected);
    }
    Ok(options)
}

pub(super) fn grok_login(home: &Path, staged: &Path) -> Result<bool> {
    fn stored(path: &Path) -> Result<bool> {
        match path.metadata() {
            Ok(m) if m.is_file() => Ok(m.len() > 0),
            Ok(_) => Err("invalid Grok credential path".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    let shared = HarnessKind::Grok
        .credential_file(home)
        .ok_or("no Grok credential directory")?;
    if stored(&shared)? {
        return Ok(true);
    }
    if shared.with_extension("json.initialized").try_exists()? {
        return Ok(false);
    }
    stored(&staged.join("auth.json"))
}

const CATALOG: &str = "agentpack-code-mode-catalog.json";
pub(super) fn catalog(
    harness: &mut Handle,
    adapter: &Path,
    home: &Path,
    env: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    let destination = home.join(CATALOG);
    let parent = home.parent().ok_or("invalid Codex home")?;
    let newest = fs::read_dir(parent)?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let path = e.path().join(CATALOG);
            let m = path.symlink_metadata().ok()?;
            if !m.is_file() {
                return None;
            }
            Some((m.modified().ok()?, path))
        })
        .max_by_key(|(time, _)| *time);
    let reuse = |time, source: &Path| -> Result<PathBuf> {
        if source != destination {
            let mut file = tempfile::NamedTempFile::new_in(home)?;
            file.write_all(&cache::small_file(source, 32 << 20)?)?;
            file.as_file().set_modified(time)?;
            file.persist(&destination)?;
        }
        Ok(destination.clone())
    };
    if let Some((time, source)) = &newest {
        if time.elapsed().unwrap_or_default() < Duration::from_secs(86400) {
            return reuse(*time, source);
        }
    }
    let mut cmd = if let Some(binary) = env.get("CODEX_PATH").filter(|p| !p.is_empty()) {
        Command::new(binary)
    } else {
        let mut node = Command::new("node");
        node.arg(
            adapter
                .ancestors()
                .nth(4)
                .ok_or("invalid Codex adapter path")?
                .join("@openai/codex/bin/codex.js"),
        );
        node
    };
    let output = cmd
        .args(["debug", "models"])
        .env_clear()
        .envs(env)
        .env("CODEX_HOME", home)
        .stderr(std::process::Stdio::null())
        .output();
    let bytes = match output {
        Ok(out) if out.status.success() => out.stdout,
        _ => {
            failure("acp.codex_catalog", 500, "");
            let (time, path) = newest.ok_or("unavailable Codex model catalog")?;
            return reuse(time, &path);
        }
    };
    let mut catalog: Value = serde_json::from_slice(&bytes)?;
    let policy = recipe(harness, 8, &[])?;
    let overrides: serde_json::Map<String, Value> =
        serde_json::from_str(policy.first().ok_or("missing Codex catalog policy")?)?;
    for model in catalog["models"]
        .as_array_mut()
        .filter(|models| !models.is_empty())
        .ok_or("empty Codex catalog")?
    {
        if let Some(fields) = model.as_object_mut() {
            fields.extend(overrides.clone());
        }
    }
    publish_private(&destination, &serde_json::to_vec(&catalog)?)?;
    Ok(destination)
}

#[test]
fn grok_signout_overrides_staged_login() -> Result<()> {
    let home = tempfile::tempdir()?;
    let staged = tempfile::tempdir()?;
    fs::write(staged.path().join("auth.json"), b"{}")?;
    assert!(grok_login(home.path(), staged.path())?);
    let shared = home.path().join("shared/grok");
    fs::create_dir_all(&shared)?;
    fs::write(shared.join("auth.json.initialized"), b"")?;
    assert!(!grok_login(home.path(), staged.path())?);
    Ok(())
}
