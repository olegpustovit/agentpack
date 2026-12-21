use app_core::readers::project::artifacts::{
    ArtifactAction, ArtifactReply, Artifacts, Item, Selection,
};
use pxui::{Button, Dialog, DialogButton, Label, TextField, Toggle, Ui, ui::Node};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct LocalItems {
    rows: Option<Artifacts>,
    selected: BTreeSet<usize>,
    name: String,
    preview: Option<(Selection, Box<str>, Vec<Box<str>>)>,
    intent: Option<Intent>,
}

#[derive(Clone, Copy)]
enum Intent {
    List,
    Select(usize),
    Save(bool),
    Revise(usize, usize),
    Apply,
    PutBack(usize),
}

impl LocalItems {
    pub fn draw(&mut self, ui: &mut Ui, enabled: bool, busy: bool) -> bool {
        let write = enabled && !busy;
        let mut redraw = false;
        ui.label("In this repo", Label::TITLE);
        if ui
            .button(
                "load-local",
                "Show local items",
                &Button::DEFAULT.disabled(busy),
            )
            .clicked
        {
            self.intent = Some(Intent::List);
        }
        if let Some(rows) = &self.rows {
            if rows.duplicate_check.is_some() {
                ui.label("Duplicate check incomplete", Label::CAPTION);
            }
            if !rows.extraction.allowed {
                if let Some(reason) = &rows.extraction.reason {
                    ui.label(reason, Label::CAPTION);
                }
            }
            for (at, item) in rows.items.iter().enumerate() {
                ui.id(at as u64, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        let allowed = write
                            && item.blockers.is_empty()
                            && item.content_hash.as_ref().is_some_and(|id| !id.is_empty());
                        ui.disabled(!allowed, |ui| {
                            if ui
                                .toggle(
                                    "local-item",
                                    &item.name,
                                    self.selected.contains(&at),
                                    &Toggle::DEFAULT,
                                )
                                .changed
                            {
                                self.intent = Some(Intent::Select(at));
                            }
                        });
                        ui.label(&item.kind, Label::CAPTION);
                        for blocker in &item.blockers {
                            ui.label("Blocked", Label::BODY);
                            ui.label(
                                blocker.target.as_deref().unwrap_or(&blocker.path),
                                Label::CAPTION,
                            );
                        }
                        for duplicate in &item.duplicates {
                            ui.label(
                                if duplicate.kind.as_ref() == "exact" {
                                    "Duplicate · same as"
                                } else {
                                    "Duplicate · differs from"
                                },
                                Label::CAPTION,
                            );
                            ui.label(&duplicate.module, Label::CAPTION);
                        }
                        for (i, saved) in item.saved.iter().enumerate() {
                            ui.id(i as u64, |ui| {
                                ui.label(
                                    if saved.state.as_ref() == "changed" {
                                        "Changed"
                                    } else {
                                        "Saved"
                                    },
                                    Label::CAPTION,
                                );
                                ui.label(&saved.name, Label::CAPTION);
                                if saved.state.as_ref() == "changed"
                                    && ui
                                        .button(
                                            "save-to",
                                            "Save revision",
                                            &Button::DEFAULT.disabled(!allowed),
                                        )
                                        .clicked
                                {
                                    self.intent = Some(Intent::Revise(at, i));
                                }
                            });
                        }
                    });
                });
            }
            if let Some(value) = ui
                .text_field(
                    "local-package-name",
                    &self.name,
                    &TextField::DEFAULT.name("Package name"),
                )
                .changed
            {
                self.name.clear();
                self.name.push_str(value);
            }
            let can_save = write && !self.selected.is_empty() && !self.name.trim().is_empty();
            if ui
                .button(
                    "save-local",
                    "Save to Library",
                    &Button::DEFAULT.disabled(!can_save),
                )
                .clicked
            {
                self.intent = Some(Intent::Save(false));
            }
            if ui
                .button(
                    "move-local",
                    "Move out",
                    &Button::DEFAULT.disabled(!can_save || !rows.extraction.allowed),
                )
                .clicked
            {
                self.intent = Some(Intent::Save(true));
            }
            for (i, receipt) in rows.extracted.iter().enumerate() {
                ui.id(i as u64, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(&receipt.name, Label::BODY);
                        ui.label("Library · moved out of this repo", Label::CAPTION);
                        if ui
                            .button("put-back", "Put back", &Button::DEFAULT.disabled(!write))
                            .clicked
                        {
                            self.intent = Some(Intent::PutBack(i));
                        }
                    });
                });
            }
        }
        if let Some((_, _, paths)) = &self.preview {
            let buttons = [
                DialogButton::new("Cancel").cancel(),
                DialogButton::new("Move out").danger(),
            ];
            let dialog = ui.dialog(
                "review-move",
                "Move these files out of the repo?",
                &buttons,
                &Dialog::DEFAULT,
                &mut |ui: &mut Ui| {
                    for path in paths {
                        ui.label(path, Label::MONO);
                    }
                },
            );
            if dialog.chosen == Some(1) && write {
                self.intent = Some(Intent::Apply);
            } else if dialog.chosen.is_some() {
                self.preview = None;
                redraw = true;
            }
        }
        redraw || self.intent.is_some()
    }

    pub fn take(&mut self) -> Option<ArtifactAction> {
        let intent = self.intent.take()?;
        if matches!(intent, Intent::List) {
            return Some(ArtifactAction::List);
        }
        let rows = self.rows.as_ref()?;
        let item = |i| -> Option<_> {
            let row: &Item = rows.items.get(i)?;
            if !row.blockers.is_empty() {
                return None;
            }
            Some((
                row.id.clone(),
                row.content_hash.clone().filter(|hash| !hash.is_empty())?,
            ))
        };
        Some(match intent {
            Intent::Select(i) => {
                if !self.selected.remove(&i) {
                    self.selected.insert(i);
                }
                return None;
            }
            Intent::List => unreachable!(),
            Intent::Save(moving) => {
                let selection = Selection {
                    items: self
                        .selected
                        .iter()
                        .map(|&i| item(i))
                        .collect::<Option<_>>()?,
                    name: self.name.trim().into(),
                    saved: None,
                    operation: None,
                };
                if moving {
                    ArtifactAction::ReviewMove(selection)
                } else {
                    ArtifactAction::Save(selection)
                }
            }
            Intent::Revise(i, saved) => ArtifactAction::Save(Selection {
                items: vec![item(i)?],
                name: "".into(),
                saved: Some(rows.items.get(i)?.saved.get(saved)?.clone()),
                operation: None,
            }),
            Intent::Apply => {
                let (selection, digest, _) = self.preview.take()?;
                ArtifactAction::Move { selection, digest }
            }
            Intent::PutBack(i) => ArtifactAction::PutBack(rows.extracted.get(i)?.id.clone()),
        })
    }

    pub fn replace(&mut self, reply: ArtifactReply) {
        match reply {
            ArtifactReply::List(rows) => {
                self.rows = Some(rows);
                self.selected.clear();
                self.preview = None;
            }
            ArtifactReply::Review {
                selection,
                digest,
                paths,
            } => self.preview = Some((selection, digest, paths)),
        }
    }
}

#[test]
fn project_local_items_frame_shows_blockers_and_moved_receipts() {
    use app_core::readers::project::artifacts::{Blocker, Receipt};
    use pxui::{Role, doc, testing};
    let mut pane = LocalItems::default();
    pane.replace(ArtifactReply::List(Artifacts {
        items: vec![Item {
            id: "skill:blocked".into(),
            kind: "skill".into(),
            name: "Blocked example".into(),
            blockers: vec![Blocker {
                path: "skill/link".into(),
                target: Some("outside".into()),
            }],
            ..Default::default()
        }],
        extracted: vec![Receipt {
            id: "moved".into(),
            name: "Moved example".into(),
        }],
        ..Default::default()
    }));
    let ui = doc::frames(2, &mut |ui| {
        pane.draw(ui, true, false);
    });
    assert!(testing::find(&ui, Role::Label, "Blocked").is_some());
    assert!(testing::find(&ui, Role::Button, "Put back").is_some());
    pane.intent = Some(Intent::Revise(0, 0));
    assert!(pane.take().is_none());
}
