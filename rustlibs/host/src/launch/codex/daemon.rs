use std::path::Path;

#[cfg(unix)]
use serde_json::{json, Value};
#[cfg(unix)]
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// A probe failure keeps the generation. Only a confirmed idle daemon can be stopped.
pub(super) fn can_retire_codex(home: &Path) -> bool {
    let socket = home.join(super::generation::CONTROL_SOCKET);
    match socket.try_exists() {
        Ok(false) => return true,
        Ok(true) => (),
        Err(_) => return false,
    }
    match stop_idle(&socket, home) {
        Ok(idle) => idle,
        Err(_) => {
            crate::state::obs::command_failure(&["codex".into()]);
            false
        }
    }
}

#[cfg(not(unix))]
fn stop_idle(_: &Path, _: &Path) -> Result<bool> {
    Err("cannot verify daemon over a Unix socket".into())
}

#[cfg(unix)]
fn stop_idle(socket: &Path, home: &Path) -> Result<bool> {
    if !idle(socket)? {
        return Ok(false);
    }
    let binary = std::env::var_os("CODEX_PATH")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "codex".into());
    let status = std::process::Command::new(binary)
        .args(["app-server", "daemon", "stop"])
        .env("CODEX_HOME", home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err("daemon stop failed".into());
    }
    Ok(true)
}

#[cfg(unix)]
fn idle(socket: &Path) -> Result<bool> {
    use std::os::unix::net::UnixStream;
    use tungstenite::{client, Message};
    let stream = UnixStream::connect(socket)?;
    let handshake = Some(Duration::from_secs(3));
    stream.set_read_timeout(handshake)?;
    stream.set_write_timeout(handshake)?;
    let (mut ws, _) = client("ws://localhost/", stream).map_err(|_| "daemon handshake failed")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"clientInfo":{"name":"agentpack","version":"1"}}),
        ),
        (2, "thread/loaded/list", json!({"limit":1})),
    ] {
        ws.send(Message::text(
            json!({"method":method,"id":id,"params":params}).to_string(),
        ))?;
        loop {
            ws.get_ref()
                .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
            let response: Value = serde_json::from_slice(&ws.read()?.into_data())?;
            if response["id"] != id {
                continue;
            }
            if response.get("error").is_some() || response.get("result").is_none() {
                return Err("daemon refused probe".into());
            }
            if id == 2 {
                return Ok(response["result"]["data"]
                    .as_array()
                    .ok_or("invalid loaded thread list")?
                    .is_empty());
            }
            ws.send(Message::text(r#"{"method":"initialized","params":{}}"#))?;
            break;
        }
    }
    Err("missing daemon response".into())
}

#[cfg(all(test, unix))]
#[test]
fn retire_only_after_empty_loaded_thread_list() -> Result<()> {
    use std::os::unix::net::UnixListener;
    let home = tempfile::tempdir()?;
    assert!(can_retire_codex(home.path()));
    let socket = home.path().join("probe");
    let listener = UnixListener::bind(&socket)?;
    for (result, expected) in [
        (json!({"data":[]}), Some(true)),
        (json!({"data":["busy"]}), Some(false)),
        (json!({}), None),
    ] {
        std::thread::scope(|s| {
            s.spawn(|| {
                use tungstenite::Message;
                let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
                for (id, method) in [
                    (1, "initialize"),
                    (0, "initialized"),
                    (2, "thread/loaded/list"),
                ] {
                    let req: Value =
                        serde_json::from_slice(&ws.read().unwrap().into_data()).unwrap();
                    assert_eq!(req["method"], method);
                    if id != 0 {
                        ws.send(Message::text(r#"{"method":"notice"}"#)).unwrap();
                        ws.send(Message::text(json!({"id":id,"result":result}).to_string()))
                            .unwrap();
                    }
                }
                // Keep the mock peer alive while the client reads the last response.
                let _ = ws.read();
            });
            let response = idle(&socket);
            assert_eq!(response.as_ref().ok().copied(), expected, "{response:?}");
        });
    }
    Ok(())
}
