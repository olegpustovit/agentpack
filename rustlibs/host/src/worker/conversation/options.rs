use super::*;
use crate::gateway::credentials::harnesses::HarnessKind;
use agent::recipe;

const CODE_SERVERS: &str = "mcp-code-servers.json";

fn staged_code_servers(root: &Path, target: &str) -> Result<BTreeMap<String, Value>> {
    let path = root.join(CODE_SERVERS);
    if !path.try_exists()? {
        return Ok(BTreeMap::new());
    }
    let mut servers: BTreeMap<String, BTreeMap<String, Value>> =
        serde_json::from_slice(&cache::small_file(&path, 4 << 20)?)?;
    Ok(servers.remove(target).unwrap_or_default())
}

pub(super) fn code_servers(root: &Path, target: &str) -> Result<Vec<String>> {
    Ok(staged_code_servers(root, target)?.into_keys().collect())
}

pub(super) fn snapshot_code_servers(
    dir: &Path,
    staged: &Path,
    target: &str,
    code: bool,
) -> Result<()> {
    let path = dir.join(CODE_SERVERS);
    if code {
        let bundle = staged.join("plugins/agentpack-bundle");
        let servers = staged_code_servers(&bundle, target)?;
        if !servers.is_empty() {
            let data = serde_json::to_vec(&servers)?;
            if data.len() > 1 << 20 {
                return Err("code mode MCP configuration exceeds 1 MiB".into());
            }
            return Ok(publish_private(&path, &data)?);
        }
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn claude_sign_in(
    home: &Path,
    env: &BTreeMap<String, String>,
    target: &str,
    binary: &str,
    harness: &mut Handle,
) -> Result<Option<(String, String)>> {
    if env.contains_key("CLAUDE_CONFIG_DIR") || env.contains_key("CLAUDE_SECURESTORAGE_CONFIG_DIR")
    {
        return Ok(None);
    }
    let Some(pair) = crate::gateway::credentials::harnesses::claude_shell_env(home, &mut None)
    else {
        return Ok(None);
    };
    if target == "claude" {
        let args = recipe(harness, 8, &["status"])?;
        if !claude_fallback(binary, &args, &pair)? {
            return Ok(None);
        }
    }
    Ok(Some(pair))
}

// A native Claude sign-in takes precedence over a mirrored one on macOS.
fn claude_fallback(binary: &str, args: &[String], pair: &(String, String)) -> Result<bool> {
    use std::{io::Seek, process::Stdio};
    let probe = |synced: bool| -> Result<bool> {
        let mut out = tempfile::tempfile()?;
        let mut command = Command::new(binary);
        command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(out.try_clone()?);
        if synced {
            command.env(&pair.0, &pair.1);
        }
        let status = crate::gateway::service_process::run(
            &mut command,
            Instant::now() + Duration::from_secs(3),
        )?;
        if !matches!(status.code(), Some(0 | 1)) {
            return Err("Claude auth probe failed".into());
        }
        out.rewind()?;
        let result: Value = serde_json::from_reader(out.take(32 << 10))?;
        result["loggedIn"]
            .as_bool()
            .ok_or_else(|| "missing Claude auth status".into())
    };
    Ok(!probe(false)? && probe(true)?)
}

pub(super) fn claude(
    harness: &mut Handle,
    root: &Path,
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
    let plugins = root.parent().ok_or("missing plugin directory")?;
    if !plugins.try_exists()? {
        return Ok(options);
    }
    let settings = root.join("agentpack-settings.json");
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

#[derive(Default)]
pub(super) struct Permissions {
    pub key: String,
    current: String,
    native: bool,
    client: bool,
    bypass: bool,
}
impl Permissions {
    pub fn from_config(config: &Value, client: bool) -> Self {
        let option = config["configOptions"].as_array().and_then(|a| {
            a.iter()
                .find(|o| o["category"] == "mode" && o["currentValue"].is_string())
        });
        let (key, current) = if let Some(option) = option {
            (field(option, "id"), field(option, "currentValue"))
        } else {
            ("mode", field(&config["modes"], "currentModeId"))
        };
        Self {
            key: key.into(),
            current: current.into(),
            native: !current.is_empty(),
            client,
            bypass: false,
        }
    }
    pub fn bypassing(&self) -> bool {
        self.bypass
            || matches!(
                self.current.as_str(),
                "agent-full-access" | "bypassPermissions"
            )
    }
    pub fn local(&self, key: &str, v: &Value) -> bool {
        key == self.key
            && self.client
            && (v == "bypassPermissions" || !self.native && v == "default")
    }
    pub fn select(&mut self, key: &str, v: &Value) {
        if key == self.key {
            self.bypass = self.local(key, v) && v == "bypassPermissions";
            if !self.bypass {
                self.current = v.as_str().unwrap_or_default().into();
            }
        }
    }
    pub fn display(&self, config: &Value) -> Value {
        let mut result = config.clone();
        if !self.client {
            return result;
        }
        let mut options = config["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mode = options
            .iter_mut()
            .find(|option| option["category"] == "mode" && option["type"] == "select");
        let bypass = json!({"value":"bypassPermissions","name":"Bypass Permissions"});
        let current = if self.bypass {
            "bypassPermissions"
        } else if self.current.is_empty() {
            "default"
        } else {
            &self.current
        };
        if let Some(option) = mode {
            if let Some(choices) = option["options"].as_array_mut() {
                choices.push(bypass)
            }
            option["currentValue"] = json!(current);
        } else {
            let mut choices = config["modes"]["availableModes"]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![json!({"name":"Ask","value":"default"})]);
            choices.push(bypass);
            options.push(json!({"id":"mode","name":"Permissions","category":"mode","type":"select","currentValue":current,"options":choices}));
        }
        result["configOptions"] = json!(options);
        result
    }
    pub fn defaults(
        &mut self,
        db: &mut Handle,
        info: &Value,
        config: &Value,
    ) -> Result<(String, bool)> {
        let defaults: Value = serde_json::from_str(
            &crate::gateway::defaults(db).map_err(|_| "invalid agent defaults")?,
        )?;
        let bypass = defaults["bypass_permissions"] == true
            || defaults["auto_approve_helpers"] == true && !field(info, "parent_id").is_empty();
        if bypass {
            if self.bypassing() {
                return Ok((self.current.clone(), true));
            }
            let choices = config["configOptions"]
                .as_array()
                .and_then(|a| a.iter().find(|o| o["id"] == self.key))
                .map_or(&config["modes"]["availableModes"], |o| &o["options"]);
            for choice in ["agent-full-access", "bypassPermissions"] {
                if has_choice(choices, &json!(choice)) {
                    return Ok((choice.into(), true));
                }
            }
            self.client = true;
            return Ok(("bypassPermissions".into(), true));
        }
        let mut remembered = String::new();
        let key = format!("permission_mode.{}", field(info, "harness"));
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT value FROM mesh_settings WHERE key=?",
            &[&text_param(&key)],
            1,
            |r| {
                remembered = state::db_string(r)?;
                Ok(())
            },
        )?;
        Ok((remembered, false))
    }
}
pub(super) fn has_choice(list: &Value, v: &Value) -> bool {
    list.as_array().is_some_and(|options| {
        options
            .iter()
            .any(|o| o["value"] == *v || o["id"] == *v || has_choice(&o["options"], v))
    })
}

/// The chat's own saved choices. A `fresh` chat without any takes those of the last chat a person had with this agent in the
/// folder; a resumed one keeps what it ran with.
pub(super) fn restore_choices(
    db: &mut Handle,
    id: &str,
    exclude: &str,
    fresh: bool,
) -> Result<BTreeMap<String, Value>> {
    let mut wanted = BTreeMap::new();
    let patch = if exclude.is_empty() {
        json!({})
    } else {
        json!({(exclude):null})
    };
    if fresh {
        bound_rows(db,DB_PREPARE,br#"UPDATE sessions AS s SET wanted_config=coalesce((
        SELECT json_patch(json_patch(p.wanted_config,?1),s.wanted_config) FROM sessions AS p
        WHERE p.id<>s.id AND p.parent_id='' AND p.harness=s.harness AND p.node_id=s.node_id AND p.owner_email=s.owner_email
        AND coalesce(nullif(p.definition_root,''),p.directory)=coalesce(nullif(s.definition_root,''),s.directory)
        AND p.wanted_config<>'{}' AND json_type(p.wanted_config,'$."$start"') IS NULL
        ORDER BY p.last_used DESC LIMIT 1),'{}')
        WHERE s.id=?2 AND s.node_id=(SELECT node_id FROM local_node WHERE id=1) AND s.archived_at=0 AND s.wanted_config='{}'
        RETURNING wanted_config"#,&[&text_param(&patch.to_string()),&text_param(id)],1,|r|{wanted=serde_json::from_str(&state::db_string(r)?).map_err(|_|"invalid saved config")?;Ok(())})?;
    }
    if wanted.is_empty() {
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT wanted_config FROM sessions WHERE id=?",
            &[&text_param(id)],
            1,
            |r| {
                wanted = serde_json::from_str(&state::db_string(r)?)
                    .map_err(|_| "invalid saved config")?;
                Ok(())
            },
        )?;
    }
    Ok(wanted)
}

#[test]
fn a_helpers_model_reaches_no_other_chat() {
    let Some(db) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let lib =
        crate::libraries::open_test_lib(std::path::Path::new(&db), "libap_db").unwrap();
    let mut db = state::bootstrap::open(fixture.path(), &lib).unwrap();
    execute(&mut db, DB_EXEC, &[br#"INSERT INTO sessions(id,node_id,directory,harness,parent_id,last_used,wanted_config)
        SELECT column1,node_id,'/p','claude',column2,column3,column4 FROM local_node,(VALUES
        ('main','',1,'{}'),('helper','main',9,'{"model":"sonnet"}'),('new','',10,'{}'),
        ('picked','',5,'{"model":"opus"}'),('resumed','',11,'{}'))"#])
    .unwrap();
    let mut wanted = |id: &str, fresh| restore_choices(&mut db, id, "", fresh).unwrap();
    assert!(wanted("main", false).is_empty(), "a resumed chat keeps its model");
    assert!(wanted("resumed", false).is_empty());
    assert_eq!(wanted("helper", true)["model"], "sonnet");
    assert_eq!(wanted("new", true)["model"], "opus", "a new chat follows the person's last choice");
}

#[test]
fn permission_picker_preserves_native_choice() {
    let config = json!({"configOptions":[{"id":"permissions","category":"mode","type":"select","currentValue":"ask","options":[{"value":"ask"}]}]});
    let mut p = Permissions::from_config(&config, true);
    assert!(!p.bypassing());
    p.select("permissions", &json!("bypassPermissions"));
    assert!(p.bypassing());
    assert_eq!(
        p.display(&config)["configOptions"][0]["currentValue"],
        "bypassPermissions"
    );
    p.select("permissions", &json!("ask"));
    assert!(!p.bypassing());
}

#[cfg(unix)]
#[test]
fn prefer_native_claude_sign_in() -> Result<()> {
    let pair = ("WP06_FIXTURE_LOGIN".to_owned(), "1".to_owned());
    let probe = |script: &str| claude_fallback("/bin/sh", &["-c".into(), script.into()], &pair);
    assert!(!probe(r#"echo '{"loggedIn":true}'"#)?);
    assert!(probe(
        r#"if test -n "$WP06_FIXTURE_LOGIN"; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; exit 1; fi"#
    )?);
    assert!(!probe(r#"echo '{"loggedIn":false}'"#)?);
    assert!(probe("exit 2").is_err());
    Ok(())
}
