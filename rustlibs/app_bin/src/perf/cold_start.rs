use crate::desktop::{App, open_startup_window, reveal_startup};
use crate::startup::{Probe, Setup};
use app_core::auth::TokenStorage;
use app_core::gateway::Gateway;
use app_core::snapshot::{Cache, Views};
use app_core::store::{SessionRow, Store};
use pxui_host::MetalWarmup;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub(super) fn run(snapshot_first: bool) -> Result<(), String> {
    let scratch = std::env::temp_dir().join(format!("agentpack-cold-start-{}", std::process::id()));
    std::fs::create_dir(&scratch).map_err(|error| error.to_string())?;
    let outcome = measure(&scratch, snapshot_first);
    let _ = std::fs::remove_dir_all(scratch);
    outcome
}

fn measure(scratch: &std::path::Path, snapshot_first: bool) -> Result<(), String> {
    let mut snapshot = Cache::new(scratch, "perf-build", "fixture");
    let sessions: Vec<_> = (0..300)
        .map(|index| SessionRow {
            id: format!("session-fixture-{index}").into(),
            name: format!("Session {index}").into(),
            directory: "/projects/agentpack".into(),
            node_id: "fixture".into(),
            transport: "acp".into(),
            ..SessionRow::default()
        })
        .collect();
    snapshot
        .write(Instant::now(), &sessions, &[], &Views::default())
        .map_err(|error| error.to_string())?;

    let server = TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
    server
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let gateway = Gateway::new(
        &format!(
            "http://{}",
            server.local_addr().map_err(|error| error.to_string())?
        ),
        "",
        "Cold start fixture",
    )
    .map_err(|error| error.to_string())?;
    let stop = AtomicBool::new(false);
    let release_sessions = AtomicBool::new(!snapshot_first);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| loopback(server, &stop, &release_sessions));
        let started = Instant::now();
        let result = paint(
            scratch,
            gateway,
            snapshot,
            started,
            &release_sessions,
            snapshot_first,
        );
        stop.store(true, Ordering::Release);
        let requests = worker
            .join()
            .map_err(|_| "cold-start loopback fixture failed")?;
        if let [
            ("/api/status", status_socket, status),
            ("/api/sessions", sessions_socket, sessions),
        ] = requests.as_slice()
        {
            println!(
                "PERF cold-start-http sockets={} requests=2 status_ms={:.3} sessions_ms={:.3}",
                if status_socket == sessions_socket {
                    1
                } else {
                    2
                },
                status.saturating_duration_since(started).as_secs_f64() * 1000.0,
                sessions.saturating_duration_since(started).as_secs_f64() * 1000.0
            );
            if status_socket != sessions_socket {
                return Err("The first live reads used separate HTTP connections".into());
            }
        } else if result.is_ok() || requests.len() >= 2 {
            return Err(
                "First live paint must need only status and the current session list".into(),
            );
        }
        result
    })
}

fn paint(
    scratch: &std::path::Path,
    gateway: Gateway,
    snapshot: Cache,
    started: Instant,
    release_sessions: &AtomicBool,
    snapshot_first: bool,
) -> Result<(), String> {
    let data = scratch.join("live");
    let live_cache = Cache::new(&data, "cold-start", gateway.origin());
    let storage = TokenStorage {
        save: |_, _| Ok(()),
        load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
    };
    let restore_wall = Arc::new(OnceLock::new());
    let timed_restore = restore_wall.clone();
    let (restore, probe) = Probe::spawn(
        move || {
            let started = Instant::now();
            let store = snapshot
                .load()
                .map(Store::from_snapshot)
                .unwrap_or_default();
            let _ = timed_restore.set(started.elapsed());
            (store, Some(Setup { gateway, data, snapshot_sign_in: None }))
        },
        storage,
        Some(live_cache),
    )
    .map_err(|error| error.to_string())?;
    let warmup = MetalWarmup::start_device();
    let mut window = open_startup_window()?;
    let window_at = Instant::now();
    let mut app = App::open(&mut window, Store::default(), None)?;
    let app_at = Instant::now();
    let (restored, setup) = restore.recv().map_err(|_| "snapshot reader failed")?;
    if restored.sessions.len() != 300 {
        return Err("The cold-start fixture needs 300 saved sessions".into());
    }
    app.store = restored;
    app.start_connection(&window, setup, Some(probe));
    drop(warmup);
    let restored_at = Instant::now();
    let first = reveal_startup(&mut app, &mut window)?;
    let revealed_at = Instant::now();
    let deadline = window.time() + 1.0;
    let mut first_paint = first
        .as_ref()
        .filter(|frame| frame.presented)
        .map(|_| revealed_at);
    let has_live = |app: &App| {
        app.store
            .sessions
            .iter()
            .any(|row| row.id.as_ref() == "loopback-live")
    };
    let mut first_live = first_paint.is_some() && has_live(&app);
    let mut live_paint = first_paint
        .filter(|_| first_live)
        .map(|paint| paint - started);
    if first_paint.is_some() {
        release_sessions.store(true, Ordering::Release);
    }
    let mut pump_wall = Duration::ZERO;
    let mut frame_wall = Duration::ZERO;
    let mut wait_wall = Duration::ZERO;
    let mut acquire_ns = first.map_or(0, |frame| frame.acquire_ns);
    while live_paint.is_none() {
        let phase = Instant::now();
        let open = app.pump(&mut window)?;
        if first_paint.is_none() {
            pump_wall += phase.elapsed();
        }
        if !open {
            break;
        }
        let now = window.time();
        let phase = Instant::now();
        let frame = app.frame(&mut window, now, false)?;
        if first_paint.is_none() {
            frame_wall += phase.elapsed();
        }
        if let Some(frame) = frame {
            if first_paint.is_none() {
                acquire_ns += frame.acquire_ns;
            }
            if frame.presented {
                let presented = Instant::now();
                let live = has_live(&app);
                if first_paint.is_none() {
                    first_paint = Some(presented);
                    first_live = live;
                    release_sessions.store(true, Ordering::Release);
                }
                if live {
                    live_paint = Some(presented - started);
                    break;
                }
            }
        }
        if now >= deadline {
            break;
        }
        let phase = Instant::now();
        app.wait_for_work(&mut window, Some(deadline));
        if first_paint.is_none() {
            wait_wall += phase.elapsed();
        }
    }
    let first_paint = first_paint.ok_or("The cold-start fixture did not present a frame")?;
    let elapsed = first_paint - started;
    let millis = |duration: Duration| duration.as_secs_f64() * 1000.0;
    println!(
        "PERF cold-start sessions=300 first_live={} first_paint_ms={:.3} live_paint_ms={:.3} restore_ms={:.3} restore_wait_ms={:.3} window_ms={:.3} app_ms={:.3} reveal_ms={:.3} present_ms={:.3} pump_ms={:.3} frame_ms={:.3} acquire_ms={:.3} wait_ms={:.3}",
        u8::from(first_live),
        millis(elapsed),
        live_paint.map_or(f64::INFINITY, millis),
        millis(restore_wall.get().copied().unwrap_or_default()),
        millis(restored_at - app_at),
        millis(window_at - started),
        millis(app_at - window_at),
        millis(revealed_at - restored_at),
        millis(first_paint - revealed_at),
        millis(pump_wall),
        millis(frame_wall),
        acquire_ns as f64 / 1e6,
        millis(wait_wall),
    );
    if snapshot_first && first_live {
        return Err("The cold-start fixture must present the saved sessions first".into());
    }
    if snapshot_first && elapsed > Duration::from_millis(150) {
        return Err("The cold-start fixture exceeded the 150 ms first-paint limit".into());
    }
    if live_paint.is_none()
        || !snapshot_first && live_paint.is_some_and(|live| live > Duration::from_millis(300))
    {
        return Err("The cold-start fixture exceeded the 300 ms loopback live paint limit".into());
    }
    Ok(())
}

fn loopback(
    server: TcpListener,
    stop: &AtomicBool,
    release_sessions: &AtomicBool,
) -> Vec<(&'static str, usize, Instant)> {
    let mut requests = Vec::new();
    let mut connection = 0;
    while !stop.load(Ordering::Acquire) {
        let (mut wire, _) = match server.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::park_timeout(Duration::from_millis(1));
                continue;
            }
            Err(_) => break,
        };
        let timeout = Some(Duration::from_secs(2));
        // Darwin inherits nonblocking mode from the listener.
        if wire.set_nonblocking(false).is_err()
            || wire.set_read_timeout(timeout).is_err()
            || wire.set_write_timeout(timeout).is_err()
        {
            continue;
        }
        connection += 1;
        let mut line = String::new();
        let mut input = BufReader::new(&mut wire);
        while !stop.load(Ordering::Acquire) && matches!(input.read_line(&mut line), Ok(n) if n > 0)
        {
            let (path, body) = match line.split_whitespace().nth(1) {
                Some("/api/sessions") => (
                    "/api/sessions",
                    r#"[{"id":"loopback-live","name":"Live session","node_id":"fixture","transport":"acp"}]"#,
                ),
                Some("/api/status") => (
                    "/api/status",
                    r#"{"authenticated":true,"claimed":true,"email":"cold@example.invalid"}"#,
                ),
                _ => ("unexpected", "{}"),
            };
            loop {
                line.clear();
                if !matches!(input.read_line(&mut line), Ok(n) if n > 2) {
                    break;
                }
            }
            if path == "/api/sessions" {
                while !release_sessions.load(Ordering::Acquire) {
                    if stop.load(Ordering::Acquire) {
                        return requests;
                    }
                    std::thread::park_timeout(Duration::from_millis(1));
                }
            }
            let mut out = BufWriter::with_capacity(1024, input.get_mut());
            if write!(out, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                .and_then(|_| out.flush()).is_err()
            {
                break;
            }
            requests.push((path, connection, Instant::now()));
            line.clear();
        }
    }
    requests
}
