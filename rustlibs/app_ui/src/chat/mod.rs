mod composer;
mod config;
mod panels;
mod requests;
mod rows;
mod state;
#[cfg(test)]
mod tests;

use app_core::store::{Chat, Store};
use composer::Composer;
pub use composer::Edit as ComposerAction;
use config::Config;
pub use config::ConfigAction;
use panels::Goal;
pub use panels::{GoalAction, Panel};
use pxui::{
    ui::{Node, SectionList, SectionPart},
    Button, Handle, Label, Ui,
};
use requests::Dock;
pub use requests::{Answer, RequestAction, Value};
use state::State;

pub const REPLY_TEXT: Label = Label::BODY.wrap().grow().line_height(16.8);

const ROW_ESTIMATE: f32 = 44.0;
const END_LINE: f32 = 1.0;
const WORKING_LINE: f32 = 28.0;
const END_TOLERANCE: f32 = 8.0;

#[derive(Clone, Copy)]
pub enum Action {
    Select(usize),
    Expand(u64),
    OpenSubagent(u64),
    OpenSession(u64),
    Parent,
    Latest,
    Compose(ComposerAction),
    Config(ConfigAction),
    Answer(RequestAction),
    OpenPanel(Panel),
    ClosePanel,
    Goal(GoalAction),
}

/// The selected chat and its local view state. The desktop applies actions after pxui returns.
pub struct ChatView {
    chat: usize,
    revision: u64,
    sub: Option<u64>,
    rows: Vec<usize>,
    expanded: Vec<u64>,
    follow: bool,
    reveal: bool,
    list: Option<Handle>,
    tail: Option<Handle>,
    last_offset: f32,
    viewport: f32,
    count: usize,
    visible: Option<(usize, usize)>,
    composers: Vec<Composer>,
    configurations: Vec<Config>,
    requests: Vec<Dock>,
    now: f64,
    working_since: Option<f64>,
    unavailable: bool,
    panel: Option<Panel>,
    goals: Vec<Goal>,
    preview: Option<pxui::Image>,
}

impl ChatView {
    pub fn new(store: &Store) -> Option<Self> {
        let chat = store.chats.first()?;
        let mut view = Self {
            chat: 0,
            revision: 0,
            sub: None,
            rows: Vec::new(),
            expanded: Vec::new(),
            follow: true,
            reveal: true,
            list: None,
            tail: None,
            last_offset: 0.0,
            viewport: 0.0,
            count: 0,
            visible: None,
            composers: store.chats.iter().map(|_| Composer::default()).collect(),
            configurations: store.chats.iter().map(Config::new).collect(),
            requests: store
                .chats
                .iter()
                .map(|chat| {
                    let mut dock = Dock::default();
                    dock.prepare(&chat.requests);
                    dock
                })
                .collect(),
            now: 0.0,
            working_since: None,
            unavailable: false,
            panel: None,
            goals: store.chats.iter().map(|_| Goal::default()).collect(),
            preview: None,
        };
        view.refresh(chat);
        Some(view)
    }

    pub fn refresh(&mut self, chat: &Chat) {
        self.revision = self.revision.wrapping_add(1);
        let sub = self
            .sub
            .and_then(|seq| chat.items.iter().find(|row| row.seq == seq))
            .and_then(|row| row.target.as_deref());
        self.rows.clear();
        self.rows
            .extend(chat.items.iter().enumerate().filter_map(|(index, item)| {
                (item.subagent.as_deref() == sub && rows::visible(&item.kind)).then_some(index)
            }));
        self.reveal = self.follow;
    }

    pub fn frame(&mut self, ui: &mut Ui, store: &Store) -> Option<Action> {
        let chat = &store.chats[self.chat];
        let held = self.requests[self.chat].open(&chat.requests);
        let status = store
            .sessions
            .iter()
            .find(|row| row.id == chat.session_id)
            .map_or("idle", |row| row.conversation_state.as_ref());
        let state = match status {
            "archived" => State::ReadOnly,
            "needs_update" => State::NeedsUpdate,
            "exited" => State::Exited,
            "pending" => State::Pending,
            _ if !held && (chat.working || phase(status).is_some()) => State::Working {
                since: *self.working_since.get_or_insert(self.now),
                step: phase(status).unwrap_or("Thinking"),
            },
            _ => State::Idle,
        };
        if !matches!(state, State::Working { .. }) {
            self.working_since = None;
        }
        self.unavailable = state.unavailable();
        let mut action = None;
        ui.column(Node::column().h_px(ui.view_size().height).gap(8.0), |ui| {
            ui.row(Node::row().gap(8.0).pad_x(16.0), |ui| {
                for (index, chat) in store.chats.iter().enumerate() {
                    let name = store
                        .sessions
                        .iter()
                        .find(|row| row.id == chat.session_id)
                        .map_or(chat.session_id.as_ref(), |row| row.name.as_ref());
                    if ui.button(index as u64, name, &Button::DEFAULT).clicked {
                        action = Some(Action::Select(index));
                    }
                }
                if self.sub.is_some()
                    && ui
                        .button("parent", "Back to chat", &Button::DEFAULT)
                        .clicked
                {
                    action = Some(Action::Parent);
                }
                if ui.button("details", "Details", &Button::DEFAULT).clicked {
                    action = Some(Action::OpenPanel(Panel::Inspector));
                }
                if !state.unavailable() && ui.button("goal", "Goal", &Button::DEFAULT).clicked {
                    action = Some(Action::OpenPanel(Panel::Goal));
                }
            });
            if self.rows.is_empty() && self.composers[self.chat].sent.is_empty() {
                ui.label("No messages yet.", Label::CAPTION);
                self.list = None;
                state.draw(ui, self.now);
            } else if matches!(state, State::Working { .. }) {
                self.thread(ui, chat, state, &mut action);
            } else {
                self.thread(ui, chat, State::Idle, &mut action);
                state.draw(ui, self.now);
            }
            if let Some(goal) = self.goals[self.chat].header(ui, !state.unavailable()) {
                action = Some(Action::Goal(goal));
            }
            if !self.follow
                && ui
                    .button("latest", "Jump to latest", &Button::DEFAULT)
                    .clicked
            {
                action = Some(Action::Latest);
            }
            if !state.unavailable() {
                if let Some(answer) = self.requests[self.chat].draw(ui, &chat.requests) {
                    action = Some(Action::Answer(answer));
                }
                if let Some(edit) = self.composers[self.chat].draw(ui) {
                    action = Some(Action::Compose(edit));
                }
                if let Some(edit) = self.configurations[self.chat].draw(ui, chat) {
                    action = Some(Action::Config(edit));
                }
            }
        });
        match self.panel {
            Some(Panel::Inspector) if panels::inspector(ui, chat, self.revision) => {
                action = Some(Action::ClosePanel)
            }
            Some(Panel::QuickLook) if panels::quick_look(ui, self.preview.as_ref()) => {
                action = Some(Action::ClosePanel)
            }
            Some(Panel::Goal) => {
                if let Some(goal) = self.goals[self.chat].draw(ui) {
                    action = Some(Action::Goal(goal));
                }
            }
            _ => {}
        }
        action
    }

    fn thread(
        &mut self,
        ui: &mut Ui,
        chat: &Chat,
        trailer: State,
        action: &mut Option<Action>,
    ) {
        let sent = &self.composers[self.chat].sent;
        let count = self.rows.len() + sent.len();
        let working = matches!(trailer, State::Working { .. });
        self.tail = None;
        self.visible = None;
        let list = ui.section_list(
            "thread",
            &SectionList::new(count)
                .row_h(ROW_ESTIMATE)
                .measured()
                .overlay_scrollbar()
                .trail(END_LINE + if working { WORKING_LINE } else { 0.0 }),
            &|i| {
                self.rows.get(i).map_or_else(
                    || -(sent[i - self.rows.len()].id as i64),
                    |&index| chat.items[index].seq as i64,
                )
            },
            &mut |ui, part, _| match part {
                SectionPart::Row(i) => {
                    let (first, end) = self.visible.unwrap_or((i, i));
                    self.visible = Some((first.min(i), end.max(i)));
                    if let Some(&index) = self.rows.get(i) {
                        let row = &chat.items[index];
                        if let Some(next) = rows::draw(ui, row, self.expanded.contains(&row.seq)) {
                            *action = Some(next);
                        }
                    } else {
                        let prompt = &sent[i - self.rows.len()];
                        rows::sent(ui, &prompt.text, &prompt.files);
                    }
                }
                SectionPart::Trailing => {
                    trailer.draw(ui, self.now);
                    self.tail = Some(ui.node("end", Node::DEFAULT.h_px(END_LINE)));
                }
                _ => {}
            },
        );
        self.list = Some(list.handle);
        if self.reveal {
            ui.set_scroll_offset(&list.handle, f32::MAX);
            self.reveal = false;
        }
    }

    /// Read settled geometry after pxui has measured the virtual rows.
    pub fn finish_frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let Some(list) = self.list else { return false };
        let rect = ui.rect(&list);
        if rect.h <= 0.0 {
            return false;
        }
        let offset = ui.scroll(&list).settled;
        let at_end = self.tail.is_some_and(|tail| {
            let end = ui.rect(&tail);
            end.h > 0.0 && end.y + end.h <= rect.y + rect.h + END_TOLERANCE
        });
        let was_following = self.follow;
        let count = self.rows.len() + self.composers[self.chat].sent.len();
        let layout_changed = self.viewport != rect.h || self.count != count;
        if at_end {
            self.follow = true;
        } else if offset < self.last_offset - 0.5 && !layout_changed {
            self.follow = false;
        } else if self.follow && layout_changed {
            self.reveal = true;
        }
        self.last_offset = offset;
        self.viewport = rect.h;
        self.count = count;
        if let Some((first, last)) = self.visible {
            let ahead = (last - first + 1) * 2;
            let chat = &store.chats[self.chat];
            let end = (last + ahead + 1).min(self.rows.len());
            for i in (first.saturating_sub(ahead).min(end)..first.min(end)).chain(last + 1..end) {
                let item = &chat.items[self.rows[i]];
                if let Some(text) = &item.text {
                    let _ = ui.prewarm_text(text, &REPLY_TEXT, (rect.w - 32.0).max(0.0));
                }
            }
        }
        self.reveal || was_following != self.follow
    }

    pub fn apply(&mut self, action: Action, store: &Store) {
        match action {
            Action::Expand(seq) => {
                if let Some(i) = self.expanded.iter().position(|id| *id == seq) {
                    self.expanded.swap_remove(i);
                } else {
                    self.expanded.push(seq);
                }
                self.reveal = self.follow;
                return;
            }
            Action::Latest => {
                self.follow = true;
                self.reveal = true;
                return;
            }
            Action::Compose(edit) => {
                let chat = &store.chats[self.chat];
                let session = store.sessions.iter().find(|row| row.id == chat.session_id);
                let online = session.is_none_or(|session| session.reachable);
                if self.composers[self.chat].apply(
                    edit,
                    chat.working,
                    chat.steering,
                    self.requests[self.chat].open(&chat.requests),
                    online,
                    &chat.commands,
                    &chat.file_hints,
                ) {
                    self.follow = true;
                    self.reveal = true;
                }
                return;
            }
            Action::Config(edit) => {
                self.configurations[self.chat].apply(edit);
                return;
            }
            Action::Answer(answer) => {
                self.requests[self.chat].apply(answer, &store.chats[self.chat].requests);
                return;
            }
            Action::OpenPanel(panel) => {
                self.panel = Some(panel);
                return;
            }
            Action::ClosePanel => {
                self.panel = None;
                return;
            }
            Action::Goal(goal) => {
                self.goals[self.chat].apply(goal);
                self.panel = None;
                return;
            }
            Action::Select(index) => {
                self.chat = index;
                self.sub = None;
            }
            Action::OpenSubagent(seq) => self.sub = Some(seq),
            Action::Parent => self.sub = None,
            Action::OpenSession(seq) => {
                let target = store.chats[self.chat]
                    .items
                    .iter()
                    .find(|row| row.seq == seq)
                    .and_then(|row| row.target.as_deref());
                let Some(index) = store
                    .chats
                    .iter()
                    .position(|chat| Some(chat.session_id.as_ref()) == target)
                else {
                    return;
                };
                self.chat = index;
                self.sub = None;
            }
        }
        self.refresh(&store.chats[self.chat]);
        self.expanded.clear();
        self.follow = true;
        self.reveal = true;
        self.last_offset = 0.0;
        self.working_since = None;
        self.panel = None;
    }

    pub fn scroll_handle(&self) -> Option<Handle> {
        self.list
    }

    pub fn stop_following(&mut self) {
        self.follow = false;
        self.reveal = false;
    }

    pub fn attach_files(&mut self, paths: &[String]) {
        if !self.unavailable {
            self.composers[self.chat].attach(paths);
        }
    }

    pub fn draft_bytes(&self) -> usize {
        self.composers[self.chat].draft_bytes()
    }

    pub fn set_time(&mut self, now: f64) {
        self.now = now;
    }

    pub fn set_preview_image(&mut self, image: Option<pxui::Image>) {
        self.preview = image;
    }
}

fn phase(status: &str) -> Option<&'static str> {
    Some(match status {
        "starting" => "Starting",
        "cloning" => "Cloning",
        "installing" => "Installing",
        "handshake" => "Connecting",
        "sign_in_sync" => "Checking sign-in",
        "reconnecting" => "Reconnecting",
        "working" => "Thinking",
        _ => return None,
    })
}
