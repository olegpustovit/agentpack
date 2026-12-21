use crate::desktop::App;
use app_core::snapshot::Cache;
use app_core::store::{SessionRow, Store};
use pxui_host::Window;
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
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let mut app = App::open(&mut window, Store::from_snapshot(restored))?;
    let now = window.time();
    let presented = app
        .frame(&mut window, now, true)?
        .is_some_and(|frame| frame.presented);
    if !presented {
        return Err("The cold-start fixture did not present a frame".into());
    }
    let elapsed = started.elapsed();
    println!(
        "PERF cold-start sessions=300 first_paint_ms={:.3}",
        elapsed.as_secs_f64() * 1000.0
    );
    if elapsed > Duration::from_millis(120) {
        return Err("The cold-start fixture exceeded the 120 ms first-paint limit".into());
    }
    Ok(())
}
