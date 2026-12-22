//! Close and reopen writes use the owning node and the gateway's session lifecycle.
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use std::io::Read;
use std::time::Duration;
use ureq::http::{Method, StatusCode};

impl Client {
    pub fn set_session_closed(&mut self, node: &str, id: &str, closed: bool) -> Result<(), Error> {
        self.set_session_closed_with_key(node, id, closed, None)
    }

    pub(crate) fn set_session_closed_with_key(&mut self, node: &str, id: &str, closed: bool, key: Option<&str>) -> Result<(), Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let path = format!("/api/sessions/{id}");
        let result = self.patch_session_closed(node, &path, closed, key);
        if !closed || !matches!(&result, Err(error) if error.kind == ErrorKind::StopBeforeClose) {
            return result;
        }
        // Peers before close-and-stop expect an explicit stop before applying the close flag.
        self.stop_session(node, id)?;
        for delay in [150, 300, 600, 1200] {
            let result = self.patch_session_closed(node, &path, true, key);
            if !matches!(&result, Err(error) if error.kind == ErrorKind::StopBeforeClose) {
                return result;
            }
            std::thread::sleep(Duration::from_millis(delay));
        }
        self.patch_session_closed(node, &path, true, key)
    }

    pub fn stop_session(&mut self, node: &str, id: &str) -> Result<(), Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        self.request(
            Method::POST,
            &format!("/api/sessions/{id}/stop"),
            None,
            Options {
                node: Some(node),
                timeout: Some(Timeout::Long.duration()),
                ..Options::default()
            },
        )?;
        Ok(())
    }

    fn patch_session_closed(&mut self, node: &str, path: &str, closed: bool, key: Option<&str>) -> Result<(), Error> {
        let input = if closed {
            br#"{"closed":true}"#.as_slice()
        } else {
            br#"{"closed":false}"#.as_slice()
        };
        let mut response = self.open(
            Method::PATCH,
            path,
            Some(input),
            Options {
                node: Some(node),
                timeout: Some(Timeout::Default.duration()),
                allow_conflict: true,
                idempotency_key: key,
                ..Options::default()
            },
        )?;
        let trace = crate::client::trace(&response);
        let status = response.status();
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(4096)
            .read_to_end(&mut bytes)
            .map_err(|_| Error {
                kind: ErrorKind::Unreachable,
                trace: trace.clone(),
            })?;
        result(status, &bytes, closed).map_err(|kind| Error { kind, trace })
    }
}

fn result(status: StatusCode, bytes: &[u8], closed: bool) -> Result<(), ErrorKind> {
    #[derive(serde::Deserialize)]
    struct Reply {
        closed: Option<bool>,
        error: Option<String>,
    }
    let reply: Option<Reply> = serde_json::from_slice(bytes).ok();
    if status == StatusCode::CONFLICT {
        if closed
            && reply.and_then(|body| body.error).as_deref()
                == Some("Stop the session before closing it.")
        {
            return Err(ErrorKind::StopBeforeClose);
        }
        return Err(ErrorKind::Status(409));
    }
    if reply.and_then(|body| body.closed) == Some(closed) {
        Ok(())
    } else {
        Err(ErrorKind::InvalidResponse)
    }
}

#[cfg(test)]
#[test]
fn session_close_legacy_retry_requires_the_exact_live_worker_conflict() {
    let legacy = br#"{"error":"Stop the session before closing it."}"#;
    assert_eq!(
        result(StatusCode::CONFLICT, legacy, true),
        Err(ErrorKind::StopBeforeClose)
    );
    assert_eq!(
        result(StatusCode::CONFLICT, legacy, false),
        Err(ErrorKind::Status(409))
    );
    assert_eq!(
        result(StatusCode::CONFLICT, br#"{"error":"archived"}"#, true),
        Err(ErrorKind::Status(409))
    );
    assert_eq!(
        result(StatusCode::OK, br#"{"closed":false}"#, false),
        Ok(())
    );
}
