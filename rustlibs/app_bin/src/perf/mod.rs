//! LocalWave's 82 warm-up and 100 measured frames, with both copies of mem_sys counting.
use crate::desktop::App;
use app_core::store::Store;
use input::{Event, MouseButton};
use mem_sys::profile::thread_cpu_time_ns;
use pxui::ui::Role;
use pxui_host::Window;

const WARMUP_FRAMES: usize = 82;
const MEASURED_FRAMES: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scenario {
    Check,
    Idle600,
}

pub(super) fn run(scenario: Scenario) -> Result<(), String> {
    mem_sys::set_peer(pxui::library_counter);
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let mut app = App::open(&mut window, Store::default())?;
    let now = window.time();
    let mut build = [0; MEASURED_FRAMES];
    let mut frame = [0; MEASURED_FRAMES];
    let mut frames = 0;
    let mut allocs = 0;
    let mut point = (0.0, 0.0);
    if scenario == Scenario::Check {
        app.accessibility.force(true);
    }

    for index in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        let time = now + index as f64 / 60.0;
        let measured = index >= WARMUP_FRAMES;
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

        mem_sys::local_reset();
        let start = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        if !app.pump(&mut window)? {
            return Err("Window closed before performance measurement finished".into());
        }
        if scenario == Scenario::Check {
            match index % 10 {
                8 => app
                    .events
                    .push(Event::PointerPressed(MouseButton::LeftButton, point)),
                9 => app
                    .events
                    .push(Event::PointerReleased(MouseButton::LeftButton, point)),
                _ => {}
            }
        }
        let outcome = app.frame(&mut window, time, true)?.expect("forced frame");
        let end = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        let allocations = mem_sys::local_alloc_count();
        if scenario == Scenario::Check && index == 0 {
            let button = pxui::testing::find(&app.ui, Role::Button, "Switch label")
                .ok_or("Performance workload could not find the switch label button")?;
            point = (
                (button.x + button.w / 2.0) as f64,
                (button.y + button.h / 2.0) as f64,
            );
        }
        if scenario == Scenario::Check && outcome.toggled != (index % 10 == 9) {
            return Err(format!(
                "Unexpected button response on performance frame {index}"
            ));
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
            "Performance workload {name} expected {expected} frames and zero allocations"
        ));
    }
    Ok(())
}
