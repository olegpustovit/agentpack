use super::{
    base, decode_manifest, fs, home, io_detail, libraries, lock, no_args, package, read,
    state_dir, Failure, Invocation, Roots, LOCK, MANIFEST,
};
use crate::launch::registry::{by_target, HARNESSES};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::Digest;
use std::{
    io::{self, Read, Write},
    path::Path,
};

#[cfg(any(unix, windows))]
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
    let _ignore = (inv.global("strict-external") == "true").then(crate::launch::global::ignore);
    let report = inputs(inv, args, probe).and_then(|options| {
        inspect(roots, options)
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
    mode: &'a str,
    strict: bool,
    probe: bool,
    contract: &'a str,
    receipt: &'a str,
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
    if !target.is_empty() {
        let harness = by_target(target).ok_or_else(|| {
            Failure::command(2, format!("unknown harness target {target:?}"))
        })?;
        if probe && harness.probe_revision.is_none() {
            return Err(Failure::command(
                2,
                format!("probe currently supports claude, codex and opencode only (got {target})"),
            ));
        }
    }
    Ok(Options {
        policy,
        target,
        mode: inv.global("mode"),
        strict: inv.global("strict-external") == "true",
        probe,
        contract: inv.flag("contract"),
        receipt: inv.flag("receipt"),
    })
}

fn inspect(roots: &Roots, options: Options<'_>) -> Result<(Value, bool), Failure> {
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
    let mode = if options.mode.is_empty() {
        "default"
    } else {
        options.mode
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
    #[cfg(target_os = "linux")]
    let _publication = if mode == "default" {
        crate::pm::frozen::lock_preflight_publication(&state).map_err(operational)?
    } else {
        None
    };
    let contract_flag = options.contract;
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
        if !options.probe {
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
    let target = by_target(options.target);
    let notes = [
        Some("credentials, remote MCP services, npm/npx installs, and model answers stay outside the portable closure"),
        target.map(|target| target.inheritance),
        (options.policy == "ci").then_some("CI policy treats undeclared inheritance as a violation"),
    ].into_iter().flatten().collect::<Vec<_>>();
    for note in &notes {
        findings.push(finding("INHERITANCE_BOUNDARY", "info", note, "declared"));
    }
    #[cfg(any(unix, windows))]
    let inherited = crate::pm::frozen::provenance::preflight_inherited(workspace, options.target)
        .map_err(operational)?;
    #[cfg(any(unix, windows))]
    ambient::append_inheritance(&mut findings, &inherited, options.policy);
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
                        target.target(),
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
    for (name, server) in super::document::table(&project.as_ref().unwrap()["mcp"]["servers"]) {
        for (key, _) in super::document::table(&server["env"]) {
            let upper = key.to_uppercase();
            if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|kind| upper.contains(kind))
                && std::env::var_os(key).is_none_or(|value| value.is_empty())
            {
                let mut item = finding("SECRET_NAME_MISSING", "warning", &format!(
                    "required environment variable {key} is unset (value not reported)"
                ), "");
                item["source"] = json!(format!("mcp:{name}"));
                remedy(&mut item, &format!("export {key} in the process environment before launch"));
                findings.push(item);
            }
        }
    }
    let mut expected_target = json!({"adapter": options.target});
    if let Some(target) = target {
        if let Some(capability) = target.probe_revision {
            expected_target["adapter_revision"] = json!(format!("{}-observe-2026-10", target.target()));
            expected_target["capability_revision"] = json!(capability);
        }
        let mut item = match target.executable() {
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
        item["target"] = json!(target.target());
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
                #[cfg(any(unix, windows))]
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
                #[cfg(not(any(unix, windows)))]
                _ => {
                    let _ = record_target;
                }
            }
        }
    }
    match stage.as_ref().map_err(Clone::clone).and_then(|stage| {
        package::staged_drift(&mut pm, stage, &state, root, mode, options.target, true)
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
            if !options.probe {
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
        "capabilities": HARNESSES.iter().map(|target| (target.target(), target.capability)).collect::<std::collections::BTreeMap<_, _>>(),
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
    #[cfg(any(unix, windows))]
    let mut complete = false;
    #[cfg(not(any(unix, windows)))]
    let complete = false;
    #[cfg(any(unix, windows))]
    if let Some((plan, complete_inputs)) = crate::pm::frozen::planned_artifacts(
        &mut pm, root, workspace, mode, options.target, manifest.as_deref().unwrap().as_bytes(), lock_text.as_bytes(), &home, cache_ready,
    ).map_err(operational)? {
        complete = complete_inputs;
        let artifacts = plan.artifacts;
        report["findings"].as_array_mut().unwrap().extend(plan.findings);
        let count = |kind| artifacts.iter().filter(|item| item["kind"] == kind && item["omitted"] != true).count();
        report["skills"] = count("skill").into();
        report["plugins"] = count("plugin").into();
        if !artifacts.is_empty() {
            report["artifacts"] = artifacts.into();
        }
    }
    if !cache_ready && report["artifacts"].is_null() {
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
    #[cfg(any(unix, windows))]
    {
        let workspace_digest = crate::pm::frozen::provenance::preflight_workspace(workspace, &inherited)
            .map_err(operational)?;
        if let Ok(stage) = &stage {
            report["generation_id"] = freshness::generation_id(
                stage, root, &state, mode, options.target, &source_id, manifest.as_deref().unwrap(), &workspace_digest,
            ).map_err(operational)?.into();
        }
        report["workspace_digest"] = workspace_digest.into();
    }
    #[cfg(any(unix, windows))]
    if let Ok(native_home) = crate::launch::user_home() {
        ambient::append(&mut report, workspace, &native_home, options);
    }
    append_artifact_findings(&mut report, options);
    if !options.probe && !options.receipt.is_empty() {
        freshness::apply_receipt(&mut report, workspace, options.receipt);
    }
    if let Some(contract) = contract {
        contract.apply(&mut report, complete);
    }
    #[cfg(not(unix))]
    let empty_definition = lock.packages.is_empty() && lock.mcp_servers.is_empty() && !workspace.join(".agents/mcp.json").exists()
        && project.as_ref().is_some_and(|p| {
            p["mcp"].as_object().is_none_or(|settings| settings.is_empty())
                && super::document::table(&p["dependencies"]).next().is_none()
        });
    #[cfg(unix)]
    let verified_inputs = complete;
    #[cfg(not(unix))]
    let verified_inputs = empty_definition && !workspace.join(".agents/hooks").exists();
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
    normalize_findings(&mut report, options.probe);
    Ok((report, complete))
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

fn append_artifact_findings(report: &mut Value, options: Options<'_>) {
    let severity = if options.policy == "ci" { "violation" } else { "warning" };
    let mut added = Vec::new();
    for artifact in report["artifacts"].as_array().into_iter().flatten().filter(|item| item["omitted"] != true) {
        let properties = &artifact["properties"];
        let mut push = |code, message: &str, remedy: &str| {
            let mut item = finding(code, severity, message, "generated");
            item["source"] = artifact["id"].clone();
            item["target"] = properties["target"].as_str().unwrap_or(options.target).into();
            item["remedy"] = remedy.into();
            added.push(item);
        };
        if properties["scope_preserved"] == false {
            push("RULE_SCOPE_DEGRADED", "scoped rule rendered as an unscoped skill; native glob enforcement is not preserved",
                "choose a native rule target, disable this rule in the selected mode, or explicitly accept conversion under policy local");
        }
        if let Some(fields) = properties["dropped_fields"].as_array().filter(|fields| !fields.is_empty()) {
            let fields: Vec<_> = fields.iter().filter_map(Value::as_str).collect();
            push("ARTIFACT_FIELDS_DROPPED", &format!("native rendering drops fields: {}", fields.join(", ")),
                "remove unsupported fields or choose a target that preserves them");
        }
        for warning in properties["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            push("MCP_RENDER_WARNING", warning, "remove unsupported MCP fields or choose a target that preserves them");
        }
    }
    report["findings"].as_array_mut().unwrap().extend(added);
}

fn normalize_findings(report: &mut Value, probe: bool) {
    let report = report.as_object_mut().unwrap();
    let Some(Value::Array(mut findings)) = report.remove("findings") else { return };
    let target = report["expected_target"]["adapter"].as_str().unwrap_or_default();
    let observation_argv = (!probe && matches!(target, "claude" | "codex" | "opencode"))
        .then(|| json!(["agentpack", "--definition-root", report["definition_root"],
            "--workspace", report["workspace_root"], "--mode", report["mode"],
            "probe", "--agent", target]));
    for item in &mut findings {
        if !probe {
            let code = item["code"].as_str().unwrap_or_default();
            let (consequence, property) = match code {
                "OBSERVATION_UNAVAILABLE" => ("The required native evidence is unavailable or changed.", "evidence"),
                "RECEIPT_STALE" => ("The saved observation does not establish the current environment state.", "freshness"),
                "WORKSPACE_WRITE_REQUIRED" => ("The selected target cannot run under strict external policy.", ""),
                _ => ("", ""),
            };
            let observation = matches!(code, "OBSERVATION_UNAVAILABLE" | "RECEIPT_STALE" | "RECEIPT_MISSING");
            let references: Vec<_> = report.get("contract_results").and_then(Value::as_array)
                .into_iter().flatten().filter(|result| result["finding_code"] == code)
                .filter_map(|result| result["requirement_id"].as_str())
                .map(|id| format!("contract:{id}")).collect();
            if !consequence.is_empty() {
                item["consequence"] = consequence.into();
            }
            if !property.is_empty() {
                item["property"] = property.into();
            }
            if !references.is_empty() {
                item["related_refs"] = references.into();
            }
            if observation && item["remediation"].is_object() {
                if let Some(argv) = &observation_argv {
                    item["remediation"]["argv"] = argv.clone();
                }
            }
        }
        let code = item["code"].as_str().unwrap_or_default();
        let shadowed = code == "CONFIG_SHADOWED";
        if !matches!(code, "CONFIG_SHADOWED" | "AMBIENT_ARTIFACT" | "AMBIENT_SCAN_FAILED" | "RULE_SCOPE_DEGRADED" | "ARTIFACT_FIELDS_DROPPED" | "MCP_RENDER_WARNING") {
            continue;
        }
        if let Some(message) = item["remedy"].as_str().map(str::to_owned) {
            remedy(item, &message);
        }
        let source = &item["source"];
        let mut matches = report.get("artifacts").and_then(Value::as_array).into_iter().flatten()
            .filter(|artifact| !source.is_null() && (&artifact["id"] == source || &artifact["name"] == source));
        let matched = matches.next().filter(|_| matches.next().is_none());
        if shadowed {
            item["property"] = "winner".into();
            item["consequence"] = if matched.is_some_and(|artifact| artifact["omitted"] == true) {
                "Agentpack omitted the packaged output because an ambient artifact wins for this target."
            } else {
                "An ambient artifact shares this name; native precedence is not established."
            }.into();
        }
        if let Some(artifact) = matched {
            item["artifact_id"] = artifact["id"].clone();
        }
    }
    report.insert("findings".into(), findings.into());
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
            || item["severity"] == "violation"
                && !matches!(item["code"].as_str(), Some("CONTRACT_MISMATCH" | "OBSERVATION_UNAVAILABLE"))
            || matches!(item["code"].as_str(), Some("STAGING_INPUTS_UNKNOWN" | "STAGING_NOT_RECORDED"))
    }) {
        if inv.flag("json") == "true" {
            write_report(report)?;
        }
        let code = blocker["code"].as_str().unwrap_or_default();
        return Err(Failure::command(5, format!("probe cannot observe current staging: {code}; restore/sync and resolve preflight findings first")));
    }
    #[cfg(unix)]
    if complete && by_target(options.target).is_some_and(|target| target.probe_revision.is_some()) {
        return probe::observe(inv, roots, options, report);
    }
    let _ = (roots, options, complete);
    if inv.flag("json") == "true" {
        write_report(report)?;
    }
    Err(Failure::command(4, "probe observation unknown"))
}

#[cfg(any(unix, windows))]
pub(crate) fn strict_launch(
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
    print_findings: bool,
) -> Result<(), (u8, String)> {
    let contract = read(&definition.join("contract.json"))
        .and_then(|text| text.as_deref().map(contract::Contract::parse).transpose())
        .map_err(|error| (2, error))?;
    let mut receipt = "";
    if contract.is_some_and(|contract| contract.needs_observation(target)) {
        let home = home().map_err(|error| (5, error))?;
        match fs::metadata(state_dir(&home, workspace).join("probe-receipts")) {
            Ok(_) => receipt = "latest",
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err((5, io_detail(&error))),
        }
    }
    let roots = Roots { definition: definition.to_owned(), workspace: workspace.to_owned() };
    let options = Options { policy: "local", target, mode, strict: true, probe: false, contract: "", receipt };
    let (report, _) = inspect(&roots, options).map_err(|failure| (5, failure.message))?;
    if report["ok"] == true {
        return Ok(());
    }
    if print_findings {
        print_report(&report);
    }
    Err(match report["overall_status"].as_str() {
        Some("unknown") => (4, format!("strict launch requires fresh observation; run agentpack probe --agent {target} --strict-external")),
        Some("error") => (5, "strict launch preflight operational failure; resolve findings before launch".into()),
        _ => (3, "strict launch preflight failed; resolve findings before launch".into()),
    })
}

fn print_report(report: &Value) {
    let field = |key: &str| report[key].as_str().unwrap_or_default();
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

fn conclude(inv: &Invocation, report: &Value) -> Result<(), Failure> {
    if inv.flag("json") == "true" {
        write_report(report)?;
    } else if inv.global("quiet") != "true" {
        print_report(report);
    }
    match report["overall_status"].as_str().unwrap_or_default() {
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
