use super::*;
use regex_lite::Regex;
use std::io::Write;
use std::sync::LazyLock;

pub(super) static ASSET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"assets/[A-Za-z0-9_.-]+\.js").unwrap());
fn protect(value: &mut Value) {
    static URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s"'<>]+"#).unwrap());
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(^|[\s"'=(])(?:[A-Za-z]:[\\/]|\\\\|/)[^\s"'<>]+"#).unwrap());
    match value {
        Value::Object(m) => {
            for (k, v) in m {
                if matches!(
                    k.as_str(),
                    "user"
                        | "resolved_by"
                        | "email"
                        | "owner_email"
                        | "username"
                        | "hostname"
                        | "display_name"
                        | "directory"
                        | "definition_root"
                        | "folder"
                        | "project_root"
                ) {
                    if v != "" {
                        *v = json!("<private>")
                    }
                } else if redact::credential_key(k) {
                    *v = json!("<redacted>")
                } else {
                    protect(v)
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(protect),
        Value::String(s) => {
            *s = PATH
                .replace_all(
                    &URL.replace_all(&clean(s, 4096), "<private>"),
                    "$1<private>",
                )
                .into_owned();
        }
        _ => {}
    }
}
fn related(
    home: &Path,
    nodes: &BTreeSet<String>,
    sessions: &BTreeSet<String>,
) -> Result<Value, String> {
    let mut rows = json!({"mesh_nodes":[],"sessions":[]});
    let mut missing = vec![];
    let mut state = reader(&home.join("state.db"))?;
    for (table, key, ids) in [
        ("mesh_nodes", "node_id", nodes),
        ("sessions", "id", sessions),
    ] {
        let Some(db) = state.as_mut() else {
            missing.push(table);
            continue;
        };
        let columns = select::<String>(
            db,
            "SELECT json_quote(name) FROM pragma_table_info(?)",
            &[&text_param(table)],
        )?;
        if columns.is_empty() {
            missing.push(table);
            continue;
        }
        let mut pairs = vec![];
        for name in columns {
            if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err("invalid diagnostic column".into());
            }
            let value = if matches!(name.as_str(), "name" | "started_by") {
                "'<private>'".to_owned()
            } else {
                format!(
                    r#"CASE WHEN typeof("{name}")='blob' THEN cast("{name}" AS TEXT) ELSE "{name}" END"#
                )
            };
            pairs.push(format!("'{name}',{value}"));
        }
        let sql=format!("SELECT json_object({}) FROM {table} WHERE {key} IN (SELECT value FROM json_each(?)) ORDER BY {key}",pairs.join(","));
        rows[table] = Value::Array(select(db, &sql, &[&text_param(&json!(ids).to_string())])?);
    }
    if !missing.is_empty() {
        rows["unavailable_tables"] = json!(missing)
    }
    Ok(json!({"rows":rows,"node_ids":nodes,"session_ids":sessions}))
}
pub(super) fn write(home: &Path, fp: &str, out: &Path) -> Result<(), String> {
    let issue = issues::get(home, fp)?;
    if out.try_exists().map_err(err)? || out.is_symlink() {
        return Err(format!(
            "bundle destination already exists: {}",
            out.display()
        ));
    }
    let mut events = vec![];
    let mut traces = BTreeSet::new();
    for e in (Filter {
        fingerprint: issue.fingerprint.clone(),
        level: "error".into(),
        ..Default::default()
    })
    .query(home)?
    {
        if traces.insert(e.trace_id.clone()) {
            events.extend(
                Filter {
                    trace: e.trace_id,
                    ..Default::default()
                }
                .query(home)?,
            )
        }
    }
    events.sort_by_key(|e| e.ts);
    let mut nodes: BTreeSet<_> = issue.counts.iter().map(|c| c.node_id.clone()).collect();
    let mut sessions = BTreeSet::new();
    let mut versions = vec![];
    for e in events.iter().chain(issue.sample.iter()) {
        nodes.insert(e.node_id.clone());
        if !e.session_id.is_empty() {
            sessions.insert(e.session_id.clone());
        }
        let mut version = json!({"node_id":e.node_id});
        for k in [
            "version",
            "commit",
            "os",
            "arch",
            "schema_version",
            "harness",
            "harness_version",
            "ui_build_id",
        ] {
            if let Some(v) = e.attrs.get(k) {
                version[k] = v.clone()
            }
        }
        let mut assets: BTreeSet<_> = ASSET
            .find_iter(&e.stack)
            .map(|m| m.as_str().to_owned())
            .collect();
        if let Some(build) = e.attrs["ui_build_id"].as_str().filter(|s| !s.is_empty()) {
            assets.insert(format!("assets/index-{build}.js"));
        }
        version["ui_assets"] = if assets.is_empty() {
            Value::Null
        } else {
            json!(assets)
        };
        if !versions.contains(&version) {
            versions.push(version)
        }
    }
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(err)?;
    let dir = tempfile::Builder::new()
        .prefix(".agentpack-diagnostics-")
        .tempdir_in(parent)
        .map_err(err)?;
    private_dir(dir.path())?;
    let create = |name: &str| {
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .create_new(true)
            .write(true)
            .open(dir.path().join(name))
            .map_err(err)
    };
    for (name, mut data) in [
        ("issue.json", json!(issue)),
        ("rows.json", related(home, &nodes, &sessions)?),
        ("versions.json", json!(versions)),
    ] {
        protect(&mut data);
        let mut file = create(name)?;
        serde_json::to_writer_pretty(&mut file, &data).map_err(err)?;
        writeln!(file).map_err(err)?;
    }
    let mut file = io::BufWriter::new(create("traces.ndjson")?);
    for e in events {
        let mut value = json!(e);
        protect(&mut value);
        writeln!(file, "{value}").map_err(err)?;
    }
    file.flush().map_err(err)?;
    drop(file);
    fs::rename(dir.path(), out).map_err(err)
}
