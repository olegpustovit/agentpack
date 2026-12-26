use serde_json::Value;

pub(crate) fn usage(payload: &Value) -> Option<(f64, u64, u64)> {
    let used = payload["used"].as_f64().or_else(|| payload["contextTokens"].as_f64())?;
    let limit = payload["size"].as_f64().or_else(|| payload["contextLimit"].as_f64())?;
    (used >= 0.0 && limit > 0.0).then(|| ((used / limit).min(1.0), used as u64, limit as u64))
}

// shortcut: estimates tokens from UTF-16 length until agents expose a breakdown.
pub(crate) fn parts(events: &[Value], used: u64) -> [u64; 3] {
    let start = events
        .iter()
        .rposition(|event| {
            event["kind"] == "compaction" && event["payload"]["status"] == "completed"
        })
        .map_or(0, |index| index + 1);
    let mut messages = 0;
    let mut tools = 0;
    let mut tool_inputs = std::collections::BTreeMap::<(&str, Option<&str>), (Vec<&str>, u64)>::new();
    let mut after_prompt = false;
    for event in &events[start..] {
        let kind = event["kind"].as_str().unwrap_or_default();
        let payload = &event["payload"];
        if std::mem::replace(&mut after_prompt, kind == "prompt") && kind == "user_message_chunk" {
            continue;
        }
        if !payload["_subagent"].is_null() {
            continue;
        }
        match kind {
            "prompt" | "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk" => {
                let text = payload["text"]
                    .as_str()
                    .or(payload["text"]["text"].as_str())
                    .unwrap_or_default();
                let images = payload["images"].as_array().map_or(0, Vec::len)
                    + usize::from(!payload["image"].is_null());
                messages += tokens(text.encode_utf16().count()) + 1500 * images as u64;
            }
            "tool_call" | "tool_call_update" => {
                let mut carried = Vec::new();
                collect_strings(&payload["rawInput"], &mut carried);
                // A previewed output still cost the agent its whole size.
                let whole = payload["fullOutput"]["size"].as_u64().unwrap_or_default();
                if whole == 0 {
                    for field in ["rawOutput", "output"] {
                        collect_strings(&payload[field], &mut carried);
                    }
                    for block in payload["content"].as_array().into_iter().flatten() {
                        if block["type"] != "diff" {
                            collect_strings(block, &mut carried);
                        }
                    }
                }
                if let Some(id) = payload["toolCallId"].as_str() {
                    let (inputs, output) = tool_inputs
                        .entry((id, payload["_subagent"].as_str()))
                        .or_default();
                    inputs.append(&mut carried);
                    *output = (*output).max(whole);
                } else {
                    tools += tool_tokens(&mut carried) + tokens(whole as usize);
                }
            }
            _ => {}
        }
    }
    for (strings, output) in tool_inputs.values_mut() {
        tools += tool_tokens(strings) + tokens(*output as usize);
    }
    if messages + tools > used {
        let scale = used as f64 / (messages + tools) as f64;
        messages = (messages as f64 * scale).round() as u64;
        tools = ((tools as f64 * scale).round() as u64).min(used - messages);
    }
    [messages, tools, used - messages - tools]
}

fn tokens(chars: usize) -> u64 {
    chars.div_ceil(4) as u64
}

fn collect_strings<'a>(value: &'a Value, strings: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => strings.push(text),
        Value::Array(values) => values
            .iter()
            .for_each(|value| collect_strings(value, strings)),
        Value::Object(values) => values
            .values()
            .for_each(|value| collect_strings(value, strings)),
        _ => {}
    }
}

fn tool_tokens(strings: &mut [&str]) -> u64 {
    strings.sort_unstable_by_key(|text| std::cmp::Reverse(text.len()));
    let mut chars = 0;
    for (index, text) in strings.iter().enumerate() {
        if !strings[..index].iter().any(|longer| longer.contains(text)) {
            chars += text.encode_utf16().count();
        }
    }
    tokens(chars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn context_restarts_after_successful_compaction() {
        fn message(n: usize) -> Value {
            json!({"kind":"agent_message_chunk","payload":{"text":{"text":"x".repeat(n)}}})
        }
        let events = [
            message(4_000),
            json!({"kind":"compaction","payload":{"status":"completed"}}),
            json!({"kind":"compaction","payload":{"status":"failed"}}),
            message(400),
            message(400),
        ];
        assert_eq!(parts(&events, 10_000), [200, 0, 9_800]);
    }

    #[test]
    fn context_counts_tool_text_once_and_skips_diff_blocks() {
        let command = "x".repeat(4_000);
        let echoed = format!("Action: exec {command}");
        let events = [
            json!({"kind":"tool_call","payload":{"toolCallId":"a","rawInput":{"command":command},
            "content":[{"type":"content","content":{"type":"text","text":echoed}},
            {"type":"diff","oldText":"y".repeat(8_000),"newText":"z"}]}}),
            json!({"kind":"tool_call_update","payload":{"toolCallId":"a","rawOutput":"w".repeat(400)}}),
        ];
        let count = parts(&events, 5_000)[1];
        let once = tokens(echoed.len() + 400);
        assert!((once..once + 5).contains(&count));
    }

    #[test]
    fn context_caps_estimates_at_reported_usage() {
        let events = [
            json!({"kind":"agent_message_chunk","payload":{"text":"1234"}}),
            json!({"kind":"tool_call","payload":{"rawOutput":"1234"}}),
        ];
        assert_eq!(parts(&events, 1), [1, 0, 0]);
    }
}
