use app_core::conversation::{MarkdownBand, Row, RowPreparation, PREWARM_ROWS_PER_EDGE, ROW_BATCH};
use app_ui::chat::{markdown_labels, MarkdownLabel};
use pxui::{PreparedText, RetiredText, Text, TextStyle, Ui};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct ChatText {
    worker: Arc<Mutex<Worker>>,
    retire: mpsc::SyncSender<Retirement>,
    styles: [TextStyle; 4],
    width: Arc<AtomicU32>,
}

struct Worker {
    text: Text,
    retired: mpsc::Receiver<Retirement>,
    previous: Option<(u64, Option<usize>)>,
    reusable: Option<RetiredText>,
    markdown_row: Option<u64>,
    markdown_keys: Vec<u64>,
}

enum Retirement {
    Replaced(RetiredText),
    Rejected(PreparedText),
    Prewarmed(Vec<Retirement>),
    /// A shaper with the fonts the UI has now.
    Forked(Text),
}

pub(crate) struct Layout {
    prepared: Option<PreparedText>,
    rich: Vec<PreparedText>,
    prewarm_retired: Option<Vec<Retirement>>,
    retire: mpsc::SyncSender<Retirement>,
}

impl Worker {
    fn recycle(&mut self) {
        while let Ok(record) = self.retired.try_recv() {
            self.retire(record);
        }
    }

    fn retire(&mut self, record: Retirement) {
        match record {
            Retirement::Replaced(record) => self.reusable = Some(record),
            Retirement::Rejected(record) => drop(record),
            Retirement::Prewarmed(records) => drop(records),
            Retirement::Forked(text) => self.text = text,
        }
    }
}

impl ChatText {
    pub fn new(ui: &mut Ui) -> Result<Self, pxui::Error> {
        let styles = [MarkdownLabel::Reply, MarkdownLabel::Bold, MarkdownLabel::Title, MarkdownLabel::Code]
            .map(|label| ui.resolve(&label.style()));
        let text = ui.text_service().fork()?;
        let (retire, retired) = mpsc::sync_channel(2 * ROW_BATCH);
        Ok(Self {
            worker: Arc::new(Mutex::new(Worker { text, retired, previous: None, reusable: None,
                markdown_row: None, markdown_keys: Vec::new() })),
            retire,
            styles,
            width: Arc::default(),
        })
    }

    pub fn set_width(&self, width: f32) {
        self.width.store(width.to_bits(), Ordering::Relaxed);
    }

    pub fn prepare_request(&self, request: RowPreparation<'_>) -> Option<Layout> {
        match request {
            RowPreparation::Changed(row) => self.prepare(row?),
            RowPreparation::Prewarm { width, markdown } => self.prewarm(width, markdown),
        }
    }

    fn prewarm(&self, width: f32, markdown: &MarkdownBand) -> Option<Layout> {
        let mut worker = self.worker.lock().unwrap();
        worker.recycle();
        // shortcut: match the text worker's byte budget and leave larger rows to normal layout.
        let mut budget = 16 * 1024;
        let mut rich = Vec::new();
        for markdown in markdown.iter().flatten() {
            if markdown.text.len() > budget {
                continue;
            }
            budget -= markdown.text.len();
            markdown_labels(markdown, width, |value, label, width, spans| {
                if rich.len() < 2 * PREWARM_ROWS_PER_EDGE {
                    rich.extend(worker.text.prepare(value, &self.styles[label as usize], width, spans).ok());
                }
            });
        }
        (!rich.is_empty()).then(|| Layout {
            prepared: None,
            prewarm_retired: Some(Vec::with_capacity(rich.len())),
            rich,
            retire: self.retire.clone(),
        })
    }

    pub fn prepare(&self, row: &Row) -> Option<Layout> {
        let mut worker = self.worker.lock().unwrap();
        worker.recycle();
        let width = f32::from_bits(self.width.load(Ordering::Relaxed));
        if row.text.is_empty() || width == 0.0 {
            return None;
        }
        if let Some(markdown) = &row.markdown {
            let Worker { text, reusable, previous, markdown_row, markdown_keys, .. } = &mut *worker;
            if *markdown_row != Some(row.id) {
                markdown_keys.clear();
                *markdown_row = Some(row.id);
            }
            let mut first = None;
            let mut rich = Vec::new();
            let mut at = 0;
            markdown_labels(markdown, width, |value, label, width, spans| {
                let mut hash = DefaultHasher::new();
                (value, label, width.to_bits()).hash(&mut hash);
                for span in spans {
                    (span.start, span.end, span.weight, span.flags).hash(&mut hash);
                }
                let key = hash.finish();
                let unchanged = markdown_keys.get(at) == Some(&key);
                if !unchanged {
                    let identity = (row.id, Some(at));
                    if let Ok(prepared) = text.prepare_reusing(value, &self.styles[label as usize], width, spans, reusable, *previous == Some(identity)) {
                        *previous = Some(identity);
                        if first.is_none() {
                            first = Some(prepared);
                        } else {
                            rich.push(prepared);
                        }
                        if at < markdown_keys.len() {
                            markdown_keys[at] = key;
                        } else {
                            markdown_keys.push(key);
                        }
                    } else if at == markdown_keys.len() {
                        markdown_keys.push(0);
                    }
                }
                at += 1;
            });
            markdown_keys.truncate(at);
            return Some(Layout { prepared: first, rich, prewarm_retired: None, retire: self.retire.clone() });
        }
        // The next version can arrive while a frame is still presenting the old one.
        // Give that frame a chance to return its layout before starting a cold shape.
        if worker.previous == Some((row.id, None)) && worker.reusable.is_none() {
            if let Ok(record) = worker.retired.recv_timeout(Duration::from_millis(50)) {
                worker.retire(record);
            }
        }
        let Worker { text, previous, reusable, .. } = &mut *worker;
        let prepared = text.prepare_reusing(&row.text, &self.styles[MarkdownLabel::Reply as usize], width, &[], reusable,
            *previous == Some((row.id, None))).ok()?;
        *previous = Some((row.id, None));
        Some(Layout {
            prepared: Some(prepared),
            rich: Vec::new(),
            prewarm_retired: None,
            retire: self.retire.clone(),
        })
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        for prepared in self.prepared.take().into_iter().chain(self.rich.drain(..)) {
            let _ = self.retire.try_send(Retirement::Rejected(prepared));
        }
    }
}

impl Layout {
    pub fn install(mut self, ui: &mut Ui) {
        let mut stale = false;
        for prepared in self.prepared.take().into_iter().chain(self.rich.drain(..)) {
            let record = match ui.text_service().install(prepared) {
                Ok(record) => Retirement::Replaced(record),
                Err((_, record)) => {
                    stale = true;
                    Retirement::Rejected(record)
                }
            };
            if let Some(retired) = &mut self.prewarm_retired {
                retired.push(record);
            } else {
                let _ = self.retire.try_send(record);
            }
        }
        // A prewarm uses one slot and leaves stream layout storage available for reuse.
        if let Some(retired) = self.prewarm_retired.take() {
            let _ = self.retire.try_send(Retirement::Prewarmed(retired));
        }
        // A script met for the first time added a system font, and the UI refuses every layout shaped without it.
        if stale {
            if let Ok(text) = ui.text_service().fork() { let _ = self.retire.try_send(Retirement::Forked(text)); }
        }
    }
}

#[cfg(all(test, feature = "counting"))]
mod tests {
    use super::*;
    use app_core::conversation::row_channel;
    use std::time::Duration;

    #[test]
    fn the_worker_follows_the_ui_to_a_font_found_late() {
        let mut ui = Ui::new(&app_ui::Theme::ui_desc()).unwrap();
        ui.text_service().enable_system_fonts().unwrap();
        let preparer = ChatText::new(&mut ui).unwrap();
        preparer.set_width(640.0);
        let mut installs = |id: u64, text: &str| {
            preparer.prepare(&Row { id, text: text.into(), ..Row::default() }).unwrap().install(&mut ui);
            let mut worker = preparer.worker.lock().unwrap();
            worker.recycle();
            let installed = worker.reusable.take().is_some();
            drop(worker);
            ui.text_service().measure(text, pxui::Label::BODY, None).unwrap();
            installed
        };
        assert!(installs(1, "✅ 🇬🇧 English"), "emoji need no new font");
        assert!(!installs(2, "漢字"), "the worker found a font that the UI has not");
        installs(3, "漢字 again");
        assert!(installs(4, "漢字 and more"), "both have the font now");
    }

    #[test]
    fn the_next_layout_waits_for_a_delayed_presentation() {
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        let preparer = ChatText::new(&mut ui).unwrap();
        preparer.set_width(640.0);
        let row = |text: &str| Row { id: 1, text: text.into(), ..Row::default() };
        preparer.prepare(&row("First")).unwrap().install(&mut ui);
        let presenting = preparer.prepare(&row("First second")).unwrap();
        let (begin, started) = mpsc::sync_channel(0);
        let (finish, prepared) = mpsc::sync_channel(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                begin.send(()).unwrap();
                finish.send(preparer.prepare(&row("First second third")).unwrap()).unwrap();
            });
            started.recv_timeout(Duration::from_secs(1)).unwrap();
            let early = prepared.recv_timeout(Duration::from_millis(15));
            presenting.install(&mut ui);
            assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
            prepared.recv_timeout(Duration::from_secs(1)).unwrap().install(&mut ui);
        });
    }

    #[test]
    fn streamed_markdown_uses_the_installed_layout() {
        use app_core::{markdown::Markdown, store::Store};
        use app_ui::chat::LiveRows;
        use pxui::{images::Images, testing, Node, Size};

        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        let preparer = ChatText::new(&mut ui).unwrap();
        let mut view = LiveRows::default();
        let mut row = Row { id: 1, text: "**First** paragraph.\n\n**Long** final paragraph".into(), ..Row::default() };
        let images = Images::default();
        let store = Store::default();
        let mut draw = |ui: &mut Ui, row: &Row| {
            let rows = std::slice::from_ref(row);
            view.prepare(&[], rows, "");
            testing::frame(ui, &[], &mut |ui| {
                ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], rows, &images, &store, None); });
            });
            view.text_width(ui).unwrap()
        };
        row.markdown = Some(Arc::new(Markdown::parse(&row.text, true, true)));
        preparer.set_width(draw(&mut ui, &row));
        let prepare = |row: &Row| std::thread::scope(|scope| scope.spawn(|| preparer.prepare(row).unwrap()).join().unwrap());
        prepare(&row).install(&mut ui);
        draw(&mut ui, &row);
        for suffix in [" has", " more", " text"] {
            row.text.push_str(suffix);
            row.markdown = Some(Arc::new(Markdown::parse(&row.text, true, true)));
            let layout = prepare(&row);
            assert!(layout.prepared.is_some() && layout.rich.is_empty(), "only the changed paragraph needs preparation");
            layout.install(&mut ui);
            let layouts = ui.text_layout_count();
            draw(&mut ui, &row);
            assert_eq!(ui.text_layout_count(), layouts, "the UI should use the worker's styled layout");
        }
    }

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
                let layout = text.prepare_request(row).expect("prepared layout");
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
            if seq % 8 == 0 {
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

#[test]
fn chat_prepares_styled_rows_beyond_overscan() {
    use app_core::{conversation::row_channel, store::Store};
    use app_ui::chat::LiveRows;
    use pxui::{FrameIn, Node, Size, images::Images};
    use std::time::Duration;

    #[cfg(feature = "counting")]
    mem_sys::set_peer(pxui::library_counter);
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    let text = ChatText::new(&mut ui).unwrap();
    let (wake, ready) = mpsc::channel();
    let (_, _sender, layouts) = row_channel(Arc::new(move || { let _ = wake.send(()); }),
        move |request| text.prepare_request(request)).unwrap();
    let rows: Vec<_> = (0..100).map(|id| {
        let mut row = Row { id, text: format!("**Reply {id}**"), ..Row::default() };
        row.prepare_markdown(false);
        row
    }).collect();
    let mut view = LiveRows::default();
    view.prepare(&[], &rows, "");
    view.jump_to_latest();
    let images = Images::default();
    let store = Store::default();
    for _ in 0..2 {
        ui.frame(&FrameIn::new(700.0, 320.0), &mut |ui| {
            ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], &rows, &images, &store, None); });
        }).unwrap();
        view.finish(&ui);
    }
    let width = view.text_width(&ui).unwrap();
    #[cfg(feature = "counting")]
    mem_sys::local_reset();
    view.prewarm(&[], &rows, width, |width, band| {
        assert!(band.iter().flatten().any(|row| Arc::ptr_eq(row, rows[80].markdown.as_ref().unwrap())));
        assert!(!band.iter().flatten().any(|row| Arc::ptr_eq(row, rows[40].markdown.as_ref().unwrap())));
        layouts.prewarm(width, band)
    });
    #[cfg(feature = "counting")]
    assert_eq!(mem_sys::local_alloc_count(), 0);
    ready.recv_timeout(Duration::from_secs(1)).unwrap();
    let delivery = layouts.try_recv().unwrap().unwrap();
    assert!(delivery.changes[0].is_none());
    delivery.prepared.unwrap().install(&mut ui);
    for (index, shaped) in [(80, false), (40, true)] {
        let count = ui.text_layout_count();
        markdown_labels(rows[index].markdown.as_ref().unwrap(), width, |value, label, width, spans| {
            ui.text_service().measure_spans(value, label.style(), Some(width), spans).unwrap();
        });
        assert_eq!(ui.text_layout_count() > count, shaped, "row {index}");
    }
    for _ in 0..4 {
        #[cfg(feature = "counting")]
        mem_sys::local_reset();
        ui.frame(&FrameIn::new(700.0, 320.0), &mut |ui| {
            ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], &rows, &images, &store, None); });
        }).unwrap();
        view.finish(&ui);
        view.prewarm(&[], &rows, width, |_, _| panic!("steady frames must not enqueue work"));
        #[cfg(feature = "counting")]
        assert_eq!(mem_sys::local_alloc_count(), 0);
    }
}
