//! The message field with everything on it: attachments, hints, the words under it, and the queue over it (web "composer.tsx").
use crate::kit::{self, ink, BODY, CHAT, CTL, META, PRESS, S, TEXT, TEXT2};
use app_core::conversation::Command;
use app_core::images::Attachment;
use pxui::ui::{Align, Edges, Look, Menu, MenuContext, MenuItem, Node, Overlay, Size};
use pxui::{KeyCode, Mods, ProseArea, ProseCommand, ProseMark, TextSpan, Ui};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

// The gateway runs these itself, at the start of a line only: name, argument, what it does.
const GATEWAY: &[(&str, &str, &str)] = &[
    ("/goal", "objective, or pause | resume | clear", "Keep working until a goal is met"),
    ("/compact", "focus", "Summarise the conversation to free context"),
    ("/fork", "", "Fork this session"),
    ("/terminal", "", "Reopen in the agent's own TUI"),
];

/// What a frame of the composer depends on besides its draft.
#[derive(Clone, Copy, Default)]
pub struct Ask<'a> {
    pub placeholder: &'a str,
    /// The agent's name, over its own commands.
    pub agent: &'a str,
    pub attachments: bool,
    /// Enter on an empty field sends a queued message.
    pub queued: bool,
    /// Where the attached pictures' thumbnails are.
    pub images: Option<&'a pxui::images::Images>,
}

struct Hint {
    value: Box<str>,
    /// What the row says when that is not the value.
    label: Option<Box<str>>,
    argument: Box<str>,
    text: Box<str>,
    source: Source,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Gateway,
    Agent,
    Crew,
    Sessions,
    Files,
}

/// An agent or a session a message can name with @; sessions come in the order they are offered.
pub struct Reference {
    pub value: Box<str>,
    pub label: Box<str>,
    /// Empty for an agent.
    pub detail: Box<str>,
}

/// One waiting message over the field.
pub struct Queued<'a> {
    pub key: &'a str,
    pub text: &'a str,
    pub images: usize,
    pub steering: bool,
    pub editable: bool,
    pub send_description: &'static str,
}

pub enum QueueEdit {
    SendNow,
    Remove,
    Save(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SendMode {
    Send,
    Queue,
    Steer,
    Interrupt,
    SendNow,
}

#[derive(Clone, Copy, Debug)]
pub enum Edit {
    Submit(bool),
    RemoveMessage(u64),
    RemoveFile(usize),
    Hint(usize),
    MoveHint(isize),
    CloseHints,
    /// Up or down through the messages sent before; the page answers with [`Composer::recall`].
    Recall(isize),
    Retry,
    Changed,
    Attach,
}

pub(super) struct Prompt {
    pub id: u64,
    pub text: String,
    pub files: Vec<Attachment>,
}

pub struct Composer {
    draft: String,
    edited: String,
    caret: usize,
    // Puts the caret where code left it, on the next frame.
    place: bool,
    focus: bool,
    width: f32,
    asked: bool,
    marks: Vec<ProseMark>,
    editing: Option<(Box<str>, String)>,
    context: Option<pxui::Point>,
    context_command: Option<ProseCommand>,
    files: Vec<Attachment>,
    pub(super) queue: VecDeque<Prompt>,
    pub(super) sent: Vec<Prompt>,
    failed: Option<(Prompt, SendMode)>,
    next_id: u64,
    hints: Vec<Hint>,
    query: usize,
    hint: usize,
    recalled: Option<(usize, String)>,
    pub references: Vec<Reference>,
    /// The chat can be forked, so /fork is offered.
    pub fork: bool,
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            draft: String::with_capacity(4096),
            edited: String::with_capacity(4096),
            caret: 0,
            place: false,
            focus: false,
            width: 0.0,
            asked: false,
            marks: Vec::new(),
            editing: None,
            context: None,
            context_command: None,
            files: Vec::new(),
            queue: VecDeque::new(),
            sent: Vec::new(),
            failed: None,
            next_id: 1,
            hints: Vec::new(),
            query: 0,
            hint: 0,
            recalled: None,
            references: Vec::new(),
            fork: false,
        }
    }
}

impl Composer {
    pub fn input(&self) -> (&str, &[Attachment]) {
        (self.draft.trim(), &self.files)
    }

    pub fn quote(&mut self, text: &str, commands: &[Command], files: &[Box<str>]) {
        self.focus = true;
        if !self.draft.is_empty() { self.draft.push_str("\n\n"); }
        for line in text.split('\n') {
            self.draft.push('>');
            if !line.is_empty() { self.draft.push(' '); self.draft.push_str(line); }
            self.draft.push('\n');
        }
        self.caret_to(self.draft.len());
        self.refresh_hints(commands, files);
    }

    fn caret_to(&mut self, at: usize) {
        self.caret = at;
        self.place = true;
    }

    /// Takes the keyboard on the next frame.
    pub fn focus(&mut self) { self.focus = true; }

    /// The text, for a page that draws its own field, and whether that field takes the keyboard now. An edit counts once `Changed` is applied.
    pub fn first_message(&mut self) -> (&mut String, bool) {
        self.edited.clone_from(&self.draft);
        (&mut self.edited, std::mem::take(&mut self.focus))
    }

    pub fn saved_draft(&self) -> app_core::intents::Draft {
        app_core::intents::Draft {
            text: self.draft.clone(),
            attachments: self.files.iter().map(app_core::intents::Attachment::from_image).collect(),
        }
    }

    pub fn restore_draft(&mut self, draft: app_core::intents::Draft) {
        self.draft = draft.text;
        self.files = draft.attachments.into_iter().filter_map(|file| {
            file.path.into_os_string().into_string().ok().map(Attachment::from)
        }).collect();
        self.caret_to(self.draft.len());
    }

    /// Steps through `prompts`, newest first; past the newest the field is empty again.
    pub fn recall<'a>(&mut self, step: isize, prompts: impl Iterator<Item = &'a str>) -> bool {
        let next = self.recalled.as_ref().filter(|(_, text)| *text == self.draft).map_or(-1, |(at, _)| *at as isize) - step;
        let mut seen = Vec::new();
        let text = usize::try_from(next).ok().map(|at| {
            prompts.filter(|text| !text.trim().is_empty() && !seen.contains(text) && { seen.push(*text); true }).nth(at).map(|text| (at, text.to_owned()))
        });
        self.recalled = match text { Some(None) => return false, Some(found) => found, None => None };
        self.draft = self.recalled.as_ref().map_or_else(String::new, |(_, text)| text.clone());
        self.hints.clear();
        self.caret_to(self.draft.len());
        true
    }

    pub fn sent_live(&mut self) {
        self.draft.clear();
        self.files.clear();
        self.hints.clear();
        self.marks.clear();
    }

    pub fn append_review(&mut self, review: &str, commands: &[Command], paths: &[Box<str>]) {
        if !self.draft.trim().is_empty() {
            self.draft.push_str("\n\n");
        }
        self.draft.push_str(review);
        self.caret_to(self.draft.len());
        self.refresh_hints(commands, paths);
    }

    /// An @ is in the draft, so its hints need "references".
    pub fn mentions(&self) -> bool { self.draft.contains('@') || self.edited.contains('@') }

    /// The change about to be made is a paste that names a chat by its ID.
    pub fn pasted_session(&self) -> bool { self.edited.len() > self.draft.len() + 1 && self.edited.contains("session-") }

    /// Turns the ID of each known chat into its tag, as its hint would.
    pub fn tag_sessions(&mut self) {
        let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        let mut at = 0;
        while let Some(start) = self.draft[at..].find("session-").map(|found| at + found) {
            let end = self.draft[start..].find(|c| !part(c)).map_or(self.draft.len(), |len| start + len);
            at = end;
            if self.draft[..start].ends_with(|c| part(c) || matches!(c, '/' | '[')) { continue; }
            let target = format!("/{})", &self.draft[start..end]);
            let Some(tag) = self.references.iter().find(|known| known.value.ends_with(&target)) else { continue };
            self.draft.replace_range(start..end, &tag.value);
            at = start + tag.value.len();
            if self.caret >= end { self.caret_to(self.caret + at - end); }
        }
    }

    pub fn edit(&mut self, edit: Edit, commands: &[Command], paths: &[Box<str>]) {
        debug_assert!(!matches!(
            edit,
            Edit::Submit(_) | Edit::Retry | Edit::RemoveMessage(_)
        ));
        self.apply(edit, false, false, false, true, commands, paths);
    }

    pub fn refresh_hints(&mut self, commands: &[Command], paths: &[Box<str>]) {
        self.update_hints(commands, paths);
        self.hint = 0;
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub(super) fn draft_bytes(&self) -> usize {
        self.draft.len()
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub(super) fn send_failed(&self) -> bool {
        self.failed.is_some()
    }

    /// The composer in the page column. "controls" draws the words after Attach.
    pub fn draw(&mut self, ui: &mut Ui, ask: &Ask<'_>, controls: &mut dyn FnMut(&mut Ui)) -> Option<Edit> {
        let mut action = None;
        let mut send = None;
        let mut field = None;
        let command = if ui.platform() == pxui::Platform::Apple { Mods::META } else { Mods::CTRL };
        let enter = self.context.is_none() && ui.key_pressed(KeyCode::Enter, Mods::NONE);
        let interrupt = self.context.is_none() && ui.key_pressed(KeyCode::Enter, command);
        let hint_key = if self.context.is_some() {
            None
        } else if self.hints.is_empty() {
            let recalled = self.recalled.as_ref().is_some_and(|(_, text)| *text == self.draft);
            [(KeyCode::ArrowUp, recalled || self.draft.is_empty(), -1), (KeyCode::ArrowDown, recalled, 1)]
                .into_iter().find(|(key, on, _)| *on && ui.key_pressed(*key, Mods::NONE)).map(|(.., step)| Edit::Recall(step))
        } else {
            [(KeyCode::ArrowDown, Edit::MoveHint(1)), (KeyCode::ArrowUp, Edit::MoveHint(-1)), (KeyCode::Tab, Edit::Hint(self.hint)), (KeyCode::Escape, Edit::CloseHints)]
                .into_iter().find(|(key, _)| ui.key_pressed(*key, Mods::NONE)).map(|(_, edit)| edit)
        };
        let ready = !self.draft.trim().is_empty() || !self.files.is_empty();
        super::column(ui, "composer", Edges::new(0.0, S[3], 0.0, S[1]), |ui| {
            if self.failed.is_some() && small(ui, "retry", "Retry").clicked { action = Some(Edit::Retry); }
            for (i, file) in self.files.iter().enumerate() {
                let thumbnail = ask.images.and_then(|images| thumbnail(images, file));
                if attached(ui, i, file.name(), thumbnail.as_ref()) { action = Some(Edit::RemoveFile(i)); }
            }
            // On a phone one line and its rule are lower than a control.
            let mut input = None;
            let mut selected = false;
            let around = ui.node("line", Node::column().w(Size::Grow).min_h(*CTL).flags(pxui::ui::Flags::CLICKABLE));
            ui.within(&around, &mut |ui| {
            let line = ui.row(Node::row().w(Size::Grow).align(Align::End).gap(S[3]).padding(Edges::ZERO.t(S[0]).b(S[0] + 2.0)), |ui| {
                let body = CHAT.line_height(24.0);
                let lines = if self.draft.is_empty() || self.width <= 0.0 { 24.0 } else {
                    ui.text_service().measure(&self.draft, body.wrap(), Some(self.width)).map_or(24.0, |text| text.height)
                };
                let context_command = self.context_command.take();
                let options = ProseArea {
                    command: context_command, focus: context_command.is_some().then_some(true),
                    body, name: "Message", placeholder: ask.placeholder, placeholder_ink: ink(TEXT2),
                    selection: std::mem::take(&mut self.place).then_some([self.caret; 2]),
                    menu_input: self.context.is_some() || enter || interrupt || hint_key.is_some(),
                    marks: &self.marks, caret_ink: ink(TEXT),
                    selection_inks: [ink(kit::SIGNAL), ink(kit::SIGNAL), ink(kit::ON_SIGNAL)],
                    ..ProseArea::DEFAULT
                };
                let node = Node::column().w(Size::Grow).h_px((lines + 4.0).clamp(28.0, 180.0)).pad_y(2.0);
                let area = ui.text_area_prose("message", &self.draft, node, &options).expect("the composer is laid out");
                let (handle, focused) = (area.response.handle, area.response.focused);
                input = Some(handle);
                selected = area.selection[0] != area.selection[1];
                self.caret = area.selection[1];
                if focused && (enter || interrupt || area.submitted) {
                    send = Some(interrupt || area.submitted);
                } else if let Some(text) = area.changed {
                    self.edited.clear();
                    self.edited.push_str(text);
                    self.asked = false;
                    action = Some(Edit::Changed);
                }
                // Tab has already moved the keyboard on; taking the hint brings it back.
                if focused || matches!(hint_key, Some(Edit::Hint(_))) { action = hint_key.or(action); }
                if std::mem::take(&mut self.focus) { ui.focus_box(&handle); }
                if ask.attachments && focused && ui.key_pressed(KeyCode::Char('v'), command) { let _ = ui.request_media_paste(); }
                let width = ui.rect(&handle).w;
                if width != self.width {
                    self.width = width;
                    if !self.draft.is_empty() { ui.request_frame(); }
                }
                let looks = if ready { &kit::WASH } else { const { &pxui::ui::States::of(Look::NONE) } };
                let word = kit::press(ui, "send", "Send", kit::FIT.h_px(*CTL).pad_x(S[1]).margin(Edges::ZERO.b(14.0 - *CTL / 2.0)).align(Align::Center), &pxui::Pressable::DEFAULT.look(looks), |ui, _| {
                    ui.label("Send", BODY.weight(650).color(if ready { TEXT } else { TEXT2 }));
                });
                if word.clicked { send = Some(false); }
            });
            ui.canvas_over(&line, |paint, rect| {
                paint.fill(pxui::Rect::new(rect.x, rect.y + rect.h - 2.0, rect.w, 2.0), pxui::Fill::new(ink(TEXT)));
            });
            field = Some(line);
            if self.asked && !ready { ui.row(kit::FIT.padding(Edges::ZERO.t(S[1])), |ui| { ui.label("Write a message first.", *META); }); }
            });
            if ask.attachments {
                let mut context = MenuContext::DEFAULT;
                if let Some(point) = ui.context_at(&around) {
                    self.context = Some(point);
                    context.input_from = ui.signal(&around).subtree_press.map_or(0, |event| event as usize + 1);
                }
                if let Some(point) = self.context {
                    let items = [MenuItem::new("Attach files"), MenuItem::new("Cut").disabled(!selected),
                        MenuItem::new("Copy").disabled(!selected), MenuItem::new("Paste"), MenuItem::new("Select All")];
                    let menu = ui.menu("composer-context", point, &items, &Menu::DEFAULT.context(context).name("Message actions"));
                    match menu.chosen {
                        Some(0) => action = Some(Edit::Attach),
                        Some(3) => if let Some(input) = input {
                            ui.focus_box(&input);
                            let _ = ui.request_paste();
                        },
                        Some(index) => {
                            self.context_command = [None, Some(ProseCommand::Cut), Some(ProseCommand::Copy), None, Some(ProseCommand::SelectAll)][index];
                            ui.request_frame();
                        }
                        None => {}
                    }
                    if menu.dismissed || menu.chosen.is_some() { self.context = None; }
                }
            } else {
                self.context = None;
            }
            // One line of text is lower than a finger: a tap just beside it writes too.
            if let Some(input) = input.filter(|_| ui.signal(&around).clicked) {
                ui.focus_box(&input);
                // The keyboard opens for a field drawn with the focus.
                ui.request_frame();
            }
            ui.row(Node::row().w(Size::Grow).min_h(*CTL).margin(Edges::ZERO.t(S[1])).align(Align::Center).gap(S[6]), |ui| {
                if ask.attachments {
                    let attach = kit::quiet(ui, "attach", "Attach");
                    ui.a11y_name(&attach.handle, "Attach files");
                    if attach.clicked { action = Some(Edit::Attach); }
                }
                controls(ui);
            });
        });
        if let (Some(line), false) = (field, self.hints.is_empty()) {
            let anchor = ui.rect(&line);
            if let Some(pick) = self.draw_hints(ui, anchor, ask.agent) { action = Some(pick); }
        }
        if let Some(interrupt) = send {
            if !interrupt && enter && !self.hints.is_empty() { return Some(Edit::Hint(self.hint)); }
            self.asked = !ready && !ask.queued;
            return Some(Edit::Submit(interrupt));
        }
        action
    }

    // The commands or files that finish the word before the caret, 4 px over the field.
    fn draw_hints(&self, ui: &mut Ui, field: pxui::Rect, agent: &str) -> Option<Edit> {
        let mut pick = None;
        let above = pxui::ui::Placement { side: pxui::ui::Side::Above, align: pxui::ui::Along::Start, gap: S[1], margin: S[3], flip: false };
        let title = if self.hints[0].value.starts_with('/') { "Commands" } else { "Files in this thread" };
        let overlay = Overlay::DEFAULT.name(title).w_px(field.w.min(448.0)).max_h_px(320.0f32.min(field.y - 2.0 * S[3])).padding(0.0).place(above);
        ui.anchored("composer-hints", field, &overlay, |ui| {
            let ring = Look::NONE.fill(ink(kit::BG)).shadow(pxui::theme::Shadow { color: ink(TEXT), spread: 2.0, ..pxui::theme::Shadow::NONE });
            ui.column(Node::column().w(Size::Grow).max_h(overlay.max_h.unwrap_or(320.0)).pad(S[0]).look(ring).flags(pxui::ui::Flags::SCROLL.or(pxui::ui::Flags::CLIP).or(pxui::ui::Flags::OVER_THUMB)), |ui| {
                for (i, hint) in self.hints.iter().enumerate() {
                    if i == 0 || self.hints[i - 1].source != hint.source {
                        let heading = match hint.source { Source::Gateway => "Gateway", Source::Agent => agent, Source::Crew => "Agents", Source::Sessions => "Sessions", Source::Files => title };
                        ui.id(i as u64, |ui| { ui.row(kit::FIT.pad_x(S[2]).pad_y(S[0]), |ui| { ui.label(heading, *META); }); });
                    }
                    let looks = if i == self.hint { const { &pxui::ui::States::of(Look::NONE.fill(ink(PRESS))) } } else { &kit::WASH };
                    let row = kit::press(ui, i as u64, hint.label.as_ref().unwrap_or(&hint.value), Node::column().w(Size::Grow).pad_x(S[2]).pad_y(S[1]).gap(S[0]), &pxui::Pressable::DEFAULT.look(looks).selected(i == self.hint).focus_on_click(false), |ui, _| {
                        ui.row(Node::row().w(Size::Grow).gap(S[2]), |ui| {
                            let mono = META.font(kit::MONO).color(TEXT);
                            let value = ui.label(hint.label.as_ref().unwrap_or(&hint.value), if hint.argument.is_empty() { mono.wrap().grow() } else { mono });
                            if let Some(at) = self.matched(&hint.value) {
                                let _ = ui.text_line_box(&value, &hint.value, mono, &[TextSpan::new(at as u32, (at + self.query) as u32).underline(ink(TEXT))]);
                            }
                            if !hint.argument.is_empty() { ui.label_fmt(format_args!("<{}>", hint.argument), mono.color(TEXT2).grow().ellipsis()); }
                        });
                        if !hint.text.is_empty() { ui.label(&hint.text, META.wrap().grow()); }
                    });
                    if row.clicked { pick = Some(Edit::Hint(i)); }
                }
            });
        });
        pick
    }

    // Where a command holds the letters typed after its slash.
    fn matched(&self, value: &str) -> Option<usize> {
        let query = self.draft.get(self.caret.checked_sub(self.query)?..self.caret).filter(|query| !query.is_empty() && value.starts_with('/'))?;
        (1..value.len()).find(|&at| value.as_bytes()[at..].get(..query.len()).is_some_and(|part| part.eq_ignore_ascii_case(query.as_bytes())))
    }

    pub fn restore_queue_editor(&mut self, id: Box<str>, text: String) {
        if self.editing.is_none() { self.editing = Some((id, text)); }
    }

    /// A message waiting for the turn, with what can still be done to it.
    pub fn queue_row(&mut self, ui: &mut Ui, row: &Queued<'_>) -> Option<QueueEdit> {
        let mut out = None;
        let mut key = DefaultHasher::new();
        row.key.hash(&mut key);
        ui.id(key.finish(), |ui| {
            ui.row(Node::row().w(Size::Grow).min_h(*CTL).align(Align::Center).gap(S[4]), |ui| {
                if let Some((_, text)) = self.editing.as_mut().filter(|(key, _)| key.as_ref() == row.key) {
                    let field = kit::field(ui, "edit", text, &kit::Field { name: "Edit queued message", ..Default::default() });
                    let save = field.focused && ui.key_pressed(KeyCode::Enter, Mods::NONE);
                    if let Some(next) = field.changed { *text = next; }
                    if small_edge(ui, "save", "Save").clicked || save {
                        if text.trim().is_empty() { return; }
                        out = Some(QueueEdit::Save(text.trim().to_owned()));
                    } else if !(field.focused && ui.key_pressed(KeyCode::Escape, Mods::NONE)) {
                        return;
                    }
                    self.editing = None;
                    return;
                }
                ui.row(Node::row().w(Size::Grow), |ui| {
                    let state = ui.label(if row.steering { "Steering next: " } else { "Next: " }, *META);
                    super::fade(ui, &state, TEXT2, 0.6);
                    if !row.text.is_empty() {
                        let text = ui.label(row.text, META.color(TEXT).ellipsis());
                        super::fade(ui, &text, TEXT, 0.6);
                    }
                    if row.images > 0 {
                        let word = if row.images == 1 { "image" } else { "images" };
                        // A narrow row cuts the count before the words.
                        ui.row(kit::FIT.shrink(1000.0), |ui| {
                            let images = ui.label_fmt(format_args!("{}{} {word}", if row.text.is_empty() { "" } else { " · " }, row.images), META.ellipsis());
                            super::fade(ui, &images, TEXT2, 0.6);
                        });
                    }
                });
                if !row.editable { return; }
                if !row.steering {
                    let send = small(ui, "send-now", "Send now");
                    ui.tooltip(&send.handle, row.send_description);
                    ui.a11y_name(&send.handle, row.send_description);
                    if send.clicked { out = Some(QueueEdit::SendNow); }
                }
                let edit = small(ui, "edit", "Edit");
                ui.a11y_name(&edit.handle, "Edit queued message");
                if edit.clicked { self.editing = Some((row.key.into(), row.text.into())); }
                let remove = small(ui, "remove", "Remove");
                ui.a11y_name(&remove.handle, "Remove queued message");
                if remove.clicked { out = Some(QueueEdit::Remove); }
            });
        });
        out
    }

    pub(super) fn apply(
        &mut self,
        edit: Edit,
        active: bool,
        steering: bool,
        held: bool,
        online: bool,
        commands: &[Command],
        paths: &[Box<str>],
    ) -> bool {
        match edit {
            Edit::Changed => {
                std::mem::swap(&mut self.draft, &mut self.edited);
                self.hint = 0;
                self.update_hints(commands, paths);
            }
            Edit::RemoveMessage(id) => self.queue.retain(|prompt| prompt.id != id),
            Edit::RemoveFile(i) => {
                self.files.remove(i);
            }
            Edit::Hint(i) => {
                let caret = self.draft.floor_char_boundary(self.caret.min(self.draft.len()));
                let Some(hint) = self.hints.get(i).map(|hint| hint.value.clone()) else { return false };
                if let Some((start, _)) = fragment(&self.draft[..caret], if hint.starts_with('/') { '/' } else { '@' }) {
                    let end = caret + usize::from(self.draft[caret..].starts_with(' '));
                    self.draft.replace_range(start..end, &hint);
                    self.draft.insert(start + hint.len(), ' ');
                    self.caret_to(start + hint.len() + 1);
                }
                self.update_hints(commands, paths);
                self.hints.clear();
                self.focus = true;
            }
            Edit::MoveHint(delta) => {
                self.hint = if self.hints.is_empty() {
                    0
                } else {
                    (self.hint as isize + delta).rem_euclid(self.hints.len() as isize) as usize
                };
            }
            Edit::CloseHints => self.hints.clear(),
            Edit::Attach | Edit::Recall(_) => return false,
            Edit::Submit(interrupt) => {
                let empty = self.draft.trim().is_empty() && self.files.is_empty();
                let mode = send_mode(empty, active, steering, held, online, interrupt);
                let Some(mode) = mode else { return false };
                let prompt = if mode == SendMode::SendNow {
                    let Some(prompt) = self.queue.pop_front() else {
                        return false;
                    };
                    prompt
                } else {
                    let prompt = Prompt {
                        id: self.next_id,
                        text: self.draft.trim().into(),
                        files: std::mem::take(&mut self.files),
                    };
                    self.next_id += 1;
                    self.draft.clear();
                    self.hints.clear();
                    prompt
                };
                self.finish(prompt, mode, true);
                return true;
            }
            Edit::Retry => {
                if let Some((prompt, mode)) = self.failed.take() {
                    self.finish(prompt, mode, online);
                }
            }
        }
        false
    }

    fn finish(&mut self, prompt: Prompt, mode: SendMode, accepted: bool) {
        // Fixture receipt for the same intent boundary that S1.6 will service.
        if !accepted {
            self.failed = Some((prompt, mode));
        } else if mode == SendMode::Queue {
            self.queue.push_back(prompt);
        } else {
            self.sent.push(prompt);
        }
    }

    pub fn attach(&mut self, paths: &[String]) {
        self.files
            .extend(paths.iter().cloned().map(Attachment::from));
    }

    pub fn attach_prepared(&mut self, files: Vec<Attachment>) {
        self.files.extend(files);
    }

    // What finishes the word before the caret, and which words of the draft are commands.
    fn update_hints(&mut self, commands: &[Command], paths: &[Box<str>]) {
        self.hints.clear();
        self.marks.clear();
        for (start, word) in words(&self.draft).filter(|(_, word)| word.starts_with('/')) {
            let line = start == 0 || self.draft[..start].ends_with('\n');
            let name = word;
            if self.marks.len() < 256 && (commands.iter().any(|command| *command.name == *name) || line && GATEWAY.iter().any(|(value, ..)| *value == name)) {
                self.marks.push(ProseMark { start: start as u32, end: (start + name.len()) as u32, background: ink(PRESS), ..Default::default() });
            }
        }
        let caret = self.draft.floor_char_boundary(self.caret.min(self.draft.len()));
        let before = &self.draft[..caret];
        if let Some((start, query)) = fragment(before, '/') {
            self.query = query.len();
            let query = query.to_ascii_lowercase();
            if start == 0 || before[..start].ends_with('\n') {
                self.hints.extend(GATEWAY.iter().filter(|(value, ..)| value[1..].contains(&query) && (self.fork || *value != "/fork")).map(|&(value, argument, text)| {
                    Hint { value: value.into(), label: None, argument: argument.into(), text: text.into(), source: Source::Gateway }
                }));
            }
            let room = 50 - self.hints.len();
            self.hints.extend(commands.iter().filter(|command| {
                !GATEWAY.iter().any(|(value, ..)| *value == &*command.name) && command.name.get(1..).is_some_and(|name| name.to_ascii_lowercase().contains(&query))
            }).take(room).map(|command| {
                Hint { value: command.name.clone(), label: None, argument: command.argument.clone(), text: command.text.clone(), source: Source::Agent }
            }));
        } else if let Some((_, query)) = fragment(before, '@') {
            let query = query.to_lowercase();
            self.hints.extend(referenced(&self.references, &query).into_iter().map(|row| {
                Hint { value: row.value.clone(), label: Some(row.label.clone()), argument: "".into(), text: row.detail.clone(), source: if row.detail.is_empty() { Source::Crew } else { Source::Sessions } }
            }));
            self.hints.extend(paths.iter().filter(|path| path.to_lowercase().contains(&query)).take(8).map(|path| {
                Hint { value: format!("@{path}").into(), label: None, argument: "".into(), text: path.clone(), source: Source::Files }
            }));
        }
    }
}

/// Up to 8 agents, then up to 8 sessions, that the lowercase "query" after an @ finds.
pub(crate) fn referenced<'a>(references: &'a [Reference], query: &str) -> Vec<&'a Reference> {
    let (agents, sessions): (Vec<_>, Vec<_>) = references.iter().partition(|row| row.detail.is_empty());
    // A finished name offers nothing, so Enter sends.
    let named = agents.iter().any(|row| row.value[1..].to_lowercase() == query);
    let mut found: Vec<_> = agents.into_iter().filter(|row| { let name = row.value[1..].to_lowercase(); name.contains(query) && name != query }).take(8).collect();
    if !named {
        let mut ranked: Vec<_> = sessions.into_iter().filter_map(|row| {
            let label = row.label.to_lowercase();
            let rank = if label.starts_with(query) { 0 } else if label.contains(query) { 1 } else if format!("{} {}", row.detail, row.value).to_lowercase().contains(query) { 2 } else { return None };
            Some((rank, row))
        }).collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        found.extend(ranked.into_iter().take(8).map(|(_, row)| row));
    }
    found
}

// The whitespace-separated words of "text" with where each starts.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_whitespace().map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

/// One attached file, here and on New chat (web "attachment-row.tsx"); true once it is to go.
pub(crate) fn attached(ui: &mut Ui, index: usize, name: &str, thumbnail: Option<&pxui::Image>) -> bool {
    let mut remove = false;
    ui.id(index as u64, |ui| {
        ui.row(Node::row().w(Size::Grow).padding(Edges::all(S[1]).b(S[1] * 2.0)).gap(S[1]).align(Align::Center), |ui| {
            if let Some(picture) = thumbnail {
                let _ = ui.image("thumbnail", "", picture, &pxui::ImageStyle::DEFAULT.fit(pxui::draw::Fit::Cover).w_px(64.0).h_px(48.0));
            }
            ui.label(if image(name) { "Image attached · " } else { "File attached · " }, *META);
            ui.label(name, META.grow().ellipsis());
            remove = small(ui, "remove-file", "Remove").clicked;
        });
    });
    remove
}

/// The small picture of an attached image, asked for until it is there.
pub(crate) fn thumbnail(images: &pxui::images::Images, file: &Attachment) -> Option<pxui::Image> {
    if !image(file.name()) { return None; }
    let (id, key) = file.preview_key();
    images.get(id, &key, 64.0, None)
}

fn image(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ending)| ["png", "jpg", "jpeg", "gif", "webp"].iter().any(|kind| ending.eq_ignore_ascii_case(kind)))
}

/// The web's small button: 24 px, 12/600, bare until hovered.
pub(crate) fn small<K: Into<pxui::Key>>(ui: &mut Ui, key: K, text: &str) -> pxui::Response { small_button(ui, key, text, kit::Level::Ghost, false) }

/// "small" with the 2 px edge of a standing button.
pub(crate) fn small_edge<K: Into<pxui::Key>>(ui: &mut Ui, key: K, text: &str) -> pxui::Response { small_button(ui, key, text, kit::Level::Edge, false) }

pub(crate) fn small_button<K: Into<pxui::Key>>(ui: &mut Ui, key: K, text: &str, level: kit::Level, disabled: bool) -> pxui::Response {
    use pxui::ui::States;
    const EDGE: States = States::of(Look::NONE.border(ink(TEXT), 2.0)).hover(Look::NONE.fill(ink(PRESS)).border(ink(TEXT), 2.0)).disabled(Look::NONE.border(ink(TEXT), 2.0).opacity(0.4));
    const INKED: States = States::of(Look::NONE.fill(ink(TEXT))).hover(Look::NONE.fill(ink(TEXT)).opacity(0.85)).disabled(Look::NONE.fill(ink(TEXT)).opacity(0.4));
    let (looks, color, edge) = match level {
        kit::Level::Primary => (&INKED, kit::BG, 0.0),
        kit::Level::Edge => (&EDGE, TEXT, 2.0),
        _ => (&kit::WASH, TEXT, 0.0),
    };
    let node = kit::FIT.h_px(if kit::phone() { *CTL } else { 24.0 }).pad_x(S[3] + edge).align(Align::Center);
    kit::press(ui, key, text, node, &pxui::Pressable::DEFAULT.look(looks).disabled(disabled), |ui, _| {
        let text = ui.label(text, META.weight(600).color(color));
        if disabled && level != kit::Level::Primary { super::fade(ui, &text, color, 0.4); }
    })
}

/// The gateway runs these itself, in a chat it already has.
pub(crate) fn gateway_command(name: &str) -> bool { GATEWAY.iter().any(|(value, ..)| *value == name) }

pub(crate) fn fragment(before: &str, marker: char) -> Option<(usize, &str)> {
    let at = before.rfind(marker)?;
    let tail = &before[at + marker.len_utf8()..];
    if (at == 0 || before[..at].ends_with(char::is_whitespace))
        && !tail.contains(char::is_whitespace)
    {
        Some((at, tail))
    } else {
        None
    }
}

fn send_mode(
    empty: bool,
    active: bool,
    steering: bool,
    held: bool,
    online: bool,
    interrupt: bool,
) -> Option<SendMode> {
    if empty {
        return (online && !held).then_some(SendMode::SendNow);
    }
    Some(if !online {
        SendMode::Queue
    } else if interrupt {
        SendMode::Interrupt
    } else if held || active && !steering {
        SendMode::Queue
    } else if active {
        SendMode::Steer
    } else {
        SendMode::Send
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_composer_shows_saved_attachment_and_keeps_untrimmed_draft() {
        use pxui::{testing, Role};
        let mut composer = Composer::default();
        composer.restore_draft(app_core::intents::Draft {
            text: " edit me ".into(),
            attachments: vec![app_core::intents::Attachment {
                path: "/fixture/a.png".into(), name: "a.png".into(),
                contents: None,
            }],
        });
        let ui = crate::doc::frames(2, &mut |ui| { composer.draw(ui, &Ask::default(), &mut |_| {}); });
        assert!(testing::find(&ui, Role::Label, "a.png").is_some());
        assert_eq!(composer.saved_draft().text, " edit me ");
    }

    #[test]
    fn live_composer_uses_updated_commands_and_inserts_the_selected_hint() {
        use pxui::{Role, testing};
        let mut composer = Composer::default();
        composer.restore_draft(app_core::intents::Draft { text: "/co".into(), ..Default::default() });
        composer.refresh_hints(&["/commit".into()], &[]);
        let ui = crate::doc::frames(2, &mut |ui| { composer.draw(ui, &Ask { attachments: true, ..Default::default() }, &mut |_| {}); });
        assert!(testing::find(&ui, Role::Button, "/commit").is_some());
        composer.refresh_hints(&["/continue".into()], &[]);
        let ui = crate::doc::frames(2, &mut |ui| { composer.draw(ui, &Ask { attachments: true, ..Default::default() }, &mut |_| {}); });
        assert!(testing::find(&ui, Role::Button, "/commit").is_none());
        assert!(testing::find(&ui, Role::Button, "/continue").is_some());
        let hint = composer.hints.iter().position(|name| &*name.value == "/continue").unwrap();
        composer.edit(Edit::Hint(hint), &[], &[]);
        assert_eq!(composer.input().0, "/continue");
    }

    #[test]
    fn live_composer_uses_files_from_the_selected_chat() {
        use pxui::{Role, testing};
        let mut composer = Composer::default();
        composer.restore_draft(app_core::intents::Draft { text: "Review @net".into(), ..Default::default() });
        let paths = ["src/network.rs".into(), "README.md".into()];
        composer.refresh_hints(&[], &paths);
        let ui = crate::doc::frames(2, &mut |ui| { composer.draw(ui, &Ask { attachments: true, ..Default::default() }, &mut |_| {}); });
        assert!(testing::find(&ui, Role::Button, "@src/network.rs").is_some());
        assert!(testing::find(&ui, Role::Button, "@README.md").is_none());
        composer.edit(Edit::Hint(0), &[], &paths);
        assert_eq!(composer.input().0, "Review @src/network.rs");
    }

    #[test]
    fn empty_enter_sends_oldest_queued_prompt_with_its_attachment() {
        let mut composer = Composer::default();
        composer.draft.push_str("First");
        composer.attach(&["report.pdf".into()]);
        assert!(composer.apply(Edit::Submit(false), true, false, false, true, &[], &[]));
        composer.draft.push_str("Second");
        composer.apply(Edit::Submit(false), true, false, false, false, &[], &[]);
        assert!(composer.apply(Edit::Submit(false), true, false, false, true, &[], &[]));
        assert_eq!(composer.sent[0].files[0].name(), "report.pdf");
        assert_eq!(composer.queue[0].text, "Second");
    }

    #[test]
    fn arrows_walk_the_sent_messages_and_back() {
        let sent = ["Newest", "Oldest", "Newest", " "];
        let mut composer = Composer::default();
        for (step, text) in [(-1, "Newest"), (-1, "Oldest"), (-1, "Oldest"), (1, "Newest"), (1, "")] {
            composer.recall(step, sent.into_iter());
            assert_eq!(composer.draft, text);
        }
        let mut action = None;
        let mut build = |ui: &mut Ui| action = composer.draw(ui, &Ask::default(), &mut |_| {}).or(action.take());
        let mut ui = crate::doc::frames(2, &mut build);
        let area = pxui::testing::find(&ui, pxui::Role::TextArea, "Message").unwrap();
        // Just under the text: a finger rarely lands on one line.
        pxui::testing::click(&mut ui, f64::from(area.x + 3.0), f64::from(area.y + area.h + 3.0), &mut build);
        pxui::testing::frame(&mut ui, &[pxui::Event::key(pxui::Event::KEY_PRESSED, input::Key::ArrowUp.code())], &mut build);
        assert!(matches!(action, Some(Edit::Recall(-1))));
    }

    #[test]
    fn turn_and_availability_choose_send_mode() {
        assert_eq!(
            send_mode(false, true, true, false, true, false),
            Some(SendMode::Steer)
        );
        assert_eq!(
            send_mode(false, true, true, true, true, true),
            Some(SendMode::Interrupt)
        );
        assert_eq!(
            send_mode(false, true, true, true, true, false),
            Some(SendMode::Queue)
        );
        assert_eq!(send_mode(true, true, true, true, true, false), None);
    }

    #[test]
    fn the_composer_keeps_the_keyboard_while_lines_above_it_come_and_go() {
        use pxui::{testing, Role};
        let mut composer = Composer::default();
        let above = std::cell::Cell::new(false);
        let mut build = |ui: &mut Ui| {
            if above.get() { super::super::column(ui, "waiting", Edges::ZERO, |ui| { ui.label("Waiting for a helper", *kit::META); }); }
            composer.draw(ui, &Ask::default(), &mut |_| {});
        };
        let mut ui = crate::doc::frames(2, &mut build);
        let area = testing::find(&ui, Role::TextArea, "Message").unwrap();
        testing::click(&mut ui, f64::from(area.x + 3.0), f64::from(area.y + 3.0), &mut build);
        assert!(ui.text_input_focused());
        for shown in [true, false] {
            above.set(shown);
            for _ in 0..2 { testing::frame(&mut ui, &[], &mut build); }
            assert!(ui.text_input_focused(), "line above shown: {shown}");
        }
    }

    #[test]
    fn focused_composer_prefers_media_and_can_open_the_picker() {
        use pxui::{testing, Event, Role};
        let mut composer = Composer::default();
        let mut action = None;
        let mut build = |ui: &mut Ui| action = composer.draw(ui, &Ask { attachments: true, ..Default::default() }, &mut |_| {});
        let mut ui = crate::doc::frames(2, &mut build);
        let area = testing::find(&ui, Role::TextArea, "Message").unwrap();
        testing::click(
            &mut ui,
            f64::from(area.x + 3.0),
            f64::from(area.y + 3.0),
            &mut build,
        );
        let modifier = if ui.platform() == pxui::Platform::Apple {
            input::Key::Meta
        } else {
            input::Key::Ctrl
        };
        let events = [
            Event::key(Event::KEY_PRESSED, modifier.code()),
            Event::key(Event::KEY_PRESSED, 'v' as u32),
        ];
        testing::frame(&mut ui, &events, &mut build);
        assert!(ui.media_paste_requested());
        let button = testing::find(&ui, Role::Button, "Attach files").unwrap();
        testing::click(
            &mut ui,
            f64::from(button.x + button.w / 2.0),
            f64::from(button.y + button.h / 2.0),
            &mut build,
        );
        assert!(matches!(action, Some(Edit::Attach)));
    }

    #[test]
    fn retry_reuses_the_prompt_and_attachments() {
        let mut composer = Composer::default();
        composer.finish(
            Prompt {
                id: 7,
                text: String::new(),
                files: vec!["screen.png".into()],
            },
            SendMode::Send,
            false,
        );
        composer.apply(Edit::Retry, false, false, false, true, &[], &[]);
        assert_eq!(composer.sent[0].id, 7);
        assert_eq!(composer.sent[0].files[0].name(), "screen.png");
    }

    #[test]
    fn hint_fragments_respect_word_and_line_boundaries() {
        assert_eq!(fragment("me@term", '@'), None);
        assert_eq!(fragment("see\n@Term", '@'), Some((4, "Term")));
        assert_eq!(fragment("see @term ", '@'), None);
        let mut composer = Composer::default();
        composer.draft.push_str("context first\n/go");
        composer.caret = composer.draft.len();
        composer.update_hints(&[], &[]);
        assert_eq!(&*composer.hints[0].value, "/goal");
        composer.apply(Edit::Hint(0), false, false, false, true, &[], &[]);
        assert_eq!(composer.draft, "context first\n/goal ");
    }
}

#[test]
fn fixture_hints_suggest_gateway_and_agent_commands_and_replace_at_the_caret() {
    let mut composer = Composer::default();
    let commands = ["/compact".into(), "/review".into()];
    let paths = ["internal/terminal.go".into()];
    for (before, expected) in [
        (
            "/",
            &["/goal", "/compact", "/terminal", "/review"][..],
        ),
        ("please /", &["/review"][..]),
        ("see\n@Term", &["@internal/terminal.go"][..]),
        ("me@term", &[][..]),
    ] {
        composer.draft = before.into();
        composer.caret = before.len();
        composer.update_hints(&commands, &paths);
        assert_eq!(
            composer
                .hints
                .iter()
                .map(|hint| &*hint.value)
                .collect::<Vec<&str>>(),
            expected
        );
    }
    composer.draft = "look @ter and explain".into();
    composer.caret = "look @ter".len();
    composer.update_hints(&commands, &paths);
    composer.apply(Edit::Hint(0), false, false, false, true, &commands, &paths);
    assert_eq!(composer.draft, "look @internal/terminal.go and explain");
    composer.apply(
        Edit::MoveHint(1),
        false,
        false,
        false,
        true,
        &commands,
        &paths,
    );
    assert_eq!(composer.hint, 0);
}

#[test]
fn quoting_a_message_appends_to_the_existing_draft() {
    let mut composer = Composer::default();
    composer.restore_draft(app_core::intents::Draft { text: "My draft".into(), attachments: Vec::new() });
    composer.quote("First line\n\nSecond line", &[], &[]);
    assert_eq!(composer.saved_draft().text, "My draft\n\n> First line\n>\n> Second line\n");
}

#[cfg(test)]
#[test]
fn a_pasted_chat_id_becomes_its_tag() {
    let tag = "[Fix login](/sessions/desk/session-a1)";
    let mut composer = Composer::default();
    composer.references = vec![Reference { value: tag.into(), label: "Fix login".into(), detail: "".into() }];
    composer.edited = "see session-a1, session-b2 and /x/session-a1".into();
    composer.caret = composer.edited.len();
    assert!(composer.pasted_session());
    composer.edit(Edit::Changed, &[], &[]);
    composer.tag_sessions();
    assert_eq!(composer.draft, format!("see {tag}, session-b2 and /x/session-a1"));
    assert_eq!(composer.caret, composer.draft.len());
    composer.tag_sessions();
    assert_eq!(composer.draft.matches("](").count(), 1);
}
