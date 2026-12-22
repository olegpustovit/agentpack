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
    previous: Option<u64>,
    reusable: Option<RetiredText>,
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
            worker: Arc::new(Mutex::new(Worker { text, retired, previous: None, reusable: None })),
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
                Retirement::Replaced(record) => worker.reusable = Some(record),
                Retirement::Rejected(record) => drop(record),
            }
        }
        let width = f32::from_bits(self.width.load(Ordering::Relaxed));
        if row.text.is_empty() || row.markdown.is_some() || width == 0.0 {
            return None;
        }
        let Worker { text, previous, reusable, .. } = &mut *worker;
        let prepared = text.prepare_reusing(&row.text, &self.style, width, &[], reusable,
            *previous == Some(row.id)).ok()?;
        *previous = Some(row.id);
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
        let _ = self.retire.try_send(record);
    }
}

#[cfg(all(test, feature = "counting"))]
mod tests {
    use super::*;
    use app_core::conversation::row_channel;
    use std::time::Duration;

    struct TestStream {
        decoder: app_core::conversation::Conversation,
        sender: app_core::conversation::RowSender,
        rows: app_core::conversation::RowReceiver<(Layout, u64)>,
        visible: Vec<Row>,
        ready: mpsc::Receiver<()>,
        seen: usize,
    }

    impl TestStream {
        fn new(ui: &mut Ui) -> Self {
            mem_sys::set_peer(pxui::library_counter);
            let text = ChatText::new(ui).unwrap();
            text.set_width(640.0);
            let (done, ready) = mpsc::sync_channel(1);
            let (decoder, sender, rows) = row_channel(Arc::new(move || done.send(()).unwrap()), move |row| {
                mem_sys::local_reset();
                let layout = text.prepare(row.unwrap()).expect("prepared layout");
                (layout, mem_sys::local_alloc_count())
            }).unwrap();
            Self { decoder, sender, rows, ready, visible: Vec::new(), seen: 0 }
        }

        fn publish(&mut self, line: &[u8]) {
            let delta = self.decoder.ingest(line).unwrap().unwrap();
            assert!(self.sender.publish(delta));
        }

        fn consume(&mut self, ui: &mut Ui) -> u64 {
            self.ready.recv_timeout(Duration::from_secs(1)).unwrap();
            let delivery = self.rows.try_recv().unwrap().unwrap();
            let (layout, allocations) = delivery.prepared;
            layout.install(ui);
            for patch in delivery.changes.into_iter().flatten() {
                self.seen += 1;
                if let Some(row) = patch.apply(&mut self.visible) {
                    self.rows.recycle(row);
                }
            }
            allocations
        }
    }

    #[test]
    fn stream_worker_allocations_do_not_scale_with_the_reply() {
        let count = |prefix_bytes| {
            let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
            let mut stream = TestStream::new(&mut ui);
            let prefix = "A complete paragraph of plain text.\\n\\n";
            let initial = format!(r#"{{"seq":1,"kind":"agent_message_chunk","payload":{{"text":"{}tail"}}}}"#,
                prefix.repeat(prefix_bytes / (prefix.len() - 2)));
            stream.publish(initial.as_bytes());
            stream.consume(&mut ui);
            let mut ingest_allocations = 0;
            let mut layout_allocations = 0;
            for seq in 2..22 {
                let line = format!(r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"text":{{"text":" a"}}}}}}"#);
                mem_sys::local_reset();
                stream.publish(line.as_bytes());
                if seq >= 6 {
                    ingest_allocations += mem_sys::local_alloc_count();
                }
                let allocations = stream.consume(&mut ui);
                if seq >= 6 {
                    layout_allocations += allocations;
                }
            }
            assert_eq!(stream.visible[0].text, stream.decoder.rows()[0].text);
            (ingest_allocations, layout_allocations)
        };
        let short = count(1024);
        let long = count(100 * 1024);
        eprintln!("16 deltas after warm-up: 1 KiB {short:?}; 100 KiB {long:?} (ingest, layout)");
        assert_eq!((short.0, long.0), (0, 0));
        assert!(short.1 > 0, "the worker counter must be active");
        assert!(long.1 <= short.1, "worker allocations scale with reply length");
    }

    #[test]
    fn one_paragraph_stream_counts_work_on_both_workers() {
        use std::io::Write;
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        let mut stream = TestStream::new(&mut ui);
        let mut line = Vec::with_capacity(256);
        let mut ingest = 0;
        let mut layout = 0;
        let deltas = 6000;
        for seq in 1..=deltas {
            line.clear();
            write!(line, r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"text":{{"text":" a"}}}}}}"#).unwrap();
            mem_sys::local_reset();
            stream.publish(&line);
            if seq > 2 * ROW_BATCH {
                ingest += mem_sys::local_alloc_count();
            }
            if seq % 4 == 0 {
                while stream.seen < seq {
                    layout += stream.consume(&mut ui);
                }
            }
        }
        assert_eq!(stream.visible[0].text.len(), 2 * deltas);
        eprintln!("allocations per 1,000 deltas: ingest {:.1}, layout {:.1}", ingest as f64 / 6.0, layout as f64 / 6.0);
        assert!(ingest > 0 && layout > 0, "both counters must record growth");
    }
}
