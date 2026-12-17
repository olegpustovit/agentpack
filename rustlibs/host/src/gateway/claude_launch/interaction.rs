use super::{elicitation::Form, *};
use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) const STALE: Failure = (409, "This request is no longer waiting for an answer.");
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy)]
pub(in super::super) enum Kind {
    Permission,
    Elicitation,
}

impl Kind {
    pub(super) fn invalid(self) -> Failure {
        (
            400,
            match self {
                Self::Permission => "invalid permission answer",
                Self::Elicitation => "invalid elicitation answer",
            },
        )
    }
}

#[derive(Default)]
pub(super) struct Broker(Mutex<State>);

#[derive(Default)]
struct State {
    stopped: bool,
    pending: Option<Pending>,
}

struct Pending {
    id: String,
    choices: Choices,
    until: Instant,
    answer: mpsc::SyncSender<Answer>,
}

struct Answer {
    value: String,
    reply: Value,
}

enum Choices {
    Permission(Vec<String>),
    Elicitation(Form),
}

impl Kind {
    pub(super) fn read(self, request: &mut Request) -> Result<(String, String), Failure> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Permission {
            request_id: String,
            option_id: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Elicitation {
            elicitation_id: String,
            value: String,
        }

        let invalid = self.invalid();
        let limit = match self {
            Self::Permission => 4096,
            Self::Elicitation => 64 * 1024,
        };
        let mut bytes = Vec::new();
        request
            .as_reader()
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid)?;
        if bytes.len() as u64 > limit {
            return Err(invalid);
        }
        let (id, value) = match self {
            Self::Permission => {
                let input: Permission = serde_json::from_slice(&bytes).map_err(|_| invalid)?;
                if !valid_id(&input.option_id) {
                    return Err(invalid);
                }
                (input.request_id, input.option_id)
            }
            Self::Elicitation => {
                let input: Elicitation = serde_json::from_slice(&bytes).map_err(|_| invalid)?;
                (input.elicitation_id, input.value)
            }
        };
        if !valid_id(&id) {
            return Err(invalid);
        }
        Ok((id, value))
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

#[derive(Serialize)]
struct Choice<'a> {
    id: &'a str,
    label: &'a str,
    kind: &'a str,
}

impl Broker {
    pub(super) fn permission(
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
        let Some((id, answer)) = self.wait(
            "permission",
            Choices::Permission(choices.iter().map(|choice| choice.id.to_owned()).collect()),
            |id| append("permission_request", json!({
                "requestId": id, "toolCallId": call_id, "tool": tool, "summary": summary, "options": choices,
            })),
        )? else {
            return Ok(json!({"outcome":{"outcome":"cancelled"}}));
        };
        if let Some(Answer { value, reply }) = answer {
            append(
                "permission_result",
                json!({"requestId":id,"optionId":value}),
            )?;
            Ok(reply)
        } else {
            append(
                "permission_result",
                json!({"requestId":id,"outcome":"cancelled"}),
            )?;
            Ok(json!({"outcome":{"outcome":"cancelled"}}))
        }
    }

    pub(super) fn elicitation(
        &self,
        params: &Value,
        mut append: impl FnMut(&'static str, Value) -> Result<(), Failure>,
    ) -> Result<Value, Failure> {
        let Some(form) = Form::parse(params) else {
            return Ok(json!({"action":"cancel"}));
        };
        let mut payload = json!({"prompt":params["message"],"fields":form.fields});
        // A form has to fit in the initial conversation replay as a single event.
        if payload.to_string().len() > 64 * 1024 {
            return Ok(json!({"action":"cancel"}));
        }
        let Some((id, answer)) = self.wait("elicitation", Choices::Elicitation(form), |id| {
            payload["elicitationId"] = json!(id);
            append("elicitation", payload)
        })?
        else {
            return Ok(json!({"action":"cancel"}));
        };
        if let Some(Answer { value, reply }) = answer {
            append(
                "elicitation_result",
                json!({"elicitationId":id,"value":value}),
            )?;
            Ok(reply)
        } else {
            append(
                "elicitation_result",
                json!({"elicitationId":id,"cancelled":true}),
            )?;
            Ok(json!({"action":"cancel"}))
        }
    }

    fn wait(
        &self,
        prefix: &str,
        choices: Choices,
        publish: impl FnOnce(&str) -> Result<(), Failure>,
    ) -> Result<Option<(String, Option<Answer>)>, Failure> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| PROMPT_FAILED)?;
        let id = format!("{prefix}-{}", hex(&random));
        let (answer, replies) = mpsc::sync_channel(1);
        let until = Instant::now() + TIMEOUT;
        {
            let mut state = self.0.lock().unwrap();
            if state.stopped {
                return Ok(None);
            }
            state.pending = Some(Pending {
                id: id.clone(),
                choices,
                until,
                answer,
            });
        }
        let published = publish(&id);
        let selected = if published.is_ok() {
            replies
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .ok()
        } else {
            None
        };
        self.0.lock().unwrap().pending = None;
        published?;
        Ok(Some((id, selected)))
    }

    pub(super) fn answer(&self, kind: Kind, id: &str, value: String) -> Result<(), Failure> {
        let mut state = self.0.lock().unwrap();
        let pending = state
            .pending
            .as_ref()
            .filter(|pending| pending.id == id && Instant::now() < pending.until)
            .ok_or(STALE)?;
        let reply = match (&pending.choices, kind) {
            (Choices::Permission(options), Kind::Permission) if options.contains(&value) => {
                json!({"outcome":{"outcome":"selected","optionId":value}})
            }
            (Choices::Permission(_), Kind::Permission) => return Err(kind.invalid()),
            (Choices::Elicitation(form), Kind::Elicitation) => {
                let content = form.content(&value).ok_or_else(|| kind.invalid())?;
                json!({"action":"accept","content":content})
            }
            _ => return Err(STALE),
        };
        let pending = state.pending.take().unwrap();
        pending
            .answer
            .try_send(Answer { value, reply })
            .map_err(|_| STALE)
    }

    pub(super) fn stop(&self) {
        let mut state = self.0.lock().unwrap();
        state.stopped = true;
        state.pending = None;
    }
}
