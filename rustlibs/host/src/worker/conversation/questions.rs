use super::controls::fields;
use super::*;

pub(super) enum Pending {
    Permission(Vec<String>),
    Exec(std::sync::mpsc::SyncSender<bool>),
    Form(String),
    Url,
    Plan,
    Questions { params: Value, answers: Vec<Value> },
}

fn options(prop: &Value) -> Vec<Value> {
    let show = |v: &Value| {
        v.as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| v.to_string())
    };
    if let Some(values) = prop["enum"].as_array() {
        return values
            .iter()
            .map(|v| {
                let value = show(v);
                json!({"value":value,"label":value})
            })
            .collect();
    }
    let mut list = Vec::new();
    for key in ["oneOf", "anyOf"] {
        for choice in prop[key].as_array().into_iter().flatten() {
            let Some(v) = choice.get("const") else {
                continue;
            };
            let value = show(v);
            let title = choice["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&value);
            let mut item = json!({"value":value,"label":title});
            if !field(choice, "description").is_empty() {
                item["description"] = choice["description"].clone();
            }
            list.push(item);
        }
    }
    list
}
fn form(p: &Value) -> Option<(Value, Pending)> {
    let mut question = json!({"prompt":field(p,"message")});
    if let Some(url) = p["url"].as_str() {
        if field(p, "elicitationId").is_empty() {
            return None;
        }
        question["url"] = json!(url);
        question["agentElicitationId"] = p["elicitationId"].clone();
        if field(p, "message").is_empty() {
            question["prompt"] = json!(url);
        }
        return Some((question, Pending::Url));
    }
    if !p["requestedSchema"].is_object() {
        return None;
    }
    let mut fields = Vec::new();
    for (name, prop) in p["requestedSchema"]["properties"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let mut item = json!({"key":name});
        for k in ["title", "description"] {
            if !field(prop, k).is_empty() {
                item[k] = prop[k].clone();
            }
        }
        let values = if prop["type"] == "array" {
            item["multiple"] = json!(true);
            &prop["items"]
        } else {
            prop
        };
        let choices = options(values);
        if !choices.is_empty() {
            item["options"] = Value::Array(choices);
        }
        fields.push(item);
    }
    let name = if fields.len() == 1 {
        field(&fields[0], "key").to_owned()
    } else {
        "value".into()
    };
    if !fields.is_empty() {
        question["fields"] = Value::Array(fields);
    }
    Some((question, Pending::Form(name)))
}
fn cursor_question(p: &Value, index: usize) -> Option<Value> {
    let q = &p["questions"][index];
    let opts = q["options"].as_array()?;
    if field(p, "toolCallId").is_empty()
        || field(q, "id").is_empty()
        || field(q, "prompt").is_empty()
        || opts.is_empty()
        || opts
            .iter()
            .any(|o| field(o, "id").is_empty() || field(o, "label").is_empty())
    {
        return None;
    }
    let mut ask = json!({"toolCallId":p["toolCallId"],"questionId":q["id"],"prompt":q["prompt"],
      "choices":opts.iter().map(|o|&o["label"]).collect::<Vec<_>>(),
      "optionIds":opts.iter().map(|o|&o["id"]).collect::<Vec<_>>()});
    if !field(p, "title").is_empty() {
        ask["title"] = p["title"].clone();
    }
    if q["allowMultiple"].is_boolean() {
        ask["allowMultiple"] = q["allowMultiple"].clone();
    }
    Some(ask)
}
fn question(method: &str, p: &Value) -> Option<(Value, Pending)> {
    match method {
        "_agentpack/cursor/ask_question" => Some((
            cursor_question(p, 0)?,
            Pending::Questions {
                params: p.clone(),
                answers: Vec::new(),
            },
        )),
        "_agentpack/cursor/create_plan" => {
            if field(p, "toolCallId").is_empty()
                || field(p, "plan").is_empty()
                || !p["todos"].is_array()
            {
                return None;
            }
            let mut ask = json!({"toolCallId":p["toolCallId"],"prompt":p["plan"],"plan":p["plan"],"choices":["Accept plan","Reject plan"],"todos":p["todos"]});
            if !field(p, "name").is_empty() {
                ask["title"] = p["name"].clone();
            }
            for k in ["overview", "isProject", "phases"] {
                if let Some(v) = p.get(k) {
                    ask[k] = v.clone();
                }
            }
            Some((ask, Pending::Plan))
        }
        _ => form(p),
    }
}
impl Chat<'_> {
    fn ask(&mut self, id: Value, mut payload: Value, kind: Pending) -> Result<()> {
        let key = token()?;
        payload["elicitationId"] = json!(key);
        self.log.append("elicitation", payload)?;
        self.pending.insert(key, (id, kind));
        Ok(())
    }
    pub(super) fn elicit(&mut self, id: &Value, method: &str, p: &Value) -> Result<()> {
        match question(method, p) {
            Some((payload, kind)) => self.ask(id.clone(), payload, kind),
            None => self.agent.as_ref().unwrap().reject(id),
        }
    }
    pub(super) fn answer(&mut self, kind: &str, p: &Value) -> Api<()> {
        let permission = kind == "permission";
        let key = if permission {
            fields(p, &["request_id", "option_id"])?;
            field(p, "request_id")
        } else {
            fields(p, &["elicitation_id", "value"])?;
            field(p, "elicitation_id")
        };
        if key.is_empty() || permission && field(p, "option_id").is_empty() {
            return Err((
                400,
                if permission {
                    "request_id and option_id are required"
                } else {
                    "elicitation_id is required"
                },
            ));
        }
        let value = field(p, if permission { "option_id" } else { "value" });
        let stale = (
            409,
            if permission {
                "This request is no longer waiting for an answer."
            } else {
                "could not answer elicitation"
            },
        );
        let (id, kind) = self.pending.get(key).ok_or(stale)?;
        if matches!(kind, Pending::Permission(_) | Pending::Exec(_)) != permission {
            return Err(stale);
        }
        let result = match kind {
            Pending::Exec(decision) => {
                let selected = match value {
                    "allow" | "reject" => value,
                    _ => "",
                };
                self.log
                    .append(
                        "permission_result",
                        json!({"requestId":key,"optionId":selected}),
                    )
                    .map_err(|_| FAILED)?;
                decision.try_send(selected == "allow").map_err(|_| stale)?;
                self.pending.remove(key);
                return Ok(());
            }
            Pending::Permission(choices) => {
                let selected = choices.iter().any(|s| s == value);
                let answer = if selected {
                    json!({"outcome":"selected","optionId":value})
                } else {
                    json!({"outcome":"cancelled"})
                };
                json!({"outcome":answer})
            }
            Pending::Url => json!({"action":if value=="decline"{"decline"}else{"accept"}}),
            Pending::Form(name) => {
                let content = serde_json::from_str::<Value>(value)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({(name):value}));
                json!({"action":"accept","content":content})
            }
            Pending::Plan => {
                let outcome = match value {
                    "Accept plan" => "accepted",
                    "Reject plan" => "rejected",
                    _ => return Err(stale),
                };
                json!({"outcome":{"outcome":outcome}})
            }
            Pending::Questions { params, answers } => {
                let index = answers.len();
                let q = &params["questions"][index];
                let selected = if q["allowMultiple"] == true {
                    serde_json::from_str::<Vec<String>>(value).map_err(|_| stale)?
                } else {
                    vec![value.to_string()]
                };
                if selected.iter().any(|id| {
                    !q["options"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|o| o["id"] == *id)
                }) {
                    return Err(stale);
                }
                let mut answers = answers.clone();
                answers.push(json!({"questionId":q["id"],"selectedOptionIds":selected}));
                if answers.len() < params["questions"].as_array().ok_or(stale)?.len() {
                    let next = cursor_question(params, answers.len()).ok_or(stale)?;
                    let (id, Pending::Questions { params, .. }) = self.pending.remove(key).unwrap()
                    else {
                        unreachable!()
                    };
                    self.log
                        .append(
                            "elicitation_result",
                            json!({"elicitationId":key,"value":value}),
                        )
                        .map_err(|_| FAILED)?;
                    return self
                        .ask(id, next, Pending::Questions { params, answers })
                        .map_err(|_| FAILED);
                }
                json!({"outcome":{"outcome":"answered","answers":answers}})
            }
        };
        self.agent
            .as_ref()
            .ok_or(stale)?
            .answer(id, result)
            .map_err(|_| stale)?;
        self.pending.remove(key);
        let (entry, data) = if permission {
            (
                "permission_result",
                json!({"requestId":key,"optionId":value}),
            )
        } else {
            (
                "elicitation_result",
                json!({"elicitationId":key,"value":value}),
            )
        };
        self.log.append(entry, data).map_err(|_| FAILED)
    }
}
#[test]
fn forms_preserve_keys_and_choices() {
    let (ask, _) = form(&json!({"message":"test","requestedSchema":{"properties":{
        "z":{"type":"string","enum":["a","b"]},
        "a":{"type":"array","items":{"oneOf":[{"const":"k","title":"One","description":"choice"}]}}
    }}}))
    .unwrap();
    assert_eq!(
        ask["fields"][0],
        json!({"key":"a","multiple":true,"options":[{"value":"k","label":"One","description":"choice"}]})
    );
    assert_eq!(ask["fields"][1]["options"][1]["value"], "b");
    assert!(form(&json!({"url":"invalid"})).is_none());
}
