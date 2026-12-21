use app_core::conversation::{ROW_BATCH, Row};
use pxui::{Label, PreparedText, RetiredText, Text, TextStyle, Ui};
use std::sync::{Arc, Mutex, mpsc};

pub(crate) const REPLY_TEXT: Label = Label::BODY.line_height(14.0 * 1.2);

#[derive(Clone)]
pub(crate) struct ChatText {
    worker: Arc<Mutex<Worker>>,
    retire: mpsc::SyncSender<Retirement>,
    style: TextStyle,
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
        })
    }

    pub fn prepare(&self, row: &Row) -> Option<Layout> {
        let mut worker = self.worker.lock().unwrap();
        while let Ok(record) = worker.retired.try_recv() {
            match record {
                Retirement::Replaced(record) => drop(record),
                Retirement::Rejected(record) => drop(record),
            }
        }
        if row.text.is_empty() {
            return None;
        }
        let prepared = worker.text.prepare(&row.text, &self.style, 0.0, &[]).ok()?;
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
