use crate::chat_text::{ChatText, Layout};
use crate::desktop::App;
use crate::runtime::{wake_window, ChatInbox};
use app_core::conversation::{row_channel, Conversation, Row, RowReceiver, RowSender, ROW_BATCH};
use app_core::store::Store;
use pxui::images::Images;
use pxui::ui::Size;
use pxui::{Node, Ui};
use pxui_host::Window;
use std::io::Write;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
#[cfg(target_os = "macos")]
use {app_core::conversation::Kind, std::sync::mpsc};

const HZ: usize = 60;
const DELTAS: usize = 200;
const FRAMES: usize = 30 * HZ;
const TOTAL: usize = 30 * DELTAS;
const FIRST_DELTAS: usize = 2 * ROW_BATCH;
const WARMUP_DELTAS: usize = super::WARMUP_FRAMES * DELTAS / HZ;
#[cfg(target_os = "macos")]
pub(crate) const HISTORY_ROWS: usize = 10_000;
/// pxui's 26 glyph, paint and GPU buffers may each double four times while one message grows to 12 KB.
pub(crate) const BUFFER_GROWTH: u64 = 4 * 26;
// Rounded up from the Linux counting run with 6,000 deltas (2.7 events, 39,297 layout per 1,000).
const EVENTS_ALLOCS_PER_1000: u64 = 3;
const LAYOUT_ALLOCS_PER_1000: u64 = 40_000;

pub(crate) struct Stream {
    inbox: ChatInbox,
    rows: Vec<Row>,
    seen: usize,
    view: app_ui::chat::LiveRows,
    text: Option<ChatText>,
    details: Option<TranscriptDetails>,
}

struct TranscriptDetails {
    file: Option<Result<crate::network::TextFile, app_core::client::Error>>,
}

impl Stream {
    fn new(rows: RowReceiver<Option<Layout>>, text: Option<ChatText>) -> Self {
        Self {
            inbox: ChatInbox::performance(rows),
            rows: Vec::with_capacity(256),
            seen: 0,
            view: Default::default(),
            text,
            details: None,
        }
    }

    pub fn drain(&mut self, ui: &mut Ui) -> Result<bool, String> {
        let count = self
            .inbox
            .drain(ui, &mut self.rows, |_| {})
            .map_err(|error| format!("stream error: {:?}", error.kind))?;
        self.seen += count;
        if count != 0 {
            self.view.changed();
            self.view.prepare(&[], &self.rows, "");
        }
        Ok(count != 0)
    }

    pub fn draw(&mut self, ui: &mut Ui, images: &Images, store: &app_core::store::Store) {
        ui.column(Node::column().h(Size::Grow), |ui| {
            let scope = self.details.as_ref().and_then(|_| store.sessions.first())
                .map(|chat| (chat.node_id.as_ref(), chat.id.as_ref()));
            let filters = app_ui::SessionQuery::default();
            self.view.draw(ui, &[], &self.rows, images, store, scope.map(|(node, id)| (node, id, &filters)));
            if let Some(details) = &self.details {
                if let Some(file) = &details.file {
                    super::super::live_view::draw_chat_file(ui, "/tmp/results.txt", Some(file));
                }
            }
        });
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn transcript(app: &mut App, open_file: bool) -> Result<(), String> {
        let (_, _sender, rows) = row_channel(Arc::new(|| {}), |_| None).map_err(|error| error.to_string())?;
        let mut decoder = Conversation::default();
        for event in [
            r#"{"seq":1,"kind":"prompt","payload":{"text":"Check the build output"}}"#,
            r#"{"seq":2,"kind":"tool_call","payload":{"toolCallId":"script-cell-fixture","status":"in_progress","title":"Execute","rawInput":{"code":"text(42)"}}}"#,
            r#"{"seq":3,"kind":"tool_call","payload":{"toolCallId":"child","title":"Read notes","_cell":"script-cell-fixture","status":"completed","rawOutput":"Fixture notes"}}"#,
            r#"{"seq":4,"kind":"tool_call_update","payload":{"toolCallId":"script-cell-fixture","status":"completed","rawOutput":{"cell_id":"fixture","output":"42"}}}"#,
            r#"{"seq":5,"kind":"agent_message_chunk","payload":{"text":"Open [the results](/tmp/results.txt)"}}"#,
            r#"{"seq":6,"kind":"tool_call","payload":{"toolCallId":"legacy","title":"Execute archived script","rawInput":{"server":"agentpack","tool":"execute","arguments":{"code":"return 42"}}}}"#,
            r#"{"seq":7,"kind":"tool_call_update","payload":{"toolCallId":"legacy","status":"completed","rawOutput":{"cell_id":"old","running":true}}}"#,
            r#"{"seq":8,"kind":"tool_call","payload":{"toolCallId":"legacy-wait","title":"wait_cell","rawInput":{"cell_id":"old"}}}"#,
            r#"{"seq":9,"kind":"tool_call_update","payload":{"toolCallId":"legacy-wait","status":"completed","rawOutput":{"structuredContent":{"cell_id":"old","output":"Archived result","result":42}}}}"#,
        ] {
            decoder.ingest(event.as_bytes()).map_err(|error| format!("transcript fixture: {error:?}"))?;
        }
        let mut stream = Self::new(rows, None);
        stream.rows.extend_from_slice(decoder.rows());
        stream.view.prepare(&[], &stream.rows, "");
        stream.view.allow_message_actions(true, true, true, true);
        stream.view.perf_expand_tool(2);
        stream.view.perf_expand_tool(6);
        if !open_file { stream.view.perf_open_row_menu(1); }
        stream.details = Some(TranscriptDetails {
            file: open_file.then(|| Ok(crate::network::TextFile::new("42\nTest fixtures passed\n".into()))),
        });
        app.stream = Some(stream);
        app.performance_session();
        Ok(())
    }

    pub fn finish(&mut self, ui: &Ui) -> bool {
        let redraw = self.view.finish(ui);
        if let (Some(text), Some(width)) = (&self.text, self.view.text_width(ui)) {
            text.set_width(width);
            self.view.prewarm(&[], &self.rows, width,
                |width, markdown| self.inbox.prewarm(width, markdown));
        }
        redraw
    }
}

#[cfg(target_os = "macos")]
pub(crate) struct Fixture {
    decoder: Conversation,
    sender: RowSender,
    ready: mpsc::Receiver<()>,
    length: usize,
    line: Vec<u8>,
    history: usize,
    mixed: bool,
}

#[cfg(target_os = "macos")]
impl Fixture {
    pub fn start(app: &mut App, history: usize, mixed: bool) -> Result<Self, String> {
        let text = ChatText::new(&mut app.ui).map_err(|error| error.to_string())?;
        let worker_text = text.clone();
        let (done, ready) = mpsc::channel();
        let (mut decoder, sender, rows) = row_channel(
            Arc::new(move || {
                let _ = done.send(());
            }),
            move |row| worker_text.prepare_request(row),
        )
        .map_err(|error| error.to_string())?;
        let mut stream = Stream::new(rows, Some(text));
        let mut line = Vec::new();
        let varied: Option<[String; 8]> = (!mixed && history > 0).then(|| std::array::from_fn(|i| {
            "An older message that wraps across several lines in the transcript. ".repeat(i + 1)
        }));
        for seq in 1..=history {
            let prompt = varied.as_ref().map_or("Fixture message", |rows| rows[seq % rows.len()].as_str());
            line.clear();
            write!(line, r#"{{"seq":{seq},"kind":"prompt","payload":{{"text":"{prompt}"}}}}"#)
                .expect("writing to a Vec");
            decoder.ingest(&line).map_err(|error| format!("fixture history: {error:?}"))?;
        }
        if decoder.rows().len() != history {
            return Err(format!("The fixture stream did not start with {history} rows"));
        }
        stream.rows.extend_from_slice(decoder.rows());
        app.stream = Some(stream);
        app.performance_session();
        Ok(Self {
            decoder,
            sender,
            ready,
            length: 0,
            line,
            history,
            mixed,
        })
    }

    pub fn advance(&mut self, index: usize, frames: usize) -> Result<(), String> {
        let length = (index + 1) * TOTAL / frames;
        let seq = self.history + index + 1;
        self.line.clear();
        if self.mixed && index % 2 == 0 {
            write!(self.line, r#"{{"seq":{seq},"kind":"tool_call","payload":{{"toolCallId":"tool-{seq}","status":"completed","title":"Read notes"}}}}"#)
                .expect("writing to a Vec");
        } else {
            let chunk = "a".repeat(length - self.length);
            write!(self.line, r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"text":{{"text":"{chunk}"}}}}}}"#)
                .expect("writing to a Vec");
        }
        let change = self
            .decoder
            .ingest(&self.line)
            .map_err(|error| format!("fixture stream: {error:?}"))?
            .ok_or("Fixture stream did not update the row")?;
        if !self.sender.publish(change) {
            return Err("Fixture stream worker stopped".into());
        }
        self.ready
            .recv_timeout(Duration::from_secs(1))
            .map_err(|_| "Fixture stream did not prepare a row")?;
        self.length = length;
        Ok(())
    }

    pub fn finished(&self, app: &App, frames: usize) -> bool {
        app.stream.as_ref().is_some_and(|stream| {
            if self.mixed {
                return stream.seen == frames && stream.rows.len() == self.history + frames
                    && stream.rows[self.history..].iter().enumerate().all(|(index, row)| {
                        row.kind == if index % 2 == 0 { Kind::Tool } else { Kind::Agent }
                    });
            }
            stream.seen == frames
                && stream.rows.len() == self.history + 1
                && stream
                    .rows
                    .last()
                    .is_some_and(|row| row.text.len() == TOTAL)
        })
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

fn publish_delta(
    decoder: &mut Conversation,
    send: &RowSender,
    line: &mut Vec<u8>,
    seq: usize,
) -> bool {
    line.clear();
    write!(line, r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"text":{{"text":" a"}}}}}}"#)
        .expect("writing to a Vec");
    let update = decoder.ingest(line).unwrap().unwrap();
    send.publish(update)
}

pub(crate) fn run() -> Result<(), String> {
    mem_sys::set_peer(pxui::library_counter);
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let mut app = App::open(&mut window, Store::default(), None)?;
    let text = ChatText::new(&mut app.ui).map_err(|error| error.to_string())?;
    let layout_allocs = Arc::new(AtomicU64::new(0));
    let counter = layout_allocs.clone();
    let worker_text = text.clone();
    let (mut decoder, send, rows) = row_channel(wake_window(&window), move |row| {
        let before = mem_sys::local_alloc_count();
        let prepared = worker_text.prepare_request(row);
        counter.fetch_add(mem_sys::local_alloc_count() - before, Ordering::Relaxed);
        prepared
    })
    .map_err(|error| error.to_string())?;
    app.stream = Some(Stream::new(rows, Some(text)));
    app.performance_session();
    let mut line = Vec::with_capacity(256);
    // Fix the size of the first row and the first prepared layout before starting the clock.
    for first in (1..=FIRST_DELTAS).step_by(ROW_BATCH) {
        let last = first + ROW_BATCH - 1;
        for seq in first..=last {
            if !publish_delta(&mut decoder, &send, &mut line, seq) {
                return Err("The chat performance worker stopped during warmup".into());
            }
        }
        let deadline = window.time() + 1.0;
        let stream = app.stream.as_mut().unwrap();
        loop {
            stream.drain(&mut app.ui)?;
            if stream.seen == last {
                break;
            }
            let now = window.time();
            if now >= deadline {
                return Err("The chat performance worker did not deliver the first batch".into());
            }
            window.wait(Some((now + 1.0 / HZ as f64).min(deadline)));
        }
        super::present_fixture(&mut app, &mut window)?;
    }
    let started = Instant::now();
    let producer = std::thread::spawn(move || {
        mem_sys::local_reset();
        for seq in FIRST_DELTAS + 1..=TOTAL {
            pace(started + Duration::from_secs_f64((seq - 1) as f64 / DELTAS as f64));
            if !publish_delta(&mut decoder, &send, &mut line, seq) {
                break;
            }
        }
        (mem_sys::local_alloc_count(), started.elapsed())
    });
    let time = window.time();
    let mut wall = Vec::with_capacity(FRAMES + HZ);
    let mut work_wall = Vec::with_capacity(FRAMES + HZ);
    let mut build = Vec::with_capacity(FRAMES + HZ);
    let mut cpu = Vec::with_capacity(FRAMES + HZ);
    let mut warm_allocs = 0;
    let mut app_allocs = 0;
    let mut ui_layouts = 0;
    for frame in 0..FRAMES + HZ {
        pace(started + Duration::from_secs_f64(frame as f64 / HZ as f64));
        let measured = frame >= super::WARMUP_FRAMES
            && app.stream.as_ref().unwrap().seen >= WARMUP_DELTAS;
        mem_sys::local_reset();
        let before_layouts = app.ui.text_layout_count();
        let frame_started = Instant::now();
        let cpu_started = super::thread_cpu_time_ns().map_err(|error| error.to_string())?;
        if !app.pump(&mut window)? {
            return Err("The chat performance window closed".into());
        }
        // Ambient pointer input can reveal reply controls as the message grows beneath it.
        app.events.clear();
        if frame == 0 {
            app.events.push(input::Event::PointerMoved((-1.0, -1.0)));
        }
        let frame_time = window.time().max(time + frame as f64 / HZ as f64);
        let result = app
            .frame(&mut window, frame_time, true)?
            .expect("forced chat frame");
        let cpu_elapsed = super::thread_cpu_time_ns().map_err(|error| error.to_string())? - cpu_started;
        let allocations = mem_sys::local_alloc_count();
        if measured {
            let elapsed = frame_started.elapsed().as_nanos() as u64;
            wall.push(elapsed);
            work_wall.push(elapsed.saturating_sub(result.acquire_ns));
            build.push(result.build_ns);
            cpu.push(cpu_elapsed);
            warm_allocs += allocations;
            app_allocs += mem_sys::own(mem_sys::COUNT_LOCAL_ALLOCS);
            ui_layouts += app.ui.text_layout_count() - before_layouts;
        }
        if app.stream.as_ref().unwrap().seen == TOTAL {
            break;
        }
    }
    let passed = app.stream.take().unwrap().seen;
    let (worker_allocs, producer_wall) = producer.join().map_err(|_| "chat producer panicked")?;
    let p99 = |samples: &mut [u64]| {
        samples.sort_unstable();
        samples[(samples.len() * 99).div_ceil(100) - 1]
    };
    if wall.len() < super::MEASURED_FRAMES {
        return Err("The live stream did not measure 100 warm frames".into());
    }
    let (build, cpu, frame_wall, work_wall) = (p99(&mut build), p99(&mut cpu), p99(&mut wall), p99(&mut work_wall));
    let layout_allocs = layout_allocs.load(Ordering::Relaxed);
    println!(
        "PERF chat-stream deltas={passed} frames={} allocs={warm_allocs} app_allocs={app_allocs} ui_layouts={ui_layouts} events_allocs_per_1000={:.1} layout_allocs_per_1000={:.1} build_p99_ms={:.3} frame_cpu_p99_ms={:.3} work_wall_p99_ms={:.3} frame_wall_p99_ms={:.3} producer_s={:.3} elapsed_s={:.3}",
        wall.len(),
        worker_allocs as f64 / (passed as f64 / 1000.0),
        layout_allocs as f64 / (passed as f64 / 1000.0),
        build as f64 / 1e6,
        cpu as f64 / 1e6,
        work_wall as f64 / 1e6,
        frame_wall as f64 / 1e6,
        producer_wall.as_secs_f64(),
        started.elapsed().as_secs_f64()
    );
    if passed != TOTAL || ui_layouts != 0 || app_allocs != 0 || warm_allocs > BUFFER_GROWTH {
        return Err(format!(
            "The chat workload requires {TOTAL} deltas, zero warm UI layouts, zero app allocations and at most {BUFFER_GROWTH} in pxui"
        ));
    }
    // The last delta can wake a few milliseconds late; one percent over 30 s is sustained lag.
    if producer_wall > Duration::from_secs((TOTAL / DELTAS) as u64).mul_f64(1.01) {
        return Err("The chat producer missed 200 deltas/s over 30 seconds".into());
    }
    if worker_allocs * 1000 > EVENTS_ALLOCS_PER_1000 * TOTAL as u64
        || layout_allocs * 1000 > LAYOUT_ALLOCS_PER_1000 * TOTAL as u64
    {
        return Err("The chat stream exceeded its worker allocation budget".into());
    }
    super::check_chat_frame_budget("chat-stream", super::CHAT_BUILD_LIMIT, super::CHAT_CPU_LIMIT, build, cpu, work_wall)
}

#[cfg(target_os = "macos")]
pub(crate) fn check_idle_wake(app: &mut App, window: &mut Window) -> Result<(), String> {
    let (mut decoder, send, rows) =
        row_channel(wake_window(window), |_| None).map_err(|error| error.to_string())?;
    let change = decoder
        .ingest(
            br#"{"seq":1,"kind":"agent_message_chunk","payload":{"text":{"text":"Wake fixture"}}}"#,
        )
        .expect("valid wake fixture")
        .expect("wake fixture changes a row");
    app.stream = Some(Stream::new(rows, None));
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
            send.publish(change)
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
