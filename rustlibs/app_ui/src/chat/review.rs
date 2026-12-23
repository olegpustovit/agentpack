//! The changes review over the chat: every file's diff in one scroll, with comments for the agent (web "review-pane.tsx", "tool-diff.tsx").
use super::composer::{small, small_button, small_edge};
use super::markdown::{CopyMenu, selectable_label};
use crate::kit::{self, ink, BODY, CTL, META, S, TEXT, TEXT2};
use app_core::review::{DiffFile, DiffLine};
use pxui::ui::{Align, Edges, Justify, Look, Menu, MenuContext, MenuItem, Node, SectionList, SectionPart, Size, States};
use pxui::{Handle, KeyCode, Mods, Point, Pressable, Ui};
use std::fmt::Write;

pub(super) const LINE_HEIGHT: f32 = 20.0;

#[derive(Clone, Copy, Debug)]
pub enum ReviewAction {
    Open(usize),
    Select(usize),
    Close,
    Retry,
    Comment(usize, usize),
    SaveComment,
    RemoveComment(usize),
    CancelComment,
    /// Folds or opens a file's diff.
    Fold(usize),
    /// The comments go to the agent as one message.
    Send,
}

#[derive(Default)]
pub struct Review {
    pub selected: Option<usize>,
    pub list: Option<Handle>,
    comments: Vec<Comment>,
    submitted: Option<(u64, Vec<Comment>)>,
    editing: Option<Comment>,
    grab: bool,
    folded: Vec<Box<str>>,
    // The file under the top edge, and the row that goes there next.
    top: usize,
    edge: f32,
    reveal: Option<(usize, bool)>,
    context: Option<(usize, Option<usize>, Point)>,
    selection: Option<CopyMenu>,
    rows: Rows,
}

#[derive(Clone, PartialEq, Eq)]
struct Comment {
    path: Box<str>,
    row: u64,
    number: usize,
    deleted: bool,
    edit: usize,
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

/// What the review shows besides the files.
#[derive(Clone, Copy, Default)]
pub struct Reviewed<'a> {
    pub empty: &'a str,
    pub retry: bool,
    pub writable: bool,
    pub agent: &'a str,
}

// The rows of the scroll: the head of every file, then its lines.
#[derive(Clone, Copy)]
enum Item {
    Head(usize),
    Line(usize, usize),
}

// How many lines each file shows.
#[derive(Default)]
struct Rows(Vec<usize>);

impl Rows {
    fn item(&self, mut row: usize) -> Item {
        for (file, &lines) in self.0.iter().enumerate() {
            if row == 0 { return Item::Head(file); }
            row -= 1;
            if row < lines { return Item::Line(file, row); }
            row -= lines;
        }
        Item::Head(self.0.len() - 1)
    }

    fn head(&self, file: usize) -> usize { self.0[..file].iter().map(|lines| 1 + lines).sum() }
}

// Bare until its line is pointed at.
const ADD_LOOK: States = States::of(Look::NONE).hover(Look::NONE.fill(ink(TEXT))).focus(Look::NONE.fill(ink(TEXT)));

impl Review {
    pub fn draw(&mut self, ui: &mut Ui, files: &[DiffFile], view: &Reviewed<'_>) -> Option<ReviewAction> {
        let selected = self.selected?.min(files.len().saturating_sub(1));
        let mut action = None;
        let menu_open = self.context.is_some() || self.selection.is_some();
        self.list = None;
        self.top = self.top.min(files.len().saturating_sub(1));
        let pane = Node::column().w(Size::Grow).h(Size::Grow).look(Look::NONE.fill(ink(kit::BG))).flags(super::CONTEXT_HIT).role(pxui::Role::Group);
        let pane = ui.column(pane, |ui| {
            super::column(ui, "bar", Edges::ZERO, |ui| { ui.row(Node::row().w(Size::Grow).min_h(40.0).align(Align::Center).gap(S[5]), |ui| {
                ui.row(Node::row().w(Size::Grow).align(Align::Baseline).gap(S[4]), |ui| {
                    ui.label_fmt(format_args!("{} {} changed", files.len(), if files.len() == 1 { "file" } else { "files" }), kit::HEAD.ellipsis().role(pxui::Role::Heading));
                    if !files.is_empty() {
                        let count = |sign: char| -> usize { files.iter().flat_map(|file| file.summary.split(' ')).filter_map(|part| part.strip_prefix(sign)?.parse::<usize>().ok()).sum() };
                        ui.label_fmt(format_args!("+{} −{}", count('+'), count('−')), META.font(kit::MONO));
                    }
                });
                if !self.comments.is_empty() {
                    let count = self.comments.len();
                    let text = app_core::text!("Send {count} {} to {}", if count == 1 { "comment" } else { "comments" }, view.agent);
                    if small_button(ui, "send-comments", &text, kit::Level::Primary, !view.writable || self.submitted.is_some()).clicked { action = Some(ReviewAction::Send); }
                }
                if kit::word(ui, "done", "Done").clicked { action = Some(ReviewAction::Close); }
            }); });
            if files.is_empty() {
                ui.column(Node::column().w(Size::Grow).pad_y(S[6]).gap(S[3]).align(Align::Center), |ui| {
                    ui.label(view.empty, *META);
                    if view.retry && small_edge(ui, "retry-review", "Retry").clicked { action = Some(ReviewAction::Retry); }
                });
                return;
            }
            self.diffs(ui, files, view, &mut action);
        });
        ui.a11y_name(&pane, "Review changes");
        self.menus(ui, files, view.writable, &mut action);
        if self.editing.is_some() || menu_open { return action; }
        if ui.key_pressed(KeyCode::Escape, Mods::NONE) { action = Some(ReviewAction::Close); }
        if !files.is_empty() {
            let pressed = |keys: [char; 2]| keys.into_iter().any(|key| ui.key_pressed(KeyCode::Char(key), Mods::NONE));
            if pressed(['j', ']']) { action = Some(ReviewAction::Select((selected + 1).min(files.len() - 1))); }
            if pressed(['k', '[']) { action = Some(ReviewAction::Select(selected.saturating_sub(1))); }
        }
        action
    }

    fn diffs(&mut self, ui: &mut Ui, files: &[DiffFile], view: &Reviewed<'_>, action: &mut Option<ReviewAction>) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.0.clear();
        rows.0.extend(files.iter().map(|file| if self.folded.contains(&file.path) { 0 } else { file.lines.len() }));
        let count = rows.head(files.len());
        let mut above = None;
        let list = ui.section_list("diff", &SectionList::new(count).row_h(LINE_HEIGHT).header(*CTL).trail(40.0).measured().overlay_scrollbar(), &|i| match rows.item(i) {
            Item::Head(file) => -(files[file].id as i64),
            Item::Line(file, line) => (files[file].id as i64) << 32 | files[file].lines[line].id as i64,
        }, &mut |ui, part, cell| {
            let row = match part {
                // The head of the file at the top stays there; its own row would only repeat it.
                SectionPart::Header => {
                    let node = Node::column().w(Size::Grow).look(Look::NONE.fill(ink(kit::BG)));
                    ui.column(node, |ui| super::column(ui, "head", Edges::ZERO, |ui| self.head(ui, files, self.top, action)));
                    return;
                }
                SectionPart::Row(row) => row,
                _ => return,
            };
            let item = rows.item(row);
            let (Item::Head(file) | Item::Line(file, _)) = item;
            let rect = ui.rect(&cell.handle);
            if above.is_none() && rect.y + rect.h > self.edge {
                above = Some(if matches!(item, Item::Head(_)) && rect.y + 24.0 > self.edge { file.saturating_sub(1) } else { file });
            }
            super::column(ui, "item", Edges::ZERO, |ui| match item {
                Item::Head(0) => { ui.node("first", Node::DEFAULT.h_px(0.0)); }
                Item::Head(file) => {
                    // 24 px under the file before.
                    ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(24.0)), |ui| self.head(ui, files, file, action));
                }
                Item::Line(file, line) => self.line(ui, files, file, line, view.writable, action),
            });
        });
        super::markdown::copy_selected_rows(ui, &list.handle, count, files.len() as u64, &mut self.selection, &mut |i, write| match rows.item(i) {
            Item::Head(file) => write(&files[file].path),
            Item::Line(file, line) => write(&files[file].lines[line].text[2..]),
        });
        self.edge = ui.rect(&list.handle).y + *CTL;
        let top = above.unwrap_or(self.top);
        if top != self.top {
            self.top = top;
            ui.request_frame();
        }
        if let Some((file, last)) = self.reveal {
            // From the end back up, so that the file lands at the top and not at the bottom edge.
            ui.reveal(&list.handle, if last { count - 1 } else { rows.head(file) });
            self.reveal = last.then_some((file, false));
            ui.request_frame();
        }
        self.list = Some(list.handle);
        self.rows = rows;
    }

    // A file's line: its name, folder and counts. Folds the diff under it.
    fn head(&mut self, ui: &mut Ui, files: &[DiffFile], file: usize, action: &mut Option<ReviewAction>) {
        let at = &files[file];
        let press = kit::press(ui, "file", &at.path, Node::row().w(Size::Grow).h_px(*CTL).align(Align::Center).gap(S[4]), &Pressable::DEFAULT, |ui, _| {
            ui.label(&at.name, BODY.weight(500));
            ui.label(&at.folder, BODY.color(TEXT2).grow().ellipsis());
            let (add, del) = at.summary.split_once(' ').unwrap_or((&at.summary, ""));
            ui.row(kit::FIT, |ui| {
                ui.label(add, META.font(kit::MONO));
                ui.label_fmt(format_args!(" {del}"), META.font(kit::MONO).color(kit::DANGER));
            });
        });
        kit::expandable(ui, &press.handle, !self.folded.contains(&at.path));
        if press.clicked { *action = Some(ReviewAction::Fold(file)); }
        if let Some(point) = super::context_point(ui, &press.handle) { self.context = Some((file, None, point)); }
    }

    fn line(&mut self, ui: &mut Ui, files: &[DiffFile], file: usize, at: usize, writable: bool, action: &mut Option<ReviewAction>) {
        let (path, lines) = (&files[file], &files[file].lines);
        let line = &lines[at];
        let first = at == 0 || (lines[at - 1].row, lines[at - 1].edit) != (line.row, line.edit);
        let last = lines.get(at + 1).is_none_or(|next| (next.row, next.edit) != (line.row, line.edit));
        // 1 px between lines, 2 px around an edit and 1 px between edits.
        let gaps = Edges::ZERO.t(if first { S[0] + if at > 0 { 1.0 } else { 0.0 } } else { 1.0 }).b(if last { S[0] } else { 0.0 });
        ui.column(Node::column().w(Size::Grow).padding(gaps), |ui| {
            let (fill, strong, text) = if line.deleted { (kit::DEL, kit::DEL_STRONG, kit::DANGER) } else { (kit::ADD, kit::ADD_STRONG, TEXT2) };
            let mono = META.font(kit::MONO);
            let row = ui.row(Node::row().w(Size::Grow).pad_x(S[1]).pad_y(1.0).gap(S[1]).look(Look::NONE.fill(ink(fill))).flags(super::CONTEXT_HIT), |ui| {
                ui.row(kit::FIT.w_px(40.0).justify(Justify::End), |ui| { ui.label_digits(format_args!("{}", line.number), mono); });
                ui.row(kit::FIT.w_px(16.0), |ui| { ui.label(if line.deleted { "−" } else { "+" }, mono.color(text)); });
                let content = &line.text[2..];
                let style = mono.color(text).wrap().grow();
                let words = selectable_label(ui, content, style, Some(0), &mut self.selection);
                if !line.marks.is_empty() {
                    let spans: smallvec::SmallVec<[_; 8]> = line.marks.iter().take(super::markdown::SPANS).map(|mark| super::markdown::diff_span(mark, content.len(), strong)).collect();
                    let _ = ui.text_line_box(&words, content, style, &spans);
                }
            });
            if let Some(point) = super::context_point(ui, &row) { self.context = Some((file, Some(at), point)); }
            if !writable { return; }
            let add = kit::press(ui, "comment", &text!("Comment on line {}", line.number), kit::FIT.at(0.0, 0.0).w_px(S[4]).h_px(18.0).align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(&ADD_LOOK), |ui, state| {
                if state.hovered || state.focused { ui.label("+", META.color(kit::BG)); }
            });
            if add.clicked { *action = Some(ReviewAction::Comment(file, at)); }
            if self.editing.as_ref().is_some_and(|comment| comment.matches(path, line)) {
                self.editor(ui, action);
            } else if let Some(saved) = self.comments.iter().position(|comment| comment.matches(path, line)) {
                ui.row(Node::row().w(Size::Grow).margin(Edges::xy(S[1], S[0])).pad_x(S[2] + 1.0).pad_y(S[1] + 1.0).gap(S[1]), |ui| {
                    ui.label(&self.comments[saved].text, META.color(TEXT).wrap().grow());
                    if small(ui, "edit-comment", "Edit").clicked { *action = Some(ReviewAction::Comment(file, at)); }
                    if small(ui, "remove-comment", "Remove").clicked { *action = Some(ReviewAction::RemoveComment(saved)); }
                });
            }
        });
    }

    fn editor(&mut self, ui: &mut Ui, action: &mut Option<ReviewAction>) {
        let command = if ui.platform() == pxui::Platform::Apple { Mods::META } else { Mods::CTRL };
        let Some(editor) = &mut self.editing else { return };
        ui.column(Node::column().w(Size::Grow).margin(Edges::all(S[1])).pad(S[2] + 1.0).gap(S[1]), |ui| {
            let name = format!("Comment on {}:{}", editor.path, editor.number);
            let options = pxui::ProseArea { body: META.color(TEXT), name: &name, focus: std::mem::take(&mut self.grab).then_some(true), ..pxui::ProseArea::DEFAULT };
            let node = Node::column().w(Size::Grow).h_px(45.0).pad_x(S[2] + 1.0).pad_y(S[1] + 1.0);
            if let Some(text) = super::ringed_area(ui, "comment", &editor.text, node, &options, ink(kit::RING).alpha(128), 3.0) { editor.text = text; }
            let ready = !editor.text.trim().is_empty();
            ui.row(Node::row().w(Size::Grow).justify(Justify::End).gap(S[1]), |ui| {
                if small_edge(ui, "cancel-comment", "Cancel").clicked { *action = Some(ReviewAction::CancelComment); }
                if small_button(ui, "save-comment", "Add comment", kit::Level::Primary, !ready).clicked { *action = Some(ReviewAction::SaveComment); }
            });
            if ui.key_pressed(KeyCode::Escape, Mods::NONE) { *action = Some(ReviewAction::CancelComment); }
            if ready && ui.key_pressed(KeyCode::Enter, command) { *action = Some(ReviewAction::SaveComment); }
        });
    }

    fn menus(&mut self, ui: &mut Ui, files: &[DiffFile], writable: bool, action: &mut Option<ReviewAction>) {
        if self.selection.as_ref().and_then(|menu| menu.draw(ui)).is_some() { self.selection = None; }
        let Some((file, line, point)) = self.context else { return };
        let Some(at) = files.get(file) else { self.context = None; return };
        let folded = self.folded.contains(&at.path);
        let comment;
        let (items, text) = match line.and_then(|line| at.lines.get(line)) {
            Some(line) => {
                comment = format!("Comment on line {}", line.number);
                ([MenuItem::new(&comment), MenuItem::new("Copy line")], &line.text[2..])
            }
            None => ([MenuItem::new(if folded { "Expand" } else { "Collapse" }), MenuItem::new("Copy path")], &*at.path),
        };
        let skip = usize::from(line.is_some() && !writable);
        let menu = ui.menu("review-context", point, &items[skip..], &Menu::DEFAULT.context(MenuContext::DEFAULT).name("Review actions"));
        match menu.chosen.map(|chosen| chosen + skip) {
            Some(0) => *action = Some(line.map_or(ReviewAction::Fold(file), |line| ReviewAction::Comment(file, line))),
            Some(_) => { let _ = ui.request_clipboard_write(text); }
            None => {}
        }
        if menu.dismissed || menu.chosen.is_some() { self.context = None; }
    }

    pub fn apply(&mut self, action: ReviewAction, files: &[DiffFile]) {
        match action {
            ReviewAction::Open(i) | ReviewAction::Select(i) => {
                let i = i.min(files.len().saturating_sub(1));
                self.selected = Some(i);
                if let Some(file) = files.get(i) {
                    self.folded.retain(|path| *path != file.path);
                    self.reveal = Some((i, true));
                }
            }
            ReviewAction::Close => {
                self.context = None;
                self.selection = None;
                self.selected = None;
                self.list = None;
            }
            ReviewAction::Comment(file, line) => {
                if let Some((file, line)) = files.get(file).and_then(|file| file.lines.get(line).map(|line| (file, line))) {
                    let text = self.comments.iter().find(|comment| comment.matches(file, line)).map_or_else(String::new, |comment| comment.text.clone());
                    self.editing = Some(Comment { path: file.path.clone(), row: line.row, number: line.number, deleted: line.deleted, edit: line.edit, text });
                    self.grab = true;
                }
            }
            ReviewAction::SaveComment => {
                let Some(editor) = self.editing.take().filter(|editor| !editor.text.trim().is_empty()) else { return };
                match self.comments.iter_mut().find(|comment| comment.same_line(&editor)) {
                    Some(comment) => *comment = editor,
                    None => self.comments.push(editor),
                }
            }
            ReviewAction::RemoveComment(at) => { self.comments.remove(at); }
            ReviewAction::CancelComment => self.editing = None,
            ReviewAction::Fold(file) => {
                let Some(file) = files.get(file) else { return };
                if let Some(at) = self.folded.iter().position(|path| *path == file.path) { self.folded.swap_remove(at); } else { self.folded.push(file.path.clone()); }
            }
            ReviewAction::Retry | ReviewAction::Send => {}
        }
    }

    pub fn prompt(&self) -> String {
        if self.submitted.is_some() { return String::new(); }
        let mut prompt = String::new();
        for comment in &self.comments {
            if !prompt.is_empty() { prompt.push('\n'); }
            let _ = write!(prompt, "{}:{}: ", comment.path, comment.number);
            for (index, line) in comment.text.trim().lines().map(str::trim).filter(|line| !line.is_empty()).enumerate() {
                if index > 0 { prompt.push(' '); }
                prompt.push_str(line);
            }
        }
        prompt
    }

    pub fn submitted(&mut self, tag: u64) {
        self.submitted = Some((tag, self.comments.clone()));
    }

    pub fn record(&mut self, receipts: &[u64]) -> bool {
        if !self.submitted.as_ref().is_some_and(|(tag, _)| receipts.contains(tag)) { return false; }
        let (_, submitted) = self.submitted.take().unwrap();
        self.comments.retain(|comment| !submitted.contains(comment));
        true
    }
}

#[test]
fn review_context_copies_path_and_unadorned_line_in_read_only_chat() {
    use app_core::review::{DiffBlock, files};
    use crate::doc;
    use pxui::{Role, testing};
    let files = files(&[DiffBlock { path: "test.rs", before: "old\n", after: "    changed\n", row: 1, turn: 1 }], "");
    let mut review = Review::default();
    review.apply(ReviewAction::Open(0), &files);
    let mut build = |ui: &mut Ui| { review.draw(ui, &files, &Reviewed::default()); };
    let mut ui = doc::frames(3, &mut build);
    for (caption, label, expected) in [("test.rs", "Copy path", "test.rs"), ("    changed", "Copy line", "    changed")] {
        let target = testing::find(&ui, Role::Label, caption).unwrap();
        super::context_click(&mut ui, target, &mut build);
        assert!(testing::find(&ui, Role::MenuItem, "Comment on line").is_none());
        let item = testing::find(&ui, Role::MenuItem, label).unwrap();
        testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
        assert_eq!(ui.clipboard_request(), Some(expected));
    }
    super::select_read_only(&mut ui, "    changed", 4, 11, &mut build);
    let line = testing::find(&ui, Role::Label, "    changed").unwrap();
    super::context_click(&mut ui, line, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Copy selection").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(ui.clipboard_request(), Some("changed"));
}

#[test]
fn review_selection_copies_across_lines_from_the_context_menu() {
    use app_core::review::{DiffBlock, files};
    use crate::doc;
    use pxui::{Role, testing};
    let files = files(&[DiffBlock { path: "test.rs", before: "old\n", after: "new\n", row: 1, turn: 1 }], "");
    let mut review = Review::default();
    review.apply(ReviewAction::Open(0), &files);
    let mut build = |ui: &mut Ui| { review.draw(ui, &files, &Reviewed::default()); };
    let mut ui = doc::frames(3, &mut build);
    let start = testing::find(&ui, Role::Label, "old").unwrap();
    let end = testing::find(&ui, Role::Label, "new").unwrap();
    super::drag_read_only(&mut ui, start, end, &mut build);
    super::context_click(&mut ui, end, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Copy selection").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(ui.clipboard_request(), Some("old\nnew"));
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
        ui.frame(&frame, &mut |ui| { review.draw(ui, &files, &Reviewed { writable, agent: "Claude", ..Default::default() }); }).unwrap();
    };
    for _ in 0..3 { render(&mut ui, &mut review, true); }
    let comment = testing::find(&ui, Role::Button, "Comment on line 1").unwrap();
    let mut action = None;
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event { kind, x: (comment.x + comment.w / 2.) as f64, y: (comment.y + comment.h / 2.) as f64, ..Default::default() };
        ui.frame(&FrameIn::new(700.0, 480.0).events(&[event]), &mut |ui| {
            action = review.draw(ui, &files, &Reviewed { writable: true, agent: "Claude", ..Default::default() });
        }).unwrap();
    }
    review.apply(action.expect("clicking a changed line opens its comment"), &files);
    review.editing.as_mut().unwrap().text.push_str(" Verify this.\n Use a fixture. ");
    review.apply(ReviewAction::SaveComment, &files);
    review.apply(ReviewAction::Comment(0, 1), &files);
    review.editing.as_mut().unwrap().text.push_str("Keep both cases.");
    review.apply(ReviewAction::SaveComment, &files);
    render(&mut ui, &mut review, true);
    assert!(testing::find(&ui, Role::Button, "Send 2 comments to Claude").is_some());
    render(&mut ui, &mut review, false);
    assert!(testing::find(&ui, Role::Button, "Edit").is_none());
    render(&mut ui, &mut review, true);
    let node = ui.a11y_nodes().iter().find(|row| row.is_role(Role::Button) && ui.a11y_name_of(row) == "Send 2 comments to Claude").unwrap().id;
    ui.inject_a11y(&[pxui::A11yAction { id: node, action_code: 1, ..Default::default() }]);
    ui.frame(&FrameIn::new(700.0, 480.0).time(ui.now() + 0.1), &mut |ui| {
        action = review.draw(ui, &files, &Reviewed { writable: true, agent: "Claude", ..Default::default() });
    }).unwrap();
    assert!(matches!(action, Some(ReviewAction::Send)));

    let mut composer = crate::chat::Composer::default();
    composer.restore_draft(app_core::intents::Draft { text: "Existing draft".into(), attachments: Vec::new() });
    composer.append_review(&review.prompt(), &[], &[]);
    assert_eq!(composer.input().0, "Existing draft\n\ntest.rs:1: Verify this. Use a fixture.\ntest.rs:1: Keep both cases.");
    assert!(!review.prompt().is_empty());
    review.submitted(7);
    assert!(!review.record(&[8]));
    assert_eq!(review.comments.len(), 2);
    review.comments[1].text.push_str(" Updated.");
    assert!(review.record(&[7]));
    assert_eq!(review.prompt(), "test.rs:1: Keep both cases. Updated.");
}
