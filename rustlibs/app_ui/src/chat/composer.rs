use std::{cell::Cell, collections::VecDeque};

use app_core::images::Attachment;

use pxui::{
    ui::{Look, Node, Size},
    AreaCallbacks, Button, KeyCode, Label, Mods, TextArea, Ui,
};

const FIELD: TextArea = TextArea::DEFAULT.wrap(true).name("Message");
const WORD: Button = Button::DEFAULT.focus_on_click(false);
const COMMANDS: &[&str] = &["/goal", "/compact", "/fork", "/terminal"];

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
    caret: Cell<usize>,
    focus: bool,
    files: Vec<Attachment>,
    pub(super) queue: VecDeque<Prompt>,
    pub(super) sent: Vec<Prompt>,
    failed: Option<(Prompt, SendMode)>,
    next_id: u64,
    hints: Vec<Box<str>>,
    hint: usize,
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            draft: String::with_capacity(4096),
            edited: String::with_capacity(4096),
            caret: Cell::new(0),
            focus: false,
            files: Vec::new(),
            queue: VecDeque::new(),
            sent: Vec::new(),
            failed: None,
            next_id: 1,
            hints: Vec::new(),
            hint: 0,
        }
    }
}

impl Composer {
    pub fn input(&self) -> (&str, &[Attachment]) {
        (self.draft.trim(), &self.files)
    }

    pub fn quote(&mut self, text: &str, commands: &[Box<str>], files: &[Box<str>]) {
        self.focus = true;
        if !self.draft.is_empty() { self.draft.push_str("\n\n"); }
        for line in text.split('\n') {
            self.draft.push('>');
            if !line.is_empty() { self.draft.push(' '); self.draft.push_str(line); }
            self.draft.push('\n');
        }
        self.caret.set(self.draft.len());
        self.refresh_hints(commands, files);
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
        self.caret.set(self.draft.len());
    }

    pub fn sent_live(&mut self) {
        self.draft.clear();
        self.files.clear();
        self.hints.clear();
    }

    pub fn append_review(&mut self, review: &str, commands: &[Box<str>], paths: &[Box<str>]) {
        if !self.draft.trim().is_empty() {
            self.draft.push_str("\n\n");
        }
        self.draft.push_str(review);
        self.caret.set(self.draft.len());
        self.refresh_hints(commands, paths);
    }

    pub fn edit(&mut self, edit: Edit, commands: &[Box<str>], paths: &[Box<str>]) {
        debug_assert!(!matches!(
            edit,
            Edit::Submit(_) | Edit::Retry | Edit::RemoveMessage(_)
        ));
        self.apply(edit, false, false, false, true, commands, paths);
    }

    pub fn refresh_hints(&mut self, commands: &[Box<str>], paths: &[Box<str>]) {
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

    pub fn draw(&mut self, ui: &mut Ui) -> Option<Edit> {
        self.draw_composer(ui, false)
    }

    pub fn draw_with_attachments(&mut self, ui: &mut Ui) -> Option<Edit> {
        self.draw_composer(ui, true)
    }

    fn draw_composer(&mut self, ui: &mut Ui, attachments: bool) -> Option<Edit> {
        let mut action = None;
        let mut send = None;
        let command = if ui.platform() == pxui::Platform::Apple {
            Mods::META
        } else {
            Mods::CTRL
        };
        let enter = ui.key_pressed(KeyCode::Enter, Mods::NONE);
        let interrupt = ui.key_pressed(KeyCode::Enter, command);
        ui.column(Node::column().pad_x(16.0).gap(4.0), |ui| {
            for prompt in &self.queue {
                ui.id(prompt.id, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label("Pending", Label::CAPTION);
                        ui.label(&prompt.text, Label::BODY);
                        for file in &prompt.files {
                            ui.label(file.name(), Label::CAPTION);
                        }
                        if ui.button("remove", "Remove", &WORD).clicked {
                            action = Some(Edit::RemoveMessage(prompt.id));
                        }
                    });
                });
            }
            for (i, file) in self.files.iter().enumerate() {
                ui.id(i as u64, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(file.name(), Label::CAPTION);
                        if ui.button("remove-file", "Remove", &WORD).clicked {
                            action = Some(Edit::RemoveFile(i));
                        }
                    });
                });
            }
            if self.failed.is_some() {
                ui.row(Node::row().gap(8.0), |ui| {
                    if ui.button("retry", "Retry", &WORD).clicked {
                        action = Some(Edit::Retry);
                    }
                });
            }
            for (i, hint) in self.hints.iter().enumerate() {
                if ui
                    .button(i as u64, hint, &WORD.selected(i == self.hint))
                    .clicked
                {
                    action = Some(Edit::Hint(i));
                }
            }
            ui.node(
                "composer-rule",
                Node::DEFAULT
                    .w(Size::Grow)
                    .h_px(1.0)
                    .look(Look::NONE.fill(ui.tokens().border())),
            );
            ui.row(Node::row().gap(8.0), |ui| {
                let caret = &self.caret;
                let area = ui.text_area(
                    "message",
                    &self.draft,
                    Node::DEFAULT.w(Size::Grow).h_px(66.0),
                    &FIELD,
                    &AreaCallbacks::DEFAULT.on_caret_move(&|at| caret.set(at)),
                );
                let handle = area.response.handle;
                let focused = area.response.focused;
                if focused && (enter || interrupt || area.submitted) {
                    send = Some(interrupt || area.submitted);
                } else if let Some(text) = area.changed {
                    self.edited.clear();
                    self.edited.push_str(text);
                    action = Some(Edit::Changed);
                }
                if std::mem::take(&mut self.focus) { ui.focus_box(&handle); }
                if attachments && focused && ui.key_pressed(KeyCode::Char('v'), command) {
                    let _ = ui.request_media_paste();
                }
                if focused && !self.hints.is_empty() {
                    if ui.key_pressed(KeyCode::ArrowDown, Mods::NONE) {
                        action = Some(Edit::MoveHint(1));
                    }
                    if ui.key_pressed(KeyCode::ArrowUp, Mods::NONE) {
                        action = Some(Edit::MoveHint(-1));
                    }
                    if ui.key_pressed(KeyCode::Escape, Mods::NONE) {
                        action = Some(Edit::CloseHints);
                    }
                    if ui.key_pressed(KeyCode::Tab, Mods::NONE) {
                        action = Some(Edit::Hint(self.hint));
                    }
                }
                if attachments && ui.button("attach", "Attach files", &WORD).clicked {
                    action = Some(Edit::Attach);
                }
                if ui.button("send", "Send", &WORD).clicked {
                    send = Some(false);
                }
            });
        });
        if let Some(interrupt) = send {
            return Some(if !interrupt && enter && !self.hints.is_empty() {
                Edit::Hint(self.hint)
            } else {
                Edit::Submit(interrupt)
            });
        }
        action
    }

    pub(super) fn apply(
        &mut self,
        edit: Edit,
        active: bool,
        steering: bool,
        held: bool,
        online: bool,
        commands: &[Box<str>],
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
                let caret = self
                    .draft
                    .floor_char_boundary(self.caret.get().min(self.draft.len()));
                let Some(hint) = self.hints.get(i) else {
                    return false;
                };
                let marker = if hint.starts_with('/') { '/' } else { '@' };
                if let Some((start, _)) = fragment(&self.draft[..caret], marker) {
                    self.draft.replace_range(start..caret, hint);
                    self.draft.insert(start + hint.len(), ' ');
                }
                self.hints.clear();
            }
            Edit::MoveHint(delta) => {
                self.hint = if self.hints.is_empty() {
                    0
                } else {
                    (self.hint as isize + delta).rem_euclid(self.hints.len() as isize) as usize
                };
            }
            Edit::CloseHints => self.hints.clear(),
            Edit::Attach => return false,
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

    fn update_hints(&mut self, commands: &[Box<str>], paths: &[Box<str>]) {
        self.hints.clear();
        let caret = self
            .draft
            .floor_char_boundary(self.caret.get().min(self.draft.len()));
        let before = &self.draft[..caret];
        if let Some((start, query)) = fragment(before, '/') {
            let query = query.to_ascii_lowercase();
            if start == 0 || before[..start].ends_with('\n') {
                self.hints.extend(
                    COMMANDS
                        .iter()
                        .copied()
                        .filter(|value| value[1..].contains(&query))
                        .map(Box::from),
                );
            }
            self.hints.extend(
                commands
                    .iter()
                    .filter(|command| {
                        !COMMANDS.contains(&command.as_ref())
                            && command
                                .get(1..)
                                .is_some_and(|name| name.to_ascii_lowercase().contains(&query))
                    })
                    .take(50 - self.hints.len())
                    .cloned(),
            );
        } else if let Some((_, query)) = fragment(before, '@') {
            let query = query.to_ascii_lowercase();
            self.hints.extend(
                paths
                    .iter()
                    .filter(|path| path.to_ascii_lowercase().contains(&query))
                    .take(8)
                    .map(|path| format!("@{path}").into_boxed_str()),
            );
        }
    }
}

fn fragment(before: &str, marker: char) -> Option<(usize, &str)> {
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
        let ui = pxui::doc::frames(2, &mut |ui| { composer.draw(ui); });
        assert!(testing::find(&ui, Role::Label, "a.png").is_some());
        assert_eq!(composer.saved_draft().text, " edit me ");
    }

    #[test]
    fn live_composer_uses_updated_commands_and_inserts_the_selected_hint() {
        use pxui::{Role, testing};
        let mut composer = Composer::default();
        composer.restore_draft(app_core::intents::Draft { text: "/co".into(), ..Default::default() });
        composer.refresh_hints(&["/commit".into()], &[]);
        let ui = pxui::doc::frames(2, &mut |ui| { composer.draw_with_attachments(ui); });
        assert!(testing::find(&ui, Role::Button, "/commit").is_some());
        composer.refresh_hints(&["/continue".into()], &[]);
        let ui = pxui::doc::frames(2, &mut |ui| { composer.draw_with_attachments(ui); });
        assert!(testing::find(&ui, Role::Button, "/commit").is_none());
        assert!(testing::find(&ui, Role::Button, "/continue").is_some());
        let hint = composer.hints.iter().position(|name| name.as_ref() == "/continue").unwrap();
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
        let ui = pxui::doc::frames(2, &mut |ui| { composer.draw_with_attachments(ui); });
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
    fn focused_composer_prefers_media_and_can_open_the_picker() {
        use pxui::{testing, Event, Role};
        let mut composer = Composer::default();
        let mut action = None;
        let mut build = |ui: &mut Ui| action = composer.draw_with_attachments(ui);
        let mut ui = pxui::doc::frames(2, &mut build);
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
        composer.caret.set(composer.draft.len());
        composer.update_hints(&[], &[]);
        assert_eq!(composer.hints[0].as_ref(), "/goal");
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
            &["/goal", "/compact", "/fork", "/terminal", "/review"][..],
        ),
        ("please /", &["/review"][..]),
        ("see\n@Term", &["@internal/terminal.go"][..]),
        ("me@term", &[][..]),
    ] {
        composer.draft = before.into();
        composer.caret.set(before.len());
        composer.update_hints(&commands, &paths);
        assert_eq!(
            composer
                .hints
                .iter()
                .map(AsRef::as_ref)
                .collect::<Vec<&str>>(),
            expected
        );
    }
    composer.draft = "look @ter and explain".into();
    composer.caret.set("look @ter".len());
    composer.update_hints(&commands, &paths);
    composer.apply(Edit::Hint(0), false, false, false, true, &commands, &paths);
    assert_eq!(composer.draft, "look @internal/terminal.go  and explain");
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
