use super::{Probe, push};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

const CONTROLLED: &str = "controlled_projection";
const SESSION: &str = "workspace_session";
const UNVALIDATED: &str = "native version is outside validated parser coverage";

pub(super) fn observe(probe: &mut Probe<'_>, bundle: &Path, plan: &Value) -> Result<(), String> {
    let bundle = bundle.to_str().ok_or("non-UTF-8 Claude bundle path")?;
    let version = probe.command(&["--version"], 10)?;
    probe.evidence("version", &version)?;
    probe.receipt["termination"]["native_exit_code"] = version.exit_code.into();
    let text = version.stdout.trim();
    let number = text.strip_suffix(" (Claude Code)").unwrap_or(text);
    let fields = number.split('.').collect::<Vec<_>>();
    if !version.succeeded()
        || fields.len() != 3
        || fields
            .iter()
            .any(|field| field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let reason = if version.succeeded() {
            "Claude version probe returned an unexpected version format".into()
        } else {
            format!("Claude version probe failed: {}", version.failure(10))
        };
        probe.receipt["termination"]["status"] = "failed".into();
        probe.receipt["overall_status"] = "error".into();
        probe.finding(
            "PROBE_FAILED",
            "error",
            &reason,
            "unknown",
            "install claude or set CLAUDE_CODE_PATH; re-run agentpack probe --agent claude",
        );
        return Ok(());
    }
    probe.receipt["target"]["native_version"] = text.into();
    let release = number
        .strip_prefix("2.1.")
        .and_then(|patch| patch.parse::<isize>().ok());
    if release.is_none_or(|patch| patch < 295) {
        probe.coverage(CONTROLLED, "plugin", "none", UNVALIDATED);
        probe.finding(
            "OBSERVATION_UNAVAILABLE",
            "warning",
            &format!("Claude native version is not validated: {text}"),
            "unknown",
            "use the documented validated native version or validate and update parser fixtures",
        );
        probe.receipt["overall_status"] = "unknown".into();
        return Ok(());
    }
    let session = release.is_some_and(|patch| patch >= 296);
    let list = probe.command(
        &["--bare", "--plugin-dir", bundle, "plugin", "list", "--json"],
        45,
    )?;
    let evidence = probe.evidence("plugin-list", &list)?;
    probe.receipt["termination"]["native_exit_code"] = list.exit_code.into();
    if !list.succeeded() {
        probe.receipt["termination"]["status"] = "failed".into();
        probe.receipt["overall_status"] = "error".into();
        probe.finding(
            "PROBE_FAILED",
            "error",
            &list.failure(45),
            "unknown",
            "verify native CLI and staged plugin; rerun explicit probe",
        );
        return Ok(());
    }
    #[derive(Deserialize)]
    struct Plugin {
        #[serde(default)]
        id: String,
        #[serde(default, rename = "enabled")]
        _enabled: Option<bool>,
    }
    let plugins = serde_json::from_str::<Vec<Plugin>>(&list.stdout)
        .ok()
        .filter(|plugins| unique(plugins.iter().map(|plugin| plugin.id.as_str())));
    let Some(plugins) = plugins else {
        probe.coverage(
            CONTROLLED,
            "plugin",
            "partial",
            "plugin list JSON could not be parsed",
        );
        probe.finding(
            "OBSERVATION_PARTIAL",
            "error",
            "native plugin inventory schema is invalid or incomplete",
            "unknown",
            "",
        );
        probe.receipt["overall_status"] = "unknown".into();
        return Ok(());
    };
    let id = plugins
        .iter()
        .map(|plugin| plugin.id.as_str())
        .find(|id| *id == "agentpack-bundle" || id.starts_with("agentpack-bundle@"));
    probe.property(
        CONTROLLED,
        "plugin",
        "",
        "catalog_complete",
        true.into(),
        "native_catalog",
        &evidence,
    );
    probe.property(
        CONTROLLED,
        "plugin",
        "agentpack-bundle",
        "presence",
        id.is_some().into(),
        "native_catalog",
        &evidence,
    );
    let mut names = [Vec::new(), Vec::new(), Vec::new()];
    const KINDS: [(&str, &str, &str); 3] = [
        ("skill", "skills", "skills"),
        ("command", "commands", "slash_commands"),
        ("agent", "agents", "agents"),
    ];
    for artifact in plan["artifacts"].as_array().into_iter().flatten() {
        if matches!(artifact["module"].as_str(), Some("user" | "project")) {
            continue;
        }
        let Some(name) = artifact["name"].as_str() else {
            continue;
        };
        for (index, (kind, _, _)) in KINDS.iter().enumerate() {
            if artifact["kind"] == *kind
                || artifact["kind"] == "skill" && artifact["properties"]["source_kind"] == *kind
            {
                names[index].push(name.to_owned());
            }
        }
    }
    if let Some(id) = id {
        let details = probe.command(
            &["--bare", "--plugin-dir", bundle, "plugin", "details", id],
            45,
        )?;
        let evidence = probe.evidence("plugin-details", &details)?;
        probe.receipt["termination"]["native_exit_code"] = details.exit_code.into();
        if !details.succeeded() {
            probe.receipt["termination"]["status"] = "failed".into();
            probe.receipt["overall_status"] = "unknown".into();
            probe.coverage(
                CONTROLLED,
                "skill",
                "partial",
                "plugin details failed; skill inventory incomplete",
            );
            probe.finding(
                "OBSERVATION_PARTIAL",
                "warning",
                "plugin present but skill inventory unavailable",
                "unknown",
                "",
            );
            return Ok(());
        }
        match skills(&details.stdout) {
            Ok(skills) => {
                probe.coverage(CONTROLLED, "plugin", "complete", "");
                probe.coverage(CONTROLLED, "skill", "partial", "names observed in isolated plugin inventory; ambient user plugins and skills excluded; source bytes/digests not attributed by Claude");
                let expected = std::mem::take(&mut names[0]);
                for name in skills {
                    let id = format!("agentpack-bundle/skills/{name}");
                    probe.property(
                        CONTROLLED,
                        "skill",
                        &id,
                        "presence",
                        true.into(),
                        "native_catalog",
                        &evidence,
                    );
                    push(
                        &mut probe.receipt,
                        "properties",
                        json!({"scope": CONTROLLED, "category": "skill", "artifact_id": id,
                        "property": "source_digest", "value": null, "evidence": "unknown", "reason": "Native interface does not attribute source bytes."}),
                    );
                    names[0].push(name.to_owned());
                }
                for name in expected {
                    if !names[0].contains(&name) {
                        names[0].push(name);
                    }
                }
                if !session {
                    probe.coverage(
                        SESSION,
                        "skill",
                        "none",
                        "session catalog parser is validated for 2.1.296 and later 2.1 releases",
                    );
                }
            }
            Err(error) => {
                probe.coverage(CONTROLLED, "skill", "partial", &error);
                if !session {
                    probe.finding("OBSERVATION_PARTIAL", "error", &error, "unknown", "");
                    probe.receipt["overall_status"] = "unknown".into();
                    return Ok(());
                }
                probe.finding(
                    "OBSERVATION_PARTIAL",
                    "warning",
                    &format!(
                        "plugin inventory unreadable ({error}); using the session catalog only"
                    ),
                    "unknown",
                    "",
                );
            }
        }
    } else {
        probe.coverage(
            CONTROLLED,
            "plugin",
            "complete",
            "plugin list returned successfully; agentpack-bundle not present",
        );
        probe.coverage(
            CONTROLLED,
            "skill",
            "none",
            "skill inventory requires a discovered plugin id",
        );
        probe.finding(
            "OBSERVATION_UNAVAILABLE",
            "warning",
            "agentpack-bundle was not listed by the native plugin catalog",
            "observed",
            "run agentpack sync then probe again with the staged Claude bundle",
        );
    }
    if session {
        let output = probe.command(
            &[
                "-p",
                "agentpack session catalog probe",
                "--output-format",
                "stream-json",
                "--verbose",
                "--plugin-dir",
                bundle,
                "--strict-mcp-config",
                "--settings",
                r#"{"disableAllHooks":true}"#,
            ],
            45,
        )?;
        let evidence = probe.evidence("session-init", &output)?;
        let observed = if output.timed_out || output.canceled || output.truncated {
            Err("session did not complete within bounds")
        } else {
            session_init(&output.stdout)
        };
        match observed {
            Ok(catalog) => {
                probe.receipt["effects"]["model_calls"] = catalog["apiKeySource"]
                    .as_str()
                    .is_some_and(|source| !source.is_empty() && source != "none")
                    .into();
                for ((kind, dir, key), names) in KINDS.into_iter().zip(names) {
                    if names.is_empty() {
                        continue;
                    }
                    let Some(listing) = catalog[key].as_array() else {
                        probe.coverage(
                            SESSION,
                            kind,
                            "none",
                            &format!("the session init event carries no {kind} listing"),
                        );
                        continue;
                    };
                    probe.coverage(SESSION, kind, "partial", "session started in the checkout with the staged bundle and an empty user home; user-level configuration excluded");
                    for name in names {
                        let id = format!("agentpack-bundle/{dir}/{name}");
                        let bundled = listing
                            .iter()
                            .any(|entry| entry == &format!("agentpack-bundle:{name}"));
                        probe.property(
                            SESSION,
                            kind,
                            &id,
                            "presence",
                            bundled.into(),
                            "session_init",
                            &evidence,
                        );
                        let winner = if listing.iter().any(|entry| entry == &name) {
                            "ambient"
                        } else if bundled {
                            "package"
                        } else {
                            continue;
                        };
                        probe.property(
                            SESSION,
                            kind,
                            &id,
                            "winner",
                            winner.into(),
                            "session_init",
                            &evidence,
                        );
                    }
                }
            }
            Err(error) => {
                probe.coverage(SESSION, "skill", "none", error);
                probe.finding(
                    "OBSERVATION_PARTIAL",
                    "warning",
                    &format!("session catalog unavailable: {error}"),
                    "unknown",
                    "",
                );
            }
        }
    }
    probe.receipt["overall_status"] = "ready_with_warnings".into();
    Ok(())
}

fn unique<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    names
        .into_iter()
        .all(|name| !name.is_empty() && seen.insert(name))
}

fn skills(text: &str) -> Result<Vec<&str>, String> {
    let parser = regex_lite::Regex::new(r"(?m)^[ \t]*Skills[ \t]*\((\d+)\)[ \t]*(.*)$").unwrap();
    let found = parser.captures_iter(text).collect::<Vec<_>>();
    if found.len() != 1 {
        return Err("native skill inventory must contain exactly one Skills count".into());
    }
    let count = found[0][1]
        .parse::<usize>()
        .map_err(|_| "invalid native skill inventory count")?;
    let names = found[0]
        .get(2)
        .unwrap()
        .as_str()
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    if names.len() != count {
        return Err("native skill inventory count does not match names".into());
    }
    let mut seen = BTreeSet::new();
    for &name in &names {
        if name.contains(['/', '\\']) || matches!(name, "." | "..") {
            return Err(format!("invalid native skill inventory name {name:?}"));
        }
        if !seen.insert(name) {
            return Err(format!(
                "native skill inventory lists {name:?} twice (a command and a skill of the same name)"
            ));
        }
    }
    Ok(names)
}

fn session_init(text: &str) -> Result<Value, &'static str> {
    const INVALID: &str = "native session init event is missing or malformed";
    let event: Value =
        serde_json::from_str(text.lines().next().unwrap_or_default()).map_err(|_| INVALID)?;
    if event["type"] != "system"
        || event["subtype"] != "init"
        || !event["skills"].is_array()
        || !matches!(event["apiKeySource"], Value::Null | Value::String(_))
    {
        return Err(INVALID);
    }
    for key in ["skills", "slash_commands", "agents"] {
        match &event[key] {
            Value::Null => (),
            Value::Array(names)
                if names
                    .iter()
                    .any(|name| !name.is_null() && !name.is_string()) =>
            {
                return Err(INVALID);
            }
            Value::Array(names)
                if unique(names.iter().map(|value| value.as_str().unwrap_or_default())) =>
            {
                ()
            }
            Value::Array(_) => return Err("native session listing has an empty or duplicate name"),
            _ => return Err(INVALID),
        }
    }
    Ok(event)
}
