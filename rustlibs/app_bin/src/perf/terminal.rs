use app_core::terminal::{GridSize, TermDamage, Terminal};
use std::{
    io::Write,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::Instant,
};

const BYTES_PER_FRAME: usize = 16_667;
const BURST_BYTES: usize = 10_000_000;

pub(super) fn check_throughput() -> Result<(), String> {
    let rate = thread::spawn(|| {
        let mut input = Vec::with_capacity(BURST_BYTES);
        for line in 0..1_000_000 {
            write!(input, "{line:08}\r\n").expect("writing to a Vec");
        }
        assert_eq!(input.len(), BURST_BYTES);
        let mut terminal = Terminal::new(GridSize::DEFAULT);
        let started = Instant::now();
        terminal.ingest(&input);
        let elapsed = started.elapsed();
        let mut damage = TermDamage::default();
        terminal.snapshot(&mut damage);
        assert!(damage.rows().any(|(_, cells)| {
            cells
                .iter()
                .take(8)
                .map(|cell| cell.ch)
                .eq("00999999".chars())
        }));
        input.len() as f64 / elapsed.as_secs_f64() / 1e6
    })
    .join()
    .map_err(|_| "The terminal throughput worker failed")?;
    println!("PERF terminal-parse bytes={BURST_BYTES} mb_per_s={rate:.1}");
    if rate < 50.0 {
        return Err("The terminal worker parsed below 50 MB/s".into());
    }
    Ok(())
}

pub(super) struct Burst {
    demand: SyncSender<(usize, TermDamage)>,
    ready: Receiver<TermDamage>,
    buffer: TermDamage,
}

impl Burst {
    pub(super) fn start() -> Result<Self, String> {
        let (demand, request) = mpsc::sync_channel::<(usize, TermDamage)>(0);
        let (complete, ready) = mpsc::sync_channel(0);
        thread::Builder::new()
            .name("ap-perf-terminal".into())
            .spawn(move || {
                let mut terminal = Terminal::new(GridSize::DEFAULT);
                let input = [
                    b"\r\x1b[Kterminal redraw A".as_slice(),
                    b"\r\x1b[Kterminal redraw B".as_slice(),
                ]
                .map(|line| {
                    let mut bytes = line.repeat(BYTES_PER_FRAME / line.len());
                    bytes.resize(BYTES_PER_FRAME, b' ');
                    bytes
                });
                while let Ok((index, mut buffer)) = request.recv() {
                    terminal.ingest(&input[index % input.len()]);
                    terminal.snapshot(&mut buffer);
                    if complete.send(buffer).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            demand,
            ready,
            buffer: TermDamage::default(),
        })
    }

    pub(super) fn frame(&mut self, index: usize) -> Result<&TermDamage, String> {
        self.demand
            .send((index, std::mem::take(&mut self.buffer)))
            .map_err(|_| "Terminal performance worker stopped")?;
        self.buffer = self
            .ready
            .recv()
            .map_err(|_| "Terminal performance worker stopped")?;
        Ok(&self.buffer)
    }
}
