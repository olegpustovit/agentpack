use super::{decode, settings::PublicAccess};
use crate::client::{Client, Error, ErrorKind, Options};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use ureq::http::{Method, Uri};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum MutationKind {
    Clean,
    Pack,
    Resolve,
    SignOutEverywhere,
    GitCommit,
    GitReview,
    GitMerge,
}

pub fn mutation_id() -> Result<Box<str>, Error> {
    use crate::intents::{id_hex, new_id};
    Ok(id_hex(new_id().map_err(|_| ErrorKind::Storage)?).into())
}

impl Client {
    pub fn check_mutation(&mut self, kind: MutationKind, node: Option<&str>, id: &str) -> Result<(), Error> {
        #[derive(Deserialize)]
        struct Outcome { completed: bool }

        let path = match kind {
            MutationKind::Clean => "/api/mutation-outcome?kind=clean",
            MutationKind::Pack => "/api/mutation-outcome?kind=pack",
            MutationKind::Resolve => "/api/mutation-outcome?kind=resolve",
            MutationKind::SignOutEverywhere => "/api/logout-all",
            MutationKind::GitCommit => "/api/mutation-outcome?kind=git-commit",
            MutationKind::GitReview => "/api/mutation-outcome?kind=git-review",
            MutationKind::GitMerge => "/api/mutation-outcome?kind=git-merge",
        };
        let response = self.request(Method::GET, path, None, Options {
            node,
            idempotency_key: Some(id),
            timeout: Some(crate::client::Timeout::Default.duration()),
            ..Options::default()
        }).map_err(|mut error| {
            // Older gateways require a session for their unknown API route fallback.
            if matches!(kind, MutationKind::SignOutEverywhere) && error.kind == ErrorKind::Status(401) {
                error.kind = ErrorKind::NeedsUpdate;
            }
            error
        })?;
        let trace = response.trace.clone();
        let outcome: Outcome = decode(response)?;
        if !outcome.completed {
            return Err(Error { kind: ErrorKind::OutcomeUnconfirmed, trace });
        }
        if matches!(kind, MutationKind::SignOutEverywhere) {
            self.clear_token()?;
        }
        Ok(())
    }
}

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
    #[serde(default)]
    error: Box<str>,
    pub vault: Option<LoginVault>,
    pub expires_at: Option<Box<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoginVault {
    Saved,
    Local,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoginState {
    Waiting,
    Done,
    Failed,
    Expired,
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

pub struct PublicReport {
    pub result: Option<PublicResult>,
    pub checks: Vec<PublicCheck>,
    pub trace: Option<Box<str>>,
}

#[derive(Deserialize)]
pub struct PublicCheck {
    pub check: Box<str>,
    pub ok: bool,
    pub detail: Box<str>,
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
        read_login(response).map(Some)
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

    pub fn change_public(&mut self, change: PublicChange<'_>) -> Result<PublicReport, Error> {
        let check = matches!(change, PublicChange::Check(_));
        let body = match change {
            PublicChange::Check(address) => {
                let origin = public_origin(address).ok_or(ErrorKind::InvalidResponse)?;
                json!({"enabled":true,"origin":origin,"check_only":true})
            }
            PublicChange::Enable(origin) => {
                if !https_origin(origin) {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                json!({"enabled":true,"origin":origin})
            }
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
        let report = public_report(response.bytes, check).ok_or_else(|| Error {
            kind: ErrorKind::InvalidResponse,
            trace: response.trace.clone(),
        })?;
        Ok(PublicReport { trace: response.trace, ..report })
    }

    pub fn sign_out_everywhere(&mut self) -> Result<(), Error> {
        self.sign_out_everywhere_with_receipt(None)
    }

    pub fn sign_out_everywhere_with_receipt(&mut self, id: Option<&str>) -> Result<(), Error> {
        if self.auth() == crate::auth::Auth::SignedOut {
            return if let Some(id) = id {
                self.check_mutation(MutationKind::SignOutEverywhere, None, id)
            } else {
                Ok(())
            };
        }
        match self.request(
            Method::POST,
            "/api/logout-all",
            None,
            Options {
                timeout: Some(Duration::from_secs(15)),
                idempotency_key: id,
                ..Options::default()
            },
        ) {
            Ok(_) => self.clear_token().map_err(Error::from),
            Err(error) if error.kind == ErrorKind::SignedOut && id.is_none() => Ok(()),
            Err(error) if matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(500..=599)) => {
                if let Some(id) = id {
                    if self.check_mutation(MutationKind::SignOutEverywhere, None, id).is_ok() {
                        return Ok(());
                    }
                }
                Err(error)
            }
            Err(error) => Err(error),
        }
    }
}

pub(crate) fn read_login(response: crate::client::Body<'_>) -> Result<LoginStep, Error> {
    let mut step: LoginStep = decode(response)?;
    if step.state == LoginState::Failed && step.error.as_ref() == "sign-in timed out" {
        step.state = LoginState::Expired;
    }
    if step.state != LoginState::Waiting || !browser_address(&step.url) {
        step.url = Box::default();
    }
    if step.state != LoginState::Waiting {
        step.code = Box::default();
    }
    Ok(step)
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
    value.parse::<Uri>().is_ok_and(|uri| {
        matches!(uri.scheme_str(), Some("https" | "http"))
            && uri.authority().is_some_and(|authority| {
                !authority.host().is_empty() && !authority.as_str().contains('@')
            })
    })
}

fn public_origin(address: &str) -> Option<String> {
    let address = address.trim();
    let authority = match address.split_once("://") {
        Some((scheme, host))
            if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") =>
        {
            host
        }
        Some(_) => return None,
        None => address,
    };
    let authority = authority.trim_end_matches('/');
    if authority.is_empty() {
        return None;
    }
    let origin = format!("https://{authority}");
    https_origin(&origin).then_some(origin)
}

fn https_origin(value: &str) -> bool {
    value.strip_prefix("https://").is_some_and(|authority| {
        !authority.contains(['/', '?', '#', '\\']) && browser_address(value)
    })
}

fn public_report(bytes: &[u8], check: bool) -> Option<PublicReport> {
    #[derive(Deserialize)]
    struct Line {
        check: Option<Box<str>>,
        ok: Option<bool>,
        detail: Option<Box<str>>,
        error: Option<serde::de::IgnoredAny>,
        verified_origin: Option<Box<str>>,
        public: Option<PublicAccess>,
    }
    let mut result = None;
    let mut checks = Vec::new();
    let mut failed = false;
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    {
        let line: Line = serde_json::from_slice(line).ok()?;
        failed |= line.ok == Some(false) || line.error.is_some();
        if let (Some(check), Some(ok), Some(detail)) = (line.check, line.ok, line.detail) {
            checks.push(PublicCheck { check, ok, detail });
        }
        if check {
            if let Some(origin) = line.verified_origin.filter(|origin| https_origin(origin)) {
                result = Some(PublicResult::Verified(origin));
            }
        } else if let Some(public) = line.public {
            result = Some(PublicResult::Changed(public));
        }
    }
    if failed {
        result = None;
    }
    Some(PublicReport { result, checks, trace: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn public_result(bytes: &[u8], check: bool) -> Option<PublicResult> {
        public_report(bytes, check)?.result
    }

    #[test]
    fn public_probe_preserves_failed_check_and_discards_later_status() {
        let report = public_report(
            b"{\"check\":\"mcp\",\"ok\":false,\"detail\":\"missing forwarded host\"}\n{\"public\":{\"enabled\":false}}",
            false,
        ).unwrap();
        assert!(report.result.is_none());
        assert_eq!(report.checks[0].check.as_ref(), "mcp");
        assert_eq!(report.checks[0].detail.as_ref(), "missing forwarded host");
    }

    #[test]
    fn public_requires_a_complete_successful_verification() {
        let verified = br#"{"verified_origin":"https://demo.example.test"}"#;
        assert!(matches!(
            public_result(verified, true),
            Some(PublicResult::Verified(_))
        ));
        assert!(public_result(verified, false).is_none());
        assert!(
            public_result(
                b"{\"verified_origin\":\"https://demo.example.test\"}\n{\"ok\":false}\n",
                true
            )
            .is_none()
        );
        assert!(
            public_result(
                b"{\"verified_origin\":\"https://demo.example.test\"}\n{",
                true
            )
            .is_none()
        );
        assert!(public_result(br#"{"public":{"enabled":true}}"#, true).is_none());
        assert!(
            public_result(
                br#"{"verified_origin":"https://demo.example.test/path"}"#,
                true
            )
            .is_none()
        );
    }

    #[test]
    fn public_probe_normalizes_addresses_and_rejects_non_origins() {
        for input in [
            " demo.example.test/ ",
            "HTTP://demo.example.test///",
            "https://demo.example.test",
        ] {
            assert_eq!(
                public_origin(input).as_deref(),
                Some("https://demo.example.test")
            );
        }
        assert_eq!(
            public_origin("[2001:db8::1]:443").as_deref(),
            Some("https://[2001:db8::1]:443")
        );
        for input in [
            "",
            "https://",
            "file://demo.example.test",
            "me:pass@demo.example.test",
            "demo.example.test/path",
            "demo.example.test?query",
            "demo.example.test#fragment",
        ] {
            assert!(public_origin(input).is_none(), "{input}");
        }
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
        assert!(!browser_address(
            "https://user:pass@demo.example.test/approve"
        ));
    }
}
