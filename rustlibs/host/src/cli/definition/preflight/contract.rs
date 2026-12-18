use super::{finding, remedy};
use crate::launch::registry::by_target;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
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

    pub(super) fn apply(&self, report: &mut Value, complete: bool) {
        let unknown_mode = self.unknown_required.trim().to_ascii_lowercase();
        let mut outcomes = Vec::new();
        let mut findings = Vec::new();
        for requirement in self.requirements.iter().flatten() {
            let mut outcome = requirement.evaluate(report, complete);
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
            let (severity, evidence, correction) = match outcome.result {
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
            remedy(&mut item, correction);
            findings.push(item);
            outcomes.push(outcome);
        }
        for added in &mut findings {
            added["related_refs"] = json!(outcomes
                .iter()
                .filter(|outcome| added["code"] == outcome.finding_code)
                .map(|outcome| format!("contract:{}", outcome.requirement_id))
                .collect::<Vec<_>>());
        }
        report["findings"]
            .as_array_mut()
            .expect("preflight report has a findings array")
            .extend(findings);
        if !outcomes.is_empty() {
            report["contract_results"] = json!(outcomes);
        }
    }

    #[cfg(any(unix, windows))]
    pub(super) fn needs_observation(&self, target: &str) -> bool {
        self.requirements.iter().flatten().any(|requirement| {
            (matches!(requirement.target.as_str(), "" | "*") || requirement.target == target)
                && (requirement.minimum_evidence == "observed"
                    || matches!(requirement.predicate.as_str(), "native_property" | "coverage_complete"))
        })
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
            && by_target(&self.target).is_none()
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

    fn evaluate(&self, report: &Value, complete: bool) -> Outcome<'_> {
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
        let category = self.select("category");
        let name = self.select("name");
        let property = self.select("property");
        let property = if property.is_empty() {
            "presence"
        } else {
            property
        };
        let scope = self.select("scope");
        let scope = if scope.is_empty() {
            "native_catalog"
        } else {
            scope
        };
        let predicate = self.predicate.to_ascii_lowercase();
        let minimum = if self.minimum_evidence.is_empty() {
            evidence_rank("generated")
        } else {
            evidence_rank(&self.minimum_evidence.to_ascii_lowercase())
        };
        let observed = minimum == 3 || predicate == "native_property";
        if category == "planned_write" || predicate == "no_workspace_write" {
            if target.is_empty() || observed {
                return unknown();
            }
            let writes = values(report, "planned_writes")
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            let present = !writes.is_empty();
            if predicate == "no_workspace_write" {
                return if present {
                    result(
                        "violated",
                        "WORKSPACE_WRITE_REQUIRED",
                        format!("planned workspace writes: {}", writes.join(", ")),
                    )
                } else {
                    result("satisfied", "", String::new())
                };
            }
            return self.compare(&predicate, &json!(present));
        }
        if predicate == "coverage_complete" {
            return if complete_coverage(report, category, scope) {
                result("satisfied", "", String::new())
            } else {
                unknown()
            };
        }
        let presence = matches!(predicate.as_str(), "present" | "absent");
        if observed {
            let seen = values(report, "properties").find(|item| {
                item["evidence"] == "observed"
                    && item["property"] == property
                    && scope_matches(item, scope)
                    && property_matches(item, category, name)
            });
            if let Some(item) = seen {
                let value = &item["value"];
                if value.is_null()
                    || presence && value == false && !complete_coverage(report, category, scope)
                {
                    return unknown();
                }
                return self.compare(&predicate, value);
            }
            return if presence && complete_coverage(report, category, scope) {
                self.compare(&predicate, &json!(false))
            } else {
                unknown()
            };
        }
        if property == "presence"
            && values(report, "findings").any(|item| {
                matches!(
                    item["code"].as_str(),
                    Some("CONFIG_SHADOWED" | "AMBIENT_ARTIFACT")
                ) && item["source"] == name
            })
        {
            return self.compare(&predicate, &json!(true));
        }
        if !complete {
            return unknown();
        }
        let mut insufficient = false;
        for artifact in values(report, "artifacts").filter(|item| {
            item["omitted"] != true
                && item["kind"] == category
                && (name.is_empty() || item["name"] == name || item["id"] == name)
        }) {
            let rank = evidence_rank(artifact["evidence"].as_str().unwrap_or("unknown"));
            if rank < minimum || rank == 0 {
                insufficient = true;
                continue;
            }
            let value = match property {
                "presence" => json!(true),
                "source" | "module" => json!(artifact["module"].as_str().unwrap_or_default()),
                "winner" => json!(artifact["winner"].as_str().unwrap_or_default()),
                _ => artifact["properties"][property].clone(),
            };
            return if value.is_null() {
                unknown()
            } else {
                self.compare(&predicate, &value)
            };
        }
        if presence && !insufficient {
            self.compare(&predicate, &json!(false))
        } else {
            unknown()
        }
    }

    fn compare(&self, predicate: &str, value: &Value) -> Outcome<'_> {
        let matches = match predicate {
            "present" => value == true,
            "absent" => value == false,
            "source_allowed" => self.expected.as_array().map_or_else(
                || &self.expected == value,
                |allowed| allowed.contains(value),
            ),
            _ => &self.expected == value,
        };
        let mut outcome = Outcome {
            requirement_id: &self.id,
            result: "satisfied",
            finding_code: "",
            message: String::new(),
        };
        if !matches {
            outcome.result = "violated";
            outcome.finding_code = "CONTRACT_MISMATCH";
            outcome.message = format!(
                "requirement {:?}: property does not match {}",
                self.id, self.predicate
            );
        }
        outcome
    }
}

fn evidence_rank(evidence: &str) -> u8 {
    match evidence {
        "declared" => 1,
        "generated" => 2,
        "observed" => 3,
        _ => 0,
    }
}

fn values<'a>(item: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    item[key].as_array().into_iter().flatten()
}

fn scope_matches(item: &Value, scope: &str) -> bool {
    let actual = item["scope"].as_str().unwrap_or_default();
    actual == scope || actual.is_empty() && scope == "native_catalog"
}

fn complete_coverage(report: &Value, category: &str, scope: &str) -> bool {
    values(report, "coverage").any(|note| {
        note["category"]
            .as_str()
            .is_some_and(|kind| kind.eq_ignore_ascii_case(category))
            && note["completeness"] == "complete"
            && note["scope"] == scope
    }) && values(report, "properties").any(|property| {
        property["category"] == category
            && scope_matches(property, scope)
            && property["property"] == "catalog_complete"
            && property["value"] == true
            && property["evidence"] == "observed"
            && property["method"]
                .as_str()
                .is_some_and(|method| !method.is_empty())
    })
}

fn property_matches(item: &Value, category: &str, name: &str) -> bool {
    let id = item["artifact_id"].as_str().unwrap_or_default();
    let actual = item["category"]
        .as_str()
        .filter(|category| !category.is_empty())
        .unwrap_or_else(|| {
            if id.is_empty() {
                "runtime"
            } else if id.contains("/skills/") {
                "skill"
            } else {
                "plugin"
            }
        });
    actual == category
        && (name.is_empty()
            || id == name
            || std::path::Path::new(id)
                .file_name()
                .is_some_and(|file| file == name))
}
