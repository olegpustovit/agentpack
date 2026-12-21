use super::{decode, settings::PublicAccess};
use crate::client::{Client, Error, ErrorKind, Options};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use ureq::http::{Method, Uri};

#[derive(Deserialize)]
pub struct LoginStep {
    pub id: Box<str>,
    pub state: LoginState,
    #[serde(default)]
    pub url: Box<str>,
    #[serde(default)]
    pub code: Box<str>,
    #[serde(default)]
    pub input: Box<str>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoginState {
    Waiting,
    Done,
    Failed,
}

pub enum AgentLogin<'a> {
    Start(&'a str),
    Status(&'a str),
    Submit(&'a str, &'a str),
    Cancel(&'a str),
    SignOut,
}

pub enum PublicChange<'a> {
    Check(&'a str),
    Enable(&'a str),
    Disable,
}

pub enum PublicResult {
    Verified(Box<str>),
    Changed(PublicAccess),
}

impl Client {
    pub fn agent_login(
        &mut self,
        harness: &str,
        node: Option<&str>,
        action: AgentLogin<'_>,
    ) -> Result<Option<LoginStep>, Error> {
        let harness = component(harness)?;
        let base = format!("/api/agents/{harness}/login");
        let (method, path, body, returns_step) = match action {
            AgentLogin::Start(method) => (Method::POST, base, Some(json!({"method":method})), true),
            AgentLogin::Status(id) => (
                Method::GET,
                format!("{base}/{}", component(id)?),
                None,
                true,
            ),
            AgentLogin::Submit(id, input) => (
                Method::POST,
                format!("{base}/{}", component(id)?),
                Some(json!({"input":input})),
                true,
            ),
            AgentLogin::Cancel(id) => (
                Method::DELETE,
                format!("{base}/{}", component(id)?),
                None,
                false,
            ),
            AgentLogin::SignOut => (
                Method::POST,
                format!("/api/agents/{harness}/logout"),
                None,
                false,
            ),
        };
        let body = body.map(|body| body.to_string());
        let options = Options {
            node,
            timeout: Some(Duration::from_secs(15)),
            ..Options::default()
        };
        let response = self.request(method, &path, body.as_deref().map(str::as_bytes), options)?;
        if !returns_step {
            return Ok(None);
        }
        let mut step: LoginStep = decode(response)?;
        if step.state != LoginState::Waiting || !browser_address(&step.url) {
            step.url = Box::default();
        }
        if step.state != LoginState::Waiting {
            step.code = Box::default();
        }
        Ok(Some(step))
    }

    pub fn change_sharing(&mut self, enabled: bool) -> Result<(), Error> {
        self.request(
            Method::POST,
            "/api/settings/sharing",
            Some(if enabled {
                br#"{"enabled":true}"#
            } else {
                br#"{"enabled":false}"#
            }),
            Options {
                timeout: Some(Duration::from_secs(15)),
                ..Options::default()
            },
        )?;
        Ok(())
    }

    pub fn change_public(&mut self, change: PublicChange<'_>) -> Result<PublicResult, Error> {
        let check = matches!(change, PublicChange::Check(_));
        let body = match change {
            PublicChange::Check(origin) => {
                json!({"enabled":true,"origin":origin,"check_only":true})
            }
            PublicChange::Enable(origin) => json!({"enabled":true,"origin":origin}),
            PublicChange::Disable => json!({"enabled":false}),
        }
        .to_string();
        let response = self.request(
            Method::POST,
            "/api/settings/public",
            Some(body.as_bytes()),
            Options {
                timeout: Some(Duration::from_secs(30)),
                ..Options::default()
            },
        )?;
        public_result(response.bytes, check).ok_or(Error {
            kind: ErrorKind::InvalidResponse,
            trace: response.trace,
        })
    }

    pub fn sign_out_everywhere(&mut self) -> Result<(), Error> {
        if self.auth() == crate::auth::Auth::SignedOut {
            return Ok(());
        }
        match self.request(
            Method::POST,
            "/api/logout-all",
            None,
            Options {
                timeout: Some(Duration::from_secs(15)),
                ..Options::default()
            },
        ) {
            Ok(_) => self.clear_token().map_err(Error::from),
            Err(error) if error.kind == ErrorKind::SignedOut => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn component(value: &str) -> Result<&str, ErrorKind> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(ErrorKind::InvalidResponse);
    }
    Ok(value)
}

pub(crate) fn browser_address(value: &str) -> bool {
    value
        .parse::<Uri>()
        .is_ok_and(|uri| matches!(uri.scheme_str(), Some("https" | "http")) && uri.host().is_some())
}

fn public_result(bytes: &[u8], check: bool) -> Option<PublicResult> {
    #[derive(Deserialize)]
    struct Line {
        ok: Option<bool>,
        error: Option<String>,
        verified_origin: Option<Box<str>>,
        public: Option<PublicAccess>,
    }
    let mut result = None;
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    {
        let line: Line = serde_json::from_slice(line).ok()?;
        if line.ok == Some(false) || line.error.is_some() {
            return None;
        }
        if check {
            if let Some(origin) = line
                .verified_origin
                .filter(|origin| origin.starts_with("https://") && browser_address(origin))
            {
                result = Some(PublicResult::Verified(origin));
            }
        } else if let Some(public) = line.public {
            result = Some(PublicResult::Changed(public));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_requires_a_complete_successful_verification() {
        let verified = br#"{"verified_origin":"https://demo.example.test"}"#;
        assert!(matches!(
            public_result(verified, true),
            Some(PublicResult::Verified(_))
        ));
        assert!(public_result(verified, false).is_none());
        assert!(public_result(
            b"{\"verified_origin\":\"https://demo.example.test\"}\n{\"ok\":false}\n",
            true
        )
        .is_none());
        assert!(public_result(
            b"{\"verified_origin\":\"https://demo.example.test\"}\n{",
            true
        )
        .is_none());
        assert!(public_result(br#"{"public":{"enabled":true}}"#, true).is_none());
    }

    #[test]
    fn agent_login_validates_paths_and_only_opens_web_urls() {
        assert!(component("login-synthetic_2").is_ok());
        assert!(component("../other").is_err());
        assert!(browser_address(
            "https://demo.example.test/approve?code=example"
        ));
        assert!(!browser_address("agentpack://system/vault"));
        assert!(!browser_address("/approve"));
    }
}
