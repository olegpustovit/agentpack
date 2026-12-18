use super::{TARGETS, finding};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Contract {
    schema_version: i64,
    requirements: Option<Vec<Requirement>>,
    allowances: Option<Vec<Allowance>>,
    unknown_required: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Requirement {
    id: String,
    target: String,
    selector: Option<Map<String, Value>>,
    predicate: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    expected: Value,
    minimum_evidence: String,
    severity: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Allowance {
    requirement_id: String,
    rationale: String,
}

#[derive(Serialize)]
struct Outcome<'a> {
    requirement_id: &'a str,
    result: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    finding_code: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    message: String,
}

impl Contract {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let contract: Self =
            serde_json::from_str(text).map_err(|error| format!("parse contract: {error}"))?;
        if contract.schema_version != 1 {
            return Err(format!(
                "unsupported contract schema_version {} (want 1)",
                contract.schema_version
            ));
        }
        if !matches!(
            contract
                .unknown_required
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "" | "fail" | "warn" | "allow"
        ) {
            return Err("unknown_required must be fail, warn, or allow".into());
        }
        let mut ids = BTreeSet::new();
        let requirements = contract.requirements.as_deref().unwrap_or_default();
        for requirement in requirements {
            if requirement.id.trim().is_empty() {
                return Err("requirement id is required".into());
            }
            if !ids.insert(&requirement.id) {
                return Err(format!("duplicate requirement id {:?}", requirement.id));
            }
            requirement.validate()?;
        }
        for (index, left) in requirements.iter().enumerate() {
            for right in &requirements[index + 1..] {
                let opposite = matches!(
                    (left.predicate.as_str(), right.predicate.as_str()),
                    ("present", "absent") | ("absent", "present")
                );
                if opposite
                    && left.target == right.target
                    && left.minimum_evidence == right.minimum_evidence
                    && left.selector == right.selector
                {
                    return Err(format!(
                        "requirements {:?} and {:?} contradict one another",
                        left.id, right.id
                    ));
                }
            }
        }
        for allowance in contract.allowances.iter().flatten() {
            if !ids.contains(&allowance.requirement_id) || allowance.rationale.trim().is_empty() {
                return Err("allowance requires a known requirement id and rationale".into());
            }
        }
        Ok(contract)
    }

    pub(super) fn apply(&self, report: &mut Value) {
        let unknown_mode = self.unknown_required.trim().to_ascii_lowercase();
        let mut outcomes = Vec::new();
        let mut findings = Vec::new();
        for requirement in self.requirements.iter().flatten() {
            let mut outcome = requirement.evaluate(report);
            let violation = match requirement.severity.as_str() {
                "info" | "warning" => &requirement.severity,
                _ => "violation",
            };
            if outcome.result == "violated"
                && self
                    .allowances
                    .iter()
                    .flatten()
                    .any(|allowance| allowance.requirement_id == requirement.id)
            {
                outcome.result = "satisfied";
                outcome.finding_code = "ALLOWED";
                outcome.message.insert_str(0, "scoped allowance accepted: ");
            }
            let (severity, evidence, remedy) = match outcome.result {
                "violated" => (
                    violation,
                    "generated",
                    "adjust the environment or add a scoped allowance with rationale",
                ),
                "unknown" => (
                    match unknown_mode.as_str() {
                        "allow" => "info",
                        "warn" => "warning",
                        _ => violation,
                    },
                    "unknown",
                    "run an explicit native probe, or narrow the contract to generated evidence",
                ),
                _ => {
                    outcomes.push(outcome);
                    continue;
                }
            };
            let mut item = finding(outcome.finding_code, severity, &outcome.message, evidence);
            item["remedy"] = json!(remedy);
            findings.push(item);
            outcomes.push(outcome);
        }
        for added in &mut findings {
            added["related_refs"] = json!(
                outcomes
                    .iter()
                    .filter(|outcome| added["code"] == outcome.finding_code)
                    .map(|outcome| format!("contract:{}", outcome.requirement_id))
                    .collect::<Vec<_>>()
            );
        }
        report["findings"]
            .as_array_mut()
            .expect("preflight report has a findings array")
            .extend(findings);
        if !outcomes.is_empty() {
            report["contract_results"] = json!(outcomes);
        }
    }
}

impl Requirement {
    fn select(&self, name: &str) -> &str {
        self.selector
            .as_ref()
            .and_then(|selector| selector.get(name))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    fn validate(&self) -> Result<(), String> {
        let error = |message: &str| format!("requirement {:?}: {message}", self.id);
        if !matches!(self.target.as_str(), "" | "*")
            && !TARGETS.iter().any(|target| target.name == self.target)
        {
            return Err(error(&format!("unknown target {:?}", self.target)));
        }
        for (key, value) in self.selector.iter().flatten() {
            if !matches!(key.as_str(), "category" | "name" | "property" | "scope") {
                return Err(error(&format!("unsupported selector {key:?}")));
            }
            if key != "category" && !value.is_string() {
                return Err(error(&format!("selector {key} must be a string")));
            }
        }
        let category = self.select("category");
        if category.is_empty() {
            return Err(error("selector category is required"));
        }
        let scope = self.select("scope");
        if !matches!(
            scope,
            "" | "native_catalog" | "controlled_projection" | "workspace_session"
        ) {
            return Err(error(&format!("unsupported observation scope {scope:?}")));
        }
        if self.select("name").contains(['*', '?']) {
            return Err(error("artifact names are exact, wildcards unsupported"));
        }
        let predicate = self.predicate.as_str();
        let property = self.select("property");
        let comparison = matches!(predicate, "equals" | "native_property" | "source_allowed");
        if comparison && property.is_empty() {
            return Err(error("selector property is required"));
        }
        if predicate == "source_allowed" && !matches!(property, "source" | "module" | "winner") {
            return Err(error("source_allowed requires source, module, or winner"));
        }
        let properties: &[&str] = match category {
            "skill" | "command" | "agent" | "rule" => &[
                "presence",
                "source_digest",
                "rendered_digest",
                "source",
                "module",
                "winner",
                "output_path",
                "scope_preserved",
                "source_kind",
                "dropped_fields",
            ],
            "plugin" => &["presence", "source_digest", "source", "module", "winner"],
            "runtime" => &["native_version"],
            "planned_write" => &["workspace_configuration"],
            _ => return Err(error(&format!("unknown category {category:?}"))),
        };
        if !property.is_empty() && !properties.contains(&property) {
            return Err(error(&format!(
                "unknown property {property:?} for {category}"
            )));
        }
        if !matches!(
            self.severity.as_str(),
            "" | "info" | "warning" | "error" | "violation"
        ) {
            return Err(error("invalid severity"));
        }
        if comparison && self.expected.is_null() {
            return Err(error("expected value is required"));
        }
        if predicate == "source_allowed" {
            let text = |value: &Value| value.as_str().is_some_and(|value| !value.trim().is_empty());
            if !text(&self.expected)
                && !self
                    .expected
                    .as_array()
                    .is_some_and(|array| !array.is_empty() && array.iter().all(text))
            {
                return Err(error(
                    "source_allowed expected must be a string or nonempty string list",
                ));
            }
        }
        if category == "planned_write"
            && !matches!(
                predicate,
                "no_workspace_write" | "present" | "absent" | "equals"
            )
        {
            return Err(error("incompatible planned_write predicate"));
        }
        if matches!(predicate, "present" | "absent")
            && !matches!(property, "" | "presence")
            && !(category == "planned_write" && property == "workspace_configuration")
        {
            return Err(error("presence predicate requires a presence property"));
        }
        if predicate == "no_workspace_write" && category != "planned_write" {
            return Err(error("no_workspace_write requires planned_write category"));
        }
        if !matches!(
            predicate.to_ascii_lowercase().as_str(),
            "present"
                | "absent"
                | "equals"
                | "source_allowed"
                | "native_property"
                | "no_workspace_write"
                | "coverage_complete"
        ) {
            return Err(error(&format!("unsupported predicate {predicate:?}")));
        }
        if !matches!(
            self.minimum_evidence.to_ascii_lowercase().as_str(),
            "" | "declared" | "generated" | "observed"
        ) {
            return Err(error(&format!(
                "unsupported minimum_evidence {:?}",
                self.minimum_evidence
            )));
        }
        Ok(())
    }

    fn evaluate(&self, report: &Value) -> Outcome<'_> {
        let result = |result, finding_code, message| Outcome {
            requirement_id: &self.id,
            result,
            finding_code,
            message,
        };
        let unknown = || {
            result(
                "unknown",
                "OBSERVATION_UNAVAILABLE",
                "required property evidence is unavailable or incomplete".into(),
            )
        };
        let target = report["target"].as_str().unwrap_or_default();
        let expected_target = self.target.trim().to_ascii_lowercase();
        if !matches!(expected_target.as_str(), "" | "*") && expected_target != target {
            return if target.is_empty() {
                unknown()
            } else {
                result("not_applicable", "", "target out of scope".into())
            };
        }
        // shortcut: assess generated workspace writes while the artifact plan and native receipts are being ported.
        if self.select("category") != "planned_write"
            || target.is_empty()
            || self.minimum_evidence.eq_ignore_ascii_case("observed")
        {
            return unknown();
        }
        let writes = report["planned_writes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        let present = !writes.is_empty();
        let satisfied = match self.predicate.as_str() {
            "no_workspace_write" => {
                if present {
                    return result(
                        "violated",
                        "WORKSPACE_WRITE_REQUIRED",
                        format!("planned workspace writes: {}", writes.join(", ")),
                    );
                }
                true
            }
            "present" => present,
            "absent" => !present,
            _ => self.expected == present,
        };
        if satisfied {
            result("satisfied", "", String::new())
        } else {
            result(
                "violated",
                "CONTRACT_MISMATCH",
                format!(
                    "requirement {:?}: property does not match {}",
                    self.id, self.predicate
                ),
            )
        }
    }
}
