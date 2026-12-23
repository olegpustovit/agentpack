use crate::desktop::App;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use app_core::store::{ChatItem, Store};

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "perf/chat_stream.rs"]
pub(super) mod chat_stream;

pub(super) const WARMUP_FRAMES: usize = 82;
pub(super) const MEASURED_FRAMES: usize = 100;
#[cfg(any(target_os = "macos", target_os = "ios"))]
/// Of physical footprint, as the idle limit is.
pub(super) const LONG_CHAT_LIMIT: i64 = 50 << 20;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn messages(store: &mut Store, count: u64) {
    store.chats[0].items = (1..=count)
        .map(|seq| ChatItem {
            seq,
            ts: 0,
            kind: "agent_message_chunk".into(),
            text: Some("Fixture message".into()),
            subagent: None,
            status: None,
            detail: None,
            target: None,
        })
        .collect();
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn scroll(app: &mut App, index: usize) {
    if let Some(chat) = app.app.shell().chat.as_ref().filter(|chat| chat.scroll_handle().is_some()) {
        chat.scroll_fraction(&mut app.ui, index as f32 / (WARMUP_FRAMES + MEASURED_FRAMES - 1) as f32);
    }
}

#[cfg(target_os = "ios")]
fn resident_size() -> Option<i64> {
    let mut info = std::mem::MaybeUninit::<libc::mach_task_basic_info>::uninit();
    let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
    // Mach initializes the buffer when it returns the requested number of words.
    #[allow(deprecated)]
    let status = unsafe {
        libc::task_info(
            libc::mach_task_self(),
            libc::MACH_TASK_BASIC_INFO,
            info.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if status != libc::KERN_SUCCESS || count != libc::MACH_TASK_BASIC_INFO_COUNT {
        return None;
    }
    let bytes = unsafe { info.assume_init() }.resident_size;
    i64::try_from(bytes).ok().filter(|bytes| *bytes > 0)
}

#[cfg(target_os = "ios")]
pub(super) fn run_ios() -> Result<(), String> {
    use mem_sys::profile::thread_cpu_time_ns;
    use pxui_sdl::ios::{Schedule, Signal};
    use std::time::Instant;

    let mut store = app_core::fixtures::store();
    store.chats[0].requests.clear();
    messages(&mut store, 10_000);
    let mut store = Some(store);
    let mut app = None;
    let mut index = 0;
    let mut frames = 0;
    let mut allocations = 0;
    let mut build = [0; MEASURED_FRAMES];
    let mut cpu = [0; MEASURED_FRAMES];
    let mut wall = [0; MEASURED_FRAMES];
    // The Rust global allocator counts both crates when pxui is statically linked.
    pxui_sdl::ios::run("Agentpack", 1200, 800, Box::new(move |window, signal| {
        match signal {
            Signal::Initialize => {
                app = Some(App::open(window, store.take().unwrap(), None)?);
                return Ok(Schedule::NextFrame);
            }
            Signal::Finish => return Ok(Schedule::Exit),
            Signal::Frame => (),
            _ => return Ok(Schedule::NextFrame),
        }
        let app = app.as_mut().expect("initialized long-chat fixture");
        if index == 0 {
            // Fixture images can only upload once the iOS host is active.
            app.open_first_chat()?;
        }
        let started = Instant::now();
        mem_sys::local_reset();
        let cpu_start = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        if !app.pump(window)? {
            return Err("The long-chat window closed before measurement finished".into());
        }
        app.events.clear();
        scroll(app, index);
        let now = window.time();
        let frame = app.frame(window, now, true)?.ok_or("Missing forced long-chat frame")?;
        if index >= WARMUP_FRAMES {
            let measured = index - WARMUP_FRAMES;
            cpu[measured] = thread_cpu_time_ns().map_err(|error| error.to_string())? - cpu_start;
            wall[measured] = started.elapsed().as_nanos() as u64;
            build[measured] = frame.build_ns;
            frames += usize::from(frame.presented);
            allocations += mem_sys::local_alloc_count();
        }
        index += 1;
        if index < WARMUP_FRAMES + MEASURED_FRAMES {
            return Ok(Schedule::NextFrame);
        }
        build.sort_unstable();
        cpu.sort_unstable();
        wall.sort_unstable();
        let (build, cpu, wall) = (build[98], cpu[98], wall[98]);
        let rss = resident_size().ok_or("RSS is unavailable")?;
        let rss_mib = rss as f64 / (1 << 20) as f64;
        let footprint = mem_sys::phys_footprint().ok_or("Physical footprint is unavailable")?;
        let footprint_mib = footprint as f64 / (1 << 20) as f64;
        println!("PERF long-chat frames={frames} allocs={allocations} build_p99_ms={:.3} frame_p99_ms={:.3} frame_wall_p99_ms={:.3} footprint_mib={footprint_mib:.1} rss_mib={rss_mib:.1}", build as f64 / 1e6, cpu as f64 / 1e6, wall as f64 / 1e6);
        if !app.app.shell().chat.as_ref().is_some_and(|chat| chat.reaches_last_row()) {
            return Err("The long-chat workload did not reach row 10,000".into());
        }
        if frames != MEASURED_FRAMES || allocations != 0 {
            return Err("The long-chat workload requires 100 presented frames and zero allocations".into());
        }
        if build >= 1_500_000 || cpu >= 2_500_000 || wall >= 8_000_000 {
            return Err("The long-chat workload exceeded its frame budget".into());
        }
        if footprint > LONG_CHAT_LIMIT {
            return Err(format!("Memory {footprint_mib:.1} MiB exceeds the 50 MiB long-chat budget"));
        }
        println!("PERF long-chat passed");
        Ok(Schedule::Exit)
    }))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) const CHAT_BUILD_LIMIT: u64 = 1_500_000;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) const CHAT_CPU_LIMIT: u64 = 2_500_000;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn check_chat_frame_budget(name: &str, build_limit: u64, cpu_limit: u64, build: u64, cpu: u64, wall: u64) -> Result<(), String> {
    if build >= build_limit || cpu >= cpu_limit || wall >= 8_000_000 {
        return Err(format!("Performance workload {name} exceeded its frame budget"));
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn chat_frame_budgets_reject_each_limit() {
    assert!(check_chat_frame_budget("fixture", CHAT_BUILD_LIMIT, CHAT_CPU_LIMIT, 1_499_999, 2_499_999, 7_999_999).is_ok());
    assert!(check_chat_frame_budget("fixture", CHAT_BUILD_LIMIT, CHAT_CPU_LIMIT, 1_500_000, 0, 0).is_err());
    assert!(check_chat_frame_budget("fixture", CHAT_BUILD_LIMIT, CHAT_CPU_LIMIT, 0, 2_500_000, 0).is_err());
    assert!(check_chat_frame_budget("fixture", CHAT_BUILD_LIMIT, CHAT_CPU_LIMIT, 0, 0, 8_000_000).is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn present_fixture(app: &mut App, window: &mut pxui_host::Window) -> Result<(), String> {
    let deadline = window.time() + 1.0;
    while app.pump(window)? {
        let now = window.time();
        if app
            .frame(window, now, true)?
            .is_some_and(|frame| frame.presented)
        {
            return Ok(());
        }
        if now >= deadline {
            break;
        }
        window.wait(Some((now + 1.0 / 60.0).min(deadline)));
    }
    Err("The performance fixture did not present its initial frame".into())
}

#[cfg(target_os = "linux")]
pub(super) fn thread_cpu_time_ns() -> std::io::Result<u64> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) use mem_sys::profile::thread_cpu_time_ns;
