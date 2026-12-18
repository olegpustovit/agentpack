use serde_json::{Value, json};

pub(super) const MODELS: &[&str] = &[
    "gpt-5.2",
    "gpt-5.3-codex",
    "gpt-5.3-codex-spark",
    "gpt-5.4",
    "gpt-5.4-mini",
    "gpt-5.5",
];
const ALIASES: [(&str, &str, usize); 4] = [
    ("claude-opus-4-7", "Claude Opus via Codex", 0),
    ("claude-opus-4-8", "Claude Opus via Codex", 0),
    ("claude-sonnet-4-6", "Claude Sonnet via Codex", 1),
    ("claude-haiku-4-5", "Claude Haiku via Codex", 2),
];

pub(super) struct Models([String; 3]);

pub(super) fn diagnostic_model(name: &str) -> &str {
    if name.is_empty()
        || MODELS.contains(&name.strip_suffix("-fast").unwrap_or(name))
        || ALIASES.iter().any(|(id, _, _)| id == &name)
    {
        name
    } else {
        "<redacted>"
    }
}

impl Models {
    pub(super) fn load() -> Self {
        Self(
            [
                ("AGENTPACK_PROXY_BIG_MODEL", "gpt-5.5"),
                ("AGENTPACK_PROXY_MIDDLE_MODEL", "gpt-5.4"),
                ("AGENTPACK_PROXY_SMALL_MODEL", "gpt-5.4-mini"),
            ]
            .map(|(key, default)| {
                let value = std::env::var(key).unwrap_or_default();
                if value.trim().is_empty() {
                    default.to_owned()
                } else {
                    value.trim().to_owned()
                }
            }),
        )
    }

    pub(super) fn list(&self) -> Value {
        let entry = |id: &str, display: &str, mapped: &str| json!({"id":id,"type":"model","display_name":format!("{display} ({mapped})"),"created_at":"2026-01-01T00:00:00Z"});
        let mut data = ALIASES
            .into_iter()
            .map(|(id, display, index)| entry(id, display, &self.0[index]))
            .collect::<Vec<_>>();
        for model in MODELS {
            data.push(entry(model, "Codex", model));
            let fast = format!("{model}-fast");
            data.push(entry(&fast, "Codex", &fast));
        }
        json!({"data":data,"has_more":false})
    }

    fn resolve<'a>(&'a self, name: &'a str) -> (&'a str, bool) {
        let lower = name.to_ascii_lowercase();
        if ["gpt-", "o1-", "o3-", "o4-", "o5-"]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
        {
            if let Some(model) = name
                .strip_suffix("-fast")
                .filter(|base| MODELS.contains(base))
            {
                (model, true)
            } else {
                (name, false)
            }
        } else {
            let index = if lower.contains("haiku") {
                2
            } else if lower.contains("sonnet") {
                1
            } else {
                0
            };
            (&self.0[index], false)
        }
    }

    pub(super) fn translate(&self, request: &Value, session: &str) -> Result<Value, String> {
        let (model, fast) = self.resolve(text(&request["model"]));
        let tools = array(&request["tools"]);
        let mut body = json!({"model":model, "instructions":instructions(&request["system"]), "input":messages(array(&request["messages"])),
            "tool_choice":tool_choice(&request["tool_choice"], tools), "parallel_tool_calls":true,"store":false,"stream":true,"text":{"verbosity":"low"}});
        if !tools.is_empty() {
            body["tools"] = tools.iter().map(tool).collect::<Vec<_>>().into();
        }
        let output = &request["output_config"];
        let format = &output["format"];
        if format["type"] == "json_schema" {
            let mut schema = format["schema"].clone();
            normalize_schema(&mut schema);
            let name = format["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or("response");
            body["text"]["format"] =
                json!({"type":"json_schema","name":name,"schema":schema,"strict":true});
        }
        let effort = text(&output["effort"]);
        if !effort.is_empty() {
            if !matches!(effort, "none" | "low" | "medium" | "high" | "xhigh" | "max") {
                return Err("invalid output_config.effort; must be one of: none, low, medium, high, xhigh, max".into());
            }
            body["reasoning"] = json!({"effort": if effort == "max" {"xhigh"} else {effort}});
            body["include"] = json!(["reasoning.encrypted_content"]);
        }
        if fast {
            body["service_tier"] = "priority".into();
        }
        if !session.is_empty() {
            body["prompt_cache_key"] = session.into();
        }
        Ok(body)
    }
}

pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn instructions(value: &Value) -> String {
    const BILLING: &str = "x-anthropic-billing-header:";
    if let Some(text) = value.as_str() {
        return if text.starts_with(BILLING) {
            String::new()
        } else {
            text.into()
        };
    }
    array(value)
        .iter()
        .filter(|block| block["type"] == "text")
        .map(|block| text(&block["text"]))
        .filter(|text| !text.starts_with(BILLING))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn messages(messages: &[Value]) -> Vec<Value> {
    let mut output = Vec::new();
    for message in messages {
        let role = match text(&message["role"]) {
            "user" => "user",
            "system" => "developer",
            _ => "assistant",
        };
        let kind = if role == "assistant" {
            "output_text"
        } else {
            "input_text"
        };
        let content = &message["content"];
        let normalized;
        let blocks = if let Some(text) = content.as_str() {
            normalized = [json!({"type":"text","text":text})];
            &normalized
        } else {
            array(content)
        };
        let mut parts = Vec::new();
        for block in blocks {
            match (role, text(&block["type"])) {
                (_, "text") => parts.push(json!({"type":kind,"text":text(&block["text"])})),
                ("user", "image") => {
                    let source = &block["source"];
                    let url = if source["type"] == "base64" {
                        format!(
                            "data:{};base64,{}",
                            text(&source["media_type"]),
                            text(&source["data"])
                        )
                    } else {
                        text(&source["url"]).into()
                    };
                    parts.push(json!({"type":"input_image","image_url":url}));
                }
                ("user", "tool_result") => {
                    flush(&mut output, role, &mut parts);
                    let body = tool_result(&block["content"]);
                    let body = if block["is_error"] == true {
                        format!("[tool execution error]\n{body}")
                    } else {
                        body
                    };
                    output.push(json!({"type":"function_call_output","call_id":text(&block["tool_use_id"]),"output":body}));
                }
                ("assistant", "tool_use") => {
                    flush(&mut output, role, &mut parts);
                    let args = crate::pm::go_json_escapes(&block["input"].to_string());
                    output.push(json!({"type":"function_call","call_id":text(&block["id"]),"name":text(&block["name"]),"arguments":args}));
                }
                _ => (),
            }
        }
        flush(&mut output, role, &mut parts);
    }
    output
}

fn flush(output: &mut Vec<Value>, role: &str, parts: &mut Vec<Value>) {
    if !parts.is_empty() {
        output.push(json!({"type":"message","role":role,"content":std::mem::take(parts)}));
    }
}

fn tool_result(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.into();
    }
    array(value)
        .iter()
        .map(|block| match text(&block["type"]) {
            "text" => text(&block["text"]).into(),
            "image" => {
                let kind = if block["source"]["type"] == "url" {
                    "url"
                } else {
                    text(&block["source"]["media_type"])
                };
                format!("[image omitted: {kind}]")
            }
            kind => format!(
                "[unsupported content block omitted: {}]",
                if kind.is_empty() { "unknown" } else { kind }
            ),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool(source: &Value) -> Value {
    if source["type"] == "web_search_20250305" {
        let mut mapped = json!({"type":"web_search","external_web_access":false,"search_content_types":["text","image"]});
        for key in ["allowed_domains", "blocked_domains"] {
            if !array(&source[key]).is_empty() {
                mapped["filters"][key] = source[key].clone();
            }
        }
        mapped
    } else {
        let schema = source
            .get("input_schema")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let mut mapped =
            json!({"type":"function","name":text(&source["name"]),"parameters":schema});
        if let Some(description) = source.get("description") {
            mapped["description"] = description.clone();
        }
        mapped
    }
}

fn tool_choice(choice: &Value, tools: &[Value]) -> Value {
    match text(&choice["type"]) {
        "none" => "none".into(),
        "any" => "required".into(),
        "tool" => {
            let name = text(&choice["name"]);
            if name.is_empty() {
                "required".into()
            } else if tools
                .iter()
                .any(|tool| tool["name"] == name && tool["type"] == "web_search_20250305")
            {
                json!({"type":"web_search"})
            } else {
                json!({"type":"function","name":name})
            }
        }
        _ => "auto".into(),
    }
}

fn normalize_schema(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(normalize_schema),
        Value::Object(object) => {
            object.values_mut().for_each(normalize_schema);
            if let Some(properties) = object
                .get("properties")
                .and_then(Value::as_object)
                .filter(|properties| !properties.is_empty())
            {
                let names = properties.keys().cloned().collect::<Vec<_>>();
                object.insert("required".into(), names.into());
            }
        }
        _ => (),
    }
}

pub(super) fn count_tokens(request: &Value) -> usize {
    let count = |value: &Value| crate::pm::go_json_escapes(&value.to_string()).len();
    let bytes = count(&request["system"])
        + array(&request["messages"])
            .iter()
            .map(|message| count(&message["content"]))
            .sum::<usize>();
    (bytes / 4).max(1)
}
