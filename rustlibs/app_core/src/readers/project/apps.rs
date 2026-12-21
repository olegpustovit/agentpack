use super::{Target, decode, encode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use ureq::http::Method;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Spec {
    pub run: Box<str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prepare: Vec<Box<str>>,
    #[serde(skip_serializing_if = "str_empty")]
    pub cwd: Box<str>,
    #[serde(skip_serializing_if = "str_empty")]
    pub url_path: Box<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_identity: Option<Box<str>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<Box<str>, Box<str>>,
}

fn str_empty(text: &str) -> bool {
    text.is_empty()
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct App {
    pub name: Box<str>,
    #[serde(flatten)]
    pub spec: Spec,
    pub instance: Option<Instance>,
    pub instances: Vec<Copy>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Copy {
    pub directory: Box<str>,
    pub branch: Box<str>,
    pub own: bool,
    #[serde(flatten)]
    pub instance: Instance,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Instance {
    pub state: Box<str>,
    pub url: Option<Box<str>>,
    pub run_id: Option<Box<str>>,
}

impl Instance {
    pub fn state_label(&self) -> &'static str {
        match self.state.as_ref() {
            "preparing" => "Preparing",
            "starting" => "Starting",
            "running" => "Running",
            "stopping" => "Stopping",
            "failed" => "Failed",
            _ => "Stopped",
        }
    }

    pub fn running(&self) -> bool {
        self.state.as_ref() == "running"
    }
    pub fn busy(&self) -> bool {
        matches!(self.state.as_ref(), "preparing" | "starting" | "stopping")
    }

    pub(super) fn check_url(&mut self) {
        if self
            .url
            .as_deref()
            .is_some_and(|url| !super::super::system_actions::browser_address(url))
        {
            self.url = None;
        }
    }
}

pub enum AppAction {
    Run {
        name: Box<str>,
        directory: Box<str>,
        start: bool,
    },
    Edit {
        name: Box<str>,
        spec: Option<Spec>,
    },
    Logs {
        name: Box<str>,
        directory: Box<str>,
        run_id: Option<Box<str>>,
    },
}

pub enum AppReply {
    Changed(super::Apps),
    Logs {
        name: Box<str>,
        lines: Vec<Box<str>>,
        truncated: bool,
    },
}

pub fn valid_app_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 63
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Client {
    pub fn project_app_action(
        &mut self,
        place: &Target,
        action: AppAction,
    ) -> Result<AppReply, Error> {
        let name = match &action {
            AppAction::Run { name, .. }
            | AppAction::Edit { name, .. }
            | AppAction::Logs { name, .. } => name,
        };
        if !valid_app_name(name) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let path = format!("/api/projects/apps/{name}");
        match action {
            AppAction::Run {
                directory, start, ..
            } => {
                let command = if start { "start" } else { "stop" };
                self.project_write(
                    place,
                    Method::POST,
                    &format!("{path}/{command}"),
                    json!({"directory":directory}),
                )?;
            }
            AppAction::Edit { spec, .. } => {
                self.project_write(
                    place,
                    Method::PUT,
                    &path,
                    json!({"directory":place.directory,"app":spec}),
                )?;
            }
            AppAction::Logs {
                name,
                directory,
                run_id,
            } => {
                #[derive(Default, Deserialize)]
                #[serde(default)]
                struct Tail {
                    text: Box<str>,
                    truncated: bool,
                }
                let mut url = format!(
                    "{path}/logs?directory={}&max_bytes=32768",
                    encode(&directory)
                );
                if let Some(run) = &run_id {
                    url.push_str("&run_id=");
                    url.push_str(&encode(run));
                }
                let tail: Tail =
                    decode(self.read(&url, Some(&place.machine), Timeout::Default)?)?;
                return Ok(AppReply::Logs {
                    name,
                    lines: tail.text.lines().map(Box::from).collect(),
                    truncated: tail.truncated,
                });
            }
        }
        self.project_apps(place).map(AppReply::Changed)
    }
}

#[test]
fn project_app_updates_preserve_the_port_and_existing_configuration() {
    let spec: Spec =
        serde_json::from_str(r#"{"run":"fixture","port":4321,"env":{"PORT_HINT":"hint"}}"#)
            .unwrap();
    assert!(valid_app_name("demo-1"));
    assert!(!valid_app_name("../demo"));
    assert_eq!(
        serde_json::to_value(spec).unwrap(),
        json!({"run":"fixture","port":4321,"env":{"PORT_HINT":"hint"}})
    );
}
