use super::*;
use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const STALE: Failure = (409, "This request is no longer waiting for an answer.");
const INVALID: Failure = (400, "invalid permission answer");
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Broker(Mutex<State>);

#[derive(Default)]
struct State {
    stopped: bool,
    pending: Option<Pending>,
}

struct Pending {
    id: String,
    choices: Vec<String>,
    until: Instant,
    answer: mpsc::SyncSender<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    request_id: String,
    option_id: String,
}

impl Answer {
    pub(super) fn read(request: &mut Request) -> Result<Self, Failure> {
        const LIMIT: u64 = 4096;
        let mut bytes = Vec::new();
        request
            .as_reader()
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() as u64 > LIMIT {
            return Err(INVALID);
        }
        let answer: Self = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if !valid_id(&answer.request_id) || !valid_id(&answer.option_id) {
            return Err(INVALID);
        }
        Ok(answer)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

#[derive(Serialize)]
struct Choice<'a> {
    id: &'a str,
    label: &'a str,
    kind: &'a str,
}

impl Broker {
    pub(super) fn ask(
        &self,
        params: &Value,
        mut append: impl FnMut(&'static str, Value) -> Result<(), Failure>,
    ) -> Result<Value, Failure> {
        let call = &params["toolCall"];
        let call_id = call["toolCallId"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or(PROMPT_FAILED)?;
        let mut choices: Vec<Choice<'_>> = Vec::new();
        let options = params["options"]
            .as_array()
            .filter(|options| !options.is_empty() && options.len() <= 16)
            .ok_or(PROMPT_FAILED)?;
        for option in options {
            let id = option["optionId"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or(PROMPT_FAILED)?;
            if choices.iter().any(|choice| choice.id == id) {
                return Err(PROMPT_FAILED);
            }
            let label = option["name"]
                .as_str()
                .filter(|name| name.len() <= 1024)
                .ok_or(PROMPT_FAILED)?;
            let kind = option["kind"]
                .as_str()
                .filter(|kind| {
                    matches!(
                        *kind,
                        "allow_once" | "allow_always" | "reject_once" | "reject_always"
                    )
                })
                .ok_or(PROMPT_FAILED)?;
            choices.push(Choice { id, label, kind });
        }
        let summary = call["title"].as_str().unwrap_or_default();
        let tool = call["kind"].as_str().unwrap_or_default();
        if summary.len() > 4096 || tool.len() > 64 {
            return Err(PROMPT_FAILED);
        }
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| PROMPT_FAILED)?;
        let id = format!("permission-{}", hex(&random));
        let (answer, replies) = mpsc::sync_channel(1);
        let until = Instant::now() + TIMEOUT;
        {
            let mut state = self.0.lock().unwrap();
            if state.stopped {
                return Err(PROMPT_FAILED);
            }
            state.pending = Some(Pending {
                id: id.clone(),
                choices: choices.iter().map(|choice| choice.id.to_owned()).collect(),
                until,
                answer,
            });
        }
        let published = append(
            "permission_request",
            json!({
                "requestId": id, "toolCallId": call_id, "tool": tool, "summary": summary, "options": choices,
            }),
        );
        let selected = if published.is_ok() {
            replies
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .ok()
        } else {
            None
        };
        self.0.lock().unwrap().pending = None;
        published?;
        if let Some(option) = selected {
            append(
                "permission_result",
                json!({"requestId":id,"optionId":option}),
            )?;
            Ok(json!({"outcome":{"outcome":"selected","optionId":option}}))
        } else {
            append(
                "permission_result",
                json!({"requestId":id,"outcome":"cancelled"}),
            )?;
            Ok(json!({"outcome":{"outcome":"cancelled"}}))
        }
    }

    pub(super) fn answer(&self, answer: Answer) -> Result<(), Failure> {
        let mut state = self.0.lock().unwrap();
        let pending = state
            .pending
            .as_ref()
            .filter(|pending| pending.id == answer.request_id && Instant::now() < pending.until)
            .ok_or(STALE)?;
        if !pending.choices.contains(&answer.option_id) {
            return Err(INVALID);
        }
        let pending = state.pending.take().unwrap();
        pending.answer.try_send(answer.option_id).map_err(|_| STALE)
    }

    pub(super) fn stop(&self) {
        let mut state = self.0.lock().unwrap();
        state.stopped = true;
        state.pending = None;
    }
}
