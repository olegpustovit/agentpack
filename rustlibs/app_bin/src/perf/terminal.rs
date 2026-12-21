use crate::desktop::App;
use app_core::terminal::{GridSize, TermDamage, Terminal};
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

const BYTES_PER_FRAME: usize = 16_667;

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

    pub(super) fn frame(&mut self, app: &mut App, index: usize) -> Result<(), String> {
        self.demand
            .send((index, std::mem::take(&mut self.buffer)))
            .map_err(|_| "Terminal performance worker stopped")?;
        self.buffer = self
            .ready
            .recv()
            .map_err(|_| "Terminal performance worker stopped")?;
        app.update_terminal(&self.buffer)
    }
}
