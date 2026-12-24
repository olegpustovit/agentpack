use app_core::drafts::Target as DraftTarget;
use crate::network::ChatKey;
use crate::runtime::{Runtime, SendState, Sending};
use app_core::auth::Auth;
use app_core::chat_controls::{GoalChange, Operation, QueuedPrompt};
use app_core::conversation::{Extra, Kind, Row};
use app_core::store::{LaunchStep, Request, SessionRow, Store};
use app_ui::{
    chat::{
        Answer, Ask, Asker, Changes, ChangesAction, ChatConfig, Composer, ComposerAction, ConfigAction, ConfigView, Context, Dock, Goal, GoalAction,
        helper_foot, helper_of, sent_message, Around, LiveRows, MessageAction, QueueEdit, Queued, RequestAction, Review, ReviewAction, Reviewed,
    },
    shell::{session_head::{harness_name, session_label, ChatHead}, ChatPart},
    crew::{self, Crew},
    kit, Route, SessionQuery,
    settings::Panes,
};
use pxui::images::Images;
use pxui::ui::{Node, Size};
use pxui::{Button, Label, Ui};

/// What a thread shows besides its head.
#[derive(Clone, Copy, Default)]
pub(super) struct CrewLog<'a> {
    pub feed: Option<&'a crate::system_data::CrewFeed>,
    pub asks: &'a [crew::Ask],
    pub ask_failed: bool,
    pub sends: &'a [Sending],
    pub earlier_pending: bool,
}

#[derive(Default)]
pub(super) struct LiveView {
    drafts: Vec<DraftSlot>,
    draft: Option<usize>,
    dock: Dock,
    shown_request: Option<Box<str>>,
    pub rows: LiveRows,
    commands_revision: Option<u64>,
    configuration: ChatConfig,
    loading: app_ui::LoadingRows,
    pub(super) earlier_loading: app_ui::LoadingRows,
    /// The details panel is open.
    details_open: bool,
    changes: Changes,
    goal_open: bool,
    goal: Goal,
    review: Review,
    review_open: bool,
    earlier_cursor: Option<u64>,
    recall_pending: bool,
    details_seq: Option<u64>,
    details_include_history: bool,
    working_since: Option<f64>,
}

struct DraftSlot {
    target: DraftTarget,
    composer: Composer,
    touched: bool,
    loaded: bool,
    clear_after: Option<u64>,
}

fn draft_account(store: &Store) -> Option<&str> {
    store.status.as_ref().filter(|status| status.authenticated && !status.email.is_empty())
        .map(|status| status.email.as_ref())
}

impl DraftSlot {
    /// How many files and bytes more fit in one message.
    fn room(&self) -> (usize, u64) {
        let files = self.composer.input().1;
        let bytes = files.iter().map(app_core::images::Attachment::resident_bytes).sum();
        (32usize.saturating_sub(files.len()), app_core::images::ATTACHMENT_LIMIT.saturating_sub(bytes))
    }

    fn save(&mut self, store: &Store, live: &Runtime) -> bool {
        self.touched = true;
        self.clear_after = None;
        draft_account(store).is_some_and(|account| live.drafts.save(account, &self.target, self.composer.saved_draft()))
    }
}

pub(super) enum Action {
    Compose(ComposerAction),
    Configure(ConfigAction),
    Queue(Box<str>, QueueEdit),
    Answer(RequestAction),
    /// Signs the open chat's agent in this way.
    SignIn(Box<str>),
    CrewAnswer(u64, Box<str>),
    /// Makes a thread with this member as the one its first message goes to.
    CrewStart(Box<str>),
    Retry(u64),
    /// Loads the chat again.
    Reopen,
    Navigate(Route),
    Changes(ChangesAction),
    Goal(GoalAction),
    Earlier(u64),
    ReloadDetails,
    OpenFile(Box<str>),
    CloseFile,
    Message(MessageAction),
    Review(ReviewAction),
}

// The line over the transcript that offers earlier history.
pub(super) fn draw_earlier(ui: &mut Ui, loading: &mut app_ui::LoadingRows, cursor: impl Into<Option<u64>>, reads: &crate::runtime::ChatReads) -> Option<Action> {
    if loading.lines(ui, reads.earlier_pending, "Loading earlier messages", 1) || reads.earlier_pending { return None; }
    if let Some(label) = reads.earlier_unavailable {
        ui.label(label, *kit::META);
        return None;
    }
    let Some(cursor) = cursor.into() else {
        ui.label("Beginning of conversation", *kit::META);
        return None;
    };
    if reads.earlier_failed { ui.label("Couldn't load earlier messages", kit::META.weight(600).color(kit::DANGER)); }
    kit::quiet(ui, "earlier", if reads.earlier_failed { "Retry" } else { "Load earlier messages" }).clicked.then_some(Action::Earlier(cursor))
}

// Messages on their way, as they will look once recorded. One that failed says so and offers Retry.
fn draw_sends(ui: &mut Ui, store: &Store, live: &Runtime) -> Option<Action> {
    let mut action = None;
    for send in sending(live) {
        ui.id(send.tag, |ui| { ui.column(Node::column().w(Size::Grow).padding(pxui::ui::Edges::ZERO.b(8.0)).gap(4.0), |ui| {
            if let Some(Operation::Prompt { text, files, .. }) = send.operation() {
                sent_message(ui, text, files.iter().map(|file| file.name()));
            } else if let Some((text, files)) = send.restored_prompt() {
                sent_message(ui, text, files.iter().map(|file| &**file));
            }
            if send.source.is_some() && send.state == SendState::Pending { ui.label("Sending to Crew", *kit::META); }
            let outdated = send.error.as_ref().is_some_and(|error| error.kind == app_core::client::ErrorKind::NeedsUpdate);
            let prompt = send.restored_prompt().is_some() || matches!(send.operation(), Some(Operation::Prompt { .. }));
            let retry = send.state == SendState::Retry && !outdated && (writable(store, live) || (composable(store, live) && prompt));
            if send.error.is_none() && !retry { return; }
            ui.row(Node::row().w(Size::Grow).gap(6.0).align(pxui::ui::Align::Center), |ui| {
                if let Some(error) = &send.error {
                    let words = if outdated { "Needs update" } else {
                        error.kind.outbox_reason().unwrap_or_else(|| send.operation().map_or("Couldn't send a message", crate::runtime::failure_text))
                    };
                    ui.label(words, kit::META.color(kit::DANGER));
                    app_ui::shell::copy_trace(ui, error.trace.as_deref());
                }
                if retry && kit::word(ui, "retry", "Retry").clicked { action = Some(Action::Retry(send.tag)); }
            });
        }); });
    }
    action
}

fn sending(live: &Runtime) -> impl Iterator<Item = &Sending> {
    live.sends.iter().filter(|send| (Some(&send.key) == live.selected.as_ref() || (send.source.is_some() && send.source.as_ref() == live.selected.as_ref()))
        && (send.error.is_some() || send.state == SendState::Retry || send.restored_prompt().is_some() || matches!(send.operation(), Some(Operation::Prompt { .. }))))
}

impl LiveView {
    pub fn select_cached(&mut self, node: &str, session: &str) {
        if self.draft.is_some_and(|i| {
            matches!(&self.drafts[i].target, DraftTarget::Session { node: prior, session: id }
                if prior.as_ref() == node && id.as_ref() == session)
        }) {
            return;
        }
        self.select_draft(Some(DraftTarget::Session { node: node.into(), session: session.into() }));
    }

    pub fn draw_cached(&mut self, ui: &mut Ui, store: &Store, images: &Images, route: &Route) -> Option<Route> {
        let Route::Session { machine, id, .. } = route else { return None };
        ui.label("Offline", Label::CAPTION);
        let chat = store.cached_chats.iter().find(|chat| chat.node == *machine && chat.session == *id)?;
        self.rows.set_progress(None);
        self.rows.prepare(&[], &chat.rows, "");
        self.rows.draw(ui, &[], &chat.rows, images, store, None)
    }

    pub fn select(&mut self, key: Option<&ChatKey>) {
        self.select_draft(key.map(|key| DraftTarget::Session { node: key.node.clone(), session: key.session.clone() }));
    }

    fn select_draft(&mut self, target: Option<DraftTarget>) {
        self.draft = target.map(|target| {
            self.drafts
                .iter()
                .position(|slot| slot.target == target)
                .unwrap_or_else(|| {
                    self.drafts.push(DraftSlot {
                        target, composer: Composer::default(), touched: false, loaded: false,
                        clear_after: None,
                    });
                    self.drafts.len() - 1
                })
        });
        // A phone would raise its keyboard over the chat.
        if let Some(i) = self.draft.filter(|_| !cfg!(target_os = "ios")) { self.drafts[i].composer.focus(); }
        self.rows = LiveRows::default();
        self.rows.time_of_day = Some(crate::system_data::time_of_day);
        self.commands_revision = None;
        self.configuration = ChatConfig::default();
        self.shown_request = None;
        self.loading = Default::default();
        self.earlier_loading = Default::default();
        self.changes = Changes::default();
        self.goal_open = false;
        self.goal = Goal::default();
        self.review = Review::default();
        self.review_open = false;
        self.earlier_cursor = None;
        self.recall_pending = false;
        self.details_seq = None;
        self.details_include_history = false;
        self.working_since = None;
    }

    pub fn crew_target(&mut self, route: &Route) {
        let current = self.draft.map(|i| &self.drafts[i].target);
        let next = match route {
            Route::Thread { id, .. } => {
                if matches!(current, Some(DraftTarget::Crew { thread: Some(thread), .. }) if thread == id) { return; }
                Some(DraftTarget::Crew { thread: Some(id.clone()), agent: None })
            }
            Route::NewThread { with } => {
                if matches!(current, Some(DraftTarget::Crew { thread: None, agent }) if agent == with) { return; }
                Some(DraftTarget::Crew { thread: None, agent: with.clone() })
            }
            _ if current.is_none() => return,
            _ => None,
        };
        self.select_draft(next);
    }

    pub fn draw_crew(
        &mut self,
        ui: &mut Ui,
        route: &Route,
        (crew, panes): (&mut Crew, &mut Panes),
        log: CrewLog<'_>,
        store: &Store,
        images: &Images,
    ) -> Option<Action> {
        let composer = self.draft.map(|i| &mut self.drafts[i].composer);
        let (id, context) = match route {
            Route::Thread { id, context } => (id.as_ref(), context.as_deref()),
            Route::NewThread { with } => {
                let (text, fresh) = composer?.first_message();
                let before = text.clone();
                if crew.draw_new_thread(ui, with.as_deref(), text, fresh) {
                    return crew.first_recipient(with.as_deref(), text).map(Action::CrewStart);
                }
                return (*text != before).then_some(Action::Compose(ComposerAction::Changed));
            }
            _ => return None,
        };
        let writable = crew.thread_unavailable(id).is_none();
        let mut action = None;
        ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
            let empty = crate::system_data::CrewFeed::default();
            let waits = log.feed.is_none() && id != crew::STARTING && writable;
            if !self.loading.draw(ui, waits, "Loading conversation") {
                let feed = log.feed.unwrap_or(&empty);
                let mut retry = None;
                let shared = std::cell::RefCell::new(&mut *crew);
                let mut post = |ui: &mut Ui, row: u64| feed.posts.binary_search_by_key(&row, |post| post.id)
                    .is_ok_and(|i| shared.borrow_mut().draw_post(ui, &feed.posts[i], id, context, store, panes));
                let mut end = |ui: &mut Ui| {
                    let mut crew = shared.borrow_mut();
                    for send in log.sends.iter().filter(|send| send.for_thread(id)) {
                        let failed = (send.state == SendState::Retry).then_some(send.error.as_ref()).flatten();
                        ui.id(send.tag, |ui| if crew.draw_sent(ui, send.crew_post().unwrap_or_default(), failed) { retry = Some(send.tag); });
                    }
                    crew.draw_working(ui, id);
                };
                let (mut load, loading) = (None, &mut self.earlier_loading);
                let mut reads = crate::runtime::ChatReads::default();
                reads.earlier_pending = log.earlier_pending;
                let mut offer = |ui: &mut Ui| load = draw_earlier(ui, loading, feed.span.0, &reads).or(load.take());
                let around = Around { row: Some(&mut post), sending: Some(&mut end), model: None, card: None, approvals: None, earlier: (feed.span.0 > 1).then_some(&mut offer) };
                let (older, rows) = feed.rows.split_at(feed.older);
                self.rows.prepare(older, rows, "");
                self.rows.allow_message_actions(writable, false, false, false);
                action = self.rows.draw_with(ui, older, rows, images, store, None, around).map(Action::Navigate);
                action = action.take().or(load).or(retry.map(Action::Retry)).or(self.rows.take_message_action().map(Action::Message));
            }
            crew.draw_unavailable(ui, id);
            if !writable { return; }
            if let Some(answer) = crew.draw_ask(ui, log.asks, store, log.ask_failed) { action = Some(Action::CrewAnswer(log.asks[0].seq, answer)); }
            let Some(i) = self.draft else { return };
            if let Some(edit) = self.drafts[i].composer.draw(ui, &Ask { placeholder: "Message", attachments: true, images: Some(images), ..Ask::default() }, &mut |ui| crew.draw_to(ui, id)) {
                action = Some(Action::Compose(edit));
            }
        });
        action
    }

    /// The files waiting in the composer.
    pub fn attached(&self) -> &[app_core::images::Attachment] {
        self.draft.map_or(&[], |index| self.drafts[index].composer.input().1)
    }

    pub fn crew_input(&self) -> &str {
        self.draft.map_or("", |index| self.drafts[index].composer.input().0)
    }

    pub fn apply_crew(
        &mut self,
        action: Action,
        runtime: &mut Runtime,
        store: &Store,
        // The Crew whose agents a thread's message can name with @.
        crew: Option<&Crew>,
        thread: Option<&str>,
        agent: Option<&str>,
        members: &[Box<str>],
    ) {
        match action {
            Action::Compose(ComposerAction::Submit(_)) | Action::CrewStart(_) => {
                if thread == Some(crew::STARTING) { return; }
                if let Some(i) = self.draft {
                    let slot = &mut self.drafts[i];
                    let (text, files) = slot.composer.input();
                    if runtime.send_crew(thread, agent, members, text, files) {
                        slot.composer.sent_live();
                        slot.touched = true;
                        slot.clear_after = Some(runtime.submitted_tag());
                        self.rows.jump_to_latest();
                    }
                }
            }
            Action::Compose(edit) => {
                if let Some(i) = self.draft {
                    let slot = &mut self.drafts[i];
                    let pasted = matches!(edit, ComposerAction::Changed) && slot.composer.pasted_session();
                    if let (ComposerAction::Changed, Some(crew)) = (&edit, crew.filter(|_| pasted || slot.composer.mentions())) {
                        slot.composer.references = app_ui::shell::session_head::references(store, crew);
                    }
                    slot.composer.edit(edit, &[], &[]);
                    if pasted { slot.composer.tag_sessions(); }
                    if matches!(edit, ComposerAction::Changed | ComposerAction::RemoveFile(_) | ComposerAction::Hint(_))
                        && !slot.save(store, runtime) {
                        runtime.draft_failed();
                    }
                }
            }
            Action::CrewAnswer(seq, value) => {
                if let Some(thread) = thread { runtime.answer_crew(thread, seq, value); }
            }
            Action::Message(MessageAction::Quote(text)) => {
                if let Some(i) = self.draft {
                    let slot = &mut self.drafts[i];
                    slot.composer.quote(&text, &[], &[]);
                    if !slot.save(store, runtime) { runtime.draft_failed(); }
                }
            }
            Action::Reopen => runtime.reopen(),
            Action::Retry(tag) => runtime.retry(tag),
            Action::Earlier(before) => if let Some(thread) = thread { runtime.load_crew_earlier(thread, before); },
            _ => {}
        }
    }

    pub(super) fn draw_loading(&mut self, ui: &mut Ui, pending: bool) -> bool {
        let mut shown = false;
        app_ui::chat::column(ui, "loading", pxui::ui::Edges::ZERO.t(if pending { 12.0 } else { 0.0 }), |ui| shown = self.loading.lines(ui, pending, "Loading conversation", 3));
        shown
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn attachment_budget(&self, store: &Store, live: &Runtime) -> Option<(usize, u64)> {
        if !composable(store, live) {
            return None;
        }
        let slot = self.drafts.get(self.draft?)?;
        if !matches!((&slot.target, &live.selected), (DraftTarget::Session { node, session }, Some(key))
            if node == &key.node && session == &key.session) {
            return None;
        }
        Some(slot.room())
    }

    /// The files and bytes the message field of the Crew `thread` still takes, when it is the open one.
    pub fn thread_budget(&self, thread: &str) -> Option<(usize, u64)> {
        self.drafts.get(self.draft?).filter(|slot| matches!(&slot.target, DraftTarget::Crew { thread: Some(open), .. } if open.as_ref() == thread)).map(DraftSlot::room)
    }

    pub fn attach_prepared(
        &mut self,
        files: Vec<app_core::images::Attachment>,
        budget: Option<(usize, u64)>,
        store: &Store,
        live: &mut Runtime,
    ) -> bool {
        let Some((slots, remaining)) = budget else {
            return false;
        };
        if files.len() > slots
            || files
                .iter()
                .map(app_core::images::Attachment::resident_bytes)
                .sum::<u64>()
                > remaining
        {
            return false;
        }
        let Some(index) = self.draft else {
            return false;
        };
        let slot = &mut self.drafts[index];
        slot.composer.attach_prepared(files);
        if !slot.save(store, live) { live.draft_failed(); }
        true
    }

    pub fn prepare_drafts(&mut self, crew: &mut Self, store: &Store, live: &mut Runtime) -> bool {
        let mut changed = false;
        if !live.draft_receipts.is_empty() {
            changed |= self.review.record(&live.draft_receipts);
            let mut failed = false;
            for slot in self.drafts.iter_mut().chain(&mut crew.drafts) {
                if slot.clear_after.is_some_and(|tag| live.draft_receipts.contains(&tag)) {
                    failed |= !slot.save(store, live);
                }
            }
            live.draft_receipts.clear();
            if failed { live.draft_failed(); }
        }
        while let Ok(result) = live.drafts.results.try_recv() {
            match result {
                crate::drafts::Result::Loaded(target, draft) => {
                    let slots = match target {
                        DraftTarget::Session { .. } => &mut self.drafts,
                        DraftTarget::Crew { .. } => &mut crew.drafts,
                    };
                    if let Some(slot) = slots.iter_mut().find(|slot| slot.target == target && !slot.touched) {
                        slot.composer.restore_draft(draft);
                        if matches!(slot.target, DraftTarget::Session { .. }) {
                            slot.composer.refresh_hints(live.commands().1, live.file_hints());
                        }
                        changed = true;
                    }
                }
                crate::drafts::Result::Failed => live.draft_failed(),
            }
        }
        if let Some(account) = draft_account(store) {
            for view in [self, crew] {
                if let Some(slot) = view.draft.map(|i| &mut view.drafts[i]).filter(|slot| !slot.loaded) {
                    live.drafts.load(account, &slot.target);
                    slot.loaded = true;
                }
            }
        }
        changed
    }

    pub fn prewarm(&mut self, ui: &Ui, store: &Store, live: &Runtime, route: &Route) {
        let Route::Session { .. } = route else { return };
        let Some(width) = self.rows.text_width(ui) else { return };
        let Some(chat) = live.prewarm_chat(width) else { return };
        let rows = selected_rows(store, live);
        self.rows.prewarm(earlier_rows(live, rows), rows, width,
            |width, markdown| chat.prewarm(width, markdown));
    }

    pub fn prepare(&mut self, store: &Store, live: &mut Runtime, route: &Route, now: f64) -> bool {
        let Route::Session { filters, .. } = route else { return false; };
        self.review_open = filters.review && store.auth == Auth::SignedIn;
        let row = session(store, live);
        if store.auth == Auth::SignedIn && self.refresh_details(row, live.chat_reads.details_pending) {
            live.load_chat_details(row.map_or("", |row| row.directory.as_ref()), self.review_open);
        }
        if let Some(row) = row.filter(|_| store.auth == Auth::SignedIn) {
            if writable(store, live) { live.load_chat_options(row); }
            if self.configuration.shows_agents() { live.load_missing_agents(row); }
            if row.harness.as_ref() == "omp" && self.configuration.shows_models()
                && live.configuration().iter().any(|option| option.role == app_core::store::ConfigRole::Model) {
                live.load_chat_roles(row);
            }
        }
        if filters.sub.is_some() || filters.review || live.chat_reads.earlier_failed || !composable(store, live) {
            self.recall_pending = false;
        }
        if self.recall_pending && !live.chat_reads.earlier_pending {
            self.recall_pending = false;
            self.recall_prompt(store, live, -1);
        }
        let earlier_cursor = live.chat_earlier_cursor();
        let (revision, commands) = live.commands();
        let commands_changed = self.commands_revision != Some(revision);
        if commands_changed {
            self.commands_revision = Some(revision);
            if let Some(i) = self.draft {
                self.drafts[i].composer.refresh_hints(commands, live.file_hints());
            }
        }
        let mut redraw = self.earlier_cursor != earlier_cursor || commands_changed;
        if let Some((key, slot)) = live.selected.as_ref().zip(self.draft.map(|i| &mut self.drafts[i])) {
            live.failed_queue_edits.retain_mut(|(target, id, text)| {
                if target != key { return true; }
                slot.composer.restore_queue_editor(std::mem::take(id), std::mem::take(text).into());
                redraw = true;
                false
            });
        }
        self.earlier_cursor = earlier_cursor;
        let rows = selected_rows(store, live);
        let earlier = earlier_rows(live, rows);
        let prepended = self.rows.prepare(earlier, rows, filters.sub.as_deref().unwrap_or_default());
        let request = active_request(live).filter(|_| writable(store, live));
        let progress = filters.sub.is_none() && request.is_none() && live.sign_in_request().is_none() && live.chat_unavailable().is_none()
            && !live.selected_start().is_some_and(|start| start.failed);
        let helper = filters.sub.as_deref().and_then(|id| helper_of(earlier.iter().chain(rows), id)).filter(|helper| !helper.idle && !helper.needs_you);
        let step = if helper.is_some() { row.filter(|row| row.reachable && row.running).map(|_| "Working") } else { row.filter(|row| progress && row.reachable && row.closed_at.is_none() && row.archived_at.is_none())
            .and_then(|row| live.move_step().or_else(|| chat_step(row, sending(live).any(|send| send.state == SendState::Pending)))) };
        if step.is_some() {
            self.working_since.get_or_insert(now);
        } else {
            self.working_since = None;
        }
        // The web names the agent that starts.
        let starting = row.filter(|_| step == Some("Starting")).map(|row| format!("Starting {}", harness_name(&row.harness)));
        self.rows.set_progress(self.working_since.zip(starting.as_deref().or(step)));
        let id = request.map(|request| &*request.id);
        if self.shown_request.as_deref() != id {
            self.shown_request = id.map(Box::from);
            self.dock.reset(request.map_or(&[], std::slice::from_ref));
        }
        redraw || prepended
    }

    fn refresh_details(&mut self, row: Option<&SessionRow>, pending: bool) -> bool {
        if !self.details_open && !self.review_open && !self.configuration.shows_context() {
            self.details_seq = None;
            return false;
        }
        let seq = row.map_or(0, |row| row.last_seq);
        // Details reads fetch a history page. Wait for a turn boundary before replacing an open panel.
        let expand = self.review_open && !self.details_include_history;
        if pending || (!expand && self.details_seq.is_some_and(|old| {
            seq <= old || row.is_none_or(|row| {
                !row.reachable || matches!(row.conversation_state.as_ref(), "starting" | "working")
            })
        })) {
            return false;
        }
        self.details_seq = Some(seq);
        self.details_include_history = self.review_open;
        true
    }

    /// Fills in what the chat's header shows, and does what was asked there.
    pub fn sync_head(&mut self, store: &Store, live: &mut Runtime, route: &Route, head: &mut ChatHead) -> bool {
        let was = (head.working, self.details_open, head.helpers);
        self.details_open = head.details;
        if std::mem::take(&mut head.retry) { live.retry_events(); }
        head.unsaved = writable(store, live) && live.controls().is_some_and(|controls| controls.unsaved);
        let seen = session(store, live).filter(|row| !row.reachable).and_then(|row| row.last_sync.as_deref().or(row.last_used.as_deref())).and_then(app_core::time::utc_time_ms);
        let seen: Box<str> = seen.map_or_else(Box::default, |at| crate::system_data::relative_time((at / 1000) as i64, (app_core::time::now_ms() / 1000) as i64).into());
        let moved = std::mem::replace(&mut head.last_seen, seen) != head.last_seen;
        if std::mem::take(&mut head.stop) && writable(store, live) { live.send(stop_operation(selected_rows(store, live))); }
        head.working = can_stop(store, live);
        let rows = selected_rows(store, live);
        let mut paths: Vec<&str> = earlier_rows(live, rows).iter().chain(rows).filter(|row| row.subagent.is_empty())
            .flat_map(|row| &row.diffs).map(Box::as_ref).collect();
        paths.sort_unstable();
        paths.dedup();
        let count = paths.len();
        if head.changed.split(' ').next().and_then(|count| count.parse().ok()).unwrap_or(0) != count {
            head.changed = if count == 0 { "".into() } else { format!("{count} {} changed", if count == 1 { "file" } else { "files" }).into() };
            return true;
        }
        if std::mem::take(&mut head.show_helpers) { self.rows.show_helpers(); }
        let sub = match route { Route::Session { filters, .. } => filters.sub.as_deref(), _ => None };
        let node = match route { Route::Session { machine, .. } => Some(&**machine), _ => None };
        let mut title = "Subagent";
        head.helpers = (0, 0);
        for row in earlier_rows(live, rows).iter().chain(rows).filter(|row| row.kind == Kind::Subagent) {
            if sub == Some(&row.target) { title = app_ui::chat::helper_title(row); }
            if !row.subagent.is_empty() { continue; }
            head.helpers.0 += u16::from(node.is_some_and(|node| app_ui::chat::helper_running(row, store, node)));
            head.helpers.1 += 1;
        }
        if sub.is_some() && *head.subagent != *title {
            head.subagent = title.into();
            return true;
        }
        moved || was != (head.working, self.details_open, head.helpers)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        live: &Runtime,
        images: &Images,
        route: &Route,
        part: ChatPart,
    ) -> Option<Action> {
        let Route::Session { machine, id, filters } = route else { return None };
        if !live.selected.as_ref().is_some_and(|key| key.node == *machine && key.session == *id) {
            return None;
        }
        let editable = writable(store, live);
        let agent = session(store, live).map_or("the agent", |row| harness_name(&row.harness));
        let settings = match part {
            ChatPart::Review => return self.draw_review(ui, store, live, route, agent),
            ChatPart::Changes => {
                let files = live.chat_reads.details.as_ref().map_or(&[][..], |details| &details.files);
                return self.changes.draw(ui, files, editable).map(Action::Changes);
            }
            ChatPart::Thread(..) => return None,
            ChatPart::Chat(panel) => panel,
        };
        let mut action = None;
        let session = session(store, live);
        let rows = selected_rows(store, live);
        let sub = Some((machine.as_ref(), id.as_ref(), filters));
        let reads = &live.chat_reads;
        let before = self.earlier_cursor;
        let earlier = earlier_rows(live, rows);
        ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
            // What is kept of the chat may hold nothing to show, and what failed to load is not an empty chat.
            let blank = self.rows.is_empty();
            let pending = blank
                && session.is_none_or(|row| row.conversation_state.as_ref() != "starting")
                && store.auth == Auth::SignedIn
                && live.loading_chat()
                && sending(live).next().is_none();
            if let Some(label) = live.chat_unavailable() {
                let local = store.status.as_ref().is_some_and(|status| store.gateways.iter().any(|peer| peer.id == *machine && status.node_name.as_ref() == Some(&peer.name)));
                let text = match (label, local) {
                    ("Needs update", true) => "The gateway needs an update to show this conversation.",
                    ("Needs update", false) => "This peer needs an update to show this conversation.",
                    _ => label,
                };
                app_ui::chat::column(ui, "unavailable", pxui::ui::Edges::ZERO.t(12.0), |ui| { 
                    if kit::banner(ui, "unavailable", kit::Tone::Warn, text, if label == "Needs update" { "" } else { "Retry" }) { action = Some(Action::Reopen); }
                });
            }
            if self.draw_loading(ui, pending) || pending || blank && live.chat_unavailable().is_some() {
                ui.node("room", Node::DEFAULT.h(Size::Grow));
            } else {
                let parent = filters.sub.is_none() && editable;
                self.rows.allow_message_actions(parent, parent && session.is_some_and(|row| {
                    app_core::readers::session_actions::SessionChange::Fork.allowed(row)
                }), parent && can_retry_message(live), session.and_then(|row| row.agent_capabilities.as_ref())
                    .and_then(|caps| caps.prompt.as_ref()).and_then(|caps| caps.image) == Some(true));
                self.rows.stopped = parent && session.is_some_and(|row| row.ended_at.is_some());
                let (mut load, mut sent, mut way) = (None, None, None);
                let loading = &mut self.earlier_loading;
                let mut offer = |ui: &mut Ui| load = draw_earlier(ui, loading, before, reads).or(load.take());
                let mut sends = |ui: &mut Ui| sent = draw_sends(ui, store, live).or(sent.take());
                let sign_in = live.sign_in_request().filter(|_| parent).zip(session);
                let mut card = |ui: &mut Ui| if let Some((request, row)) = sign_in {
                    way = settings.draw_chat_login(ui, request, id, (machine, app_ui::shell::session_head::machine_name(store, row))).or(way.take());
                };
                let approval = |sub: &str| if editable && !sub.is_empty() {
                    live.controls()?.requests.iter().rev().find(|request| {
                        &*request.subagent == sub && helper_permission(request) && !request_sending(live, request)
                    })
                } else { None };
                let around = Around {
                    approvals: Some(&approval),
                    card: sign_in.is_some().then_some(&mut card),
                    earlier: (before.is_some() || reads.before == Some(None)).then_some(&mut offer),
                    sending: (filters.sub.is_none() && sending(live).next().is_some()).then_some(&mut sends),
                    row: None,
                    model: ChatConfig::model_name(live.configuration()),
                };
                if let Some(next) = self.rows.draw_with(ui, earlier, rows, images, store, sub, around) {
                    action = Some(Action::Navigate(next));
                }
                action = load.or(sent).or(way.map(Action::SignIn)).or(action.take());
                if action.is_none() && !reads.earlier_pending && !reads.earlier_failed && reads.earlier_unavailable.is_none() && self.rows.near_top(ui) {
                    action = before.map(Action::Earlier);
                }
                if let Some(message) = self.rows.take_message_action() {
                    action = Some(Action::Message(message));
                }
                if let Some(path) = self.rows.take_file() {
                    action = Some(Action::OpenFile(path));
                }
            }
            if let Some(id) = filters.sub.as_ref().filter(|id| editable && !id.starts_with("tool:")) {
                if helper_of(earlier.iter().chain(rows), id).is_some_and(|helper| !helper.idle && helper.cancellable) && helper_foot(ui, agent) {
                    action = Some(Action::Message(MessageAction::StopHelper(id.as_ref().into())));
                }
            } else if filters.sub.is_none() {
                if let Some(next) = self.draw_dock(ui, store, live, images, agent) { action = Some(next); }
            }
        });
        if let Some((path, file)) = &reads.file {
            action = draw_chat_file(ui, path, file.as_ref()).or(action);
        }
        if self.goal_open && editable {
            if let Some(change) = self.goal.draw(ui) {
                action = Some(Action::Goal(change));
            }
        }
        action.or_else(|| {
            if reads.file.is_some() || self.goal_open { return None; }
            chat_shortcut(ui, machine, id, filters, can_stop(store, live))
        })
    }

    // Everything under the transcript: waiting messages, the goal, requests, the message field.
    fn draw_dock(&mut self, ui: &mut Ui, store: &Store, live: &Runtime, images: &Images, agent: &str) -> Option<Action> {
        let mut action = None;
        let session = session(store, live);
        let editable = writable(store, live);
        // An offline machine's chat is only its saved history.
        if !composable(store, live) || session.is_some_and(|row| !row.reachable) { return None; }
        let composer = &mut self.drafts[self.draft?].composer;
        let requests = live.controls().map_or(0, |controls| controls.requests.iter().filter(|request| !helper_permission(request)).count());
        let request = active_request(live).filter(|_| editable);
        let state = session.map_or("", |row| row.conversation_state.as_ref());
        let held = state == "needs_you" || request.is_some();
        let steering = session.and_then(|row| row.agent_capabilities.as_ref()).is_some_and(|caps| caps.steering);
        let send_description = if held { "Send now dismisses the question and sends." }
            else if steering { "Send now adds the queued message to the current turn." }
            else { "Send now interrupts the current turn and sends the queued message." };
        let mut next = false;
        if let Some(controls) = live.controls() {
            app_ui::chat::column(ui, "queue", pxui::ui::Edges::ZERO, |ui| { ui.column(pxui::ui::Node::column().w(pxui::Size::Grow).gap(4.0), |ui| {
                for queued in controls.queue.iter().filter(|row| !row.from_agent && !queue_changing(live, row)) {
                    next |= !queued.steering;
                    let text = live.sends.iter().rev().filter(|send| {
                        Some(&send.key) == live.selected.as_ref() && send.state == SendState::Pending
                    }).find_map(|send| match send.operation() {
                        Some(Operation::EditQueue { id, text }) if *id == queued.id => Some(text.as_ref()),
                        _ => None,
                    }).unwrap_or(&queued.text);
                    let row = Queued { key: &queued.id, text, images: queued.files.len(), steering: queued.steering, editable, send_description };
                    if let Some(edit) = composer.queue_row(ui, &row) { action = Some(Action::Queue(queued.id.clone(), edit)); }
                }
                // Replies of helpers reach the agent by themselves: how many are waiting is all there is to know.
                let waiting = controls.queue.iter().filter(|row| row.from_agent).count();
                if waiting > 0 { ui.label_fmt(format_args!("{waiting} {} from other agents waiting", if waiting == 1 { "message" } else { "messages" }), app_ui::kit::META.ellipsis()); }
            }); });
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64);
        let goal = goal(store, live);
        let plan = live.controls().map_or(&[][..], |controls| &controls.plan);
        if let Some(change) = self.goal.line(ui, goal, plan, editable, now) { action = Some(Action::Goal(change)); }
        if let Some(row) = session.filter(|row| &*row.conversation_state == "idle" && !row.waiting.is_empty()) {
            let detail = row.waiting_for(now, &|id| store.sessions.iter().find(|row| *row.id == *id).map(|row| session_label(row).into()));
            if !detail.is_empty() {
                app_ui::chat::column(ui, "waiting", pxui::ui::Edges::xy(0.0, 8.0), |ui| {
                    ui.label_fmt(format_args!("Waiting for {detail} · {agent} wakes by itself"), app_ui::kit::META.ellipsis());
                });
            }
        }
        if let Some(request) = request {
            let scope = session.map(|row| {
                let folder = app_core::readers::session_actions::basename(row.worktree_of.as_deref().unwrap_or(&row.directory));
                format!("in {folder} on {}", app_ui::shell::session_head::machine_name(store, row))
            }).unwrap_or_default();
            let asker = Asker { agent, scope: &scope, count: requests };
            if let Some(answer) = self.dock.draw(ui, std::slice::from_ref(request), &asker) { action = Some(Action::Answer(answer)); }
        }
        let placeholder = if held || next || (state == "working" && !steering) { "Message · sends after this turn" } else { "Message" };
        let ask = Ask { placeholder, agent, attachments: true, queued: next && !held && session.is_some_and(|row| row.reachable), images: Some(images) };
        let configuration = &mut self.configuration;
        let commands = live.commands().1;
        let parts = live.chat_reads.details.as_ref().and_then(|details| details.parts);
        let harness = session.map_or("", |row| &row.harness);
        let mut configured = None;
        let edit = composer.draw(ui, &ask, &mut |ui| {
            if !editable { return; }
            let report = harness == "claude" && commands.iter().any(|command| &*command.name == "/context");
            let view = ConfigView {
                harness, options: live.configuration(), pending: &|option| live.pending_configuration(option),
                context: live.context().map(|context| Context {
                    percent: context.percent, label: &context.label, used: context.used, limit: context.limit,
                    parts: parts.filter(|_| !report), report, compact: can_compact(store, live),
                }),
                switch: true, missing: &live.chat_reads.missing_agents,
                omp_roles: (harness == "omp").then_some(live.chat_reads.omp_roles.as_slice()),
            };
            configured = configuration.draw(ui, &view).map(Action::Configure);
        });
        edit.map(Action::Compose).or(configured).or(action)
    }

    fn draw_review(&mut self, ui: &mut Ui, store: &Store, live: &Runtime, route: &Route, agent: &str) -> Option<Action> {
        let Route::Session { machine, id, filters } = route else { return None };
        if store.auth != Auth::SignedIn { return None; }
        let reads = &live.chat_reads;
        let files = reads.details.as_ref().map_or(&[][..], |details| details.files.as_slice());
        let file = filters.file.as_deref().and_then(|path| files.iter().position(|file| file.path.as_ref() == path));
        if self.review.selected.is_none() || file.is_some_and(|file| self.review.selected != Some(file)) {
            self.review.apply(ReviewAction::Open(file.unwrap_or_default()), files);
        }
        let empty = if let Some(label) = reads.details_unavailable {
            label
        } else if reads.details_failed {
            "Couldn't load changes"
        } else if reads.details_pending || reads.details.is_none() {
            "Working"
        } else {
            "No changes."
        };
        let view = Reviewed {
            empty, retry: reads.details_failed && reads.details_unavailable != Some("Needs update"), writable: writable(store, live), agent,
        };
        Some(match self.review.draw(ui, files, &view)? {
            ReviewAction::Close => {
                self.review.apply(ReviewAction::Close, files);
                Action::Navigate(review_route(machine, id, filters, false, None))
            }
            ReviewAction::Select(index) | ReviewAction::Open(index) => {
                self.review.apply(ReviewAction::Select(index), files);
                Action::Navigate(review_route(machine, id, filters, true, files.get(index).map(|file| &*file.path)))
            }
            ReviewAction::Retry => Action::ReloadDetails,
            comment => Action::Review(comment),
        })
    }

    fn recall_prompt(&mut self, store: &Store, runtime: &mut Runtime, step: isize) {
        let Some(slot) = self.draft.map(|i| &mut self.drafts[i]) else { return };
        let rows = selected_rows(store, runtime);
        let earlier = earlier_rows(runtime, rows);
        let kept = sent_in(store, runtime).map(|project| app_core::recall::sent(&runtime.sent_file(), &project)).unwrap_or_default();
        // A message on its way has no time yet: it is the newest.
        let mut sent: Vec<_> = earlier.iter().chain(rows).rev().filter(|row| row.kind == Kind::User && !matches!(row.extra.as_deref(), Some(Extra::Sender(_))))
            .map(|row| (if row.ts > 0 { row.ts } else { i64::MAX }, &*row.text))
            .chain(kept.iter().map(|(at, text)| (*at, &**text))).collect();
        sent.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        if slot.composer.recall(step, sent.into_iter().map(|(_, text)| text)) {
            if !slot.save(store, runtime) { runtime.draft_failed(); }
        } else if step < 0 {
            if let Some(before) = runtime.chat_earlier_cursor() {
                runtime.load_chat_earlier(before);
                self.recall_pending = runtime.chat_reads.earlier_pending;
            }
        }
    }

    pub fn apply(
        &mut self,
        action: Action,
        runtime: &mut Runtime,
        store: &mut Store,
        shell: &mut app_ui::shell::Shell,
    ) {
        if matches!(&action, Action::Compose(_)) && !composable(store, runtime) {
            return;
        }
        if matches!(&action, Action::Queue(..)
            | Action::Answer(_) | Action::Retry(_) | Action::Review(_)) && !writable(store, runtime)
        {
            return;
        }
        if !matches!(&action, Action::Compose(ComposerAction::Recall(-1))) {
            self.recall_pending = false;
        } else if self.recall_pending {
            return;
        }
        match action {
            Action::Earlier(before) => runtime.load_chat_earlier(before),
            Action::OpenFile(path) => runtime.load_chat_file(path),
            Action::CloseFile => runtime.chat_reads.file = None,
            Action::Message(MessageAction::Quote(text)) if writable(store, runtime) => {
                if let Some(i) = self.draft {
                    let slot = &mut self.drafts[i];
                    slot.composer.quote(&text, runtime.commands().1, runtime.file_hints());
                    if !slot.save(store, runtime) { runtime.draft_failed(); }
                }
            }
            Action::Message(MessageAction::Fork) if writable(store, runtime) => {
                if let Some(row) = session(store, runtime) { shell.fork_session(row); }
            }
            Action::Message(MessageAction::Stop) if writable(store, runtime) => { runtime.send(stop_operation(selected_rows(store, runtime))); }
            Action::Message(MessageAction::StopHelper(id)) if writable(store, runtime) => {
                if let Some(chat) = id.strip_prefix("helper:") { runtime.stop_chat(chat); } else { runtime.send(Operation::StopHelper(id)); }
            }
            Action::Message(MessageAction::HelperPermission { request_id, option_id }) if writable(store, runtime) => {
                let available = runtime.controls().is_some_and(|controls| controls.requests.iter().any(|request| {
                    request.id == request_id && helper_permission(request) && !request_sending(runtime, request)
                        && request.options.iter().any(|option| option.id == option_id)
                }));
                if available { runtime.send(Operation::Permission { request_id, option_id }); }
            }
            Action::Message(MessageAction::Start(trace)) => if let Some(row) = session(store, runtime) { shell.retry_start(row, trace); },
            Action::Message(MessageAction::NewChat) => if let Some(row) = session(store, runtime) { shell.new_chat_like(row); },
            Action::Message(MessageAction::ChangeModel) => self.configuration.show_model(),
            Action::Message(MessageAction::Retry { text, files, stop }) if writable(store, runtime) && can_retry_message(runtime) => {
                let operation = match files {
                    Some(files) => Operation::RepeatPrompt { text, files },
                    None => Operation::Prompt { text, files: Vec::new(), steer: false, image_supported: None },
                };
                if stop { runtime.retry_after_stop(stop_operation(selected_rows(store, runtime)), operation); }
                else { runtime.send(operation); }
            }
            Action::Message(_) => {}
            Action::ReloadDetails => runtime.load_chat_details(
                session(store, runtime).map_or("", |row| row.directory.as_ref()),
                self.review_open,
            ),
            Action::Review(ReviewAction::Send) => {
                let text = self.review.prompt();
                if !text.is_empty() && runtime.send(Operation::Prompt { text: text.into(), files: Vec::new(), steer: false, image_supported: None }) {
                    self.review.submitted(runtime.submitted_tag());
                }
            }
            Action::Review(comment) => {
                let files = runtime.chat_reads.details.as_ref().map_or(&[][..], |details| details.files.as_slice());
                self.review.apply(comment, files);
            }
            Action::Changes(ChangesAction::Open(index)) => {
                let Some(file) = runtime.chat_reads.details.as_ref().and_then(|details| details.files.get(index)) else { return };
                if let Route::Session { machine, id, filters } = &shell.route { shell.navigate(review_route(machine, id, filters, true, Some(&file.path))); }
            }
            Action::Changes(ChangesAction::Revert(turn)) if writable(store, runtime) => { runtime.send(Operation::Revert(turn)); }
            Action::Changes(_) => {}
            Action::Goal(GoalAction::Edit) if writable(store, runtime) => {
                self.goal
                    .begin(goal(store, runtime));
                self.goal_open = true;
            }
            Action::Goal(GoalAction::Done) => self.goal_open = false,
            Action::Goal(change) if writable(store, runtime) => {
                if let Some(change) = self.goal.change(change) {
                    if runtime.send(Operation::Goal(change)) {
                        self.goal_open = false;
                    }
                }
            }
            Action::Goal(_) => {}
            Action::Configure(edit) if writable(store, runtime) => {
                let options = runtime.configuration();
                let operation = match edit {
                    ConfigAction::Role { model, effort } => {
                        let operations = [Some(model), effort].map(|pick| pick.and_then(|(index, value)| {
                            let option = options.get(index)?;
                            config_operation(option, value, runtime.pending_configuration(option))
                        }));
                        for operation in operations.into_iter().flatten() {
                            if !runtime.send(operation) { break; }
                        }
                        None
                    }
                    ConfigAction::OmpSettings => {
                        shell.navigate(Route::System { query: Default::default(), anchor: Some(app_ui::settings::Pane::Omp.anchor().into()) });
                        None
                    }
                    ConfigAction::Choose(index, value) | ConfigAction::Toggle(index, value) => options.get(index).and_then(|option| config_operation(option, value, runtime.pending_configuration(option))),
                    ConfigAction::ContinueWith(harness) => Some(Operation::ContinueWith(harness.into())),
                    ConfigAction::Compact | ConfigAction::Report => Some(Operation::Prompt {
                        text: if matches!(edit, ConfigAction::Compact) { "/compact" } else { "/context" }.into(),
                        files: Vec::new(), steer: false, image_supported: None,
                    }),
                    ConfigAction::Menu => None,
                };
                self.configuration.apply(edit);
                if let Some(operation) = operation {
                    runtime.send(operation);
                }
            }
            Action::Configure(_) => {}
            Action::Compose(ComposerAction::Submit(interrupt)) => {
                let Some(i) = self.draft else { return };
                let composer = &mut self.drafts[i].composer;
                let (text, files) = composer.input();
                let session = session(store, runtime);
                if let Some(slash) = gateway_command(text).filter(|_| files.is_empty()) {
                    if !writable(store, runtime) { return; }
                    let accepted = match slash {
                        GatewayCommand::GoalSheet => {
                            self.goal.begin(goal(store, runtime));
                            self.goal_open = true;
                            true
                        }
                        GatewayCommand::SetGoal(objective) => runtime.send(Operation::Goal(GoalChange::Save {
                            edit: false, objective: objective.into(), checks: "".into(), limits: Default::default(),
                        })),
                        GatewayCommand::Goal(change) => runtime.send(Operation::Goal(change)),
                        GatewayCommand::Fork => session.is_some_and(|row| shell.fork_session(row)),
                        GatewayCommand::Terminal => session.and_then(terminal_switch).is_some_and(|(node, input)| {
                            runtime.start_session(shell, store, node, input)
                        }),
                    };
                    if accepted {
                        composer.sent_live();
                        if !self.drafts[i].save(store, runtime) {
                            runtime.draft_failed();
                        }
                    }
                    return;
                }
                let waiting = session
                    .is_some_and(|row| row.conversation_state.as_ref() == "needs_you")
                    || active_request(runtime).is_some();
                if text.is_empty() && files.is_empty() {
                    if !waiting && session.is_some_and(|session| session.reachable) {
                        if let Some(queued) = runtime.controls().and_then(|controls| {
                            controls
                                .queue
                                .iter()
                                .find(|row| !row.steering && !queue_changing(runtime, row))
                        }) {
                            runtime.send(Operation::Queue {
                                id: queued.id.clone(),
                                send_now: true,
                            });
                        }
                    }
                    return;
                }
                let capability = session.and_then(|session| session.agent_capabilities.as_ref());
                let working =
                    session.is_some_and(|row| row.conversation_state.as_ref() == "working");
                let starting =
                    session.is_some_and(|row| row.conversation_state.as_ref() == "starting");
                let steer = writable(store, runtime) && !starting
                    && (interrupt
                        || (working && !waiting && capability.is_some_and(|caps| caps.steering)));
                let image_supported = if starting {
                    None
                } else {
                    capability
                        .and_then(|caps| caps.prompt.as_ref())
                        .and_then(|caps| caps.image)
                };
                let dispatch = if files.is_empty() && writable(store, runtime) {
                    runtime.dispatch_mention(&shell.crew, store, text)
                } else {
                    None
                };
                if dispatch.unwrap_or_else(|| {
                    runtime.send(Operation::Prompt {
                        text: text.into(),
                        files: files.to_vec(),
                        steer,
                        image_supported,
                    })
                }) {
                    if let Some(project) = sent_in(store, runtime).filter(|_| !text.is_empty()) {
                        let (path, text) = (runtime.sent_file(), text.into());
                        // shortcut: a send is not told that its text could not be kept, ↑ then covers this chat alone
                        std::thread::spawn(move || app_core::recall::remember(&path, project, app_core::time::now_ms() as i64, text));
                    }
                    composer.sent_live();
                    self.drafts[i].touched = true;
                    self.drafts[i].clear_after = Some(runtime.submitted_tag());
                    self.rows.jump_to_latest();
                }
            }
            Action::Compose(ComposerAction::Recall(step)) => self.recall_prompt(store, runtime, step),
            Action::Compose(edit) => {
                if let Some(i) = self.draft {
                    let slot = &mut self.drafts[i];
                    slot.composer.fork = session(store, runtime).is_some_and(|row| app_core::readers::session_actions::SessionChange::Fork.allowed(row));
                    if matches!(edit, ComposerAction::Changed) && slot.composer.mentions() {
                        slot.composer.references = app_ui::shell::session_head::references(store, &shell.crew);
                    }
                    slot.composer.edit(edit, runtime.commands().1, runtime.file_hints());
                    // These take no argument, so picking one runs it.
                    if matches!(edit, ComposerAction::Hint(_)) && matches!(slot.composer.input().0, "/fork" | "/terminal") {
                        return self.apply(Action::Compose(ComposerAction::Submit(false)), runtime, store, shell);
                    }
                    if matches!(edit, ComposerAction::Changed | ComposerAction::RemoveFile(_) | ComposerAction::Hint(_))
                        && !slot.save(store, runtime) {
                        runtime.draft_failed();
                    }
                }
            }
            Action::Queue(id, edit) => {
                if writable(store, runtime) {
                    runtime.send(match edit {
                        QueueEdit::Save(text) => Operation::EditQueue { id, text: text.into() },
                        edit => Operation::Queue { id, send_now: matches!(edit, QueueEdit::SendNow) },
                    });
                }
            }
            Action::Answer(action) => {
                let Some(request) = active_request(runtime) else {
                    return;
                };
                if let (RequestAction::Open, Some(link)) = (action, &request.link) { shell.session_tools.open(link.clone()); }
                self.dock.apply(action, std::slice::from_ref(request));
                if let Some(answer) = self.dock.answers.pop() {
                    let operation = match answer {
                        Answer::Permission {
                            request_id,
                            option_id,
                        } => Operation::Permission {
                            request_id,
                            option_id,
                        },
                        Answer::Choice { request_id, value } => {
                            Operation::Elicitation { request_id, value }
                        }
                        Answer::Elicitation { request_id, values } => {
                            Operation::Form { request_id, values }
                        }
                    };
                    if !runtime.send(operation) {
                        self.shown_request = None;
                    }
                }
            }
            Action::SignIn(method) => if let Some(harness) = runtime.sign_in_request().map(|request| request.id.clone()) {
                runtime.start_chat_sign_in(&mut shell.system.settings, harness, method);
            },
            Action::Reopen => runtime.reopen(),
            Action::Retry(tag) => runtime.retry(tag),
            Action::Navigate(_) | Action::CrewAnswer(..) | Action::CrewStart(_) => unreachable!("handled by the shell"),
        }
    }
}

pub(super) fn draw_chat_file(ui: &mut Ui, path: &str, file: Option<&Result<crate::network::TextFile, app_core::client::Error>>) -> Option<Action> {
    use app_core::client::ErrorKind;
    use pxui::{Dialog, DialogButton};
    let mut action = None;
    let reply = ui.dialog("chat-file", path, &[DialogButton::new("Close").cancel()], &Dialog::DEFAULT,
        &mut |ui: &mut Ui| match file {
            None => { ui.label("Loading file…", Label::CAPTION); }
            Some(Ok(file)) => {
                if ui.button("copy-file", "Copy file", &Button::DEFAULT).clicked {
                    let _ = ui.request_clipboard_write(&file.text);
                }
                ui.list("file-lines", file.lines.len(), 18.0, &|i| i as i64, |ui, i| {
                    ui.label(&file.text[file.lines[i].clone()], Label::MONO.ellipsis());
                });
            }
            Some(Err(error)) => {
                ui.label(match error.kind {
                    ErrorKind::NeedsUpdate => "File unavailable or gateway needs update",
                    ErrorKind::Status(403) => "Only the gateway owner can open files from a chat.",
                    _ => error.kind.unavailable_label().unwrap_or("Couldn't open the file"),
                }, Label::BODY);
                app_ui::shell::copy_trace(ui, error.trace.as_deref());
                if !matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(403 | 400))
                    && ui.button("retry-file", "Retry", &Button::DEFAULT).clicked
                {
                    action = Some(Action::OpenFile(path.into()));
                }
            }
        });
    if reply.chosen.is_some() { Some(Action::CloseFile) } else { action }
}

fn review_route(
    machine: &str,
    id: &str,
    filters: &SessionQuery,
    review: bool,
    file: Option<&str>,
) -> Route {
    Route::Session {
        machine: machine.into(),
        id: id.into(),
        filters: SessionQuery {
            review,
            file: file.map(Box::from),
            ..filters.clone()
        },
    }
}

enum GatewayCommand<'a> {
    GoalSheet,
    SetGoal(&'a str),
    Goal(GoalChange),
    Fork,
    Terminal,
}

fn gateway_command(text: &str) -> Option<GatewayCommand<'_>> {
    let text = text.trim();
    let (name, rest) = text.split_once(char::is_whitespace).map_or((text, ""), |(name, rest)| (name, rest.trim()));
    match (name, rest) {
        ("/goal", "") => Some(GatewayCommand::GoalSheet),
        ("/goal", "pause") => Some(GatewayCommand::Goal(GoalChange::Pause)),
        ("/goal", "resume") => Some(GatewayCommand::Goal(GoalChange::Resume)),
        ("/goal", "clear") => Some(GatewayCommand::Goal(GoalChange::Clear)),
        ("/goal", objective) => Some(GatewayCommand::SetGoal(objective)),
        ("/fork", "") => Some(GatewayCommand::Fork),
        ("/terminal", "") => Some(GatewayCommand::Terminal),
        _ => None,
    }
}

fn terminal_switch(row: &SessionRow) -> Option<(Box<str>, app_core::readers::launch::Start)> {
    if row.directory.is_empty()
        || matches!(row.conversation_state.as_ref(), "working" | "needs_you")
        || (row.conversation_state.as_ref() == "starting" && row.ended_at.is_none())
    {
        return None;
    }
    Some((row.node_id.clone(), app_core::readers::launch::Start {
        directory: row.directory.clone(), harness: row.harness.clone(), mode: row.mode.clone(),
        transport: "terminal".into(), agent_session_id: row.agent_session_id.clone(), ..Default::default()
    }))
}

fn chat_shortcut(ui: &Ui, machine: &str, id: &str, filters: &SessionQuery, can_stop: bool) -> Option<Action> {
    use pxui::{KeyCode, Mods};
    if can_stop && !ui.key_down(KeyCode::Alt) && !ui.key_down(KeyCode::Shift)
        && [Mods::META, Mods::CTRL].into_iter().any(|mods| ui.key_pressed(KeyCode::Char('.'), mods))
    {
        return Some(Action::Message(MessageAction::Stop));
    }
    if filters.sub.is_some() && !ui.text_input_focused() && ui.key_pressed(KeyCode::Escape, Mods::NONE) {
        return Some(Action::Navigate(Route::Session {
            machine: machine.into(), id: id.into(), filters: SessionQuery { sub: None, ..filters.clone() },
        }));
    }
    None
}

fn can_stop(store: &Store, live: &Runtime) -> bool {
    writable(store, live)
        && session(store, live).is_some_and(|row| &*row.conversation_state == "working")
        && !live.sends.iter().any(|send| Some(&send.key) == live.selected.as_ref()
            && send.state == SendState::Pending && matches!(send.operation(), Some(Operation::Stop(_))))
}

fn stop_operation(rows: &[Row]) -> Operation {
    Operation::Stop(rows.iter().rev().find(|row| {
        row.kind == Kind::User && row.subagent.is_empty() && !row.steered
    }).and_then(|row| row.prepared_turn.clone()))
}

fn helper_permission(request: &Request) -> bool {
    request.kind == app_core::store::RequestKind::Permission && !request.subagent.is_empty()
}

fn request_sending(live: &Runtime, request: &Request) -> bool {
    live.sends.iter().any(|send| {
        Some(&send.key) == live.selected.as_ref()
            && send.state == SendState::Pending
            && send.operation().and_then(Operation::request_id) == Some(&request.id)
    })
}

fn active_request(live: &Runtime) -> Option<&Request> {
    live.controls()?.requests.iter().find(|request| !helper_permission(request) && !request_sending(live, request))
}

fn queue_changing(live: &Runtime, row: &QueuedPrompt) -> bool {
    live.sends.iter().any(|send| {
        Some(&send.key) == live.selected.as_ref()
            && send.state == SendState::Pending
            && matches!(send.operation(), Some(Operation::Queue { id, .. }) if *id == row.id)
    })
}

fn sent_in(store: &Store, live: &Runtime) -> Option<app_core::recall::Project> {
    let row = session(store, live)?;
    Some(app_core::recall::Project { account: draft_account(store)?.into(), node: row.node_id.clone(), directory: row.directory.clone() })
}

fn session<'a>(store: &'a Store, live: &Runtime) -> Option<&'a SessionRow> {
    let key = live.selected.as_ref()?;
    store.session(&key.node, &key.session)
}

fn chat_step(row: &SessionRow, sending: bool) -> Option<&'static str> {
    if row.reachable && row.archived_at.is_none() && row.closed_at.is_none() && row.ended_at.is_some() && row.resume_pending {
        return Some("Waiting for sign-ins to sync");
    }
    if !row.reachable || row.archived_at.is_some() || row.closed_at.is_some() {
        return None;
    }
    // A message to a stopped chat starts its agent.
    if row.ended_at.is_some() { return sending.then_some("Starting"); }
    Some(match row.launch_step {
        LaunchStep::Clone => "Cloning",
        LaunchStep::None => match row.conversation_state.as_ref() {
            "starting" => "Starting",
            "working" => "Working",
            _ => return None,
        },
        _ => "Starting",
    })
}

fn writable(store: &Store, live: &Runtime) -> bool {
    composable(store, live) && !matches!(live.chat_unavailable(), Some("Offline" | "Needs update"))
        && session(store, live).is_some_and(|row| row.reachable)
}

fn composable(store: &Store, live: &Runtime) -> bool {
    store.auth == Auth::SignedIn
        && live.chat_unavailable() != Some("Needs update")
        && session(store, live).is_some_and(|row| {
            row.transport.as_ref() == "acp"
                && row.archived_at.is_none()
                && row.closed_at.is_none()
                && !live.session_write_pending(row)
        })
}

fn can_retry_message(live: &Runtime) -> bool {
    active_request(live).is_none() && !live.sends.iter().any(|send| {
        live.selected.as_ref() == Some(&send.key) && send.state == SendState::Pending
    })
}

pub(super) fn can_compact(store: &Store, live: &Runtime) -> bool {
    writable(store, live)
        && session(store, live).is_some_and(|row| row.running && row.ended_at.is_none())
        && live.commands().1.iter().any(|command| &*command.name == "/compact")
}

// The loaded history's last word on the goal; the session row only stands in while it has none.
fn goal<'a>(store: &'a Store, live: &'a Runtime) -> Option<&'a app_core::conversation::Goal> {
    let rows = selected_rows(store, live);
    let told = rows.iter().rev().chain(earlier_rows(live, rows).iter().rev()).find_map(|row| match row.extra.as_deref() {
        Some(Extra::Goal(goal)) => Some(goal),
        _ => None,
    });
    told.or_else(|| session(store, live)?.goal.as_ref())
}

fn earlier_rows<'a>(live: &'a Runtime, rows: &[Row]) -> &'a [Row] {
    let earlier = &live.chat_reads.earlier;
    let count = rows.first().map_or(earlier.len(), |first| {
        earlier.partition_point(|row| row.id < first.id)
    });
    &earlier[..count]
}

pub(super) fn selected_rows<'a>(store: &'a Store, live: &'a Runtime) -> &'a [Row] {
    live.selected
        .as_ref()
        .and_then(|key| {
            store
                .cached_chats
                .iter()
                .find(|chat| chat.node == key.node && chat.session == key.session)
        })
        .filter(|chat| !chat.rows.is_empty())
        .map(|chat| chat.rows.as_slice())
        .or_else(|| live.selected_start()?.first.as_ref().map(std::slice::from_ref))
        .unwrap_or_default()
}

#[test]
fn launch_status_stays_below_the_first_message() {
    use app_core::readers::launch::{FirstImage, Start};
    use pxui::{FrameIn, Role, testing};
    let start = Start {
        id: "chat".into(),
        transport: "acp".into(),
        first_message: "First prompt".into(),
        first_images: vec![FirstImage { name: "screen.png".into(), data: std::sync::Arc::new(vec![1]) }],
        ..Default::default()
    };
    let mut first = start.first_row().unwrap();
    let mut view = LiveRows::default();
    let images = Images::default();
    let mut store = Store::default();
    store.sessions.push(start.provisional("desk"));
    let route = app_ui::parse("/sessions/desk/chat").unwrap();
    let mut app = app_ui::AppUi::new(route.clone());
    app.shell_mut().new_sheet.record_start("chat".into(), false);
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let mut position = None;
    for (phase, state, label) in [
        (LaunchStep::Pending, "starting", Some("Starting")),
        (LaunchStep::Clone, "starting", Some("Cloning")),
        (LaunchStep::Worktree, "starting", Some("Starting")),
        (LaunchStep::Install, "starting", Some("Starting")),
        (LaunchStep::Startup, "starting", Some("Starting")),
        (LaunchStep::Handshake, "starting", Some("Starting")),
        (LaunchStep::SignIn, "starting", Some("Starting")),
        (LaunchStep::None, "working", Some("Working")),
        (LaunchStep::None, "idle", None),
    ] {
        let row = &mut store.sessions[0];
        row.launch_step = phase;
        row.conversation_state = state.into();
        if phase == LaunchStep::Startup {
            row.directory = "/fixture/checkout".into();
            first.attachments[0].sha = "a".repeat(64).into();
        }
        let step = chat_step(row, false);
        assert_eq!(step, label);
        app.shell_mut().sessions_changed();
        view.set_progress(step.map(|step| (0.0, step)));
        let rows = std::slice::from_ref(&first);
        view.prepare(&[], rows, "");
        for _ in 0..2 {
            ui.frame(&FrameIn::new(900.0, 600.0), &mut |ui| {
                app.frame_with_session(ui, &store, &mut |ui, selected, part| {
                    assert_eq!(selected, &route);
                    if !matches!(part, app_ui::shell::ChatPart::Chat(_)) { return; }
                    ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], rows, &images, &store, None); });
                });
            }).unwrap();
        }
        let prompt = testing::find(&ui, Role::Label, "First prompt").unwrap();
        let current = (prompt.x, prompt.y);
        assert_eq!(current, *position.get_or_insert(current));
        if let Some(label) = label {
            let line = testing::find(&ui, Role::Label, label).unwrap();
            assert!(line.y >= prompt.y + prompt.h);
        } else {
            assert!(testing::find(&ui, Role::Label, "Working").is_none());
        }
    }
}

#[test]
fn chat_file_preview_shows_its_controls() {
    use pxui::{doc, testing, Role};
    let file = Ok(crate::network::TextFile::new("Test results\nBuild passed\n".into()));
    let ui = doc::frames(2, &mut |ui| { draw_chat_file(ui, "/tmp/results.txt", Some(&file)); });
    assert!(testing::find(&ui, Role::Button, "Copy file").is_some());
    assert!(testing::find(&ui, Role::Label, "Test results").is_some());
    let file = Err(app_core::client::ErrorKind::NeedsUpdate.into());
    let ui = doc::frames(2, &mut |ui| { draw_chat_file(ui, "/tmp/results.txt", Some(&file)); });
    assert!(testing::find(&ui, Role::Button, "Retry").is_none());
}

#[cfg(test)]
#[test]
fn gateway_slash_commands_keep_agent_text_and_preserve_the_terminal_session() {
    assert!(matches!(gateway_command("/goal"), Some(GatewayCommand::GoalSheet)));
    assert!(matches!(gateway_command("/goal pause"), Some(GatewayCommand::Goal(GoalChange::Pause))));
    assert!(matches!(gateway_command("/goal  Ship the fix"), Some(GatewayCommand::SetGoal("Ship the fix"))));
    assert!(matches!(gateway_command("/fork"), Some(GatewayCommand::Fork)));
    assert!(matches!(gateway_command("/terminal"), Some(GatewayCommand::Terminal)));
    assert!(gateway_command("/compact").is_none());
    assert!(gateway_command("/goalpost").is_none());

    let mut row = SessionRow {
        node_id: "desk".into(), directory: "/work/app".into(),
        agent_session_id: Some("resume-this-agent".into()), conversation_state: "working".into(),
        ..Default::default()
    };
    assert!(terminal_switch(&row).is_none());
    row.conversation_state = "idle".into();
    let (node, start) = terminal_switch(&row).unwrap();
    assert_eq!(&*node, "desk");
    assert_eq!(start.transport.as_ref(), "terminal");
    assert_eq!(start.agent_session_id.as_deref(), Some("resume-this-agent"));
}

#[cfg(test)]
#[test]
fn open_chat_details_recheck_after_the_turn_and_only_once_per_revision() {
    let mut view = LiveView::default();
    let mut row = SessionRow {
        last_seq: 10,
        reachable: true,
        conversation_state: "working".into(),
        ..Default::default()
    };
    assert!(!view.refresh_details(Some(&row), false));
    view.details_open = true;
    assert!(view.refresh_details(Some(&row), false));
    row.last_seq = 11;
    assert!(!view.refresh_details(Some(&row), false));
    row.last_seq = 12;
    row.conversation_state = "idle".into();
    assert!(!view.refresh_details(Some(&row), true));
    row.reachable = false;
    assert!(!view.refresh_details(Some(&row), false));
    row.reachable = true;
    assert!(view.refresh_details(Some(&row), false));
    assert!(!view.refresh_details(Some(&row), false));
    view.details_open = false;
    assert!(!view.refresh_details(Some(&row), false));
    view.review_open = true;
    assert!(view.refresh_details(Some(&row), false));
    view.select(None);
    assert!(!view.refresh_details(Some(&row), false));
}

#[cfg(test)]
#[test]
fn earlier_history_delays_the_placeholder_keeps_rows_and_offers_retry() {
    use pxui::{FrameIn, Role, testing};

    let mut loading = app_ui::LoadingRows::default();
    let mut ui = Ui::new(&app_ui::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for (time, pending, failed, visible) in [
        (1.0, true, false, false),
        (1.29, true, false, false),
        (1.31, true, false, true),
        (1.32, false, true, false),
        (1.35, true, false, false),
        (1.4, false, false, false),
        (1.5, false, false, false),
    ] {
        ui.frame(&FrameIn::new(740.0, 960.0).time(time), &mut |ui| {
            let mut reads = crate::runtime::ChatReads::default();
            (reads.earlier_pending, reads.earlier_failed) = (pending, failed);
            draw_earlier(ui, &mut loading, (time < 1.5).then_some(7), &reads);
            ui.label("Visible message", Label::BODY);
        }).unwrap();
        assert_eq!(testing::find(&ui, Role::StatusBar, "Loading earlier messages").is_some(), visible);
        assert_eq!(testing::find(&ui, Role::Button, "Retry").is_some(), failed);
        assert!(testing::find(&ui, Role::Label, "Visible message").is_some());
        assert_eq!(testing::find(&ui, Role::Label, "Beginning of conversation").is_some(), time == 1.5);
    }
}

#[cfg(test)]
#[test]
fn crew_timeline_draws_build_wake_handoff_and_saved_skill() {
    use pxui::{FrameIn, Role, testing};

    let feed = crate::system_data::crew_timeline_fixture();
    let mut store = Store::default();
    store.sessions.push(app_core::store::SessionRow {
        node_id: "desk".into(), id: "build-a".into(), name: "Check tests".into(), directory: "/work/agentpack".into(),
        conversation_state: "working".into(), reachable: true, ..Default::default()
    });
    let mut view = LiveView::default();
    let mut ui = Ui::new(&app_ui::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let image = Images::default();
    let (mut crew, mut panes) = (crew::crew_fixture(), Panes::default());
    let route = Route::Thread { id: "fixture-thread".into(), context: None };
    for i in 0..3 {
        ui.frame(&FrameIn::new(740.0, 960.0).time(f64::from(i + 1)), &mut |ui| {
            view.draw_crew(ui, &route, (&mut crew, &mut panes), CrewLog { feed: Some(&feed), ..CrewLog::default() }, &store, &image);
        }).unwrap();
        view.rows.finish(&ui);
    }
    for text in ["Review results", "Review the branch", "Build checks"] {
        assert!(ui.a11y_nodes().iter().any(|node| ui.a11y_name_of(node).contains(text)), "{text}");
    }
    assert!(testing::find(&ui, Role::Link, "Check tests").is_some());
    assert!(testing::find(&ui, Role::Label, " · agentpack · desk").is_some());
}

#[cfg(test)]
#[test]
fn a_crew_reply_and_a_note_arrive_at_the_end_of_the_thread() {
    use pxui::FrameIn;

    let mut feed = crate::system_data::CrewFeed::default();
    let say = |feed: &mut crate::system_data::CrewFeed, id: u64, kind: crew::PostKind| {
        let text = format!("Message {id}. {}", "It wraps over a few lines of the thread. ".repeat(id as usize % 5 * 9 + 3));
        feed.rows.push(app_core::conversation::Row { id, text, kind: app_core::conversation::Kind::Agent, ..Default::default() });
        feed.posts.push(crew::Post { id, by: "scout".into(), kind });
        feed.span = (1, id);
    };
    for id in 1..=21 { say(&mut feed, id, crew::PostKind::Reply { first: true }); }
    let (mut view, mut crew, mut panes, image, store) = (LiveView::default(), crew::crew_fixture(), Panes::default(), Images::default(), Store::default());
    let route = Route::Thread { id: crew.threads[0].id.clone(), context: None };
    let mut ui = Ui::new(&app_ui::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut at = 0.0;
    let mut run = |ui: &mut Ui, crew: &mut Crew, feed: &crate::system_data::CrewFeed, frames: usize| for _ in 0..frames {
        at += 1.0 / 60.0;
        ui.frame(&FrameIn::new(740.0, 600.0).time(at), &mut |ui| {
            view.draw_crew(ui, &route, (crew, &mut panes), CrewLog { feed: Some(feed), ..CrewLog::default() }, &store, &image);
        }).unwrap();
        view.rows.finish(ui);
    };
    crew.threads[0].working = true;
    run(&mut ui, &mut crew, &feed, 120);
    crew.threads[0].working = false;
    for (id, kind) in [(22, crew::PostKind::Reply { first: true }), (23, crew::PostKind::Line("Message 23. joined".into()))] {
        say(&mut feed, id, kind);
        let end = |ui: &Ui| ui.a11y_nodes().iter().find(|node| ui.a11y_name_of(node).starts_with(&format!("Message {id}."))).map(|node| node.rect.y + node.rect.h).expect("the new post is in view");
        run(&mut ui, &mut crew, &feed, 1);
        let first = end(&ui);
        run(&mut ui, &mut crew, &feed, 60);
        assert!((first - end(&ui) - 4.0).abs() < 0.1, "post {id} rises into place");
        assert!((560.0..600.0).contains(&end(&ui)), "post {id} ends at {}", end(&ui));
    }
}

#[cfg(test)]
#[test]
fn crew_asks_hide_answered_questions_and_submit_the_open_build_request() {
    let asks = crate::system_data::crew_ask_fixture();
    assert_eq!(asks.iter().map(|ask| ask.seq).collect::<Vec<_>>(), [6]);
    assert_eq!(crew_ask_click(&asks, "Start"), (6, "start".into()));

    let choices = crate::system_data::crew_choice_fixture();
    assert!(matches!(&choices[0].kind, crew::AskKind::Question { options, .. } if options.len() == 2));
    assert_eq!(crew_ask_click(&choices, "review"), (8, "review".into()));
}

#[cfg(test)]
fn crew_ask_click(asks: &[crew::Ask], button: &str) -> (u64, Box<str>) {
    use pxui::{Event, FrameIn, Role, testing};
    let mut view = LiveView::default();
    let mut ui = Ui::new(&app_ui::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let images = Images::default();
    let (mut crew, mut panes) = (crew::crew_fixture(), Panes::default());
    let route = Route::Thread { id: "fixture-thread".into(), context: None };
    let mut action = None;
    let mut draw = |ui: &mut Ui| {
        action = view.draw_crew(ui, &route, (&mut crew, &mut panes), CrewLog { asks, ..CrewLog::default() }, &Store::default(), &images).or(action.take());
    };
    ui.frame(&FrameIn::new(740.0, 960.0), &mut draw).unwrap();
    let start = testing::find(&ui, Role::Button, button).unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let events = [Event::pointer(kind, 0, f64::from(start.x + start.w / 2.0), f64::from(start.y + start.h / 2.0))];
        ui.frame(&FrameIn::new(740.0, 960.0).events(&events), &mut draw).unwrap();
    }
    let Some(Action::CrewAnswer(seq, answer)) = action else { panic!("expected an answer to the request") };
    (seq, answer)
}

fn config_operation(option: &app_core::store::ConfigSetting, index: usize, pending: Option<usize>) -> Option<Operation> {
    let value = app_core::chat_config::Selection::from_option(option, index, pending)?;
    Some(Operation::Configure { key: option.id.clone(), value })
}

#[test]
fn chat_shortcuts_leave_helpers_and_stop_only_live_turns() {
    use input::{Event, Key};
    use pxui::{KeyCode, testing};
    let filters = SessionQuery { sub: Some("helper".into()), ..Default::default() };
    let mut ui = pxui::doc::frames(1, &mut |_| {});
    testing::key(&mut ui, KeyCode::Escape, &mut |ui| {
        assert!(matches!(chat_shortcut(ui, "desk", "chat", &filters, true), Some(Action::Navigate(Route::Session { filters: SessionQuery { sub: None, .. }, .. }))));
    });
    let mut events = pxui_host::Events::default();
    for modifier in [Key::Ctrl, Key::Meta] {
        testing::frame(&mut ui, events.encode(&[Event::KeyPressed(modifier), Event::KeyPressed(Key::KeyChar('.'))]), &mut |ui| {
            assert!(matches!(chat_shortcut(ui, "desk", "chat", &filters, true), Some(Action::Message(MessageAction::Stop))));
            assert!(chat_shortcut(ui, "desk", "chat", &filters, false).is_none());
        });
        testing::frame(&mut ui, events.encode(&[Event::KeyReleased(modifier), Event::KeyReleased(Key::KeyChar('.'))]), &mut |_| {});
    }
}

#[test]
fn stop_uses_the_prepared_turn_even_after_steering_or_helper_prompts() {
    let prepared = "a".repeat(32);
    let rows = [
        Row { kind: Kind::User, prepared_turn: Some(prepared.clone().into()), ..Default::default() },
        Row { kind: Kind::User, steered: true, ..Default::default() },
        Row { kind: Kind::User, subagent: "helper".into(), ..Default::default() },
        Row { kind: Kind::User, ..Default::default() },
    ];
    assert!(matches!(stop_operation(&rows[..3]), Operation::Stop(Some(id)) if id.as_ref() == prepared));
    assert!(matches!(stop_operation(&rows), Operation::Stop(None)));
}

#[cfg(test)]
#[test]
fn a_long_page_shapes_only_its_visible_rows_in_the_first_frame() {
    use app_core::conversation::Conversation;
    use pxui::FrameIn;
    let paragraph = "A paragraph of **markdown** with `code`, a [link](https://example.test) and enough words to wrap across several lines in the transcript. ";
    let mut decoder = Conversation::default();
    let (mut seq, mut bytes) = (0, 0);
    for turn in 0..80 {
        let message = paragraph.repeat(20);
        let lines = [
            format!(r#"{{"seq":{},"kind":"prompt","payload":{{"text":"Question {turn} about the build"}}}}"#, { seq += 1; seq }),
            format!(r#"{{"seq":{},"kind":"tool_call","payload":{{"toolCallId":"t{turn}","status":"completed","title":"Read notes","rawOutput":"{}"}}}}"#, { seq += 1; seq }, "x".repeat(150)),
            format!(r#"{{"seq":{},"kind":"tool_call","payload":{{"toolCallId":"u{turn}","status":"completed","title":"Run tests","rawOutput":"{}"}}}}"#, { seq += 1; seq }, "y".repeat(150)),
            format!(r#"{{"seq":{},"kind":"agent_message_chunk","payload":{{"text":"{message}"}}}}"#, { seq += 1; seq }),
        ];
        for line in lines {
            bytes += line.len();
            decoder.ingest(line.as_bytes()).unwrap();
        }
    }
    let rows = decoder.rows().to_vec();
    let mut view = LiveRows::default();
    view.prepare(&[], &rows, "");
    let images = Images::default();
    let store = Store::default();
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    let mut frame = |ui: &mut Ui, view: &mut LiveRows| {
        let before = ui.text_layout_count();
        ui.frame(&FrameIn::new(900.0, 600.0), &mut |ui| {
            ui.column(Node::column().h(Size::Grow), |ui| { view.draw(ui, &[], &rows, &images, &store, None); });
        }).unwrap();
        ui.text_layout_count() - before
    };
    let shaped = frame(&mut ui, &mut view);
    assert!(bytes > 250 * 1024);
    assert!((shaped as usize) < rows.len() / 4, "{shaped} of {} rows shaped in the first frame", rows.len());
}

#[cfg(test)]
#[test]
fn a_chat_opened_before_draws_its_cached_rows_in_the_first_frame_after_the_click() {
    use app_core::conversation::Row;
    use app_core::snapshot::CachedChat;
    use pxui::{testing, FrameIn, Role};
    use std::path::PathBuf;
    use std::sync::Arc;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = app_core::gateway::Gateway::new(&format!("http://{}", listener.local_addr().unwrap()), "", "fixture").unwrap();
    drop(listener);
    let data = PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t"));
    let storage = app_core::auth::TokenStorage { save: |_, _| Ok(()), load: |_| Ok(None) };
    let client = app_core::client::Client::new(gateway.clone(), storage).unwrap();
    let mut runtime = Runtime::start(
        Arc::new(|| {}),
        crate::startup::Setup { gateway, data, snapshot_sign_in: None },
        crate::startup::Ready { client, storage, sessions: None },
        "fixture@example.test".into(),
    ).unwrap();
    let mut store = Store::default();
    store.cached_chats.push(CachedChat {
        node: "desk".into(), session: "chat".into(),
        rows: vec![Row { id: 1, kind: Kind::User, text: "Cached question".into(), ..Row::default() }],
    });
    let route = app_ui::parse("/sessions/desk/chat").unwrap();
    let mut app = app_ui::AppUi::new(route.clone());
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let images = Images::default();
    let mut view = LiveView::default();
    // The click: selection, then one frame.
    assert!(runtime.select(&mut ui, Some(("desk", "chat"))));
    view.select(runtime.selected.as_ref());
    view.prepare(&store, &mut runtime, &route, 0.0);
    ui.frame(&FrameIn::new(900.0, 600.0), &mut |ui| {
        app.frame_with_session(ui, &store, &mut |ui, selected, part| {
            if matches!(part, app_ui::shell::ChatPart::Chat(_)) { view.draw(ui, &store, &runtime, &images, selected, part); }
        });
    }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Cached question").is_some());
}
