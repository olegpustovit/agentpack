use app_core::readers::project::artifacts::{
    ArtifactAction, ArtifactReply, Artifacts, Item, Saved, Selection,
};
use pxui::{Button, Dialog, DialogButton, Label, TextField, Toggle, Ui, ui::Node};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct LocalItems {
    rows: Option<Artifacts>,
    selected: BTreeSet<usize>,
    name: String,
    preview: Option<(Selection, Box<str>, Vec<Box<str>>)>,
    problem: Option<&'static str>,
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
                self.problem = None;
            }
            if let Some(saved) = named_package(rows, self.name.trim()) {
                ui.label("Revise the saved package", Label::CAPTION);
                ui.label(&saved.name, Label::CAPTION);
            }
            if let Some(problem) = self.problem {
                ui.label(problem, Label::BODY);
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
        Some(match intent {
            Intent::Select(i) => {
                if !self.selected.remove(&i) {
                    self.selected.insert(i);
                }
                self.problem = None;
                return None;
            }
            Intent::List => unreachable!(),
            Intent::Save(moving) => {
                let name = self.name.trim();
                let target = named_package(rows, name);
                let selected = rows
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(index, item)| {
                        self.selected.contains(index) || belongs_to(item, target)
                    })
                    .map(|(_, item)| item);
                match selection(selected, name, target, moving) {
                    Ok(selection) if moving => ArtifactAction::ReviewMove(selection),
                    Ok(selection) => ArtifactAction::Save(selection),
                    Err(problem) => {
                        self.problem = Some(problem);
                        return None;
                    }
                }
            }
            Intent::Revise(i, saved) => {
                let target = rows.items.get(i)?.saved.get(saved)?;
                let members = rows
                    .items
                    .iter()
                    .filter(|item| belongs_to(item, Some(target)));
                match selection(members, "", Some(target), false) {
                    Ok(selection) => ArtifactAction::Save(selection),
                    Err(problem) => {
                        self.problem = Some(problem);
                        return None;
                    }
                }
            }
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
                self.problem = None;
            }
            ArtifactReply::Review {
                selection,
                digest,
                paths,
            } => self.preview = Some((selection, digest, paths)),
        }
    }
}

fn named_package<'a>(rows: &'a Artifacts, name: &str) -> Option<&'a Saved> {
    rows.items
        .iter()
        .flat_map(|item| &item.saved)
        .find(|saved| saved.name.as_ref() == name)
}

fn belongs_to(item: &Item, package: Option<&Saved>) -> bool {
    package.is_some_and(|package| item.saved.iter().any(|saved| saved.id == package.id))
}

fn selection<'a>(
    items: impl Iterator<Item = &'a Item>,
    name: &str,
    target: Option<&Saved>,
    moving: bool,
) -> Result<Selection, &'static str> {
    let mut selected = Vec::new();
    for item in items {
        let Some(hash) = item
            .content_hash
            .as_ref()
            .filter(|hash| !hash.is_empty() && item.blockers.is_empty())
        else {
            return Err("The package contains a blocked item.");
        };
        if moving && !item.duplicates.is_empty() {
            return Err("An item already comes with an installed package.");
        }
        selected.push((item.id.clone(), hash.clone()));
    }
    Ok(Selection {
        items: selected,
        name: name.into(),
        saved: target.cloned(),
        operation: None,
    })
}

#[test]
fn project_local_items_frame_shows_blockers_and_moved_receipts() {
    use app_core::readers::project::artifacts::{Blocker, Extraction, Receipt};
    use pxui::{Event, FrameIn, Role, doc, testing};
    let mut pane = LocalItems::default();
    pane.replace(ArtifactReply::List(Artifacts {
        items: vec![
            Item {
                id: "skill:blocked".into(),
                kind: "skill".into(),
                name: "Blocked example".into(),
                blockers: vec![Blocker {
                    path: "skill/link".into(),
                    target: Some("outside".into()),
                }],
                ..Default::default()
            },
            Item {
                id: "skill:edited".into(),
                name: "Edited".into(),
                content_hash: Some("first".into()),
                saved: vec![Saved {
                    id: "library-id".into(),
                    name: "toolkit".into(),
                    revision: "old".into(),
                    state: "changed".into(),
                }],
                ..Default::default()
            },
            Item {
                id: "skill:unchanged".into(),
                name: "Unchanged".into(),
                content_hash: Some("second".into()),
                saved: vec![Saved {
                    id: "library-id".into(),
                    name: "toolkit".into(),
                    revision: "old".into(),
                    state: "saved".into(),
                }],
                ..Default::default()
            },
        ],
        extraction: Extraction {
            allowed: true,
            reason: None,
        },
        extracted: vec![Receipt {
            id: "moved".into(),
            name: "Moved example".into(),
        }],
        ..Default::default()
    }));
    pane.name = "toolkit".into();
    pane.selected.insert(1);
    let mut ui = doc::frames(1, &mut |_| {});
    ui.frame(&FrameIn::new(1200.0, 800.0), &mut |ui| {
        pane.draw(ui, true, false);
    })
    .unwrap();
    assert!(testing::find(&ui, Role::Label, "Blocked").is_some());
    assert!(testing::find(&ui, Role::Button, "Put back").is_some());
    assert!(testing::find(&ui, Role::Label, "Revise the saved package").is_some());
    let move_out = testing::find(&ui, Role::Button, "Move out").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event {
            kind,
            x: f64::from(move_out.x + move_out.w / 2.0),
            y: f64::from(move_out.y + move_out.h / 2.0),
            ..Default::default()
        }];
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&event), &mut |ui| {
            pane.draw(ui, true, false);
        })
        .unwrap();
    }
    let Some(ArtifactAction::ReviewMove(move_items)) = pane.take() else {
        panic!("expected a move preview");
    };
    assert_eq!(move_items.items.len(), 2);
    assert_eq!(move_items.saved.unwrap().revision.as_ref(), "old");
    pane.intent = Some(Intent::Revise(1, 0));
    let Some(ArtifactAction::Save(revision)) = pane.take() else {
        panic!("expected a saved revision");
    };
    assert_eq!(revision.items.len(), 2);
    assert_eq!(revision.items[1].0.as_ref(), "skill:unchanged");
    pane.rows.as_mut().unwrap().items[2].duplicates.push(
        app_core::readers::project::artifacts::Duplicate {
            module: "installed".into(),
            kind: "exact".into(),
        },
    );
    pane.intent = Some(Intent::Save(true));
    assert!(pane.take().is_none());
    assert!(pane.problem.is_some());
}
