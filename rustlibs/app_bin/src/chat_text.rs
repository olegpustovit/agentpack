use app_core::conversation::{Row, ROW_BATCH};
use app_ui::chat::REPLY_TEXT;
use pxui::{PreparedText, RetiredText, Text, TextStyle, Ui};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};

#[derive(Clone)]
pub(crate) struct ChatText {
    worker: Arc<Mutex<Worker>>,
    retire: mpsc::SyncSender<Retirement>,
    style: TextStyle,
    width: Arc<AtomicU32>,
}

struct Worker {
    text: Text,
    retired: mpsc::Receiver<Retirement>,
}

enum Retirement {
    Replaced(RetiredText),
    Rejected(PreparedText),
}

pub(crate) struct Layout {
    prepared: PreparedText,
    retire: mpsc::SyncSender<Retirement>,
}

impl ChatText {
    pub fn new(ui: &mut Ui) -> Result<Self, pxui::Error> {
        let style = ui.resolve(&REPLY_TEXT);
        let text = ui.text_service().fork()?;
        let (retire, retired) = mpsc::sync_channel(2 * ROW_BATCH);
        Ok(Self {
            worker: Arc::new(Mutex::new(Worker { text, retired })),
            retire,
            style,
            width: Arc::default(),
        })
    }

    pub fn set_width(&self, width: f32) {
        self.width.store(width.to_bits(), Ordering::Relaxed);
    }

    pub fn prepare(&self, row: &Row) -> Option<Layout> {
        let mut worker = self.worker.lock().unwrap();
        while let Ok(record) = worker.retired.try_recv() {
            match record {
                Retirement::Replaced(record) => drop(record),
                Retirement::Rejected(record) => drop(record),
            }
        }
        let width = f32::from_bits(self.width.load(Ordering::Relaxed));
        if row.text.is_empty() || row.markdown.is_some() || width == 0.0 {
            return None;
        }
        let prepared = worker
            .text
            .prepare(&row.text, &self.style, width, &[])
            .ok()?;
        Some(Layout {
            prepared,
            retire: self.retire.clone(),
        })
    }
}

impl Layout {
    pub fn install(self, ui: &mut Ui) {
        let record = match ui.text_service().install(self.prepared) {
            Ok(record) => Retirement::Replaced(record),
            Err((_, record)) => Retirement::Rejected(record),
        };
        // The channel holds two deliveries' worth of storage, including a complete drain in flight.
        let _ = self.retire.try_send(record);
    }
}
