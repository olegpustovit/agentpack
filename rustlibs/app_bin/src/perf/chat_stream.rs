use crate::desktop::App;
use crate::runtime::{ChatInbox, wake_window};
use app_core::conversation::{Row, RowReceiver, row_channel};
use app_core::store::Store;
use pxui::images::Images;
use pxui::ui::Size;
use pxui::{Node, Ui};
use pxui_host::Window;
use std::io::Write;
use std::time::{Duration, Instant};

const HZ: usize = 60;
const DELTAS: usize = 200;
const FRAMES: usize = 30 * HZ;
const TOTAL: usize = 30 * DELTAS;

pub(crate) struct Stream {
    inbox: ChatInbox,
    rows: Vec<Row>,
    seen: usize,
}

impl Stream {
    fn new(rows: RowReceiver) -> Self {
        Self {
            inbox: ChatInbox::performance(rows),
            rows: Vec::with_capacity(256),
            seen: 0,
        }
    }

    pub fn drain(&mut self) -> Result<bool, String> {
        let count = self
            .inbox
            .drain(&mut self.rows, |_| {})
            .map_err(|error| format!("stream error: {:?}", error.kind))?;
        self.seen += count;
        Ok(count != 0)
    }

    pub fn draw(&self, ui: &mut Ui, images: &Images) {
        ui.column(Node::column().h(Size::Grow), |ui| {
            crate::live_view::draw_rows(ui, &self.rows, images);
        });
    }
}

fn pace(deadline: Instant) {
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if left.is_zero() {
            break;
        }
        std::thread::park_timeout(left);
    }
}

pub(super) fn run() -> Result<(), String> {
    mem_sys::set_peer(pxui::library_counter);
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let (mut decoder, send, rows) = row_channel(wake_window(&window));
    let mut app = App::open(&mut window, Store::default())?;
    app.stream = Some(Stream::new(rows));
    app.performance_session();
    let started = Instant::now();
    let producer = std::thread::spawn(move || {
        let mut line = Vec::with_capacity(256);
        mem_sys::local_reset();
        for seq in 1..=TOTAL {
            pace(started + Duration::from_secs_f64((seq - 1) as f64 / DELTAS as f64));
            line.clear();
            write!(line, r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"text":{{"text":" a"}}}}}}"#).unwrap();
            let update = decoder.ingest(&line).unwrap().unwrap();
            if !send.publish(Ok(update)) {
                break;
            }
        }
        (mem_sys::local_alloc_count(), started.elapsed())
    });
    let time = window.time();
    let mut wall = Vec::with_capacity(FRAMES + HZ);
    let mut build = Vec::with_capacity(FRAMES + HZ);
    let mut warm_allocs = 0;
    let mut app_allocs = 0;
    for frame in 0..FRAMES + HZ {
        pace(started + Duration::from_secs_f64(frame as f64 / HZ as f64));
        mem_sys::local_reset();
        let frame_started = Instant::now();
        if !app.pump(&mut window)? {
            return Err("The chat performance window closed".into());
        }
        let frame_time = window.time().max(time + frame as f64 / HZ as f64);
        let result = app
            .frame(&mut window, frame_time, true)?
            .expect("forced chat frame");
        let allocations = mem_sys::local_alloc_count();
        if frame >= super::WARMUP_FRAMES {
            wall.push(frame_started.elapsed().as_nanos() as u64);
            build.push(result.build_ns);
            warm_allocs += allocations;
            app_allocs += mem_sys::own(mem_sys::COUNT_LOCAL_ALLOCS);
        }
        if app.stream.as_ref().unwrap().seen == TOTAL {
            break;
        }
    }
    let passed = app.stream.take().unwrap().seen;
    let (worker_allocs, producer_wall) = producer.join().map_err(|_| "chat producer panicked")?;
    let p99 = |samples: &mut [u64]| -> f64 {
        samples.sort_unstable();
        samples
            .get(samples.len() * 99 / 100)
            .copied()
            .unwrap_or_default() as f64
            / 1e6
    };
    println!(
        "PERF chat-stream deltas={passed} frames={} allocs={warm_allocs} app_allocs={app_allocs} worker_allocs_per_1000={:.1} build_p99_ms={:.3} frame_p99_ms={:.3} producer_s={:.3} elapsed_s={:.3}",
        wall.len(),
        worker_allocs as f64 / (passed as f64 / 1000.0),
        p99(&mut build),
        p99(&mut wall),
        producer_wall.as_secs_f64(),
        started.elapsed().as_secs_f64()
    );
    if passed != TOTAL || warm_allocs != 0 {
        return Err(
            "The chat workload requires all 6000 deltas and zero warm-frame allocations".into(),
        );
    }
    Ok(())
}

pub(super) fn check_idle_wake(app: &mut App, window: &mut Window) -> Result<(), String> {
    let (mut decoder, send, rows) = row_channel(wake_window(window));
    let change = decoder
        .ingest(
            br#"{"seq":1,"kind":"agent_message_chunk","payload":{"text":{"text":"Wake fixture"}}}"#,
        )
        .expect("valid wake fixture")
        .expect("wake fixture changes a row");
    app.stream = Some(Stream::new(rows));
    app.performance_session();
    if !app.pump(window)? {
        return Err("The wake test window closed".into());
    }
    let now = window.time().max(app.ui.now());
    app.frame(window, now, true)?;
    app.settle_redraw();

    // Let the route's initial native events settle before testing the worker wake.
    let settle_by = window.time() + 1.0;
    loop {
        let quiet_until = window.time() + 0.05;
        if quiet_until > settle_by {
            return Err("The wake test window did not become idle".into());
        }
        window.wait(Some(quiet_until));
        let now = window.time();
        if !app.pump(window)? {
            return Err("The wake test window closed".into());
        }
        let frame = app.frame(window, now.max(app.ui.now()), false)?;
        if now >= quiet_until && frame.is_none() {
            break;
        }
    }

    std::thread::scope(|scope| {
        let started = window.time();
        let deadline = started + 1.0;
        let send_at = Instant::now() + Duration::from_millis(25);
        let worker = scope.spawn(move || {
            pace(send_at);
            send.publish(Ok(change))
        });
        loop {
            window.wait(Some(deadline));
            let now = window.time();
            if now >= deadline {
                return Err("A worker row did not wake the idle window".into());
            }
            if !app.pump(window)? {
                return Err("The wake test window closed".into());
            }
            let frame = app.frame(window, now.max(app.ui.now()), false)?;
            if app.stream.as_ref().is_some_and(|stream| stream.seen == 1) {
                if frame.is_none() || !worker.join().map_err(|_| "Wake worker panicked")? {
                    return Err("The worker row did not trigger a frame".into());
                }
                println!(
                    "PERF worker-wake rows=1 wait_ms={:.3}",
                    (now - started) * 1000.0
                );
                return Ok(());
            }
        }
    })
}
