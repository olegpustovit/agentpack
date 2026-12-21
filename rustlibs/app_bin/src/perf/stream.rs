//! The fixture source and wrapped text shaping run off the main thread, like a conversation worker.
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use app_core::store::Chat;
use pxui::{PreparedText, RetiredText, Ui};

struct Request {
    len: usize,
    width: f32,
    retired: Option<(Box<str>, RetiredText)>,
}

pub(super) struct Delivery {
    message: Box<str>,
    layout: PreparedText,
}

pub(super) struct Stream {
    requests: Option<SyncSender<Request>>,
    responses: Receiver<Result<Delivery, pxui::Error>>,
    worker: Option<JoinHandle<()>>,
    retired: Option<(Box<str>, RetiredText)>,
}

impl Stream {
    pub(super) fn new(ui: &mut Ui) -> Result<Self, String> {
        let style = ui.resolve(&app_ui::chat::REPLY_TEXT);
        let mut shaper = ui
            .text_service()
            .fork()
            .map_err(|error| error.to_string())?;
        let (requests, incoming) = mpsc::sync_channel::<Request>(1);
        let (outgoing, responses) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            let mut deltas = String::with_capacity(6000);
            while let Ok(request) = incoming.recv() {
                drop(request.retired);
                for _ in deltas.len()..request.len {
                    deltas.push('a');
                }
                let prepared = shaper
                    .prepare(&deltas, &style, request.width, &[])
                    .map(|layout| Delivery {
                        message: deltas.as_str().into(),
                        layout,
                    });
                if outgoing.send(prepared).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            requests: Some(requests),
            responses,
            worker: Some(worker),
            retired: None,
        })
    }

    pub(super) fn prepare(&mut self, len: usize, width: f32) -> Result<Delivery, String> {
        self.requests
            .as_ref()
            .expect("stream worker")
            .send(Request {
                len,
                width,
                retired: self.retired.take(),
            })
            .map_err(|_| "Stream worker stopped")?;
        self.responses
            .recv()
            .map_err(|_| "Stream worker stopped")?
            .map_err(|error| error.to_string())
    }

    pub(super) fn install(
        &mut self,
        ui: &mut Ui,
        chat: &mut Chat,
        delivery: Delivery,
    ) -> Result<(), String> {
        let retired = ui
            .text_service()
            .install(delivery.layout)
            .map_err(|(error, _)| error.to_string())?;
        let row = chat.items.last_mut().expect("stream fixture row");
        let old = row
            .text
            .replace(delivery.message)
            .expect("stream fixture text");
        self.retired = Some((old, retired));
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
