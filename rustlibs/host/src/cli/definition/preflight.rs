use super::{
    base, decode_manifest, fs, home, io_detail, libraries, lock, no_args, package, read,
    state_dir, Failure, Invocation, Roots, LOCK, MANIFEST,
};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::Digest;
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

mod ambient;
mod contract;
mod freshness;
#[cfg(unix)]
mod probe;
mod source;

#[derive(Serialize)]
struct Target<'a> {
    adapter: &'a str,
}

#[derive(Serialize)]
struct Finding<'a> {
    code: &'a str,
    severity: &'a str,
    message: &'a str,
    evidence: &'a str,
}

#[derive(Serialize)]
struct ErrorReport<'a> {
    schema_version: u32,
    phase: &'a str,
    definition_root: &'a std::path::Path,
    workspace_root: &'a std::path::Path,
    mode: &'a str,
    policy: &'a str,
    strict_external: bool,
    expected_target: Target<'a>,
    skills: u32,
    plugins: u32,
    shadowed: u32,
    findings: [Finding<'a>; 1],
    overall_status: &'a str,
    ok: bool,
}

pub(super) fn run(inv: &Invocation, args: &[&str], roots: &Roots) -> Result<(), Failure> {
    let probe = inv.command.path == "probe";
    let report = inputs(inv, args, probe).and_then(|options| {
        inspect(inv, roots, options)
            .map(|(report, complete)| (options, report, complete))
            .map_err(|error| if probe { Failure::command(5, error.message) } else { error })
    });
    let report = match report {
        Ok((options, report, complete)) if probe => return run_probe(inv, roots, options, &report, complete),
        Ok((_, report, _)) => return conclude(inv, &report),
        Err(failure) => failure,
    };
    if !probe && inv.flag("json") == "true" {
        let report = ErrorReport {
            schema_version: 1,
            phase: "preflight",
            definition_root: &roots.definition,
            workspace_root: &roots.workspace,
            mode: inv.global("mode"),
            policy: "",
            strict_external: false,
            expected_target: Target { adapter: "" },
            skills: 0,
            plugins: 0,
            shadowed: 0,
            findings: [Finding {
                code: "PREFLIGHT_ERROR",
                severity: "error",
                message: &report.message,
                evidence: "unknown",
            }],
            overall_status: "error",
            ok: false,
        };
        write_report(&report)?;
    }
    Err(report)
}

#[derive(Clone, Copy)]
struct Options<'a> {
    policy: &'static str,
    target: &'a str,
    strict: bool,
}

fn inputs<'a>(inv: &'a Invocation, args: &[&str], probe: bool) -> Result<Options<'a>, Failure> {
    if !probe {
        no_args(args, 2)?;
    }
    let raw = inv.flag("policy");
    let policy = match raw.trim().to_ascii_lowercase().as_str() {
        "" | "local" | "inherit" => "local",
        "ci" | "controlled" => "ci",
        _ => {
            return Err(Failure::command(
                2,
                format!("unknown preflight policy {raw:?} (want local or ci)"),
            ));
        }
    };
    let agent = inv.flag("agent");
    let target = if agent.is_empty() {
        inv.flag("target")
    } else {
        agent
    };
    if probe {
        if target.is_empty() {
            return Err(Failure::command(
                2,
                "probe requires --agent claude|codex|opencode",
            ));
        }
        no_args(args, 2)?;
    }
    match target {
        "" | "claude" | "codex" | "opencode" => (),
        "cursor" | "grok" | "agy" | "omp" if !probe => (),
        "cursor" | "grok" | "agy" | "omp" => {
            return Err(Failure::command(
                2,
                format!("probe currently supports claude, codex and opencode only (got {target})"),
            ));
        }
        _ => {
            return Err(Failure::command(
                2,
                format!("unknown harness target {target:?}"),
            ));
        }
    }
    Ok(Options {
        policy,
        target,
        strict: inv.global("strict-external") == "true",
    })
}

fn inspect(inv: &Invocation, roots: &Roots, options: Options<'_>) -> Result<(Value, bool), Failure> {
    let operational = |error| Failure::command(5, error);
    let invalid = |error| Failure::command(2, error);
    let root = &roots.definition;
    let home = home().map_err(operational)?;
    let state = state_dir(&home, root);
    let mut journal = home
        .join("registry/transactions")
        .join(state.file_name().unwrap_or_default());
    journal.set_extension("json");
    match journal.symlink_metadata() {
        Ok(info) if info.is_file() && info.len() <= 64 << 20 => {
            if let Some(data) = read(&journal).map_err(operational)? {
                let record: Value = serde_json::from_str(&data).map_err(|_| {
                    operational(
                        "check interrupted library restore: parse interrupted restore journal"
                            .into(),
                    )
                })?;
                if record["artifact_operation"]
                    .as_str()
                    .is_some_and(|op| !op.is_empty())
                    || record["pack_fold"].is_null() && record["pack_eject"].is_null()
                {
                    return Err(operational("library restore was interrupted; run agentpack sync to recover the definition before preflight".into()));
                }
            }
        }
        Ok(_) => {
            return Err(operational(
                "check interrupted library restore: invalid restore journal".into(),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => {
            return Err(operational(format!(
                "check interrupted library restore: {}",
                io_detail(&error)
            )));
        }
    }

    let mut pm = libraries::load_pinned("pm")
        .and_then(|pm| pm.allocate())
        .map_err(operational)?;
    let manifest = read(&root.join(MANIFEST)).map_err(operational)?;
    let project = manifest
        .as_deref()
        .map(|text| decode_manifest(&mut pm, text, base(root)))
        .transpose()
        .map_err(invalid)?;
    let lock_path = root.join(LOCK);
    let lock_text = read(&lock_path).map_err(operational)?.ok_or_else(|| {
        operational(format!(
            "read lockfile {0}: open {0}: no such file or directory",
            lock_path.display()
        ))
    })?;
    let lock =
        lock::load_text(&mut pm, &lock_path, &lock_text).map_err(|error| invalid(error.message))?;
    let selected_mode = inv.global("mode");
    let mode = if selected_mode.is_empty() {
        "default"
    } else {
        selected_mode
    };
    if mode != "default"
        && project
            .as_ref()
            .and_then(|project| project["modes"].get(mode))
            .is_none()
    {
        return Err(invalid(format!("unknown mode: {mode}")));
    }
    if let Some(project) = &project {
        super::mode::validate_selectors(project, Some(&lock), &roots.workspace, &home, mode).map_err(invalid)?;
    }
    if manifest.is_none() {
        return Err(operational(format!(
            "identify source: open {}: no such file or directory",
            root.join(MANIFEST).display()
        )));
    }
    let contract_flag = inv.flag("contract");
    let path = if contract_flag.is_empty() {
        root.join("contract.json")
    } else {
        Path::new(contract_flag).to_owned()
    };
    let contract_text = read(&path).map_err(operational)?;
    if !contract_flag.is_empty() && contract_text.is_none() {
        return Err(operational(format!(
            "load contract: open {contract_flag}: no such file or directory"
        )));
    }
    let contract = contract_text.as_deref().map(contract::Contract::parse).transpose().map_err(|error| {
        let context = if contract_flag.is_empty() {
            "identify source: load contract for source identity"
        } else {
            "load contract"
        };
        invalid(format!("{context}: {error}"))
    })?;
    let embedded_contract = if contract_flag.is_empty() {
        None
    } else {
        read(&root.join("contract.json"))
            .map_err(operational)?
            .as_deref()
            .map(contract::Contract::parse)
            .transpose()
            .map_err(|error| invalid(format!("identify source: load contract for source identity: {error}")))?
    };
    let source_contract = if contract_flag.is_empty() { contract.as_ref() } else { embedded_contract.as_ref() };
    let source_id = source::digest(project.as_ref().unwrap(), &lock, source_contract)
        .map_err(operational)?;
    let mut findings = Vec::new();
    let workspace = &roots.workspace;
    let (materialize, action) = if root == workspace {
        (
            "run \x60agentpack sync\x60 to materialize current inputs before probing",
            &["sync"][..],
        )
    } else {
        (
            "run \x60agentpack env restore\x60 to publish the selected frozen environment before probing",
            &["env", "restore"][..],
        )
    };
    let staging = |code: &str, severity: &str, message: &str, evidence: &str| {
        let mut item = finding(code, severity, message, evidence);
        let mut argv = vec![
            "agentpack",
            "--definition-root",
            root.to_str().unwrap_or_default(),
            "--workspace",
            workspace.to_str().unwrap_or_default(),
            "--mode",
            mode,
        ];
        argv.extend_from_slice(action);
        item["remedy"] = json!(materialize);
        if inv.command.path == "preflight" {
            item["remediation"] = json!({"message": materialize, "argv": argv});
        }
        item
    };
    let cache_ready = match package::check_cache_integrity(&mut pm, &home, &lock) {
        Ok(()) => true,
        Err(issue) => {
            let mut item = finding("CACHE_INTEGRITY", "error", &issue, "");
            remedy(&mut item, "run \x60agentpack sync --repair\x60 (mutates cache) then re-run preflight");
            item["consequence"] = "The cached package does not match its recorded content digest.".into();
            item["property"] = "package_input".into();
            item["remediation"]["argv"] = json!(["agentpack", "--definition-root", root, "--workspace", workspace, "--mode", mode, "sync", "--repair"]);
            findings.push(item);
            false
        }
    };
    let notes = [
        Some("credentials, remote MCP services, npm/npx installs, and model answers stay outside the portable closure"),
        match options.target {
            "claude" => Some("Claude still reads real ~/.claude.json and ~/.claude/settings.json; agentpack only adds --plugin-dir/--settings"),
            "codex" => Some("Codex keeps native history/auth continuity under CODEX_HOME bridging"),
            "opencode" => Some("OpenCode keeps its native config root; agentpack composes pack assets with native config and plugins"),
            "cursor" => Some("Cursor fake HOME bridges user cli-config/mcp, seeds ~/.cursor/skills, and may write .cursor/agents in the workspace"),
            "grok" => Some("Grok reads real ~/.grok and ~/.claude in addition to GROK_HOME"),
            "agy" => Some("Antigravity leaves HOME untouched and writes a copy of the pack as a workspace plugin"),
            "omp" => Some("OMP uses an additive --plugin-dir and keeps native profile settings, credentials, sessions and project discovery"),
            _ => None,
        },
        (options.policy == "ci").then_some("CI policy treats undeclared inheritance as a violation"),
    ].into_iter().flatten().collect::<Vec<_>>();
    for note in &notes {
        findings.push(finding("INHERITANCE_BOUNDARY", "info", note, "declared"));
    }
    #[cfg(unix)]
    let (workspace_digest, inherited) = crate::pm::frozen::provenance::preflight_workspace(workspace, options.target).map_err(operational)?;
    #[cfg(unix)]
    for path in inherited {
        let mut item = match path.metadata() {
            Ok(info) if info.is_dir() || info.len() != 0 => {
                let severity = if options.policy == "ci" { "violation" } else { "warning" };
                let mut item = finding("INHERITED_CONFIG", severity, "native launch may read existing undeclared configuration", "generated");
                remedy(&mut item, "use a controlled account/configuration home for CI, or use policy local");
                item
            }
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => finding("AMBIENT_SCAN_FAILED", "error", "cannot inspect inherited configuration", "unknown"),
        };
        item["source"] = json!(path);
        findings.push(item);
    }
    let target = TARGETS.iter().find(|target| target.name == options.target);
    if options.strict {
        let mut item = finding(
            "STRICT_EXTERNAL",
            "info",
            "strict external mode refuses workspace overlay writes",
            "",
        );
        remedy(
            &mut item,
            "launch claude or opencode, or omit --strict-external for compatibility mode",
        );
        findings.push(item);
    }
    if let Some(target) = target {
        if let Some(relative) = target.overlay {
            let path = workspace.join(relative);
            let write = path.to_string_lossy();
            let mut item = if options.strict {
                let mut item = finding(
                    "WORKSPACE_WRITE_REQUIRED",
                    "violation",
                    &format!(
                        "{} requires a workspace write ({})",
                        target.name,
                        target
                            .capability
                            .split_once(": ")
                            .map_or("", |(_, note)| note)
                    ),
                    "",
                );
                item["winner"] = json!("workspace-write");
                remedy(
                    &mut item,
                    "choose claude/opencode, or run without --strict-external (compatibility mode)",
                );
                item
            } else {
                let mut item = finding(
                    "WORKSPACE_WRITE_PLANNED",
                    "warning",
                    "compatibility mode will write a workspace overlay",
                    "",
                );
                item["source"] = json!(write);
                remedy(
                    &mut item,
                    "add the path to .gitignore, or use --strict-external with claude/opencode",
                );
                item
            };
            item["target"] = json!(options.target);
            findings.push(item);
        }
    }
    for server in &lock.mcp_servers {
        let status = server["status"].as_str().unwrap_or_default();
        if matches!(status, "unpinned" | "unpinnable") {
            let name = server["name"].as_str().unwrap_or_default();
            let severity = if options.policy == "ci" {
                "violation"
            } else {
                "warning"
            };
            let mut item = finding(
                "MCP_UNPINNED",
                severity,
                &format!("MCP server {name} is {status}"),
                "",
            );
            item["source"] = json!(format!("mcp:{name}"));
            remedy(
                &mut item,
                "pin with \x60agentpack lock\x60, or accept explicitly under policy local",
            );
            findings.push(item);
        }
    }
    let mut expected_target = json!({"adapter": options.target});
    if let Some(target) = target {
        if let Some(capability) = match target.name {
            "claude" => Some("claude-probe-v4"),
            "codex" => Some("codex-probe-v4"),
            "opencode" => Some("opencode-probe-v1"),
            _ => None,
        } {
            expected_target["adapter_revision"] = json!(format!("{}-observe-2026-10", target.name));
            expected_target["capability_revision"] = json!(capability);
        }
        let mut item = match locate(target) {
            Ok(path) => {
                if let Ok(identity) = executable_identity(&path) {
                    expected_target["executable_identity"] = json!(identity);
                }
                let mut item = finding("BINARY_FOUND", "info", "native CLI located", "");
                item["source"] = json!(path);
                item
            }
            Err(error) => {
                let mut item = finding("BINARY_MISSING", "error", &error, "");
                remedy(
                    &mut item,
                    "install the native CLI or set the harness path env var",
                );
                item
            }
        };
        item["target"] = json!(target.name);
        findings.push(item);
    }
    let component = super::mode_component(mode);
    let stage = package::Staging::read(&state, &component);
    let identity = if options.target.is_empty() {
        Ok(None)
    } else {
        read(&state.join(format!("materialized-{component}-{}.json", options.target)))
    }
    .and_then(|record| match record {
        None => read(&state.join(format!("materialized-{component}.json")))
            .map(|record| record.map(|text| ("", text))),
        Some(text) => Ok(Some((options.target, text))),
    });
    match identity {
        Ok(None) => findings.push(staging(
            "STAGING_INPUTS_UNKNOWN",
            "warning",
            "no materialization input identity is recorded",
            "unknown",
        )),
        Err(error) => findings.push(staging("STAGING_UNREADABLE", "error", &error, "unknown")),
        Ok(Some((record_target, text))) => {
            let record = serde_json::from_str::<Value>(&text).ok();
            match record.as_ref().and_then(|record| record["digest"].as_str()) {
                None => findings.push(staging(
                    "STAGING_UNREADABLE",
                    "error",
                    "invalid staging materialization record",
                    "unknown",
                )),
                #[cfg(unix)]
                Some(recorded) => {
                    if let Ok(stage) = &stage {
                        let identity = if record_target.is_empty() {
                            crate::pm::frozen::provenance::full_materialization(
                                &home, &state, root, workspace, &stage.generation, mode,
                            ).map_err(str::to_owned)
                        } else {
                            crate::launch::config_inputs(workspace, record_target)
                                .and_then(|inputs| crate::pm::frozen::provenance::fingerprints_for(
                                    &home, &state, root, workspace, &stage.generation, mode, record_target, &inputs,
                                ).map(|(_, current)| current).map_err(str::to_owned))
                        };
                        match identity {
                            Ok(current) if current != recorded => findings.push(staging(
                                "STAGING_INPUTS_STALE",
                                "violation",
                                "staged configuration was built from different definition, mode, workspace, or inherited inputs",
                                "generated",
                            )),
                            Err(error) => findings.push(staging("STAGING_UNREADABLE", "error", &error, "unknown")),
                            _ => {}
                        }
                    }
                }
                #[cfg(not(unix))]
                _ => {
                    let _ = record_target;
                }
            }
        }
    }
    match stage.as_ref().map_err(Clone::clone).and_then(|stage| {
        package::staged_drift(&mut pm, stage, &state, workspace, mode, options.target)
    }) {
        Ok(None) => findings.push(staging(
            "STAGING_NOT_RECORDED",
            "warning",
            &format!("no staged record for mode {mode:?}"),
            "",
        )),
        Ok(Some(changes)) if !changes.is_empty() => {
            let mut item = staging(
                "STAGING_DRIFT",
                "error",
                &format!(
                    "{} staged file(s) differ from the last recorded sync",
                    changes.len()
                ),
                "",
            );
            item["source"] = json!(changes[..changes.len().min(5)].join("; "));
            if inv.command.path == "preflight" {
                item["property"] = json!("staged_content");
                item["consequence"] =
                    json!("Staged files differ from the last recorded materialization.");
            }
            findings.push(item);
        }
        Err(error) => findings.push(staging("STAGING_UNREADABLE", "error", &error, "")),
        _ => {}
    }
    let digest = |text: &str| format!("sha256:{}", super::hex(&super::Sha256::digest(text)));
    let mut report = json!({
        "schema_version": 1, "phase": "preflight", "definition_root": root, "workspace_root": workspace,
        "mode": mode, "policy": options.policy, "strict_external": options.strict,
        "expected_target": expected_target, "source_identity": source_id,
        "lock_digest": digest(&lock_text),
        "policy_digest": digest(&format!("policy={}
strict={}
{}", options.policy, options.strict, contract_text.as_deref().unwrap_or_default())),
        "skills": lock.packages.iter().filter(|pkg| pkg.kind == "skill").count(),
        "plugins": lock.packages.iter().filter(|pkg| pkg.kind == "plugin").count(),
        "shadowed": package::shadowed(&mut pm, &lock).map_err(operational)?,
        "inheritance": notes,
        "capabilities": TARGETS.iter().map(|target| (target.name, target.capability)).collect::<std::collections::BTreeMap<_, _>>(),
        "coverage": [{"category": "skill", "scope": "native_catalog", "completeness": "none", "reason": "pure preflight does not execute native CLI discovery"}],
        "findings": findings,
    });
    if let Ok(Some(binding)) = super::environment::binding(&home, workspace) {
        if !binding.name.is_empty() {
            report["environment"] = binding.name.into();
        }
    }
    if !options.target.is_empty() {
        report["target"] = json!(options.target);
        if let Some(path) = target.and_then(|target| target.overlay) {
            report["planned_writes"] = json!([workspace.join(path)]);
        }
    }
    #[cfg(unix)]
    let mut complete = false;
    #[cfg(not(unix))]
    let complete = false;
    #[cfg(unix)]
    let mut pure = false;
    #[cfg(not(unix))]
    let pure = false;
    #[cfg(unix)]
    if cache_ready {
        if let Some((artifacts, complete_inputs)) = crate::pm::frozen::planned_artifacts(
            &mut pm, root, workspace, mode, options.target, manifest.as_deref().unwrap().as_bytes(), lock_text.as_bytes(), &home,
        ).map_err(operational)? {
            complete = true;
            pure = complete_inputs;
            let count = |kind| artifacts.iter().filter(|item| item["kind"] == kind && item["omitted"] != true).count();
            report["skills"] = count("skill").into();
            report["plugins"] = count("plugin").into();
            if !artifacts.is_empty() {
                report["artifacts"] = artifacts.into();
            }
        }
    }
    if !cache_ready {
        let mut packages: Vec<_> = lock.packages.iter().collect();
        packages.sort_by_key(|pkg| (pkg.kind.as_str(), pkg.cache_key.as_str()));
        report["artifacts"] = packages.into_iter().map(|pkg| {
            let name = if pkg.kind == "plugin" {
                pkg.name.as_str()
            } else {
                Path::new(&pkg.path).file_name().and_then(|name| name.to_str()).unwrap_or(&pkg.repo)
            };
            json!({"id":pkg.module,"kind":pkg.kind,"name":name,"module":pkg.module,"winner":"package","evidence":"declared","omitted":true,"reason":"locked cache unavailable","properties":{"source_digest":pkg.content_hash}})
        }).collect::<Vec<_>>().into();
        report["skills"] = 0.into();
        report["plugins"] = 0.into();
    }
    #[cfg(unix)]
    if let Ok(stage) = &stage {
        let generation = freshness::identities(
            stage, roots, &state, mode, options.target, &source_id, manifest.as_deref().unwrap(), &workspace_digest,
        ).map_err(operational)?;
        report["workspace_digest"] = workspace_digest.into();
        report["generation_id"] = generation.into();
    }
    ambient::append(&mut report, workspace, options);
    if let Some(artifacts) = report["artifacts"].as_array() {
        let mut details = Vec::new();
        let severity = if options.policy == "ci" { "violation" } else { "warning" };
        for artifact in artifacts.iter().filter(|item| item["omitted"] != true) {
            if artifact["properties"]["scope_preserved"] == false {
                let mut item = finding("RULE_SCOPE_DEGRADED", severity, "scoped rule rendered as an unscoped skill; native glob enforcement is not preserved", "generated");
                item["source"] = artifact["id"].clone();
                item["target"] = artifact["properties"]["target"].as_str().unwrap_or(options.target).into();
                remedy(&mut item, "choose a native rule target, disable this rule in the selected mode, or explicitly accept conversion under policy local");
                details.push(item);
            }
        }
        report["findings"].as_array_mut().unwrap().extend(details);
    }
    if inv.command.path == "preflight" && !inv.flag("receipt").is_empty() {
        freshness::apply_receipt(&mut report, workspace, inv.flag("receipt"));
    }
    if let Some(contract) = contract {
        contract.apply(&mut report);
    }
    let verified_inputs = (pure || lock.packages.is_empty())
        && lock.mcp_servers.is_empty()
        && project.as_ref().is_some_and(|p| {
            p["mcp"].as_object().is_none_or(|settings| settings.is_empty())
                && (pure || super::document::table(&p["dependencies"]).next().is_none())
        })
        && workspace_artifacts_supported(workspace, options.target);
    let findings = report["findings"].as_array_mut().unwrap();
    let status = match overall_status(findings) {
        "ready" | "ready_with_warnings" if !verified_inputs => {
            // shortcut: report readiness once all effective artifact inputs can be verified.
            findings.push(finding("OBSERVATION_UNAVAILABLE", "violation", "effective artifact and materialization input verification is unavailable in this Rust host", "unknown"));
            "unknown"
        }
        status => status,
    };
    report["overall_status"] = status.into();
    report["ok"] = matches!(status, "ready" | "ready_with_warnings").into();
    Ok((report, complete))
}

fn remedy(item: &mut Value, message: &str) {
    item["remedy"] = json!(message);
    item["remediation"] = json!({"message": message});
}

fn finding(code: &str, severity: &str, message: &str, evidence: &str) -> Value {
    let mut item = json!({"code": code, "severity": severity, "message": message});
    if !evidence.is_empty() {
        item["evidence"] = json!(evidence);
    }
    item
}

fn run_probe(inv: &Invocation, roots: &Roots, options: Options<'_>, report: &Value, complete: bool) -> Result<(), Failure> {
    let findings = report["findings"].as_array().expect("preflight findings");
    if let Some(blocker) = findings.iter().find(|item| {
        item["severity"] == "error"
            || item["severity"] == "violation" && !matches!(item["code"].as_str(), Some("CONTRACT_MISMATCH" | "OBSERVATION_UNAVAILABLE"))
            || matches!(item["code"].as_str(), Some("STAGING_INPUTS_UNKNOWN" | "STAGING_NOT_RECORDED"))
    }) {
        if inv.flag("json") == "true" {
            write_report(report)?;
        }
        let code = blocker["code"].as_str().unwrap_or_default();
        return Err(Failure::command(5, format!("probe cannot observe current staging: {code}; restore/sync and resolve preflight findings first")));
    }
    #[cfg(unix)]
    if complete && matches!(options.target, "claude" | "codex" | "opencode") {
        return probe::observe(inv, roots, options, report);
    }
    let _ = (roots, options, complete);
    if inv.flag("json") == "true" {
        write_report(report)?;
    }
    Err(Failure::command(4, "probe observation unknown"))
}

fn workspace_artifacts_supported(workspace: &Path, target: &str) -> bool {
    let missing = |path: PathBuf| {
        path.symlink_metadata().is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    [".agents/hooks", ".agents/mcp.json", ".mcp.json"].into_iter().all(|rel| missing(workspace.join(rel)))
        && (matches!(target, "claude" | "codex") || missing(workspace.join(".agents")))
}

fn overall_status(findings: &[Value]) -> &'static str {
    if findings.iter().any(|item| item["severity"] == "error") {
        "error"
    } else if findings.iter().any(|item| item["severity"] == "violation" && item["evidence"] == "unknown") {
        "unknown"
    } else if findings.iter().any(|item| item["severity"] == "violation") {
        "violated"
    } else if findings.iter().any(|item| item["severity"] == "warning") {
        "ready_with_warnings"
    } else {
        "ready"
    }
}

fn conclude(inv: &Invocation, report: &Value) -> Result<(), Failure> {
    if inv.flag("json") == "true" {
        write_report(report)?;
    }
    let field = |key: &str| report[key].as_str().unwrap_or_default();
    if inv.flag("json") != "true" && inv.global("quiet") != "true" {
        println!(
            "preflight status={} mode={} policy={}",
            field("overall_status"),
            field("mode"),
            field("policy")
        );
        println!("definition\t{}\nworkspace\t{}", field("definition_root"), field("workspace_root"));
        for key in ["environment", "source_identity", "lock_digest"] {
            let value = field(key);
            if !value.is_empty() {
                println!("{key}\t{value}");
            }
        }
        if !field("target").is_empty() {
            println!("target	{}", field("target"));
        }
        println!(
            "packages	{} skill(s), {} plugin(s), {} shadowed",
            report["skills"], report["plugins"], report["shadowed"]
        );
        if report["strict_external"] == true {
            println!("strict_external	true");
        }
        for path in super::document::strings(&report["planned_writes"]) {
            println!("planned_write\t{path}");
        }
        for item in report["findings"].as_array().into_iter().flatten() {
            let field = |key: &str| item[key].as_str().unwrap_or_default();
            print!(
                "{}	{}	{}",
                field("severity"),
                field("code"),
                field("message")
            );
            for key in ["source", "target", "evidence", "remedy"] {
                if !field(key).is_empty() {
                    print!("	{key}={}", field(key));
                }
            }
            println!();
        }
    }
    match field("overall_status") {
        "ready" | "ready_with_warnings" => Ok(()),
        "violated" => Err(Failure::command(3, "preflight violated policy")),
        "unknown" => Err(Failure::command(4, "preflight required observation unknown")),
        "error" => Err(Failure::command(5, "preflight operational failure")),
        _ => Err(Failure::command(1, "preflight failed")),
    }
}

fn write_report(report: &impl Serialize) -> Result<(), Failure> {
    write!(
        io::stdout().lock(),
        "{}",
        super::receipts::json_text(report, false)?
    )
    .map_err(|error| Failure::command(1, format!("write JSON: {}", io_detail(&error))))
}

struct Harness {
    name: &'static str,
    program: &'static str,
    override_var: &'static str,
    capability: &'static str,
    overlay: Option<&'static str>,
}

const TARGETS: &[Harness] = &[
    Harness {
        name: "claude",
        program: "claude",
        override_var: "CLAUDE_CODE_PATH",
        capability: "external: uses --plugin-dir and --settings; no workspace overlay",
        overlay: None,
    },
    Harness {
        name: "codex",
        program: "codex",
        override_var: "CODEX_PATH",
        capability: "external-home: uses CODEX_HOME; native project instructions may still apply",
        overlay: None,
    },
    Harness {
        name: "opencode",
        program: "opencode",
        override_var: "OPENCODE_PATH",
        capability: "external: uses OPENCODE_CONFIG_DIR; no workspace overlay",
        overlay: None,
    },
    Harness {
        name: "grok",
        program: "grok",
        override_var: "GROK_PATH",
        capability: "external-home: uses GROK_HOME; also reads real ~/.claude and ~/.grok",
        overlay: None,
    },
    Harness {
        name: "cursor",
        program: "cursor-agent",
        override_var: "CURSOR_AGENT_PATH",
        capability: "workspace-write: writes .cursor/agents when agent artifacts exist",
        overlay: Some(".cursor/agents"),
    },
    Harness {
        name: "agy",
        program: "agy",
        override_var: "AGY_PATH",
        capability: "workspace-write: writes .agents/plugins/agentpack-bundle",
        overlay: Some(".agents/plugins/agentpack-bundle"),
    },
    Harness {
        name: "omp",
        program: "omp",
        override_var: "OMP_PATH",
        capability:
            "external: uses --plugin-dir; native profile, settings and credentials remain in place",
        overlay: None,
    },
];

fn locate(target: &Harness) -> Result<PathBuf, String> {
    crate::launch::resolve_binary(target.override_var, target.program)
}

fn executable_identity(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("identity input must be a regular file"));
    }
    let mut hash = super::Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("sha256:{}", super::hex(&hash.finalize())))
}
