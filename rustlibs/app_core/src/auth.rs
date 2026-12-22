use crate::client::{Client, Error, ErrorKind, Options};
use serde::Deserialize;
use std::io;
use std::time::Duration;
use ureq::http::Method;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Auth {
    #[default]
    SignedOut,
    SignedIn,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Token(Box<str>);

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
        Ok(Self(format!("Bearer {text}").into()))
    }

    pub(crate) fn authorization(&self) -> &str {
        &self.0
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
        (self.load)(origin)?.map(Token::parse).transpose()
    }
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

fn email(value: &str) -> Result<&str, AuthError> {
    let value = value.trim();
    if !(1..=254).contains(&value.len()) {
        return Err("Enter your email address (up to 254 bytes).".into());
    }
    Ok(value)
}

impl Client {
    pub fn sign_in(&mut self, address: &str, password: &str) -> Result<(), AuthError> {
        #[derive(Deserialize)]
        struct Login {
            token: String,
        }
        let address = email(address)?;
        if password.is_empty() {
            return Err("Enter your password.".into());
        }
        let body = serde_json::json!({"email": address, "password": password, "client": "app"})
            .to_string();
        let response = self
            .request(
                Method::POST,
                "/api/login",
                Some(body.as_bytes()),
                auth_options(),
            )
            .map_err(|error| auth_error(error, false))?;
        let reply: Login = serde_json::from_slice(response.bytes)
            .map_err(|_| "Could not read the gateway sign-in response.")?;
        let token = Token::parse(reply.token)
            .map_err(|_| "Could not read the gateway sign-in response.")?;
        self.forget_snapshot()
            .map_err(|_| "Could not clear the previous gateway snapshot.")?;
        (self.storage.save)(
            self.gateway.origin(),
            token.authorization().strip_prefix("Bearer "),
        )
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
        let address = email(address)?;
        let body = if let Some(current) = current_password {
            if !(12..=72).contains(&current.len()) {
                return Err("Enter the current gateway password (12 to 72 bytes).".into());
            }
            serde_json::json!({"email": address, "current_password": current})
        } else {
            if !(12..=72).contains(&password.len()) {
                return Err("Use 12 to 72 bytes for your password.".into());
            }
            if password != confirm {
                return Err("Passwords do not match.".into());
            }
            serde_json::json!({"email": address, "password": password})
        }
        .to_string();
        self.request(
            Method::POST,
            "/api/claim",
            Some(body.as_bytes()),
            auth_options(),
        )
        .map_err(|error| auth_error(error, current_password.is_some()))?;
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
        self.token = None;
        let token = (self.storage.save)(self.gateway.origin(), None);
        let snapshot = self.forget_snapshot();
        token.and(snapshot).map_err(|_| ErrorKind::Storage)
    }

    pub(crate) fn invalidate_token(&mut self) -> Result<(), ErrorKind> {
        let rejected = self.token.take();
        let saved = self.storage.token(self.gateway.origin()).map_err(|_| ErrorKind::Storage)?;
        if saved.is_none() || saved == rejected {
            self.clear_token()?;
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

fn auth_error(error: Error, legacy: bool) -> AuthError {
    let message = match error.kind {
        ErrorKind::Status(401) if legacy => "invalid current password",
        ErrorKind::Status(401) => "invalid email or password",
        ErrorKind::Status(409) => "gateway already claimed",
        ErrorKind::Status(429) => "Too many sign-in attempts. Try again later.",
        ErrorKind::NeedsUpdate => "Needs update",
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
