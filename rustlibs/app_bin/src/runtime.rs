mod system_notices;

use crate::apple::notify;
use crate::chat_text::{ChatText, Layout};
use crate::image_worker::Images;
use crate::network::{ChatKey, Command, Message, NetWorker};
use crate::system_data::{Data as SystemData, Page as SystemPage, Request as SystemRequest};
use crate::terminal_live::LiveTerminal;
use app_core::auth::Auth;
use app_core::chat_controls::{Controls, Operation};
use app_core::client::{Error, ErrorKind};
#[cfg(feature = "counting")]
use app_core::conversation::RowReceiver;
use app_core::conversation::{ConversationWorker, MarkdownBand, Patch, Row, Wake};
use app_core::events::Update;
use app_core::intents::Id;
use app_core::notify::{Kind, SystemKind};
use app_core::readers::session_actions::{ActionResult, SessionChange, SessionCommand};
use app_core::snapshot::{CachedChat, View};
use app_core::store::{ConfigSetting, Store};
use app_ui::shell::Shell;
use app_ui::{crew, settings, Route};
use pxui::Ui;
use pxui_host::{Graphics, Platform, Window};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn wake_window(window: &Window) -> Wake {
    let waker = window.waker();
    Arc::new(move || waker.wake())
}

enum RowSource {
    Live(ConversationWorker<Option<Layout>>),
    #[cfg(feature = "counting")]
    Perf(RowReceiver<Option<Layout>>),
}

pub(super) const LOAD_FAILED: &str = "Couldn't load the chat";

pub(super) struct ChatInbox {
    source: RowSource,
    row_order_changed: bool,
    history_ready: bool,
    history_before: Option<Option<u64>>,
    caught_up: bool,
    pub controls: Controls,
    context: Option<app_core::conversation::ContextUse>,
    commands: Vec<app_core::conversation::Command>,
    commands_revision: u64,
    file_hints: Vec<Box<str>>,
    configuration: Vec<ConfigSetting>,
    sign_in: Option<app_core::store::Request>,
    move_step: Option<Box<str>>,
}

impl ChatInbox {
    pub(super) fn live(worker: ConversationWorker<Option<Layout>>) -> Self {
        Self {
            source: RowSource::Live(worker),
            row_order_changed: false,
            history_ready: false,
            history_before: None,
            caught_up: false,
            controls: Controls::default(),
            context: None,
            commands: Vec::new(),
            commands_revision: 0,
            file_hints: Vec::new(),
            configuration: Vec::new(),
            sign_in: None,
            move_step: None,
        }
    }

    #[cfg(feature = "counting")]
    pub fn performance(rows: RowReceiver<Option<Layout>>) -> Self {
        Self {
            source: RowSource::Perf(rows),
            row_order_changed: false,
            history_ready: true,
            history_before: None,
            caught_up: false,
            controls: Controls::default(),
            context: None,
            commands: Vec::new(),
            commands_revision: 0,
            file_hints: Vec::new(),
            configuration: Vec::new(),
            sign_in: None,
            move_step: None,
        }
    }

    pub(super) fn prewarm(&self, width: f32, markdown: MarkdownBand) -> bool { self.receiver().prewarm(width, markdown) }

    pub fn take_row_order_change(&mut self) -> bool {
        std::mem::take(&mut self.row_order_changed)
    }

    pub fn drain(
        &mut self,
        ui: &mut Ui,
        rows: &mut Vec<Row>,
        mut acknowledged: impl FnMut(Id),
    ) -> Result<usize, Error> {
        let mut count = 0;
        for _ in 0..app_core::conversation::ROW_BATCH {
            let Ok(message) = self.receiver().try_recv() else {
                break;
            };
            let delivery = message?;
            if let Some(layout) = delivery.prepared {
                layout.install(ui);
            }
            for change in delivery.changes.into_iter().flatten() {
                let changes = match change.patch {
                    Patch::History { changes, before } => {
                        rows.clear();
                        self.controls = Controls::default();
                        self.commands.clear();
                        self.commands_revision = self.commands_revision.wrapping_add(1);
                        self.file_hints.clear();
                        self.sign_in = None;
                        self.move_step = None;
                        self.caught_up |= self.history_ready;
                        self.history_before = Some(before);
                        self.row_order_changed = true;
                        self.history_ready = true;
                        changes
                    }
                    Patch::CaughtUp(changes) => {
                        self.caught_up = true;
                        changes
                    }
                    _ => {
                        count += 1;
                        if let Some(recycled) = self.take(change, rows, &mut acknowledged) { self.receiver().recycle(recycled); }
                        continue;
                    }
                };
                count += 1 + changes.len();
                for change in changes { self.take(change, rows, &mut acknowledged); }
            }
        }
        Ok(count)
    }

    fn receiver(&self) -> &app_core::conversation::RowReceiver<Option<Layout>> {
        match &self.source {
            RowSource::Live(worker) => &worker.rows,
            #[cfg(feature = "counting")]
            RowSource::Perf(rows) => rows,
        }
    }

    // Applies one change; the row it retires goes back to the worker.
    fn take(&mut self, mut change: app_core::conversation::RowsChanged, rows: &mut Vec<Row>, acknowledged: &mut dyn FnMut(Id)) -> Option<Row> {
        if let Patch::SignIn(request) = change.patch {
            self.sign_in = Some(request);
            return None;
        }
        if let Patch::Context(context) = change.patch {
            self.context = Some(context);
            return None;
        }
        if let Patch::Commands(commands) = change.patch {
            self.commands = commands;
            self.commands_revision = self.commands_revision.wrapping_add(1);
            return None;
        }
        if let Patch::Configuration(configuration) = change.patch {
            self.configuration = configuration;
            return None;
        }
        if let Patch::MoveStarted(step) = change.patch {
            self.move_step = Some(step);
            return None;
        }
        match &change.patch {
            Patch::Insert(row) | Patch::Update(row) => {
                if matches!(&change.patch, Patch::Update(_)) {
                    self.row_order_changed |= row_index_changed(rows, change.first, row);
                }
                note_file_hints(&mut self.file_hints, &mut self.commands_revision, row);
            }
            Patch::Tools(changes) | Patch::Controls(_, changes) => {
                for (index, row) in changes {
                    self.row_order_changed |= row_index_changed(rows, *index, row);
                    note_file_hints(&mut self.file_hints, &mut self.commands_revision, row);
                    if row.kind == app_core::conversation::Kind::Tool && row.subagent.is_empty() { self.sign_in = None; }
                }
            }
            _ => {}
        }
        match &mut change.patch {
            Patch::MoveEnded(_) => self.move_step = None,
            Patch::Insert(row) | Patch::Update(row)
                if row.subagent.is_empty()
                    && matches!(
                        row.kind,
                        app_core::conversation::Kind::Agent
                            | app_core::conversation::Kind::Tool
                    ) =>
            {
                self.sign_in = None;
            }
            Patch::Insert(row) if row.kind == app_core::conversation::Kind::User => {
                if let Some(id) = row.queue_id {
                    acknowledged(id);
                }
                if let Some(id) = &row.queue_key {
                    self.controls.queue.retain(|entry| entry.id != *id);
                }
            }
            Patch::Controls(controls, _) => {
                self.controls = std::mem::take(controls);
                for entry in &self.controls.queue {
                    if let Some(id) = app_core::intents::parse_id(&entry.id) {
                        acknowledged(id);
                    }
                }
            }
            _ => {}
        }
        change.apply(rows)
    }
}

fn row_index_changed(rows: &[Row], index: usize, row: &Row) -> bool {
    rows.get(index).is_some_and(|old| old.id != row.id || old.hidden != row.hidden || old.kind != row.kind || old.subagent != row.subagent)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Permission {
    Unknown,
    Requested,
    Granted,
    Denied,
    Unavailable,
}

enum Notice {
    Chat { key: ChatKey, title: Box<str>, kind: Kind },
    System(system_notices::SystemNotice),
}

impl Notice {
    fn suppressed(&self, focused: bool, selected: Option<&ChatKey>) -> bool {
        match self {
            Self::Chat { key, .. } => !app_core::conversation::valid_id(&key.node)
                || !app_core::conversation::valid_id(&key.session) || suppress_notice(key, focused, selected),
            Self::System(_) => focused,
        }
    }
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
        if notice.suppressed(focused, selected) {
            return;
        }
        match self.permission {
            Permission::Denied | Permission::Unavailable => return,
            Permission::Granted => {
                post(notice);
                return;
            }
            Permission::Unknown => {
                if !request() {
                    self.permission = Permission::Unavailable;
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
            if granted && !notice.suppressed(focused, selected) {
                post(notice);
            }
        }
    }
}

const LOCAL_NOTICES: [Kind; 2] = [Kind::NeedsYou, Kind::Finished];

fn local_notice_file(kind: Kind) -> &'static str {
    match kind {
        Kind::NeedsYou => "mute-needs-you",
        Kind::Finished => "mute-finished",
    }
}

const LAST_CHAT: &str = "last-chat";

fn read_last_chat(path: &Path) -> Option<(Box<str>, Box<str>)> {
    let saved = std::fs::read_to_string(path).ok()?;
    let (node, id) = saved.split_once('\n')?;
    Some((node.into(), id.into()))
}

/// A new shell takes the chat the last launch left; a chat opened since is written for the next one.
fn keep_last_chat(saved: &mut Option<(Box<str>, Box<str>)>, shell: &mut Shell, path: impl FnOnce() -> PathBuf) {
    if shell.last_chat.is_none() {
        shell.last_chat = saved.clone();
    } else if shell.last_chat != *saved {
        saved.clone_from(&shell.last_chat);
        if let Some((node, id)) = saved {
            let _ = std::fs::write(path(), format!("{node}\n{id}"));
        }
    }
}

fn save_switch(path: &Path, present: bool) -> std::io::Result<()> {
    if present {
        std::fs::write(path, [])
    } else {
        std::fs::remove_file(path).or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(error) }
        })
    }
}

fn notice_index(kind: Kind) -> usize {
    match kind {
        Kind::NeedsYou => 0,
        Kind::Finished => 1,
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg(any(test, target_os = "ios"))]
enum PushRegistration {
    #[default]
    Registering,
    Active,
    Failed,
}

#[cfg(any(test, target_os = "ios"))]
fn push_status(enabled: bool, supported: bool, permission: Permission, registration: PushRegistration) -> &'static str {
    match (enabled, supported, permission, registration) {
        (_, false, _, _) => "Push notifications are unavailable in this build",
        (false, _, _, _) => "Off on this device",
        (_, _, Permission::Denied, _) => "Allow notifications in iOS Settings",
        (_, _, Permission::Unavailable, _) => "Couldn't request notification permission",
        (_, _, Permission::Unknown, _) => "Notification permission is required",
        (_, _, Permission::Requested, _) => "Waiting for notification permission",
        (_, _, Permission::Granted, PushRegistration::Registering) => "Registering this device",
        (_, _, Permission::Granted, PushRegistration::Active) => "Push notifications are active",
        (_, _, Permission::Granted, PushRegistration::Failed) => "Registration failed. Turn push off and on to retry.",
    }
}

#[cfg(target_os = "ios")]
fn push_environment() -> Option<app_core::push::Environment> {
    option_env!("AGENTPACK_APS_ENVIRONMENT").and_then(app_core::push::Environment::from_entitlement)
}

fn suppress_notice(key: &ChatKey, focused: bool, selected: Option<&ChatKey>) -> bool {
    focused && selected.is_some_and(|selected| selected == key)
}

fn post(platform: &Platform, notice: Notice) {
    let (key, title, kind) = match notice {
        Notice::Chat { key, title, kind } => (key, title, kind),
        Notice::System(notice) => {
            let _ = notify::post(platform, &notice.tag, &notice.title, &notice.body, None);
            return;
        }
    };
    let body = match kind {
        Kind::NeedsYou => "Needs you",
        Kind::Finished => "Finished",
    };
    let url = format!(
        "agentpack://sessions/{}/{}",
        key.node, key.session
    );
    let _ = notify::post(platform, &url, &title, body, Some(&url));
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum SendState {
    Pending,
    Retry,
}

enum PendingSend {
    Chat(Operation, Option<Box<Operation>>),
    Restored { text: Box<str>, files: Vec<Box<str>> },
    Crew {
        text: Box<str>,
        files: Vec<app_core::images::Attachment>,
        agent: Option<Box<str>>,
        members: Vec<Box<str>>,
    },
}

enum FailureRetry {
    Session,
    Send(u64),
    System(Box<SystemRequest>),
}

pub(super) struct Sending {
    pub tag: u64,
    pub key: ChatKey,
    operation: PendingSend,
    id: Option<Id>,
    pub source: Option<ChatKey>,
    pub state: SendState,
    pub error: Option<Error>,
}

impl Sending {
    pub fn operation(&self) -> Option<&Operation> {
        match &self.operation {
            PendingSend::Chat(operation, _) => Some(operation),
            _ => None,
        }
    }

    pub fn crew_post(&self) -> Option<(&str, &[app_core::images::Attachment])> {
        match &self.operation {
            PendingSend::Crew { text, files, .. } => Some((text, files)),
            _ => None,
        }
    }

    /// A message for the Crew thread `id`; one that starts a thread has no id for it yet.
    pub fn for_thread(&self, id: &str) -> bool {
        self.crew_post().is_some() && (self.key.session.as_ref() == id || id == crew::STARTING && self.key.session.is_empty())
    }

    pub fn restored_prompt(&self) -> Option<(&str, &[Box<str>])> {
        match &self.operation {
            PendingSend::Restored { text, files } => Some((text, files)),
            PendingSend::Chat(Operation::RepeatPrompt { text, files }, _) => Some((text, &files.names)),
            _ => None,
        }
    }

    fn finish(&mut self, id: Option<Id>, result: Result<(), Error>) -> Result<Option<Box<Operation>>, Error> {
        self.id = id;
        if let Err(error) = result {
            self.state = SendState::Retry;
            return Err(error);
        }
        Ok(match &mut self.operation {
            PendingSend::Chat(_, after_stop) => after_stop.take(),
            _ => None,
        })
    }
}

#[derive(Default)]
pub(super) struct ChatReads {
    pub details: Option<app_core::conversation::Details>,
    pub file: Option<(Box<str>, Option<Result<crate::network::TextFile, Error>>)>,
    pub details_pending: bool,
    options_asked: bool,
    options: Vec<ConfigSetting>,
    context: Option<app_core::conversation::ContextUse>,
    agents_asked: bool,
    pub missing_agents: Vec<Box<str>>,
    omp_roles_asked: bool,
    pub omp_roles: Vec<(&'static str, Box<str>)>,
    pub details_failed: bool,
    pub details_unavailable: Option<&'static str>,
    pub earlier: Vec<Row>,
    pub before: Option<Option<u64>>,
    pub earlier_pending: bool,
    pub earlier_failed: bool,
    pub earlier_unavailable: Option<&'static str>,
}

pub(super) struct Runtime {
    net: NetWorker,
    pub drafts: crate::drafts::Drafts,
    starting: Vec<crate::launch::Starting>,
    visibility: Vec<crate::session_visibility::Pending>,
    session_action: Option<crate::session_actions::Pending>,
    images: Images,
    pub terminal: LiveTerminal,
    chat_text: Option<ChatText>,
    pub selected: Option<ChatKey>,
    pub chat_reads: ChatReads,
    chat_read_generation: u64,
    earlier_generation: u64,
    generation: u64,
    chat: Option<ChatInbox>,
    chat_unavailable: Option<&'static str>,
    chat_open: ChatOpen,
    visible: bool,
    focused: bool,
    notices: Notices,
    pub sends: Vec<Sending>,
    pub failed_queue_edits: Vec<(ChatKey, Box<str>, Box<str>)>,
    pub draft_receipts: Vec<u64>,
    next_send: u64,
    failure: Option<(Error, &'static str, Option<FailureRetry>)>,
    system_retry: Option<(i64, Box<SystemRequest>)>,
    next_hud: i64,
    system_route: Option<Route>,
    crew_requested: bool,
    pub crew_items: Option<(Box<str>, crate::system_data::CrewFeed)>,
    crew_earlier: bool,
    crew_answer: Option<(app_core::readers::threads::ThreadAnswer, bool)>,
    crew_poll: Option<(Box<str>, Option<Instant>)>,
    event_state: app_core::events::StreamState,
    login_due: Option<Instant>,
    connection_login: Option<ConnectionLogin>,
    notifications_enabled: bool,
    notification_preference: PathBuf,
    /// The last chat opened, as its machine and ID, as the next launch reads it.
    saved_chat: Option<(Box<str>, Box<str>)>,
    terminal_reader: bool,
    sign_in: Option<app_core::auth::SignIn>,
    notification_test: settings::NotificationTest,
    local_preferences: [bool; 2],
    system_preferences: [bool; 2],
    system_notices: system_notices::SystemNotices,
    #[cfg(target_os = "ios")]
    push_endpoint: Option<Box<str>>,
    #[cfg(target_os = "ios")]
    push_registration: PushRegistration,
    #[cfg(target_os = "ios")]
    push_disabling: bool,
    #[cfg(target_os = "ios")]
    push_events_pending: bool,
    #[cfg(target_os = "ios")]
    push_key: String,
}

#[derive(PartialEq, Eq)]
enum ChatOpen {
    Idle,
    WaitingForStart,
    Opening,
}

struct ConnectionLogin {
    id: Box<str>,
    returning: bool,
    next: Option<Instant>,
    expires: Instant,
}

impl Runtime {
    pub fn start(
        wake: Wake,
        crate::startup::Setup { gateway, data, .. }: crate::startup::Setup,
        crate::startup::Ready { client, storage, .. }: crate::startup::Ready,
        account: Box<str>,
    ) -> std::io::Result<Self> {
        #[cfg(not(target_os = "ios"))]
        let notification_preference = data.join("mute-notifications");
        #[cfg(target_os = "ios")]
        let notification_preference = data.join("enable-ios-push");
        let local_preferences = LOCAL_NOTICES.map(|kind| !data.join(local_notice_file(kind)).exists());
        #[cfg(target_os = "ios")]
        let push_key = format!("push:{}", gateway.origin());
        #[cfg(target_os = "ios")]
        let push_endpoint = (storage.load)(&push_key)?.map(String::into_boxed_str);
        let system_preferences = [!data.join("mute-limit").exists(), data.join("notify-offline").exists()];
        let terminal_reader = !data.join("mute-terminal-reader").exists();
        let drafts = crate::drafts::Drafts::start(data.clone(), gateway.origin().into(), wake.clone())?;
        let sign_in = client.sign_in_session();
        Ok(Self {
            net: NetWorker::start(
                client,
                data,
                wake.clone(),
                Some(account),
            )?,
            drafts,
            starting: Vec::new(),
            visibility: Vec::new(),
            session_action: None,
            images: Images::new(gateway, storage, wake.clone()),
            terminal: LiveTerminal::new(wake),
            chat_text: None,
            selected: None,
            chat_reads: ChatReads::default(),
            chat_read_generation: 0,
            earlier_generation: 0,
            generation: 0,
            chat: None,
            chat_unavailable: None,
            chat_open: ChatOpen::Idle,
            visible: true,
            focused: false,
            notices: Notices::default(),
            sends: Vec::new(),
            failed_queue_edits: Vec::new(),
            draft_receipts: Vec::new(),
            next_send: 0,
            failure: None,
            system_retry: None,
            next_hud: 0,
            system_route: None,
            crew_requested: false,
            crew_items: None,
            crew_earlier: false,
            crew_answer: None,
            crew_poll: None,
            event_state: app_core::events::StreamState::Disconnected,
            login_due: None,
            connection_login: None,
            notifications_enabled: notification_preference.exists() == cfg!(target_os = "ios"),
            saved_chat: read_last_chat(&notification_preference.with_file_name(LAST_CHAT)),
            notification_preference,
            sign_in,
            notification_test: settings::NotificationTest::Idle,
            local_preferences,
            system_preferences,
            terminal_reader,
            system_notices: Default::default(),
            #[cfg(target_os = "ios")]
            push_endpoint,
            #[cfg(target_os = "ios")]
            push_key,
            #[cfg(target_os = "ios")]
            push_registration: PushRegistration::Registering,
            #[cfg(target_os = "ios")]
            push_disabling: false,
            #[cfg(target_os = "ios")]
            push_events_pending: false,
        })
    }

    pub fn session_write_pending(&self, row: &app_core::store::SessionRow) -> bool {
        self.session_action.as_ref().is_some_and(|pending| pending.command.matches(row)
            && matches!(pending.command.change, SessionChange::Stop | SessionChange::Restart | SessionChange::Resume(_) | SessionChange::Move(_)))
    }

    pub fn session_actions(&mut self, shell: &mut Shell, store: &mut Store) -> bool {
        if store.auth != Auth::SignedIn || self.session_action.is_some() { return false; }
        if let Some(row) = shell.take_session_move_preview(store) {
            let peers = store.gateways.clone();
            if !self.net.command(Command::System(SystemRequest::MovePreview(row, peers))) {
                self.show_error(ErrorKind::Unreachable.into(), "Couldn't check the destination checkout");
            }
        }
        let Some(mut command) = shell.take_session_action() else { return false; };
        if !store.session(&command.node, &command.id).is_some_and(|row| row.archived_at.is_none()
            && (command.checks_outcome() || command.change.allowed(row))) {
            return false;
        }
        if let Err(error) = command.prepare() {
            shell.finish_session_action(command.clone(), Err(&error));
            self.show_error(error, command.change.failure());
            return true;
        }
        if self.net.command(Command::SessionAction(command.clone())) {
            self.session_action = crate::session_actions::Pending::begin(command, store);
            shell.begin_session_action();
            shell.sessions_changed();
        } else {
            let error = ErrorKind::Unreachable.into();
            shell.finish_session_action(command.clone(), Err(&error));
            self.show_error(error, command.change.failure());
        }
        true
    }

    fn finish_session_action(&mut self, command: SessionCommand, result: Result<ActionResult, Error>, store: &mut Store, shell: &mut Shell) {
        if !self.session_action.as_ref().is_some_and(|pending| pending.command == command) { return; }
        let pending = self.session_action.take().expect("matched session action");
        shell.finish_session_action(command.clone(), result.as_ref().map(|_| ()));
        match result {
            Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            Err(error) => {
                pending.rollback(store);
                let message = if error.kind == ErrorKind::ReviewRequired { "Review the current session before trying again." } else { command.change.failure() };
                let retry = (error.kind != ErrorKind::ReviewRequired).then_some(FailureRetry::Session);
                self.show_error(error, message);
                if let Some(failure) = &mut self.failure { failure.2 = retry; }
            }
            Ok(ActionResult::Updated(Some(row))) if matches!(command.change, SessionChange::Move(_)) => {
                store.sessions.retain(|original| !command.matches(original));
                store.history.retain(|original| !command.matches(original));
                if store.session(&row.node_id, &row.id).is_none() { store.sessions.push(row.clone()); }
                if let Route::Session { machine, id, filters } = &shell.route {
                    if *machine == command.node && *id == command.id {
                        shell.navigate(Route::Session { machine: row.node_id, id: row.id, filters: filters.clone() });
                    }
                }
            }
            Ok(ActionResult::Forked(row)) => {
                let filters = match &shell.route {
                    Route::Sessions { filters } | Route::Session { filters, .. } => filters.clone(),
                    _ => Default::default(),
                };
                shell.navigate(Route::Session { machine: row.node_id.clone(), id: row.id.clone(), filters });
                if store.session(&row.node_id, &row.id).is_none() { store.sessions.push(row); }
            }
            Ok(ActionResult::Updated(Some(row))) => {
                if let Some(original) = store.sessions.iter_mut().chain(&mut store.history).find(|original| command.matches(original)) {
                    if matches!(command.change, SessionChange::Rename(_)) { original.name = row.name; } else { *original = row; }
                }
            }
            Ok(ActionResult::Updated(None)) => {
                if matches!(command.change, SessionChange::Restart) { pending.rollback(store); }
            }
            Ok(ActionResult::Moving { .. }) => unreachable!("worker confirms move before publishing"),
        }
        shell.sessions_changed();
    }

    pub fn visibility_actions(&mut self, shell: &mut Shell, store: &mut Store) {
        if store.auth != Auth::SignedIn || shell.visibility.pending() {
            return;
        }
        while let Some(change) = shell.take_visibility_action() {
            let Some(pending) = crate::session_visibility::Pending::for_change(change, store) else {
                continue;
            };
            shell.build.invalidate();
            let change = pending.change.clone();
            // The chat on screen gives way at once.
            if change.closed && matches!(&shell.route, Route::Session { machine, id, .. } if *machine == change.node && *id == change.session) {
                shell.navigate(Route::Sessions { filters: shell.build.query.clone() });
            }
            shell.visibility.begin();
            if self.net.command(Command::Visibility(change.clone())) {
                self.visibility.retain(|prior| prior.change.node != change.node || prior.change.session != change.session);
                self.visibility.push(pending);
            } else {
                pending.rollback(store);
                shell.visibility.finish(change, Err(ErrorKind::Unreachable.into()));
            }
        }
    }

    pub fn checkout_actions(&mut self, shell: &mut Shell, platform: &Platform) {
        use app_ui::shell::session_tools::Action;
        match shell.session_tools.take_action() {
            Some(Action::Load(target, inspect)) => {
                if !self.net.command(Command::Checkout(target.clone(), inspect)) {
                    shell.session_tools.loaded(
                        &target,
                        Err(ErrorKind::Unreachable.into()),
                        Vec::new(),
                    );
                }
            }
            Some(Action::Change(target, change)) => {
                if !self
                    .net
                    .command(Command::GitChange(target.clone(), change.clone()))
                {
                    shell.session_tools.changed(
                        &target,
                        change,
                        Err(ErrorKind::Unreachable.into()),
                    );
                }
            }
            Some(Action::AskRebase(target, prompt)) => {
                if matches!(&shell.route, Route::Session { machine, id, .. } if *machine == target.node && *id == target.session)
                    && self
                        .selected
                        .as_ref()
                        .is_some_and(|key| key.node == target.node && key.session == target.session)
                {
                    self.send(Operation::Prompt {
                        text: prompt.into(),
                        files: Vec::new(),
                        steer: false,
                        image_supported: None,
                    });
                }
            }
            Some(Action::Open(address)) => {
                if notify::open_url(platform, &address).is_err() {
                    self.show_error(ErrorKind::Unreachable.into(), "Couldn't open the link");
                }
            }
            None => {}
        }
    }

    pub fn launch_actions(&mut self, shell: &mut Shell, store: &mut Store, platform: &Platform) {
        if store.auth != Auth::SignedIn {
            return;
        }
        if let Some(url) = shell.new_sheet.browser_link() {
            if notify::open_url(platform, &url).is_err() {
                self.show_error(
                    ErrorKind::Unreachable.into(),
                    "Couldn't open the sign-in page",
                );
            }
        }
        if let Some((node, input)) = shell.new_sheet.take_start() {
            self.start_session(shell, store, node, input);
        }
        if let Some(id) = shell.new_sheet.take_start_retry() {
            if let Some(starting) = self.starting.iter_mut().find(|item| item.id() == &*id) {
                starting.failed = false;
                if let Err(error) = starting.send(&self.net, true) {
                    starting.failed = true;
                    shell.new_sheet.finish_start(&id, Err(error));
                }
            }
        }
    }

    pub fn start_session(
        &mut self, shell: &mut Shell, store: &mut Store, node: Box<str>, input: app_core::readers::launch::Start,
    ) -> bool {
        match crate::launch::Starting::begin(&self.net, shell, store, node, input) {
            Ok(starting) => {
                self.starting.push(starting);
                true
            }
            Err(error) => {
                self.show_error(error, "Couldn't start session");
                false
            }
        }
    }

    pub fn sync_terminal(&mut self, store: &Store, shell: &mut Shell) {
        self.terminal.sync(store, shell, &self.net);
    }

    pub fn terminal_intent(
        &mut self,
        intent: app_ui::terminal::PanelIntent,
        store: &Store,
        shell: &mut Shell,
    ) {
        if let Some(error) = self
            .terminal
            .intent(intent, store, &self.net, &mut shell.terminal)
        {
            self.show_error(error, "Couldn't update the terminal");
        }
    }

    pub fn terminal_input(&mut self, ui: &mut pxui::Ui, shell: &mut Shell) {
        if let Err(app_core::terminal::TerminalError::InputFull) =
            self.terminal.frame_input(ui, &mut shell.terminal)
        {
            self.show_error(
                ErrorKind::Unreachable.into(),
                "Terminal input queue is full",
            );
        }
    }

    pub fn system_actions(&mut self, shell: &mut Shell, store: &mut Store, platform: &Platform, sign_outs: &mut crate::startup::SignOutWorker) {
        use settings::Action;
        if matches!(shell.route, Route::Project { .. }) {
            use app_ui::shell::project::{Action as ProjectAction, Reply};
            if let Some(target) = shell.project.take_chats_request() {
                if !self.net.command(Command::System(SystemRequest::Project(target.clone(), ProjectAction::ReadChats))) {
                    shell.project.replace(&target, Reply::Chats(Err(ErrorKind::Unreachable.into())));
                }
            }
            while let Some((target, action)) = shell.project.take_beside() {
                let failed = match &action {
                    ProjectAction::Globals(action) => Reply::Globals(action.failed(ErrorKind::Unreachable)),
                    ProjectAction::Package(app_core::readers::project::packages::PackageAction::Latest(_)) =>
                        Reply::Package(app_core::readers::project::packages::PackageReply::Latest(Err(ErrorKind::Unreachable.into()))),
                    ProjectAction::Package(app_core::readers::project::packages::PackageAction::Update(_)) =>
                        Reply::Package(app_core::readers::project::packages::PackageReply::Updated(Err(ErrorKind::Unreachable.into()))),
                    _ => Reply::Package(app_core::readers::project::packages::PackageReply::Installed(
                        Err(app_core::client::Error::from(ErrorKind::Unreachable).into()))),
                };
                if !self.net.command(Command::System(SystemRequest::Project(target.clone(), action))) {
                    shell.project.replace(&target, failed);
                }
            }
            if let Some((target, change)) = shell.project.take_action() {
                if let app_ui::shell::project::Action::OpenApp(url) = change {
                    if platform.open_url(&url).is_err() {
                        self.show_error(
                            ErrorKind::Unreachable.into(),
                            "Couldn't open the project app",
                        );
                    }
                    return;
                }
                if !self.net.command(Command::System(SystemRequest::Project(
                    target.clone(),
                    change,
                ))) {
                    shell.project.failed(&target, ErrorKind::Unreachable);
                    self.show_error(
                        ErrorKind::Unreachable.into(),
                        "Couldn't send the project request",
                    );
                }
            }
        }
        while let Some(action) = shell.system.settings.take_action() {
            match action {
                Action::OpenLogin(url) => {
                    if notify::open_url(platform, &url).is_err() {
                        self.show_error(
                            ErrorKind::Unreachable.into(),
                            "Couldn't open the sign-in page",
                        );
                    }
                }
                Action::ChangeDefault(setting, on) => {
                    shell.system.settings.defaults.begin(setting, on);
                    if !self.net.command(Command::System(SystemRequest::Settings(
                        Action::ChangeDefault(setting, on),
                    ))) {
                        shell.system.settings.defaults.finish(Err(ErrorKind::Unreachable.into()));
                    }
                }
                Action::CheckLogin => self.login_due = Some(Instant::now()),
                Action::Read => self.reload_system(),
                Action::Globals(action) => {
                    let failed = action.failed(ErrorKind::Unreachable);
                    if !self.net.command(Command::System(SystemRequest::Settings(Action::Globals(action)))) {
                        shell.system.settings.globals.reply(failed);
                    }
                }
                Action::TerminalReader(on) => {
                    if save_switch(&self.notification_preference.with_file_name("mute-terminal-reader"), !on).is_ok() {
                        self.terminal_reader = on;
                    } else {
                        self.show_error(ErrorKind::Storage.into(), "Couldn't save this setting");
                    }
                }
                Action::Pane(settings::PaneAction::Connect(connect)) => {
                    shell.system.settings.panes.begin_connection(connect.clone());
                    self.connection_login = None;
                    let request = SystemRequest::Settings(Action::Pane(settings::PaneAction::Connect(connect)));
                    if !self.net.command(Command::System(request)) {
                        shell.system.settings.connection_state(settings::ConnectState::Failed(ErrorKind::Unreachable.into()));
                    }
                }
                Action::Pane(settings::PaneAction::StopConnectionWait) => {
                    self.connection_login = None;
                    shell.system.settings.panes.stop_connection_wait();
                }
                Action::Pane(settings::PaneAction::Memory(id, change)) => {
                    shell.system.settings.panes.begin_memory(id.clone(), change.clone());
                    let request = SystemRequest::Settings(Action::Pane(settings::PaneAction::Memory(id.clone(), change)));
                    if !self.net.command(Command::System(request)) {
                        shell.system.settings.panes.finish_memory(&id, Err(ErrorKind::Unreachable.into()));
                    }
                }
                Action::Pane(settings::PaneAction::Omp(key, change)) => {
                    shell.system.settings.panes.begin_omp(key.clone(), change.clone());
                    let request = SystemRequest::Settings(Action::Pane(settings::PaneAction::Omp(key.clone(), change)));
                    if !self.net.command(Command::System(request)) {
                        shell.system.settings.panes.finish_omp(&key, Err(ErrorKind::Unreachable.into()));
                    }
                }
                Action::Pane(settings::PaneAction::OmpSignIn(id)) => {
                    shell.navigate(Route::Machine { id });
                }
                Action::Public(action) => {
                    shell.system.settings.begin_public(action.clone());
                    if !self.net.command(Command::System(SystemRequest::Settings(Action::Public(action.clone())))) {
                        shell.system.settings.finish_public(action, Err(ErrorKind::Unreachable.into()));
                    }
                }
                #[cfg(not(target_os = "ios"))]
                Action::NotificationEvent(kind, enabled) => {
                    let path = self.notification_preference.with_file_name(local_notice_file(kind));
                    if save_switch(&path, !enabled).is_ok() {
                        self.local_preferences[notice_index(kind)] = enabled;
                        if !enabled {
                            self.notices.pending.retain(|notice| !matches!(notice, Notice::Chat { kind: queued, .. } if *queued == kind));
                        }
                    } else {
                        self.show_error(ErrorKind::Storage.into(), "Couldn't save notification settings");
                    }
                }
                #[cfg(target_os = "ios")]
                Action::NotificationEvent(kind, enabled) => {
                    if self.push_registration == PushRegistration::Active && !self.push_events_pending && !self.push_disabling {
                        let mut preferences = self.local_preferences;
                        preferences[notice_index(kind)] = enabled;
                        self.push_events_pending = self.push_action(app_core::intents::Kind::SetPushEvents { preferences });
                    }
                }
                Action::SystemNotificationEvent(kind, enabled) => {
                    let (file, present) = match kind {
                        SystemKind::Limit => ("mute-limit", !enabled),
                        SystemKind::Offline => ("notify-offline", enabled),
                    };
                    if save_switch(&self.notification_preference.with_file_name(file), present).is_ok() {
                        self.system_preferences[kind as usize] = enabled;
                        if !enabled {
                            self.notices.pending.retain(|notice| !matches!(notice, Notice::System(notice) if notice.kind == kind));
                        }
                    } else {
                        self.show_error(ErrorKind::Storage.into(), "Couldn't save notification settings");
                    }
                }
                #[cfg(target_os = "ios")]
                Action::Notifications(enabled) => {
                    if !enabled { self.notices.pending.clear(); }
                    self.notification_test = settings::NotificationTest::Idle;
                    if !enabled && self.push_endpoint.is_some() {
                        self.push_disabling = self.push_action(app_core::intents::Kind::UnsubscribePush);
                    } else if save_switch(&self.notification_preference, enabled).is_ok() {
                        self.notifications_enabled = enabled;
                        if enabled {
                            self.push_registration = PushRegistration::Registering;
                            self.request_push_permission(platform);
                        }
                    } else {
                        self.show_error(ErrorKind::Storage.into(), "Couldn't save notification settings");
                    }
                }
                #[cfg(target_os = "ios")]
                Action::TestNotification => {
                    if self.push_action(app_core::intents::Kind::TestPush) {
                        self.notification_test = settings::NotificationTest::Pending;
                    }
                }
                action @ (Action::SignOut | Action::SignOutEverywhere) => {
                    #[cfg(target_os = "ios")]
                    let endpoint = self.push_endpoint.take();
                    #[cfg(not(target_os = "ios"))]
                    let endpoint = None;
                    let result = self.sign_in.take().map(|sign_in| {
                        sign_in.end(matches!(action, Action::SignOutEverywhere), endpoint)
                            .and_then(|gateway| sign_outs.schedule(gateway))
                    });
                    self.sign_out(store, shell);
                    if result.is_some_and(|result| result.is_err()) {
                        eprintln!("Couldn't save or schedule gateway sign-out");
                    }
                    return;
                }
                #[cfg(not(target_os = "ios"))]
                Action::Notifications(enabled) => {
                    if save_switch(&self.notification_preference, !enabled).is_ok() {
                        self.notifications_enabled = enabled;
                        self.notification_test = settings::NotificationTest::Idle;
                        if !enabled {
                            self.notices.pending.clear();
                        }
                        if enabled
                            && self.notices.permission == Permission::Unknown
                            && notify::request_permission(platform).is_ok()
                        {
                            self.notices.permission = Permission::Requested;
                        }
                    } else {
                        self.show_error(
                            ErrorKind::Storage.into(),
                            "Couldn't save notification settings",
                        );
                    }
                }
                #[cfg(not(target_os = "ios"))]
                Action::TestNotification => {
                    if notify::post(
                        platform,
                        "agentpack-test",
                        "Agentpack",
                        "Test notification",
                        None,
                    )
                    .is_err()
                    {
                        self.show_error(
                            ErrorKind::Unreachable.into(),
                            "Couldn't send a test notification",
                        );
                    } else {
                        self.notification_test = settings::NotificationTest::Sent;
                    }
                }
                action => {
                    let request = SystemRequest::Settings(action);
                    let (failure, retry) = (request.failure(), request.retry().map(Box::new));
                    if !self.net.command(Command::System(request)) && !shell.system.settings.finish_sheet(Err(ErrorKind::Unreachable.into())) {
                        self.show_system_error(ErrorKind::Unreachable.into(), failure, retry);
                    }
                }
            }
        }
        if let Some((peer, add)) = shell.system.machines.take_mesh_change() {
            self.send_system(SystemRequest::ChangePeer(peer, add));
        }
        if let Some(action) = shell.system.problems.take_action() {
            use app_ui::system::problems::Action;

            if let Action::Change(id, change) = &action {
                shell.system.problems.begin(id.clone(), change.clone());
            }
            if !self.net.command(Command::System(SystemRequest::Problems(action.clone()))) {
                let error = ErrorKind::Unreachable.into();
                match action {
                    Action::Read(query) => shell.system.problems.load(query, Err(error)),
                    Action::Change(id, _) => shell.system.problems.finish(&id, Err(error)),
                }
            }
        }
        if let Some(part) = shell.system.take_usage_retry() {
            self.send_system(SystemRequest::RetryUsage(part));
        }
        while let Some(action) = shell.system.machines.take_action() {
            use app_ui::system::MachineAction;

            let target = match &action {
                MachineAction::Update(node) => Some((node.clone(), true)),
                MachineAction::Worktrees(node, _) => Some((node.clone(), false)),
                _ => None,
            };
            if !self.net.command(Command::System(SystemRequest::Machine(action))) {
                match target {
                    Some((node, true)) => shell.system.machines.update_started(&node, None),
                    Some((node, false)) => shell.system.machines.worktree_done(&node),
                    None => (),
                }
                self.show_error(ErrorKind::Unreachable.into(), "Couldn't send the machine request");
            }
        }
        if let Some(action) = shell.crew.take_action() {
            match action {
                crew::Action::SaveAgent(draft) => self.send_system(SystemRequest::SaveAgent(draft)),
                crew::Action::RetireAgent(id) => self.send_system(SystemRequest::RetireAgent(id)),
                crew::Action::SaveWake(draft) => self.send_system(SystemRequest::SaveWake(draft)),
                crew::Action::DeleteWake(id, rev) => self.send_system(SystemRequest::DeleteWake(id, rev)),
                crew::Action::RunWake(run) => {
                    if !self.net.command(Command::System(SystemRequest::RunWake(run.clone()))) {
                        shell.crew.finish_wake_run(run, true);
                        self.show_error(ErrorKind::Unreachable.into(), "Couldn't run the wake");
                    }
                }
                crew::Action::ReadConnections => self.send_system(SystemRequest::CrewConnections),
                crew::Action::ReadHarnesses => self.send_system(SystemRequest::CrewHarnesses),
                crew::Action::ReadThread => self.reload_system(),
                crew::Action::StopThread(id) => {
                    if let Some(row) = shell.crew.threads.iter_mut().find(|row| row.id == id) { row.working = false; }
                    self.send_system(SystemRequest::StopThread(id));
                }
                crew::Action::ContinueThread(id) => self.send_system(SystemRequest::ContinueThread(id)),
                crew::Action::ChangeConnectors { agent, rev, ids } => {
                    if !self.net.command(Command::System(SystemRequest::CrewConnectors { agent, rev, ids })) {
                        shell.crew.finish_connectors();
                        self.show_error(ErrorKind::Unreachable.into(), "Couldn't change MCP access");
                    }
                }
                crew::Action::DeleteThread(ref id) | crew::Action::CheckThreadDeletion(ref id) => {
                    if shell.crew.begin_delete_thread(id) {
                        let command = SystemRequest::DeleteThread(id.clone());
                        let checking = matches!(action, crew::Action::CheckThreadDeletion(_));
                        let request = if checking { SystemRequest::CheckRemoval(Box::new(command)) } else { command };
                        if self.net.command(Command::System(request)) {
                            shell.navigate(Route::Agents);
                        } else {
                            let error = ErrorKind::Unreachable.into();
                            shell.crew.finish_delete_thread(id, Err(&error));
                            self.show_error(error, "Couldn't delete thread");
                        }
                    }
                }
                crew::Action::ThreadHarness { thread, rev, harness } => {
                    let request = SystemRequest::CrewHarness { thread: thread.clone(), rev, harness };
                    if !self.net.command(Command::System(request)) {
                        shell.crew.finish_harness(&thread, None);
                        self.show_error(ErrorKind::Unreachable.into(), "Couldn't change coding agent");
                    }
                }
            }
        }
    }

    fn send_system(&mut self, request: SystemRequest) {
        let failure = request.failure();
        let retry = request.retry().map(Box::new);
        if !self.net.command(Command::System(request)) {
            self.show_system_error(
                ErrorKind::Unreachable.into(),
                failure,
                retry,
            );
        }
    }

    fn sync_system(&mut self, store: &Store, shell: &mut Shell, _platform: &Platform) {
        if !self.visible || store.auth != Auth::SignedIn {
            return;
        }
        if let Some(status) = store.status.as_ref().filter(|status| status.authenticated) {
            if shell.system.settings.account.as_ref() != Some(&status.email) {
                shell.system.settings.account = Some(status.email.clone());
            }
        }
        let can_test = self.notifications_enabled && self.notices.permission == Permission::Granted;
        #[cfg(target_os = "ios")]
        if self.notifications_enabled && self.notices.permission == Permission::Unknown {
            self.request_push_permission(_platform);
        }
        #[cfg(target_os = "ios")]
        let can_test = can_test && self.push_registration == PushRegistration::Active && !self.push_disabling;
        #[cfg(target_os = "ios")]
        let event_preferences = (self.push_registration == PushRegistration::Active).then_some(self.local_preferences);
        #[cfg(not(target_os = "ios"))]
        let event_preferences = Some(self.local_preferences);
        #[cfg(target_os = "ios")]
        let status = if self.push_disabling { "Turning off push notifications" } else {
            push_status(self.notifications_enabled, push_environment().is_some(), self.notices.permission, self.push_registration)
        };
        #[cfg(not(target_os = "ios"))]
        let status = match (self.notifications_enabled, self.notices.permission) {
            (false, _) => "Off on this device",
            (_, Permission::Unknown | Permission::Requested | Permission::Granted) => "Only while the app is open.",
            (_, Permission::Denied) => "Allow notifications in system settings",
            (_, Permission::Unavailable) => "Local notifications are unavailable",
        };
        shell.system.settings.terminal_reader = self.terminal_reader;
        shell.terminal.unread = !self.terminal_reader;
        shell.system.settings.notifications = Some(settings::Notifications {
            kind: if cfg!(target_os = "ios") { settings::NotificationKind::Push } else { settings::NotificationKind::Local },
            status,
            enabled: self.notifications_enabled,
            blocked: self.notices.permission == Permission::Denied,
            can_test,
            local_preferences: event_preferences,
            system_preferences: self.system_preferences,
            test: self.notification_test,
            changing: {
                #[cfg(target_os = "ios")]
                { self.push_disabling || self.push_events_pending || push_environment().is_none() }
                #[cfg(not(target_os = "ios"))]
                { false }
            },
        });
        if !self.crew_requested {
            self.crew_requested = self
                .net
                .command(Command::System(SystemRequest::Read(Some(SystemPage::Crew))));
        }
        if self.system_route.as_ref() != Some(&shell.route) {
            let route = SystemPage::from_route(&shell.route);
            let queued = self
                .net
                .command(Command::System(SystemRequest::Read(route)));
            if queued {
                self.system_route = Some(shell.route.clone());
            }
        }
        let active_crew = if let Route::Thread { id, .. } = &shell.route {
            shell.crew.threads.iter().find(|row| row.id == *id && row.working && !row.needs_you)
                .filter(|_| shell.crew.thread_unavailable(id).is_none())
                .and_then(|row| Some((id, row.activity.as_ref().filter(|turn| !turn.done)?)))
        } else {
            None
        };
        if let Some((id, turn)) = active_crew.filter(|_| self.event_state != app_core::events::StreamState::Connected) {
            let now = Instant::now();
            if self.crew_poll.as_ref().is_none_or(|(thread, _)| thread != id) {
                self.crew_poll = Some((id.clone(), Some(now)));
            }
            if let Some((_, due)) = self.crew_poll.as_mut() {
                if due.is_some_and(|due| now >= due) {
                    let request = SystemRequest::ThreadProgress(id.clone(), turn.id.clone());
                    *due = Some(now + if self.net.command(Command::System(request)) {
                        Duration::from_secs(2)
                    } else {
                        Duration::from_millis(250)
                    });
                }
            }
        } else {
            self.crew_poll = None;
        }
        if let Some(node) = shell.system.machines.take_poll() {
            if !self.net.command(Command::System(SystemRequest::MachinePoll(node.clone()))) {
                shell.system.machines.update_polled(&node, None, None);
            }
        }
        if self.login_due.is_some_and(|due| Instant::now() >= due) {
            if let Some(login) = shell.system.settings.login.as_ref() {
                let request = SystemRequest::LoginStatus(login.target.clone(), login.id.clone(), login.github_identity.clone());
                if self.net.command(Command::System(request)) {
                    self.login_due = None;
                } else {
                    self.login_due = Some(Instant::now() + Duration::from_secs(2));
                }
            } else {
                self.login_due = None;
            }
        }
        if let Some(id) = shell.route.connection_return() {
            if shell.system.settings.panes.begin_connection_return(id)
                && !self.connection_login.as_ref().is_some_and(|login| login.id.as_ref() == id)
            {
                let now = Instant::now();
                self.connection_login = Some(ConnectionLogin {
                    id: id.into(), returning: true, next: Some(now), expires: now + Duration::from_secs(60),
                });
            }
        }
        if let Some(login) = &mut self.connection_login {
            let now = Instant::now();
            if now >= login.expires {
                let state = settings::ConnectState::Failed(ErrorKind::Status(410).into());
                shell.system.settings.panes.finish_connection_return(&login.id, state.clone());
                if !login.returning {
                    shell.system.settings.connection_state(state);
                }
                self.connection_login = None;
            } else if login.next.is_some_and(|next| now >= next) {
                login.next = if self.net.command(Command::System(SystemRequest::ConnectionStatus(login.id.clone()))) {
                    None
                } else {
                    Some(now + Duration::from_secs(2))
                };
            }
        }
    }

    /// What the Crew thread `thread` shows.
    pub fn crew_log(&self, thread: &str) -> crate::live_view::CrewLog<'_> {
        let feed = self.crew_items.as_ref().filter(|(id, _)| id.as_ref() == thread).map(|(_, feed)| feed);
        let answer = self.crew_answer.as_ref().filter(|(answer, _)| answer.thread.as_ref() == thread);
        let asks = feed.filter(|_| answer.is_none_or(|(_, waiting)| !waiting)).map_or(&[][..], |feed| &feed.asks);
        let ask_failed = answer.is_some_and(|(answer, _)| asks.first().is_some_and(|ask| ask.seq == answer.seq));
        crate::live_view::CrewLog { feed, asks, ask_failed, sends: &self.sends, earlier_pending: self.crew_earlier }
    }

    /// Where the messages sent in each project are kept for ↑.
    pub fn sent_file(&self) -> PathBuf { self.notification_preference.with_file_name("sent-messages.json") }

    pub fn load_crew_earlier(&mut self, thread: &str, before: u64) {
        self.crew_earlier |= self.net.command(Command::System(SystemRequest::EarlierThread(thread.into(), before)));
    }

    pub fn answer_crew(&mut self, thread: &str, seq: u64, value: Box<str>) {
        use app_core::readers::threads::ThreadAnswer;
        if self.crew_answer.as_ref().is_some_and(|(_, waiting)| *waiting) {
            return;
        }
        let answer = match self.crew_answer.take() {
            Some((prior, _)) if prior.thread.as_ref() == thread && prior.seq == seq && prior.value == value => prior,
            _ => ThreadAnswer::new(thread.into(), seq, value),
        };
        let queued = self.net.command(Command::System(SystemRequest::AnswerThread(answer.clone())));
        self.crew_answer = Some((answer, queued));
        if !queued {
            self.show_error(ErrorKind::Unreachable.into(), "Couldn't answer the Crew request");
        }
    }

    pub fn reload_system(&mut self) {
        self.system_route = None;
    }

    pub fn login_wait(&self) -> Option<Duration> {
        if !self.visible {
            return None;
        }
        let connection = self.connection_login.as_ref().map(|login| login.next.unwrap_or(login.expires).min(login.expires));
        let crew = self.crew_poll.as_ref().and_then(|(_, due)| *due);
        [self.login_due, connection, crew].into_iter().flatten().min()
            .map(|due| due.saturating_duration_since(Instant::now()))
    }

    fn apply_system(
        &mut self,
        update: SystemData,
        store: &mut Store,
        shell: &mut Shell,
        platform: &Platform,
        retry: &mut Option<Box<SystemRequest>>,
    ) {
        match update {
            SystemData::Done(message) => {
                self.next_hud = self.next_hud.wrapping_add(1);
                shell.alerts.hud_success(message, self.next_hud);
            }
            SystemData::MovePreview(preview) => shell.receive_session_move_preview(preview),
            SystemData::ProjectLoading(target, part) => shell.project.begin_part(&target, part),
            SystemData::ProjectPart(_, _, Err(error)) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::ProjectPart(target, part, result) => {
                if store.auth == Auth::SignedIn {
                    if let Ok(data) = &result { store.views.remember(View::Project(target.clone(), data.clone())); }
                    shell.project.finish_part(&target, part, result);
                }
            }
            SystemData::Project(_, Err(error), _) if error.kind == ErrorKind::SignedOut => {
                self.sign_out(store, shell)
            }
            SystemData::Project(target, Ok(app_ui::shell::project::Reply::Artifact(
                app_core::readers::project::artifacts::ArtifactReply::RefreshFailed(error),
            )), _) => {
                use app_core::readers::project::artifacts::{ArtifactAction, ArtifactReply};
                use app_ui::shell::project::{Action, Reply};
                shell.project.replace(&target, Reply::Artifact(ArtifactReply::RefreshFailed(error.clone())));
                let request = SystemRequest::Project(target, Action::Artifact(ArtifactAction::List));
                self.show_system_error(error, "Saved. Couldn't refresh local items", Some(Box::new(request)));
            }
            SystemData::Project(target, Ok(reply @ (app_ui::shell::project::Reply::Chats(_)
                | app_ui::shell::project::Reply::Package(app_core::readers::project::packages::PackageReply::Latest(_)
                    | app_core::readers::project::packages::PackageReply::Installed(_)
                    | app_core::readers::project::packages::PackageReply::Updated(_)
                    | app_core::readers::project::packages::PackageReply::Removed(_)
                    | app_core::readers::project::packages::PackageReply::Restored(_))
                | app_ui::shell::project::Reply::Globals(_)
                | app_ui::shell::project::Reply::CheckoutsRemoved(_))), _) => {
                shell.project.replace(&target, reply);
            }
            SystemData::Project(target, result, failure) if matches!(&shell.route, Route::Project { machine, folder, .. } if target.matches(machine, folder)) => {
                match result {
                    Ok(app_ui::shell::project::Reply::Package(
                        app_core::readers::project::packages::PackageReply::Login(server, Ok(login)),
                    )) => {
                        if platform.open_url(&login.authorize_url).is_err() {
                            shell.project.failed(&target, ErrorKind::Unreachable);
                            self.show_error(
                                ErrorKind::Unreachable.into(),
                                "Couldn't open the sign-in link",
                            );
                        } else {
                            shell.project.replace(&target, app_ui::shell::project::Reply::Package(app_core::readers::project::packages::PackageReply::Login(server, Ok(login))));
                        }
                    }
                    Ok(reply) => shell.project.replace(&target, reply),
                    Err(error) => {
                        shell.project.failed(&target, error.kind.clone());
                        self.show_system_error(error, failure, retry.take());
                    }
                }
            }
            SystemData::Project(_, Err(error), failure) => self.show_system_error(error, failure, retry.take()),
            SystemData::Project(..) => {}
            SystemData::Usage(report) => shell.system.load_usage(report),
            SystemData::Limits(report) => shell.system.load_limits(report),
            SystemData::Machines(rows) => shell.system.machines.replace(rows),
            SystemData::MachineUpdate(node, result) => {
                shell.system.machines.update_started(&node, result.as_ref().ok());
                if let Err(error) = result {
                    if error.kind == ErrorKind::SignedOut {
                        self.sign_out(store, shell);
                    } else {
                        self.show_system_error(error, "Couldn't update Agentpack", retry.take());
                    }
                }
            }
            SystemData::MachinePoll(node, result, version) => {
                if matches!(&result, Err(error) if error.kind == ErrorKind::SignedOut) {
                    self.sign_out(store, shell);
                } else {
                    shell.system.machines.update_polled(&node, result.as_ref().ok(), version.as_deref());
                }
            }
            SystemData::WorktreesChanged(node, result) => {
                shell.system.machines.worktree_done(&node);
                match result {
                    Ok(rows) if matches!(&shell.route, Route::Machine { id } if id == &node) => shell.system.machines.replace(rows),
                    Ok(_) => (),
                    Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
                    Err(error) if error.kind == ErrorKind::WorktreeStillPresent => {
                        self.reload_system();
                        self.show_error(error, "The worktree is still present. Review it before removing it again.");
                    }
                    Err(error) => self.show_system_error(error, "Couldn't update the worktrees", retry.take()),
                }
            }
            SystemData::Agents(rows) => shell.system.settings.agents = Some(rows),
            SystemData::Settings(machine, network) => {
                shell.system.settings.machine = machine;
                shell.system.settings.network_needs_update = network.is_none();
                shell.system.settings.network = network;
            }
            SystemData::Sheet(Err(error), _) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::Sheet(result, failure) => {
                let error = result.clone().err();
                if !shell.system.settings.finish_sheet(result) {
                    if let Some(error) = error { self.show_system_error(error, failure, retry.take()); }
                }
            }
            SystemData::FoundAgent(_, Err(error)) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::FoundAgent(harness, found) => shell.system.settings.found_agent(&harness, found),
            SystemData::Git(rows) => shell.system.settings.panes.git = Some(rows),
            SystemData::GitCreated(key) => shell.system.settings.git_created(key),
            SystemData::GitImportChoices(Err(error)) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::GitImportChoices(choices) => shell.system.settings.git_import_choices(choices),
            SystemData::Connections(result) => {
                let panes = &mut shell.system.settings.panes;
                panes.connections = Some(result.map(|(callback, rows)| {
                    panes.callback = callback;
                    rows
                }));
            }
            SystemData::Installed(rows) => shell.system.settings.panes.installed = rows,
            SystemData::Defaults(result) => shell.system.settings.defaults.loaded(result),
            SystemData::Globals(reply) if reply.signed_out() => self.sign_out(store, shell),
            SystemData::Globals(reply) => {
                use app_core::readers::global_packages::Reply;
                let reply = match reply {
                    Reply::Login(server, Ok(login)) if platform.open_url(&login.authorize_url).is_err() => {
                        self.show_error(ErrorKind::Unreachable.into(), "Couldn't open the sign-in link");
                        Reply::Login(server, Err(ErrorKind::Unreachable.into()))
                    }
                    reply => reply,
                };
                shell.system.settings.globals.reply(reply);
            }
            SystemData::DefaultChanged(result) => shell.system.settings.defaults.finish(result),
            SystemData::GitHubAttached(id) => {
                let settings = &mut shell.system.settings;
                if settings.login.as_ref().is_some_and(|login| login.id == id) {
                    self.accept_login(None, settings);
                }
            }
            SystemData::SharedAgents(rows) => shell.system.settings.shared_agents = Some(rows),
            SystemData::Omp(Err(error)) | SystemData::OmpModels(Err(error)) | SystemData::OmpChanged(_, Err(error))
                if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::Omp(rows) => shell.system.settings.panes.load_omp(rows),
            SystemData::OmpModels(models) => shell.system.settings.panes.omp_models = Some(models),
            SystemData::OmpChanged(key, result) => {
                shell.system.settings.panes.finish_omp(&key, result.clone());
                shell.system.settings.finish_sheet(result);
            }
            SystemData::Memory(Err(error)) | SystemData::MemoryChanged(_, Err(error))
                if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::Memory(rows) => shell.system.settings.panes.load_memory(rows),
            SystemData::MemoryChanged(id, result) => {
                if result.is_ok() { self.reload_system(); }
                let refresh = result.as_ref().err().filter(|error| error.kind == ErrorKind::ReviewRequired).cloned();
                shell.system.settings.panes.finish_memory(&id, result);
                if let Some(error) = refresh {
                    self.show_system_error(error, "Couldn't verify forgotten memory", None);
                }
            }
            SystemData::Crew(agents, threads) => {
                shell.system.memory_available = true;
                shell.crew.clock = crew::Clock(crate::system_data::hour_and_minute);
                shell.crew.replace(agents, threads);
            }
            SystemData::CrewUnavailable => {
                shell.system.memory_available = false;
                shell.crew.unavailable();
                self.crew_items = None;
            }
            SystemData::Thread(id, context, mut items) => {
                shell.crew.thread_read_ready(&id);
                if let Some(row) = shell.crew.threads.iter_mut().find(|row| row.id == id) {
                    row.context = context;
                    if let Some((next, old)) = items.activity.as_mut().zip(row.activity.as_mut()) {
                        if next.id == old.id && next.done == old.done {
                            if old.elapsed.is_some() {
                                next.observed = old.observed;
                                next.elapsed = old.elapsed;
                            }
                            if next.step.is_none() { next.step = old.step.take(); }
                        }
                    }
                    row.activity = items.activity.take();
                    row.replied = row.members.iter().filter(|id| items.replied.contains(id)).cloned().collect();
                }
                shell.crew.latest = items.latest.take();
                if let Some((_, old)) = self.crew_items.take().filter(|(thread, _)| *thread == id) { items.follow(old); }
                self.crew_items = Some((id, items));
            }
            SystemData::ThreadProgress(id, expected, result) => match result {
                Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
                result => {
                    if let Some((_, due)) = self.crew_poll.as_mut().filter(|(thread, _)| thread == &id) {
                        match &result {
                            Err(error) if error.kind == ErrorKind::NeedsUpdate => *due = None,
                            Err(_) => *due = Some(Instant::now() + Duration::from_secs(10)),
                            Ok(_) => (),
                        }
                    }
                    if let Ok(progress) = result {
                        if let Some(turn) = shell.crew.threads.iter_mut().find(|row| row.id == id && row.working)
                            .and_then(|row| row.activity.as_mut())
                            .filter(|turn| turn.id == expected && !turn.done)
                        {
                            turn.step = progress.filter(|step| step.turn_id == expected && !step.text.trim().is_empty())
                                .map(|step| step.text);
                        }
                    }
                }
            },
            SystemData::ThreadAnswered(answer, result) => {
                if result.is_ok() {
                    self.crew_answer = None;
                    if let Some((id, feed)) = &mut self.crew_items {
                        if *id == answer.thread {
                            feed.asks.retain(|ask| ask.seq != answer.seq);
                        }
                    }
                    self.reload_system();
                } else if let Err(error) = result {
                    if error.kind == ErrorKind::SignedOut {
                        self.sign_out(store, shell);
                    } else {
                        self.crew_answer = Some((answer, false));
                        self.show_error(error, "Couldn't answer the Crew request");
                    }
                }
            }
            SystemData::ThreadEarlier(id, page) => {
                self.crew_earlier = false;
                match page {
                    Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
                    Err(error) => self.show_system_error(error, "Couldn't load earlier messages", retry.take()),
                    Ok(older) => if let Some((_, feed)) = self.crew_items.as_mut().filter(|(thread, _)| *thread == id) { feed.follow(older); },
                }
            }
            SystemData::ThreadError(id, error) => {
                if error.kind == ErrorKind::SignedOut {
                    self.sign_out(store, shell);
                } else {
                    let label = match error.kind {
                        ErrorKind::NeedsUpdate => "Needs update",
                        ErrorKind::Unreachable | ErrorKind::Status(503) => "This thread’s machine is offline",
                        _ => "Couldn't load the thread",
                    };
                    shell.crew.thread_read_failed(id, label);
                }
            }
            SystemData::Login(login) => self.accept_login(login, &mut shell.system.settings),
            SystemData::LoginChecked(target, id, result) => {
                let settings = &mut shell.system.settings;
                if settings.login.as_ref().is_some_and(|login| login.id == id && login.target == target) {
                    match result {
                        Ok(login) => self.accept_login(Some(login), settings),
                        Err(error) => settings.login_check_failed(error),
                    }
                }
            }
            SystemData::Public(action, result) => shell.system.settings.finish_public(action, result),
            SystemData::Problems(_, Err(error)) | SystemData::ProblemChanged(_, Err(error))
                if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::Problems(query, result) => shell.system.problems.load(query, result),
            SystemData::ProblemChanged(id, result) => shell.system.problems.finish(&id, result),
            SystemData::ConnectionStarted(Err(refused)) if refused.error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::ConnectionStatus(_, Err(error))
                if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::ConnectionStarted(result) => {
                let state = match result {
                    Ok(login) if !login.login.is_empty() && notify::open_url(platform, &login.authorize_url).is_ok() => {
                        let now = Instant::now();
                        self.connection_login = Some(ConnectionLogin {
                            id: login.login, returning: false, next: Some(now), expires: now + Duration::from_secs(10 * 60),
                        });
                        settings::ConnectState::Waiting
                    }
                    Ok(_) => settings::ConnectState::Failed(ErrorKind::Unreachable.into()),
                    Err(error) => settings::ConnectState::Failed(error),
                };
                shell.system.settings.connection_state(state);
            }
            SystemData::ConnectionStatus(id, result) => {
                use app_core::readers::system_panes::McpLoginState;
                if let Some(login) = self.connection_login.as_mut().filter(|login| login.id == id) {
                    let returning = login.returning;
                    let state = match result {
                        Ok(McpLoginState::Pending) => {
                            login.next = Some(Instant::now() + Duration::from_secs(2));
                            return;
                        }
                        Err(error) if error.kind == ErrorKind::Unreachable => {
                            login.next = Some(Instant::now() + Duration::from_secs(4));
                            return;
                        }
                        Ok(McpLoginState::Connected) => {
                            self.reload_system();
                            settings::ConnectState::Connected
                        }
                        Ok(McpLoginState::Failed) => settings::ConnectState::Failed(ErrorKind::Status(410).into()),
                        Err(error) => settings::ConnectState::Failed(error.into()),
                    };
                    self.connection_login = None;
                    shell.system.settings.panes.finish_connection_return(&id, state.clone());
                    if !returning {
                        shell.system.settings.connection_state(state);
                    }
                }
            }
            SystemData::SecretSaved(error) => {
                if let Some(error) = error {
                    self.show_error(error, "Secret saved. Couldn't give it to agents");
                }
            }
            SystemData::CrewSaved(previous, agent) => {
                let (id, job) = (agent.id.clone(), agent.job.clone());
                shell.crew.saved(agent);
                if previous.is_some() {
                    if matches!(&shell.route, Route::CrewEdit { id: current } if *current == id) {
                        shell.navigate(Route::CrewAgent { id, oauth_login: None });
                    }
                } else {
                    shell.crew.created();
                    // Its job is its first message.
                    if matches!(&shell.route, Route::Crew { saved: Some(saved) } if saved.as_ref() == crew::builder::PENDING)
                        && self.send_crew(None, Some(&id), std::slice::from_ref(&id), &job, &[])
                    {
                        shell.crew.start_thread(vec![id], &job);
                        shell.navigate(Route::Thread { id: crew::STARTING.into(), context: None });
                    }
                }
            }
            SystemData::CrewRetired(id) => {
                shell.crew.agents.retain(|row| row.id != id);
                if matches!(&shell.route, Route::CrewEdit { id: current } if current == &id) {
                    shell.navigate(Route::Crew { saved: None });
                }
                self.reload_system();
            }
            SystemData::Wakes(wakes) => shell.crew.wakes = Some(wakes),
            SystemData::WakeSaved(wake) => shell.crew.wake_saved(wake),
            SystemData::WakeDeleted(id) => shell.crew.wake_deleted(&id),
            SystemData::CrewConnections(Err(error)) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            SystemData::CrewConnections(rows) => shell.crew.connections = Some(rows),
            SystemData::CrewHarnesses(rows) => shell.crew.harnesses = Some(rows),
            SystemData::CrewConnectors(result) => {
                shell.crew.finish_connectors();
                match result {
                    Ok(agent) => shell.crew.saved(agent),
                    Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
                    Err(error) => {
                        self.show_error(error, "Couldn't change MCP access");
                        self.reload_system();
                    }
                }
            }
            SystemData::WakeRan(run, result) => {
                shell.crew.finish_wake_run(run, result.is_err());
                match result {
                    Ok(()) => {
                        self.next_hud = self.next_hud.wrapping_add(1);
                        shell.alerts.hud_success("Wake queued", self.next_hud);
                        self.reload_system();
                    }
                    Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
                    Err(error) => self.show_error(error, "Couldn't run the wake"),
                }
            }
            SystemData::ThreadDeleted(id, result) => {
                shell.crew.finish_delete_thread(&id, result.as_ref().map(|_| ()));
                match result {
                    Ok(()) => {
                        if self.crew_items.as_ref().is_some_and(|(thread, _)| *thread == id) {
                            self.crew_items = None;
                        }
                        self.reload_system();
                    }
                    Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
                    Err(error) => self.show_system_error(error, "Couldn't delete thread", None),
                }
            }
            SystemData::CrewHarness(id, _, result) => match result {
                Ok(row) => shell.crew.finish_harness(&id, Some((row.harness, row.rev))),
                Err(error) => {
                    if error.kind == ErrorKind::SignedOut {
                        self.sign_out(store, shell);
                    } else {
                        shell.crew.finish_harness(&id, None);
                        self.show_system_error(error, "Couldn't change coding agent", retry.take());
                        self.reload_system();
                    }
                }
            },
            SystemData::SignedOut => self.sign_out(store, shell),
        }
    }

    fn accept_login(&mut self, login: Option<settings::Login>, settings: &mut settings::Settings) {
        self.login_due = login
            .as_ref()
            .filter(|login| login.state == settings::LoginState::Waiting)
            .map(|_| Instant::now() + Duration::from_secs(2));
        let done = login.as_ref().is_some_and(|login| login.state == settings::LoginState::Done && login.github_identity.is_none());
        settings.set_login(login);
        if done {
            self.send_system(SystemRequest::Settings(settings::Action::CheckAgents));
        }
    }

    pub fn select(&mut self, ui: &mut Ui, store: &mut Store, chat: Option<(&str, &str)>) -> bool {
        let current = self
            .selected
            .as_ref()
            .map(|key| (key.node.as_ref(), key.session.as_ref()));
        if current == chat {
            return false;
        }
        let cached = &mut store.cached_chats;
        if let Some(old) = cached.iter_mut().find(|old| current == Some((old.node.as_ref(), old.session.as_ref()))) {
            old.measure();
        }
        let incoming = cached.iter().position(|old| chat == Some((old.node.as_ref(), old.session.as_ref())));
        if let Some(index) = incoming {
            cached[..=index].rotate_right(1);
        }
        CachedChat::trim(cached, incoming.is_some());
        self.chat = None;
        self.reset_chat_reads();
        self.selected = chat.map(|(node, session)| ChatKey {
            node: node.into(),
            session: session.into(),
        });
        if self.selected.is_some() && self.chat_text.is_none() {
            self.chat_text = ChatText::new(ui).ok();
        }
        self.reopen();
        true
    }

    pub fn loading_chat(&self) -> bool {
        self.chat_open == ChatOpen::Opening || self.chat.as_ref().is_some_and(|chat| !chat.history_ready)
    }

    pub(super) fn selected_start(&self) -> Option<&crate::launch::Starting> {
        self.starting.iter().find(|start| self.selected.as_ref().is_some_and(|key| key.session.as_ref() == start.id()))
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

    pub(super) fn reopen(&mut self) {
        self.chat_unavailable = None;
        self.generation = self.generation.wrapping_add(1);
        self.keep_composer();
        if self.chat_reads.options.is_empty() { self.chat_reads.options_asked = false; }
        let key = self.selected.as_ref().filter(|_| self.visible);
        // History returns 404 until the owner records the provisional session.
        self.chat_open = match key {
            None => ChatOpen::Idle,
            Some(_) if self.selected_start().is_some_and(|start| !start.registered()) => ChatOpen::WaitingForStart,
            Some(_) => ChatOpen::Opening,
        };
        self.net.open_chat(self.generation, key.filter(|_| self.chat_open == ChatOpen::Opening), self.chat_text.as_ref());
    }

    fn open_registered_chat(&mut self) {
        if self.chat_open == ChatOpen::WaitingForStart && self.selected_start().is_some_and(|start| start.registered()) {
            self.reopen();
        }
    }

    fn keep_composer(&mut self) {
        if let Some(chat) = self.chat.take() {
            if !chat.configuration.is_empty() { self.chat_reads.options = chat.configuration; }
            if chat.context.is_some() { self.chat_reads.context = chat.context; }
        }
    }

    #[cfg(target_os = "ios")]
    fn request_push_permission(&mut self, platform: &Platform) {
        if push_environment().is_none() {
            self.notices.permission = Permission::Unavailable;
            return;
        }
        self.notices.permission = if platform.request_notification_permission().is_ok() {
            Permission::Requested
        } else {
            Permission::Unavailable
        };
    }

    #[cfg(target_os = "ios")]
    fn register_push(&mut self, platform: &Platform) {
        self.push_registration = PushRegistration::Registering;
        if platform.register_remote_notifications().is_err() {
            self.push_registration = PushRegistration::Failed;
            self.show_error(ErrorKind::Unreachable.into(), "Couldn't register this device for push notifications");
        }
    }

    #[cfg(target_os = "ios")]
    fn push_action(&mut self, kind: app_core::intents::Kind) -> bool {
        if let Some(endpoint) = &self.push_endpoint {
            if self.net.command(Command::Push(kind, endpoint.clone())) {
                return true;
            }
        }
        self.show_error(ErrorKind::Unreachable.into(), "Couldn't update push notifications");
        false
    }

    pub fn events(&mut self, events: &[input::Event], platform: &Platform) -> bool {
        let mut redraw = false;
        for event in events {
            match event {
                input::Event::VisibilityChanged(visible) => redraw |= self.set_visible(*visible),
                input::Event::FocusGained => self.focused = true,
                input::Event::FocusLost => self.focused = false,
                #[cfg(target_os = "ios")]
                input::Event::RemoteNotificationToken(token) if self.notifications_enabled && !self.push_disabling => {
                    if let Some(endpoint) = push_environment()
                        .and_then(|environment| app_core::push::endpoint(environment, token))
                    {
                        if self.push_endpoint.as_deref().is_some_and(|old| old != &*endpoint) {
                            self.push_action(app_core::intents::Kind::UnsubscribePush);
                        }
                        if (crate::apple::keychain::STORAGE.save)(&self.push_key, Some(&endpoint)).is_ok() {
                            self.push_endpoint = Some(endpoint);
                            self.push_registration = if self.push_action(app_core::intents::Kind::SubscribePush) {
                                PushRegistration::Registering
                            } else {
                                PushRegistration::Failed
                            };
                        } else {
                            self.push_registration = PushRegistration::Failed;
                            self.show_error(ErrorKind::Storage.into(), "Couldn't save this device's push subscription");
                        }
                    }
                    redraw = true;
                }
                #[cfg(target_os = "ios")]
                input::Event::RemoteNotificationError(_) if self.notifications_enabled && !self.push_disabling => {
                    self.push_registration = PushRegistration::Failed;
                    self.show_error(ErrorKind::Unreachable.into(), "Couldn't register this device for push notifications");
                    redraw = true;
                }
                input::Event::NotificationPermission(granted) => {
                    self.notices.permission(
                        *granted,
                        self.focused,
                        self.selected.as_ref(),
                        |notice| post(platform, notice),
                    );
                    #[cfg(target_os = "ios")]
                    if *granted && self.notifications_enabled && !self.push_disabling && push_environment().is_some() {
                        self.register_push(platform);
                    }
                    redraw = true;
                }
                _ => {}
            }
        }
        redraw
    }

    fn reset_chat_reads(&mut self) {
        self.chat_read_generation = self.chat_read_generation.wrapping_add(1);
        self.earlier_generation = self.earlier_generation.wrapping_add(1);
        self.chat_reads = ChatReads::default();
    }

    pub fn load_chat_details(&mut self, directory: &str, review_history: bool) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        if self.chat_reads.details_pending {
            return;
        }
        self.chat_reads.details_failed = false;
        self.chat_reads.details_unavailable = None;
        self.chat_reads.details_pending = self.net.command(Command::ChatDetails(
            self.chat_read_generation,
            key,
            directory.into(),
            review_history,
        ));
        if !self.chat_reads.details_pending {
            self.chat_reads.details_failed = true;
            self.show_error(ErrorKind::Unreachable.into(), "Couldn't load chat details");
        }
    }

    /// Fetch settings alongside history. A chat without its own settings can show what the agent last offered in the folder.
    pub fn load_chat_options(&mut self, row: &app_core::store::SessionRow) {
        if self.chat_reads.options_asked || row.harness.is_empty() || !self.configuration().is_empty() { return; }
        let target = app_core::readers::launch::StartOptions {
            directory: row.worktree_of.as_ref().unwrap_or(&row.directory).clone(), harness: row.harness.clone(), mode: if row.mode.is_empty() { "default".into() } else { row.mode.clone() },
        };
        self.chat_reads.options_asked = self.net.command(Command::ChatOptions(self.chat_read_generation, ChatKey { node: row.node_id.clone(), session: row.id.clone() }, target));
    }

    /// Which agents the chat's machine does not have, read when they are first listed.
    pub fn load_missing_agents(&mut self, row: &app_core::store::SessionRow) {
        if self.chat_reads.agents_asked { return; }
        self.chat_reads.agents_asked = self.net.command(Command::ChatAgents(self.chat_read_generation, row.node_id.clone()));
    }

    pub fn load_chat_roles(&mut self, row: &app_core::store::SessionRow) {
        if self.chat_reads.omp_roles_asked { return; }
        self.chat_reads.omp_roles_asked = self.net.command(Command::ChatOmpRoles(self.chat_read_generation, row.node_id.clone()));
    }

    pub fn load_chat_file(&mut self, path: Box<str>) {
        let Some(key) = self.selected.clone() else { return };
        let queued = self.net.command(Command::ChatFile(self.chat_read_generation, key, path.clone()));
        self.chat_reads.file = Some((path, (!queued).then(|| Err(ErrorKind::Unreachable.into()))));
    }

    pub fn chat_earlier_cursor(&self) -> Option<u64> {
        self.chat_reads.before.flatten()
    }

    pub fn load_chat_earlier(&mut self, before: u64) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        if self.chat_reads.earlier_pending {
            return;
        }
        self.chat_reads.earlier_failed = false;
        self.chat_reads.earlier_unavailable = None;
        self.chat_reads.earlier_pending =
            self.net
                .command(Command::ChatEarlier(self.earlier_generation, key, before));
        if !self.chat_reads.earlier_pending {
            self.chat_reads.earlier_failed = true;
            self.show_error(
                ErrorKind::Unreachable.into(),
                "Couldn't load earlier messages",
            );
        }
    }

    pub fn sign_in_request(&self) -> Option<&app_core::store::Request> {
        self.chat.as_ref()?.sign_in.as_ref()
    }

    pub fn move_step(&self) -> Option<&str> {
        self.chat.as_ref()?.move_step.as_deref()
    }

    pub fn start_chat_sign_in(
        &mut self,
        settings: &mut settings::Settings,
        harness: Box<str>,
        method: Box<str>,
    ) {
        let Some(key) = &self.selected else { return };
        let target = settings::AgentTarget {
            harness,
            node: Some(key.node.clone()),
        };
        settings.set_chat_login(&key.session, &target);
        self.send_system(SystemRequest::Settings(settings::Action::Start(
            target, method,
        )));
    }

    pub fn take_chat_caught_up(&mut self) -> bool {
        self.chat.as_mut().is_some_and(|chat| std::mem::take(&mut chat.caught_up))
    }

    pub fn take_chat_row_order_change(&mut self) -> bool {
        self.chat.as_mut().is_some_and(ChatInbox::take_row_order_change)
    }

    pub fn commands(&self) -> (u64, &[app_core::conversation::Command]) {
        self.chat.as_ref().map_or((0, &[]), |chat| (chat.commands_revision, chat.commands.as_slice()))
    }

    pub fn file_hints(&self) -> &[Box<str>] {
        self.chat.as_ref().map_or(&[], |chat| &chat.file_hints)
    }

    pub fn context(&self) -> Option<&app_core::conversation::ContextUse> {
        self.chat.as_ref().and_then(|chat| chat.context.as_ref()).or(self.chat_reads.context.as_ref())
    }

    pub fn configuration(&self) -> &[ConfigSetting] {
        self.chat.as_ref().filter(|chat| !chat.configuration.is_empty())
            .map_or(&self.chat_reads.options, |chat| &chat.configuration)
    }

    pub fn pending_configuration(&self, option: &ConfigSetting) -> Option<usize> {
        self.sends.iter().rev().filter(|send| {
            Some(&send.key) == self.selected.as_ref() && send.state == SendState::Pending
        }).find_map(|send| match send.operation() {
            Some(Operation::Configure { key, value }) if key == &option.id => value.index(option),
            _ => None,
        })
    }

    pub fn controls(&self) -> Option<&Controls> {
        self.chat.as_ref().map(|inbox| &inbox.controls)
    }

    pub fn send(&mut self, operation: Operation) -> bool {
        let Some(key) = self.selected.clone() else {
            return false;
        };
        self.send_to(key, operation, None)
    }

    /// Ends the turn of a helper chat, which runs on the machine of the chat that started it.
    pub fn stop_chat(&mut self, id: &str) -> bool {
        let Some(node) = self.selected.as_ref().map(|key| key.node.clone()) else { return false };
        self.send_to(ChatKey { node, session: id.into() }, Operation::Stop(None), None)
    }

    pub fn retry_after_stop(&mut self, stop: Operation, prompt: Operation) {
        if let Some(key) = self.selected.clone() {
            self.send_to(key, stop, Some(Box::new(prompt)));
        }
    }

    fn send_to(&mut self, key: ChatKey, operation: Operation, after_stop: Option<Box<Operation>>) -> bool {
        let tag = self.next_send.wrapping_add(1);
        if !self.net.command(Command::Send {
            tag,
            key: key.clone(),
            operation: operation.clone(),
        }) {
            self.show_error(ErrorKind::Unreachable.into(), failure_text(&operation));
            if let Operation::EditQueue { id, text } = operation {
                self.failed_queue_edits.push((key, id, text));
            }
            return false;
        }
        self.next_send = tag;
        self.sends.push(Sending {
            tag,
            key,
            operation: PendingSend::Chat(operation, after_stop),
            id: None,
            source: None,
            state: SendState::Pending,
            error: None,
        });
        true
    }

    pub fn submitted_tag(&self) -> u64 {
        self.next_send
    }

    pub fn send_crew(&mut self, thread: Option<&str>, agent: Option<&str>, members: &[Box<str>], text: &str, files: &[app_core::images::Attachment]) -> bool {
        self.send_crew_from(thread, agent, members, (text, files), None)
    }

    pub fn dispatch_mention(
        &mut self,
        crew: &app_ui::crew::Crew,
        store: &Store,
        text: &str,
    ) -> Option<bool> {
        let source = self.selected.as_ref()?;
        let dispatch = crew.composer_dispatch(text, &source.session)?;
        let session = store.session(&source.node, &source.session)?;
        let message = app_ui::crew::dispatch::with_session_source(text.trim(), session);
        Some(self.send_crew_from(
            Some(dispatch.thread),
            Some(dispatch.agent),
            &[],
            (&message, &[]),
            Some(source.clone()),
        ))
    }

    fn send_crew_from(
        &mut self,
        thread: Option<&str>,
        agent: Option<&str>,
        members: &[Box<str>],
        (text, files): (&str, &[app_core::images::Attachment]),
        source: Option<ChatKey>,
    ) -> bool {
        let text = text.trim();
        if text.is_empty() && files.is_empty() || (thread.is_none() && members.is_empty()) {
            return false;
        }
        let tag = self.next_send.wrapping_add(1);
        let key = ChatKey {
            node: Box::default(),
            session: thread.unwrap_or_default().into(),
        };
        let agent = agent.map(Box::from);
        if !self.net.command(Command::CrewPost {
            tag,
            thread: thread.map(Box::from),
            agent: agent.clone(),
            members: members.to_vec(),
            text: text.into(),
            files: files.to_vec(),
        }) {
            self.show_error(
                ErrorKind::Unreachable.into(),
                "Couldn't send a Crew message",
            );
            return false;
        }
        self.next_send = tag;
        // One thread is made at a time, so a new one replaces the one that could not be made.
        if thread.is_none() { self.sends.retain(|send| !send.for_thread(crew::STARTING)); }
        self.sends.push(Sending {
            tag,
            key,
            operation: PendingSend::Crew {
                text: text.into(),
                files: files.to_vec(),
                agent,
                members: members.to_vec(),
            },
            id: None,
            source,
            state: SendState::Pending,
            error: None,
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
        let command = match (&send.operation, send.id) {
            (PendingSend::Crew { .. }, Some(id)) => Command::CrewRetry { tag, id },
            (PendingSend::Crew { text, files, agent, members }, None) => Command::CrewPost {
                tag,
                thread: (!send.key.session.is_empty()).then(|| send.key.session.clone()),
                agent: agent.clone(),
                members: members.clone(),
                text: text.clone(),
                files: files.clone(),
            },
            (PendingSend::Chat(..), Some(id)) => Command::Retry { tag, id },
            (PendingSend::Restored { .. }, Some(id)) => Command::Retry { tag, id },
            (PendingSend::Restored { .. }, None) => return,
            (PendingSend::Chat(operation, _), None) => Command::Send {
                tag,
                key: send.key.clone(),
                operation: operation.clone(),
            },
        };
        if self.net.command(command) {
            send.state = SendState::Pending;
            send.error = None;
        } else {
            let text = send
                .operation()
                .map_or("Couldn't send a Crew message", failure_text);
            self.show_error(ErrorKind::Unreachable.into(), text);
        }
    }

    fn show_error(&mut self, error: Error, text: &'static str) {
        let text = error.kind.outbox_reason().unwrap_or(text);
        self.failure = Some((error, text, None));
    }

    fn show_send_error(&mut self, error: Error, text: &'static str, tag: u64) {
        let text = error.kind.outbox_reason().unwrap_or(text);
        self.failure = Some((error, text, Some(FailureRetry::Send(tag))));
    }

    fn show_system_error(&mut self, error: Error, text: &'static str, retry: Option<Box<SystemRequest>>) {
        if error.kind == ErrorKind::ReviewRequired {
            self.reload_system();
            self.show_error(error, "Review the current state before trying again.");
            return;
        }
        let text = if error.kind == ErrorKind::OutcomeUnconfirmed { "The gateway hasn't confirmed the outcome." } else { text };
        if matches!(error.kind, ErrorKind::Unreachable | ErrorKind::OutcomeUnconfirmed | ErrorKind::InvalidResponse | ErrorKind::Status(500..=599)) {
            if let Some(request) = retry {
                self.failure = Some((error, text, Some(FailureRetry::System(request))));
                return;
            }
        }
        self.show_error(error, text);
    }

    pub fn draft_failed(&mut self) {
        self.show_error(ErrorKind::Storage.into(), "Not saving chat history");
    }

    pub fn retry_events(&self) {
        self.net.foreground(self.visible);
    }

    pub fn chat_unavailable(&self) -> Option<&'static str> {
        self.chat_unavailable
    }

    pub fn show_failure(&mut self, shell: &mut Shell) -> bool {
        let Some((error, text, retry)) = self.failure.take() else {
            return false;
        };
        self.next_hud = self.next_hud.wrapping_add(1);
        use app_ui::shell::HudRetry as Retry;
        self.system_retry = None;
        let retry = match retry {
            Some(FailureRetry::Session) => Some(Retry::Session),
            Some(FailureRetry::Send(tag)) => Some(Retry::Send(tag)),
            Some(FailureRetry::System(request)) => {
                self.system_retry = Some((self.next_hud, request));
                Some(Retry::System(self.next_hud))
            }
            None => None,
        };
        match retry {
            Some(retry) => shell.alerts.hud_retry_failure(text, error.trace, self.next_hud, retry),
            None => shell.alerts.hud_failure(text, error.trace, self.next_hud),
        }
        true
    }

    pub fn retry_hud(&mut self, retry: app_ui::shell::HudRetry) {
        use app_ui::shell::HudRetry as Retry;
        match retry {
            // The shell keeps the command and sends it again itself.
            Retry::Session => {}
            Retry::Send(tag) => self.retry(tag),
            Retry::System(id) => {
                if self.system_retry.as_ref().is_some_and(|(active, _)| *active == id) {
                    let (_, request) = self.system_retry.take().unwrap();
                    self.send_system(*request);
                }
            }
        }
    }

    fn apply_system_result(
        &mut self, result: Result<Vec<SystemData>, Error>, failure: &'static str,
        mut retry: Option<Box<SystemRequest>>, store: &mut Store, shell: &mut Shell, platform: &Platform,
    ) {
        match result {
            Ok(updates) => {
                for update in updates {
                    self.apply_system(update, store, shell, platform, &mut retry);
                }
            }
            Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
            Err(error) => {
                if failure == crate::system_data::SAVE_AGENT_FAILED { shell.crew.create_failed(); }
                self.show_system_error(error, failure, retry);
            }
        }
    }

    pub fn drain(
        &mut self,
        store: &mut Store,
        ui: &mut Ui,
        graphics: &mut Graphics,
        image_delivery: &mut u64,
        platform: &Platform,
        shell: &mut Shell,
        now: f64,
    ) -> bool {
        let mut redraw = false;
        if let Some((_, opened)) = self.net.take_chat().filter(|(generation, _)| self.visible && *generation == self.generation) {
            self.chat_open = ChatOpen::Idle;
            match opened {
                Ok(worker) => self.chat = Some(ChatInbox::live(worker)),
                Err(error) if error.kind == ErrorKind::SignedOut => self.sign_out(store, shell),
                Err(error) => {
                    self.chat_unavailable = Some(error.kind.unavailable_label().unwrap_or(LOAD_FAILED));
                    if self.chat_unavailable == Some(LOAD_FAILED) { self.show_error(error, LOAD_FAILED); }
                }
            }
            redraw = true;
        }
        while let Ok(message) = self.net.messages.try_recv() {
            match message {
                Message::EventState(state) => {
                    self.event_state = state;
                    shell.alerts.live_events(state, now);
                }
                Message::Refresh(Update::SignedOut) => self.sign_out(store, shell),
                Message::Refresh(mut update) => {
                    let was_signed_in = store.auth == Auth::SignedIn;
                    if let Update::Sessions(Ok(rows)) = &mut update {
                        if let Some(key) = &self.selected {
                            let resumed = store.session(&key.node, &key.session).is_some_and(|row| row.ended_at.is_some())
                                && rows.iter().any(|row| row.id == key.session && row.node_id == key.node && row.ended_at.is_none());
                            if resumed {
                                self.reopen();
                            }
                        }
                        self.visibility.retain_mut(|pending| pending.overlay(rows));
                        if let Some(pending) = &mut self.session_action {
                            pending.overlay(rows);
                        }
                        for starting in self.starting.iter_mut().rev() {
                            starting.preserve(rows);
                        }
                        shell.sessions_changed();
                        if matches!(shell.route, Route::Project { .. }) { shell.project.request_chats(); }
                    }
                    if matches!(update, Update::Projects(Ok(_))) {
                        shell.session_tools.refresh();
                    }
                    if matches!(update, Update::Limits(Ok(_)) | Update::Nodes(Ok(_))) {
                        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default().as_millis() as u64;
                        self.system_notices.observe(&update, store, now_ms, |notice| {
                            if self.notifications_enabled && self.system_preferences[notice.kind as usize] {
                                self.notices.enqueue(Notice::System(notice), self.focused, self.selected.as_ref(),
                                    || notify::request_permission(platform).is_ok(), |notice| post(platform, notice));
                            }
                        });
                    }
                    store.apply_refresh(update);
                    shell.alerts.machine_offline(store.offline());
                    if !was_signed_in && store.auth == Auth::SignedIn && self.selected.is_some() {
                        self.reopen();
                    }
                }
                Message::ChatDetails(generation, outcome)
                    if generation == self.chat_read_generation =>
                {
                    self.chat_reads.details_pending = false;
                    match outcome {
                        Ok(details) => self.chat_reads.details = Some(details),
                        Err(error) => {
                            self.chat_reads.details_failed = true;
                            self.chat_reads.details_unavailable = error.kind.unavailable_label();
                            if self.chat_reads.details_unavailable.is_none() {
                                self.show_error(error, "Couldn't load chat details");
                            }
                        }
                    }
                }
                Message::ChatEarlier(generation, outcome)
                    if generation == self.earlier_generation =>
                {
                    self.chat_reads.earlier_pending = false;
                    match outcome {
                        Ok(mut page) => {
                            if let Some(chat) = &mut self.chat {
                                for row in &page.rows {
                                    note_file_hints(&mut chat.file_hints, &mut chat.commands_revision, row);
                                }
                            }
                            self.chat_reads.before = Some(page.before);
                            page.rows.append(&mut self.chat_reads.earlier);
                            self.chat_reads.earlier = page.rows;
                        }
                        Err(error) => {
                            self.chat_reads.earlier_failed = true;
                            self.chat_reads.earlier_unavailable = error.kind.unavailable_label();
                            if self.chat_reads.earlier_unavailable.is_none() {
                                self.show_error(error, "Couldn't load earlier messages");
                            }
                        }
                    }
                }
                Message::ChatOptions(generation, options) if generation == self.chat_read_generation => {
                    if self.chat_reads.options.is_empty() { self.chat_reads.options = options; }
                }
                Message::ChatAgents(generation, missing) if generation == self.chat_read_generation => self.chat_reads.missing_agents = missing,
                Message::ChatOmpRoles(generation, roles) if generation == self.chat_read_generation => self.chat_reads.omp_roles = roles,
                Message::ChatOptions(..) | Message::ChatAgents(..) | Message::ChatOmpRoles(..) => {}
                Message::ChatFile(generation, path, result) if generation == self.chat_read_generation => {
                    if let Some((_, file)) = self.chat_reads.file.as_mut().filter(|(opened, _)| *opened == path) {
                        *file = Some(result);
                    }
                }
                Message::ChatDetails(..) | Message::ChatEarlier(..) | Message::ChatFile(..) => {}

                #[cfg(target_os = "ios")]
                Message::Push(kind, endpoint, result) => {
                    use app_core::intents::Kind as Push;
                    let current = self.push_endpoint.as_deref() == Some(endpoint.as_ref());
                    match kind {
                        Push::SubscribePush if current && self.notifications_enabled => {
                            self.push_registration = if result.is_ok() { PushRegistration::Active } else { PushRegistration::Failed };
                            if result.is_ok() && self.local_preferences != [true, true] {
                                self.push_events_pending = self.push_action(Push::SetPushEvents { preferences: self.local_preferences });
                            }
                        }
                        Push::SetPushEvents { preferences } if current => {
                            self.push_events_pending = false;
                            if result.is_ok() {
                                for kind in LOCAL_NOTICES {
                                    let index = notice_index(kind);
                                    if preferences[index] != self.local_preferences[index] {
                                        let path = self.notification_preference.with_file_name(local_notice_file(kind));
                                        if save_switch(&path, !preferences[index]).is_err() {
                                            self.show_error(ErrorKind::Storage.into(), "Couldn't save notification settings on this device");
                                        }
                                    }
                                }
                                self.local_preferences = preferences;
                            }
                        }
                        Push::UnsubscribePush if current && self.push_disabling => {
                            self.push_disabling = false;
                            if result.is_ok() {
                                self.push_registration = PushRegistration::Registering;
                                if save_switch(&self.notification_preference, false).is_ok() {
                                    self.notifications_enabled = false;
                                } else {
                                    self.push_registration = PushRegistration::Failed;
                                    self.show_error(ErrorKind::Storage.into(), "Couldn't save notification settings");
                                }
                            }
                        }
                        Push::TestPush if current && self.notification_test == settings::NotificationTest::Pending => {
                            self.notification_test = if result.is_ok() { settings::NotificationTest::Sent } else { settings::NotificationTest::Idle };
                            if matches!(&result, Err(error) if error.kind == ErrorKind::Status(410)) {
                                if self.notifications_enabled && !self.push_disabling {
                                    self.register_push(platform);
                                }
                                continue;
                            }
                        }
                        _ => {}
                    }
                    if let Err(error) = result {
                        self.show_error(error, "Couldn't update push notifications");
                    }
                }
                Message::Notice(key, kind) if self.notifications_enabled && !cfg!(target_os = "ios") && self.local_preferences[notice_index(kind)] => {
                    let title = store.session(&key.node, &key.session).map_or_else(|| "Chat".into(), |row| app_ui::shell::session_label(row).into());
                    self.notices.enqueue(
                        Notice::Chat { key, title, kind },
                        self.focused,
                        self.selected.as_ref(),
                        || notify::request_permission(platform).is_ok(),
                        |notice| post(platform, notice),
                    )
                }
                Message::Notice(..) => {}
                Message::IntentRecorded(tag, id) => {
                    if let Some(send) = self.sends.iter_mut().find(|send| send.tag == tag) {
                        send.id = Some(id);
                        if matches!(send.operation(), Some(Operation::Prompt { .. })) {
                            self.draft_receipts.push(tag);
                        }
                    }
                }
                Message::RecoveredPrompt(prompt) => {
                    self.next_send = self.next_send.wrapping_add(1);
                    self.sends.push(Sending {
                        tag: self.next_send,
                        key: ChatKey { node: prompt.node, session: prompt.session },
                        operation: PendingSend::Restored { text: prompt.text, files: prompt.files },
                        id: Some(prompt.id),
                        source: None,
                        state: SendState::Pending,
                        error: None,
                    });
                }
                Message::RecoveredResult(id, result) => {
                    if let Some(send) = self.sends.iter_mut().find(|send| send.id == Some(id)) {
                        send.error = send.finish(Some(id), result).err();
                        if let Some(error) = send.error.clone().filter(|_| self.selected.as_ref() != Some(&send.key) || !self.visible) {
                            let tag = send.tag;
                            self.show_send_error(error, "Couldn't send a message", tag);
                        }
                    }
                }
                Message::Intent { tag, id, mut result } => {
                    if let Some(i) = self.sends.iter().position(|send| send.tag == tag) {
                        let send = &mut self.sends[i];
                        // The message left the queue by itself before "send now" arrived: it is sent.
                        if matches!(send.operation(), Some(Operation::Queue { send_now: true, .. }))
                            && matches!(&result, Err(error) if error.kind == ErrorKind::NeedsUpdate)
                        {
                            result = Ok(());
                        }
                        let follow_up = send.finish(id, result);
                        if let Err(error) = follow_up {
                            let text = send
                                .operation()
                                .map_or("Couldn't send a Crew message", failure_text);
                            send.error = Some(error.clone());
                            if let Some(Operation::EditQueue { id, text }) = send.operation() {
                                self.failed_queue_edits.push((send.key.clone(), id.clone(), text.clone()));
                            }
                            if self.selected.as_ref() != Some(&send.key) || !self.visible {
                                self.show_send_error(error, text, tag);
                            }
                        } else if !matches!(send.operation(), Some(Operation::Prompt { .. })) && send.restored_prompt().is_none() {
                            let send = self.sends.remove(i);
                            if self.selected.as_ref() == Some(&send.key) {
                                if let Some(chat) = &mut self.chat {
                                    if let Some(Operation::Queue { id, .. }) = send.operation() {
                                        chat.controls.queue.retain(|entry| entry.id != *id);
                                    } else if let Some(Operation::EditQueue { id, text }) = send.operation() {
                                        if let Some(row) = chat.controls.queue.iter_mut().find(|row| row.id == *id) { row.text.clone_from(text); }
                                    } else if let Some(Operation::Configure { key, value }) = send.operation() {
                                        if let Some(option) = chat.configuration.iter_mut().find(|option| option.id == *key) {
                                            value.apply(option);
                                        }
                                    } else if let Some(id) =
                                        send.operation().and_then(Operation::request_id)
                                    {
                                        chat.controls.requests.retain(|request| &*request.id != id);
                                    }
                                }
                            }
                            if let Ok(Some(prompt)) = follow_up {
                                self.send_to(send.key, *prompt, None);
                            }
                        }
                    }
                }
                Message::Error(error) => self.show_error(error, "Couldn't connect to the gateway"),
                Message::SessionChanged(command, result) => {
                    self.finish_session_action(command, result, store, shell)
                }
                Message::Visibility(change, result) => {
                    if let Some(index) = self
                        .visibility
                        .iter()
                        .position(|pending| pending.change == change)
                    {
                        if result.is_ok() {
                            self.visibility[index].accepted = true;
                        } else {
                            self.visibility.remove(index).rollback(store);
                        }
                        shell.visibility.finish(change, result);
                        shell.build.invalidate();
                    }
                }
                Message::CheckoutDirty => shell.session_tools.refresh(),
                Message::Checkout(target, git, links) => {
                    shell.session_tools.loaded(&target, git, links)
                }
                Message::GitChanged(target, action, result) => {
                    if let Some(message) = shell.session_tools.changed(&target, action, result) {
                        self.next_hud = self.next_hud.wrapping_add(1);
                        shell.alerts.hud_success(message, self.next_hud);
                    }
                }
                Message::LaunchRead(generation, node, request, result) if store.auth == Auth::SignedIn => {
                    use app_ui::shell::new_session::{Data, Read};
                    if let (Read::Options(target), Ok(Data::Options(options, ..))) = (&request, &result) {
                        store.views.remember(View::Options(node, target.clone(), options.clone()));
                    }
                    shell.new_sheet.finish_read(generation, request, result);
                }
                Message::LaunchList(node, read, result) if store.auth == Auth::SignedIn => {
                    shell.new_sheet.finish_lists(&node, read, result);
                }
                Message::LaunchAgents(node, agents) if store.auth == Auth::SignedIn => {
                    shell.new_sheet.finish_agents(&node, agents);
                }
                Message::LaunchIdentities(identities) if store.auth == Auth::SignedIn => {
                    shell.new_sheet.finish_identities(identities);
                }
                Message::LaunchRead(..) | Message::LaunchList(..) | Message::LaunchAgents(..) | Message::LaunchIdentities(..) => {}
                Message::StartRecovered(node, input) => {
                    let start = crate::launch::Starting::recover(node, input, shell, store);
                    let selected = self.selected.as_ref().is_some_and(|key| key.session.as_ref() == start.id());
                    let unregistered = !start.registered();
                    self.starting.push(start);
                    if selected && unregistered { self.reopen(); }
                }
                Message::StartRecorded(id) => {
                    if let Some(starting) = self.starting.iter().find(|item| item.id() == &*id) {
                        starting.record(shell);
                    }
                }
                Message::Started(id, result) => {
                    if let Some(starting) = self.starting.iter_mut().find(|item| item.id() == &*id)
                    {
                        match result {
                            Ok(row) => starting.accept(row, shell, store),
                            Err(error) => {
                                starting.failed = true;
                                shell.new_sheet.finish_start(&id, Err(error));
                            }
                        }
                    }
                }
                Message::History(Ok(history)) if store.auth == Auth::SignedIn => {
                    store.append_history(history.sessions);
                    shell.build.finish_history(Ok(history.next));
                }
                Message::History(Err(error)) if store.auth == Auth::SignedIn => {
                    shell.build.finish_history(Err(error))
                }
                Message::History(_) => {}
                Message::Terminal(tag, result) => {
                    if let Some(error) = self.terminal.accept(tag, result, store, shell, &self.net) {
                        if error.kind == ErrorKind::SignedOut {
                            self.sign_out(store, shell);
                        } else {
                            self.show_error(error, "Couldn't update the terminal");
                        }
                    }
                }
                Message::System(result) => self.apply_system_result(result, "Couldn't load the gateway view", None, store, shell, platform),
                Message::SystemAction(result, failure, retry) if store.auth == Auth::SignedIn => {
                    self.apply_system_result(result, failure, retry, store, shell, platform);
                }
                Message::SystemAction(..) => {},
                Message::CrewOpened(tag, thread) => {
                    if let Some(send) = self.sends.iter_mut().find(|send| send.tag == tag) {
                        if send.key.session.is_empty() {
                            shell.crew.thread_started(&thread);
                            if matches!(&shell.route, Route::Thread { id, .. } if id.as_ref() == crew::STARTING) {
                                shell.navigate(Route::Thread { id: thread.clone(), context: None });
                            }
                        }
                        send.key.session = thread.clone();
                    }
                }
                Message::CrewPosted(tag, id, result) => {
                    let Some(index) = self.sends.iter().position(|send| send.tag == tag) else {
                        continue;
                    };
                    if id.is_some() {
                        self.draft_receipts.push(tag);
                    }
                    if let Err(error) = self.sends[index].finish(id, result) {
                        self.sends[index].error = Some(error.clone());
                        let key = &self.sends[index].key;
                        if !key.session.is_empty() && matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(503)) {
                            shell.crew.thread_read_failed(key.session.clone(), "This thread’s machine is offline");
                        }
                        // On its own page the message itself says so.
                        let shown = matches!(&shell.route, Route::Thread { id, .. } if self.sends[index].for_thread(id));
                        if !shown || !self.visible { self.show_send_error(error, "Couldn't send a Crew message", tag); }
                    } else {
                        let send = self.sends.remove(index);
                        if let Some((thread, feed)) = &mut self.crew_items {
                            if *thread == send.key.session { feed.posted(send.crew_post().unwrap_or_default().0); }
                        }
                        if send.source.is_some() && send.source.as_ref() == self.selected.as_ref() {
                            self.next_hud = self.next_hud.wrapping_add(1);
                            shell.alerts.hud_success("Sent to Crew", self.next_hud);
                        }
                    }
                }
            }
            redraw = true;
        }
        self.open_registered_chat();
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
                        CachedChat::new(key.node.clone(), key.session.clone(), Vec::with_capacity(256)),
                    );
                    CachedChat::trim(&mut store.cached_chats, true);
                    &mut store.cached_chats[0].rows
                }
            };
            let sends = &mut self.sends;
            match chat.drain(ui, rows, |id| sends.retain(|send| send.id != Some(id))) {
                Ok(count) => {
                    if let Some(before) = chat.history_before.take() {
                        self.earlier_generation = self.earlier_generation.wrapping_add(1);
                        self.chat_reads.before = before.map(Some);
                        self.chat_reads.earlier.clear();
                        self.chat_reads.earlier_pending = false;
                        self.chat_reads.earlier_failed = false;
                        self.chat_reads.earlier_unavailable = None;
                    }
                    redraw |= count > 0;
                }
                Err(error) if error.kind == ErrorKind::SignedOut => {
                    self.sign_out(store, shell);
                    redraw = true;
                }
                Err(error) => {
                    self.keep_composer();
                    self.chat_unavailable = Some(error.kind.unavailable_label().unwrap_or(LOAD_FAILED));
                    if self.chat_unavailable == Some(LOAD_FAILED) {
                        self.show_error(error, LOAD_FAILED);
                    }
                    redraw = true;
                }
            }
        }
        self.starting.retain(|start| !start.settled(store));
        let current_rows = self.selected.as_ref().and_then(|key| {
            store.cached_chats.iter_mut().find(|chat| chat.node == key.node && chat.session == key.session)
        });
        let earlier = &mut self.chat_reads.earlier;
        let mut current = current_rows.map(|chat| &mut chat.rows);
        match self.images.drain(self.generation, graphics, image_delivery, |file| {
            let rows = earlier.iter_mut().chain(current.iter_mut().flat_map(|rows| rows.iter_mut()));
            apply_file_preview(rows, file)
        }) {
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
        self.sync_system(store, shell, platform);
        keep_last_chat(&mut self.saved_chat, shell, || self.notification_preference.with_file_name(LAST_CHAT));
        let session = match &shell.route {
            Route::Session { machine, id, .. } if store.auth == Auth::SignedIn => {
                store.session(machine, id)
            }
            _ => None,
        };
        shell.session_tools.select(session);
        if self.visible && store.auth == Auth::SignedIn {
            use app_ui::shell::new_session::Read;
            shell.new_sheet.restore(store);
            shell.new_sheet.save_choice(|view| self.net.command(Command::RememberView(view)));
            if shell.new_sheet.needs_identities() && self.net.command(Command::LaunchIdentities) {
                shell.new_sheet.requested_identities();
            }
            while let Some(node) = shell.new_sheet.next_agents(store) {
                redraw = true;
                if !self.net.command(Command::LaunchAgents(node.clone())) {
                    shell.new_sheet.finish_agents(&node, Err(ErrorKind::Unreachable.into()));
                }
            }
            while let Some(node) = shell.new_sheet.next_lists(store) {
                redraw = true;
                if !self.net.command(Command::LaunchLists(node.clone())) {
                    for read in [Read::Recent, Read::Found] {
                        shell.new_sheet.finish_lists(&node, read, Err(ErrorKind::Unreachable.into()));
                    }
                }
            }
            if let Some((generation, node, request)) = shell.new_sheet.next_read(store) {
                if !self
                    .net
                    .command(Command::LaunchRead(generation, node, request.clone()))
                {
                    shell.new_sheet.finish_read(
                        generation,
                        request,
                        Err(ErrorKind::Unreachable.into()),
                    );
                }
                redraw = true;
            }
        }
        if self.visible
            && store.auth == Auth::SignedIn
            && matches!(shell.route, Route::Sessions { .. } | Route::Session { .. })
        {
            if let Some(before) = shell.build.take_history_request() {
                if !self.net.command(Command::History(before)) {
                    shell
                        .build
                        .finish_history(Err(ErrorKind::Unreachable.into()));
                }
                redraw = true;
            }
        }
        redraw | self.show_failure(shell)
    }

    fn sign_out(&mut self, store: &mut Store, shell: &mut Shell) {
        self.failure = None;
        self.system_retry = None;
        self.reset_chat_reads();
        self.net.invalidate();
        self.chat = None;
        self.chat_open = ChatOpen::Idle;
        self.starting.clear();
        self.visibility.clear();
        self.session_action = None;
        shell.reset_session_actions();
        shell.visibility = Default::default();
        shell.new_sheet.reset();
        shell.session_tools.select(None);
        self.sends.clear();
        self.failed_queue_edits.clear();
        self.draft_receipts.clear();
        shell.sessions_changed();
        shell.build.clear_history();
        self.generation = self.generation.wrapping_add(1);
        self.notices.pending.clear();
        #[cfg(target_os = "ios")]
        {
            if (crate::apple::keychain::STORAGE.save)(&self.push_key, None).is_err() {
                self.show_error(ErrorKind::Storage.into(), "Couldn't clear this device's push subscription");
            }
            self.push_endpoint = None;
            self.push_registration = PushRegistration::Registering;
            self.push_disabling = false;
            self.notices.permission = Permission::Unknown;
        }
        self.system_route = None;
        self.crew_requested = false;
        self.crew_items = None;
        self.crew_answer = None;
        self.crew_poll = None;
        self.login_due = None;
        self.connection_login = None;
        shell.crew.unavailable();
        shell.project.connect();
        shell.system = app_ui::system::System::default();
        shell.alerts = Default::default();
        self.system_notices = Default::default();
        self.notices.pending.clear();
        store.apply_refresh(Update::SignedOut);
        let sizes = shell.terminal.sizes();
        shell.terminal = Default::default();
        shell.terminal.set_sizes(sizes.unwrap_or_default());
        self.sync_terminal(store, shell);
    }

    pub fn prewarm_chat(&self, width: f32) -> Option<&ChatInbox> {
        self.chat_text.as_ref()?.set_width(width);
        self.chat.as_ref()
    }

    pub fn prepare_attachments(
        &mut self,
        target: crate::image_worker::AttachmentTarget,
        media: pxui_host::ClipboardMedia,
        slots: usize,
        bytes: u64,
    ) -> bool {
        if self.images.attach(target, media, slots, bytes) {
            return true;
        }
        self.show_error(
            ErrorKind::Unreachable.into(),
            "Couldn’t load attachments. Try again.",
        );
        false
    }

    pub fn take_attachments(&self) -> Option<(crate::image_worker::AttachmentTarget, Result<Vec<app_core::images::Attachment>, Error>)> {
        self.images.take_attachments()
    }

    /// Loads the full outputs the chat's open steps ask for, and hands them over.
    pub fn sync_outputs(&mut self, rows: &mut app_ui::chat::LiveRows) -> bool {
        let mut answered = false;
        while let Some((sha, loaded)) = self.images.take_output() {
            rows.output(&sha, loaded);
            answered = true;
        }
        if let Some(chat) = self.selected.as_ref().filter(|_| self.visible) {
            if let Some(full) = rows.want_output() {
                // The worker takes one job at a time; a full inbox keeps the request for a later frame.
                if !self.images.output(chat, full.clone()) { rows.keep_wanting(full); }
            }
        }
        answered
    }

    /// Loads what the open Crew `thread`, or else the open chat, shows.
    pub fn request_images(&mut self, drafts: &[app_core::images::Attachment], graphics: &Graphics, ui: &pxui::Ui, thread: Option<ChatKey>) {
        let key = thread.as_ref().or(self.selected.as_ref());
        if key.is_some() || !drafts.is_empty() {
            if self.visible {
                if let Err(error) = self.images.request(self.generation, key, drafts, graphics, ui) {
                    self.show_error(error, "Couldn't load the attachment");
                }
            }
        }
    }
}

fn apply_file_preview<'a>(
    rows: impl Iterator<Item = &'a mut Row>,
    preview: &app_core::conversation::Attachment,
) -> bool {
    let mut changed = false;
    for row in rows {
        for file in row.image.iter_mut().chain(&mut row.attachments).filter(|file| file.sha == preview.sha) {
            if file.name.is_empty() {
                file.name.clone_from(&preview.name);
                changed = true;
            }
            if file.size.is_none() {
                file.size = preview.size;
                changed = true;
            }
        }
    }
    changed
}

#[test]
fn runtime_forks_chat_text_only_when_selecting_a_chat() {
    use app_core::{auth::TokenStorage, client::Client, gateway::Gateway};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", listener.local_addr().unwrap()), "", "fixture").unwrap();
    let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t"));
    let storage = TokenStorage { save: |_, _| Ok(()), load: |_| Ok(None) };
    let client = Client::new(gateway.clone(), storage).unwrap();
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    drop(listener);
    let mut runtime = Runtime::start(
        Arc::new(|| {}),
        crate::startup::Setup { gateway, data, snapshot_sign_in: None },
        crate::startup::Ready { client, storage, sessions: None },
        "fixture@example.test".into(),
    ).unwrap();
    let mut store = Store::default();
    assert!(runtime.chat_text.is_none());
    assert!(!runtime.select(&mut ui, &mut store, None));
    assert!(runtime.chat_text.is_none());
    assert!(runtime.select(&mut ui, &mut store, Some(("fixture", "chat"))));
    assert!(runtime.chat_text.is_some());
}

#[test]
fn new_chat_shows_prompt_composer_and_progress_before_the_owner_registers_it() {
    use app_core::{auth::TokenStorage, client::Client, gateway::Gateway, readers::launch::Start};
    use pxui::{FrameIn, Role, testing};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", listener.local_addr().unwrap()), "", "fixture").unwrap();
    let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t"));
    let storage = TokenStorage { save: |_, _| Ok(()), load: |_| Ok(None) };
    let client = Client::new(gateway.clone(), storage).unwrap();
    let mut live = Runtime::start(
        Arc::new(|| {}),
        crate::startup::Setup { gateway, data, snapshot_sign_in: None },
        crate::startup::Ready { client, storage, sessions: None },
        "fixture@example.test".into(),
    ).unwrap();
    let mut store = Store::default();
    store.auth = Auth::SignedIn;
    let mut app = app_ui::AppUi::new(app_ui::parse("/sessions").unwrap());
    let start = Start {
        id: "session-0123456789abcdef0123456789abcdef".into(), directory: "/fixture".into(), harness: "claude".into(),
        transport: "acp".into(), first_message: "First prompt".into(), ..Start::default()
    };
    let mut row = start.provisional("desk");
    row.launch_step = app_core::store::LaunchStep::Startup;
    assert!(live.start_session(app.shell_mut(), &mut store, "desk".into(), start));
    let route = app.shell().route.clone();
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    assert!(live.select(&mut ui, &mut store, Some(("desk", &row.id))));
    assert!(live.chat_open == ChatOpen::WaitingForStart);
    live.starting[0].preserve(&mut store.sessions);
    live.open_registered_chat();
    assert!(live.chat_open == ChatOpen::WaitingForStart);
    assert!(live.net.take_chat().is_none());

    let mut view = crate::live_view::LiveView::default();
    view.select(live.selected.as_ref());
    let images = pxui::images::Images::default();
    view.prepare(&store, &mut live, &route, 0.0);
    ui.frame(&FrameIn::new(900.0, 600.0), &mut |ui| {
        app.frame_with_session(ui, &store, &mut |ui, selected, part| {
            if matches!(part, app_ui::shell::ChatPart::Chat(_)) { view.draw(ui, &store, &live, &images, selected, part); }
        });
    }).unwrap();
    assert!(testing::find(&ui, Role::Label, "First prompt").is_some());
    assert!(testing::find(&ui, Role::Label, "Starting Claude").is_some());
    assert!(testing::find(&ui, Role::TextArea, "Message").is_some());
    assert!(live.chat_unavailable().is_none());

    // The session list can reach the app before the creation response.
    let mut rows = vec![row];
    live.starting[0].preserve(&mut rows);
    store.sessions = rows;
    live.open_registered_chat();
    assert!(live.chat_open == ChatOpen::Opening);
    let generation = live.generation;
    live.open_registered_chat();
    assert_eq!(live.generation, generation);
}

#[test]
fn undecodable_preview_keeps_the_attachment_filename_and_byte_count() {
    use app_core::auth::TokenStorage;
    use app_core::conversation::Attachment;
    use app_core::gateway::Gateway;
    use app_core::images::{ImageWorker, Preview};
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", listener.local_addr().unwrap()), "", "fixture").unwrap();
    let server = std::thread::spawn(move || {
        let (mut wire, _) = listener.accept().unwrap();
        let mut request = BufReader::new(&mut wire);
        let mut line = String::new();
        loop {
            assert_ne!(request.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" { break; }
            line.clear();
        }
        wire.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot image").unwrap();
    });
    let mut client = app_core::client::Client::new(gateway, TokenStorage {
        load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))), save: |_, _| Ok(()),
    }).unwrap();
    let sha = "e".repeat(64);
    let preview = ImageWorker::default().preview(&mut client, "desk", "chat", &sha, (&sha, 0), [126; 2]).unwrap();
    let Preview::File(file) = preview else { panic!("invalid image produced pixels") };
    let mut row = Row { attachments: vec![Attachment {
        sha: sha.into(), name: "broken.jpg".into(), size: None, file: true,
    }], ..Row::default() };
    assert!(apply_file_preview(std::iter::once(&mut row), &file));
    assert_eq!(row.attachments[0].name.as_ref(), "broken.jpg");
    assert_eq!(row.attachments[0].size, Some(9));
    server.join().unwrap();
}

pub(super) fn failure_text(operation: &Operation) -> &'static str {
    match operation {
        Operation::Prompt { .. } | Operation::RepeatPrompt { .. } => "Couldn't send a message",
        Operation::Goal(_) => "Couldn't update the goal",
        Operation::Configure { .. } => "Couldn't change the chat setting",
        Operation::Queue { send_now: true, .. } => "Couldn't send the queued message",
        Operation::Queue {
            send_now: false, ..
        } => "Couldn't remove the queued message",
        Operation::EditQueue { .. } => "Couldn't edit the queued message",
        Operation::Stop(_) => "Couldn't stop the agent",
        Operation::StopHelper(_) => "Couldn't stop the subagent",
        Operation::ContinueWith(_) => "Couldn't switch the agent",
        _ => "Couldn't send the answer",
    }
}

fn note_file_hints(paths: &mut Vec<Box<str>>, revision: &mut u64, row: &Row) {
    let before = paths.len();
    for path in &row.diffs {
        if !path.is_empty() && !paths.contains(path) {
            paths.push(path.clone());
        }
    }
    if before != paths.len() {
        *revision = revision.wrapping_add(1);
    }
}

#[cfg(test)]
#[test]
fn runtime_notification_settings_distinguish_os_and_apns_status() {
    use Permission::{Denied, Granted, Requested, Unknown};
    use PushRegistration::{Active, Failed, Registering};

    assert_eq!(push_status(true, true, Unknown, Registering), "Notification permission is required");
    assert_eq!(push_status(true, true, Requested, Registering), "Waiting for notification permission");
    assert_eq!(push_status(true, true, Denied, Registering), "Allow notifications in iOS Settings");
    assert_eq!(push_status(true, true, Granted, Registering), "Registering this device");
    assert_eq!(push_status(true, true, Granted, Active), "Push notifications are active");
    assert!(push_status(true, true, Granted, Failed).contains("Registration failed"));
    assert!(push_status(true, false, Granted, Registering).contains("unavailable"));
    assert_ne!(local_notice_file(Kind::NeedsYou), local_notice_file(Kind::Finished));
}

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
    let notice = |id: &str| Notice::Chat {
        key: ChatKey {
            node: "desk".into(),
            session: id.into(),
        },
        title: "Fixture chat".into(),
        kind: Kind::Finished,
    };
    let Notice::Chat { key: active, .. } = notice("focused") else { unreachable!() };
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
        let Notice::Chat { key, .. } = notice else { unreachable!() };
        posted.push(key.session)
    });
    assert_eq!(posted, [Box::<str>::from("other")]);
}

#[cfg(test)]
#[test]
fn runtime_suppresses_system_alerts_if_the_window_regains_focus_before_permission() {
    let mut notices = Notices::default();
    let notice = Notice::System(system_notices::SystemNotice {
        kind: SystemKind::Offline, tag: "offline:desk".into(),
        title: "Desk Mac went offline".into(), body: "Fixture".into(),
    });
    notices.enqueue(notice, false, None, || true, |_| panic!("posted before permission"));
    assert_eq!(notices.pending.len(), 1);
    notices.permission(true, true, None, |_| panic!("posted while focused"));
    assert!(notices.pending.is_empty());
}

#[cfg(test)]
#[test]
fn runtime_notification_with_an_invalid_session_link_never_requests_permission() {
    let mut notices = Notices::default();
    for (node, session) in [("", "chat"), ("desk", "chat?review=1")] {
        notices.enqueue(
            Notice::Chat {
                key: ChatKey {
                    node: node.into(),
                    session: session.into(),
                },
                title: "Fixture chat".into(),
                kind: Kind::NeedsYou,
            },
            false,
            None,
            || panic!("a notification without a valid target requested permission"),
            |_| panic!("posted a notification without a valid target"),
        );
    }
    assert!(notices.pending.is_empty());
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
        operation: PendingSend::Chat(Operation::Prompt {
            text: "fixture prompt".into(),
            files: vec!["report.pdf".into()],
            steer: false,
            image_supported: None,
        }, None),
        source: None,
        id: None,
        state: SendState::Pending,
        error: None,
    };
    let error = Error {
        kind: ErrorKind::Status(500),
        trace: Some("fixture-trace".into()),
    };
    let received = send.finish(Some(id), Err(error)).err().unwrap();
    assert_eq!(received.trace.as_deref(), Some("fixture-trace"));
    assert!(send.state == SendState::Retry);
    assert_eq!(send.id, Some(id));
    assert!(
        matches!(send.operation(), Some(Operation::Prompt { text, files, .. }) if &**text == "fixture prompt" && files.len() == 1 && files[0].name() == "report.pdf")
    );
}

#[cfg(test)]
#[test]
fn the_next_launch_knows_the_last_chat() {
    let path = std::env::temp_dir().join(format!("agentpack-last-chat-{}", std::process::id()));
    let opened = Some(("desk".into(), "session-1".into()));
    let mut shell = Shell::new(Route::Session { machine: "desk".into(), id: "session-1".into(), filters: Default::default() });
    shell.last_chat = opened.clone();
    keep_last_chat(&mut None, &mut shell, || path.clone());
    let mut saved = read_last_chat(&path);
    std::fs::remove_file(&path).unwrap();
    let mut next = Shell::new(Route::Sessions { filters: Default::default() });
    keep_last_chat(&mut saved, &mut next, || path.clone());
    assert_eq!(next.last_chat, opened);
    assert!(!path.exists(), "an unchanged chat is not written again");
}

#[test]
fn retry_prompt_waits_for_a_successful_stop() {
    let mut send = Sending {
        tag: 1,
        key: ChatKey { node: "desk".into(), session: "chat".into() },
        operation: PendingSend::Chat(Operation::Stop(None), Some(Box::new(Operation::Prompt {
            text: "try again".into(), files: Vec::new(), steer: false, image_supported: None,
        }))),
        id: None,
        source: None,
        state: SendState::Pending,
        error: None,
    };
    assert!(send.finish(None, Err(ErrorKind::Status(409).into())).is_err());
    assert!(matches!(send.finish(None, Ok(())).ok().flatten().as_deref(), Some(Operation::Prompt { text, .. }) if text.as_ref() == "try again"));
    assert!(matches!(send.finish(None, Ok(())), Ok(None)));
}

#[cfg(all(test, feature = "counting", target_os = "linux"))]
#[test]
fn project_packages_draw_without_allocations() {
    mem_sys::set_peer(pxui::library_counter);
    let store = Store::default();
    let mut shell = Shell::new(app_ui::parse("/sessions/project/desk/%2Fcheckout").unwrap());
    shell.project.perf_fixture(app_ui::shell::project::Section::Packages);
    let mut ui = pxui::Ui::new(&app_ui::Theme::ui_desc()).unwrap();
    app_ui::Theme::open(false).unwrap().apply(&mut ui).unwrap();
    for i in 0..80 {
        mem_sys::local_reset();
        ui.frame(&pxui::FrameIn::new(1264., 807.).time(i as f64 / 30.), &mut |ui| { shell.frame(ui, &store); }).unwrap();
        if i >= 60 { assert_eq!(mem_sys::local_alloc_count(), 0); }
    }
    assert!(ui.repaint_at().is_none(), "idle repaint {:?}", ui.repaint_at());
}
