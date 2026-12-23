use crate::client::{Client, Error, ErrorKind, Options};
use crate::gateway::Gateway;
use serde::{Deserialize, Serialize};
use std::io;
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::Duration;
use ureq::http::Method;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Auth {
    #[default]
    SignedOut,
    SignedIn,
}

#[derive(Clone)]
pub struct Token(Box<str>, Arc<AtomicBool>);

impl PartialEq for Token {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for Token {}

impl Token {
    pub(crate) fn parse(text: String) -> io::Result<Self> {
        if !text.strip_prefix("app-").is_some_and(|id| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid gateway token",
            ));
        }
        Ok(Self(format!("Bearer {text}").into(), Arc::default()))
    }

    pub(crate) fn authorization(&self) -> &str {
        &self.0
    }

    pub(crate) fn retired(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }

    fn retire(&self) {
        self.1.store(true, Ordering::Release);
    }

    fn secret(&self) -> &str {
        &self.0["Bearer ".len()..]
    }
}

#[derive(Clone, Copy)]
pub struct TokenStorage {
    /// A missing token removes the saved entry.
    pub save: fn(&str, Option<&str>) -> io::Result<()>,
    pub load: fn(&str) -> io::Result<Option<String>>,
}

impl TokenStorage {
    pub fn token(self, origin: &str) -> io::Result<Option<Token>> {
        self.read(origin)?.active.map(Token::parse).transpose()
    }

    /// Keeps the sign-in when the same gateway answers at another address.
    pub fn move_sign_in(self, from: &str, to: &str) -> io::Result<()> {
        let Some(active) = self.read(from)?.active else {
            return Ok(());
        };
        self.update(to, |saved| {
            saved.active = Some(active);
            true
        })?;
        self.update(from, |saved| saved.active.take().is_some())?;
        Ok(())
    }

    fn read(self, origin: &str) -> io::Result<Credentials> {
        match (self.load)(origin)? {
            Some(value) if value.starts_with('{') => serde_json::from_str(&value).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid saved gateway credentials",
                )
            }),
            active => Ok(Credentials {
                active,
                pending: Vec::new(),
            }),
        }
    }

    fn update(
        self,
        origin: &str,
        change: impl FnOnce(&mut Credentials) -> bool,
    ) -> io::Result<bool> {
        // The Linux backend replaces the whole token file, including other origins.
        static WRITE: Mutex<()> = Mutex::new(());
        let _lock = WRITE.lock().unwrap();
        let mut credentials = self.read(origin)?;
        if !change(&mut credentials) {
            return Ok(false);
        }
        if credentials.pending.is_empty() {
            (self.save)(origin, credentials.active.as_deref())?;
        } else {
            (self.save)(origin, Some(&serde_json::to_string(&credentials)?))?;
        }
        Ok(true)
    }
}

#[derive(Deserialize, Serialize)]
struct Credentials {
    active: Option<String>,
    pending: Vec<PendingSignOut>,
}

#[derive(Deserialize, Serialize, PartialEq)]
struct PendingSignOut {
    token: String,
    everywhere: bool,
    endpoint: Option<Box<str>>,
}

pub struct SignIn {
    gateway: Gateway,
    storage: TokenStorage,
    token: Token,
}

impl SignIn {
    pub fn end(self, everywhere: bool, endpoint: Option<Box<str>>) -> io::Result<Gateway> {
        self.storage.update(self.gateway.origin(), |credentials| {
            if credentials.active.as_deref() == Some(self.token.secret()) {
                credentials.pending.push(PendingSignOut {
                    token: credentials.active.take().unwrap(),
                    everywhere,
                    endpoint,
                });
                true
            } else {
                false
            }
        })?;
        self.token.retire();
        Ok(self.gateway)
    }
}

/// Replay with the retired login. A cleanup request can neither load nor clear the active one.
pub fn finish_sign_outs(gateway: &Gateway, storage: TokenStorage) -> Result<(), Error> {
    let origin = gateway.origin();
    let pending = storage
        .read(origin)
        .map_err(|_| ErrorKind::Storage)?
        .pending;
    if pending.is_empty() {
        return Ok(());
    }
    let mut client = Client::new(
        gateway.clone(),
        TokenStorage {
            save: |_, _| Ok(()),
            load: |_| Ok(None),
        },
    )
    .map_err(|_| ErrorKind::Storage)?;
    client.snapshot = None;
    let mut failure = None;
    for logout in pending {
        client.token = Some(Token::parse(logout.token.clone()).map_err(|_| ErrorKind::Storage)?);
        let path = match (logout.everywhere, logout.endpoint.is_some()) {
            (false, false) => "/api/logout",
            (true, false) => "/api/logout-all",
            (false, true) => "/api/logout/push",
            (true, true) => "/api/logout-all/push",
        };
        let body = logout
            .endpoint
            .as_ref()
            .map(|endpoint| serde_json::json!({"endpoint": endpoint}).to_string());
        let body = body.as_deref().map(str::as_bytes);
        let mut result = client.request(Method::POST, path, body, auth_options());
        if body.is_some() && matches!(&result, Err(error) if error.kind == ErrorKind::NeedsUpdate) {
            // Older gateways remove the subscription and the login in two requests.
            result = match client.request(Method::DELETE, "/api/push/subscription", body, auth_options()) {
                Err(error) if error.kind != ErrorKind::NeedsUpdate => Err(error),
                _ => client.request(Method::POST, path.trim_end_matches("/push"), None, auth_options()),
            };
        }
        match result {
            Ok(_) => {}
            Err(error) if error.kind == ErrorKind::SignedOut => {}
            Err(error) => {
                failure = Some(error);
                continue;
            }
        }
        storage
            .update(origin, |credentials| {
                let count = credentials.pending.len();
                credentials.pending.retain(|pending| pending != &logout);
                credentials.pending.len() != count
            })
            .map_err(|_| ErrorKind::Storage)?;
    }
    failure.map_or(Ok(()), Err)
}

#[derive(Debug, Eq, PartialEq)]
pub struct AuthError {
    pub message: &'static str,
    pub trace: Option<Box<str>>,
}

impl From<&'static str> for AuthError {
    fn from(message: &'static str) -> Self {
        Self {
            message,
            trace: None,
        }
    }
}

/// What is wrong with a sign-in or claim before it is sent, by field: email, password, confirmation.
pub fn login_errors(claim: bool, legacy: bool, email: &str, password: &str, confirm: &str) -> [Option<&'static str>; 3] {
    let sized = (12..=72).contains(&password.len());
    [
        (!(1..=254).contains(&email.trim().len())).then_some("Enter your email address (up to 254 bytes)."),
        match (claim, legacy) {
            (true, true) if !sized => Some("Enter the current gateway password (12 to 72 bytes)."),
            (true, false) if !sized => Some("Use 12 to 72 bytes for your password."),
            (false, _) if password.is_empty() => Some("Enter your password."),
            _ => None,
        },
        (claim && !legacy && password != confirm).then_some("Passwords do not match."),
    ]
}

fn check(errors: [Option<&'static str>; 3]) -> Result<(), AuthError> { errors.into_iter().flatten().next().map_or(Ok(()), |error| Err(error.into())) }

impl Client {
    pub fn sign_in_session(&self) -> Option<SignIn> {
        Some(SignIn {
            gateway: self.gateway.clone(),
            storage: self.storage,
            token: self.token.clone()?,
        })
    }

    pub fn sign_in(&mut self, address: &str, password: &str) -> Result<(), AuthError> {
        #[derive(Deserialize)]
        struct Login {
            token: String,
        }
        check(login_errors(false, false, address, password, ""))?;
        let address = address.trim();
        let body = serde_json::json!({"email": address, "password": password, "client": "app"})
            .to_string();
        let response = self
            .request(
                Method::POST,
                "/api/login",
                Some(body.as_bytes()),
                auth_options(),
            )
            .map_err(|error| auth_error(error, false, "The gateway needs an update."))?;
        let reply: Login = serde_json::from_slice(response.bytes)
            .map_err(|_| "Could not read the gateway sign-in response.")?;
        let token = Token::parse(reply.token)
            .map_err(|_| "Could not read the gateway sign-in response.")?;
        self.forget_snapshot()
            .map_err(|_| "Could not clear the previous gateway snapshot.")?;
        self.storage
            .update(self.gateway.origin(), |credentials| {
                credentials.active = Some(token.secret().into());
                true
            })
            .map_err(|_| "Could not save your gateway sign-in.")?;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.bind_to(&token);
        }
        self.token = Some(token);
        Ok(())
    }

    pub fn claim(
        &mut self,
        address: &str,
        password: &str,
        confirm: &str,
        current_password: Option<&str>,
    ) -> Result<(), AuthError> {
        check(login_errors(true, current_password.is_some(), address, current_password.unwrap_or(password), confirm))?;
        let address = address.trim();
        let body = if let Some(current) = current_password {
            serde_json::json!({"email": address, "current_password": current})
        } else {
            serde_json::json!({"email": address, "password": password})
        }
        .to_string();
        self.request(
            Method::POST,
            "/api/claim",
            Some(body.as_bytes()),
            auth_options(),
        )
        .map_err(|error| auth_error(error, current_password.is_some(), "Enter a valid email address."))?;
        Ok(())
    }

    pub fn sign_out(&mut self) -> Result<(), Error> {
        if self.token.is_some() {
            match self.request(Method::POST, "/api/logout", None, auth_options()) {
                Ok(_) => {}
                Err(error) if error.kind == ErrorKind::SignedOut => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        self.clear_token()?;
        Ok(())
    }

    pub fn clear_token(&mut self) -> Result<(), ErrorKind> {
        if let Some(token) = self.token.take() {
            token.retire();
        }
        let token = self.storage.update(self.gateway.origin(), |credentials| {
            credentials.active = None;
            true
        });
        let snapshot = self.forget_snapshot();
        token.and(snapshot).map_err(|_| ErrorKind::Storage)
    }

    /// Clear this client's sign-in while preserving one saved by a newer client.
    pub fn invalidate_token(&mut self) -> Result<(), ErrorKind> {
        let rejected = self.token.take();
        if let Some(token) = &rejected {
            token.retire();
        }
        let clear = self
            .storage
            .update(self.gateway.origin(), |credentials| {
                if credentials.active.is_none()
                    || credentials.active.as_deref() == rejected.as_ref().map(Token::secret)
                {
                    credentials.active = None;
                    true
                } else {
                    false
                }
            })
            .map_err(|_| ErrorKind::Storage)?;
        if clear {
            self.forget_snapshot().map_err(|_| ErrorKind::Storage)?;
        }
        Ok(())
    }

    fn forget_snapshot(&mut self) -> io::Result<()> {
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.forget()?;
        }
        Ok(())
    }
}

fn auth_options() -> Options<'static> {
    Options {
        timeout: Some(Duration::from_secs(15)),
        ..Options::default()
    }
}

/// `refused` explains a 400: an older gateway rejects the app's sign-in, a current one a malformed claim email.
fn auth_error(error: Error, legacy: bool, refused: &'static str) -> AuthError {
    let message = match error.kind {
        ErrorKind::Status(401) if legacy => "invalid current password",
        ErrorKind::Status(401) => "invalid email or password",
        ErrorKind::Status(409) => "gateway already claimed",
        ErrorKind::Status(429) => "Too many sign-in attempts. Try again later.",
        ErrorKind::Status(400) => refused,
        ErrorKind::NeedsUpdate => "The gateway needs an update.",
        _ => "Couldn't reach the gateway. Check the connection and try again.",
    };
    AuthError {
        message,
        trace: error.trace,
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
pub mod linux;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejecting_an_old_token_preserves_a_replacement_sign_in() {
        let gateway = crate::gateway::Gateway::new("http://127.0.0.1:1", "", "fixture").unwrap();
        let storage = TokenStorage {
            save: |_, _| panic!("a stale client must retain the replacement sign-in"),
            load: |_| Ok(Some(format!("app-{}", "b".repeat(64)))),
        };
        let mut client = Client::new(gateway, storage).unwrap();
        client.token = Some(Token::parse(format!("app-{}", "a".repeat(64))).unwrap());
        client.invalidate_token().unwrap();
        assert_eq!(client.auth(), Auth::SignedOut);
    }

    #[test]
    fn a_moved_gateway_keeps_its_sign_in() {
        static SAVED: Mutex<std::collections::BTreeMap<String, String>> =
            Mutex::new(std::collections::BTreeMap::new());
        let storage = TokenStorage {
            save: |origin, token| {
                let mut saved = SAVED.lock().unwrap();
                match token {
                    Some(token) => saved.insert(origin.into(), token.into()),
                    None => saved.remove(origin),
                };
                Ok(())
            },
            load: |origin| Ok(SAVED.lock().unwrap().get(origin).cloned()),
        };
        let token = format!("app-{}", "a".repeat(64));
        (storage.save)("http://127.0.0.1:1", Some(&token)).unwrap();
        storage.move_sign_in("http://127.0.0.1:1", "http://127.0.0.1:2").unwrap();
        storage.move_sign_in("http://127.0.0.1:1", "http://127.0.0.1:2").unwrap();
        let saved = SAVED.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved["http://127.0.0.1:2"], token);
    }

    #[test]
    fn a_refused_sign_in_is_not_reported_as_unreachable() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let serve = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = server.accept().unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"}") {
                    let mut chunk = [0; 1024];
                    let read = stream.read(&mut chunk).unwrap();
                    request.extend_from_slice(&chunk[..read]);
                }
                stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 16\r\nConnection: close\r\n\r\ninvalid request\n").unwrap();
            }
        });
        let storage = TokenStorage { save: |_, _| Ok(()), load: |_| Ok(None) };
        let mut client = Client::new(crate::gateway::Gateway::new(&origin, "", "old").unwrap(), storage).unwrap();
        let password = "synthetic password";
        assert_eq!(client.sign_in("a@example.com", password).unwrap_err().message, "The gateway needs an update.");
        assert_eq!(client.claim("a", password, password, None).unwrap_err().message, "Enter a valid email address.");
        serve.join().unwrap();
    }

    #[test]
    fn auth_validates_byte_lengths_and_confirmation() {
        let gateway = crate::gateway::Gateway::new("http://127.0.0.1:1", "", "fixture").unwrap();
        let storage = TokenStorage {
            save: |_, _| Ok(()),
            load: |_| Ok(None),
        };
        let mut client = Client::new(gateway, storage).unwrap();
        assert_eq!(
            client.sign_in(" ", "secret").unwrap_err().message,
            "Enter your email address (up to 254 bytes)."
        );
        assert_eq!(
            client.sign_in("a@example.com", "").unwrap_err().message,
            "Enter your password."
        );
        assert_eq!(
            client
                .claim("a@example.com", &"界".repeat(25), "", None)
                .unwrap_err()
                .message,
            "Use 12 to 72 bytes for your password."
        );
        assert_eq!(
            client
                .claim("a@example.com", &"界".repeat(4), "", None)
                .unwrap_err()
                .message,
            "Passwords do not match."
        );
        for password in ["", "short"] {
            assert_eq!(
                client
                    .claim("a@example.com", "", "", Some(password))
                    .unwrap_err()
                    .message,
                "Enter the current gateway password (12 to 72 bytes)."
            );
        }
        assert!(Token::parse("app-short".into()).is_err());
    }
}
