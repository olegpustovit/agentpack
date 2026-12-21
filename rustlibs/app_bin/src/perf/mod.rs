//! Warm-path allocation checks for the native shell.
use crate::desktop::App;
use app_core::fixtures;
use app_core::store::Store;
use mem_sys::profile::thread_cpu_time_ns;
use pxui::ui::Role;
use pxui_host::Window;

const WARMUP_FRAMES: usize = 82;
const MEASURED_FRAMES: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scenario {
    Check,
    Idle600,
    SessionList,
}

pub(super) fn run(scenario: Scenario) -> Result<(), String> {
    mem_sys::set_peer(pxui::library_counter);
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let store = match scenario {
        Scenario::SessionList => fixtures::store_with_session_rows(1000),
        _ => Store::default(),
    };
    let mut app = App::open(&mut window, store)?;
    let now = window.time();
    let mut build = [0; MEASURED_FRAMES];
    let mut frame = [0; MEASURED_FRAMES];
    let mut frames = 0;
    let mut allocs = 0;
    let mut point = (600.0, 400.0);
    let search_needle: &[u8] = b"Conversation";

    if scenario == Scenario::SessionList {
        app.settle_redraw();
        app.perf_set_build_search(search_needle);
    }
    for index in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        if index == WARMUP_FRAMES && scenario == Scenario::Check {
            app.settle_redraw();
        }
        let time = now + index as f64 / 60.0;
        let measured = index >= WARMUP_FRAMES;
        if index == WARMUP_FRAMES && scenario == Scenario::Idle600 {
            app.settle_redraw();
        }
        if measured && scenario == Scenario::Idle600 {
            if index == WARMUP_FRAMES && app.ui.repaint_at().is_some() {
                return Err("Idle workload entered measurement with a repaint pending".into());
            }
            app.events.clear();
            mem_sys::local_reset();
            let idle_time =
                now + WARMUP_FRAMES as f64 / 60.0 + 6.0 * (index - WARMUP_FRAMES + 1) as f64;
            frames += usize::from(app.frame(&mut window, idle_time, false)?.is_some());
            allocs += mem_sys::local_alloc_count();
            continue;
        }

        if scenario == Scenario::SessionList && index + 20 >= WARMUP_FRAMES && !measured {
            let time = now + index as f64 / 60.0;
            app.events.clear();
            let _ = app.frame_warm_build_list(&mut window, time, true)?;
            continue;
        }
        if measured && scenario == Scenario::SessionList {
            app.perf_set_build_search(search_needle);
            mem_sys::local_reset();
            let start = thread_cpu_time_ns().map_err(|error| error.to_string())?;
            let outcome = app
                .frame_warm_build_list(&mut window, time, true)?
                .expect("forced warm build frame");
            let end = thread_cpu_time_ns().map_err(|error| error.to_string())?;
            let allocations = mem_sys::local_alloc_count();
            let sample = index - WARMUP_FRAMES;
            frames += usize::from(outcome.presented);
            build[sample] = outcome.build_ns;
            frame[sample] = end - start;
            allocs += allocations;
            continue;
        }

        mem_sys::local_reset();
        let start = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        if !app.pump(&mut window)? {
            return Err("Window closed before performance measurement finished".into());
        }
        if scenario == Scenario::Check && measured {
            let _ = point;
        }
        let outcome = app.frame(&mut window, time, true)?.expect("forced frame");
        let end = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        let allocations = mem_sys::local_alloc_count();
        if scenario == Scenario::Check && index == 0 {
            if let Some(anchor) = pxui::testing::find(&app.ui, Role::Button, "Crew")
                .or_else(|| pxui::testing::find(&app.ui, Role::Label, "Build list"))
            {
                point = (
                    (anchor.x + anchor.w / 2.0) as f64,
                    (anchor.y + anchor.h / 2.0) as f64,
                );
            }
        }
        if measured {
            let sample = index - WARMUP_FRAMES;
            frames += usize::from(outcome.presented);
            build[sample] = outcome.build_ns;
            frame[sample] = end - start;
            allocs += allocations;
        }
    }

    let (name, expected) = match scenario {
        Scenario::Check => ("check", MEASURED_FRAMES),
        Scenario::Idle600 => ("idle-600", 0),
        Scenario::SessionList => ("session-list", MEASURED_FRAMES),
    };
    build.sort_unstable();
    frame.sort_unstable();
    let rss_mib = mem_sys::resident_size().ok_or("RSS is unavailable")? as f64 / 1_048_576.0;
    println!(
        "PERF {name} frames={frames} allocs={allocs} build_p99_ms={:.3} frame_p99_ms={:.3} rss_mib={rss_mib:.1}",
        build[98] as f64 / 1_000_000.0,
        frame[98] as f64 / 1_000_000.0,
    );
    if frames != expected || allocs != 0 {
        return Err(format!(
            "Performance workload {name} expected {expected} frames and zero allocations, got {frames} frames and {allocs} allocs"
        ));
    }
    Ok(())
}
