use super::{Output, Probe};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

const SAMPLES: usize = 60;
const SCOPE: &str = "workspace_session";
const REMEDY: &str = "install the validated OpenCode version or set OPENCODE_PATH";

pub(super) fn observe(probe: &mut Probe<'_>, config: &Path, plan: &Value) -> Result<(), String> {
    observe_with(probe, config, plan, |probe, args, timeout| {
        probe.command(args, timeout)
    })
}

fn observe_with(
    probe: &mut Probe<'_>,
    config: &Path,
    plan: &Value,
    mut command: impl FnMut(&Probe<'_>, &[&str], u64) -> Result<Output, String>,
) -> Result<(), String> {
    probe.config_home = Some(("OPENCODE_CONFIG_DIR", config.to_owned()));
    let version = command(probe, &["--version"], 20)?;
    let evidence = probe.evidence("version", &version)?;
    probe.receipt["termination"]["native_exit_code"] = version.exit_code.into();
    let text = version.stdout.trim();
    let fields = text.split('.').collect::<Vec<_>>();
    if !version.succeeded()
        || fields.len() != 3
        || fields
            .iter()
            .any(|field| field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()))
    {
        stop(
            probe,
            "error",
            "PROBE_FAILED",
            "OpenCode version probe failed or returned an unexpected format",
        );
        return Ok(());
    }
    probe.receipt["target"]["native_version"] = text.into();
    probe.property(
        SCOPE,
        "runtime",
        "",
        "native_version",
        text.into(),
        "opencode --version",
        &evidence,
    );
    if text
        .strip_prefix("1.17.")
        .and_then(|patch| patch.parse::<u32>().ok())
        .is_none_or(|patch| patch < 11)
    {
        probe.coverage(
            SCOPE,
            "skill",
            "none",
            "native version is outside validated parser coverage",
        );
        stop(
            probe,
            "unknown",
            "OBSERVATION_UNAVAILABLE",
            &format!("OpenCode native version is not validated: {text}"),
        );
        return Ok(());
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Skill {
        name: String,
        location: PathBuf,
    }
    let stage = fs::canonicalize(config).ok();
    let mut tallies = BTreeMap::<String, (usize, usize)>::new();
    let mut summary = String::new();
    let start = Instant::now();
    for run in 0..SAMPLES {
        let output = command(probe, &["debug", "skill", "--pure"], 60)?;
        probe.receipt["termination"]["native_exit_code"] = output.exit_code.into();
        if !output.succeeded() {
            stop(probe, "error", "PROBE_FAILED", &output.failure(60));
            return Ok(());
        }
        let Ok(listing) = serde_json::from_str::<Vec<Skill>>(&output.stdout) else {
            stop(
                probe,
                "unknown",
                "OBSERVATION_PARTIAL",
                "native skill list is missing or malformed",
            );
            return Ok(());
        };
        let mut seen = BTreeSet::new();
        for skill in listing {
            if skill.name.is_empty()
                || skill.location.as_os_str().is_empty()
                || !seen.insert(skill.name.clone())
            {
                stop(
                    probe,
                    "unknown",
                    "OBSERVATION_PARTIAL",
                    "native skill list has an empty or duplicate entry",
                );
                return Ok(());
            }
            let distance = fs::canonicalize(&skill.location).ok().zip(stage.as_deref());
            let tally = tallies.entry(skill.name.clone()).or_default();
            if distance.is_some_and(|(path, root)| path.starts_with(root) && path != root) {
                tally.0 += 1;
            } else {
                tally.1 += 1;
            }
            use std::fmt::Write;
            writeln!(
                summary,
                "{run}\t{}\t{}",
                skill.name,
                skill.location.display()
            )
            .unwrap();
            if summary.len() > super::CAPTURE_STDOUT {
                return Err("probe evidence exceeds capture limit".into());
            }
        }
    }
    let evidence = probe.evidence(
        "debug-skill-runs",
        &Output {
            stdout: summary,
            duration: start.elapsed().as_nanos().try_into().unwrap_or(u64::MAX),
            ..Default::default()
        },
    )?;
    probe.coverage(SCOPE, "skill", "partial", &format!("{SAMPLES} listings in the checkout with the staged configuration and an empty user home; user-level skills excluded; a rarer instability can be missed"));
    let mut seen = BTreeSet::new();
    for artifact in plan["artifacts"].as_array().into_iter().flatten() {
        if artifact["kind"] != "skill"
            || matches!(artifact["module"].as_str(), Some("user" | "project"))
        {
            continue;
        }
        let Some(name) = artifact["name"].as_str().filter(|name| seen.insert(*name)) else {
            continue;
        };
        let id = format!("skills/{name}");
        let (package, ambient) = tallies.get(name).copied().unwrap_or_default();
        probe.property(
            SCOPE,
            "skill",
            &id,
            "presence",
            (package != 0).into(),
            "native_catalog",
            &evidence,
        );
        let winner = match (package, ambient) {
            (SAMPLES, 0) => "package",
            (0, SAMPLES) => "ambient",
            (0, 0) => continue,
            _ => "unstable",
        };
        probe.property(
            SCOPE,
            "skill",
            &id,
            "winner",
            winner.into(),
            "native_catalog",
            &evidence,
        );
    }
    probe.receipt["overall_status"] = "ready_with_warnings".into();
    Ok(())
}

fn stop(probe: &mut Probe<'_>, status: &str, code: &str, message: &str) {
    probe.receipt["overall_status"] = status.into();
    if status == "error" {
        probe.receipt["termination"]["status"] = "failed".into();
    }
    probe.finding(code, "warning", message, "unknown", REMEDY);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn recorded_launch_opencode_probe() {
        let started = Instant::now();
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let evidence = root.join("evidence");
        fs::create_dir(&evidence).unwrap();
        let skill = root.join("skills/fixture/SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(&skill, "Fixture skill").unwrap();
        let listing = json!([{"name": "fixture", "location": skill}]).to_string();
        let mut probe = Probe {
            executable: root,
            workspace: root,
            diagnostic_home: root,
            evidence,
            config_home: None,
            receipt: json!({
                "termination": {}, "target": {}, "properties": [],
                "coverage": [], "findings": [], "diagnostic_refs": [],
            }),
        };
        let plan =
            json!({"artifacts": [{"kind": "skill", "module": "local/fixture", "name": "fixture"}]});
        let mut samples = 0;
        observe_with(&mut probe, root, &plan, |probe, args, _| {
            assert_eq!(probe.config_home.as_ref().unwrap().1, root);
            let stdout = match args {
                ["--version"] => "1.17.11".into(),
                ["debug", "skill", "--pure"] => {
                    samples += 1;
                    listing.clone()
                }
                _ => panic!("unexpected probe command {args:?}"),
            };
            Ok(Output {
                stdout,
                ..Output::default()
            })
        })
        .unwrap();
        assert_eq!(samples, SAMPLES);
        let observed = probe.receipt["properties"].as_array_mut().unwrap();
        for property in observed.iter_mut() {
            let fields = property.as_object_mut().unwrap();
            fields.remove("evidence_digest");
            fields.remove("evidence_ref");
        }
        let want: Vec<Value> = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/parity/TestRustCLIGoParity/opencode_native_inputs/native_probe/properties.json",
        )))
        .unwrap();
        assert_eq!(*observed, want);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
