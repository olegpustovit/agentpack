use crate::client::{Body, Error, ErrorKind};
use serde::de::DeserializeOwned;

pub mod agents;
pub mod crew;
mod git_review;
pub mod github;
pub mod global_packages;
pub mod launch;
pub mod limits;
pub mod machines;
pub mod problems;
pub mod project;
pub mod session_git;
pub mod session_visibility;
pub mod session_actions;
pub mod sessions;
pub mod settings;
pub mod start_packages;
pub mod status;
pub mod system_actions;
pub mod system_panes;
pub mod threads;
pub mod usage;

pub(crate) fn decode<T: DeserializeOwned>(body: Body<'_>) -> Result<T, Error> {
    serde_json::from_slice(body.bytes).map_err(|_| Error {
        kind: ErrorKind::InvalidResponse,
        trace: body.trace,
    })
}

pub(crate) fn query_value(value: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").unwrap();
        }
    }
    encoded
}
