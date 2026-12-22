use app_core::review::DiffFile;
use pxui::{
    ui::{Align, Node, Overlay, Size},
    Button, Handle, KeyCode, Label, Mods, Ui,
};

pub(super) const LINE_HEIGHT: f32 = 20.0;

#[derive(Clone, Copy, Debug)]
pub enum ReviewAction {
    Open(usize),
    Select(usize),
    Close,
    Retry,
}

#[derive(Default)]
pub struct Review {
    pub selected: Option<usize>,
    pub list: Option<Handle>,
}

impl Review {
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        files: &[DiffFile],
        empty: &str,
        retry: bool,
    ) -> Option<ReviewAction> {
        let selected = self.selected?.min(files.len().saturating_sub(1));
        let size = ui.view_size();
        let mut action = None;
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
                                ui.label(&file.path, Label::CAPTION);
                                ui.id(file.id, |ui| {
                                    let list = ui.list(
                                        "diff",
                                        file.lines.len(),
                                        LINE_HEIGHT,
                                        &|i| file.lines[i].id as i64,
                                        |ui, i| {
                                            ui.label(
                                                &file.lines[i].text,
                                                Label::MONO.ellipsis().grow(),
                                            );
                                        },
                                    );
                                    self.list = Some(list.handle);
                                });
                            });
                        });
                    },
                );
            },
        );
        if !overlay.open || ui.key_pressed(KeyCode::Escape, Mods::NONE) {
            action = Some(ReviewAction::Close);
        }
        if !files.is_empty() {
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
            ReviewAction::Close => None,
            ReviewAction::Retry => return,
        };
        self.list = None;
    }
}
