use crate::network::ChatKey;
use app_core::auth::TokenStorage;
use app_core::client::{Client, Error, ErrorKind};
use app_core::conversation::Wake;
use app_core::gateway::Gateway;
use app_core::images::{Image, ImageWorker, Preview};
use pxui::images::{REQUEST_CAPACITY, Request};
use pxui_host::Graphics;
use std::io;
use std::sync::{Arc, mpsc};

struct Job {
    generation: u64,
    chat: ChatKey,
    request: Request,
}

struct Batch {
    job: Job,
    images: [Option<Arc<Image>>; REQUEST_CAPACITY],
    error: Option<Error>,
}

pub(super) struct Images {
    inbox: mpsc::SyncSender<Job>,
    results: mpsc::Receiver<Batch>,
    pending: bool,
    request: Request,
}

impl Images {
    pub fn start(gateway: Gateway, storage: TokenStorage, wake: Wake) -> io::Result<Self> {
        let (inbox, recv) = mpsc::sync_channel::<Job>(1);
        let (send, results) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("gateway-images".into())
            .spawn(move || {
                let mut client = Client::new(gateway, storage);
                let mut cache = ImageWorker::default();
                while let Ok(job) = recv.recv() {
                    let mut images = std::array::from_fn(|_| None);
                    let mut error = None;
                    if let Ok(client) = &mut client {
                        for (i, want) in job.request.wants().iter().enumerate() {
                            let path = job.request.path(i);
                            let sha = path.rsplit('/').next().unwrap_or(path);
                            match cache.preview(
                                client,
                                &job.chat.node,
                                &job.chat.session,
                                sha,
                                (path, 0),
                                want.max_pixels() as usize,
                            ) {
                                Ok(Preview::Image(image)) => images[i] = Some(image),
                                Ok(Preview::File { .. }) => {}
                                Err(problem) => {
                                    if problem.kind == ErrorKind::SignedOut {
                                        error = Some(problem);
                                        break;
                                    }
                                }
                            }
                        }
                    } else {
                        error = Some(ErrorKind::Storage.into());
                    }
                    if send.send(Batch { job, images, error }).is_err() {
                        break;
                    }
                    wake();
                }
            })?;
        Ok(Self {
            inbox,
            results,
            pending: false,
            request: Request::default(),
        })
    }

    pub fn request(&mut self, generation: u64, chat: &ChatKey, graphics: &Graphics, ui: &pxui::Ui) {
        if self.pending {
            return;
        }
        graphics.images().requests(Some(ui), &mut self.request);
        if self.request.wants().is_empty() {
            return;
        }
        self.pending = self
            .inbox
            .try_send(Job {
                generation,
                chat: chat.clone(),
                request: std::mem::take(&mut self.request),
            })
            .is_ok();
    }

    pub fn drain(&mut self, generation: u64, graphics: &mut Graphics) -> Result<bool, Error> {
        let Ok(batch) = self.results.try_recv() else {
            return Ok(false);
        };
        self.pending = false;
        if let Some(error) = batch.error {
            return Err(error);
        }
        if batch.job.generation != generation {
            return Ok(false);
        }
        let mut redraw = false;
        let request = &batch.job.request;
        for (want, rgba) in request.wants().iter().copied().zip(batch.images) {
            let pixels = rgba
                .as_ref()
                .map(|image| (image.width, image.height, image.rgba.as_slice()));
            redraw |= graphics
                .upload_image(want, request.epoch(), 1, pixels)
                .map_err(|_| ErrorKind::InvalidResponse)?;
        }
        Ok(redraw)
    }
}
