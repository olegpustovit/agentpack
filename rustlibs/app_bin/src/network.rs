use crate::chat_text::{ChatText, Layout};
use crate::system_data::{self, Data as SystemData, Page as SystemPage, Request as SystemRequest};
use app_core::auth::Auth;
#[cfg(test)]
use app_core::auth::TokenStorage;
use app_core::chat_controls::Operation;
use app_core::client::{Client, Error, ErrorKind};
use app_core::conversation::{ConversationWorker, Wake};
use app_core::events::{self, Backoff, EventStop, EventsWorker, Queries, SessionRefresh, StreamState, Update, Updates};
#[cfg(test)]
use app_core::gateway::Gateway;
use app_core::intents::{Id, Kind as IntentKind, Queue, id_hex};
use app_core::notify::{Kind, Notifications, legacy_crew_rows};
use app_core::readers::project::Target;
use app_core::snapshot::{CachedChat, ProjectData, ProjectPart, View, Views};
use app_ui::shell::new_session::{Data as LaunchData, Read as LaunchRead};
use app_core::store::SessionRow;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, Thread};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ChatKey {
    pub node: Box<str>,
    pub session: Box<str>,
}

impl ChatKey {
    pub fn from_row(row: &SessionRow) -> Self {
        Self {
            node: row.node_id.clone(),
            session: row.id.clone(),
        }
    }
}

use app_core::readers::{limits::Limit, sessions::Project, status::Status};
use app_core::store::Gateway as GatewayRow;
use app_core::readers::session_actions::{ActionResult, SessionCommand};
use app_core::readers::session_git::{AppLink, GitAction, GitResult, GitStatus};
use app_ui::shell::session_tools::Target as Checkout;

pub(super) enum Command {
    #[cfg(target_os = "ios")]
    Push(app_core::intents::Kind, Box<str>),
    Send {
        tag: u64,
        key: ChatKey,
        operation: Operation,
    },
    Retry {
        tag: u64,
        id: Id,
    },
    RememberView(View),
    ProjectLoaded(Target, ProjectPart, Result<ProjectData, Error>),
    System(SystemRequest),
    History(Option<Box<str>>),
    ChatDetails(u64, ChatKey, Box<str>, bool),
    ChatFile(u64, ChatKey, Box<str>),
    ChatOptions(u64, ChatKey, app_core::readers::launch::StartOptions),
    ChatAgents(u64, Box<str>),
    ChatOmpRoles(u64, Box<str>),
    ChatEarlier(u64, ChatKey, u64),
    LaunchRead(u64, Box<str>, LaunchRead),
    LaunchLists(Box<str>),
    LaunchIdentities,
    LaunchAgents(Box<str>),
    StartSession(Box<str>, app_core::readers::launch::Start, bool),
    RecoveredStartResult(Id, Box<str>, Result<SessionRow, Error>),
    SessionActed(SessionCommand, Result<ActionResult, Error>),
    GitActed(Checkout, GitAction, Option<Id>, Result<GitResult, Error>),
    SystemActed(Option<Id>, Result<Vec<SystemData>, Error>, &'static str, Option<Box<SystemRequest>>),
    Checkout(Checkout, bool),
    GitChange(Checkout, GitAction),
    Visibility(app_ui::shell::visibility::Change),
    SessionAction(SessionCommand),
    Terminal(u64, crate::terminal_live::Request, Wake),
    CrewPost {
        tag: u64,
        thread: Option<Box<str>>,
        agent: Option<Box<str>>,
        members: Vec<Box<str>>,
        text: Box<str>,
        files: Vec<app_core::images::Attachment>,
    },
    CrewRetry {
        tag: u64,
        id: Id,
    },
}

pub(super) struct TextFile {
    pub text: Box<str>,
    pub lines: Vec<std::ops::Range<usize>>,
}

impl TextFile {
    pub fn new(text: Box<str>) -> Self {
        let mut start = 0;
        let lines = text.split_inclusive('\n').map(|line| {
            let range = start..start + line.trim_end_matches(['\r', '\n']).len();
            start += line.len();
            range
        }).collect();
        Self { text, lines }
    }
}

pub(super) enum Message {
    #[cfg(target_os = "ios")]
    Push(app_core::intents::Kind, Box<str>, Result<(), Error>),
    Refresh(Update),
    EventState(StreamState),
    Notice(ChatKey, Kind),
    IntentRecorded(u64, Id),
    RecoveredPrompt(app_core::intents::PendingPrompt),
    RecoveredResult(Id, Result<(), Error>),
    Intent {
        tag: u64,
        id: Option<Id>,
        result: Result<(), Error>,
    },
    Error(Error),
    System(Result<Vec<SystemData>, Error>),
    SystemAction(Result<Vec<SystemData>, Error>, &'static str, Option<Box<SystemRequest>>),
    History(Result<app_core::readers::sessions::History, Error>),
    ChatDetails(u64, Result<app_core::conversation::Details, Error>),
    ChatFile(u64, Box<str>, Result<TextFile, Error>),
    ChatOptions(u64, Vec<app_core::store::ConfigSetting>),
    ChatAgents(u64, Vec<Box<str>>),
    ChatOmpRoles(u64, Vec<(&'static str, Box<str>)>),
    ChatEarlier(u64, Result<app_core::conversation::Earlier, Error>),
    LaunchRead(u64, Box<str>, LaunchRead, Result<LaunchData, Error>),
    LaunchList(Box<str>, LaunchRead, Result<LaunchData, Error>),
    LaunchIdentities(Vec<app_core::readers::system_panes::GitIdentity>),
    LaunchAgents(Box<str>, Result<Vec<app_core::readers::agents::AgentAccount>, Error>),
    StartRecorded(Box<str>),
    StartRecovered(Box<str>, app_core::readers::launch::Start),
    Started(Box<str>, Result<SessionRow, Error>),
    Checkout(Checkout, Result<GitStatus, Error>, Vec<AppLink>),
    GitChanged(Checkout, GitAction, Result<GitResult, Error>),
    CheckoutDirty,
    Visibility(app_ui::shell::visibility::Change, Result<(), Error>),
    SessionChanged(SessionCommand, Result<ActionResult, Error>),
    Terminal(u64, Result<crate::terminal_live::Reply, Error>),
    CrewOpened(u64, Box<str>),
    CrewPosted(u64, Option<Id>, Result<(), Error>),
}

pub(super) struct NetWorker {
    commands: mpsc::SyncSender<Command>,
    pub messages: mpsc::Receiver<Message>,
    worker: Thread,
    activity: Arc<Activity>,
    chat_worker: Thread,
    stop: Arc<AtomicBool>,
}

struct Activity {
    revision: AtomicU64,
    events: Mutex<Option<EventStop>>,
    chat: Mutex<ChatSelection>,
    signed_out: AtomicBool,
}

type OpenedChat = Result<ConversationWorker<Option<Layout>>, Error>;

#[derive(Default)]
struct ChatSelection {
    generation: u64,
    pending: Option<(ChatKey, Option<ChatText>)>,
    opened: Option<OpenedChat>,
    checkpoint: Option<CachedChat>,
}

impl Activity {
    fn close_events(&self) {
        if let Some(active) = self.events.lock().unwrap().take() {
            active.close();
        }
    }
}

impl NetWorker {
    pub fn start(
        client: Client,
        data: PathBuf,
        wake: Wake,
        account: Option<Box<str>>,
    ) -> io::Result<Self> {
        let (commands, inbox) = mpsc::sync_channel(24);
        let (out, messages) = mpsc::sync_channel(24);
        let callbacks = commands.clone();
        let activity = Arc::new(Activity {
            revision: AtomicU64::new(1),
            events: Mutex::new(None),
            chat: Mutex::default(),
            signed_out: AtomicBool::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let window = activity.clone();
        let stopping = stop.clone();
        let chat_client = client.for_worker();
        let chat_wake = wake.clone();
        let worker = thread::Builder::new()
            .name("gateway-net".into())
            .spawn(move || {
                let publish = |message| {
                    if out.send(message).is_ok() {
                        wake();
                    }
                };
                let mut network = Network::new(client, &data);
                let (pages, reads) = mpsc::channel();
                let (page_out, page_wake) = (out.clone(), wake.clone());
                if thread::Builder::new().name("gateway-pages".into())
                    .spawn(move || read_pages(reads, |message| if page_out.send(message).is_ok() { page_wake(); })).is_ok()
                {
                    network.beside = Some(Beside { out: out.clone(), wake: wake.clone(), callbacks: callbacks.clone(), pump: thread::current(), pages });
                }
                network.bootstrap(account, &publish);
                network.recover_starts(&publish, &callbacks, &stopping);
                let mut revision = 0;
                loop {
                    if window.signed_out.load(Ordering::Acquire) {
                        let _ = network.client.invalidate_token();
                        break;
                    }
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    let current = window.revision.load(Ordering::Acquire);
                    if current != revision {
                        revision = current;
                        network.set_visible(current & 1 != 0, &publish);
                        if let Some(events) = &network.events {
                            let mut active = window.events.lock().unwrap();
                            if window.revision.load(Ordering::Acquire) == current {
                                *active = Some(events.stop_handle());
                            } else {
                                events.stop_handle().close();
                            }
                        }
                    }
                    while !window.signed_out.load(Ordering::Acquire) && !stopping.load(Ordering::Acquire) {
                        let Ok(command) = inbox.try_recv() else { break };
                        network.reopen(&publish, &callbacks, &stopping);
                        network.command(command, &publish);
                        network.check_revocation(&publish);
                    }
                    if window.signed_out.load(Ordering::Acquire) || stopping.load(Ordering::Acquire) {
                        continue;
                    }
                    let checkpoint = window.chat.lock().unwrap().checkpoint.take();
                    if let Some(chat) = checkpoint {
                        network.save_chat(chat);
                    }
                    network.process(&publish);
                    if network.outbox_retry.as_ref().is_some_and(|retry| retry.next <= Instant::now()) {
                        network.reopen(&publish, &callbacks, &stopping);
                    }
                    network.client.close_idle_connections();
                    if window.revision.load(Ordering::Acquire) != revision {
                        continue;
                    }
                    let due = [network.snapshot_at, network.notice_at, network.session_refresh.deadline(), network.moving.as_ref().map(|moving| moving.next), network.prompt_due(), network.outbox_retry.as_ref().map(|retry| retry.next)]
                        .into_iter()
                        .flatten()
                        .min();
                    if let Some(due) = due {
                        thread::park_timeout(due.saturating_duration_since(Instant::now()));
                    } else {
                        thread::park();
                    }
                }
            })?
            .thread()
            .clone();
// Keep chat selection independent of bootstrap, refetches and command replay.
        let chat_window = activity.clone();
        let chat_stop = stop.clone();
        let pump = worker.clone();
        let chat_worker = thread::Builder::new().name("gateway-chat".into()).spawn(move || {
            while !chat_stop.load(Ordering::Acquire) && !chat_window.signed_out.load(Ordering::Acquire) {
                let (generation, request) = {
                    let mut selection = chat_window.chat.lock().unwrap();
                    (selection.generation, selection.pending.take())
                };
                if let Some((key, text)) = request {
                    let window = chat_window.clone();
                    let pump = pump.clone();
                    let save = key.clone();
                    let opened = if chat_client.auth() == Auth::SignedIn {
                        ConversationWorker::start(
                            &chat_client,
                            &key.node,
                            &key.session,
                            chat_wake.clone(),
                            move |conversation| {
                                if let Some(chat) = CachedChat::checkpoint(&save.node, &save.session, conversation.rows()) {
                                    let prior = {
                                        let mut selected = window.chat.lock().unwrap();
                                        if selected.generation == generation && !window.signed_out.load(Ordering::Acquire) {
                                            pump.unpark();
                                            selected.checkpoint.replace(chat)
                                        } else {
                                            None
                                        }
                                    };
                                    drop(prior);
                                }
                            },
                            move |request| text.as_ref()?.prepare_request(request),
                        ).map_err(|_| ErrorKind::Unreachable.into())
                    } else {
                        Err(ErrorKind::SignedOut.into())
                    };
                    let mut selection = chat_window.chat.lock().unwrap();
                    if selection.generation == generation && chat_window.revision.load(Ordering::Acquire) & 1 != 0 {
                        selection.opened = Some(opened);
                        drop(selection);
                        chat_wake();
                    }
                } else {
                    thread::park();
                }
            }
        });
        let chat_worker = match chat_worker {
            Ok(chat_worker) => chat_worker.thread().clone(),
            Err(error) => {
                stop.store(true, Ordering::Release);
                activity.close_events();
                worker.unpark();
                return Err(error);
            }
        };
        Ok(Self {
            commands,
            messages,
            worker,
            activity,
            chat_worker,
            stop,
        })
    }

    pub fn command(&self, command: Command) -> bool {
        if self.commands.try_send(command).is_ok() {
            self.worker.unpark();
            true
        } else {
            false
        }
    }

    pub fn open_chat(&self, generation: u64, key: Option<&ChatKey>, text: Option<&ChatText>) {
        let old = {
            let mut selected = self.activity.chat.lock().unwrap();
            let checkpoint = selected.checkpoint.take();
            std::mem::replace(&mut *selected, ChatSelection {
                generation,
                pending: key.cloned().map(|key| (key, text.cloned())),
                opened: None,
                checkpoint,
            })
        };
        self.chat_worker.unpark();
        drop(old);
    }

    pub fn take_chat(&self) -> Option<(u64, OpenedChat)> {
        let mut selection = self.activity.chat.lock().unwrap();
        Some((selection.generation, selection.opened.take()?))
    }

    pub fn foreground(&self, active: bool) {
        let revision = self.activity.revision.load(Ordering::Relaxed);
        self.activity.revision.store(
            (revision & !1).wrapping_add(2) | u64::from(active),
            Ordering::Release,
        );
        if !active {
            self.activity.close_events();
        }
        self.worker.unpark();
    }

    pub fn invalidate(&self) {
        self.activity.signed_out.store(true, Ordering::Release);
        let checkpoint = self.activity.chat.lock().unwrap().checkpoint.take();
        drop(checkpoint);
        self.chat_worker.unpark();
        self.activity.close_events();
        self.worker.unpark();
    }
}

impl Drop for NetWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.chat_worker.unpark();
        self.activity.close_events();
        self.worker.unpark();
    }
}

/// Slow requests run beside the network thread, so that a message, Stop or opening a chat never waits for them.
struct Beside {
    out: mpsc::SyncSender<Message>,
    wake: Wake,
    callbacks: mpsc::SyncSender<Command>,
    pump: Thread,
    pages: mpsc::Sender<PageRead>,
}

/// One read of the open page; without topics the page was just opened.
struct PageRead {
    client: Client,
    page: SystemPage,
    topics: Option<Queries>,
}

impl PageRead {
    fn run(mut self, publish: &dyn Fn(Message)) {
        match self.topics {
            None => {
                publish(Message::System(system_data::collect(&mut self.client, &self.page)));
                if let Some(late) = system_data::late(&mut self.client, &self.page) { publish(Message::System(late)); }
            }
            Some(topics) => {
                let changed = system_data::refresh_open(&mut self.client, &self.page, topics);
                if !changed.as_ref().is_ok_and(Vec::is_empty) { publish(Message::System(changed)); }
            }
        }
        if self.client.auth() == Auth::SignedOut { publish(Message::Refresh(Update::SignedOut)); }
    }
}

/// Reads pages in the order they were asked for, a burst of changes to one page once.
fn read_pages(reads: mpsc::Receiver<PageRead>, publish: impl Fn(Message)) {
    let mut next = None;
    while let Some(mut read) = next.take().or_else(|| reads.recv().ok()) {
        while let Ok(later) = reads.try_recv() {
            match (read.topics, later.topics) {
                (Some(topics), Some(more)) if read.page == later.page => read.topics = Some(topics.union(more)),
                _ => { next = Some(later); break; }
            }
        }
        read.run(&publish);
    }
}

struct Moving {
    command: SessionCommand,
    to: Box<str>,
    since: Option<u64>,
    next: Instant,
    until: Instant,
}

/// Why the outbox last would not open, and when to try it again.
struct OutboxRetry {
    reason: std::io::ErrorKind,
    next: Instant,
    backoff: Backoff,
}

struct DeferredPrompt {
    id: Id,
    next: Instant,
    deadline: Instant,
    backoff: Backoff,
    error: Error,
}

impl DeferredPrompt {
    fn new(id: Id, now: Instant, error: Error) -> Self {
        let mut backoff = Backoff::default();
        let next = backoff.retry_at(now);
        Self { id, next, deadline: now + Duration::from_secs(30), backoff, error }
    }
}

#[derive(Default)]
struct RefreshCache {
    sessions: Option<Vec<SessionRow>>,
    projects: Option<Vec<Project>>,
    nodes: Option<Vec<GatewayRow>>,
    status: Option<Status>,
    limits: Option<Vec<Limit>>,
}

impl RefreshCache {
    fn changed(&mut self, update: &Update) -> bool {
        fn remember<T: Clone + PartialEq>(prior: &mut Option<T>, value: &T) -> bool {
            if prior.as_ref() == Some(value) {
                return false;
            }
            *prior = Some(value.clone());
            true
        }
        match update {
            Update::Sessions(Ok(value)) => remember(&mut self.sessions, value),
            Update::Projects(Ok(value)) => remember(&mut self.projects, value),
            Update::Nodes(Ok(value)) => remember(&mut self.nodes, value),
            Update::Status(Ok(value)) => remember(&mut self.status, value),
            Update::Limits(Ok(value)) => remember(&mut self.limits, value),
            _ => true,
        }
    }
}

struct Network {
    client: Client,
    events: Option<EventsWorker>,
    event_state: Option<StreamState>,
    dirty: Updates,
    visible: bool,
    account: Box<str>,
    queue: Option<Queue>,
    data: PathBuf,
    outbox_retry: Option<OutboxRetry>,
    deferred_prompts: Vec<DeferredPrompt>,
    refresh: RefreshCache,
    chats: Vec<CachedChat>,
    snapshot_at: Option<Instant>,
    snapshot_sessions: Vec<SessionRow>,
    views: Views,
    notice_rows: Vec<SessionRow>,
    session_refresh: SessionRefresh,
    sessions_changed: bool,
    notifications: Notifications,
    notice_at: Option<Instant>,
    system_page: Option<SystemPage>,
    project_reads: Vec<(Target, ProjectPart, bool)>,
    moving: Option<Moving>,
    beside: Option<Beside>,
}

impl Network {
    fn new(client: Client, data: &std::path::Path) -> Self {
        let snapshot = client.read_snapshot().unwrap_or_default();
        let mut network = Self {
            client,
            events: None,
            event_state: None,
            dirty: Updates::for_worker(),
            visible: false,
            account: Box::default(),
            queue: None,
            data: data.into(),
            outbox_retry: None,
            deferred_prompts: Vec::new(),
            refresh: RefreshCache::default(),
            chats: snapshot.chats,
            snapshot_at: None,
            snapshot_sessions: snapshot.sessions,
            views: snapshot.views,
            notice_rows: Vec::new(),
            session_refresh: SessionRefresh::default(),
            sessions_changed: false,
            notifications: Notifications::default(),
            notice_at: None,
            system_page: None,
            project_reads: Vec::new(),
            moving: None,
            beside: None,
        };
        network.open_outbox(Instant::now());
        network
    }

    /// Opens the outbox, noting why it would not and when to try again. True if it has just opened.
    fn open_outbox(&mut self, now: Instant) -> bool {
        if self.queue.is_some() {
            return false;
        }
        match Queue::open(&self.data) {
            Ok(queue) => {
                self.queue = Some(queue);
                self.outbox_retry = None;
                true
            }
            Err(error) => {
                let mut backoff = self.outbox_retry.take().map_or_else(Backoff::default, |retry| retry.backoff);
                let next = backoff.retry_at(now);
                self.outbox_retry = Some(OutboxRetry { reason: error.kind(), next, backoff });
                false
            }
        }
    }

    /// Tries an outbox that would not open again, and sends what waited in it.
    fn reopen(&mut self, publish: &dyn Fn(Message), callbacks: &mpsc::SyncSender<Command>, stopping: &Arc<AtomicBool>) {
        if self.open_outbox(Instant::now()) {
            self.replay(publish);
            self.recover_starts(publish, callbacks, stopping);
        }
    }

    /// Why nothing can be kept for sending while there is no outbox.
    fn no_outbox(&self) -> Error {
        ErrorKind::Outbox(self.outbox_retry.as_ref().map_or(std::io::ErrorKind::Other, |retry| retry.reason)).into()
    }

    /// Runs a slow request on a thread of its own; what the queue must learn of it comes back as a command.
    fn beside(&mut self, publish: &dyn Fn(Message), job: impl FnOnce(&mut Client, &dyn Fn(Message)) -> Option<Command> + Send + 'static) {
        let Some(beside) = &self.beside else {
            if let Some(done) = job(&mut self.client, publish) { self.command(done, publish); }
            return;
        };
        let (out, wake, callbacks, pump) = (beside.out.clone(), beside.wake.clone(), beside.callbacks.clone(), beside.pump.clone());
        let mut client = self.client.for_worker();
        let signed_in = client.auth() == Auth::SignedIn;
        let started = thread::Builder::new().name("gateway-slow".into()).spawn(move || {
            let publish = |message| if out.send(message).is_ok() { wake(); };
            let done = job(&mut client, &publish);
            if signed_in && client.auth() == Auth::SignedOut { publish(Message::Refresh(Update::SignedOut)); }
            if done.is_some_and(|done| callbacks.send(done).is_ok()) { pump.unpark(); }
        });
        if started.is_err() { publish(Message::Error(ErrorKind::Unreachable.into())); }
    }

    fn read_page(&mut self, page: SystemPage, topics: Option<Queries>, publish: &dyn Fn(Message)) {
        if let SystemPage::Project(target) = page {
            let full = topics.is_none_or(|topics| topics == Queries::ALL
                || topics.contains(Queries::PROJECTS.union(Queries::CHECKOUT).union(Queries::MCP)));
            let parts: &[ProjectPart] = if full { &ProjectPart::ALL }
                else if topics.is_some_and(|topics| topics.contains(Queries::PACKAGES)) { &[ProjectPart::Globals] }
                else { &[] };
            for &part in parts { self.read_project_part(target.clone(), part, publish); }
            return;
        }
        let read = PageRead { client: self.client.for_worker(), page, topics };
        match &self.beside {
            Some(beside) => { let _ = beside.pages.send(read); }
            None => read.run(publish),
        }
    }

    fn read_project_part(&mut self, target: Target, part: ProjectPart, publish: &dyn Fn(Message)) {
        if let Some((_, _, again)) = self.project_reads.iter_mut().find(|(pending, section, _)| *pending == target && *section == part) {
            *again = true;
            return;
        }
        self.project_reads.push((target.clone(), part, false));
        publish(Message::System(Ok(vec![SystemData::ProjectLoading(target.clone(), part)])));
        self.beside(publish, move |client, _| {
            let result = system_data::project_part(client, &target, part);
            Some(Command::ProjectLoaded(target, part, result))
        });
    }

    fn bootstrap(&mut self, account: Option<Box<str>>, publish: &dyn Fn(Message)) {
        if let Some(account) = account {
            self.account = account;
        } else {
            match self.client.status() {
                Ok(status) => {
                    if status.authenticated {
                        self.account = status.email.clone();
                    }
                    let update = Update::Status(Ok(status));
                    if self.refresh.changed(&update) {
                        publish(Message::Refresh(update));
                    }
                }
                Err(error) => publish(Message::Error(error)),
            }
        }
        if self.client.auth() == Auth::SignedOut {
            publish(Message::Refresh(Update::SignedOut));
        }
        self.replay(publish);
    }

    /// Sends what an earlier run left in the outbox.
    fn replay(&mut self, publish: &dyn Fn(Message)) {
        if !self.account.is_empty() {
            if let Some(queue) = &mut self.queue {
                let prompts = queue.pending_prompts(&self.client, &self.account);
                let ids: Vec<_> = prompts.iter().map(|prompt| prompt.id).collect();
                for prompt in prompts {
                    publish(Message::RecoveredPrompt(prompt));
                }
                queue.replay(&mut self.client, &self.account, &mut |id, result| {
                    if ids.contains(&id) {
                        match result {
                            Err(error) if prompt_deferred(&error) => {
                                self.deferred_prompts.push(DeferredPrompt::new(id, Instant::now(), error));
                            }
                            result => publish(Message::RecoveredResult(id, result)),
                        }
                    } else if let Err(error) = result {
                        publish(Message::Error(error));
                    }
                });
            }
        }
        self.check_revocation(publish);
    }

    fn recover_starts(&self, publish: &dyn Fn(Message), callbacks: &mpsc::SyncSender<Command>, stopping: &Arc<AtomicBool>) {
        let Some(queue) = &self.queue else { return };
        if self.account.is_empty() || self.client.auth() != Auth::SignedIn {
            return;
        }
        let mut peers = BTreeMap::<_, Vec<_>>::new();
        for (id, node, input) in queue.pending_starts(&self.client, &self.account) {
            publish(Message::StartRecovered(node.clone(), input.clone()));
            peers.entry(node).or_default().push((id, input));
        }
        for (node, starts) in peers {
            let mut client = self.client.for_worker();
            let callbacks = callbacks.clone();
            let stopping = stopping.clone();
            let pump = thread::current();
            let ids: Vec<_> = starts.iter().map(|(_, input)| input.id.clone()).collect();
            let worker = thread::Builder::new().name("gateway-start-replay".into()).spawn(move || {
                for (id, input) in starts {
                    if stopping.load(Ordering::Acquire) || client.auth() != Auth::SignedIn {
                        break;
                    }
                    let result = client.retry_start_session(&node, &input);
                    client.close_idle_connections();
                    if callbacks.send(Command::RecoveredStartResult(id, input.id, result)).is_err() {
                        break;
                    }
                    pump.unpark();
                }
            });
            if worker.is_err() {
                for id in ids {
                    publish(Message::Started(id, Err(ErrorKind::Unreachable.into())));
                }
            }
        }
    }

    fn check_revocation(&mut self, publish: &dyn Fn(Message)) {
        if self.client.auth() == Auth::SignedOut && !self.account.is_empty() {
            self.signed_out();
            publish(Message::Refresh(Update::SignedOut));
        }
    }

    fn set_visible(&mut self, visible: bool, publish: &dyn Fn(Message)) {
        self.visible = visible;
        self.events = None;
        self.event_state = None;
        self.dirty.take();
        self.session_refresh = SessionRefresh::default();
        if visible && self.client.auth() == Auth::SignedIn {
            match EventsWorker::start(&self.client, self.dirty.clone()) {
                Ok(events) => self.events = Some(events),
                Err(_) => publish(Message::Error(ErrorKind::Unreachable.into())),
            }
        }
    }

    fn command(&mut self, command: Command, publish: &dyn Fn(Message)) {
        match command {
            Command::SessionAction(command) => self.beside(publish, move |client, _| {
                let result = client.session_action(&command);
                Some(Command::SessionActed(command, result))
            }),
            Command::SessionActed(command, result) => {
                if let Ok(ActionResult::Moving { to, since }) = result {
                    let now = Instant::now();
                    self.moving = Some(Moving { command, to, since, next: now, until: now + Duration::from_secs(30 * 60) });
                } else {
                    self.finish_session_action(command, result, publish);
                }
            }
            #[cfg(target_os = "ios")]
            Command::Push(kind, endpoint) => {
                let result = (|| {
                    let queue = self.queue.as_mut().ok_or(ErrorKind::Storage)?;
                    let id = app_core::push::enqueue(queue, &self.client, &self.account, kind.clone(), &endpoint)
                        .map_err(|_| ErrorKind::Storage)?;
                    queue.dispatch(&mut self.client, &self.account, id)
                })();
                publish(Message::Push(kind, endpoint, result));
            }
            Command::Visibility(change) => {
                let body = if change.closed { r#"{"closed":true}"# } else { r#"{"closed":false}"# };
                let result = self.enqueue(Some(&change.node), IntentKind::Close { session: change.session.clone() }, body)
                    .and_then(|id| self.dispatch_replayable(id));
                let changed = result.is_ok();
                publish(Message::Visibility(change, result));
                if changed {
                    self.sessions_changed = true;
                }
            }
            Command::Checkout(target, inspect) => {
                let account = self.account.clone();
                self.beside(publish, move |client, publish| {
                    let mut git = client.session_git(&target.node, &target.session, inspect);
                    if let Ok(status) = &mut git {
                        status.saved_review = client.saved_git_review(&account, &target.node, &target.session, &status.branch);
                        status.commits = client.commits_as(&target.node, &target.session).ok();
                    }
                    let links = client.checkout_app_links(&target.node, &target.directory).unwrap_or_default();
                    publish(Message::Checkout(target, git, links));
                    None
                });
            }
            Command::GitChange(target, action) => {
                let id = match action.receipt_kind().map(|kind| self.enqueue(Some(&target.node), IntentKind::CheckMutation(kind), "")).transpose() {
                    Ok(id) => id,
                    Err(error) => return publish(Message::GitChanged(target, action, Err(error))),
                };
                self.beside(publish, move |client, _| {
                    let result = match id {
                        Some(id) => client.session_git_action_with_key(&target.node, &target.session, &action, Some(&id_hex(id))),
                        None => client.session_git_action(&target.node, &target.session, &action),
                    };
                    Some(Command::GitActed(target, action, id, result))
                });
            }
            Command::GitActed(target, action, id, mut result) => {
                if let Some(id) = id.filter(|_| result.as_ref().err().is_none_or(|error| confirmed_rejection(&error.kind))) {
                    if let Err(error) = self.queue.as_mut().expect("queued Git action").record(id) { result = Err(error); }
                }
                if let (GitAction::PullRequest(branch), Ok(review)) = (&action, &result) {
                    let _ = self.client.remember_git_review(&self.account, &target.node, &target.session, branch, review);
                }
                publish(Message::GitChanged(target, action, result));
            }
            Command::RememberView(view) => if self.client.auth() == Auth::SignedIn {
                self.views.remember(view);
                self.snapshot_at.get_or_insert_with(Instant::now);
            },
            Command::ProjectLoaded(target, part, result) => {
                let again = self.project_reads.iter().position(|(pending, section, _)| *pending == target && *section == part)
                    .is_some_and(|index| self.project_reads.swap_remove(index).2);
                if self.client.auth() == Auth::SignedIn {
                    if let Ok(data) = &result {
                        self.views.remember(View::Project(target.clone(), data.clone()));
                        self.snapshot_at.get_or_insert_with(Instant::now);
                    }
                    publish(Message::System(Ok(vec![SystemData::ProjectPart(target.clone(), part, result)])));
                    if again && self.system_page.as_ref().is_some_and(|page| *page == SystemPage::Project(target.clone())) {
                        self.read_project_part(target, part, publish);
                    }
                }
            }
            Command::LaunchRead(generation, node, request) => self.beside(publish, move |client, publish| {
                let result = crate::launch::read(client, &node, &request);
                let view = match (&request, &result) {
                    (LaunchRead::Options(target), Ok(LaunchData::Options(options, ..))) => Some(View::Options(node.clone(), target.clone(), options.clone())),
                    _ => None,
                };
                publish(Message::LaunchRead(generation, node, request, result));
                view.map(Command::RememberView)
            }),
            Command::LaunchLists(node) => for request in [LaunchRead::Recent, LaunchRead::Found] {
                let node = node.clone();
                self.beside(publish, move |client, publish| {
                    let result = crate::launch::read(client, &node, &request);
                    let view = match &result {
                        Ok(LaunchData::Recent(rows)) => Some(View::Recent(node.clone(), rows.clone())),
                        Ok(LaunchData::Found(rows)) => Some(View::Found(node.clone(), rows.clone())),
                        _ => None,
                    };
                    publish(Message::LaunchList(node, request, result));
                    view.map(Command::RememberView)
                });
            },
            Command::LaunchIdentities => self.beside(publish, move |client, publish| {
                publish(Message::LaunchIdentities(client.start_identities().unwrap_or_default()));
                None
            }),
            Command::LaunchAgents(node) => self.beside(publish, move |client, publish| {
                let agents = client.agents(Some(&node), false);
                let view = agents.as_ref().ok().map(|rows| View::Harnesses(node.clone(), rows.clone()));
                publish(Message::LaunchAgents(node, agents));
                view.map(Command::RememberView)
            }),
            Command::StartSession(node, input, retry) => {
                let missing = self.no_outbox();
                let recorded = self.queue.as_mut().ok_or(missing)
                    .and_then(|queue| queue.enqueue_start(&self.client, &self.account, &node, &input))
                    .and_then(|()| input.intent_id().ok_or(ErrorKind::InvalidResponse.into()));
                let id = match recorded {
                    Ok(id) => id,
                    Err(error) => return publish(Message::Started(input.id, Err(error))),
                };
                publish(Message::StartRecorded(input.id.clone()));
                self.beside(publish, move |client, _| {
                    let result = if retry { client.retry_start_session(&node, &input) } else { client.start_session(&node, &input) };
                    Some(Command::RecoveredStartResult(id, input.id, result))
                });
            }
            Command::RecoveredStartResult(id, session, result) => {
                let missing = self.no_outbox();
                let result = result.and_then(|row| {
                    self.queue.as_mut().ok_or(missing)?.record(id)?;
                    Ok(row)
                });
                publish(Message::Started(session, result));
            }
            Command::ChatDetails(generation, key, directory, review_history) => self.beside(publish, move |client, publish| {
                publish(Message::ChatDetails(generation, client.conversation_details(&key.node, &key.session, &directory, review_history)));
                None
            }),
            Command::ChatFile(generation, key, path) => self.beside(publish, move |client, publish| {
                let content = client.conversation_file(&key.node, &key.session, &path).map(TextFile::new);
                publish(Message::ChatFile(generation, path, content));
                None
            }),
            Command::ChatOptions(generation, key, target) => self.beside(publish, move |client, publish| {
                let mut options = client.start_options(&key.node, &target, &key.session);
                // The newest history page can have no settings of its own.
                if matches!(&options, Err(error) if matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(500 | 502..=504))) {
                    thread::sleep(Backoff::default().retry_at(Instant::now()).saturating_duration_since(Instant::now()));
                    options = client.start_options(&key.node, &target, &key.session);
                }
                publish(Message::ChatOptions(generation, options.unwrap_or_default().0));
                None
            }),
            Command::ChatAgents(generation, node) => self.beside(publish, move |client, publish| {
                let agents = client.agents(Some(&node), false).unwrap_or_default();
                publish(Message::ChatAgents(generation, agents.into_iter().filter(|agent| !agent.installed).map(|agent| agent.harness).collect()));
                None
            }),
            Command::ChatOmpRoles(generation, node) => self.beside(publish, move |client, publish| {
                let roles = client.omp_settings_on(Some(&node)).map(|data| crate::system_data::chat_roles(&data)).unwrap_or_default();
                publish(Message::ChatOmpRoles(generation, roles));
                None
            }),
            Command::ChatEarlier(generation, key, before) => self.beside(publish, move |client, publish| {
                publish(Message::ChatEarlier(generation, client.earlier_conversation(&key.node, &key.session, before)));
                None
            }),
            Command::History(before) => self.beside(publish, move |client, publish| {
                publish(Message::History(client.session_history(before.as_deref())));
                None
            }),
            Command::System(SystemRequest::Read(page)) => {
                self.system_page.clone_from(&page);
                if let Some(page) = page { self.read_page(page, None, publish); }
            }
            Command::System(SystemRequest::Project(target, app_ui::shell::project::Action::Reload)) => {
                self.read_page(SystemPage::Project(target), None, publish);
            }
            Command::System(SystemRequest::RetryUsage(part)) => {
                let topic = match part {
                    app_ui::system::UsagePart::Tokens => Queries::USAGE,
                    app_ui::system::UsagePart::Limits => Queries::LIMITS,
                };
                self.read_page(SystemPage::Usage, Some(topic), publish);
            }
            Command::System(SystemRequest::Machine(app_ui::system::MachineAction::ReadDetails(id))) => {
                self.read_page(SystemPage::Machine(id), None, publish);
            }
            Command::System(mut request) => {
                let failure = request.failure();
                if let Some((node, change)) = request.replayable() {
                    let result = self.enqueue(node, IntentKind::System(change), "")
                        .and_then(|id| self.dispatch_replayable(id));
                    let retry = request.retry().map(Box::new);
                    let result = request.replayable_result(&mut self.client, result);
                    publish(Message::SystemAction(result, failure, retry));
                    return;
                }
                let receipt = request.receipt_target().map(|(kind, node)|
                    self.enqueue(node.as_deref(), IntentKind::CheckMutation(kind), ""))
                    .transpose();
                self.beside(publish, move |client, _| {
                    let id = receipt.as_ref().ok().and_then(|id| *id);
                    let failed = receipt.and_then(|_| request.prepare(client, id.map(|id| id_hex(id).into())));
                    let retry = request.retry().map(Box::new);
                    let result = match failed {
                        Ok(Some(failed)) => Ok(vec![failed]),
                        Ok(None) => request.run(client),
                        Err(error) => request.preparation_failed(client, error),
                    };
                    Some(Command::SystemActed(id, result, failure, retry))
                });
            }
            Command::SystemActed(id, result, failure, retry) => {
                if let Some(id) = id.filter(|_| mutation_confirmed(&result)) {
                    if let Err(error) = self.queue.as_mut().expect("queued System action").record(id) { publish(Message::Error(error)); }
                }
                publish(Message::SystemAction(result, failure, retry));
            }
            Command::Terminal(tag, request, wake) => {
                publish(Message::Terminal(tag, request.run(&mut self.client, tag, wake)))
            }
            Command::CrewPost {
                tag,
                thread,
                agent,
                members,
                text,
                files,
            } => {
                self.crew_post(tag, thread, agent, &members, (&text, &files), publish);
            }
            Command::CrewRetry { tag, id } => self.dispatch_crew(tag, id, publish),
            Command::Send {
                tag,
                key,
                operation,
            } => {
                let missing = self.no_outbox();
                let request = match (&mut self.queue, self.account.is_empty()) {
                    (Some(queue), false) => queue.enqueue_operation(
                        &mut self.client, &self.account, &key.node, &key.session, &operation,
                    ),
                    (None, _) => Err(missing),
                    _ => Err(ErrorKind::Storage.into()),
                };
                match request {
                    Ok(id) => {
                        publish(Message::IntentRecorded(tag, id));
                        let prompt = matches!(operation, Operation::Prompt { .. } | Operation::RepeatPrompt { .. });
                        if prompt && self.refresh.sessions.as_ref().is_some_and(|rows| rows.iter().any(|row| {
                            row.node_id == key.node && row.id == key.session && !row.reachable
                        })) {
                            self.deferred_prompts.push(DeferredPrompt::new(id, Instant::now(), ErrorKind::Unreachable.into()));
                        } else {
                            self.dispatch(tag, id, prompt, publish);
                        }
                    }
                    Err(error) => {
                        let signed_out = error.kind == ErrorKind::SignedOut;
                        publish(Message::Intent {
                            tag,
                            id: None,
                            result: Err(error),
                        });
                        if signed_out {
                            self.signed_out();
                            publish(Message::Refresh(Update::SignedOut));
                        }
                    }
                }
            }
            Command::Retry { tag, id } => {
                let prompt = self.queue.as_ref().is_some_and(|queue| queue.is_prompt(id));
                self.dispatch(tag, id, prompt, publish);
            }
        }
    }

    fn save_chat(&mut self, chat: CachedChat) {
        if self.client.auth() != Auth::SignedIn { return; }
        self.chats.retain(|prior| prior.session != chat.session || prior.node != chat.node);
        self.chats.insert(0, chat);
        self.chats.truncate(5);
        CachedChat::trim(&mut self.chats, false);
        self.snapshot_at.get_or_insert_with(Instant::now);
    }

    fn enqueue(&mut self, node: Option<&str>, kind: IntentKind, body: &str) -> Result<Id, Error> {
        if self.account.is_empty() {
            return Err(ErrorKind::Storage.into());
        }
        let missing = self.no_outbox();
        self.queue.as_mut().ok_or(missing)?
            .enqueue_change(&self.client, &self.account, node, kind, body)
            .map_err(|error| ErrorKind::Outbox(error.kind()).into())
    }

    fn dispatch_replayable(&mut self, id: Id) -> Result<(), Error> {
        let queue = self.queue.as_mut().expect("queued action");
        let result = queue.dispatch(&mut self.client, &self.account, id);
        if matches!(&result, Err(error) if confirmed_rejection(&error.kind)) {
            queue.record(id)?;
        }
        result
    }

    fn dispatch(&mut self, tag: u64, id: Id, prompt: bool, publish: &dyn Fn(Message)) {
        let missing = self.no_outbox();
        let result = self.queue.as_mut().ok_or(missing)
            .and_then(|queue| queue.dispatch(&mut self.client, &self.account, id));
        match result {
            Err(error) if prompt && prompt_deferred(&error) => {
                self.deferred_prompts.push(DeferredPrompt::new(id, Instant::now(), error));
            }
            result => publish(Message::Intent { tag, id: Some(id), result }),
        }
        if self.client.auth() == Auth::SignedOut {
            self.signed_out();
            publish(Message::Refresh(Update::SignedOut));
        }
    }

    fn prompt_due(&self) -> Option<Instant> {
        self.deferred_prompts.iter().map(|prompt| prompt.next).min()
    }

    fn retry_deferred_prompts(&mut self, now: Instant, publish: &dyn Fn(Message)) {
        let Some(queue) = &mut self.queue else { return };
        self.deferred_prompts.retain_mut(|prompt| {
            if self.client.auth() != Auth::SignedIn || now < prompt.next {
                return true;
            }
            if now >= prompt.deadline || Instant::now() >= prompt.deadline {
                publish(Message::RecoveredResult(prompt.id, Err(prompt.error.clone())));
                return false;
            }
            let result = self.client.within(prompt.deadline, |client| queue.dispatch(client, &self.account, prompt.id));
            match result {
                Err(error) if prompt_deferred(&error) => {
                    if error.trace.is_some() || prompt.error.trace.is_none() {
                        prompt.error = error;
                    }
                    prompt.next = prompt.backoff.retry_at(now.max(Instant::now())).min(prompt.deadline);
                    true
                }
                result => {
                    publish(Message::RecoveredResult(prompt.id, result));
                    false
                }
            }
        });
        self.check_revocation(publish);
    }

    fn crew_post(
        &mut self,
        tag: u64,
        thread: Option<Box<str>>,
        agent: Option<Box<str>>,
        members: &[Box<str>],
        (text, files): (&str, &[app_core::images::Attachment]),
        publish: &dyn Fn(Message),
    ) {
        let missing = self.no_outbox();
        let Some(queue) = self.queue.as_mut().filter(|_| !self.account.is_empty()) else {
            let error = if self.queue.is_none() { missing } else { ErrorKind::Storage.into() };
            publish(Message::CrewPosted(tag, None, Err(error)));
            return;
        };
        match queue.enqueue_crew_post(&self.client, &self.account, thread.as_deref(), text, files, agent.as_deref(), members) {
            Ok(id) => self.dispatch_crew(tag, id, publish),
            Err(error) => publish(Message::CrewPosted(tag, None, Err(ErrorKind::Outbox(error.kind()).into()))),
        }
    }

    fn dispatch_crew(&mut self, tag: u64, id: Id, publish: &dyn Fn(Message)) {
        let mut target = None;
        let missing = self.no_outbox();
        let result = self.queue.as_mut().ok_or(missing).and_then(|queue| {
            target = queue.crew_target(id);
            queue.dispatch(&mut self.client, &self.account, id)
        });
        let thread = target.filter(|_| result.is_ok());
        if let Some(thread) = &thread {
            publish(Message::CrewOpened(tag, thread.clone()));
        }
        publish(Message::CrewPosted(tag, Some(id), result));
        if let Some(thread) = thread {
            publish(Message::System(system_data::collect(
                &mut self.client,
                &SystemPage::Thread(thread, None),
            )));
        }
        if self.client.auth() == Auth::SignedOut {
            self.signed_out();
            publish(Message::Refresh(Update::SignedOut));
        }
    }

    fn finish_session_action(&mut self, command: SessionCommand, result: Result<ActionResult, Error>, publish: &dyn Fn(Message)) {
        let changed = result.is_ok();
        publish(Message::SessionChanged(command, result));
        if changed { self.sessions_changed = true; }
    }

    fn refresh_sessions(&mut self, publish: &dyn Fn(Message)) {
        let update = match self.client.sessions_with_crew() {
            Ok((sessions, crew)) => {
                let crew = match crew {
                    Some(crew) => Ok(crew),
                    None => legacy_crew_rows(&mut self.client, &sessions),
                };
                match crew {
                    Ok(crew) => {
                        self.notice_rows = crew;
                        self.notice_at = Some(Instant::now());
                    }
                    Err(error) if error.kind == ErrorKind::SignedOut => {
                        self.signed_out();
                        return publish(Message::Refresh(Update::SignedOut));
                    }
                    Err(_) => {}
                }
                Update::Sessions(Ok(sessions))
            }
            Err(error) if error.kind == ErrorKind::SignedOut => {
                self.signed_out();
                return publish(Message::Refresh(Update::SignedOut));
            }
            Err(error) => Update::Sessions(Err(error)),
        };
        if self.refresh.changed(&update) {
            if matches!(update, Update::Sessions(Ok(_))) { self.snapshot_sessions = Vec::new(); }
            self.snapshot_at.get_or_insert_with(Instant::now);
            publish(Message::Refresh(update));
        }
    }

    fn check_move(&mut self, now: Instant, publish: &dyn Fn(Message)) {
        let Some(moving) = self.moving.as_mut().filter(|moving| moving.next <= now) else { return; };
        moving.next = now + Duration::from_secs(3);
        let result = match self.client.sessions() {
            Ok(rows) => rows.into_iter().find(|row| row.id == moving.command.id && row.node_id == moving.to)
                .map(|row| Ok(ActionResult::Updated(Some(row)))),
            Err(error) if error.kind == ErrorKind::SignedOut => Some(Err(error)),
            Err(_) => None,
        };
        let result = result.or_else(|| {
            if moving.since.is_some_and(|since| self.client.session_move_failed(&moving.command.node, &moving.command.id, since).unwrap_or(false)) {
                Some(Err(ErrorKind::Status(502).into()))
            } else if now >= moving.until {
                Some(Err(ErrorKind::Unreachable.into()))
            } else { None }
        });
        if let Some(result) = result {
            let command = self.moving.take().expect("checked move").command;
            self.finish_session_action(command, result, publish);
        }
    }

    fn signed_out(&mut self) {
        self.events = None;
        self.event_state = None;
        self.account = Box::default();
        self.refresh = RefreshCache::default();
        self.deferred_prompts.clear();
        self.chats.clear();
        self.snapshot_sessions.clear();
        self.views = Views::default();
        self.snapshot_at = None;
        self.notice_rows.clear();
        self.session_refresh = SessionRefresh::default();
        self.sessions_changed = false;
        self.notice_at = None;
        self.notifications = Notifications::default();
        self.system_page = None;
        self.project_reads.clear();
        self.moving = None;
    }

    fn process(&mut self, publish: &dyn Fn(Message)) {
        if self.visible && self.client.auth() == Auth::SignedIn {
            let state = self.dirty.stream_state();
            if self.event_state != Some(state) {
                self.event_state = Some(state);
                publish(Message::EventState(state));
            }
        }
        let topics = self.dirty.take();
        let visible = self.visible;
        let changed = std::mem::take(&mut self.sessions_changed) || visible && topics.contains(Queries::SESSIONS);
        if self.client.auth() == Auth::SignedIn && !topics.contains(Queries::SIGNED_OUT)
            && self.session_refresh.poll(Instant::now(), changed)
        {
            self.refresh_sessions(publish);
        }
        if visible && self.client.auth() == Auth::SignedIn && topics != Queries::default() {
            let mut signed_out = false;
            events::refetch(&mut self.client, topics.without(Queries::SESSIONS), &mut |update| {
                let changed = self.refresh.changed(&update);
                match &update {
                    Update::Nodes(Ok(rows)) if changed => {
                        self.views.remember(View::Machines(rows.clone()));
                        self.snapshot_at.get_or_insert_with(Instant::now);
                    }
                    Update::Projects(Ok(rows)) if changed => {
                        self.views.remember(View::Recent("local".into(), rows.clone()));
                        self.snapshot_at.get_or_insert_with(Instant::now);
                    }
                    Update::Status(Ok(status)) if status.authenticated => {
                        self.account.clone_from(&status.email)
                    }
                    Update::SignedOut => signed_out = true,
                    _ => {}
                }
                if changed {
                    publish(Message::Refresh(update));
                }
            });
            if signed_out {
                self.signed_out();
            }
            if !signed_out && topics.contains(Queries::CHECKOUT) { publish(Message::CheckoutDirty); }
            if !signed_out {
                if let Some(page) = self.system_page.clone() { self.read_page(page, Some(topics), publish); }
            }
        }
        let now = Instant::now();
        if self.prompt_due().is_some_and(|due| due <= now) {
            self.retry_deferred_prompts(now, publish);
        }
        self.check_move(now, publish);
        if self.snapshot_at.is_some_and(|due| due <= now) {
            self.snapshot_at = None;
            let sessions = self.refresh.sessions.as_deref().unwrap_or(&self.snapshot_sessions);
            match self.client.write_snapshot(now, sessions, &self.chats, &self.views) {
                Ok(next) => self.snapshot_at = next,
                Err(_) => publish(Message::Error(ErrorKind::Storage.into())),
            }
        }
        if self.notice_at.is_some_and(|due| due <= now) {
            let ms = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            self.notice_at = self
                .notifications
                .observe(self.refresh.sessions.iter().flatten().chain(&self.notice_rows), ms, &mut |row, kind| {
                    publish(Message::Notice(
                        ChatKey::from_row(row),
                        kind,
                    ));
                })
                .map(|next| now + Duration::from_millis(next.saturating_sub(ms) as u64));
        }
    }
}

fn prompt_deferred(error: &Error) -> bool {
    matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(502..=504))
}

fn confirmed_rejection(kind: &ErrorKind) -> bool {
    matches!(kind, ErrorKind::Status(400..=499) | ErrorKind::GitMergeConflict)
}

fn mutation_confirmed(result: &Result<Vec<SystemData>, Error>) -> bool {
    match result {
        Err(error) => confirmed_rejection(&error.kind),
        Ok(rows) => rows.iter().all(|row| match row {
            SystemData::WorktreesChanged(_, Err(error)) | SystemData::Project(_, Err(error), _) => confirmed_rejection(&error.kind),
            _ => true,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn selected_terminal_reconnect_queues_a_fresh_attach() {
        use crate::terminal_live::{LiveTerminal, Request};
        use app_core::store::Store;
        use app_ui::{Route, shell::Shell};

        let (commands, inbox) = mpsc::sync_channel(2);
        let net = NetWorker {
            commands,
            messages: mpsc::channel().1,
            worker: thread::current(),
            chat_worker: thread::current(),
            activity: Arc::new(Activity {
                revision: AtomicU64::new(1),
                events: Mutex::new(None),
                chat: Mutex::default(),
                signed_out: AtomicBool::new(false),
            }),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let row = SessionRow { id: "terminal".into(), node_id: "local".into(), transport: "terminal".into(), reachable: true, ..Default::default() };
        let key = ChatKey::from_row(&row);
        let store = Store { auth: Auth::SignedIn, sessions: vec![row], ..Default::default() };
        let mut shell = Shell::new(Route::Session { machine: key.node.clone(), id: key.session.clone(), filters: Default::default() });
        let mut terminal = LiveTerminal::new(Arc::new(|| {}));
        let attach = || match inbox.try_recv().unwrap() {
            Command::Terminal(tag, Request::Attach(target), _) => { assert_eq!(target, key); tag }
            _ => panic!("expected a terminal attach"),
        };
        terminal.sync(&store, &mut shell, &net);
        let first = attach();
        terminal.sync(&store, &mut shell, &net);
        assert!(inbox.try_recv().is_err());
        shell.terminal.request_reconnect();
        terminal.sync(&store, &mut shell, &net);
        assert!(attach() > first);
        terminal.sync(&store, &mut shell, &net);
        assert!(inbox.try_recv().is_err());
    }

    const TRACE: &str = "0123456789abcdef0123456789abcdef";

    fn incoming(server: &TcpListener, path: &str) -> (TcpStream, Option<String>, String) {
        incoming_method(server, path, None)
    }

    fn incoming_method(server: &TcpListener, path: &str, method: Option<&str>) -> (TcpStream, Option<String>, String) {
        let (wire, request, key, body) = read_incoming(server);
        if let Some(method) = method {
            assert_eq!(request.split_whitespace().next(), Some(method));
        }
        assert_eq!(request.split_whitespace().nth(1), Some(path));
        (wire, key, body)
    }

    fn read_incoming(server: &TcpListener) -> (TcpStream, String, Option<String>, String) {
        let (mut wire, _) = server.accept().unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(&mut wire);
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut line = String::new();
        let mut length = 0;
        let mut key = None;
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
                if name.eq_ignore_ascii_case("idempotency-key") {
                    key = Some(value.trim().to_owned());
                }
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (wire, request, key, String::from_utf8(body).unwrap())
    }

    /// The next prompt the app posts, accepted, with its key and body. Its reads find nothing.
    fn prompt_received(server: &TcpListener) -> (String, String) {
        loop {
            let (wire, request, key, body) = read_incoming(server);
            if request.starts_with("POST /api/sessions/chat/conversation/prompt?node=desk ") {
                answer(wire, "200 OK", "{}");
                return (key.unwrap(), body);
            }
            answer(wire, "404 Not Found", "");
        }
    }

    fn answer(mut wire: TcpStream, status: &str, body: &str) {
        write!(wire, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nX-Agentpack-Trace: {TRACE}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }

    #[test]
    fn connection_return_checks_the_login_at_the_gateway() {
        use app_core::readers::system_panes::McpLoginState;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            for status in ["pending", "connected"] {
                let (wire, _, _) = incoming(&server, "/api/mcp/logins/fixture-login");
                answer(wire, "200 OK", &format!(r#"{{"status":"{status}"}}"#));
            }
        });
        let route = app_ui::parse("/agents/crew/fixture?oauth_login=fixture-login").unwrap();
        let id = route.connection_return().unwrap();
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        for expected in [McpLoginState::Pending, McpLoginState::Connected] {
            let data = SystemRequest::ConnectionStatus(id.into()).run(&mut client).unwrap();
            assert!(matches!(data.as_slice(), [SystemData::ConnectionStatus(login, Ok(actual))]
                if login.as_ref() == id && *actual == expected));
        }
        worker.join().unwrap();
    }

    #[test]
    fn older_helpers_keep_supported_settings_and_machine_reads() {
        use system_data::{collect, Data, Page};
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            for (path, status, body) in [
                ("/api/identity", "200 OK", r#"{"node":{"id":"desk","version":"1"}}"#),
                ("/api/settings", "200 OK", r#"{"can_manage":true,"sharing_enabled":true}"#),
                ("/api/machine", "404 Not Found", "{}"),
                ("/api/agents/defaults", "404 Not Found", "{}"),
                ("/api/agents/shared", "404 Not Found", "{}"),
                ("/api/git-identities", "404 Not Found", "{}"),
                ("/api/mcp/credentials", "200 OK", r#"{"credentials":[]}"#),
                ("/api/packages/global", "404 Not Found", "{}"),
                ("/api/logs/issues?status=open", "404 Not Found", "{}"),
                ("/api/identity", "200 OK", r#"{"node":{"id":"desk","version":"1"}}"#),
                ("/api/library/replication/peers", "200 OK", r#"{"peers":[{"node":"peer","mesh":true}]}"#),
                ("/api/settings", "200 OK", r#"{"can_manage":true}"#),
                ("/api/library/replication/removed-peers", "404 Not Found", "{}"),
                ("/api/nodes", "200 OK", r#"[{"id":"peer","online":true,"version":"2"}]"#),
                ("/api/version/latest", "404 Not Found", "{}"),
                ("/api/topology", "404 Not Found", "{}"),
                ("/api/machine?node=peer", "404 Not Found", "{}"),
                ("/api/node/update?node=peer", "404 Not Found", "{}"),
                ("/api/worktrees?node=peer", "200 OK", r#"{"git":true,"worktrees":[]}"#),
                ("/api/worktrees/settings?node=peer", "404 Not Found", "{}"),
                ("/api/identity", "200 OK", r#"{"node":{"id":"desk","version":"1"}}"#),
                ("/api/library/replication/peers", "200 OK", r#"{"peers":[{"node":"peer","mesh":true}]}"#),
                ("/api/settings", "200 OK", r#"{"can_manage":true,"sharing_enabled":true}"#),
                ("/api/library/replication/removed-peers", "200 OK", r#"[{"id":"removed"},{"id":"offline-removed"}]"#),
                ("/api/nodes", "200 OK", r#"[{"id":"peer","online":true},{"id":"removed","online":true}]"#),
                ("/api/version/latest", "404 Not Found", "{}"),
                ("/api/nodes?discover=1", "200 OK", r#"[{"id":"removed","online":true},{"id":"new","online":true}]"#),
            ] {
                answer(incoming(&server, path).0, status, body);
            }
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = collect(&mut client, &Page::Settings).unwrap();
        assert!(matches!(data.as_slice(), [
            Data::Settings(Some(_), Some(network)), Data::Defaults(Err(_)), Data::SharedAgents(Err(_)), Data::Git(Err(error)), Data::Connections(Ok(_)), Data::Globals(_), Data::Problems(..),
        ] if network.sharing && error.kind == ErrorKind::NeedsUpdate));
        let data = collect(&mut client, &Page::Machine("peer".into())).unwrap();
        let [Data::Machines(rows)] = data.as_slice() else { panic!("missing machine rows") };
        assert!(rows[0].needs_update && rows[1].needs_update);
        assert_eq!(rows[1].detail.as_ref().unwrap().agentpack.as_deref(), Some("2"));
        assert!(rows[1].maintenance.update.is_none());
        assert!(rows[1].maintenance.worktrees.is_some());
        assert!(rows[1].can_manage && rows[1].enrolled && !rows[1].can_add);
        let data = collect(&mut client, &Page::Machines).unwrap();
        let [Data::Machines(rows)] = data.as_slice() else { panic!("missing machine rows") };
        let [local, peer, discovered] = rows.as_slice() else { panic!("unexpected machine rows") };
        assert!(!local.needs_update && !local.can_add);
        assert!(peer.enrolled && !peer.can_add);
        assert_eq!(discovered.gateway.id.as_ref(), "new");
        assert!(!discovered.member && discovered.can_add);
        worker.join().unwrap();
    }

    #[test]
    fn failed_local_items_read_is_not_a_failed_update() {
        use app_core::readers::project::{Target, artifacts::{ArtifactAction, ArtifactReply}};
        use app_ui::shell::project::{Action, Reply};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let inventory = "/api/projects/artifacts?directory=%2Ffixture&node=peer";
            answer(incoming(&server, inventory).0, "503 Service Unavailable", "{}");
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let target = Target { machine: "peer".into(), directory: "/fixture".into() };
        let reply = SystemRequest::Project(target, Action::Artifact(ArtifactAction::List))
            .run(&mut client)
            .unwrap();
        assert!(matches!(
            reply.as_slice(),
            [SystemData::Project(_, Ok(Reply::Artifact(ArtifactReply::ReadFailed)), _)]
        ));
        worker.join().unwrap();
    }

    #[test]
    fn project_save_keeps_its_acknowledgement_when_the_inventory_read_fails() {
        use app_core::readers::project::{Target, artifacts::{ArtifactAction, ArtifactReply, Selection}};
        use app_ui::shell::project::{Action, Reply};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let (wire, _, body) = incoming(&server, "/api/library/packages?node=peer");
            assert!(body.contains(r#""operation_id":"saved-once""#));
            answer(wire, "200 OK", "{}");
            let inventory = "/api/projects/artifacts?directory=%2Ffixture&node=peer";
            answer(incoming(&server, inventory).0, "503 Service Unavailable", "{}");
            answer(incoming(&server, inventory).0, "200 OK", "{}");
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let target = Target { machine: "peer".into(), directory: "/fixture".into() };
        let save = ArtifactAction::Save(Selection {
            items: vec![("skill:fixture".into(), "expected".into())], name: "Fixture".into(),
            saved: None, operation: Some("saved-once".into()),
        });
        let reply = SystemRequest::Project(target.clone(), Action::Artifact(save)).run(&mut client).unwrap();
        assert!(matches!(reply.as_slice(), [SystemData::Project(_, Ok(Reply::Artifact(ArtifactReply::RefreshFailed(error))), _)] if error.kind == ErrorKind::Status(503)));
        let reply = SystemRequest::Project(target, Action::Artifact(ArtifactAction::List)).run(&mut client).unwrap();
        assert!(matches!(reply.as_slice(), [SystemData::Project(_, Ok(Reply::Artifact(ArtifactReply::List(_))), _)]));
        worker.join().unwrap();
    }

    #[test]
    fn ambiguous_move_retry_checks_the_receipt_before_replaying_the_same_review() {
        use app_core::readers::project::{Target, artifacts::{ArtifactAction, ArtifactReply, Selection}};
        use app_ui::shell::project::{Action, Reply};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let extract = "/api/projects/artifacts/extract?node=peer";
            let inventory = "/api/projects/artifacts?directory=%2Ffixture&node=peer";
            let (wire, _, first) = incoming(&server, extract);
            assert!(first.contains(&format!(r#""operation_id":"{TRACE}""#)));
            assert!(first.contains(r#""preview_digest":"reviewed""#));
            answer(wire, "503 Service Unavailable", "{}");
            answer(incoming(&server, inventory).0, "503 Service Unavailable", "{}");
            answer(incoming(&server, inventory).0, "503 Service Unavailable", "{}");
            answer(incoming(&server, inventory).0, "200 OK", "{}");
            let (wire, _, retry) = incoming(&server, extract);
            assert_eq!(retry, first);
            answer(wire, "503 Service Unavailable", "{}");
            let receipt = format!(r#"{{"extracted":[{{"id":"{TRACE}","name":"Fixture"}}]}}"#);
            answer(incoming(&server, inventory).0, "200 OK", &receipt);
            answer(incoming(&server, inventory).0, "200 OK", &receipt);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let target = Target { machine: "peer".into(), directory: "/fixture".into() };
        let request = SystemRequest::Project(target, Action::Artifact(ArtifactAction::Move {
            selection: Selection { items: vec![("skill:fixture".into(), "expected".into())], name: "Fixture".into(),
                saved: None, operation: Some(TRACE.into()) },
            digest: "reviewed".into(),
        }));
        let retry = request.retry().unwrap();
        let repeat = retry.retry().unwrap();
        let reconcile = repeat.retry().unwrap();
        for attempt in [request, retry] {
            let reply = attempt.run(&mut client).unwrap();
            assert!(matches!(reply.as_slice(), [SystemData::Project(_, Err(error), _)] if error.kind == ErrorKind::Status(503)));
        }
        for attempt in [repeat, reconcile] {
            let reply = attempt.run(&mut client).unwrap();
            assert!(matches!(reply.as_slice(), [SystemData::Project(_, Ok(Reply::Artifact(ArtifactReply::List(rows))), _)]
                if rows.extracted.iter().any(|receipt| receipt.id.as_ref() == TRACE)));
        }
        worker.join().unwrap();
    }

    #[test]
    fn ambiguous_put_back_retry_reads_the_exact_outcome_before_resending() {
        use app_core::readers::project::{Target, artifacts::{ArtifactAction, ArtifactReply}};
        use app_ui::shell::project::{Action, Reply};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let path = "/api/projects/artifacts/put-back?node=peer";
            let (wire, _, preview) = incoming_method(&server, path, Some("POST"));
            let operation = preview.split_once(r#""operation_id":""#).unwrap().1.split('"').next().unwrap();
            assert_ne!(operation, TRACE);
            assert!(preview.contains(&format!(r#""receipt":"{TRACE}""#)));
            assert!(!preview.contains("preview_digest"));
            answer(wire, "200 OK", r#"{"preview_digest":"reviewed","paths":["SKILL.md"]}"#);

            let (wire, _, first) = incoming(&server, path);
            assert!(first.contains(&format!(r#""operation_id":"{operation}""#)));
            assert!(first.contains(r#""preview_digest":"reviewed""#));
            answer(wire, "503 Service Unavailable", "{}");

            let outcome = format!("/api/projects/artifacts/put-back?receipt={TRACE}&operation_id={operation}&preview_digest=reviewed&directory=%2Ffixture&node=peer");
            for _ in 0..2 {
                let (wire, _, body) = incoming_method(&server, &outcome, Some("GET"));
                assert!(body.is_empty());
                answer(wire, "503 Service Unavailable", "{}");
            }
            answer(incoming(&server, &outcome).0, "200 OK", r#"{"restored":false}"#);
            let (wire, _, repeated) = incoming(&server, path);
            assert_eq!(repeated, first);
            answer(wire, "503 Service Unavailable", "{}");
            let inventory = "/api/projects/artifacts?directory=%2Ffixture&node=peer";
            for _ in 0..2 {
                answer(incoming(&server, &outcome).0, "200 OK", r#"{"restored":true}"#);
                answer(incoming(&server, inventory).0, "200 OK", "{}");
            }
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let target = Target { machine: "peer".into(), directory: "/fixture".into() };
        let mut request = SystemRequest::Project(target, Action::Artifact(ArtifactAction::PutBack(TRACE.into())));
        assert!(request.prepare(&mut client, None).unwrap().is_none());
        let retry = request.retry().unwrap();
        let repeat = retry.retry().unwrap();
        let reconcile = repeat.retry().unwrap();
        for attempt in [request, retry] {
            let reply = attempt.run(&mut client).unwrap();
            assert!(matches!(reply.as_slice(), [SystemData::Project(_, Err(error), _)] if error.kind == ErrorKind::Status(503)));
        }
        for attempt in [repeat, reconcile] {
            let reply = attempt.run(&mut client).unwrap();
            assert!(matches!(reply.as_slice(), [SystemData::Project(_, Ok(Reply::Artifact(ArtifactReply::List(_))), _)]));
        }
        worker.join().unwrap();
    }

    #[test]
    fn ambiguous_mutation_retries_read_the_same_receipt_from_the_owner() {
        use app_core::readers::{machines::WorktreeAction, project::{Target, snapshots::{PackAction, SnapshotAction}}};
        use app_ui::{settings, shell::project::Action, system::MachineAction};

        let target = Target { machine: "peer".into(), directory: "/fixture".into() };
        for (request, post, get) in [
            (SystemRequest::Machine(MachineAction::Worktrees("peer".into(), WorktreeAction::Clean)),
                "/api/worktrees/clean?node=peer", "/api/mutation-outcome?kind=clean&node=peer"),
            (SystemRequest::Project(target.clone(), Action::Snapshot(SnapshotAction::MovePack {
                action: PackAction::Eject, key: "fixture".into(), digest: "reviewed".into(),
            })), "/api/projects/pack?node=peer", "/api/mutation-outcome?kind=pack&node=peer"),
            (SystemRequest::Project(target.clone(), Action::Snapshot(SnapshotAction::Resolve {
                pack: "fixture".into(), heads: vec!["left".into(), "right".into()],
                choices: [("field".into(), "right".into())].into_iter().collect(),
            })), "/api/library/agentpacks/fixture/resolve?node=peer", "/api/mutation-outcome?kind=resolve&node=peer"),
            (SystemRequest::Settings(settings::Action::SignOutEverywhere), "/api/logout-all", "/api/logout-all"),
        ] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
            let worker = thread::spawn(move || {
                let (wire, id, _) = incoming_method(&server, post, Some("POST"));
                assert!(app_core::intents::parse_id(id.as_deref().unwrap()).is_some());
                answer(wire, "503 Service Unavailable", "{}");
                let read = |status, response| {
                    let (wire, actual, body) = incoming_method(&server, get, Some("GET"));
                    assert_eq!(actual, id);
                    assert!(body.is_empty());
                    answer(wire, status, response);
                };
                if get == "/api/logout-all" { read("503 Service Unavailable", "{}"); }
                read("200 OK", r#"{"completed":false}"#);
                read("404 Not Found", "{}");
                if get == "/api/logout-all" { read("401 Unauthorized", "{}"); }
            });
            let mut client = Client::new(gateway, TokenStorage {
                save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            }).unwrap();
            let mut request = request;
            assert!(request.prepare(&mut client, None).unwrap().is_none());
            let retry = request.retry().unwrap();
            let older = retry.retry().unwrap();
            let older_without_session = (get == "/api/logout-all").then(|| older.retry().unwrap());
            for (attempt, expected) in [(request, ErrorKind::Status(503)), (retry, ErrorKind::OutcomeUnconfirmed), (older, ErrorKind::NeedsUpdate)] {
                let reply = attempt.run(&mut client);
                let error = match &reply {
                    Err(error) => error,
                    Ok(rows) => match rows.as_slice() {
                        [SystemData::WorktreesChanged(_, Err(error))] | [SystemData::Project(_, Err(error), _)] => error,
                        _ => panic!("the gateway did not confirm the mutation"),
                    },
                };
                assert_eq!(error.kind, expected);
                assert_eq!(error.trace.as_deref(), Some(TRACE));
            }
            if let Some(retry) = older_without_session {
                let result = retry.run(&mut client);
                assert!(matches!(result, Err(error) if error.kind == ErrorKind::NeedsUpdate));
            }
            assert_eq!(client.auth(), app_core::auth::Auth::SignedIn);
            worker.join().unwrap();
        }
    }

    #[test]
    fn ambiguous_worktree_removal_retry_reads_outcome_without_replaying_discard() {
        use app_core::readers::machines::WorktreeAction;
        use app_ui::system::MachineAction;

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let (wire, _, body) = incoming_method(&server, "/api/worktrees/remove?node=peer", Some("POST"));
            assert!(body.contains(r#""discard":true"#));
            answer(wire, "503 Service Unavailable", "{}");
            let outcome = "/api/worktrees/remove?path=%2Fwork%2Ftree&node=peer";
            answer(incoming_method(&server, outcome, Some("GET")).0, "503 Service Unavailable", "{}");
            answer(incoming_method(&server, outcome, Some("GET")).0, "200 OK", r#"{"removed":false}"#);
            answer(incoming_method(&server, outcome, Some("GET")).0, "200 OK", r#"{"removed":true}"#);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let action = WorktreeAction::Remove { path: "/work/tree".into(), discard: true };
        let request = SystemRequest::Machine(MachineAction::Worktrees("peer".into(), action));
        let retry = request.retry().unwrap();
        let repeated = retry.retry().unwrap();
        let result = request.run(&mut client).unwrap();
        assert!(matches!(result.as_slice(), [SystemData::WorktreesChanged(_, Err(error))] if error.kind == ErrorKind::Status(503)));
        let result = retry.run(&mut client).unwrap();
        assert!(matches!(result.as_slice(), [SystemData::WorktreesChanged(_, Err(error))] if error.kind == ErrorKind::WorktreeStillPresent));
        let SystemRequest::Machine(MachineAction::Worktrees(node, action)) = repeated else { panic!("expected a worktree read") };
        client.change_worktrees(&node, action).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn ambiguous_stop_reads_the_session_and_leaves_a_running_agent_alone() {
        use app_core::readers::session_actions::SessionChange;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let path = "/api/sessions/chat?node=peer";
            answer(incoming_method(&server, path, Some("GET")).0, "200 OK", r#"{"id":"chat","node_id":"peer","state":{"running":true}}"#);
            answer(incoming_method(&server, path, Some("GET")).0, "200 OK", r#"{"id":"chat","node_id":"peer","ended_at":"stopped","state":{"running":false}}"#);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let mut command = SessionCommand::new(&SessionRow { id: "chat".into(), node_id: "peer".into(), ..SessionRow::default() }, SessionChange::Stop);
        command.operation = TRACE.into();
        command.retry(&ErrorKind::Unreachable.into());
        assert!(matches!(client.session_action(&command), Err(error) if error.kind == ErrorKind::ReviewRequired));
        assert!(matches!(client.session_action(&command), Ok(ActionResult::Updated(Some(row))) if row.ended_at.is_some()));
        worker.join().unwrap();
    }

    #[test]
    fn crew_and_memory_removal_retry_only_checks_the_current_outcome() {
        use app_ui::settings::{Action, MemoryChange, PaneAction};
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            for (path, bytes) in [
                ("/api/crew/threads", r#"{"threads":[{"id":"thread"}]}"#),
                ("/api/crew/threads", r#"{"threads":[{"id":"thread","archived_at":"2026-01-01"}]}"#),
                ("/api/crew/agents", r#"{"agents":[{"id":"agent","retired_at":"2026-01-01"}]}"#),
                ("/api/crew/wakes", r#"{"wakes":[]}"#),
                ("/api/crew/memories", r#"{"memories":[{"id":"fact","status":"active"}]}"#),
                ("/api/crew/memories", r#"{"memories":[{"id":"fact","status":"forgotten"}]}"#),
            ] {
                answer(incoming_method(&server, path, Some("GET")).0, "200 OK", bytes);
            }
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let thread = SystemRequest::DeleteThread("thread".into());
        let run = |client: &mut Client, action: &SystemRequest| action.retry().unwrap().run(client).unwrap();
        assert!(matches!(run(&mut client, &thread).as_slice(), [SystemData::ThreadDeleted(_, Err(error))] if error.kind == ErrorKind::ReviewRequired));
        assert!(matches!(run(&mut client, &thread).as_slice(), [SystemData::ThreadDeleted(_, Ok(()))]));
        assert!(matches!(run(&mut client, &SystemRequest::RetireAgent("agent".into())).as_slice(), [SystemData::CrewRetired(_)]));
        assert!(matches!(run(&mut client, &SystemRequest::DeleteWake("wake".into(), 1)).as_slice(), [SystemData::WakeDeleted(_)]));
        let check_memory = || SystemRequest::Settings(Action::Pane(PaneAction::Memory("fact".into(), MemoryChange::CheckForgotten)));
        assert!(matches!(check_memory().run(&mut client).unwrap().as_slice(), [SystemData::MemoryChanged(_, Err(error))] if error.kind == ErrorKind::ReviewRequired));
        assert!(matches!(check_memory().run(&mut client).unwrap().as_slice(), [SystemData::MemoryChanged(_, Ok(()))]));
        worker.join().unwrap();
    }

    #[test]
    fn destructive_project_retry_checks_current_removals_and_refreshes_restore_preview() {
        use app_core::readers::project::{Target, packages::PackageAction, snapshots::{SnapshotAction, SnapshotReply}};
        use app_ui::shell::project::{Action, Reply};
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let project = "/api/projects?directory=%2Ffixture&view=selected&node=peer";
            answer(incoming_method(&server, project, Some("GET")).0, "200 OK", r#"[{"directory":"/fixture","packages":[{"module":"owner/tool"}]}]"#);
            answer(incoming_method(&server, project, Some("GET")).0, "200 OK", r#"[{"directory":"/fixture","packages":[]}]"#);
            let preview = "/api/library/agentpacks/p/revisions/r/restore-preview?directory=%2Ffixture&node=peer";
            answer(incoming_method(&server, preview, Some("GET")).0, "200 OK", r#"{"preview_digest":"new","checkout_matches":false,"remove":["new-work"]}"#);
            answer(incoming_method(&server, preview, Some("GET")).0, "200 OK", r#"{"preview_digest":"after","checkout_matches":true}"#);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let target = Target { machine: "peer".into(), directory: "/fixture".into() };
        let remove = SystemRequest::Project(target.clone(), Action::Package(PackageAction::Remove("owner/tool".into())));
        let check = remove.retry().unwrap();
        let second = check.retry().unwrap();
        assert!(matches!(check.run(&mut client).unwrap().as_slice(), [SystemData::Project(_, Err(error), _)] if error.kind == ErrorKind::ReviewRequired));
        assert!(matches!(second.run(&mut client).unwrap().as_slice(), [SystemData::Project(_, Ok(Reply::Package(_)), _)]));

        let restore = SystemRequest::Project(target.clone(), Action::Snapshot(SnapshotAction::Restore {
            pack: "p".into(), revision: "r".into(), digest: "old".into(),
        }));
        let SystemRequest::Project(_, Action::Snapshot(check)) = restore.retry().unwrap() else { panic!("expected a snapshot read") };
        assert!(matches!(client.project_snapshots(&target, check.clone()), Ok(SnapshotReply::Preview { diff, .. }) if diff.preview_digest.as_ref() == "new"));
        assert!(matches!(client.project_snapshots(&target, check), Ok(SnapshotReply::Restored)));
        worker.join().unwrap();
    }

    #[test]
    fn ambiguous_launch_retry_reads_the_assigned_session_before_any_post() {
        use app_core::readers::launch::Start;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let id = format!("session-{TRACE}");
        let input = Start { id: id.clone().into(), directory: "/fixture".into(), transport: "acp".into(), ..Start::default() };
        let worker = thread::spawn(move || {
            let session = format!("/api/sessions/{id}?node=peer");
            let row = format!(r#"{{"id":"{id}","transport":"acp","node_id":"peer"}}"#);
            answer(incoming(&server, &session).0, "503 Service Unavailable", "{}");
            answer(incoming(&server, &session).0, "200 OK", &row);
            answer(incoming(&server, &session).0, "404 Not Found", "{}");
            let (wire, _, body) = incoming(&server, "/api/sessions?node=peer");
            assert!(body.contains(&format!(r#""id":"{id}""#)));
            answer(wire, "200 OK", &row);
            answer(incoming(&server, &format!("/api/sessions/{id}")).0, "200 OK", &row);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        assert!(matches!(client.retry_start_session("peer", &input), Err(error) if error.kind == ErrorKind::Status(503)));
        for _ in 0..2 {
            assert_eq!(client.retry_start_session("peer", &input).unwrap().id, input.id);
        }
        assert_eq!(client.retry_start_session("local", &input).unwrap().node_id.as_ref(), "peer");
        worker.join().unwrap();
    }

    #[test]
    fn system_retry_keeps_the_failed_thread_and_expected_revision() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let (wire, _, first) = incoming(&server, "/api/crew/threads/thread-1");
            answer(wire, "503 Service Unavailable", "{}");
            let (wire, _, second) = incoming(&server, "/api/crew/threads/thread-1");
            assert_eq!(first, second);
            assert!(second.contains(r#""rev":7"#));
            answer(wire, "200 OK", r#"{"id":"thread-1","harness":"codex","rev":8}"#);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let first = SystemRequest::CrewHarness { thread: "thread-1".into(), rev: 7, harness: "codex" };
        let retry = first.retry().unwrap();
        assert_eq!(first.failure(), "Couldn't change coding agent");
        assert!(matches!(first.run(&mut client).unwrap().as_slice(), [SystemData::CrewHarness(_, "codex", Err(error))] if error.kind == ErrorKind::Status(503)));
        assert!(matches!(retry.run(&mut client).unwrap().as_slice(), [SystemData::CrewHarness(_, "codex", Ok(row))] if row.rev == 8));
        worker.join().unwrap();
    }

    #[test]
    fn linked_review_groups_changes_across_gateway_history_pages() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let latest = concat!(
                r#"{"seq":10,"kind":"prompt","payload":{"text":"Later turn"}}"#, "\n",
                r#"{"seq":11,"kind":"tool_call","payload":{"content":[{"type":"diff","path":"/work/a.rs","oldText":"","newText":"new"}]}}"#, "\n",
            );
            let (mut wire, _, _) = incoming_method(&server, "/api/sessions/chat/conversation?node=peer", Some("GET"));
            write!(wire, "HTTP/1.1 200 OK\r\nX-Agentpack-Truncated: true\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{latest}", latest.len()).unwrap();
            let ab = concat!(
                r#"{"seq":1,"kind":"prompt","payload":{"text":"Earlier turn"}}"#, "\n",
                r#"{"seq":2,"kind":"tool_call","payload":{"content":[{"type":"diff","path":"/work/a.rs","oldText":"","newText":"first"},{"type":"diff","path":"/work/linked.rs","oldText":"old","newText":"linked"}]}}"#, "\n",
            );
            answer(incoming_method(&server, "/api/sessions/chat/conversation?before=10&node=peer", Some("GET")).0, "200 OK", ab);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let details = client.conversation_details("peer", "chat", "/work", true).unwrap();
        let [file, linked] = details.files.as_slice() else { panic!("expected both files") };
        assert_eq!(linked.path.as_ref(), "/work/linked.rs");
        assert_eq!(file.lines.iter().map(|line| (line.turn, line.row)).collect::<Vec<_>>(), [(1, 2), (2, 11)]);
        worker.join().unwrap();
    }

    fn stream(server: &TcpListener) -> TcpStream {
        let (mut wire, _, _) = incoming(server, "/api/events");
        wire.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: ready\n\n").unwrap();
        wire
    }

    fn readers(server: &TcpListener, name: &str) {
        let sessions =
            format!(r#"[{{"id":"chat","node_id":"desk","transport":"acp","name":"{name}"}}]"#);
        for (path, body) in [
            ("/api/sessions?include_crew=1", sessions.as_str()),
            ("/api/crew/threads", r#"{"threads":[]}"#),
            ("/api/projects?view=summary", "[]"),
            (
                "/api/status",
                r#"{"authenticated":true,"email":"native-fixture@example.com"}"#,
            ),
            ("/api/nodes", "[]"),
            ("/api/limits?cached=1", r#"{"limits":[]}"#),
        ] {
            answer(incoming(server, path).0, "200 OK", body);
        }
    }

    #[test]
    fn equal_refetch_stays_off_the_window_queue() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            for name in ["Original", "Original", "Renamed"] {
                let (wire, _, _) = incoming(&server, "/api/sessions?include_crew=1");
                answer(wire, "200 OK", &format!(r#"{{"sessions":[{{"id":"chat","name":"{name}"}}],"crew":[]}}"#));
            }
        });
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let directory = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t"));
        let mut network = Network::new(client, &directory.join("refresh-cache"));
        let names = std::cell::RefCell::new(Vec::new());
        let publish = |message| {
            let Message::Refresh(Update::Sessions(Ok(mut rows))) = message else {
                panic!("expected a session refresh");
            };
            names.borrow_mut().push(rows.pop().unwrap().name);
        };
        for _ in 0..3 {
            network.refresh_sessions(&publish);
        }
        assert_eq!(names.into_inner(), [Box::<str>::from("Original"), "Renamed".into()]);
        worker.join().unwrap();
    }

    #[test]
    fn chat_worker_reports_an_unsupported_conversation_endpoint() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let peer = thread::spawn(move || {
            answer(incoming(&server, "/api/sessions/chat/conversation?node=desk").0, "404 Not Found", "");
        });
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let (wake, inbox) = mpsc::channel();
        let chat = ConversationWorker::start(&client, "desk", "chat", Arc::new(move || { let _ = wake.send(()); }), |_| {}, |_| ()).unwrap();
        inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        let error = chat.rows.try_recv().unwrap().err().unwrap();
        assert_eq!(error.kind, ErrorKind::NeedsUpdate);
        peer.join().unwrap();
    }

    #[test]
    fn ended_chat_does_not_reconnect_to_a_finite_fallback() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            answer(incoming(&server, "/api/sessions/chat/conversation?node=desk").0, "200 OK", "");
            answer(incoming(&server, "/api/events?session=chat&owner=desk&since=0").0,
                "200 OK", "event: conversation_fallback\ndata: {}\n\n");
            answer(incoming(&server, "/api/sessions/chat/conversation?stream=1&since=0&node=desk").0,
                "200 OK", "");
            server
        });
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        // The worker owns this sender until its thread ends.
        let (running, ended) = mpsc::channel::<()>();
        let (wake, inbox) = mpsc::channel();
        let _chat = ConversationWorker::start(&client, "desk", "chat", Arc::new(move || { let _ = wake.send(()); }), move |_| { let _ = &running; }, |_| ()).unwrap();
        inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        let server = worker.join().unwrap();
        assert_eq!(ended.recv_timeout(Duration::from_secs(1)), Err(mpsc::RecvTimeoutError::Disconnected),
            "the worker kept retrying the ended chat");
        server.set_nonblocking(true).unwrap();
        assert_eq!(server.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(inbox.try_recv().is_err());
    }

    #[test]
    fn chat_opened_during_reconnect_catches_up_and_follows_live() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let server = thread::spawn(move || {
            let history = "/api/sessions/chat/conversation?node=desk";
            answer(incoming(&server, history).0, "503 Service Unavailable", "");
            answer(incoming(&server, history).0, "200 OK", concat!(
                r#"{"seq":1,"kind":"prompt","payload":{"text":"Before reconnect"}}"#, "\n"
            ));
            drop(incoming(&server, "/api/events?session=chat&owner=desk&since=1").0);
            // The response advertises 4 MiB but withholds all but the first event: the client must not wait for the rest.
            let (mut probe, _, _) = incoming(&server, "/api/sessions/chat/conversation?since=1&node=desk");
            probe.write_all(concat!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nX-Agentpack-Truncated: true\r\nContent-Length: 4194304\r\n\r\n",
                r#"{"seq":60000,"kind":"prompt","payload":{"text":"Missed prompt"}}"#, "\n"
            ).as_bytes()).unwrap();
            answer(incoming(&server, history).0, "200 OK\r\nX-Agentpack-Truncated: true", concat!(
                r#"{"seq":60000,"kind":"prompt","payload":{"text":"Missed prompt"}}"#, "\n"
            ));
            let (mut wire, _, _) = incoming(&server, "/api/events?session=chat&owner=desk&since=60000");
            wire.write_all(concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "event: conversation\ndata: ",
                r#"{"seq":60001,"kind":"agent_message_chunk","payload":{"text":"After"}}"#, "\n\n",
                "event: conversation_gap\ndata: {}\n\n"
            ).as_bytes()).unwrap();
            // The owner came back: what the stream then repeats was already read whole.
            answer(incoming(&server, "/api/sessions/chat/conversation?since=60001&node=desk").0, "200 OK", concat!(
                r#"{"seq":60002,"kind":"agent_message_chunk","payload":{"text":" the"}}"#, "\n",
                r#"{"seq":60003,"kind":"agent_message_chunk","payload":{"text":" gap"}}"#, "\n"
            ));
            wire.write_all(concat!(
                "event: conversation\ndata: ", r#"{"seq":60002,"kind":"agent_message_chunk","payload":{"text":" the"}}"#, "\n\n",
                "event: conversation\ndata: ", r#"{"seq":60004,"kind":"agent_message_chunk","payload":{"text":", live"}}"#, "\n\n"
            ).as_bytes()).unwrap();
        });
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let (wake, inbox) = mpsc::channel();
        let chat = ConversationWorker::start(&client, "desk", "chat", Arc::new(move || { let _ = wake.send(()); }), |_| {}, |_| ()).unwrap();
        let mut rows: Vec<app_core::conversation::Row> = Vec::new();
        let mut shown = Vec::new();
        while rows.last().is_none_or(|row| row.text != "After the gap, live") {
            inbox.recv_timeout(Duration::from_secs(2)).unwrap();
            while let Ok(changes) = chat.rows.try_recv() {
                for change in changes.unwrap().changes.into_iter().flatten() {
                    if shown.len() == 1 {
                        assert!(matches!(change.patch, app_core::conversation::Patch::History { before: Some(60000), .. }));
                    }
                    change.apply(&mut rows);
                    shown.push(rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>().join("|"));
                }
            }
        }
        assert_eq!(shown, [
            "Before reconnect", "Missed prompt", "Missed prompt|After",
            "Missed prompt|After the gap", "Missed prompt|After the gap, live",
        ]);
        drop(chat);
        server.join().unwrap();
    }

    #[test]
    fn chat_recovers_saved_model_and_permissions_when_snapshot_read_is_interrupted() {
        use app_core::store::{ConfigKind, ConfigRole};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let host = thread::spawn(move || {
            let path = "/api/agent-snapshot?owner=desk&definition_root=%2Ffixture&harness=claude&mode=default&model_fallback=1&session=chat";
            answer(incoming(&server, path).0, "503 Service Unavailable", "{}");
            answer(incoming(&server, path).0, "200 OK", r#"{"config":{"configOptions":[
                {"id":"mode","type":"select","currentValue":"bypassPermissions","options":[{"value":"default","name":"Default"},{"value":"bypassPermissions","name":"Bypass Permissions"}]},
                {"id":"model","type":"select","currentValue":"opus","options":[{"value":"opus","name":"Opus"}]}
            ]}}"#);
        });
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let directory = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("chat-options-retry");
        let mut network = Network::new(client, &directory);
        let key = ChatKey { node: "desk".into(), session: "chat".into() };
        let target = app_core::readers::launch::StartOptions { directory: "/fixture".into(), harness: "claude".into(), mode: "default".into() };
        // No configuration event was replayed from the current page of history.
        network.command(Command::ChatOptions(1, key, target), &|message| {
            let Message::ChatOptions(1, options) = message else { panic!("expected chat options"); };
            assert_eq!(app_ui::chat::ChatConfig::model_name(&options), Some("Opus"));
            let mode = options.iter().find(|option| option.role == ConfigRole::Permissions).unwrap();
            let ConfigKind::Choice { selected, choices } = &mode.kind else { panic!("expected permission modes"); };
            assert_eq!(&*choices[*selected].id, "bypassPermissions");
        });
        host.join().unwrap();
    }

    #[test]
    fn composer_metadata_arrives_while_the_transcript_is_still_being_laid_out() {
        use app_core::conversation::{Patch, RowPreparation};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let host = thread::spawn(move || {
            let page = concat!(
                r#"{"seq":1,"kind":"agent_configuration","payload":{"configOptions":[{"id":"model","type":"select","currentValue":"sonnet","options":[{"value":"sonnet","name":"Sonnet"}]}]}}"#, "\n",
                r#"{"seq":2,"kind":"prompt","payload":{"text":"Read the fixture"}}"#, "\n",
                r#"{"seq":3,"kind":"usage_update","payload":{"used":190,"size":1000}}"#, "\n",
            );
            answer(incoming(&server, "/api/sessions/chat/conversation?node=desk").0, "200 OK", page);
            answer(incoming(&server, "/api/events?session=chat&owner=desk&since=3").0, "401 Unauthorized", "");
        });
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let (wake, inbox) = mpsc::channel();
        let (release, layout) = mpsc::channel();
        let worker = ConversationWorker::start(&client, "desk", "chat", Arc::new(move || { let _ = wake.send(()); }), |_| {}, move |request| {
            if let RowPreparation::Changed(Some(_)) = request { let _ = layout.recv_timeout(Duration::from_secs(3)); }
        }).unwrap();
        let next = || {
            inbox.recv_timeout(Duration::from_secs(2)).unwrap();
            worker.rows.try_recv().unwrap().unwrap().changes.into_iter().flatten().next()
        };
        assert!(matches!(next().unwrap().patch, Patch::Configuration(options) if app_ui::chat::ChatConfig::model_name(&options) == Some("Sonnet")));
        assert!(matches!(next().unwrap().patch, Patch::Context(context) if &*context.label == "19% context"));
        assert!(matches!(worker.rows.try_recv(), Err(mpsc::TryRecvError::Empty)));
        release.send(()).unwrap();
        assert!(next().is_none()); // The first row's layout is delivered separately.
        assert!(matches!(next().unwrap().patch, Patch::History { changes, .. } if changes.len() == 1));
        host.join().unwrap();
    }

    #[test]
    fn opening_empty_history_wakes_the_window_without_a_row() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let (ready, close) = mpsc::sync_channel(0);
        let server = thread::spawn(move || {
            answer(incoming(&server, "/api/sessions/chat/conversation?node=desk").0, "200 OK", "");
            let (mut wire, _, _) = incoming(&server, "/api/events?session=chat&owner=desk&since=0");
            wire.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: ready\n\n").unwrap();
            close.recv_timeout(Duration::from_secs(2)).unwrap();
        });
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let (wake, inbox) = mpsc::channel();
        let worker = ConversationWorker::start(&client, "desk", "chat", Arc::new(move || { let _ = wake.send(()); }), |_| {}, |_| ()).unwrap();
        inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        let opened = worker.rows.try_recv().unwrap().unwrap().changes.into_iter().flatten().next().unwrap().patch;
        assert!(matches!(opened, app_core::conversation::Patch::History { changes, before: None } if changes.is_empty()));
        assert!(matches!(worker.rows.try_recv(), Err(mpsc::TryRecvError::Empty)));
        ready.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn lifecycle_contract_routes_body_and_reuses_restart_operation() {
        use app_core::readers::session_actions::SessionChange;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let row = SessionRow { node_id: "peer".into(), id: "chat".into(), ..SessionRow::default() };
        let mut restart = SessionCommand::new(&row, SessionChange::Restart);
        restart.prepare().unwrap();
        let operation = restart.operation.clone();
        let server = thread::spawn(move || {
            for status in ["503 Fixture retry", "200 OK"] {
                if status == "200 OK" {
                    let (wire, _, body) = incoming_method(&server, "/api/sessions/chat?node=peer", Some("GET"));
                    assert!(body.is_empty());
                    answer(wire, "200 OK", r#"{"id":"chat","node_id":"peer","reachable":true,"transport":"acp","state":{"running":true}}"#);
                }
                let (wire, key, body) = incoming(&server, "/api/sessions/chat/restart?node=peer");
                assert_eq!(key.as_deref(), Some(operation.as_ref()));
                assert_eq!(body, format!(r#"{{"operation_id":"{operation}"}}"#));
                answer(wire, status, "{}");
            }
            let (wire, _, body) = incoming(&server, "/api/sessions/chat?node=peer");
            assert_eq!(body, r#"{"name":"New chat"}"#);
            answer(wire, "200 OK", r#"{"id":"chat","node_id":"peer","name":"New chat"}"#);
            let (wire, _, body) = incoming(&server, "/api/sessions/chat/fork?node=peer");
            let fork = body.strip_prefix(r#"{"id":""#).and_then(|value| value.strip_suffix(r#""}"#)).unwrap();
            assert!(fork.starts_with("session-") && fork.len() == 40);
            answer(wire, "200 OK", &format!(r#"{{"id":"{fork}","node_id":"peer"}}"#));
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let error = match client.session_action(&restart) { Err(error) => error, _ => panic!("expected restart failure") };
        assert_eq!(error.trace.as_deref(), Some(TRACE));
        restart.retry(&error);
        assert!(matches!(client.session_action(&restart), Ok(ActionResult::Updated(None))));
        let mut rename = SessionCommand::new(&row, SessionChange::Rename("New chat".into()));
        rename.prepare().unwrap();
        assert!(matches!(client.session_action(&rename), Ok(ActionResult::Updated(Some(row))) if row.name.as_ref() == "New chat"));
        let mut fork = SessionCommand::new(&row, SessionChange::Fork);
        fork.prepare().unwrap();
        assert!(matches!(client.session_action(&fork), Ok(ActionResult::Forked(row)) if row.node_id.as_ref() == "peer"));
        server.join().unwrap();
    }

    #[test]
    fn chat_file_uses_the_owning_gateway_and_decodes_lines() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let fake = thread::spawn(move || {
            let (wire, _, _) = incoming(&server, "/api/sessions/chat/conversation/file?path=%2Ftmp%2Fresults%20today%25.txt&node=desk");
            answer(wire, "200 OK", "fixture one\r\nfixture two\n");
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let file = TextFile::new(client.conversation_file("desk", "chat", "/tmp/results today%.txt").unwrap());
        assert_eq!(file.lines.iter().map(|line| &file.text[line.clone()]).collect::<Vec<_>>(), ["fixture one", "fixture two"]);
        assert_eq!(client.conversation_file("desk", "chat", "/tmp/../private.md").unwrap_err().kind, ErrorKind::InvalidResponse);
        fake.join().unwrap();
    }

    #[test]
    fn visibility_click_survives_a_restart_and_reuses_the_same_key() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = || Client::new(gateway.clone(), TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let directory = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("visibility-replay");
        let account: Box<str> = "native-fixture@example.com".into();
        let worker = thread::spawn(move || {
            let path = "/api/sessions/chat?node=desk";
            let (wire, key, body) = incoming_method(&server, path, Some("PATCH"));
            let key = key.expect("visibility patch must carry its durable key");
            assert_eq!(body, r#"{"closed":true}"#);
            answer(wire, "503 Service Unavailable", "{}");
            let (wire, replay_key, replay_body) = incoming_method(&server, path, Some("PATCH"));
            assert_eq!(replay_key.as_deref(), Some(key.as_str()));
            assert_eq!(replay_body, body);
            answer(wire, "200 OK", &body);
        });
        let mut network = Network::new(client(), &directory);
        network.bootstrap(Some(account.clone()), &|_| {});
        network.command(Command::Visibility(app_ui::shell::visibility::Change {
            node: "desk".into(), session: "chat".into(), closed: true,
        }), &|message| assert!(matches!(message, Message::Visibility(_, Err(_)))));
        assert_eq!(network.queue.as_ref().unwrap().pending().len(), 1);
        drop(network);
        let mut restarted = Network::new(client(), &directory);
        restarted.bootstrap(Some(account), &|_| panic!("visibility replay was unsuccessful"));
        assert!(restarted.queue.as_ref().unwrap().pending().is_empty());
        worker.join().unwrap();
    }

    #[test]
    fn restart_checks_the_git_receipt_and_replays_the_setting() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = || Client::new(gateway.clone(), TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let directory = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("git-receipt-replay");
        let account: Box<str> = "native-fixture@example.com".into();
        let worker = thread::spawn(move || {
            let (wire, key, body) = incoming_method(&server, "/api/sessions/chat/git/commit?node=desk", Some("POST"));
            assert!(key.is_some());
            assert_eq!(body, r#"{"message":"fixture"}"#);
            answer(wire, "503 Service Unavailable", "{}");
            let settings_path = "/api/settings/sharing";
            let (wire, setting_key, setting) = incoming_method(&server, settings_path, Some("POST"));
            assert!(setting_key.is_some());
            assert_eq!(setting, r#"{"enabled":true}"#);
            answer(wire, "503 Service Unavailable", "{}");
            let (wire, replay_key, body) = incoming_method(&server, "/api/mutation-outcome?kind=git-commit&node=desk", Some("GET"));
            assert_eq!(replay_key, key);
            assert!(body.is_empty());
            answer(wire, "200 OK", r#"{"completed":true}"#);
            let (wire, key, replayed) = incoming_method(&server, settings_path, Some("POST"));
            assert_eq!(key, setting_key);
            assert_eq!(replayed, setting);
            answer(wire, "200 OK", "{}");
        });
        let mut network = Network::new(client(), &directory);
        network.bootstrap(Some(account.clone()), &|_| {});
        network.command(Command::GitChange(Checkout {
            node: "desk".into(), session: "chat".into(), directory: "/fixture".into(),
        }, GitAction::Commit("fixture".into())), &|message| assert!(matches!(message, Message::GitChanged(_, _, Err(_)))));
        network.command(Command::System(SystemRequest::Settings(app_ui::settings::Action::Sharing(true))),
            &|message| assert!(matches!(message, Message::SystemAction(Err(_), _, _))));
        assert_eq!(network.queue.as_ref().unwrap().pending().len(), 2);
        drop(network);
        let mut restarted = Network::new(client(), &directory);
        restarted.bootstrap(Some(account), &|_| panic!("the known receipt should clear quietly"));
        assert!(restarted.queue.as_ref().unwrap().pending().is_empty());
        worker.join().unwrap();
    }

    #[test]
    fn settings_events_fetch_only_the_open_vault_reader() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let worker = thread::spawn(move || {
            let (wire, _, _) = incoming_method(&server, "/api/git-identities", Some("GET"));
            answer(wire, "200 OK", r#"{"identities":[]}"#);
        });
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let unrelated = system_data::refresh_open(&mut client, &SystemPage::Usage, Queries::GIT).unwrap();
        assert!(unrelated.is_empty());
        let changed = system_data::refresh_open(&mut client, &SystemPage::Settings, Queries::GIT).unwrap();
        assert!(matches!(changed.as_slice(), [SystemData::Git(_)]));
        worker.join().unwrap();
    }

    #[test]
    fn a_stalled_recovered_start_keeps_the_network_worker_available() {
        use app_core::readers::launch::Start;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("stalled-start");
        let account = "native-fixture@example.com";
        let mut input = Start { transport: "acp".into(), ..Start::default() };
        input.assign_id().unwrap();
        Queue::open(&data).unwrap().enqueue_start(&client, account, "offline", &input).unwrap();
        let detail = format!("/api/sessions/{}?node=offline", input.id);
        let (start_tx, start_rx) = mpsc::sync_channel(1);
        let server = thread::spawn(move || loop {
            let (wire, request, _, _) = read_incoming(&server);
            match request.split_whitespace().nth(1).unwrap() {
                "/api/events" => answer(wire, "404 Not Found", ""),
                path if path == detail => start_tx.send(wire).unwrap(),
                "/api/sessions?history=1" => {
                    answer(wire, "200 OK", r#"{"sessions":[]}"#);
                    break;
                }
                path => panic!("unexpected request {path}"),
            }
        });
        let worker = NetWorker::start(client, data, Arc::new(|| {}), Some(account.into())).unwrap();
        let stalled = start_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(worker.command(Command::History(None)));
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match worker.messages.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Message::History(Ok(history))) => { assert!(history.sessions.is_empty()); break; }
                Ok(_) => continue,
                Err(error) => panic!("history waited for the unrelated recovered start: {error}"),
            }
        }
        answer(stalled, "503 Service Unavailable", "");
        server.join().unwrap();
    }

    #[test]
    fn chat_draws_while_model_settings_are_pending() {
        use pxui::{FrameIn, Node, Ui, UiDesc, ui::Size};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("foreground-chat");
        let mut page = String::new();
        for turn in 0..72 {
            use std::fmt::Write as _;
            let seq = 4 * turn + 1;
            writeln!(page, r#"{{"seq":{seq},"kind":"prompt","payload":{{"text":"Inspect build {turn}"}}}}"#).unwrap();
            writeln!(page, r#"{{"seq":{},"kind":"tool_call","payload":{{"toolCallId":"tool-{turn}","title":"Run build","status":"completed","rawOutput":"{}"}}}}"#,
                seq + 1, "synthetic build output ".repeat(145)).unwrap();
            writeln!(page, r###"{{"seq":{},"kind":"agent_message_chunk","payload":{{"text":"## Build {turn}\n- **Passed** [details](/tmp/build.txt)\n\nKeep the output for review."}}}}"###, seq + 2).unwrap();
            writeln!(page, r#"{{"seq":{},"kind":"turn_end","payload":{{}}}}"#, seq + 3).unwrap();
        }
        assert!((250_000..270_000).contains(&page.len()), "fixture size {}", page.len());
        let (wires, requests) = mpsc::sync_channel(1);
        let server = thread::spawn(move || {
            wires.send(incoming(&server, "/api/status").0).unwrap();
            answer(incoming(&server, "/api/sessions/old/conversation?node=desk").0, "200 OK", "");
            let (mut old, _, _) = incoming(&server, "/api/events?session=old&owner=desk&since=0");
            old.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: ready\n\n").unwrap();
            wires.send(old).unwrap();
            let mut superseded = Vec::new();
            // Hold the global event stream open too, so no unrelated refreshes enter this fixture.
            loop {
                let (wire, request, _, _) = read_incoming(&server);
                if request.starts_with("GET /api/events ") {
                    superseded.push(wire);
                } else {
                    assert!(request.starts_with("GET /api/agent-snapshot?"), "unexpected request {request}");
                    wires.send(wire).unwrap();
                    break;
                }
            }
            loop {
                let (wire, request, _, _) = read_incoming(&server);
                if request.is_empty() { continue; }
                if request.starts_with("GET /api/events ") {
                    superseded.push(wire);
                    continue;
                }
                assert!(request.contains("/conversation?node=desk"), "unexpected request {request}");
                if request.contains("/chat-9/conversation?node=desk") {
                    answer(wire, "200 OK", &page);
                    break;
                }
                superseded.push(wire);
            }
        });
        let (wake, wakes) = mpsc::channel();
        let worker = NetWorker::start(client, data, Arc::new(move || { let _ = wake.send(()); }), None).unwrap();
        let stalled = requests.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut ui = Ui::new(&UiDesc::DEFAULT).unwrap();
        let text = ChatText::new(&mut ui).unwrap();
        text.set_width(600.0);
        // A saved token can open a restored chat before status verifies the account.
        let old_key = ChatKey { node: "desk".into(), session: "old".into() };
        worker.open_chat(10, Some(&old_key), Some(&text));
        let old_stream = requests.recv_timeout(Duration::from_secs(1)).unwrap();
        let old_chat = worker.take_chat().and_then(|(_, opened)| opened.ok());
        answer(stalled, "200 OK", r#"{"authenticated":true,"email":"native-fixture@example.com"}"#);
        let target = app_core::readers::launch::StartOptions {
            directory: "/fixture".into(), harness: "claude".into(), mode: "default".into(),
        };
        let latest = ChatKey { node: "desk".into(), session: "chat-9".into() };
        assert!(worker.command(Command::ChatOptions(9, latest, target)));
        let stalled_settings = requests.recv_timeout(Duration::from_secs(1)).unwrap();
        let started = Instant::now();
        for generation in 0..10 {
            let key = ChatKey { node: "desk".into(), session: format!("chat-{generation}").into() };
            worker.open_chat(generation, Some(&key), Some(&text));
        }
        let deadline = started + Duration::from_secs(1);
        let mut chat = loop {
            if let Some((9, opened)) = worker.take_chat() { break crate::runtime::ChatInbox::live(opened.unwrap()); }
            wakes.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("selected chat waited for model settings");
        };
        let mut rows = Vec::new();
        while rows.is_empty() {
            chat.drain(&mut ui, &mut rows, |_| {}).unwrap();
            if rows.is_empty() { wakes.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap(); }
        }
        let ready = started.elapsed();
        assert!(rows.iter().any(|row| row.text.contains("Build 71")));
        let mut view = app_ui::chat::LiveRows::default();
        let images = pxui::images::Images::default();
        let store = app_core::store::Store::default();
        view.prepare(&[], &rows, "");
        ui.frame(&FrameIn::new(900.0, 600.0), &mut |ui| {
            ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], &rows, &images, &store, None); });
        }).unwrap();
        eprintln!("chat rows ready {ready:?}, first frame {:?}", started.elapsed());
        answer(stalled_settings, "200 OK", "null");
        drop((old_stream, old_chat));
        server.join().unwrap();
    }

    #[test]
    fn new_chat_opens_before_the_network_worker_records_the_start() {
        use app_core::readers::launch::Start;
        use app_core::store::{LaunchStep, Store};
        use app_ui::{shell::Shell, Route, SessionQuery};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("immediate-start");
        let net = NetWorker::start(client, data, Arc::new(|| {}), None).unwrap();
        let status = incoming(&server, "/api/status").0;
        let home = Route::Sessions { filters: SessionQuery { new: true, ..Default::default() } };
        let mut shell = Shell::new(home.clone());
        let mut store = Store::default();
        let start = Start {
            directory: "/fixture".into(), harness: "claude".into(), transport: "acp".into(),
            first_message: "First prompt".into(), ..Start::default()
        };
        let mut pending = crate::launch::Starting::begin(&net, &mut shell, &mut store, "desk".into(), start).unwrap();
        let route = shell.route.clone();
        let id = pending.id().to_owned();
        assert_eq!(store.session("desk", &id).unwrap().launch_step, LaunchStep::Pending);
        assert!(pending.first.is_some());
        assert!(!pending.registered());
        drop(net);
        drop(status);
        drop(server);
        assert!(matches!(route, Route::Session { machine, id: selected, .. } if machine.as_ref() == "desk" && selected.as_ref() == id));

        shell.navigate(home.clone());
        pending.record(&mut shell);
        assert_eq!(shell.route, home);
        let mut row = store.session("desk", &id).unwrap().clone();
        row.launch_step = LaunchStep::Startup;
        pending.accept(row, &mut shell, &mut store);
        assert!(pending.registered());
    }

    #[test]
    fn restart_replays_the_first_prompt_and_attachment_with_the_original_start_id() {
        use app_core::readers::launch::{FirstImage, Start};
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = || Client::new(gateway.clone(), TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("start-replay");
        let account = "native-fixture@example.com";
        let mut input = Start {
            directory: "/fixture".into(), harness: "claude".into(), mode: "default".into(), transport: "acp".into(),
            first_message: "Recover with attachment".into(),
            first_images: vec![FirstImage { name: "note.txt".into(), data: Arc::new(b"abc".to_vec()) }],
            ..Start::default()
        };
        input.assign_id().unwrap();
        // Simulate exit after recording the start and before sending the request.
        Queue::open(&data).unwrap().enqueue_start(&client(), account, "desk", &input).unwrap();
        let id = input.id.clone();
        let worker = thread::spawn(move || {
            let detail = format!("/api/sessions/{id}?node=desk");
            answer(incoming_method(&server, &detail, Some("GET")).0, "404 Not Found", "");
            let (wire, key, body) = incoming(&server, "/api/sessions?node=desk");
            assert_eq!(key.as_deref(), id.strip_prefix("session-"));
            assert!(body.contains(&*id) && body.contains("Recover with attachment"));
            assert!(body.contains("note.txt") && body.contains("YWJj"));
            answer(wire, "503 Service Unavailable", "");
            // The first POST was recorded even though the app only saw a gateway error.
            let receipt = format!(r#"{{"id":"{id}","node_id":"desk","transport":"acp"}}"#);
            answer(incoming_method(&server, &detail, Some("GET")).0, "200 OK", &receipt);
        });
        let messages = std::cell::RefCell::new(Vec::new());
        let publish = |message| messages.borrow_mut().push(message);
        let recover = |net: &mut Network| {
            let (commands, inbox) = mpsc::sync_channel(1);
            net.recover_starts(&publish, &commands, &Arc::new(AtomicBool::new(false)));
            net.command(inbox.recv_timeout(Duration::from_secs(2)).unwrap(), &publish);
        };
        let mut net = Network::new(client(), &data);
        net.bootstrap(Some(account.into()), &publish);
        recover(&mut net);
        assert!(matches!(messages.take().as_slice(), [Message::StartRecovered(_, restored), Message::Started(id, Err(_))]
            if restored == &input && id == &input.id));
        assert_eq!(net.queue.as_ref().unwrap().pending().len(), 1);
        drop(net);
        let mut net = Network::new(client(), &data);
        net.bootstrap(Some(account.into()), &publish);
        recover(&mut net);
        assert!(matches!(messages.take().as_slice(), [Message::StartRecovered(..), Message::Started(id, Ok(row))]
            if id == &input.id && row.id == input.id));
        assert!(net.queue.as_ref().unwrap().pending().is_empty());
        worker.join().unwrap();
    }

    #[test]
    fn stop_goes_out_while_reads_of_the_chat_and_its_page_hang() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("beside");
        let (hung, hangs) = mpsc::channel();
        let (stopped, stops) = mpsc::channel();
        thread::spawn(move || {
            let mut held = Vec::new();
            loop {
                let (wire, request, _, body) = read_incoming(&server);
                if request.starts_with("POST ") {
                    answer(wire, "200 OK", "{}");
                    let _ = stopped.send((request, body));
                    break;
                } else if request.contains("/conversation") || request.contains("/api/usage") {
                    held.push(wire);
                    let _ = hung.send(());
                } else {
                    answer(wire, "404 Not Found", "");
                }
            }
            drop(held);
        });
        let net = NetWorker::start(client, data, Arc::new(|| {}), Some("native-fixture@example.com".into())).unwrap();
        let key = ChatKey { node: "desk".into(), session: "chat".into() };
        assert!(net.command(Command::ChatDetails(1, key.clone(), "/work".into(), false)));
        assert!(net.command(Command::System(SystemRequest::Read(Some(SystemPage::Usage)))));
        for _ in 0..2 { hangs.recv_timeout(Duration::from_secs(1)).expect("both reads are under way"); }
        let turn = "a".repeat(32);
        assert!(net.command(Command::Send { tag: 1, key, operation: Operation::Stop(Some(turn.clone().into())) }));
        let (request, body) = stops.recv_timeout(Duration::from_millis(500)).expect("Stop waited for a read");
        assert_eq!(request.trim_end(), format!("POST /api/sessions/chat/conversation/cancel?prepared_turn={turn}&node=desk HTTP/1.1"));
        assert!(body.is_empty());
    }

    #[test]
    fn offline_prompt_survives_restart_and_sends_once_when_the_peer_returns() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = || Client::new(gateway.clone(), TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("offline-prompt");
        let row = SessionRow { id: "chat".into(), node_id: "desk".into(), reachable: false, ..Default::default() };
        let account = "native-fixture@example.com";
        let mut net = Network::new(client(), &data);
        net.account = account.into();
        net.refresh.sessions = Some(vec![row.clone()]);
        let messages = std::cell::RefCell::new(Vec::new());
        let publish = |message| messages.borrow_mut().push(message);
        net.command(Command::Send {
            tag: 1,
            key: ChatKey::from_row(&row),
            operation: Operation::Prompt {
                text: "Send when online".into(),
                files: vec![app_core::images::Attachment::Bytes {
                    name: "note.txt".into(), contents: Arc::new(b"attached offline".to_vec()),
                }],
                steer: false,
                image_supported: None,
            },
        }, &publish);
        let recorded = messages.take();
        let [Message::IntentRecorded(1, id)] = recorded.as_slice() else { panic!("expected only a durable receipt") };
        let id = *id;
        drop(net);

        let worker = thread::spawn(move || {
            let blobs = "/api/sessions/chat/conversation/blobs?node=desk";
            answer(incoming(&server, blobs).0, "503 Service Unavailable", "");
            let (wire, _, bytes) = incoming(&server, blobs);
            assert_eq!(bytes, "attached offline");
            answer(wire, "200 OK", &format!(r#"{{"sha":"{}","mime":"text/plain"}}"#, "b".repeat(64)));
            let (wire, key, body) = incoming(&server, "/api/sessions/chat/conversation/prompt/images?node=desk");
            assert_eq!(app_core::intents::parse_id(&key.unwrap()), Some(id));
            assert!(body.contains("Send when online") && body.contains("note.txt"));
            answer(wire, "200 OK", "{}");
        });
        let mut net = Network::new(client(), &data);
        net.bootstrap(Some(account.into()), &publish);
        assert!(matches!(messages.take().as_slice(), [Message::RecoveredPrompt(prompt)]
            if prompt.id == id && prompt.files == [Box::<str>::from("note.txt")]));
        net.retry_deferred_prompts(net.prompt_due().unwrap(), &publish);
        assert!(net.prompt_due().is_none());
        assert!(matches!(messages.take().as_slice(), [Message::RecoveredResult(result, Ok(()))] if *result == id));
        assert!(net.queue.as_ref().unwrap().pending().is_empty());
        worker.join().unwrap();
    }

    #[test]
    fn quiet_gateway_prompt_expires_with_retry_and_leaves_no_timer() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        }).unwrap();
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("prompt-deadline");
        let mut net = Network::new(client, &data);
        net.account = "native-fixture@example.com".into();
        let worker = thread::spawn(move || {
            let path = "/api/sessions/chat/conversation/prompt?node=desk";
            let mut original = None;
            for status in ["503 Service Unavailable", "503 Service Unavailable", "200 OK"] {
                let (wire, key, body) = incoming(&server, path);
                assert!(key.is_some() && body.contains("Send this"));
                assert_eq!(original.get_or_insert(key.clone()), &key);
                answer(wire, status, "{}");
            }
        });
        let messages = std::cell::RefCell::new(Vec::new());
        let publish = |message| messages.borrow_mut().push(message);
        net.command(Command::Send {
            tag: 1,
            key: ChatKey { node: "desk".into(), session: "chat".into() },
            operation: Operation::Prompt {
                text: "Send this".into(), files: Vec::new(), steer: false, image_supported: None,
            },
        }, &publish);
        let recorded = messages.take();
        let [Message::IntentRecorded(1, id)] = recorded.as_slice() else { panic!("expected a durable receipt") };
        let next = net.prompt_due().unwrap();
        net.retry_deferred_prompts(next, &publish);
        assert!(net.prompt_due().unwrap() >= next + Duration::from_secs(1));
        assert!(messages.take().is_empty());

        let deadline = net.deferred_prompts[0].deadline;
        net.retry_deferred_prompts(deadline, &publish);
        assert!(matches!(messages.take().as_slice(), [Message::RecoveredResult(failed, Err(error))]
            if failed == id && error.kind == ErrorKind::Status(503)));
        assert!(net.prompt_due().is_none());
        assert_eq!(net.queue.as_ref().unwrap().pending()[0].id, *id);
        net.command(Command::Retry { tag: 1, id: *id }, &publish);
        assert!(matches!(messages.take().as_slice(), [Message::Intent { tag: 1, result: Ok(()), .. }]));
        assert!(net.prompt_due().is_none());
        worker.join().unwrap();
    }

    #[test]
    fn runtime_startup_recovers_and_clears_a_durable_prompt() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let storage = || TokenStorage { save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))) };
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("startup-replay");
        let account = "native-fixture@example.com";
        let mut client = Client::new(gateway.clone(), storage()).unwrap();
        let mut queue = Queue::open(&data).unwrap();
        let id = queue.enqueue_operation(&mut client, account, "desk", "chat", &Operation::Prompt {
            text: "Recover this prompt".into(), files: Vec::new(), steer: false, image_supported: None,
        }).unwrap();
        drop(queue);
        let worker = thread::spawn(move || {
            let status = r#"{"authenticated":true,"email":"native-fixture@example.com"}"#;
            answer(incoming(&server, "/api/status").0, "200 OK", status);
            let (wire, key, body) = incoming(&server, "/api/sessions/chat/conversation/prompt?node=desk");
            assert_eq!(app_core::intents::parse_id(&key.unwrap()), Some(id));
            assert!(body.contains("Recover this prompt"));
            answer(wire, "200 OK", "{}");
        });
        let client = Client::new(gateway, storage()).unwrap();
        let net = NetWorker::start(client, data.clone(), Arc::new(|| {}), None).unwrap();
        let next = || net.messages.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), Message::Refresh(Update::Status(Ok(_)))));
        assert!(matches!(next(), Message::RecoveredPrompt(prompt) if prompt.id == id && prompt.text.as_ref() == "Recover this prompt"));
        assert!(matches!(next(), Message::RecoveredResult(result, Ok(_)) if result == id));
        worker.join().unwrap();
        drop(net);
        // Joining the stopped worker is asynchronous, so its lock may still be held for a moment.
        let lock = std::fs::File::open(data.join("intents.lock")).unwrap();
        let until = Instant::now() + Duration::from_secs(1);
        while lock.try_lock().is_err() {
            assert!(Instant::now() < until, "network outbox lock not released");
            thread::sleep(Duration::from_millis(5));
        }
        drop(lock);
        assert!(Queue::open(&data).unwrap().pending().is_empty());
    }

    #[test]
    fn two_copies_on_one_data_folder_both_send() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let storage = TokenStorage { save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))) };
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("two-copies");
        let fake = thread::spawn(move || [prompt_received(&server), prompt_received(&server)]);
        let account = "native-fixture@example.com";
        let copies: Vec<_> = (0..2).map(|_| {
            let client = Client::new(gateway.clone(), storage).unwrap();
            NetWorker::start(client, data.clone(), Arc::new(|| {}), Some(account.into())).unwrap()
        }).collect();
        for (copy, net) in copies.iter().enumerate() {
            assert!(net.command(Command::Send {
                tag: copy as u64,
                key: ChatKey { node: "desk".into(), session: "chat".into() },
                operation: Operation::Prompt { text: format!("From copy {copy}").into(), files: Vec::new(), steer: false, image_supported: None },
            }));
        }
        for net in &copies {
            loop {
                match net.messages.recv_timeout(Duration::from_secs(2)).unwrap() {
                    Message::Intent { result, .. } => break result.unwrap(),
                    _ => {}
                }
            }
        }
        let sent = fake.join().unwrap();
        assert_ne!(sent[0].0, sent[1].0);
        for copy in 0..2 {
            assert!(sent.iter().any(|(_, body)| body.contains(&format!("From copy {copy}"))));
        }
    }

    #[test]
    fn a_message_says_why_it_cannot_be_kept_and_the_outbox_is_tried_again() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let storage = TokenStorage { save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))) };
        let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t")).join("blocked-outbox");
        let account = "native-fixture@example.com";
        let client = Client::new(gateway.clone(), storage).unwrap();
        let waiting = Queue::open(&data).unwrap().enqueue_prompt(&client, account, "desk", "chat", "Waited", false).unwrap();
        // A directory where the lock file belongs keeps the outbox from opening.
        std::fs::remove_file(data.join("intents.lock")).unwrap();
        std::fs::create_dir(data.join("intents.lock")).unwrap();
        let net = NetWorker::start(client, data.clone(), Arc::new(|| {}), Some(account.into())).unwrap();
        let send = |tag| assert!(net.command(Command::Send {
            tag,
            key: ChatKey { node: "desk".into(), session: "chat".into() },
            operation: Operation::Prompt { text: "Now".into(), files: Vec::new(), steer: false, image_supported: None },
        }));
        // Live-event state comes between them, the fake gateway offering none.
        let next = || loop {
            match net.messages.recv_timeout(Duration::from_secs(3)).unwrap() {
                Message::EventState(_) | Message::Error(_) => {}
                message => break message,
            }
        };
        send(1);
        let Message::Intent { id: None, result: Err(error), .. } = next() else { panic!("the send should fail") };
        assert_eq!(error.kind, ErrorKind::Outbox(std::io::ErrorKind::IsADirectory));
        assert_eq!(error.kind.outbox_reason(), Some("Couldn't save on this computer: a file of the app is in the way"));

        let fake = thread::spawn(move || {
            ["Waited", "Now"].map(|text| {
                let (key, body) = prompt_received(&server);
                assert!(body.contains(text));
                key
            })
        });
        std::fs::remove_dir(data.join("intents.lock")).unwrap();
        // Nothing asks for the retry: what waited is sent once the outbox opens.
        assert!(matches!(next(), Message::RecoveredPrompt(prompt) if prompt.id == waiting));
        assert!(matches!(next(), Message::RecoveredResult(id, Ok(())) if id == waiting));
        send(2);
        assert!(matches!(next(), Message::IntentRecorded(2, _)));
        assert!(matches!(next(), Message::Intent { result: Ok(()), .. }));
        assert_eq!(app_core::intents::parse_id(&fake.join().unwrap()[0]), Some(waiting));
    }

    #[test]
    fn runtime_worker_closes_hidden_stream_refetches_and_retries_with_the_original_key() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(
            &format!("http://{}", server.local_addr().unwrap()),
            "",
            "test",
        )
        .unwrap();
        let snapshot = app_core::snapshot::Cache::system(gateway.origin()).unwrap();
        let (closed, hidden) = mpsc::sync_channel(1);
        let server = thread::spawn(move || {
            answer(
                incoming(&server, "/api/status").0,
                "200 OK",
                r#"{"authenticated":true,"email":"native-fixture@example.com"}"#,
            );
            let mut first = stream(&server);
            readers(&server, "previous");
            assert_eq!(first.read(&mut [0]).unwrap(), 0);
            closed.send(()).unwrap();
            let mut resumed = stream(&server);
            readers(&server, "resumed");
            let (wire, key, file) =
                incoming(&server, "/api/sessions/chat/conversation/blobs?node=desk");
            assert!(key.is_none());
            assert_eq!(file, "%PDF-1.7 fixture");
            let sha = "b".repeat(64);
            answer(
                wire,
                "200 OK",
                &format!(r#"{{"sha":"{sha}","mime":"application/pdf"}}"#),
            );
            let (wire, key, file) =
                incoming(&server, "/api/sessions/chat/conversation/blobs?node=desk");
            assert!(key.is_none());
            assert_eq!(file, "clipboard\0fixture");
            let clipboard_sha = "c".repeat(64);
            answer(
                wire,
                "200 OK",
                &format!(r#"{{"sha":"{clipboard_sha}","mime":"text/plain"}}"#),
            );
            let path = "/api/sessions/chat/conversation/prompt/images?node=desk";
            let (wire, key, body) = incoming(&server, path);
            assert!(key.as_ref().is_some_and(|id| id.len() == 32));
            assert!(body.contains(&sha));
            assert!(body.contains(&clipboard_sha));
            assert!(body.contains(r#""name":"report.pdf""#));
            assert!(body.contains(r#""name":"clipboard.txt""#));
            assert!(body.contains(r#""steer":true"#));
            answer(wire, "500 Fixture error", "");
            let (wire, retried_key, retried_body) = incoming(&server, path);
            assert_eq!(retried_key, key);
            assert_eq!(retried_body, body);
            answer(wire, "200 OK", "{}");
            for (endpoint, fields) in [
                ("queue/queue-1/steer", &["{}"][..]),
                ("queue/queue-1", &["{}"][..]),
                (
                    "permission",
                    &[r#""request_id":"permission-1""#, r#""option_id":"allow-1""#][..],
                ),
                (
                    "elicitation",
                    &[r#""elicitation_id":"question-1""#, r#""value":"Yes""#][..],
                ),
                ("config", &[r#""key":"model""#, r#""value":"large""#][..]),
            ] {
                let (wire, key, body) = incoming(
                    &server,
                    &format!("/api/sessions/chat/conversation/{endpoint}?node=desk"),
                );
                assert!(key.is_some_and(|id| id.len() == 32));
                assert!(fields.iter().all(|field| body.contains(field)));
                answer(wire, "200 OK", "{}");
            }
            assert_eq!(resumed.read(&mut [0]).unwrap(), 0);
        });
        let data =
            PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t"))
                .join("s1.10");
        std::fs::create_dir_all(&data).unwrap();
        let file = data.join("report.pdf");
        std::fs::write(&file, "%PDF-1.7 fixture").unwrap();
        let client = Client::new(
            gateway,
            TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            },
        )
        .unwrap();
        let net = NetWorker::start(client, data, Arc::new(|| {}), None).unwrap();
        let next = || net.messages.recv_timeout(Duration::from_secs(5)).unwrap();
        let sessions = |name| loop {
            if let Message::Refresh(Update::Sessions(Ok(rows))) = next() {
                assert_eq!(&*rows[0].id, "chat");
                assert_eq!(&*rows[0].name, name);
                return;
            }
        };
        sessions("previous");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let data = snapshot.load().unwrap();
            if data
                .sessions
                .first()
                .is_some_and(|row| row.name.as_ref() == "previous")
            {
                break;
            }
            assert!(Instant::now() < deadline, "live snapshot wasn't written");
            thread::sleep(Duration::from_millis(10));
        }
        net.foreground(false);
        hidden.recv_timeout(Duration::from_secs(5)).unwrap();
        net.foreground(true);
        sessions("resumed");
        assert!(net.command(Command::Send {
            tag: 1,
            key: ChatKey {
                node: "desk".into(),
                session: "chat".into()
            },
            operation: Operation::Prompt {
                text: "".into(),
                files: vec![
                    file.to_str().unwrap().into(),
                    app_core::images::Attachment::Bytes {
                        name: "clipboard.txt".into(),
                        contents: Arc::new(b"clipboard\0fixture".to_vec()),
                    },
                ],
                steer: true,
                image_supported: Some(true)
            }
        }));
        let id = loop {
            if let Message::Intent {
                tag: 1,
                id: Some(id),
                result: Err(error),
            } = next()
            {
                assert_eq!(error.kind, ErrorKind::Status(500));
                assert_eq!(error.trace.as_deref(), Some(TRACE));
                break id;
            }
        };
        assert!(net.command(Command::Retry { tag: 1, id }));
        loop {
            if let Message::Intent {
                tag: 1,
                result: Ok(()),
                ..
            } = next()
            {
                break;
            }
        }
        for (i, operation) in [
            Operation::Queue {
                id: "queue-1".into(),
                send_now: true,
            },
            Operation::Queue {
                id: "queue-1".into(),
                send_now: false,
            },
            Operation::Permission {
                request_id: "permission-1".into(),
                option_id: "allow-1".into(),
            },
            Operation::Elicitation {
                request_id: "question-1".into(),
                value: "Yes".into(),
            },
            Operation::Configure {
                key: "model".into(),
                value: app_core::chat_config::Selection::Choice("large".into()),
            },
        ]
        .into_iter()
        .enumerate()
        {
            let tag = i as u64 + 2;
            assert!(net.command(Command::Send {
                tag,
                key: ChatKey {
                    node: "desk".into(),
                    session: "chat".into()
                },
                operation,
            }));
            loop {
                if let Message::Intent {
                    tag: received,
                    id,
                    result,
                } = next()
                {
                    assert_eq!(received, tag);
                    assert!(id.is_some());
                    result.unwrap();
                    break;
                }
            }
        }
        drop(net);
        server.join().unwrap();
    }
}
