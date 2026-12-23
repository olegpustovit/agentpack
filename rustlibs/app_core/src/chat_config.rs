use crate::store::{ConfigChoice, ConfigKind, ConfigRole, ConfigSetting};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Serialize)]
#[serde(untagged)]
pub enum Selection {
    Choice(Box<str>),
    Toggle(bool),
}

impl Selection {
    pub fn from_option(option: &ConfigSetting, index: usize, pending: Option<usize>) -> Option<Self> {
        match &option.kind {
            ConfigKind::Toggle(on) if index <= 1 && pending.unwrap_or(usize::from(*on)) != index => Some(Self::Toggle(index != 0)),
            ConfigKind::Choice { selected, choices } if pending.unwrap_or(*selected) != index => choices.get(index)
                .filter(|choice| !choice.unavailable).map(|choice| Self::Choice(choice.id.clone())),
            _ => None,
        }
    }

    pub fn index(&self, option: &ConfigSetting) -> Option<usize> {
        match (self, &option.kind) {
            (Self::Toggle(on), ConfigKind::Toggle(_)) => Some(usize::from(*on)),
            (Self::Choice(id), ConfigKind::Choice { choices, .. }) => choices.iter().position(|choice| choice.id == *id),
            _ => None,
        }
    }

    pub fn apply(&self, option: &mut ConfigSetting) {
        if let Some(index) = self.index(option) {
            match &mut option.kind {
                ConfigKind::Toggle(on) => *on = index != 0,
                ConfigKind::Choice { selected, .. } => *selected = index,
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct LiveConfig {
    config: Value,
    mode: Option<Box<str>>,
}

impl LiveConfig {
    pub(crate) fn update(&mut self, kind: &str, payload: &Value) -> bool {
        match kind {
            "agent_configuration" if payload.is_object() => {
                self.config = payload.clone();
                self.mode = None;
            }
            "config_option_update" => {
                if let Some(options) = payload.get("configOptions") {
                    self.config["configOptions"] = options.clone();
                } else if let Some(data) = self.config.as_object_mut() {
                    data.remove("configOptions");
                }
                self.mode = None;
            }
            "current_mode_update" => self.mode = payload["currentModeId"].as_str().map(Box::from),
            _ => return false,
        }
        true
    }

    pub(crate) fn options(&self) -> Vec<ConfigSetting> {
        resolve_config_options(&self.config, &Value::Null, self.mode.as_deref())
    }
}

pub fn resolve_config_options(
    current: &Value,
    snapshot: &Value,
    mode: Option<&str>,
) -> Vec<ConfigSetting> {
    let mut options = parse_config_options(current);
    if options.is_empty() {
        options = parse_config_options(snapshot);
    }
    if let Some(mode) = mode.filter(|mode| !mode.is_empty()) {
        for option in options
            .iter_mut()
            .filter(|option| option.role == ConfigRole::Permissions)
        {
            if let ConfigKind::Choice { selected, choices } = &mut option.kind {
                *selected = choices
                    .iter()
                    .position(|choice| choice.id.as_ref() == mode)
                    .unwrap_or(*selected);
            }
        }
    }
    options
}

fn parse_config_options(value: &Value) -> Vec<ConfigSetting> {
    if value.is_array() {
        return parse_settings(value);
    }
    if let Some(options) = value.get("configOptions") {
        return parse_settings(options);
    }
    let modes = &value["modes"];
    let choices: Vec<_> = modes["availableModes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mode| {
            let id = mode["id"].as_str().filter(|id| !id.is_empty())?;
            let name = mode["name"].as_str().unwrap_or(id);
            Some(ConfigChoice {
                id: id.into(),
                name: name.into(),
                group: "".into(),
                unavailable: false,
                disabled_reason: None,
                dangerous: dangerous_mode(id, name, None),
            })
        })
        .collect();
    let Some(selected) = choices
        .iter()
        .position(|choice| modes["currentModeId"].as_str() == Some(&choice.id))
    else {
        return Vec::new();
    };
    vec![ConfigSetting {
        id: "mode".into(),
        name: "Permissions".into(),
        role: ConfigRole::Permissions,
        kind: ConfigKind::Choice { selected, choices },
    }]
}

fn parse_settings(value: &Value) -> Vec<ConfigSetting> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|setting| {
            let id = setting["id"].as_str().filter(|id| !id.is_empty())?;
            let role = match setting["category"]
                .as_str()
                .filter(|category| !category.is_empty())
                .unwrap_or(id)
                .to_ascii_lowercase()
                .replace(['-', '_', ' '], "")
                .as_str()
            {
                "mode" => ConfigRole::Permissions,
                "model" => ConfigRole::Model,
                "thoughtlevel" | "reasoningeffort" | "effort" => ConfigRole::Effort,
                _ => ConfigRole::Other,
            };
            let kind = match setting["type"].as_str()? {
                "boolean" => ConfigKind::Toggle(setting["currentValue"].as_bool()?),
                "select" => {
                    let mut choices = Vec::new();
                    for option in setting["options"].as_array()? {
                        if let Some(group) = option["options"].as_array() {
                            let name = option["name"].as_str().unwrap_or_default();
                            choices.extend(
                                group
                                    .iter()
                                    .filter_map(|choice| config_choice(choice, name, role)),
                            );
                        } else {
                            choices.extend(config_choice(option, "", role));
                        }
                    }
                    if choices.is_empty() {
                        return None;
                    }
                    let selected = choices
                        .iter()
                        .position(|choice| setting["currentValue"].as_str() == Some(&choice.id))
                        .unwrap_or_default();
                    ConfigKind::Choice { selected, choices }
                }
                _ => return None,
            };
            Some(ConfigSetting {
                name: setting["name"].as_str().unwrap_or(id).into(),
                id: id.into(),
                role,
                kind,
            })
        })
        .collect()
}

fn config_choice(option: &Value, group: &str, role: ConfigRole) -> Option<ConfigChoice> {
    let id = option["value"]
        .as_str()
        .or(option["id"].as_str())
        .filter(|id| !id.is_empty())?;
    let name = option["name"]
        .as_str()
        .or(option["label"].as_str())
        .unwrap_or(id);
    let disabled_reason = option["disabledReason"].as_str().filter(|reason| !reason.is_empty());
    Some(ConfigChoice {
        id: id.into(),
        name: name.into(),
        group: group.into(),
        dangerous: role == ConfigRole::Permissions
            && dangerous_mode(
                id,
                name,
                option["_meta"]["jetbrains"]["air"]["kind"].as_str(),
            ),
        unavailable: option["disabled"] == true
            || option["available"] == false
            || disabled_reason.is_some(),
        disabled_reason: disabled_reason.map(Box::from),
    })
}

fn dangerous_mode(id: &str, name: &str, kind: Option<&str>) -> bool {
    if let Some(kind) = kind.filter(|kind| !kind.is_empty()) {
        return kind == "full_access";
    }
    [id, name].into_iter().any(|text| {
        let text = text.to_ascii_lowercase();
        ["bypass", "yolo", "dangerous"]
            .iter()
            .any(|word| text.contains(word))
            || text.match_indices("full").any(|(at, _)| {
                let suffix = &text[at + "full".len()..];
                suffix.starts_with("access")
                    || suffix
                        .chars()
                        .next()
                        .is_some_and(|c| suffix[c.len_utf8()..].starts_with("access"))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn selection(setting: &ConfigSetting) -> (&str, &[ConfigChoice]) {
        let ConfigKind::Choice { selected, choices } = &setting.kind else {
            panic!("expected a choice")
        };
        (&choices[*selected].id, choices)
    }

    #[test]
    fn parses_select_boolean_roles_and_model_groups() {
        let rows = parse_config_options(&json!([
            {"type": "select", "id": "mode", "name": "Permissions", "currentValue": "plan", "options": [{"value": "default", "name": "Default"}, {"value": "plan", "name": "Plan"}]},
            {"type": "select", "id": "openai/model", "category": "model", "currentValue": "sol", "options": [{"group": "openai", "name": "OpenAI", "options": [{"value": "sol", "name": "Sol"}]}]},
            {"type": "select", "id": "reasoning", "category": "thought_level", "currentValue": "high", "options": [{"value": "high"}]},
            {"type": "boolean", "id": "verbose", "name": "Verbose output", "currentValue": false},
        ]));
        assert_eq!(
            rows.iter().map(|row| row.role).collect::<Vec<_>>(),
            [
                ConfigRole::Permissions,
                ConfigRole::Model,
                ConfigRole::Effort,
                ConfigRole::Other
            ]
        );
        let (selected, modes) = selection(&rows[0]);
        assert_eq!(
            (selected, modes[0].name.as_ref(), modes[1].name.as_ref()),
            ("plan", "Default", "Plan")
        );
        let (selected, models) = selection(&rows[1]);
        assert_eq!(
            (selected, models[0].name.as_ref(), models[0].group.as_ref()),
            ("sol", "Sol", "OpenAI")
        );
        assert_eq!(rows[3].name.as_ref(), "Verbose output");
        assert!(matches!(rows[3].kind, ConfigKind::Toggle(false)));
    }

    #[test]
    fn falls_back_to_recognized_current_mode_only_when_config_is_absent() {
        let mut response = json!({"modes": {"currentModeId": "plan", "availableModes": [{"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"}]}});
        let legacy = parse_config_options(&response);
        assert_eq!(
            (legacy[0].id.as_ref(), legacy[0].name.as_ref()),
            ("mode", "Permissions")
        );
        assert_eq!(selection(&legacy[0]).0, "plan");
        response["modes"]["currentModeId"] = json!("missing");
        assert!(parse_config_options(&response).is_empty());
        response["modes"]["currentModeId"] = json!("plan");
        response["configOptions"] = json!([{"type": "select", "id": "model", "name": "Model", "currentValue": "opus", "options": [{"value": "opus", "name": "Opus"}]}]);
        let preferred = parse_config_options(&response);
        assert_eq!(preferred.len(), 1);
        assert_eq!(
            (preferred[0].id.as_ref(), selection(&preferred[0]).0),
            ("model", "opus")
        );
        response["configOptions"] = json!([]);
        assert!(parse_config_options(&response).is_empty());
        assert!(parse_config_options(&json!({})).is_empty());
    }

    #[test]
    fn permission_mode_kind_takes_priority_over_name() {
        for (id, label, expected) in [
            ("bypassPermissions", "Bypass Permissions", true),
            ("full-access", "Full Access", true),
            ("acceptEdits", "Accept edits", false),
            ("auto", "Auto", false),
        ] {
            assert_eq!(dangerous_mode(id, label, None), expected);
        }
        let rows = parse_config_options(
            &json!([{"id": "mode", "type": "select", "category": "mode", "currentValue": "agent-full-access", "options": [
                {"value": "bypass", "name": "Auto review", "_meta": {"jetbrains": {"air": {"kind": "auto_review"}}}},
                {"value": "agent-full-access", "name": "Full access", "_meta": {"jetbrains": {"air": {"kind": "full_access"}}}}
            ]}]),
        );
        let (_, choices) = selection(&rows[0]);
        assert!(!choices[0].dangerous);
        assert!(choices[1].dangerous);
    }

    #[test]
    fn antigravity_snapshot_and_current_mode_fallbacks() {
        let saved = json!({"configOptions": [
            {"type": "select", "id": "model", "category": "model", "currentValue": "gemini", "options": [{"value": "gemini"}, {"value": "claude"}]},
            {"type": "select", "id": "thought_level", "category": "thought_level", "currentValue": "high", "options": [{"value": "high"}]},
            {"type": "select", "id": "mode", "category": "mode", "currentValue": "default", "options": [{"value": "default"}, {"value": "plan"}]}
        ]});
        let fallback = resolve_config_options(&json!({"configOptions": []}), &saved, None);
        assert_eq!(
            fallback.iter().map(|row| row.role).collect::<Vec<_>>(),
            [
                ConfigRole::Model,
                ConfigRole::Effort,
                ConfigRole::Permissions
            ]
        );
        assert_eq!(
            selection(&resolve_config_options(&saved, &Value::Null, Some("plan"))[2]).0,
            "plan"
        );
        assert_eq!(
            selection(&resolve_config_options(&saved, &Value::Null, Some("unknown"))[2]).0,
            "default"
        );
        assert_eq!(
            resolve_config_options(
                &json!([{"id": "verbose", "type": "boolean", "currentValue": true}]),
                &saved,
                None
            )
            .len(),
            1
        );
    }
}
