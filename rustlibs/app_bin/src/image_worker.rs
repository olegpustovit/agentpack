use crate::network::ChatKey;
use app_core::auth::TokenStorage;
use app_core::client::{Client, Error, ErrorKind};
use app_core::conversation::Wake;
use app_core::conversation::tools::{Full, Loaded};
use app_core::gateway::Gateway;
use app_core::images::{Attachment, ImageWorker, Preview, ATTACHMENT_LIMIT};
use pxui::images::{Request, REQUEST_CAPACITY};
use pxui_host::{ClipboardMedia, Graphics};
use std::io;
use std::sync::{Arc, mpsc};

struct Job {
    generation: u64,
    /// None on New chat, which only has `drafts`.
    chat: Option<ChatKey>,
    request: Request,
    /// The composer's files, for thumbnails.
    drafts: Vec<Attachment>,
}

struct Batch {
    job: Job,
    images: [Option<Preview>; REQUEST_CAPACITY],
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
    Output { chat: ChatKey, full: Full },
}

/// A full output by its hash; None if it could not be read.
type Fetched = (Box<str>, Option<Loaded>);

pub(super) struct Images {
    gateway: Gateway,
    storage: TokenStorage,
    wake: Wake,
    channels: Option<Channels>,
    pending: bool,
    request: Request,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(crate) cached_rgba_bytes: usize,
}

struct Channels {
    inbox: mpsc::SyncSender<Work>,
    attachments: mpsc::Receiver<Prepared>,
    results: mpsc::Receiver<Batch>,
    outputs: mpsc::Receiver<Fetched>,
}

impl Images {
    pub fn new(gateway: Gateway, storage: TokenStorage, wake: Wake) -> Self {
        Self {
            gateway,
            storage,
            wake,
            channels: None,
            pending: false,
            request: Request::default(),
            #[cfg(all(target_os = "macos", feature = "counting"))]
            cached_rgba_bytes: 0,
        }
    }

    fn start(gateway: Gateway, storage: TokenStorage, wake: Wake) -> io::Result<Channels> {
        let (inbox, recv) = mpsc::sync_channel::<Work>(1);
        let (send, results) = mpsc::sync_channel(1);
        let (prepared, attachments) = mpsc::sync_channel(1);
        let (fetched, outputs) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("gateway-images".into())
            .spawn(move || {
                let mut client = None;
                let mut cache = ImageWorker::default();
                while let Ok(work) = recv.recv() {
                    let job = match work {
                        Work::Preview(job) => job,
                        Work::Output { chat, full } => {
                            let loaded = client.get_or_insert_with(|| Client::new(gateway.clone(), storage)).as_mut().ok()
                                .and_then(|client| app_core::conversation::full_output(client, &chat.node, &chat.session, &full));
                            if fetched.send((full.sha, loaded)).is_err() {
                                break;
                            }
                            wake();
                            continue;
                        }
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
                    for (i, want) in job.request.wants().iter().enumerate() {
                        images[i] = job.drafts.iter().find(|file| file.preview_key().1 == job.request.path(i))
                            .and_then(|file| file.thumbnail(want.max_pixels() as usize)).map(|image| Preview::Image(Arc::new(image)));
                    }
                    let local = (0..job.request.wants().len()).all(|i| job.request.path(i).starts_with("draft:"));
                    // The gateway is asked only for a chat's own images.
                    let chat = job.chat.as_ref().filter(|_| !local);
                    let client = chat.map(|_| client.get_or_insert_with(|| Client::new(gateway.clone(), storage)));
                    if let Some((chat, Ok(client))) = chat.zip(client) {
                        for (i, want) in job.request.wants().iter().enumerate() {
                            let path = job.request.path(i);
                            if path.starts_with("draft:") { continue; }
                            let sha = path.rsplit('/').next().unwrap_or(path);
                            // A picture in a chat is 320 points high at most; one opened from it has the window.
                            let side = want.max_pixels() as usize;
                            let height = if path.starts_with("full/") { side } else if cfg!(target_os = "ios") { 960 } else { 640 };
                            match cache.preview(
                                client,
                                &chat.node,
                                &chat.session,
                                sha,
                                (path, 0),
                                [side, height],
                            ) {
                                Ok(preview) => images[i] = Some(preview),
                                Err(problem) => {
                                    if problem.kind == ErrorKind::SignedOut {
                                        error = Some(problem);
                                        break;
                                    }
                                }
                            }
                        }
                    } else if chat.is_some() {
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
        Ok(Channels {
            inbox,
            attachments,
            results,
            outputs,
        })
    }

    fn send(&mut self, work: Work) -> Result<bool, Error> {
        if self.channels.is_none() {
            self.channels = Some(Self::start(self.gateway.clone(), self.storage, self.wake.clone())
                .map_err(|_| ErrorKind::Unreachable)?);
        }
        Ok(self.channels.as_ref().is_some_and(|channels| channels.inbox.try_send(work).is_ok()))
    }

    pub fn attach(
        &mut self,
        target: AttachmentTarget,
        media: ClipboardMedia,
        slots: usize,
        remaining: u64,
    ) -> bool {
        self.send(Work::Attach { target, media, slots, remaining }).unwrap_or(false)
    }

    pub fn output(&mut self, chat: &ChatKey, full: Full) -> bool {
        self.send(Work::Output { chat: chat.clone(), full }).unwrap_or(false)
    }

    pub fn take_output(&self) -> Option<Fetched> {
        self.channels.as_ref()?.outputs.try_recv().ok()
    }

    pub fn take_attachments(&self) -> Option<Prepared> {
        self.channels.as_ref()?.attachments.try_recv().ok()
    }

    pub fn request(&mut self, generation: u64, chat: Option<&ChatKey>, drafts: &[Attachment], graphics: &Graphics, ui: &pxui::Ui) -> Result<(), Error> {
        if self.pending {
            return Ok(());
        }
        graphics.images().requests(Some(ui), &mut self.request);
        if self.request.wants().is_empty() {
            return Ok(());
        }
        let request = std::mem::take(&mut self.request);
        let drafts = drafts.to_vec();
        self.pending = self.send(Work::Preview(Job { generation, chat: chat.cloned(), request, drafts }))?;
        Ok(())
    }

    pub fn drain(
        &mut self,
        generation: u64,
        graphics: &mut Graphics,
        delivery: &mut u64,
        mut file_preview: impl FnMut(&app_core::conversation::Attachment) -> bool,
    ) -> Result<bool, Error> {
        let Some(channels) = &self.channels else { return Ok(false); };
        let Ok(batch) = channels.results.try_recv() else {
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
        for (want, preview) in request.wants().iter().copied().zip(batch.images) {
            let pixels = match &preview {
                Some(Preview::Image(image)) => Some((image.width, image.height, image.rgba.as_slice())),
                Some(Preview::File(file)) => {
                    redraw |= file_preview(file);
                    None
                }
                None => None,
            };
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
fn clipboard_starts_the_image_worker_without_opening_a_gateway_client() {
    let gateway = Gateway::new("http://127.0.0.1:1", "fixture", "Fixture").unwrap();
    let storage = TokenStorage {
        save: |_, _| unreachable!(),
        load: |_| unreachable!("local attachments do not read credentials"),
    };
    let (wake, woken) = mpsc::channel();
    let mut images = Images::new(gateway, storage, Arc::new(move || { let _ = wake.send(()); }));
    assert!(images.channels.is_none());
    assert!(images.take_attachments().is_none());
    let media = ClipboardMedia::Image { mime: "image/png", bytes: vec![0x89, b'P'] };
    assert!(images.attach(AttachmentTarget::Launch(7), media, 1, 2));
    woken.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
    let (target, outcome) = images.take_attachments().unwrap();
    assert!(matches!(target, AttachmentTarget::Launch(7)));
    assert_eq!(outcome.unwrap().len(), 1);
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
