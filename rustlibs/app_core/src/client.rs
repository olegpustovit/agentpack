use crate::auth::{Auth, TokenStorage};
use crate::gateway::Gateway;
use std::io::{self, Read};
use std::time::Duration;
use ureq::http::{Method, Response, StatusCode};
use ureq::tls::{Certificate, RootCerts, TlsConfig};

pub struct Client {
    pub(crate) gateway: Gateway,
    agent: ureq::Agent,
    buffer: Vec<u8>,
    pub(crate) token: Option<crate::auth::Token>,
    pub(crate) storage: TokenStorage,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ErrorKind {
    SignedOut,
    NeedsUpdate,
    InvalidResponse,
    Unreachable,
    Storage,
    Status(u16),
}

#[derive(Debug, Eq, PartialEq)]
pub struct Error {
    pub kind: ErrorKind,
    pub trace: Option<Box<str>>,
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self { kind, trace: None }
    }
}

impl Client {
    pub fn new(gateway: Gateway, storage: TokenStorage) -> io::Result<Self> {
        let token = (storage.load)(gateway.origin())?
            .map(crate::auth::Token::parse)
            .transpose()?;
        let roots: RootCerts = rustls_native_certs::load_native_certs()
            .certs
            .into_iter()
            .map(|certificate| Certificate::from_der(certificate.as_ref()).to_owned())
            .collect::<Vec<_>>()
            .into();
        #[allow(deprecated)]
        let tls = TlsConfig::builder()
            .root_certs(roots)
            .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Ok(Self {
            gateway,
            agent,
            buffer: Vec::new(),
            token,
            storage,
        })
    }

    pub fn auth(&self) -> Auth {
        if self.token.is_some() {
            Auth::SignedIn
        } else {
            Auth::SignedOut
        }
    }

    pub fn get(&mut self, path: &str) -> Result<&[u8], Error> {
        if self.token.is_none() {
            return Err(ErrorKind::SignedOut.into());
        }
        self.request(Method::GET, path, None)
    }

    pub(crate) fn request(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<&[u8], Error> {
        if !path.starts_with("/api/") || path.contains(['#', '\\']) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let signing_in = matches!(path, "/api/claim" | "/api/login");
        let mut builder = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.gateway.origin()));
        if !signing_in {
            if let Some(token) = self.token.as_ref() {
                builder = builder.header("Authorization", token.authorization());
            }
        }
        if path == "/api/claim" {
            builder = builder.header("Origin", self.gateway.origin());
        }
        if body.is_some() {
            builder = builder.header("Content-Type", "application/json");
        }
        let request = builder
            .body(body.unwrap_or_default())
            .map_err(|_| ErrorKind::InvalidResponse)?;
        let mut response = self
            .agent
            .run(request)
            .map_err(|_| ErrorKind::Unreachable)?;
        let status = response.status();
        let trace = trace(&response);
        if status == StatusCode::UNAUTHORIZED && !signing_in {
            self.clear_token().map_err(|kind| Error {
                kind,
                trace: trace.clone(),
            })?;
            return Err(Error {
                kind: ErrorKind::SignedOut,
                trace,
            });
        }
        if !status.is_success() {
            let kind = if status == StatusCode::NOT_FOUND {
                ErrorKind::NeedsUpdate
            } else {
                ErrorKind::Status(status.as_u16())
            };
            return Err(Error { kind, trace });
        }
        self.buffer.clear();
        const MAX_RESPONSE: u64 = 64 * 1024 * 1024;
        response
            .body_mut()
            .as_reader()
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut self.buffer)
            .map_err(|_| Error {
                kind: ErrorKind::Unreachable,
                trace: trace.clone(),
            })?;
        if self.buffer.len() as u64 > MAX_RESPONSE {
            return Err(Error {
                kind: ErrorKind::InvalidResponse,
                trace,
            });
        }
        Ok(&self.buffer)
    }
}

fn trace(response: &Response<ureq::Body>) -> Option<Box<str>> {
    let value = response.headers().get("X-Agentpack-Trace")?.to_str().ok()?;
    (value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| value.into())
}
