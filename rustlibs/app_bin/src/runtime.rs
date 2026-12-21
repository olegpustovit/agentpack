use crate::apple::notify;
use crate::image_worker::Images;
use crate::network::{ChatKey, Command, Message, NetWorker};
use app_core::auth::{Auth, TokenStorage};
use app_core::client::{Error, ErrorKind};
#[cfg(feature = "counting")]
use app_core::conversation::RowReceiver;
use app_core::conversation::{ConversationWorker, Patch, Row, Wake};
use app_core::events::Update;
use app_core::gateway::Gateway;
use app_core::intents::Id;
use app_core::notify::Kind;
use app_core::snapshot::CachedChat;
use app_core::store::Store;
use app_ui::shell::Shell;
use pxui_host::{Graphics, Platform, Window};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

pub(super) fn wake_window(window: &Window) -> Wake {
    let waker = window.waker();
    Arc::new(move || waker.wake())
}

enum RowSource {
    Live(ConversationWorker),
    #[cfg(feature = "counting")]
    Perf(RowReceiver),
}

pub(super) struct ChatInbox {
    source: RowSource,
    reset: bool,
}

impl ChatInbox {
    fn live(worker: ConversationWorker) -> Self {
        Self {
            source: RowSource::Live(worker),
            reset: true,
        }
    }

    #[cfg(feature = "counting")]
    pub fn performance(rows: RowReceiver) -> Self {
        Self {
            source: RowSource::Perf(rows),
            reset: false,
        }
    }

    pub fn drain(
        &mut self,
        rows: &mut Vec<Row>,
        mut acknowledged: impl FnMut(Id),
    ) -> Result<usize, Error> {
        let source = match &self.source {
            RowSource::Live(worker) => &worker.rows,
            #[cfg(feature = "counting")]
            RowSource::Perf(rows) => rows,
        };
        let mut count = 0;
        for _ in 0..app_core::conversation::ROW_BATCH {
            let Ok(message) = source.try_recv() else {
                break;
            };
            let change = message?;
            if self.reset {
                self.reset = false;
                rows.clear();
            }
            if let Patch::Insert(row) = &change.patch {
                if let Some(id) = row.queue_id {
                    acknowledged(id);
                }
            }
            if let Some(recycled) = change.apply(rows) {
                source.recycle(recycled);
            }
            count += 1;
        }
        Ok(count)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Permission {
    Unknown,
    Requested,
    Granted,
    Denied,
}

struct Notice {
    key: ChatKey,
    title: Box<str>,
    kind: Kind,
}

struct Notices {
    permission: Permission,
    pending: VecDeque<Notice>,
}

impl Default for Notices {
    fn default() -> Self {
        Self {
            permission: Permission::Unknown,
            pending: VecDeque::new(),
        }
    }
}

impl Notices {
    fn enqueue(
        &mut self,
        notice: Notice,
        focused: bool,
        selected: Option<&ChatKey>,
        request: impl FnOnce() -> bool,
        post: impl FnOnce(Notice),
    ) {
        if suppress_notice(&notice.key, focused, selected) {
            return;
        }
        match self.permission {
            Permission::Denied => return,
            Permission::Granted => {
                post(notice);
                return;
            }
            Permission::Unknown => {
                if !request() {
                    return;
                }
                self.permission = Permission::Requested;
            }
            Permission::Requested => {}
        }
        if self.pending.len() == 16 {
            self.pending.pop_front();
        }
        self.pending.push_back(notice);
    }

    fn permission(
        &mut self,
        granted: bool,
        focused: bool,
        selected: Option<&ChatKey>,
        mut post: impl FnMut(Notice),
    ) {
        self.permission = if granted {
            Permission::Granted
        } else {
            Permission::Denied
        };
        for notice in self.pending.drain(..) {
            if granted && !suppress_notice(&notice.key, focused, selected) {
                post(notice);
            }
        }
    }
}

fn suppress_notice(key: &ChatKey, focused: bool, selected: Option<&ChatKey>) -> bool {
    focused && selected.is_some_and(|selected| selected == key)
}

fn post(platform: &Platform, notice: Notice) {
    let body = match notice.kind {
        Kind::NeedsYou => "Needs you",
        Kind::Finished => "Finished",
    };
    let url = format!(
        "agentpack://sessions/{}/{}",
        notice.key.node, notice.key.session
    );
    let title = if notice.title.is_empty() {
        &notice.key.session
    } else {
        &notice.title
    };
    let _ = notify::post(platform, &url, title, body, Some(&url));
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum SendState {
    Pending,
    Retry,
}

pub(super) struct Sending {
    pub tag: u64,
    pub key: ChatKey,
    pub text: Box<str>,
    id: Option<Id>,
    steer: bool,
    pub state: SendState,
}

impl Sending {
    fn finish(&mut self, id: Option<Id>, result: Result<(), Error>) -> Option<Error> {
        self.id = id;
        let error = result.err()?;
        self.state = SendState::Retry;
        Some(error)
    }
}

pub(super) struct Runtime {
    net: NetWorker,
    images: Images,
    pub selected: Option<ChatKey>,
    generation: u64,
    chat: Option<ChatInbox>,
    visible: bool,
    focused: bool,
    notices: Notices,
    pub sends: Vec<Sending>,
    next_send: u64,
    failure: Option<(Error, &'static str)>,
    next_hud: i64,
}

impl Runtime {
    pub fn start(
        window: &Window,
        gateway: Gateway,
        storage: TokenStorage,
        data: PathBuf,
    ) -> std::io::Result<Self> {
        let wake = wake_window(window);
        Ok(Self {
            net: NetWorker::start(gateway.clone(), storage, data, wake.clone())?,
            images: Images::start(gateway, storage, wake)?,
            selected: None,
            generation: 0,
            chat: None,
            visible: true,
            focused: false,
            notices: Notices::default(),
            sends: Vec::new(),
            next_send: 0,
            failure: None,
            next_hud: 0,
        })
    }

    pub fn select(&mut self, chat: Option<(&str, &str)>) -> bool {
        let current = self
            .selected
            .as_ref()
            .map(|key| (key.node.as_ref(), key.session.as_ref()));
        if current == chat {
            return false;
        }
        self.selected = chat.map(|(node, session)| ChatKey {
            node: node.into(),
            session: session.into(),
        });
        self.reopen();
        true
    }

    pub fn reconnect(&mut self) {
        self.net.foreground(self.visible);
        self.reopen();
    }

    pub fn show(&mut self) {
        self.set_visible(true);
    }

    fn set_visible(&mut self, visible: bool) -> bool {
        if self.visible == visible {
            return false;
        }
        self.visible = visible;
        if !visible {
            self.focused = false;
        }
        self.reconnect();
        visible
    }

    fn reopen(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.chat = None;
        let key = self.selected.as_ref().filter(|_| self.visible);
        self.net.open_chat(self.generation, key);
    }

    pub fn events(&mut self, events: &[input::Event], platform: &Platform) -> bool {
        let mut redraw = false;
        for event in events {
            match event {
                input::Event::VisibilityChanged(visible) => redraw |= self.set_visible(*visible),
                input::Event::FocusGained => self.focused = true,
                input::Event::FocusLost => self.focused = false,
                input::Event::NotificationPermission(granted) => {
                    self.notices.permission(
                        *granted,
                        self.focused,
                        self.selected.as_ref(),
                        |notice| post(platform, notice),
                    );
                }
                _ => {}
            }
        }
        redraw
    }

    pub fn send(&mut self, text: &str, steer: bool) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        let Some(key) = self.selected.clone() else {
            return false;
        };
        let tag = self.next_send.wrapping_add(1);
        if !self.net.command(Command::Send {
            tag,
            key: key.clone(),
            text: text.into(),
            steer,
        }) {
            self.show_error(ErrorKind::Unreachable.into(), "Couldn't send a message");
            return false;
        }
        self.next_send = tag;
        self.sends.push(Sending {
            tag,
            key,
            text: text.into(),
            id: None,
            steer,
            state: SendState::Pending,
        });
        true
    }

    pub fn retry(&mut self, tag: u64) {
        let Some(send) = self
            .sends
            .iter_mut()
            .find(|send| send.tag == tag && send.state == SendState::Retry)
        else {
            return;
        };
        let command = match send.id {
            Some(id) => Command::Retry { tag, id },
            None => Command::Send {
                tag,
                key: send.key.clone(),
                text: send.text.clone(),
                steer: send.steer,
            },
        };
        if self.net.command(command) {
            send.state = SendState::Pending;
        } else {
            self.show_error(ErrorKind::Unreachable.into(), "Couldn't send a message");
        }
    }

    fn show_error(&mut self, error: Error, text: &'static str) {
        self.failure = Some((error, text));
    }

    pub fn show_failure(&mut self, shell: &mut Shell) -> bool {
        let Some((error, text)) = self.failure.take() else {
            return false;
        };
        self.next_hud = self.next_hud.wrapping_add(1);
        shell.alerts.hud_failure(text, error.trace, self.next_hud);
        true
    }

    pub fn drain(
        &mut self,
        store: &mut Store,
        graphics: &mut Graphics,
        platform: &Platform,
        shell: &mut Shell,
    ) -> bool {
        let mut redraw = false;
        while let Ok(message) = self.net.messages.try_recv() {
            match message {
                Message::Refresh(Update::SignedOut) => self.sign_out(store, shell),
                Message::Refresh(update) => {
                    let was_signed_in = store.auth == Auth::SignedIn;
                    if matches!(update, Update::Sessions(Ok(_))) {
                        shell.build.invalidate();
                    }
                    store.apply_refresh(update);
                    if !was_signed_in && store.auth == Auth::SignedIn && self.selected.is_some() {
                        self.reopen();
                    }
                }
                Message::Chat(generation, worker)
                    if self.visible && generation == self.generation =>
                {
                    self.chat = Some(ChatInbox::live(worker));
                }
                Message::Chat(..) => {}
                Message::Notice(key, title, kind) => self.notices.enqueue(
                    Notice { key, title, kind },
                    self.focused,
                    self.selected.as_ref(),
                    || notify::request_permission(platform).is_ok(),
                    |notice| post(platform, notice),
                ),
                Message::IntentRecorded(tag, id) => {
                    if let Some(send) = self.sends.iter_mut().find(|send| send.tag == tag) {
                        send.id = Some(id);
                    }
                }
                Message::Intent { tag, id, result } => {
                    if let Some(send) = self.sends.iter_mut().find(|send| send.tag == tag) {
                        if let Some(error) = send.finish(id, result) {
                            self.show_error(error, "Couldn't send a message");
                        }
                    }
                }
                Message::Error(error) => self.show_error(error, "Couldn't connect to the gateway"),
            }
            redraw = true;
        }
        if let (Some(chat), Some(key)) = (&mut self.chat, &self.selected) {
            let rows = match store
                .cached_chats
                .iter()
                .position(|old| old.node == key.node && old.session == key.session)
            {
                Some(index) => &mut store.cached_chats[index].rows,
                None => {
                    store.cached_chats.insert(
                        0,
                        CachedChat {
                            node: key.node.clone(),
                            session: key.session.clone(),
                            rows: Vec::with_capacity(256),
                        },
                    );
                    store.cached_chats.truncate(5);
                    &mut store.cached_chats[0].rows
                }
            };
            let sends = &mut self.sends;
            match chat.drain(rows, |id| sends.retain(|send| send.id != Some(id))) {
                Ok(count) => redraw |= count > 0,
                Err(error) if error.kind == ErrorKind::SignedOut => {
                    self.sign_out(store, shell);
                    redraw = true;
                }
                Err(error) => {
                    self.chat = None;
                    self.show_error(error, "Couldn't load the chat");
                    redraw = true;
                }
            }
        }
        match self.images.drain(self.generation, graphics) {
            Ok(changed) => redraw |= changed,
            Err(error) if error.kind == ErrorKind::SignedOut => {
                self.sign_out(store, shell);
                redraw = true;
            }
            Err(error) => {
                self.show_error(error, "Couldn't load the attachment");
                redraw = true;
            }
        }
        redraw | self.show_failure(shell)
    }

    fn sign_out(&mut self, store: &mut Store, shell: &mut Shell) {
        self.net.invalidate();
        self.chat = None;
        self.sends.clear();
        shell.build.invalidate();
        self.generation = self.generation.wrapping_add(1);
        self.notices.pending.clear();
        store.apply_refresh(Update::SignedOut);
    }

    pub fn request_images(&mut self, graphics: &Graphics, ui: &pxui::Ui) {
        if let Some(key) = &self.selected {
            if self.visible {
                self.images.request(self.generation, key, graphics, ui);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn runtime_only_suppresses_foreground_notifications_for_the_selected_chat() {
    let key = ChatKey {
        node: "desk".into(),
        session: "session-1".into(),
    };
    assert!(suppress_notice(&key, true, Some(&key)));
    assert!(!suppress_notice(&key, false, Some(&key)));
    assert!(!suppress_notice(&key, true, None));
}

#[cfg(test)]
#[test]
fn runtime_defers_permission_and_rechecks_focus_before_posting() {
    let mut notices = Notices::default();
    let mut requests = 0;
    let notice = |id: &str| Notice {
        key: ChatKey {
            node: "desk".into(),
            session: id.into(),
        },
        title: "Fixture chat".into(),
        kind: Kind::Finished,
    };
    let active = notice("focused").key;
    notices.enqueue(
        notice("focused"),
        true,
        Some(&active),
        || panic!("focused chat requested permission"),
        |_| panic!("posted without permission"),
    );
    for id in ["focused", "other"] {
        notices.enqueue(
            notice(id),
            false,
            None,
            || {
                requests += 1;
                true
            },
            |_| panic!("posted before permission"),
        );
    }
    assert_eq!(requests, 1);
    let mut posted = Vec::new();
    notices.permission(true, true, Some(&active), |notice| {
        posted.push(notice.key.session)
    });
    assert_eq!(posted, [Box::<str>::from("other")]);
}

#[cfg(test)]
#[test]
fn runtime_real_failure_rolls_pending_send_back_to_retry() {
    let id = [1; 16];
    let mut send = Sending {
        tag: 1,
        key: ChatKey {
            node: "desk".into(),
            session: "session-1".into(),
        },
        text: "fixture prompt".into(),
        id: None,
        steer: false,
        state: SendState::Pending,
    };
    let error = Error {
        kind: ErrorKind::Status(500),
        trace: Some("fixture-trace".into()),
    };
    let received = send.finish(Some(id), Err(error)).unwrap();
    assert_eq!(received.trace.as_deref(), Some("fixture-trace"));
    assert!(send.state == SendState::Retry);
    assert_eq!(send.id, Some(id));
    assert_eq!(&*send.text, "fixture prompt");
}
