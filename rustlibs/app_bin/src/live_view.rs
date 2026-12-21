use crate::network::ChatKey;
use crate::runtime::{Runtime, SendState, Sending};
use app_core::auth::Auth;
use app_core::chat_controls::{Operation, QueuedPrompt};
use app_core::conversation::Row;
use app_core::store::{Request, SessionRow, Store};
use app_ui::{
    chat::{
        inspector, live_goal_header, Answer, Composer, ComposerAction, Dock, Goal, GoalAction,
        Inspection, LiveRows, RequestAction, Review, ReviewAction,
    },
    Route, SessionQuery,
};
use pxui::images::Images;
use pxui::ui::{Node, Size};
use pxui::{Button, Label, Ui};

#[derive(Default)]
pub(super) struct LiveView {
    drafts: Vec<(ChatKey, Composer)>,
    draft: Option<usize>,
    dock: Dock,
    shown_request: Option<Box<str>>,
    pub rows: LiveRows,
    loading: app_ui::LoadingRows,
    pub inspector_open: bool,
    goal_open: bool,
    goal: Goal,
    review: Review,
    review_open: bool,
    earlier_count: usize,
    earlier_cursor: Option<u64>,
}

pub(super) enum Action {
    Compose(ComposerAction),
    Queue(usize, bool),
    Answer(RequestAction),
    Retry(u64),
    Navigate(Route),
    Inspector(bool),
    OpenGoal,
    Goal(GoalAction),
    Earlier(u64),
    ReloadDetails,
}

impl LiveView {
    pub fn select(&mut self, key: Option<&ChatKey>) {
        self.draft = key.map(|key| {
            self.drafts
                .iter()
                .position(|(existing, _)| existing == key)
                .unwrap_or_else(|| {
                    self.drafts.push((key.clone(), Composer::default()));
                    self.drafts.len() - 1
                })
        });
        self.rows = LiveRows::default();
        self.shown_request = None;
        self.loading = Default::default();
        self.inspector_open = false;
        self.goal_open = false;
        self.goal = Goal::default();
        self.review = Review::default();
        self.review_open = false;
        self.earlier_count = 0;
        self.earlier_cursor = None;
    }

    pub fn crew_target(&mut self, route: &Route) -> bool {
        let target = match route {
            Route::Thread { id, .. } => Some(("", id.as_ref())),
            Route::NewThread { with } => Some((with.as_deref().unwrap_or_default(), "new")),
            _ => None,
        };
        let current = self.draft.map(|i| {
            let key = &self.drafts[i].0;
            (key.node.as_ref(), key.session.as_ref())
        });
        if current == target {
            return false;
        }
        let key = target.map(|(agent, id)| ChatKey {
            node: agent.into(),
            session: id.into(),
        });
        self.select(key.as_ref());
        true
    }

    #[cfg(target_os = "ios")]
    pub fn draft(&self) -> &str {
        self.draft.map_or("", |index| self.drafts[index].1.draft())
    }

    #[cfg(target_os = "ios")]
    pub fn restore_draft(&mut self, text: &str) {
        if let Some(index) = self.draft {
            self.drafts[index].1.restore_draft(text);
        }
    }

    pub fn draw_crew(
        &mut self,
        ui: &mut Ui,
        rows: &[Row],
        sends: &[Sending],
        thread: Option<&str>,
        can_send: bool,
        images: &Images,
    ) -> Option<Action> {
        let mut action = None;
        ui.column(Node::column().w(Size::Grow).h(Size::Grow).gap(8.0), |ui| {
            action = self
                .rows
                .draw(ui, &[], rows, images, None)
                .map(Action::Navigate);
            for send in sends
                .iter()
                .filter(|send| Some(send.key.session.as_ref()) == thread)
            {
                let Some(text) = send.crew_text() else {
                    continue;
                };
                ui.id(send.tag, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(text, Label::BODY);
                        if send.state == SendState::Pending {
                            ui.label("Pending", Label::CAPTION);
                        } else if ui.button("retry", "Retry", &Button::DEFAULT).clicked {
                            action = Some(Action::Retry(send.tag));
                        }
                    });
                });
            }
            if can_send {
                if let Some(i) = self.draft {
                    if let Some(edit) = self.drafts[i].1.draw(ui) {
                        action = Some(Action::Compose(edit));
                    }
                }
            }
        });
        action
    }

    pub fn apply_crew(
        &mut self,
        action: Action,
        runtime: &mut Runtime,
        thread: Option<&str>,
        agent: Option<&str>,
    ) {
        match action {
            Action::Compose(ComposerAction::Submit(_)) => {
                if let Some(i) = self.draft {
                    let composer = &mut self.drafts[i].1;
                    if runtime.send_crew(thread, agent, composer.input().0) {
                        composer.sent_live();
                        self.rows.jump_to_latest();
                    }
                }
            }
            Action::Compose(edit) => {
                if let Some(i) = self.draft {
                    self.drafts[i].1.edit(edit);
                }
            }
            Action::Retry(tag) => runtime.retry(tag),
            _ => {}
        }
    }

    pub(super) fn draw_loading(&mut self, ui: &mut Ui, pending: bool) -> bool {
        self.loading.draw(ui, pending, "Loading conversation")
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn attach(&mut self, paths: &[String], store: &Store, live: &Runtime) -> bool {
        if writable(store, live) {
            if let Some(i) = self.draft {
                self.drafts[i].1.attach(paths);
                return true;
            }
        }
        false
    }

    pub fn attachment_budget(&self, store: &Store, live: &Runtime) -> Option<(usize, u64)> {
        if !writable(store, live) {
            return None;
        }
        let (key, composer) = self.drafts.get(self.draft?)?;
        if live.selected.as_ref() != Some(key) {
            return None;
        }
        let files = composer.input().1;
        let bytes = files
            .iter()
            .map(app_core::images::Attachment::resident_bytes)
            .sum();
        Some((
            32usize.saturating_sub(files.len()),
            app_core::images::ATTACHMENT_LIMIT.saturating_sub(bytes),
        ))
    }

    pub fn attach_prepared(
        &mut self,
        files: Vec<app_core::images::Attachment>,
        store: &Store,
        live: &Runtime,
    ) -> bool {
        let Some((slots, remaining)) = self.attachment_budget(store, live) else {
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
        self.drafts[index].1.attach_prepared(files);
        true
    }

    pub fn prepare(&mut self, store: &Store, live: &mut Runtime, route: &Route) -> bool {
        let Route::Session { filters, .. } = route else {
            return false;
        };
        if filters.review && !self.review_open && store.auth == Auth::SignedIn {
            live.load_chat_details(session(store, live).map_or("", |row| row.directory.as_ref()));
        }
        self.review_open = filters.review && store.auth == Auth::SignedIn;
        let earlier_cursor = live.chat_earlier_cursor();
        let redraw = self.earlier_cursor != earlier_cursor;
        self.earlier_cursor = earlier_cursor;
        let rows = selected_rows(store, live);
        let earlier = earlier_rows(live, rows);
        if earlier.len() != self.earlier_count {
            self.earlier_count = earlier.len();
            self.rows.show_earlier();
        }
        self.rows
            .prepare(earlier, rows, filters.sub.as_deref().unwrap_or_default());
        let request = active_request(live).filter(|_| writable(store, live));
        let id = request.map(|request| &*request.id);
        if self.shown_request.as_deref() != id {
            self.shown_request = id.map(Box::from);
            self.dock.reset(request.map_or(&[], std::slice::from_ref));
        }
        redraw
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        live: &Runtime,
        images: &Images,
        route: &Route,
    ) -> Option<Action> {
        let Route::Session {
            machine,
            id,
            filters,
        } = route
        else {
            return None;
        };
        if !live
            .selected
            .as_ref()
            .is_some_and(|key| key.node == *machine && key.session == *id)
        {
            return None;
        }
        let mut action = None;
        let session = session(store, live);
        let editable = writable(store, live);
        let rows = selected_rows(store, live);
        let sub = match route {
            Route::Session {
                machine,
                id,
                filters,
            } => Some((machine.as_ref(), id.as_ref(), filters)),
            _ => None,
        };
        let request = active_request(live).filter(|_| editable);
        let reads = &live.chat_reads;
        let goal = session.and_then(|row| row.goal.as_ref());
        let before = self.earlier_cursor;
        let earlier = earlier_rows(live, rows);
        ui.column(Node::column().h(Size::Grow).gap(8.0), |ui| {
            if let Some(session) = session {
                let name = if session.name.is_empty() {
                    &session.id
                } else {
                    &session.name
                };
                ui.row(Node::row().gap(8.0).pad_x(16.0), |ui| {
                    ui.label(name, Label::TITLE.grow());
                    if ui.button("details", "Details", &Button::DEFAULT).clicked {
                        action = Some(Action::Inspector(true));
                    }
                    if ui.button("review", "Review", &Button::DEFAULT).clicked {
                        action = Some(Action::Navigate(review_route(
                            machine, id, filters, true, None,
                        )));
                    }
                    if editable && ui.button("goal", "Goal", &Button::DEFAULT).clicked {
                        action = Some(Action::OpenGoal);
                    }
                });
            }
            if let Some((machine, id, filters)) = sub {
                if filters.sub.is_some()
                    && ui
                        .button("parent", "Back to chat", &Button::DEFAULT)
                        .clicked
                {
                    action = Some(Action::Navigate(Route::Session {
                        machine: machine.into(),
                        id: id.into(),
                        filters: SessionQuery {
                            sub: None,
                            ..filters.clone()
                        },
                    }));
                }
            }
            if let Some(before) = before {
                let label = if reads.earlier_pending {
                    "Working"
                } else if reads.earlier_failed {
                    "Retry"
                } else {
                    "Load earlier messages"
                };
                if ui
                    .button(
                        "earlier",
                        label,
                        &Button::DEFAULT.disabled(reads.earlier_pending),
                    )
                    .clicked
                {
                    action = Some(Action::Earlier(before));
                }
            }
            let pending = rows.is_empty()
                && earlier.is_empty()
                && store.auth == Auth::SignedIn
                && live.loading_chat();
            if !self.draw_loading(ui, pending) {
                if let Some(next) = self.rows.draw(ui, earlier, rows, images, sub) {
                    action = Some(Action::Navigate(next));
                }
            }
            if let Some(session) = session {
                if session.archived_at.is_some() || session.closed_at.is_some() {
                    ui.label("Read-only", Label::CAPTION);
                } else if request.is_none() && session.conversation_state.as_ref() == "working" {
                    ui.label("Working", Label::CAPTION);
                }
            }
            if let Some(request) = request {
                if let Some(answer) = self.dock.draw(ui, std::slice::from_ref(request)) {
                    action = Some(Action::Answer(answer));
                }
            }
            if let Some(goal) = goal {
                if let Some(change) = live_goal_header(ui, goal, editable) {
                    action = Some(Action::Goal(change));
                }
            }
            if let Some(controls) = live.controls() {
                for (i, queued) in controls
                    .queue
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| !queue_changing(live, row))
                {
                    ui.id(i as u64, |ui| {
                        ui.row(Node::row().gap(8.0), |ui| {
                            ui.label("Pending", Label::CAPTION);
                            ui.label(&queued.text, Label::BODY);
                            for file in &queued.files {
                                ui.label(file, Label::CAPTION);
                            }
                            if editable && !queued.steering {
                                if ui.button("send-now", "Send now", &Button::DEFAULT).clicked {
                                    action = Some(Action::Queue(i, true));
                                }
                                if ui.button("remove", "Remove", &Button::DEFAULT).clicked {
                                    action = Some(Action::Queue(i, false));
                                }
                            }
                        });
                    });
                }
            }
            for send in live.sends.iter().filter(|send| {
                Some(&send.key) == live.selected.as_ref()
                    || (send.source.is_some() && send.source.as_ref() == live.selected.as_ref())
            }) {
                ui.id(send.tag, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        if let Some(Operation::Prompt { text, files, .. }) = send.operation() {
                            ui.label(text, Label::BODY);
                            for file in files {
                                ui.label(file.name(), Label::CAPTION);
                            }
                            if send.state == SendState::Pending {
                                ui.label("Pending", Label::CAPTION);
                            }
                        }
                        if send.source.is_some() && send.state == SendState::Pending {
                            ui.label("Sending to Crew", Label::CAPTION);
                        }
                        if editable
                            && send.state == SendState::Retry
                            && ui.button("retry", "Retry", &Button::DEFAULT).clicked
                        {
                            action = Some(Action::Retry(send.tag));
                        }
                    });
                });
            }
            if editable {
                if let Some(composer) = self.draft.map(|i| &mut self.drafts[i].1) {
                    if let Some(edit) = composer.draw_with_attachments(ui) {
                        action = Some(Action::Compose(edit));
                    }
                }
            }
        });
        if self.inspector_open {
            let details = reads.details.as_ref();
            if inspector(
                ui,
                Inspection {
                    context: details.and_then(|value| value.context.as_deref()),
                    context_detail: details.and_then(|value| value.context_detail.as_deref()),
                    cost: details.and_then(|value| value.cost.as_deref()),
                    plan: details.and_then(|value| value.plan.as_deref()),
                    agent_session_id: session
                        .and_then(|row| row.agent_session_id.as_deref())
                        .filter(|id| !id.is_empty()),
                    pending: reads.details_pending,
                    failed: reads.details_failed,
                },
            ) {
                action = Some(Action::Inspector(false));
            }
        }
        if self.goal_open && editable {
            if let Some(change) = self.goal.draw(ui) {
                action = Some(Action::Goal(change));
            }
        }
        if filters.review && store.auth == Auth::SignedIn {
            let files = reads
                .details
                .as_ref()
                .map_or(&[][..], |details| details.files.as_slice());
            let file = filters
                .file
                .as_deref()
                .and_then(|path| files.iter().position(|file| file.path.as_ref() == path))
                .unwrap_or_default();
            self.review.selected = Some(file);
            let empty = if reads.details_failed {
                "Couldn't load changes"
            } else if reads.details_pending || reads.details.is_none() {
                "Working"
            } else {
                "No changes."
            };
            if let Some(change) = self.review.draw(ui, files, empty, reads.details_failed) {
                match change {
                    ReviewAction::Close => {
                        action = Some(Action::Navigate(review_route(
                            machine, id, filters, false, None,
                        )))
                    }
                    ReviewAction::Select(index) | ReviewAction::Open(index) => {
                        if let Some(file) = files.get(index) {
                            action = Some(Action::Navigate(review_route(
                                machine,
                                id,
                                filters,
                                true,
                                Some(&file.path),
                            )));
                        }
                    }
                    ReviewAction::Retry => action = Some(Action::ReloadDetails),
                }
            }
        }
        action
    }

    pub fn apply(
        &mut self,
        action: Action,
        runtime: &mut Runtime,
        store: &Store,
        shell: &mut app_ui::shell::Shell,
    ) {
        match action {
            Action::Earlier(before) => runtime.load_chat_earlier(before),
            Action::ReloadDetails => runtime.load_chat_details(
                session(store, runtime).map_or("", |row| row.directory.as_ref()),
            ),
            Action::Inspector(open) => {
                self.inspector_open = open;
                if open {
                    runtime.load_chat_details(
                        session(store, runtime).map_or("", |row| row.directory.as_ref()),
                    );
                }
            }
            Action::OpenGoal if writable(store, runtime) => {
                self.goal
                    .begin(session(store, runtime).and_then(|row| row.goal.as_ref()));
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
            Action::Goal(_) | Action::OpenGoal => {}
            Action::Compose(ComposerAction::Submit(interrupt)) => {
                let Some(i) = self.draft else { return };
                let composer = &mut self.drafts[i].1;
                let (text, files) = composer.input();
                let session = session(store, runtime);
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
                let steer = !starting
                    && (interrupt
                        || (working && !waiting && capability.is_some_and(|caps| caps.steering)));
                let image_supported = if starting {
                    None
                } else {
                    capability
                        .and_then(|caps| caps.prompt.as_ref())
                        .and_then(|caps| caps.image)
                };
                let dispatch = if files.is_empty() {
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
                    composer.sent_live();
                    self.rows.jump_to_latest();
                }
            }
            Action::Compose(edit) => {
                if let Some(i) = self.draft {
                    self.drafts[i].1.edit(edit);
                }
            }
            Action::Queue(index, send_now) => {
                if let Some(row) = runtime
                    .controls()
                    .and_then(|controls| controls.queue.get(index))
                {
                    runtime.send(Operation::Queue {
                        id: row.id.clone(),
                        send_now,
                    });
                }
            }
            Action::Answer(action) => {
                let Some(request) = active_request(runtime) else {
                    return;
                };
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
                        Answer::SignIn { harness, method } => {
                            runtime.start_chat_sign_in(&mut shell.system.settings, harness, method);
                            self.shown_request = None;
                            return;
                        }
                    };
                    if !runtime.send(operation) {
                        self.shown_request = None;
                    }
                }
            }
            Action::Retry(tag) => runtime.retry(tag),
            Action::Navigate(_) => unreachable!("handled by the shell"),
        }
    }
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

fn active_request(live: &Runtime) -> Option<&Request> {
    live.sign_in_request().or_else(|| {
        live.controls()?.requests.iter().find(|request| {
            !live.sends.iter().any(|send| {
                Some(&send.key) == live.selected.as_ref()
                    && send.state == SendState::Pending
                    && send.operation().and_then(Operation::request_id) == Some(&request.id)
            })
        })
    })
}

fn queue_changing(live: &Runtime, row: &QueuedPrompt) -> bool {
    live.sends.iter().any(|send| {
        Some(&send.key) == live.selected.as_ref()
            && send.state == SendState::Pending
            && matches!(send.operation(), Some(Operation::Queue { id, .. }) if *id == row.id)
    })
}

fn session<'a>(store: &'a Store, live: &Runtime) -> Option<&'a SessionRow> {
    let key = live.selected.as_ref()?;
    store.session(&key.node, &key.session)
}

fn writable(store: &Store, live: &Runtime) -> bool {
    store.auth == Auth::SignedIn
        && session(store, live).is_some_and(|row| {
            row.transport.as_ref() == "acp"
                && row.archived_at.is_none()
                && row.closed_at.is_none()
                && !live.session_write_pending(row)
        })
}

fn earlier_rows<'a>(live: &'a Runtime, rows: &[Row]) -> &'a [Row] {
    let earlier = &live.chat_reads.earlier;
    let count = rows.first().map_or(earlier.len(), |first| {
        earlier.partition_point(|row| row.id < first.id)
    });
    &earlier[..count]
}

pub(super) fn selected_rows<'a>(store: &'a Store, live: &Runtime) -> &'a [Row] {
    live.selected
        .as_ref()
        .and_then(|key| {
            store
                .cached_chats
                .iter()
                .find(|chat| chat.node == key.node && chat.session == key.session)
        })
        .map_or(&[], |chat| &chat.rows)
}
