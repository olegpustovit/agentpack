use super::Probe;
use regex_lite::Regex;
use serde_json::Value;
use std::{collections::{BTreeMap, BTreeSet}, fs, path::Path};

const CONTROLLED: &str = "controlled_projection";
const SESSION: &str = "workspace_session";

pub(super) fn observe(probe: &mut Probe<'_>, source: &Path, plan: &Value) -> Result<(), String> {
    let home = probe.diagnostic_home.join("home");
    super::private_directory(&home)?;
    probe.config_home = Some(("CODEX_HOME", home.clone()));
    probe.receipt["effects"]["write_scope"] =
        "native_runtime_unmeasured; receipt_in_managed_storage".into();
    probe.coverage(
        CONTROLLED,
        "skill",
        "none",
        "this Codex version has no validated non-model skill catalog probe",
    );
    let version = probe.command(&["--version"], 15)?;
    let version_evidence = probe.evidence("version", &version)?;
    probe.receipt["termination"]["native_exit_code"] = version.exit_code.into();
    let text = version.stdout.trim();
    let parser = Regex::new(r"^(?:codex-cli )?[0-9]+\.[0-9]+\.[0-9]+$").unwrap();
    if !version.succeeded() || !parser.is_match(text) {
        let error = if version.succeeded() {
            "Codex version probe returned an unexpected version format".into()
        } else {
            version.failure(15)
        };
        probe.receipt["overall_status"] = "error".into();
        probe.receipt["termination"]["status"] = "failed".into();
        probe.finding(
            "PROBE_FAILED",
            "error",
            &error,
            "unknown",
            "install codex or set CODEX_PATH",
        );
        return Ok(());
    }
    probe.receipt["target"]["native_version"] = text.into();
    probe.property(
        CONTROLLED,
        "runtime",
        "",
        "native_version",
        text.into(),
        "codex --version",
        &version_evidence,
    );
    let version = text.strip_prefix("codex-cli ").unwrap_or(text);
    if version
        .strip_prefix("0.159.")
        .and_then(|patch| patch.parse::<u32>().ok())
        .is_none_or(|patch| patch < 2)
    {
        probe.finding(
            "OBSERVATION_UNAVAILABLE",
            "warning",
            "this native version has no validated configuration discovery parser",
            "unknown",
            "use generated-configuration contracts, or narrow required evidence below observed",
        );
        probe.receipt["overall_status"] = "unknown".into();
        return Ok(());
    }
    crate::launch::copy_seed(source, &home, &["skills".into()])?;
    super::write_new(
        &home.join("config.toml"),
        b"cli_auth_credentials_store = \"file\"\ncloud_skill_enabled = false\n",
    )?;
    let sqlite_home = format!(
        "sqlite_home={}",
        toml_edit::Value::from(home.to_str().ok_or("non-UTF-8 Codex diagnostic home")?)
    );
    let prompt = probe.command(
        &[
            "--no-daemon",
            "-c",
            "cli_auth_credentials_store=\"file\"",
            "-c",
            "cloud_skill_enabled=false",
            "-c",
            &sqlite_home,
            "debug",
            "prompt-input",
        ],
        30,
    )?;
    let evidence = probe.evidence("prompt-input", &prompt)?;
    probe.receipt["termination"]["native_exit_code"] = prompt.exit_code.into();
    let result = if prompt.succeeded() {
        prompt_skills(&prompt.stdout)
    } else {
        Err(prompt.failure(30))
    };
    let skills = match result {
        Ok(skills) => skills,
        Err(error) => {
            probe.receipt["termination"]["status"] = "failed".into();
            let (status, code) = if prompt.succeeded() {
                ("unknown", "OBSERVATION_PARTIAL")
            } else {
                ("error", "PROBE_FAILED")
            };
            probe.receipt["overall_status"] = status.into();
            probe.finding(
                code,
                "warning",
                &error,
                "unknown",
                "verify static diagnostic inputs and the validated native CLI version",
            );
            return Ok(());
        }
    };
    probe.receipt["coverage"] = serde_json::json!([]);
    probe.coverage(CONTROLLED, "skill", "partial", "positive names in native prompt input from copied static skills only; excludes user config, auth/history/hooks and cloud skills; no absence or model use proof");
    probe.coverage(SESSION, "skill", "partial", "prompt input built in the checkout with the staged skills and an empty user home; user-level and cloud skills excluded");
    let converted = ["command", "agent"].map(|category| {
        let names = plan["artifacts"].as_array().into_iter().flatten()
            .filter(|item| !matches!(item["module"].as_str(), Some("user" | "project")))
            .filter(|item| item["kind"] == category || item["kind"] == "skill" && item["properties"]["source_kind"] == category)
            .filter_map(|item| item["name"].as_str())
            .collect::<BTreeSet<_>>();
        (category, names)
    });
    let managed = fs::canonicalize(home.join("skills")).ok();
    let mut tallies = BTreeMap::<_, (usize, bool)>::new();
    let mut order = Vec::new();
    for (name, root) in skills {
        let tally = tallies.entry(name.clone()).or_default();
        if tally.0 == 0 {
            order.push(name);
        }
        tally.0 += 1;
        tally.1 |= managed.is_some() && fs::canonicalize(root).ok() == managed;
    }
    let [_, commands, agents] = super::packaged_names(plan);
    let converted = [("command", &commands), ("agent", &agents)];
    for name in order {
        let id = format!("skills/{name}");
        probe.property(
            CONTROLLED,
            "skill",
            &id,
            "presence",
            true.into(),
            "native_catalog",
            &evidence,
        );
        let (count, managed) = tallies[&name];
        if managed {
            let winner = if count > 1 { "ambiguous" } else { "package" };
            for category in std::iter::once("skill").chain(converted.iter()
                .filter(|(_, names)| names.contains(name.as_str())).map(|(category, _)| *category)) {
                probe.property(SESSION, category, &id, "presence", true.into(), "native_catalog", &evidence);
                probe.property(SESSION, category, &id, "winner", winner.into(), "native_catalog", &evidence);
            }
        }
    }
    for (category, names) in converted {
        if !names.is_empty() {
            probe.coverage(SESSION, category, "partial", "rendered as skills for Codex and observed in the skill listing of the prompt input");
        }
    }
    probe.receipt["overall_status"] = "ready_with_warnings".into();
    Ok(())
}

fn prompt_skills(text: &str) -> Result<Vec<(String, String)>, String> {
    let messages = serde_json::from_str::<Vec<Value>>(text)
        .map_err(|_| "native prompt input JSON is malformed")?;
    let mut sections = messages
        .iter()
        .filter(|message| message["type"] == "message" && message["role"] == "developer")
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|content| content["type"] == "input_text")
        .filter_map(|content| {
            content["text"]
                .as_str()
                .filter(|text| text.starts_with("<skills_instructions>\n"))
        });
    let inventory = sections
        .next()
        .filter(|text| {
            text.ends_with("</skills_instructions>") && text.contains("### Available skills\n")
        })
        .ok_or("native skills instruction inventory is incomplete")?;
    if sections.next().is_some() {
        return Err("multiple native skills instruction inventories".into());
    }
    let roots = Regex::new(r"(?m)^- \x60(r[0-9]+)\x60 = \x60([^\x60\n]+)\x60$").unwrap();
    let roots: BTreeMap<_, _> = roots
        .captures_iter(inventory)
        .map(|hit| (hit.get(1).unwrap().as_str(), hit.get(2).unwrap().as_str()))
        .collect();
    let skills =
        Regex::new(r"(?m)^- ([A-Za-z0-9_.-]+): [^\n]*\(file: (r[0-9]+)/[^\n]+/SKILL\.md\)$")
            .unwrap();
    let skills = skills
        .captures_iter(inventory)
        .map(|hit| {
            (
                hit[1].to_owned(),
                roots.get(&hit[2]).copied().unwrap_or_default().into(),
            )
        })
        .collect::<Vec<_>>();
    if skills.is_empty() {
        return Err(
            "native positive skill discovery is unavailable; absence is not confirmed".into(),
        );
    }
    Ok(skills)
}
