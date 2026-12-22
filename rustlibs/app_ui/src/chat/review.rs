use app_core::review::{DiffFile, DiffLine};
use pxui::{
    ui::{Align, Menu, MenuContext, MenuItem, Node, Overlay, Size},
    AreaCallbacks, Button, Handle, KeyCode, Label, Mods, Point, TextArea, Ui,
};
use std::fmt::Write;

use super::markdown::{CopyMenu, selectable_label};

pub(super) const LINE_HEIGHT: f32 = 20.0;

#[derive(Clone, Copy, Debug)]
pub enum ReviewAction {
    Open(usize),
    Select(usize),
    Close,
    Retry,
    Comment(usize, usize),
    SaveComment,
    RemoveComment,
    CancelComment,
    AddToComposer,
}

#[derive(Default)]
pub struct Review {
    pub selected: Option<usize>,
    pub list: Option<Handle>,
    comments: Vec<Comment>,
    editing: Option<Comment>,
    context: Option<(usize, Option<usize>, Point)>,
    selection: Option<CopyMenu>,
}

struct Comment {
    path: Box<str>,
    row: u64,
    number: usize,
    deleted: bool,
    edit: usize,
    context: Box<str>,
    text: String,
}

impl Comment {
    fn matches(&self, file: &DiffFile, line: &DiffLine) -> bool {
        self.path == file.path && self.row == line.row && self.number == line.number
            && self.deleted == line.deleted && self.edit == line.edit
    }

    fn same_line(&self, other: &Self) -> bool {
        self.path == other.path && self.row == other.row && self.number == other.number
            && self.deleted == other.deleted && self.edit == other.edit
    }
}

impl Review {
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        files: &[DiffFile],
        empty: &str,
        retry: bool,
        writable: bool,
    ) -> Option<ReviewAction> {
        let selected = self.selected?.min(files.len().saturating_sub(1));
        let size = ui.view_size();
        let mut action = None;
        let context_open = self.context.is_some() || self.selection.is_some();
        self.list = None;
        let overlay = ui.modal(
            "review",
            &Overlay::DEFAULT
                .name("Review changes")
                .w_px(size.width)
                .h_px(size.height),
            |ui| {
                ui.column(
                    Node::column().h_px((size.height - 28.0).max(0.0)).gap(8.0),
                    |ui| {
                        ui.row(Node::row().gap(8.0).align(Align::Center), |ui| {
                            ui.label("Review changes", Label::TITLE.grow());
                            if writable && !self.comments.is_empty()
                                && ui.button("review-compose", "Add comments to composer", &Button::DEFAULT).clicked
                            {
                                action = Some(ReviewAction::AddToComposer);
                            }
                            if ui.button("done", "Done", &Button::DEFAULT).clicked {
                                action = Some(ReviewAction::Close);
                            }
                        });
                        if files.is_empty() {
                            ui.label(empty, Label::BODY);
                            if retry && ui.button("retry-review", "Retry", &Button::DEFAULT).clicked
                            {
                                action = Some(ReviewAction::Retry);
                            }
                            return;
                        }
                        ui.row(Node::row().h(Size::Grow).gap(12.0), |ui| {
                            ui.column(
                                Node::column()
                                    .w_px((size.width * 0.27).clamp(140.0, 270.0))
                                    .h(Size::Grow),
                                |ui| {
                                    ui.list(
                                        "changed-files",
                                        files.len(),
                                        32.0,
                                        &|i| files[i].id as i64,
                                        |ui, i| {
                                            let file = &files[i];
                                            if ui
                                                .button(
                                                    "file",
                                                    &file.name,
                                                    &Button::DEFAULT
                                                        .selected(i == selected)
                                                        .detail(&file.summary),
                                                )
                                                .clicked
                                            {
                                                action = Some(ReviewAction::Select(i));
                                            }
                                        },
                                    );
                                },
                            );
                            ui.column(Node::column().w(Size::Grow).h(Size::Grow).gap(4.0), |ui| {
                                let file = &files[selected];
                                let path = ui.row(Node::row().flags(super::CONTEXT_HIT), |ui| {
                                    selectable_label(ui, &file.path, Label::CAPTION, None, &mut self.selection);
                                });
                                if let Some(point) = super::context_point(ui, &path) {
                                    self.context = Some((selected, None, point));
                                }
                                ui.id(file.id, |ui| {
                                    let list = ui.list(
                                        "diff",
                                        file.lines.len(),
                                        LINE_HEIGHT,
                                        &|i| file.lines[i].id as i64,
                                        |ui, i| {
                                            let line = &file.lines[i];
                                            let handle = ui.row(Node::row().flags(super::CONTEXT_HIT).h_px(LINE_HEIGHT).gap(8.0).align(Align::Center), |ui| {
                                                selectable_label(ui, &line.text, Label::MONO.ellipsis().grow(), Some(0), &mut self.selection);
                                                if writable {
                                                    let comment = self.comments.iter().find(|comment| comment.matches(file, line));
                                                    if ui.button("line-comment", if comment.is_some() { "Edit comment" } else { "Comment" }, &Button::DEFAULT).clicked {
                                                        action = Some(ReviewAction::Comment(selected, i));
                                                    }
                                                }
                                            });
                                            if let Some(point) = super::context_point(ui, &handle) {
                                                self.context = Some((selected, Some(i), point));
                                            }
                                        },
                                    );
                                    super::markdown::copy_selected_rows(ui, &list.handle, file.lines.len(), selected as u64, &mut self.selection, &mut |i, write| write(&file.lines[i].text));
                                    self.list = Some(list.handle);
                                });
                                if let Some(editor) = self.editing.as_mut().filter(|_| writable) {
                                    ui.label(&editor.context, Label::CAPTION);
                                    let response = ui.text_area(
                                        "line-comment-text", &editor.text, Node::column().w(Size::Grow).h_px(66.0),
                                        &TextArea::DEFAULT.name("Review comment"), &AreaCallbacks::DEFAULT,
                                    );
                                    if let Some(text) = response.changed {
                                        editor.text.clear();
                                        editor.text.push_str(text);
                                    }
                                    ui.row(Node::row().gap(8.0), |ui| {
                                        if ui.button("save-review-comment", "Save comment", &Button::DEFAULT.disabled(editor.text.trim().is_empty())).clicked {
                                            action = Some(ReviewAction::SaveComment);
                                        }
                                        if self.comments.iter().any(|comment| comment.same_line(editor))
                                            && ui.button("remove-review-comment", "Remove comment", &Button::DEFAULT).clicked
                                        {
                                            action = Some(ReviewAction::RemoveComment);
                                        }
                                        if ui.button("cancel-review-comment", "Cancel", &Button::DEFAULT).clicked {
                                            action = Some(ReviewAction::CancelComment);
                                        }
                                    });
                                }
                            });
                        });
                        if self.selection.as_ref().and_then(|menu| menu.draw(ui)).is_some() {
                            self.selection = None;
                        }
                        if let Some((file, line, point)) = self.context {
                            let text = files.get(file).and_then(|file| match line {
                                Some(i) => file.lines.get(i).map(|line| line.text.get(2..).unwrap_or(&line.text)),
                                None => Some(file.path.as_ref()),
                            });
                            if let Some(text) = text {
                                let items = [MenuItem::new(if line.is_some() { "Copy line" } else { "Copy path" }), MenuItem::new("Comment on line")];
                                let count = if writable && line.is_some() { 2 } else { 1 };
                                let menu = ui.menu("review-context", point, &items[..count], &Menu::DEFAULT.context(MenuContext::DEFAULT).name("Review actions"));
                                match menu.chosen {
                                    Some(0) => { let _ = ui.request_clipboard_write(text); }
                                    Some(1) => { action = line.map(|i| ReviewAction::Comment(file, i)); }
                                    _ => {}
                                }
                                if menu.dismissed || menu.chosen.is_some() { self.context = None; }
                            } else {
                                self.context = None;
                            }
                        }
                    },
                );
            },
        );
        if !overlay.open || (self.editing.is_none() && !context_open && ui.key_pressed(KeyCode::Escape, Mods::NONE)) {
            action = Some(ReviewAction::Close);
        }
        if !files.is_empty() && self.editing.is_none() && !context_open {
            if ui.key_pressed(KeyCode::Char('j'), Mods::NONE)
                || ui.key_pressed(KeyCode::Char(']'), Mods::NONE)
            {
                action = Some(ReviewAction::Select((selected + 1).min(files.len() - 1)));
            }
            if ui.key_pressed(KeyCode::Char('k'), Mods::NONE)
                || ui.key_pressed(KeyCode::Char('['), Mods::NONE)
            {
                action = Some(ReviewAction::Select(selected.saturating_sub(1)));
            }
        }
        action
    }

    pub fn apply(&mut self, action: ReviewAction, files: &[DiffFile]) {
        self.selected = match action {
            ReviewAction::Open(i) | ReviewAction::Select(i) => {
                Some(i.min(files.len().saturating_sub(1)))
            }
            ReviewAction::Close => {
                self.context = None;
                self.selection = None;
                None
            }
            ReviewAction::Comment(file, line) => {
                if let Some((file, line)) = files.get(file).and_then(|file| file.lines.get(line).map(|line| (file, line))) {
                    let mut text = String::with_capacity(1024);
                    if let Some(comment) = self.comments.iter().find(|comment| comment.matches(file, line)) {
                        text.push_str(&comment.text);
                    }
                    self.editing = Some(Comment {
                        path: file.path.clone(), row: line.row, number: line.number, deleted: line.deleted, edit: line.edit,
                        context: format!("{}:{}", file.name, line.number).into(), text,
                    });
                }
                return;
            }
            ReviewAction::SaveComment | ReviewAction::RemoveComment => {
                if let Some(editor) = self.editing.take() {
                    let existing = self.comments.iter().position(|comment| comment.same_line(&editor));
                    if matches!(action, ReviewAction::SaveComment) && !editor.text.trim().is_empty() {
                        if let Some(index) = existing { self.comments[index] = editor; }
                        else { self.comments.push(editor); }
                    } else if let Some(index) = existing {
                        self.comments.remove(index);
                    }
                }
                return;
            }
            ReviewAction::CancelComment => { self.editing = None; return; }
            ReviewAction::Retry | ReviewAction::AddToComposer => return,
        };
        self.list = None;
        self.context = None;
    }

    pub fn take_prompt(&mut self) -> String {
        let mut prompt = String::new();
        for comment in self.comments.drain(..) {
            if !prompt.is_empty() { prompt.push('\n'); }
            let _ = write!(prompt, "{}:{}: ", comment.path, comment.number);
            for (index, line) in comment.text.trim().lines().map(str::trim).filter(|line| !line.is_empty()).enumerate() {
                if index > 0 { prompt.push(' '); }
                prompt.push_str(line);
            }
        }
        self.editing = None;
        prompt
    }
}

#[test]
fn review_context_copies_path_and_unadorned_line_in_read_only_chat() {
    use app_core::review::{DiffBlock, files};
    use pxui::{Role, doc, testing};
    let files = files(&[DiffBlock { path: "test.rs", before: "old\n", after: "    changed\n", row: 1, turn: 1 }], "");
    let mut review = Review::default();
    review.apply(ReviewAction::Open(0), &files);
    let mut build = |ui: &mut Ui| { review.draw(ui, &files, "", false, false); };
    let mut ui = doc::frames(3, &mut build);
    for (caption, label, expected) in [("test.rs", "Copy path", "test.rs"), ("+     changed", "Copy line", "    changed")] {
        let target = testing::find(&ui, Role::Label, caption).unwrap();
        super::context_click(&mut ui, target, &mut build);
        assert!(testing::find(&ui, Role::MenuItem, "Comment on line").is_none());
        let item = testing::find(&ui, Role::MenuItem, label).unwrap();
        testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
        assert_eq!(ui.clipboard_request(), Some(expected));
    }
    super::select_read_only(&mut ui, "+     changed", 6, 13, &mut build);
    let line = testing::find(&ui, Role::Label, "+     changed").unwrap();
    super::context_click(&mut ui, line, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Copy selection").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(ui.clipboard_request(), Some("changed"));
}

#[test]
fn review_selection_copies_across_lines_from_the_context_menu() {
    use app_core::review::{DiffBlock, files};
    use pxui::{Role, doc, testing};
    let files = files(&[DiffBlock { path: "test.rs", before: "old\n", after: "new\n", row: 1, turn: 1 }], "");
    let mut review = Review::default();
    review.apply(ReviewAction::Open(0), &files);
    let mut build = |ui: &mut Ui| { review.draw(ui, &files, "", false, false); };
    let mut ui = doc::frames(3, &mut build);
    let start = testing::find(&ui, Role::Label, "- old").unwrap();
    let end = testing::find(&ui, Role::Label, "+ new").unwrap();
    super::drag_read_only(&mut ui, start, end, &mut build);
    super::context_click(&mut ui, end, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Copy selection").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(ui.clipboard_request(), Some("- old\n+ new"));
}

#[test]
fn review_line_comments_fill_the_composer_in_order_and_are_hidden_when_read_only() {
    use app_core::review::{DiffBlock, files};
    use pxui::{FrameIn, Role, testing};

    let files = files(&[DiffBlock { path: "test.rs", before: "first\nold\n", after: "first\nnew\n", turn: 1, row: 5 }], "");
    let mut review = Review::default();
    review.apply(ReviewAction::Open(0), &files);
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(700.0, 480.0);
    let render = |ui: &mut Ui, review: &mut Review, writable| {
        ui.frame(&frame, &mut |ui| { review.draw(ui, &files, "", false, writable); }).unwrap();
    };
    for _ in 0..3 { render(&mut ui, &mut review, true); }
    let comment = testing::find(&ui, Role::Button, "Comment").unwrap();
    let mut action = None;
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event { kind, x: (comment.x + comment.w / 2.) as f64, y: (comment.y + comment.h / 2.) as f64, ..Default::default() };
        ui.frame(&FrameIn::new(700.0, 480.0).events(&[event]), &mut |ui| {
            action = review.draw(ui, &files, "", false, true);
        }).unwrap();
    }
    review.apply(action.expect("clicking a changed line opens its comment"), &files);
    review.editing.as_mut().unwrap().text.push_str(" Verify this.\n Use a fixture. ");
    review.apply(ReviewAction::SaveComment, &files);
    review.apply(ReviewAction::Comment(0, 1), &files);
    review.editing.as_mut().unwrap().text.push_str("Keep both cases.");
    review.apply(ReviewAction::SaveComment, &files);
    render(&mut ui, &mut review, true);
    assert!(testing::find(&ui, Role::Button, "Add comments to composer").is_some());
    render(&mut ui, &mut review, false);
    assert!(testing::find(&ui, Role::Button, "Edit comment").is_none());
    assert!(testing::find(&ui, Role::Button, "Add comments to composer").is_none());
    render(&mut ui, &mut review, true);
    let node = ui.a11y_nodes().iter().find(|row| row.is_role(Role::Button) && ui.a11y_name_of(row) == "Add comments to composer").unwrap().id;
    ui.inject_a11y(&[pxui::A11yAction { id: node, action_code: 1, ..Default::default() }]);
    ui.frame(&FrameIn::new(700.0, 480.0).time(ui.now() + 0.1), &mut |ui| {
        action = review.draw(ui, &files, "", false, true);
    }).unwrap();
    assert!(matches!(action, Some(ReviewAction::AddToComposer)));

    let mut composer = crate::chat::Composer::default();
    composer.restore_draft(app_core::intents::Draft { text: "Existing draft".into(), attachments: Vec::new() });
    composer.append_review(&review.take_prompt(), &[], &[]);
    assert_eq!(composer.input().0, "Existing draft\n\ntest.rs:2: Verify this. Use a fixture.\ntest.rs:2: Keep both cases.");
    assert!(review.take_prompt().is_empty());
}
