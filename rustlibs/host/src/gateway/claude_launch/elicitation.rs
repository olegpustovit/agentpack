use super::interaction::valid_id;
use serde::Serialize;
use serde_json::{Map, Value};

pub(super) struct Form {
    pub(super) fields: Vec<Field>,
    required: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Field {
    key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    multiple: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    options: Vec<Choice>,
}

#[derive(Serialize)]
struct Choice {
    value: String,
    label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
}

impl Form {
    pub(super) fn parse(params: &Value) -> Option<Self> {
        let schema = &params["requestedSchema"];
        if params["mode"] != "form"
            || !params["message"].is_string()
            || !params["requestId"].is_null()
            || schema["type"] != "object"
        {
            return None;
        }
        let properties = schema["properties"].as_object()?;
        if properties.is_empty() || properties.len() > 32 {
            return None;
        }
        let mut fields = Vec::new();
        for (key, prop) in properties {
            if !valid_id(key) {
                return None;
            }
            // These are the controls the browser uses for Claude's question and Other fields.
            let (multiple, source) = match prop["type"].as_str()? {
                "string" => (false, prop),
                "array" => (true, &prop["items"]),
                _ => return None,
            };
            let options = choices(source)?;
            if multiple && options.is_empty() {
                return None;
            }
            fields.push(Field {
                key: key.clone(),
                title: string(&prop["title"]),
                description: string(&prop["description"]),
                multiple,
                options,
            });
        }
        fields.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        let required = if let Some(required) = schema.get("required") {
            required
                .as_array()?
                .iter()
                .map(|key| {
                    key.as_str()
                        .filter(|key| properties.contains_key(*key))
                        .map(str::to_owned)
                })
                .collect::<Option<_>>()?
        } else {
            Vec::new()
        };
        Some(Self { fields, required })
    }

    pub(super) fn content(&self, value: &str) -> Option<Map<String, Value>> {
        let mut content = if value.trim_start().starts_with('{') {
            serde_json::from_str::<Map<String, Value>>(value).ok()?
        } else if let [field] = self.fields.as_slice() {
            let answer = if field.multiple {
                serde_json::from_str(value).ok()?
            } else {
                Value::String(value.to_owned())
            };
            Map::from_iter([(field.key.clone(), answer)])
        } else {
            return None;
        };
        if content
            .keys()
            .any(|key| !self.fields.iter().any(|field| field.key == *key))
        {
            return None;
        }
        for field in &self.fields {
            let required = self.required.contains(&field.key);
            let Some(answer) = content.get(&field.key) else {
                if required {
                    return None;
                }
                continue;
            };
            if field.multiple {
                let values = answer.as_array()?;
                if values.len() > field.options.len()
                    || values
                        .iter()
                        .enumerate()
                        .any(|(i, value)| !field.offers(value) || values[..i].contains(value))
                {
                    return None;
                }
            } else if !field.options.is_empty() && answer.as_str()? == "" && !required {
                // Toggling off an optional single choice leaves an empty string in the browser.
                content.remove(&field.key);
            } else if !field.offers(answer) {
                return None;
            }
        }
        Some(content)
    }
}

impl Field {
    fn offers(&self, answer: &Value) -> bool {
        answer.as_str().is_some_and(|answer| {
            self.options.is_empty() || self.options.iter().any(|option| option.value == answer)
        })
    }
}

fn choices(source: &Value) -> Option<Vec<Choice>> {
    let (values, titled) = if let Some(values) = source.get("enum") {
        (values.as_array()?, false)
    } else if let Some(values) = source.get("oneOf").or_else(|| source.get("anyOf")) {
        (values.as_array()?, true)
    } else {
        return Some(Vec::new());
    };
    if values.is_empty() || values.len() > 32 {
        return None;
    }
    let mut choices: Vec<Choice> = Vec::new();
    for item in values {
        let value = (if titled { &item["const"] } else { item }).as_str()?;
        if value.is_empty() || choices.iter().any(|choice| choice.value == value) {
            return None;
        }
        let label = item["title"]
            .as_str()
            .filter(|label| !label.is_empty())
            .unwrap_or(value);
        choices.push(Choice {
            value: value.to_owned(),
            label: label.to_owned(),
            description: string(&item["description"]),
        });
    }
    Some(choices)
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}
