use super::{Target, decode, encode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use ureq::http::Method;

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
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

#[derive(Clone, Serialize, Default, Deserialize)]
#[serde(default)]
pub struct App {
    pub name: Box<str>,
    #[serde(flatten)]
    pub spec: Spec,
    pub instance: Option<Instance>,
    pub instances: Vec<Copy>,
}

#[derive(Clone, Serialize, Default, Deserialize)]
#[serde(default)]
pub struct Copy {
    pub directory: Box<str>,
    pub branch: Box<str>,
    pub own: bool,
    #[serde(flatten)]
    pub instance: Instance,
}

#[derive(Clone, Serialize, Default, Deserialize)]
#[serde(default)]
pub struct Instance {
    pub state: Box<str>,
    pub url: Option<Box<str>>,
    pub run_id: Option<Box<str>>,
    pub port: Option<u16>,
    pub exit_code: Option<i32>,
    pub error_code: Option<Box<str>>,
    pub trace_id: Option<Box<str>>,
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

    pub fn failure_label(&self) -> &'static str {
        match self.error_code.as_deref() {
            Some(code) if code.starts_with("prepare") => "Prepare failed",
            Some("timeout") => "Timed out",
            Some("port_busy") => "Port is busy",
            _ => "Failed",
        }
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
    Rename {
        name: Box<str>,
        previous: Box<str>,
        spec: Spec,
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
        run_id: Option<Box<str>>,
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
            | AppAction::Rename { name, .. }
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
            AppAction::Rename { previous, name, spec } => {
                if !valid_app_name(&previous) || previous == name {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                let apps = self.project_apps(place)?;
                if apps.read_only() || !apps.apps.iter().any(|app| app.name == previous) {
                    return Err(ErrorKind::Status(409).into());
                }
                if let Some(app) = apps.apps.iter().find(|app| app.name == name) {
                    if app.spec != spec { return Err(ErrorKind::Status(409).into()); }
                } else {
                    self.project_write(place, Method::PUT, &path, json!({"directory":place.directory,"app":spec}))?;
                }
                self.project_write(place, Method::PUT, &format!("/api/projects/apps/{previous}"), json!({"directory":place.directory,"app":null}))?;
            }
            AppAction::Logs {
                name,
                directory,
                run_id,
            } => {
                #[derive(Default, Deserialize)]
                #[serde(default)]
                struct Tail {
                    run_id: Box<str>,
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
                if !tail.run_id.is_empty() && run_id.as_ref().is_some_and(|run| *run != tail.run_id) {
                    return Err(ErrorKind::Status(409).into());
                }
                return Ok(AppReply::Logs {
                    name,
                    run_id,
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
