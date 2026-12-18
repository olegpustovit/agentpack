use super::{document, fs, home, io, io_detail, read, state_dir, Failure, Invocation, Path, Value};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Map};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};

pub(super) fn run(inv: &Invocation, args: &[&str], workspace: &Path) -> Result<(), Failure> {
    let quiet = inv.global("quiet") == "true";
    if inv.command.path == "config compare" {
        if args.len() != 2 {
            return Err(Failure::command(
                2,
                "config compare requires RECEIPT_A RECEIPT_B",
            ));
        }
        let left = load(workspace, args[0]).map_err(|error| Failure::command(5, error))?;
        let right = load(workspace, args[1]).map_err(|error| Failure::command(5, error))?;
        let comparison = compare(&left, &right);
        if inv.flag("json") == "true" {
            print!("{}", json_text(&comparison, false)?);
        } else if !quiet {
            println!(
                "compare compatible={} left={} right={}",
                comparison.compatible, comparison.left_id, comparison.right_id
            );
            for delta in comparison.deltas.iter().flatten() {
                println!("delta\t{delta}");
            }
            for unknown in &comparison.unknowns {
                println!("unknown\t{unknown}");
            }
        }
        if !comparison.compatible {
            return Err(Failure::command(3, "receipts are not comparable"));
        }
        return Ok(());
    }
    if args.len() != 1 {
        return Err(Failure::command(2, "support export requires RECEIPT_ID"));
    }
    let output = inv.flag("output");
    if output.is_empty() {
        return Err(Failure::command(2, "support export requires --output PATH"));
    }
    let receipt = load(workspace, args[0]).map_err(|error| Failure::command(5, error))?;
    let capsule = capsule(&receipt);
    let data = json_text(&capsule, true)?;
    let destination = Path::new(output);
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|error| io_detail(&error))?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| io_detail(&error))?;
    file.write_all(data.as_bytes())
        .map_err(|error| io_detail(&error))?;
    file.as_file()
        .sync_all()
        .map_err(|error| io_detail(&error))?;
    file.persist(destination)
        .map_err(|error| io_detail(&error.error))?;
    if inv.flag("json") == "true" {
        print!("{}", json_text(&capsule, false)?);
    } else if !quiet {
        println!(
            "Wrote redacted support capsule to {output}\nPreview scope: {}",
            capsule.scope
        );
        for note in capsule.notes {
            println!("note\t{note}");
        }
    }
    Ok(())
}

pub(super) fn json_text(value: &impl Serialize, pretty: bool) -> Result<String, String> {
    let json = if pretty {
        serde_json::to_string_pretty(value)
    } else {
        serde_json::to_string(value)
    }
    .map_err(|error| error.to_string())?;
    let json = json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    let json = if pretty {
        json.replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
    } else {
        json
    };
    Ok(json + "\n")
}

fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}
pub(super) const NO_RECEIPT: &str = "no successful current-format probe receipt; run probe";

pub(super) fn load(workspace: &Path, id: &str) -> Result<Value, String> {
    let root = state_dir(&home()?, workspace).join("probe-receipts");
    if id == "latest" {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(NO_RECEIPT.into()),
            Err(error) => return Err(io_detail(&error)),
        };
        let mut entries = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect::<Vec<_>>();
        entries.sort();
        let mut latest = None;
        for path in entries {
            if let Ok((receipt, time)) = load_path(&path) {
                if completed(&receipt)
                    && matches!(
                        text(&receipt, "overall_status"),
                        "ready" | "ready_with_warnings"
                    )
                    && latest.as_ref().is_none_or(|(last, _)| time > *last)
                {
                    latest = Some((time, receipt));
                }
            }
        }
        return latest
            .map(|(_, receipt)| receipt)
            .ok_or_else(|| NO_RECEIPT.into());
    }
    let named = Path::new(id);
    let path = if named.is_absolute() || named.is_file() {
        named.to_owned()
    } else {
        let mut path = root.join(id);
        if path.extension().is_none() {
            path.set_extension("json");
        }
        path
    };
    load_path(&path).map(|(receipt, _)| receipt)
}

fn load_path(path: &Path) -> Result<(Value, DateTime<Utc>), String> {
    let data =
        read(path)?.ok_or_else(|| format!("open {}: no such file or directory", path.display()))?;
    let receipt: Value =
        serde_json::from_str(&data).map_err(|error| format!("parse receipt: {error}"))?;
    let schema = receipt["schema_version"].as_i64().unwrap_or(0);
    if schema != 1 {
        return Err(format!("unsupported receipt schema_version {schema}"));
    }
    let date = text(&receipt, "created_at")
        .parse::<DateTime<Utc>>()
        .ok()
        .filter(|date| date.timestamp() != -62135596800);
    let Some(date) =
        date.filter(|_| receipt["phase"] == "probe" && !text(&receipt, "receipt_id").is_empty())
    else {
        return Err("receipt missing probe identity or creation time; re-run probe".into());
    };
    if [
        "source_id",
        "lock_digest",
        "generation_id",
        "workspace_digest",
        "mode",
        "policy_digest",
    ]
    .iter()
    .any(|key| text(&receipt, key).is_empty())
    {
        return Err("receipt missing required freshness identities; re-run probe".into());
    }
    if [
        "adapter",
        "adapter_revision",
        "executable_identity",
        "capability_revision",
    ]
    .iter()
    .any(|key| text(&receipt["target"], key).is_empty())
    {
        return Err("receipt missing native adapter identity; re-run probe".into());
    }
    if !matches!(
        text(&receipt["termination"], "status"),
        "completed" | "failed" | "cancelled" | "timed_out"
    ) {
        return Err("receipt missing process termination".into());
    }
    if !matches!(
        text(&receipt, "overall_status"),
        "ready" | "ready_with_warnings" | "violated" | "unknown" | "error"
    ) {
        return Err("receipt has invalid overall status".into());
    }
    let mut seen = BTreeSet::new();
    for note in items(&receipt, "coverage") {
        let (category, scope) = (text(note, "category"), text(note, "scope"));
        if !seen.insert((category, scope)) {
            return Err("receipt has duplicate coverage identity".into());
        }
        if category.is_empty() || scope.is_empty() {
            return Err("receipt has incomplete coverage identity".into());
        }
        if !matches!(text(note, "completeness"), "complete" | "partial" | "none") {
            return Err("receipt has invalid coverage completeness".into());
        }
    }
    let mut seen = BTreeSet::new();
    for property in items(&receipt, "properties") {
        let key = ["category", "scope", "artifact_id", "property"].map(|key| text(property, key));
        if !seen.insert(key) {
            return Err("receipt has duplicate property identity".into());
        }
        if key[3].is_empty() {
            return Err("receipt property name is required".into());
        }
        let evidence = text(property, "evidence");
        if !matches!(evidence, "declared" | "generated" | "observed" | "unknown") {
            return Err("receipt has invalid evidence level".into());
        }
        if evidence == "observed"
            && (text(property, "method").is_empty() || property["value"].is_null())
        {
            return Err("observed property requires a method and value".into());
        }
    }
    Ok((receipt, date))
}

fn items<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value[key].as_array().into_iter().flatten()
}

pub(super) fn completed(value: &Value) -> bool {
    value["termination"]["status"] == "completed"
        && value["termination"]["native_exit_code"]
            .as_i64()
            .unwrap_or(0)
            == 0
}

#[derive(Serialize)]
struct Comparison<'a> {
    compatible: bool,
    left_id: &'a str,
    right_id: &'a str,
    deltas: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unknowns: Vec<String>,
}

fn compare<'a>(left: &'a Value, right: &'a Value) -> Comparison<'a> {
    let mut out = Comparison {
        compatible: true,
        left_id: text(left, "receipt_id"),
        right_id: text(right, "receipt_id"),
        deltas: None,
        unknowns: Vec::new(),
    };
    let target_left = &left["target"];
    let target_right = &right["target"];
    let mut deltas = Vec::new();
    for key in ["adapter", "capability_revision"] {
        let (a, b) = (text(target_left, key), text(target_right, key));
        if !a.is_empty() && !b.is_empty() && a != b {
            out.compatible = false;
            out.deltas = Some(vec![format!("{key}: {a} vs {b}")]);
            return out;
        }
    }
    for (a, b, keys) in [
        (
            left,
            right,
            &[
                "source_id",
                "lock_digest",
                "mode",
                "workspace_digest",
                "generation_id",
                "policy_digest",
            ][..],
        ),
        (target_left, target_right, &["native_version"][..]),
    ] {
        for key in keys {
            let (a, b) = (text(a, key), text(b, key));
            if a == b {
                continue;
            }
            if a.is_empty() || b.is_empty() {
                out.unknowns.push(format!("{key} unobserved on one side"));
            } else {
                deltas.push(format!("{key}: {a} vs {b}"));
            }
        }
    }
    if text(target_left, "native_version").is_empty()
        || text(target_left, "native_version") != text(target_right, "native_version")
    {
        out.compatible = false;
        out.unknowns
            .push("native version boundaries differ or are unobserved".into());
    }
    if !completed(left) || !completed(right) {
        out.compatible = false;
        out.unknowns
            .push("one or both probes did not complete successfully".into());
    }
    let properties = |value: &'a Value| -> BTreeMap<_, _> {
        items(value, "properties")
            .map(|prop| {
                let scope = match text(prop, "scope") {
                    "" => "native_catalog",
                    scope => scope,
                };
                (
                    (
                        text(prop, "category"),
                        scope,
                        text(prop, "artifact_id").trim(),
                        text(prop, "property"),
                    ),
                    prop,
                )
            })
            .collect()
    };
    let (a, b) = (properties(left), properties(right));
    let domains = |props: &BTreeMap<(&'a str, &'a str, &'a str, &'a str), &'a Value>| {
        props
            .keys()
            .map(|(category, scope, _, _)| (*category, *scope))
            .collect::<BTreeSet<_>>()
    };
    if domains(&a) != domains(&b) {
        out.compatible = false;
        out.unknowns
            .push("observation categories or scopes differ".into());
    }
    for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (category, scope, artifact, property) = *key;
        let label = format!("{category}|{scope}|{artifact}|{property}");
        match (a.get(key), b.get(key)) {
            (None, _) => out.unknowns.push(format!("{label} missing on left")),
            (_, None) => out.unknowns.push(format!("{label} missing on right")),
            (Some(a), Some(b))
                if !out.compatible
                    || a["evidence"] != "observed"
                    || b["evidence"] != "observed" =>
            {
                out.unknowns.push(format!("{label} unobserved"))
            }
            (Some(a), Some(b)) if a["value"] != b["value"] => deltas.push(format!(
                "{label}: {} vs {}",
                shown(&a["value"]),
                shown(&b["value"])
            )),
            _ => {}
        }
    }
    deltas.sort_unstable();
    out.unknowns.sort_unstable();
    if !deltas.is_empty() {
        out.deltas = Some(deltas);
    }
    out
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(value) => value.to_owned(),
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(shown).collect::<Vec<_>>().join(" ")
        ),
        Value::Object(table) => format!(
            "map[{}]",
            table
                .iter()
                .map(|(key, value)| format!("{key}:{}", shown(value)))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        Value::Null => "<nil>".into(),
        _ => value.to_string(),
    }
}

#[derive(Serialize)]
struct Capsule<'a> {
    schema_version: u32,
    exported_at: DateTime<Utc>,
    scope: &'static str,
    receipt_id: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    adapter: &'a str,
    #[serde(skip_serializing_if = "String::is_empty")]
    native_version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    source_id_prefix: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    lock_digest_prefix: String,
    mode: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    coverage: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    findings: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    properties: Vec<Value>,
    overall_status: &'a str,
    notes: [&'static str; 3],
}

fn capsule(receipt: &Value) -> Capsule<'_> {
    let pattern =
        regex_lite::Regex::new(r"^(?:[A-Za-z][A-Za-z0-9 _.-]* )?(v?[0-9]+\.[0-9]+\.[0-9]+)$")
            .unwrap();
    let version = |value: &str| {
        pattern
            .captures(value.trim())
            .map_or(String::new(), |m| m[1].to_owned())
    };
    let prefix = |value: &str, len: usize| {
        let prefix = if value.starts_with("sha256-source-v1:") {
            "sha256-source-v1:"
        } else {
            "sha256:"
        };
        let digest = value.strip_prefix(prefix).unwrap_or(value);
        if digest.len() == 64
            && digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            format!("{prefix}{}…", &digest[..len])
        } else {
            String::new()
        }
    };
    let select = |value: &Value, fields: &[&str]| -> Map<String, Value> {
        document::table(value)
            .filter(|(k, v)| fields.contains(k) && v.as_str().is_some_and(|s| !s.is_empty()))
            .map(|(k, v)| (k.into(), v.clone()))
            .collect()
    };
    let coverage = items(receipt, "coverage")
        .map(|note| Value::Object(select(note, &["category", "scope", "completeness"])))
        .collect();
    let findings = items(receipt, "findings")
        .map(|finding| {
            let mut out = select(
                finding,
                &["code", "severity", "target", "property", "evidence"],
            );
            for field in ["source", "winner", "artifact_id"] {
                if !text(finding, field).is_empty() {
                    out.insert(field.into(), json!("<private>"));
                }
            }
            out.insert(
                "message".into(),
                json!("Diagnostic text omitted; consult the local receipt."),
            );
            if finding["accepted"] == true {
                out.insert("accepted".into(), json!(true));
            }
            Value::Object(out)
        })
        .collect();
    let properties = items(receipt, "properties")
        .map(|property| {
            let mut out = select(property, &["scope", "category", "property", "evidence"]);
            if !text(property, "artifact_id").is_empty() {
                out.insert("artifact_id".into(), json!("<private>"));
            }
            if !text(property, "method").is_empty() {
                out.insert("method".into(), json!("<method>"));
            }
            let value = match (text(property, "property"), &property["value"]) {
                ("present" | "enabled" | "loaded", Value::Bool(value)) => json!(value),
                ("native_version", Value::String(value)) => json!(version(value)),
                _ => Value::Null,
            };
            out.insert("value".into(), value);
            Value::Object(out)
        })
        .collect();
    Capsule {
        schema_version: 1,
        exported_at: std::time::SystemTime::now().into(),
        scope: "local-diagnostic; no credentials; paths pseudonymized",
        receipt_id: "<receipt>",
        adapter: text(&receipt["target"], "adapter"),
        native_version: version(text(&receipt["target"], "native_version")),
        source_id_prefix: prefix(text(receipt, "source_id"), 16),
        lock_digest_prefix: prefix(text(receipt, "lock_digest"), 24),
        mode: "<mode>",
        coverage,
        findings,
        properties,
        overall_status: text(receipt, "overall_status"),
        notes: [
            "Private names and absolute paths are redacted.",
            "This is not a signed attestation.",
            "Do not upload automatically; review before sharing.",
        ],
    }
}
