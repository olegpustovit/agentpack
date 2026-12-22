use crate::desktop::{open_startup_window, reveal_startup, App};
use app_core::gateway::Gateway;
use app_core::snapshot::Cache;
use app_core::store::{SessionRow, Store};
use pxui_host::MetalWarmup;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) fn run() -> Result<(), String> {
    let scratch = std::env::temp_dir().join(format!("agentpack-cold-start-{}", std::process::id()));
    std::fs::create_dir(&scratch).map_err(|error| error.to_string())?;
    let outcome = measure(&scratch);
    let _ = std::fs::remove_dir_all(scratch);
    outcome
}

fn measure(scratch: &std::path::Path) -> Result<(), String> {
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
        .write(Instant::now(), &sessions, &[])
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
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| loopback(server, &stop));
        let result = paint(scratch, gateway, snapshot);
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| "cold-start loopback fixture failed")?;
        result
    })
}

fn paint(scratch: &std::path::Path, gateway: Gateway, snapshot: Cache) -> Result<(), String> {
    let started = Instant::now();
    let warmup = MetalWarmup::start_device();
    let (mut window, mut app, restored, restore_wall, window_at, app_at) = std::thread::scope(|scope| {
        let restore = scope.spawn(move || {
            let started = Instant::now();
            let loaded = snapshot.load().map(Store::from_snapshot);
            (loaded, started.elapsed())
        });
        let mut window = open_startup_window()?;
        let window_at = Instant::now();
        let app = App::open(&mut window, Store::default(), None)?;
        let app_at = Instant::now();
        let (restored, restore_wall) = restore.join().map_err(|_| "snapshot reader failed")?;
        let restored = restored.map_err(|error| error.to_string())?;
        Ok::<_, String>((window, app, restored, restore_wall, window_at, app_at))
    })?;
    if restored.sessions.len() != 300 {
        return Err("The cold-start fixture needs 300 saved sessions".into());
    }
    app.store = restored;
    drop(warmup);
    let restored_at = Instant::now();
    let first = reveal_startup(&mut app, &mut window)?;
    let revealed_at = Instant::now();
    let deadline = window.time() + 1.0;
    let mut first_paint = first.as_ref().filter(|frame| frame.presented).map(|_| revealed_at);
    let mut live_paint = None;
    let mut gateway = if first_paint.is_some() {
        app.perf_start_loopback(&window, gateway, scratch.join("live"))?;
        None
    } else {
        Some(gateway)
    };
    let mut pump_wall = Duration::ZERO;
    let mut frame_wall = Duration::ZERO;
    let mut wait_wall = Duration::ZERO;
    let mut acquire_ns = first.map_or(0, |frame| frame.acquire_ns);
    loop {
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
                if let Some(gateway) = gateway.take() {
                    first_paint = Some(Instant::now());
                    app.perf_start_loopback(&window, gateway, scratch.join("live"))?;
                } else if app
                    .store
                    .sessions
                    .iter()
                    .any(|row| row.id.as_ref() == "loopback-live")
                {
                    live_paint = Some(Instant::now() - started);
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
    let first_paint = first_paint.ok_or("The cold-start fixture did not present a saved frame")?;
    let elapsed = first_paint - started;
    let millis = |duration: Duration| duration.as_secs_f64() * 1000.0;
    println!(
        "PERF cold-start sessions=300 first_paint_ms={:.3} live_paint_ms={:.3} restore_ms={:.3} restore_wait_ms={:.3} window_ms={:.3} app_ms={:.3} reveal_ms={:.3} present_ms={:.3} pump_ms={:.3} frame_ms={:.3} acquire_ms={:.3} wait_ms={:.3}",
        millis(elapsed),
        live_paint.map_or(f64::INFINITY, millis),
        millis(restore_wall),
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
    if elapsed > Duration::from_millis(120) {
        return Err("The cold-start fixture exceeded the 120 ms first-paint limit".into());
    }
    if live_paint.is_none_or(|live| live > Duration::from_millis(300)) {
        return Err("The cold-start fixture exceeded the 300 ms loopback live paint limit".into());
    }
    Ok(())
}

fn loopback(server: TcpListener, stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        let (mut wire, _) = match server.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::park_timeout(Duration::from_millis(1));
                continue;
            }
            Err(_) => break,
        };
        let timeout = Some(Duration::from_millis(250));
        if wire.set_read_timeout(timeout).is_err() || wire.set_write_timeout(timeout).is_err() {
            continue;
        }
        let mut line = String::new();
        let mut input = BufReader::new(&mut wire);
        if input.read_line(&mut line).is_err() {
            continue;
        }
        let (kind, body) = match line.split_whitespace().nth(1) {
            Some("/api/sessions") => (
                "application/json",
                r#"[{"id":"loopback-live","name":"Live session","node_id":"fixture","transport":"acp"}]"#,
            ),
            Some("/api/events") => ("text/event-stream", ": ready\n\n"),
            Some("/api/status") => (
                "application/json",
                r#"{"authenticated":true,"claimed":true,"email":"cold@example.invalid"}"#,
            ),
            Some("/api/limits") => ("application/json", r#"{"limits":[]}"#),
            Some("/api/crew/threads") => ("application/json", r#"{"threads":[]}"#),
            _ => ("application/json", "[]"),
        };
        // Drain the headers before replying and closing so the peer can read the response.
        loop {
            line.clear();
            if !matches!(input.read_line(&mut line), Ok(n) if n > 2) {
                break;
            }
        }
        // The gateway buffers short HTTP headers and bodies into one write.
        let mut wire = BufWriter::with_capacity(1024, wire);
        let _ = write!(
            wire,
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).and_then(|_| wire.flush());
    }
}
