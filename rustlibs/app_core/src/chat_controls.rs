use crate::client::{Client, Error, ErrorKind};
use crate::conversation::GoalLimits;
use crate::images::{Attachment, UploadError, ATTACHMENT_LIMIT};
use crate::intents::{GoalMethod, Kind};
use crate::store::{Request, RequestField, RequestFieldKind, RequestKind, RequestOption};
use serde_json::{json, Value};

#[derive(Default)]
pub struct Controls {
    pub requests: Vec<Request>,
    pub queue: Vec<QueuedPrompt>,
    pub plan: Vec<crate::conversation::PlanStep>,
    /// The worker cannot save the history now.
    pub unsaved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPrompt {
    pub id: Box<str>,
    pub text: Box<str>,
    pub files: Vec<Box<str>>,
    pub steering: bool,
}

pub(crate) fn sign_in(payload: &Value) -> Option<Request> {
    let harness = payload["harness"]
        .as_str()
        .filter(|harness| crate::conversation::valid_id(harness))?;
    Some(Request {
        id: harness.into(),
        kind: RequestKind::SignIn,
        title: "Sign in to continue this chat.".into(),
        detail: payload["description"].as_str().map(Box::from),
        fields: Vec::new(),
        options: payload["methods"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|method| {
                let id = method["id"].as_str()?;
                Some(RequestOption {
                    id: id.into(),
                    label: method["label"].as_str().unwrap_or(id).into(),
                    primary: true,
                    ..RequestOption::default()
                })
            })
            .collect(),
        ..Request::default()
    })
}

pub(crate) fn request(item: &Value) -> Option<Request> {
    let data = &item["data"];
    let permission = item["kind"] == "permission";
    let id = data[if permission {
        "requestId"
    } else {
        "elicitationId"
    }]
    .as_str()?;
    let options = if permission {
        data["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let id = option["id"].as_str().or(option["optionId"].as_str())?;
                let mut label = option["label"]
                    .as_str()
                    .or(option["name"].as_str())
                    .unwrap_or(id);
                let kind = option["kind"].as_str().unwrap_or(id);
                let remembered = matches!(
                    kind,
                    "allow_always" | "allow-always" | "reject_always" | "reject-always"
                );
                let primary = matches!(kind, "allow_once" | "allow-once")
                    || matches!(label, "Yes" | "Allow once" | "Allow");
                if label == "Yes" {
                    label = if remembered {
                        "Always allow"
                    } else {
                        "Allow once"
                    };
                }
                if label == "No" {
                    label = "Reject";
                }
                Some(RequestOption {
                    id: id.into(),
                    label: label.into(),
                    primary,
                    remembered,
                    ..RequestOption::default()
                })
            })
            .collect()
    } else {
        data["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, label)| {
                let label = label.as_str()?;
                Some(RequestOption {
                    id: data["optionIds"][i].as_str().unwrap_or(label).into(),
                    label: label.into(),
                    ..RequestOption::default()
                })
            })
            .collect()
    };
    let schema = &data["requestedSchema"];
    let mut fields: Vec<RequestField> = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, field)| {
            let required = schema["required"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|field| field.as_str() == Some(id)));
            let kind = if let Some(options) = field["enum"].as_array() {
                RequestFieldKind::Choices(
                    options
                        .iter()
                        .filter_map(|value| {
                            let label = value.as_str()?;
                            Some(RequestOption {
                                id: label.into(),
                                label: label.into(),
                                ..RequestOption::default()
                            })
                        })
                        .collect(),
                )
            } else {
                match field["type"].as_str() {
                    Some("boolean") => RequestFieldKind::Boolean,
                    Some("number" | "integer") => RequestFieldKind::Number,
                    _ => RequestFieldKind::Text,
                }
            };
            RequestField {
                id: id.as_str().into(),
                label: field["title"].as_str().unwrap_or(id).into(),
                kind,
                required,
                text: field["description"].as_str().unwrap_or_default().into(),
                multiple: false,
            }
        })
        .collect();
    if fields.is_empty() {
        fields.extend(
            data["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|field| {
                    let id = field["key"].as_str()?;
                    let choices = field["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|choice| {
                            let value = choice["value"].as_str()?;
                            Some(RequestOption {
                                id: value.into(),
                                label: choice["label"].as_str().unwrap_or(value).into(),
                                text: choice["description"].as_str().unwrap_or_default().into(),
                                ..RequestOption::default()
                            })
                        })
                        .collect::<Vec<_>>();
                    let kind = if choices.is_empty() {
                        RequestFieldKind::Text
                    } else {
                        RequestFieldKind::Choices(choices)
                    };
                    Some(RequestField {
                        id: id.into(),
                        label: field["title"].as_str().unwrap_or(if field["description"].is_string() { "" } else { id }).into(),
                        kind,
                        text: field["description"].as_str().unwrap_or_default().into(),
                        multiple: field["multiple"] == true,
                        required: false,
                    })
                }),
        );
    }
    Some(Request {
        id: id.into(),
        kind: if permission {
            RequestKind::Permission
        } else {
            RequestKind::Elicitation
        },
        title: data[if permission { "tool" } else { "prompt" }]
            .as_str()
            .unwrap_or(if permission {
                "Permission"
            } else {
                "Input needed"
            })
            .into(),
        detail: permission
            .then(|| data["summary"].as_str())
            .flatten()
            .map(Box::from),
        options,
        fields,
        multiple: data["allowMultiple"] == true,
        // Older workers logged the address as the prompt.
        link: data["agentElicitationId"].as_str().and_then(|_| data["url"].as_str().or(data["prompt"].as_str())).map(Box::from),
    })
}

#[derive(Clone)]
pub enum Input {
    Text(String),
    Number(f64),
    Boolean(bool),
    List(Vec<Box<str>>),
}

/// Several answers as the gateway takes them.
pub fn list(ids: &[&str]) -> Box<str> { json!(ids).to_string().into() }

#[derive(Clone)]
pub enum Operation {
    Goal(GoalChange),
    Configure { key: Box<str>, value: crate::chat_config::Selection },
    Prompt {
        text: Box<str>,
        files: Vec<Attachment>,
        steer: bool,
        image_supported: Option<bool>,
    },
    RepeatPrompt { text: Box<str>, files: Box<crate::prompt::RecordedFiles> },
    Queue {
        id: Box<str>,
        send_now: bool,
    },
    EditQueue { id: Box<str>, text: Box<str> },
    /// Ends the running turn.
    Stop,
    /// Ends one subagent.
    StopHelper(Box<str>),
    /// Restores the files a turn changed.
    Revert(usize),
    /// The chat carries on with this agent.
    ContinueWith(Box<str>),
    Permission {
        request_id: Box<str>,
        option_id: Box<str>,
    },
    Elicitation {
        request_id: Box<str>,
        value: Box<str>,
    },
    Form {
        request_id: Box<str>,
        values: Vec<(Box<str>, Input)>,
    },
}

#[derive(Clone)]
pub enum GoalChange {
    Save {
        edit: bool,
        objective: Box<str>,
        checks: Box<str>,
        limits: GoalLimits,
    },
    Pause,
    Resume,
    Clear,
}

impl Operation {
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Self::Permission { request_id, .. }
            | Self::Elicitation { request_id, .. }
            | Self::Form { request_id, .. } => Some(request_id),
            _ => None,
        }
    }

    pub fn prepare(
        &self,
        client: &mut Client,
        node: &str,
        session: &str,
    ) -> Result<(Kind, String), Error> {
        let session = Box::<str>::from(session);
        let (kind, body) = match self {
            Self::Prompt {
                text,
                files,
                steer,
                image_supported,
            } => {
                if files.len() > 32 {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                let upload_error = |error| match error {
                    UploadError::Gateway(error) => error,
                    UploadError::File(_) | UploadError::TooLarge(_) => {
                        ErrorKind::InvalidResponse.into()
                    }
                };
                if !files.is_empty() {
                    client.check_upload(&session).map_err(upload_error)?;
                }
                let mut uploaded = Vec::with_capacity(files.len());
                let mut remaining = ATTACHMENT_LIMIT;
                for file in files {
                    let bytes = file.read(remaining).map_err(upload_error)?;
                    remaining -= bytes.len() as u64;
                    uploaded.push(
                        client
                            .upload_attachment(node, &session, &bytes)
                            .map_err(upload_error)?,
                    );
                }
                let attachments: Vec<_> = files
                    .iter()
                    .zip(&uploaded)
                    .map(|(file, uploaded)| crate::prompt::Attachment {
                        sha: &uploaded.sha,
                        mime: &uploaded.mime,
                        name: Some(file.name()),
                        width: uploaded.dimensions.map_or(0, |d| u64::from(d.0)),
                        height: uploaded.dimensions.map_or(0, |d| u64::from(d.1)),
                    })
                    .collect();
                let (route, mut body) =
                    crate::prompt::request(text, &attachments, *image_supported, None);
                if *steer {
                    body["steer"] = json!(true);
                }
                let kind = if route == "prompt/images" {
                    Kind::PromptImages { session }
                } else {
                    Kind::Prompt { session }
                };
                (kind, body)
            }
            Self::RepeatPrompt { text, files } => files.prepare(session, text)?,
            Self::Configure { key, value } => (Kind::Configure { session }, json!({"key": key, "value": value})),
            Self::Goal(change) => {
                let (action, body) = match change {
                    GoalChange::Save {
                        edit,
                        objective,
                        checks,
                        limits,
                    } => (
                        if *edit {
                            GoalMethod::Edit
                        } else {
                            GoalMethod::Create
                        },
                        json!({"objective": objective, "checks": checks, "limits": limits}),
                    ),
                    GoalChange::Pause => (GoalMethod::Edit, json!({"action": "pause"})),
                    GoalChange::Resume => (GoalMethod::Edit, json!({"action": "resume"})),
                    GoalChange::Clear => (GoalMethod::Clear, json!({})),
                };
                (Kind::Goal { session, action }, body)
            }
            Self::Queue { id, send_now } => (
                if *send_now {
                    Kind::QueueSteer {
                        session,
                        queue: id.clone(),
                    }
                } else {
                    Kind::QueueRemove {
                        session,
                        queue: id.clone(),
                    }
                },
                json!({}),
            ),
            Self::EditQueue { id, text } => (Kind::QueueEdit { session, queue: id.clone() }, json!({"text": text})),
            Self::Stop => (Kind::Stop { session }, json!({})),
            Self::StopHelper(id) => (Kind::Stop { session }, json!({"subagent": id})),
            Self::Revert(turn) => (Kind::Revert { session }, json!({"turn": turn})),
            Self::ContinueWith(harness) => (Kind::Harness { session }, json!({"harness": harness})),
            Self::Permission {
                request_id,
                option_id,
            } => (
                Kind::Permission { session },
                json!({"request_id": request_id, "option_id": option_id}),
            ),
            Self::Elicitation { request_id, value } => (
                Kind::Elicitation { session },
                json!({"elicitation_id": request_id, "value": value}),
            ),
            Self::Form { request_id, values } => {
                let values: serde_json::Map<String, Value> = values
                    .iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Input::Text(text) => json!(text),
                            Input::Number(number) => json!(number),
                            Input::Boolean(value) => json!(value),
                            Input::List(ids) => json!(ids),
                        };
                        (key.to_string(), value)
                    })
                    .collect();
                (
                    Kind::Elicitation { session },
                    json!({"elicitation_id": request_id, "value": Value::Object(values).to_string()}),
                )
            }
        };
        Ok((kind, body.to_string()))
    }
}
