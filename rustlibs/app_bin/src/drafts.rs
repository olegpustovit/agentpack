use app_core::drafts::Target as DraftTarget;
use app_core::conversation::Wake;
use app_core::intents::{Draft, DraftWrite};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

#[derive(Clone, PartialEq, Eq)]
struct Target {
    account: Box<str>,
    draft: DraftTarget,
}

enum Command {
    Read(Target),
    Write(Target, Draft),
    #[cfg(target_os = "ios")]
    Flush(mpsc::SyncSender<()>),
}

pub(super) enum Result {
    Loaded(DraftTarget, Draft),
    Failed,
}

pub(super) struct Drafts {
    send: Option<Sender<Command>>,
    pub results: Receiver<Result>,
    join: Option<JoinHandle<()>>,
}

impl Drafts {
    pub fn start(data: PathBuf, gateway: Box<str>, wake: Wake) -> io::Result<Self> {
        let (send, commands) = mpsc::channel();
        let (report, results) = mpsc::channel();
        let join = thread::Builder::new()
            .name("chat-drafts".into())
            .spawn(move || {
                let publish = |result| {
                    if report.send(result).is_ok() {
                        wake();
                    }
                };
                let open = |target: &Target| {
                    DraftWrite::scoped(
                        &data,
                        &gateway,
                        &target.account,
                        &target.draft,
                    )
                };
                let legacy = app_core::drafts::Drafts::open(&data, &gateway);
                let mut pending: Vec<(Target, DraftWrite, Instant)> = Vec::new();
                loop {
                    let now = Instant::now();
                    pending.retain_mut(|(_, writer, until)| {
                        if *until > now {
                            return true;
                        }
                        if writer.flush().is_err() {
                            publish(Result::Failed);
                        }
                        false
                    });
                    let next = pending.iter().map(|(_, _, until)| *until).min();
                    let command = match next {
                        Some(until) => commands.recv_timeout(until.saturating_duration_since(now)),
                        None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    match command {
                        Ok(Command::Read(target)) => {
                            let loaded = open(&target).and_then(|writer| writer.load_saved()).and_then(|draft| {
                                if let Some(draft) = draft { return Ok(draft); }
                                let legacy = legacy.as_ref().map_err(|error| io::Error::from(error.kind()))?;
                                Ok(Draft { text: legacy.get(&target.account, &target.draft).unwrap_or_default().into(), ..Draft::default() })
                            });
                            match loaded {
                                Ok(draft) => publish(Result::Loaded(target.draft, draft)),
                                Err(_) => publish(Result::Failed),
                            }
                        }
                        Ok(Command::Write(target, draft)) => {
                            if let Some((_, writer, until)) =
                                pending.iter_mut().find(|(prior, _, _)| *prior == target)
                            {
                                *until = writer.edit(draft, Instant::now());
                            } else {
                                match open(&target) {
                                    Ok(mut writer) => {
                                        let until = writer.edit(draft, Instant::now());
                                        pending.push((target, writer, until));
                                    }
                                    Err(_) => publish(Result::Failed),
                                }
                            }
                        }
                        #[cfg(target_os = "ios")]
                        Ok(Command::Flush(done)) => {
                            for (_, mut writer, _) in pending.drain(..) {
                                if writer.flush().is_err() {
                                    publish(Result::Failed);
                                }
                            }
                            let _ = done.send(());
                        }
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                for (_, mut writer, _) in pending {
                    if writer.flush().is_err() {
                        publish(Result::Failed);
                    }
                }
            })?;
        Ok(Self {
            send: Some(send),
            results,
            join: Some(join),
        })
    }

    #[cfg(target_os = "ios")]
    pub fn flush(&self) {
        let (done, flushed) = mpsc::sync_channel(0);
        if self.send.as_ref().unwrap().send(Command::Flush(done)).is_ok() {
            let _ = flushed.recv();
        }
    }

    pub fn load(&self, account: &str, target: &DraftTarget) {
        let _ = self.send.as_ref().unwrap().send(Command::Read(Target {
            account: account.into(),
            draft: target.clone(),
        }));
    }

    pub fn save(&self, account: &str, target: &DraftTarget, draft: Draft) -> bool {
        self.send
            .as_ref()
            .unwrap()
            .send(Command::Write(
                Target {
                    account: account.into(),
                    draft: target.clone(),
                },
                draft,
            ))
            .is_ok()
    }
}

impl Drop for Drafts {
    fn drop(&mut self) {
        self.send.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
#[test]
fn drafts_flush_and_restore_by_account_node_and_chat() {
    let data = std::env::temp_dir().join(format!("ap-p4-drafts-{}", std::process::id()));
    let wake = std::sync::Arc::new(|| {});
    let gateway = "http://127.0.0.1:7420";
    let chat = DraftTarget::Session {
        node: "desk".into(),
        session: "chat".into(),
    };
    let crew = DraftTarget::Crew { thread: Some("chat".into()), agent: None };
    let mut legacy = app_core::drafts::Drafts::open(&data, gateway).unwrap();
    legacy.update("user@example.test", crew.clone(), "legacy text");
    legacy.flush().unwrap();
    let worker = Drafts::start(data.clone(), gateway.into(), wake.clone()).unwrap();
    worker.load("user@example.test", &crew);
    let Result::Loaded(key, legacy) = worker.results.recv().unwrap() else { panic!("legacy draft read failed") };
    assert!(key == crew);
    assert_eq!(legacy.text, "legacy text");
    assert!(worker.save("user@example.test", &crew, Draft::default()));
    let original = data.join("a.png");
    std::fs::write(&original, b"fixture bytes").unwrap();
    let attachments = super::image_worker::prepare_attachments(
        pxui_host::ClipboardMedia::Files(vec![original.clone().into()]),
        1,
        app_core::images::ATTACHMENT_LIMIT,
    ).unwrap();
    std::fs::remove_file(original).unwrap();
    let result = worker.save(
        "user@example.test",
        &chat,
        Draft {
            text: " drafted text ".into(),
            attachments: attachments.iter().map(app_core::intents::Attachment::from_image).collect(),
        },
    );
    assert!(result);
    drop(worker);
    let worker = Drafts::start(data.clone(), gateway.into(), wake).unwrap();
    let other = DraftTarget::Session { node: "peer".into(), session: "chat".into() };
    worker.load("user@example.test", &crew);
    let Result::Loaded(key, migrated) = worker.results.recv().unwrap() else { panic!("migrated draft read failed") };
    assert!(key == crew);
    assert!(migrated.text.is_empty());
    worker.load("other@example.test", &chat);
    worker.load("user@example.test", &other);
    worker.load("user@example.test", &chat);
    for _ in 0..2 {
        let Result::Loaded(_, draft) = worker.results.recv().unwrap() else {
            panic!("draft read failed")
        };
        assert!(draft.text.is_empty() && draft.attachments.is_empty());
    }
    let Result::Loaded(key, draft) = worker.results.recv().unwrap() else {
        panic!("draft read failed")
    };
    assert!(key == chat);
    assert_eq!(draft.text, " drafted text ");
    assert_eq!(draft.attachments[0].name.as_ref(), "a.png");
    assert_eq!(std::fs::read(&draft.attachments[0].path).unwrap(), b"fixture bytes");
    drop(worker);
    std::fs::remove_dir_all(data).unwrap();
}
