use crate::network::ChatKey;
use app_core::auth::TokenStorage;
use app_core::client::{Client, Error, ErrorKind};
use app_core::conversation::Wake;
use app_core::gateway::Gateway;
use app_core::images::{Attachment, Image, ImageWorker, Preview, ATTACHMENT_LIMIT};
use pxui::images::{Request, REQUEST_CAPACITY};
use pxui_host::{ClipboardMedia, Graphics};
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
    #[cfg(all(target_os = "macos", feature = "counting"))]
    cached_rgba_bytes: usize,
}

pub(super) enum AttachmentTarget {
    Chat(ChatKey),
    Launch(u64),
}

type Prepared = (AttachmentTarget, Result<Vec<Attachment>, Error>);

enum Work {
    Preview(Job),
    Attach {
        target: AttachmentTarget,
        media: ClipboardMedia,
        slots: usize,
        remaining: u64,
    },
}

pub(super) struct Images {
    inbox: mpsc::SyncSender<Work>,
    attachments: mpsc::Receiver<Prepared>,
    results: mpsc::Receiver<Batch>,
    pending: bool,
    request: Request,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(crate) cached_rgba_bytes: usize,
}

impl Images {
    pub fn start(gateway: Gateway, storage: TokenStorage, wake: Wake) -> io::Result<Self> {
        let (inbox, recv) = mpsc::sync_channel::<Work>(1);
        let (send, results) = mpsc::sync_channel(1);
        let (prepared, attachments) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("gateway-images".into())
            .spawn(move || {
                let mut client = Client::new(gateway, storage);
                let mut cache = ImageWorker::default();
                while let Ok(work) = recv.recv() {
                    let job = match work {
                        Work::Preview(job) => job,
                        Work::Attach {
                            target,
                            media,
                            slots,
                            remaining,
                        } => {
                            let files = prepare_attachments(media, slots, remaining);
                            if prepared.send((target, files)).is_err() {
                                break;
                            }
                            wake();
                            continue;
                        }
                    };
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
                    if send
                        .send(Batch {
                            job,
                            images,
                            error,
                            #[cfg(all(target_os = "macos", feature = "counting"))]
                            cached_rgba_bytes: cache.cached_rgba_bytes(),
                        })
                        .is_err()
                    {
                        break;
                    }
                    wake();
                }
            })?;
        Ok(Self {
            inbox,
            attachments,
            results,
            pending: false,
            request: Request::default(),
            #[cfg(all(target_os = "macos", feature = "counting"))]
            cached_rgba_bytes: 0,
        })
    }

    pub fn attach(
        &self,
        target: AttachmentTarget,
        media: ClipboardMedia,
        slots: usize,
        remaining: u64,
    ) -> bool {
        self.inbox
            .try_send(Work::Attach {
                target,
                media,
                slots,
                remaining,
            })
            .is_ok()
    }

    pub fn take_attachments(&self) -> Option<Prepared> {
        self.attachments.try_recv().ok()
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
            .try_send(Work::Preview(Job {
                generation,
                chat: chat.clone(),
                request: std::mem::take(&mut self.request),
            }))
            .is_ok();
    }

    pub fn drain(
        &mut self,
        generation: u64,
        graphics: &mut Graphics,
        delivery: &mut u64,
    ) -> Result<bool, Error> {
        let Ok(batch) = self.results.try_recv() else {
            return Ok(false);
        };
        self.pending = false;
        #[cfg(all(target_os = "macos", feature = "counting"))]
        {
            self.cached_rgba_bytes = batch.cached_rgba_bytes;
        }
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
            *delivery += 1;
            redraw |= graphics
                .upload_image(want, request.epoch(), *delivery, pixels)
                .map_err(|_| ErrorKind::InvalidResponse)?;
        }
        Ok(redraw)
    }
}

pub(super) fn prepare_attachments(
    media: ClipboardMedia,
    slots: usize,
    remaining: u64,
) -> Result<Vec<Attachment>, Error> {
    let mut remaining = remaining.min(ATTACHMENT_LIMIT);
    match media {
        ClipboardMedia::Image { mime, bytes }
            if slots != 0 && !bytes.is_empty() && bytes.len() as u64 <= remaining =>
        {
            let name = match mime {
                "image/png" => "Pasted image.png",
                "image/jpeg" => "Pasted image.jpg",
                "image/tiff" => "Pasted image.tiff",
                _ => return Err(ErrorKind::InvalidResponse.into()),
            };
            Ok(vec![Attachment::Bytes {
                name: name.into(),
                contents: Arc::new(bytes),
            }])
        }
        ClipboardMedia::Files(files) if files.len() <= slots => {
            let mut selected = Vec::with_capacity(files.len());
            for file in files {
                let name = file
                    .path()
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or(ErrorKind::InvalidResponse)?;
                let bytes = file
                    .read_bytes(remaining)
                    .map_err(|_| ErrorKind::InvalidResponse)?;
                remaining -= bytes.len() as u64;
                selected.push(Attachment::Bytes {
                    name: name.into(),
                    contents: Arc::new(bytes),
                });
            }
            Ok(selected)
        }
        _ => Err(ErrorKind::InvalidResponse.into()),
    }
}

#[test]
fn clipboard_worker_keeps_binary_data_and_enforces_the_draft_budget() {
    let source = || ClipboardMedia::Image {
        mime: "image/png",
        bytes: vec![0x89, b'P', 0],
    };
    assert!(prepare_attachments(source(), 0, 3).is_err());
    assert!(prepare_attachments(source(), 1, 2).is_err());
    let files = prepare_attachments(source(), 1, 3).unwrap();
    assert_eq!(files[0].name(), "Pasted image.png");
    assert!(
        matches!(&files[0], Attachment::Bytes { contents, .. } if contents.as_slice() == [0x89, b'P', 0])
    );
}
