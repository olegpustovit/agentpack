use crate::desktop::App;
use app_core::snapshot::Cache;
use app_core::store::{SessionRow, Store};
use pxui_host::{MetalWarmup, Window};
use std::time::{Duration, Instant};

pub(super) fn run() -> Result<(), String> {
    let scratch = std::env::temp_dir().join(format!("agentpack-cold-start-{}", std::process::id()));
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

    let started = Instant::now();
    let restored = std::thread::spawn(move || snapshot.load())
        .join()
        .map_err(|_| "snapshot reader failed")?
        .map_err(|error| error.to_string())?;
    if restored.sessions.len() != 300 {
        return Err("The cold-start fixture needs 300 saved sessions".into());
    }
    let restored_at = Instant::now();
    let warmup = MetalWarmup::start();
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let window_at = Instant::now();
    let mut app = App::open(&mut window, Store::from_snapshot(restored), None)?;
    drop(warmup);
    let app_at = Instant::now();
    let deadline = window.time() + 1.0;
    let mut presented = false;
    let mut pump_wall = Duration::ZERO;
    let mut frame_wall = Duration::ZERO;
    let mut wait_wall = Duration::ZERO;
    let mut acquire_ns = 0;
    loop {
        let phase = Instant::now();
        let open = app.pump(&mut window)?;
        pump_wall += phase.elapsed();
        if !open {
            break;
        }
        let now = window.time();
        let phase = Instant::now();
        let frame = app.frame(&mut window, now, false)?;
        frame_wall += phase.elapsed();
        if let Some(frame) = frame {
            acquire_ns += frame.acquire_ns;
            if frame.presented {
                presented = true;
                break;
            }
        }
        if now >= deadline {
            break;
        }
        let phase = Instant::now();
        app.wait_for_work(&mut window, Some(deadline));
        wait_wall += phase.elapsed();
    }
    if !presented {
        return Err("The cold-start fixture did not present a frame".into());
    }
    let first_paint = Instant::now();
    let elapsed = first_paint - started;
    let millis = |duration: Duration| duration.as_secs_f64() * 1000.0;
    println!(
        "PERF cold-start sessions=300 first_paint_ms={:.3} restore_ms={:.3} window_ms={:.3} app_ms={:.3} present_ms={:.3} pump_ms={:.3} frame_ms={:.3} acquire_ms={:.3} wait_ms={:.3}",
        millis(elapsed),
        millis(restored_at - started),
        millis(window_at - restored_at),
        millis(app_at - window_at),
        millis(first_paint - app_at),
        millis(pump_wall),
        millis(frame_wall),
        acquire_ns as f64 / 1e6,
        millis(wait_wall),
    );
    if elapsed > Duration::from_millis(120) {
        return Err("The cold-start fixture exceeded the 120 ms first-paint limit".into());
    }
    Ok(())
}
