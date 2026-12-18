use super::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

mod dispatch;
mod outcome;
mod wake;

const INVALID_TOKEN: Failure = (401, "invalid_token");
use super::crew_threads::attempt::{Attempt, NO_ATTEMPT};

fn authenticate<'a>(home: &Path, request: &'a Request) -> Result<(&'a str, &'a str), Failure> {
    if request.method() != &Method::Post
        || request.url() != "/mcp"
        || !request
            .remote_addr()
            .is_some_and(|peer| peer.ip().is_loopback())
        || [
            "Origin",
            "Forwarded",
            "X-Forwarded-For",
            "X-Forwarded-Host",
            "X-Forwarded-Proto",
        ]
        .iter()
        .any(|name| unique_header(request, name) != Ok(None))
    {
        return Err(INVALID_TOKEN);
    }
    let token = unique_header(request, "Authorization")
        .ok()
        .flatten()
        .and_then(|header| header.strip_prefix("Bearer "))
        .ok_or(INVALID_TOKEN)?;
    let (session, secret) = token.split_once('.').ok_or(INVALID_TOKEN)?;
    if session.len() > 128 || secret.len() != 64 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(INVALID_TOKEN);
    }
    let stored = Zeroizing::new(
        worker_conversation::read_private_session_file(home, session, "tools.token")
            .map_err(|_| INVALID_TOKEN)?,
    );
    if !bool::from(stored.as_slice().ct_eq(token.as_bytes())) {
        return Err(INVALID_TOKEN);
    }
    Ok((session, token))
}

#[cfg(test)]
mod tests;
