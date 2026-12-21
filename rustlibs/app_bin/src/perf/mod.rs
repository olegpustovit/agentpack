//! Warm-path allocation checks for the native shell.
pub(super) mod chat_stream;
mod cold_start;
mod terminal;

use crate::desktop::App;
use app_core::fixtures;
use app_core::store::Store;
use input::{Event, Key};
use mem_sys::profile::thread_cpu_time_ns;
use pxui::ui::Role;
use pxui_host::Window;
use std::time::Instant;

const WARMUP_FRAMES: usize = 82;
const MEASURED_FRAMES: usize = 100;
const MIB: i64 = 1 << 20;
const IDLE_FOOTPRINT_LIMIT: i64 = 45 * MIB;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scenario {
    Check,
    Idle600,
    SessionList,
    History,
    NewSession,
    BrowseFolders,
    GithubSession,
    StartPackages,
    ChatGit,
    ChatGitConflict,
    CrewDispatch,
    Visibility,
    ColdStart,
    Memory,
    Terminal,
    ChatStream,
    Project(app_ui::shell::project::Section),
    Usage,
    Machines,
    Machine,
    Settings,
    Pane(app_ui::settings::Pane),
    Crew(&'static str, &'static str),
}

fn present_fixture(app: &mut App, window: &mut Window) -> Result<(), String> {
    let deadline = window.time() + 1.0;
    while app.pump(window)? {
        let now = window.time();
        if app.frame(window, now, true)?.is_some_and(|frame| frame.presented) {
            return Ok(());
        }
        if now >= deadline {
            break;
        }
        window.wait(Some((now + 1.0 / 60.0).min(deadline)));
    }
    Err("The performance fixture did not present its initial frame".into())
}

pub(super) fn run(scenario: Scenario, store: Store) -> Result<(), String> {
    if scenario == Scenario::ColdStart {
        return cold_start::run();
    }
    if scenario == Scenario::ChatStream {
        return chat_stream::run();
    }
    mem_sys::set_peer(pxui::library_counter);
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let store = match scenario {
        Scenario::Terminal | Scenario::ChatGit | Scenario::ChatGitConflict | Scenario::CrewDispatch => fixtures::store(),
        Scenario::SessionList => fixtures::store_with_session_rows(1000),
        _ => store,
    };
    let sessions = store.sessions.len();
    let mut app = App::open(&mut window, store)?;
    if scenario == Scenario::Terminal {
        app.show_fixture_terminal(false)?;
    }
    let mut build = [0; MEASURED_FRAMES];
    let mut frame = [0; MEASURED_FRAMES];
    let mut wall = [0; MEASURED_FRAMES];
    let mut work = [0; MEASURED_FRAMES];
    let mut frames = 0;
    let mut allocs = 0;
    let mut point = (600.0, 400.0);
    let mut usage_chart: Option<pxui::geom::Rect> = None;
    let search_needle: &[u8] = b"Conversation";

    let session_sheet: Option<fn() -> app_ui::shell::new_session::NewSheet> = match scenario {
        Scenario::NewSession => Some(app_ui::shell::new_session::fixture),
        Scenario::BrowseFolders => Some(app_ui::shell::new_session::browse_fixture),
        Scenario::GithubSession => Some(app_ui::shell::new_session::github_fixture),
        Scenario::StartPackages => Some(app_ui::shell::new_session::packages_fixture),
        _ => None,
    };
    if let Some(fixture) = session_sheet {
        app.perf_show_new_session(fixture());
    }
    if scenario == Scenario::CrewDispatch {
        app.perf_show_crew_dispatch();
    }
    if matches!(scenario, Scenario::ChatGit | Scenario::ChatGitConflict) {
        app.perf_show_chat_git(scenario == Scenario::ChatGitConflict);
    }
    if matches!(scenario, Scenario::History | Scenario::Visibility) {
        app.perf_show_history(scenario == Scenario::Visibility);
    }
    if scenario == Scenario::SessionList {
        app.settle_redraw();
        app.perf_set_build_search(search_needle);
    }
    if let Scenario::Project(section) = scenario { app.perf_show_project(section); }
    if scenario == Scenario::Usage {
        app.perf_show_usage();
        app.ui.set_a11y(true);
    }
    if matches!(scenario, Scenario::Machines | Scenario::Machine) {
        app.perf_show_machines(scenario == Scenario::Machine);
    }
    if scenario == Scenario::Settings {
        app.perf_show_settings();
    }
    if let Scenario::Pane(pane) = scenario {
        app.perf_show_settings_pane(pane);
    }
    if let Scenario::Crew(_, path) = scenario {
        app.perf_show_crew(path);
    }
    // AppKit can expose a window after a tight loop has already spent its warmup iterations.
    present_fixture(&mut app, &mut window)?;
    let now = window.time();
    let mut terminal = (scenario == Scenario::Terminal)
        .then(terminal::Burst::start)
        .transpose()?;
    for index in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        if index == WARMUP_FRAMES && scenario == Scenario::Check {
            app.settle_redraw();
        }
        let time = now + index as f64 / 60.0;
        let measured = index >= WARMUP_FRAMES;
        if index == WARMUP_FRAMES && matches!(scenario, Scenario::Idle600 | Scenario::Memory) {
            app.settle_redraw();
        }
        if measured && matches!(scenario, Scenario::Idle600 | Scenario::Memory) {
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
            let wall_start = Instant::now();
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
            wall[sample] = wall_start.elapsed().as_nanos();
            work[sample] = wall[sample].saturating_sub(outcome.acquire_ns);
            allocs += allocations;
            continue;
        }

        let terminal_damage = terminal
            .as_mut()
            .map(|burst| burst.frame(index))
            .transpose()?;
        mem_sys::local_reset();
        let wall_start = Instant::now();
        let start = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        if let Some(damage) = terminal_damage {
            app.update_terminal(damage)?;
        }
        if !app.pump(&mut window)? {
            return Err("Window closed before performance measurement finished".into());
        }
        if scenario == Scenario::Check && measured {
            let _ = point;
        }
        if scenario == Scenario::Terminal {
            match index % 20 {
                6 | 8 => app.events.extend([
                    Event::KeyPressed(Key::Ctrl),
                    Event::KeyPressed(Key::KeyChar('\u{60}')),
                ]),
                7 | 9 => app.events.extend([
                    Event::KeyReleased(Key::KeyChar('\u{60}')),
                    Event::KeyReleased(Key::Ctrl),
                ]),
                _ => {}
            }
        }
        if let Some(chart) = usage_chart {
            let fraction = (index % 7) as f64 / 6.0;
            let x = f64::from(chart.x + 2.0) + f64::from(chart.w - 4.0) * fraction;
            app.events.push(input::Event::PointerMoved((x, f64::from(chart.y + 8.0))));
        }
        let outcome = app.frame(&mut window, time, true)?.expect("forced frame");
        if scenario == Scenario::Terminal && app.terminal_open() && index % 20 != 8 {
            app.terminal_grid()
                .ok_or_else(|| format!("Terminal viewport has no grid on frame {index}"))?;
        }
        let end = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        let allocations = mem_sys::local_alloc_count();
        if scenario == Scenario::Usage && index == 0 {
            usage_chart = Some(pxui::testing::find(&app.ui, Role::Slider, "Output tokens over time")
                .ok_or("Usage chart is missing from the performance frame")?);
        }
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
        if scenario == Scenario::Terminal && app.terminal_open() == matches!(index % 20, 6 | 7) {
            return Err(format!("Unexpected panel state on terminal frame {index}"));
        }
        if measured {
            let sample = index - WARMUP_FRAMES;
            frames += usize::from(outcome.presented);
            build[sample] = outcome.build_ns;
            frame[sample] = end - start;
            wall[sample] = wall_start.elapsed().as_nanos();
            work[sample] = wall[sample].saturating_sub(outcome.acquire_ns);
            allocs += allocations;
        }
    }

    let (name, expected) = match scenario {
        Scenario::Check => ("check", MEASURED_FRAMES),
        Scenario::Idle600 => ("idle-600", 0),
        Scenario::SessionList => ("session-list", MEASURED_FRAMES),
        Scenario::History => ("build-history", MEASURED_FRAMES),
        Scenario::NewSession => ("new-session", MEASURED_FRAMES),
        Scenario::BrowseFolders => ("browse-folders", MEASURED_FRAMES),
        Scenario::GithubSession => ("github-session", MEASURED_FRAMES),
        Scenario::StartPackages => ("start-packages", MEASURED_FRAMES),
        Scenario::ChatGit => ("chat-git", MEASURED_FRAMES),
        Scenario::ChatGitConflict => ("chat-git-conflict", MEASURED_FRAMES),
        Scenario::CrewDispatch => ("crew-dispatch", MEASURED_FRAMES),
        Scenario::Visibility => ("session-visibility", MEASURED_FRAMES),
        Scenario::Memory => ("memory", 0),
        Scenario::Terminal => ("terminal", MEASURED_FRAMES),
        Scenario::ColdStart | Scenario::ChatStream => unreachable!(),
        Scenario::Project(section) => (section.scenario(), MEASURED_FRAMES),
        Scenario::Usage => ("usage", MEASURED_FRAMES),
        Scenario::Machines => ("machines", MEASURED_FRAMES),
        Scenario::Machine => ("machine", MEASURED_FRAMES),
        Scenario::Settings => ("settings", MEASURED_FRAMES),
        Scenario::Pane(pane) => (pane.anchor(), MEASURED_FRAMES),
        Scenario::Crew(name, _) => (name, MEASURED_FRAMES),
    };
    build.sort_unstable();
    frame.sort_unstable();
    wall.sort_unstable();
    work.sort_unstable();
    let footprint = mem_sys::phys_footprint().ok_or("Physical footprint is unavailable")?;
    let footprint_mib = footprint as f64 / MIB as f64;
    let rss_mib = mem_sys::resident_size().ok_or("RSS is unavailable")? as f64 / MIB as f64;
    // Sample before formatting the report, which can initialize stdout's buffer.
    let app_live_bytes = mem_sys::own(mem_sys::COUNT_LIVE);
    let pxui_live_bytes = pxui::library_counter(mem_sys::COUNT_LIVE);
    println!(
        "PERF {name} sessions={sessions} frames={frames} allocs={allocs} build_p99_ms={:.3} frame_p99_ms={:.3} frame_wall_p99_ms={:.3} work_wall_p99_ms={:.3} footprint_mib={footprint_mib:.1} rss_mib={rss_mib:.1}",
        build[98] as f64 / 1_000_000.0,
        frame[98] as f64 / 1_000_000.0,
        wall[98] as f64 / 1_000_000.0,
        work[98] as f64 / 1_000_000.0,
    );
    if scenario == Scenario::Memory {
        let extent = window.extent();
        let (width, height) = extent.logical;
        let (drawable_width, drawable_height) = extent.drawable;
        let bytes = app.ui.bytes();
        println!(
            "MEMORY logical={width}x{height} drawable={drawable_width}x{drawable_height} app_live_bytes={app_live_bytes} pxui_live_bytes={pxui_live_bytes} pxui_atlas_bytes={} pxui_glyph_list_bytes={} pxui_text_undo_bytes={} budget_mib={}",
            bytes.atlas,
            bytes.glyph_lists,
            bytes.text_undo,
            IDLE_FOOTPRINT_LIMIT / MIB,
        );
        // Keep the settled window alive while a profiler reads the process map.
        if std::env::var_os("AGENTPACK_APP_MEMORY_PROBE_WAIT").is_some() {
            use std::io::Read;
            let _ = std::io::stdin().read(&mut [0]);
        }
        if footprint > IDLE_FOOTPRINT_LIMIT {
            return Err(format!(
                "Physical footprint {footprint_mib:.1} MiB exceeds the {} MiB idle budget",
                IDLE_FOOTPRINT_LIMIT / MIB,
            ));
        }
    }
    if frames != expected || allocs != 0 {
        return Err(format!(
            "Performance workload {name} expected {expected} frames and zero allocations, got {frames} frames and {allocs} allocs"
        ));
    }
    if scenario == Scenario::Terminal && work[98] >= 8_000_000 {
        return Err("Terminal frame work wall p99 exceeded 8 ms".into());
    }
    if scenario == Scenario::Idle600 {
        chat_stream::check_idle_wake(&mut app, &mut window)?;
    }
    Ok(())
}
