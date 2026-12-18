use super::{Options, finding};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

pub(super) fn append(report: &mut Value, workspace: &Path, home: &Path, options: Options<'_>) {
    let mut users = BTreeMap::<String, BTreeSet<&str>>::new();
    let selected = |target| options.target.is_empty() || options.target == target;
    for (target, roots) in [
        ("claude", &[".claude/skills"][..]),
        ("grok", &[".claude/skills", ".grok/skills"][..]),
    ] {
        if !selected(target) {
            continue;
        }
        for root in roots {
            match names(&home.join(root), false, false) {
                Ok(names) => {
                    for name in names {
                        users.entry(name).or_default().insert(target);
                    }
                }
                Err(error) => {
                    let mut item = finding(
                        "AMBIENT_SCAN_FAILED",
                        "warning",
                        &error.to_string(),
                        "unknown",
                    );
                    item["target"] = target.into();
                    item["remedy"] =
                        "fix permissions on the target's native user skill directories".into();
                    report["findings"].as_array_mut().unwrap().push(item);
                    return;
                }
            }
        }
    }
    let project = if selected("claude") {
        match names(&workspace.join(".claude/skills"), true, true) {
            Ok(project) => project,
            Err(error) => {
                report["findings"].as_array_mut().unwrap().push(finding(
                    "AMBIENT_SCAN_FAILED",
                    "error",
                    &error.to_string(),
                    "unknown",
                ));
                return;
            }
        }
    } else {
        BTreeSet::new()
    };
    let report = report.as_object_mut().unwrap();
    let mut artifacts = match report.remove("artifacts") {
        Some(Value::Array(artifacts)) => artifacts,
        _ => Vec::new(),
    };
    let findings = report.get_mut("findings").unwrap().as_array_mut().unwrap();
    let skills: BTreeMap<_, _> = artifacts
        .iter()
        .filter(|item| item["kind"] == "skill" && item["omitted"] != true)
        .filter_map(|item| {
            item["name"]
                .as_str()
                .map(|name| (name.to_lowercase(), name.to_owned()))
        })
        .collect();
    for (winner, names) in [
        ("user", users.keys().collect::<Vec<_>>()),
        ("project", project.iter().collect()),
    ] {
        for name in names {
            artifacts.push(artifact(name, winner));
            if !skills.contains_key(name) {
                findings.push(ambient(
                    "AMBIENT_ARTIFACT",
                    if options.policy == "ci" {
                        "violation"
                    } else {
                        "info"
                    },
                    name,
                    winner,
                    "undeclared skill exists in a native discovery root",
                    "use a controlled home/workspace for CI or narrow the policy to local",
                ));
            }
        }
    }
    let locked: BTreeMap<_, _> = artifacts
        .iter()
        .filter(|item| item["kind"] == "skill" && item["module"] != ".agents")
        .filter(|item| {
            item["omitted"] != true
                || item["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.starts_with("overridden by .agents:"))
        })
        .filter_map(|item| {
            item["name"]
                .as_str()
                .map(|name| (name.to_lowercase(), name.to_owned()))
        })
        .collect();
    let project_severity = if options.policy == "ci" {
        "violation"
    } else {
        "warning"
    };
    for (target, root) in [
        ("", ".agents/skills"),
        ("codex", ".codex/skills"),
        ("opencode", ".opencode/skills"),
    ] {
        if !target.is_empty() && !selected(target) {
            continue;
        }
        match names(&workspace.join(root), true, false) {
            Ok(names) => {
                for (lower, display) in &locked {
                    if !names.contains(lower) {
                        continue;
                    }
                    mark(
                        &mut artifacts,
                        lower,
                        "project",
                        &format!("project {root} has a skill with the packaged skill's name"),
                    );
                    if !artifacts
                        .iter()
                        .any(|item| item["id"] == format!("project:{lower}"))
                    {
                        artifacts.push(artifact(lower, "project"));
                    }
                    findings.push(ambient("AMBIENT_ARTIFACT", project_severity, display, "project",
                    &format!("project {root}/{display} has the packaged skill's name"),
                    "rename or remove the project skill, disable the package in a mode, or accept under --policy local"));
                }
            }
            Err(error) => {
                findings.push(finding(
                    "AMBIENT_SCAN_FAILED",
                    "error",
                    &error.to_string(),
                    "unknown",
                ));
                if !artifacts.is_empty() {
                    report.insert("artifacts".into(), artifacts.into());
                }
                return;
            }
        }
    }
    for (lower, display) in skills {
        if let Some(targets) = users.get(&lower) {
            let severity = if options.policy == "ci" || options.strict {
                "violation"
            } else {
                "warning"
            };
            if !options.target.is_empty() {
                mark(
                    &mut artifacts,
                    &lower,
                    "user",
                    "user skill wins over packaged skill",
                );
            }
            for target in targets {
                let mut item = ambient(
                    "CONFIG_SHADOWED",
                    severity,
                    &display,
                    "user",
                    &format!("user skill {display:?} overrides the packaged skill for {target}"),
                    "rename/remove the user skill, or accept under --policy local without --strict-external",
                );
                item["target"] = (*target).into();
                findings.push(item);
            }
        }
        if project.contains(&lower) {
            mark(
                &mut artifacts,
                &lower,
                "project",
                "project .claude/skills wins over packaged skill",
            );
            findings.push(ambient("AMBIENT_ARTIFACT", project_severity, &display, "project",
                &format!("project .claude/skills/{display} shadows the packaged skill"),
                "remove the project skill, disable the package in a mode, or accept under --policy local"));
        }
    }
    if !artifacts.is_empty() {
        report.insert("artifacts".into(), artifacts.into());
    }
}

fn names(root: &Path, require_marker: bool, strict: bool) -> io::Result<BTreeSet<String>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error),
    };
    let mut names = BTreeSet::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if require_marker {
            match fs::metadata(entry.path().join("SKILL.md")) {
                Ok(info) if info.is_file() => (),
                Err(error) if strict && error.kind() != io::ErrorKind::NotFound => {
                    return Err(error);
                }
                _ => continue,
            }
        }
        names.insert(entry.file_name().to_string_lossy().to_lowercase());
    }
    Ok(names)
}

fn mark(artifacts: &mut [Value], lower: &str, winner: &str, reason: &str) {
    for item in artifacts {
        if item["kind"] == "skill"
            && item["module"] != "user"
            && item["module"] != "project"
            && item["name"]
                .as_str()
                .is_some_and(|name| name.to_lowercase() == lower)
        {
            item["winner"] = winner.into();
            item["omitted"] = true.into();
            item["reason"] = reason.into();
            item["evidence"] = "generated".into();
        }
    }
}

fn artifact(name: &str, winner: &str) -> Value {
    json!({"id": format!("{winner}:{name}"), "name": name, "kind": "skill", "module": winner, "winner": winner, "evidence": "generated"})
}

fn ambient(
    code: &str,
    severity: &str,
    name: &str,
    winner: &str,
    message: &str,
    remedy: &str,
) -> Value {
    let mut item = finding(code, severity, message, "generated");
    item["source"] = name.into();
    item["winner"] = winner.into();
    item["remedy"] = remedy.into();
    item
}
