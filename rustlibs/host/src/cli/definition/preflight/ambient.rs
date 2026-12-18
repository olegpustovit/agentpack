use super::{Options, finding, remedy};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::{Path, PathBuf}};

pub(super) fn append(report: &mut Value, workspace: &Path, options: Options<'_>) {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    let mut artifacts = match report["artifacts"].take() {
        Value::Array(artifacts) => artifacts,
        _ => Vec::new(),
    };
    let findings = report["findings"].as_array_mut().unwrap();
    let first = findings.len();
    let selected = |target| options.target.is_empty() || options.target == target;
    let ci = options.policy == "ci";
    let warning = if ci { "violation" } else { "warning" };
    let pack: BTreeMap<_, _> = artifacts.iter().filter(|item| item["kind"] == "skill" && item["omitted"] != true)
        .filter_map(|item| item["name"].as_str().map(|name| (name.to_lowercase(), name.to_owned())))
        .collect();
    let mut users = BTreeMap::<String, Vec<&str>>::new();
    let result = (|| -> Result<(), (String, &str, &str)> {
        for (target, roots) in [("claude", &[".claude/skills"][..]), ("grok", &[".claude/skills", ".grok/skills"][..])] {
            if !selected(target) {
                continue;
            }
            for root in roots {
                for name in super::package::skill_names(&home.join(root), false).map_err(|error| (error, target, "warning"))? {
                    let targets = users.entry(name).or_default();
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
            }
        }
        let project = if selected("claude") {
            super::package::skill_names(&workspace.join(".claude/skills"), true).map_err(|error| (error, "", "error"))?
        } else {
            Default::default()
        };
        for (names, winner) in [(users.keys().map(String::as_str).collect::<Vec<_>>(), "user"), (project.iter().map(String::as_str).collect(), "project")] {
            for name in names {
                add_ambient(&mut artifacts, name, winner);
                if !pack.contains_key(name) {
                    let mut item = finding("AMBIENT_ARTIFACT", if ci { "violation" } else { "info" }, "undeclared skill exists in a native discovery root", "generated");
                    item["source"] = name.into();
                    item["winner"] = winner.into();
                    remedy(&mut item, "use a controlled home/workspace for CI or narrow the policy to local");
                    findings.push(item);
                }
            }
        }
        let locked: BTreeMap<_, _> = artifacts.iter().filter(|item| {
            item["kind"] == "skill" && item["module"] != ".agents"
                && (item["omitted"] != true || item["reason"].as_str().is_some_and(|reason| reason.starts_with("overridden by .agents:")))
        }).filter_map(|item| item["name"].as_str().map(|name| (name.to_lowercase(), name.to_owned()))).collect();
        for (target, root) in [("", ".agents/skills"), ("codex", ".codex/skills"), ("opencode", ".opencode/skills")] {
            if !target.is_empty() && !selected(target) {
                continue;
            }
            let names = super::package::skill_names(&workspace.join(root), true).map_err(|error| (error, "", "error"))?;
            for (name, display) in &locked {
                if !names.contains(name) {
                    continue;
                }
                mark_winner(&mut artifacts, name, "project", &format!("project {root} has a skill with the packaged skill's name"));
                if !artifacts.iter().any(|item| item["kind"] == "skill" && item["module"] == "project" && item["name"] == *name) {
                    add_ambient(&mut artifacts, name, "project");
                }
                let mut item = finding("AMBIENT_ARTIFACT", warning, &format!("project {root}/{display} has the packaged skill's name"), "generated");
                item["source"] = display.clone().into();
                item["winner"] = "project".into();
                remedy(&mut item, "rename or remove the project skill, disable the package in a mode, or accept under --policy local");
                findings.push(item);
            }
        }
        for (name, display) in &pack {
            if let Some(targets) = users.get(name) {
                if !options.target.is_empty() {
                    mark_winner(&mut artifacts, name, "user", "user skill wins over packaged skill");
                }
                for target in targets {
                    let mut item = finding("CONFIG_SHADOWED", if options.strict { "violation" } else { warning }, &format!("user skill {display:?} overrides the packaged skill for {target}"), "generated");
                    item["source"] = display.clone().into();
                    item["winner"] = "user".into();
                    item["target"] = (*target).into();
                    remedy(&mut item, "rename/remove the user skill, or accept under --policy local without --strict-external");
                    findings.push(item);
                }
            }
            if project.contains(name) {
                mark_winner(&mut artifacts, name, "project", "project .claude/skills wins over packaged skill");
                let mut item = finding("AMBIENT_ARTIFACT", warning, &format!("project .claude/skills/{display} shadows the packaged skill"), "generated");
                item["source"] = display.clone().into();
                item["winner"] = "project".into();
                remedy(&mut item, "remove the project skill, disable the package in a mode, or accept under --policy local");
                findings.push(item);
            }
        }
        Ok(())
    })();
    if let Err((error, target, severity)) = result {
        let mut item = finding("AMBIENT_SCAN_FAILED", severity, &error, "unknown");
        if !target.is_empty() {
            item["target"] = target.into();
            remedy(&mut item, "fix permissions on the target's native user skill directories");
        }
        findings.push(item);
    }
    for item in &mut findings[first..] {
        if let Some(source) = item["source"].as_str() {
            let mut candidates = artifacts.iter().filter(|artifact| artifact["id"] == source || artifact["name"] == source);
            if let Some(artifact) = candidates.next().filter(|_| candidates.next().is_none()) {
                item["artifact_id"] = artifact["id"].clone();
            }
        }
        if item["code"] == "CONFIG_SHADOWED" {
            let omitted = item["artifact_id"].as_str().is_some_and(|id| {
                artifacts.iter().any(|artifact| artifact["id"] == id && artifact["omitted"] == true)
            });
            item["property"] = "winner".into();
            item["consequence"] = if omitted {
                "Agentpack omitted the packaged output because an ambient artifact wins for this target."
            } else {
                "An ambient artifact shares this name; native precedence is not established."
            }.into();
        }
    }
    if !artifacts.is_empty() {
        report["artifacts"] = artifacts.into();
    }
}

fn add_ambient(artifacts: &mut Vec<Value>, name: &str, winner: &str) {
    artifacts.push(json!({"id":format!("{winner}:{name}"),"kind":"skill","name":name,"winner":winner,"module":winner,"evidence":"generated"}));
}

fn mark_winner(artifacts: &mut [Value], name: &str, winner: &str, reason: &str) {
    for artifact in artifacts {
        if artifact["kind"] == "skill" && !matches!(artifact["module"].as_str(), Some("user" | "project"))
            && artifact["name"].as_str().is_some_and(|value| value.to_lowercase() == name)
        {
            artifact["winner"] = winner.into();
            artifact["omitted"] = true.into();
            artifact["reason"] = reason.into();
            artifact["evidence"] = "generated".into();
        }
    }
}
