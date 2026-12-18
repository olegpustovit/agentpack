use super::{executable_identity, finding, remedy, Value};
use std::{fs, path::Path};

#[cfg(unix)]
pub(super) fn identities(
    stage: &super::package::Staging,
    roots: &super::Roots,
    state: &Path,
    mode: &str,
    target: &str,
    source_id: &str,
    manifest: &str,
) -> Result<(String, String), String> {
    use crate::pm::frozen::provenance::{fingerprint_files, mode_input, preflight_workspace};
    use sha2::{Digest, Sha256};

    let workspace = preflight_workspace(&roots.workspace, target)?;
    let mut configs = Vec::new();
    if !target.is_empty() {
        let component = super::super::mode_component(mode);
        let root = stage.harness_root(state, &component, target)?;
        configs.extend(
            [
                "config.toml",
                "opencode.json",
                "cli-config.json",
                "AGENTS.md",
                "CLAUDE.md",
                "plugin.json",
                ".claude-plugin/plugin.json",
                "hooks.json",
                ".mcp.json",
                "mcp.json",
                "mcp_config.json",
            ]
            .map(|name| root.join(name)),
        );
        if target == "claude" {
            configs.push(root.join("agentpack-settings.json"));
        }
    }
    let config_digest = fingerprint_files(&configs).map_err(|error| error.to_string())?;
    let mode_input = mode_input(&roots.definition, Some(manifest.as_bytes()), mode)?;
    let mut hasher = Sha256::new();
    hasher.update(format!(
        "{source_id}\0{mode_input}\0{workspace}\0{config_digest}\0"
    ));
    if let Some(inventory) = stage.manifest()? {
        hasher.update(inventory);
    }
    Ok((
        workspace,
        format!("sha256:{}", super::super::hex(&hasher.finalize())),
    ))
}

pub(super) fn apply_receipt(report: &mut Value, workspace: &Path, id: &str) {
    match super::super::receipts::load(workspace, id) {
        Ok(receipt) => apply(report, &receipt),
        Err(error) if error == super::super::receipts::NO_RECEIPT => push(
            report,
            receipt_finding(
                "RECEIPT_MISSING",
                "warning",
                "no probe receipt exists for this workspace",
                "run \x60agentpack probe --agent <target>\x60 to observe the native configuration",
            ),
        ),
        Err(error) => push(
            report,
            receipt_finding(
                "RECEIPT_STALE",
                "error",
                &error,
                "run \x60agentpack probe --agent <target>\x60 to create a fresh receipt",
            ),
        ),
    }
}

fn apply(report: &mut Value, receipt: &Value) {
    let target = &report["expected_target"];
    let receipt_target = &receipt["target"];
    let equal = |receipt: &Value, report: &Value| {
        receipt
            .as_str()
            .zip(report.as_str())
            .is_some_and(|(left, right)| left == right && !left.is_empty())
    };
    let matching = equal(&receipt["source_id"], &report["source_identity"])
        && [
            "lock_digest",
            "mode",
            "workspace_digest",
            "generation_id",
            "policy_digest",
        ]
        .iter()
        .all(|key| equal(&receipt[key], &report[key]))
        && [
            "adapter",
            "adapter_revision",
            "executable_identity",
            "capability_revision",
        ]
        .iter()
        .all(|key| equal(&receipt_target[key], &target[key]));
    if !matching {
        push(report, receipt_finding(
            "RECEIPT_STALE", "violation",
            "receipt identities do not match current definition, workspace inputs, generation, policy, or native adapter",
            "run \x60agentpack probe --agent <target>\x60 again after sync/restore",
        ));
        return;
    }
    if !super::super::receipts::completed(receipt)
        || !matches!(
            receipt["overall_status"].as_str(),
            Some("ready" | "ready_with_warnings")
        )
    {
        push(
            report,
            receipt_finding(
                "PROBE_FAILED",
                "error",
                "receipt does not describe a successful completed probe",
                "resolve probe failures and run probe again",
            ),
        );
        return;
    }
    let observed = receipt["properties"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|property| property["evidence"] == "observed");
    for property in observed.clone() {
        if !intact_evidence(property) {
            push(
                report,
                receipt_finding(
                    "OBSERVATION_UNAVAILABLE",
                    "error",
                    "native evidence is unavailable or differs from its recorded digest",
                    "run probe again to retain current diagnostic evidence",
                ),
            );
            return;
        }
    }
    report["coverage"] = receipt["coverage"].clone();
    report["properties"] = receipt["properties"].clone();
    for property in observed {
        let text = |key| property[key].as_str().unwrap_or_default();
        let value = property["value"]
            .as_str()
            .map_or_else(|| property["value"].to_string(), str::to_owned);
        let mut item = finding(
            "NATIVE_OBSERVED",
            "info",
            &format!(
                "observed {}={} via {}",
                text("property"),
                value,
                text("method")
            ),
            "observed",
        );
        if let Some(source) = property["artifact_id"].as_str().filter(|id| !id.is_empty()) {
            item["source"] = source.into();
        }
        push(report, item);
    }
}

fn intact_evidence(property: &Value) -> bool {
    let path = Path::new(property["evidence_ref"].as_str().unwrap_or_default());
    fs::metadata(path).is_ok_and(|info| info.is_file() && info.len() <= 2 << 20)
        && executable_identity(path).is_ok_and(|digest| property["evidence_digest"] == digest)
}

fn receipt_finding(code: &str, severity: &str, message: &str, action: &str) -> Value {
    let mut item = finding(code, severity, message, "unknown");
    remedy(&mut item, action);
    item
}

fn push(report: &mut Value, item: Value) {
    report["findings"].as_array_mut().unwrap().push(item);
}
