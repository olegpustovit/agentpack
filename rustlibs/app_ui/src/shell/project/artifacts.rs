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
    confirmed_move: Option<ArtifactAction>,
    pending: Option<Pending>,
    started_at: Option<f64>,
    awaiting_inventory: bool,
}

enum Pending {
    Save { items: Vec<Box<str>>, package: Box<str> },
    Move { items: Vec<Box<str>>, package: Box<str> },
    PutBack(Box<str>),
}

#[derive(Clone, Copy)]
enum Intent {
    List,
    Select(usize),
    Save(bool),
    Revise(usize, usize),
    PutBack(usize),
}

impl LocalItems {
    pub fn fail(&mut self) {
        if !self.awaiting_inventory {
            self.pending = None;
            self.started_at = None;
        }
    }

    pub fn draw_activity(&mut self, ui: &mut Ui) -> bool {
        if self.awaiting_inventory {
            ui.label("Change saved. Refresh local items to continue.", Label::CAPTION);
            return false;
        }
        let step = match &self.pending {
            Some(Pending::Save { .. }) => "Saving",
            Some(Pending::Move { .. }) => "Moving",
            Some(Pending::PutBack(_)) => "Putting back",
            None => return false,
        };
        let since = *self.started_at.get_or_insert_with(|| ui.now());
        ui.row(Node::row().gap(8.0), |ui| crate::chat::working(ui, since, step));
        true
    }

    pub fn draw_moving_package(&self, ui: &mut Ui) {
        if let Some(Pending::Move { package, .. }) = &self.pending {
            ui.row(Node::row().gap(8.0), |ui| {
                ui.label(package, Label::BODY);
                ui.label("Library · moved out of this repo", Label::CAPTION);
                ui.label(if self.awaiting_inventory { "Refresh needed" } else { "Pending" }, Label::CAPTION);
            });
        }
    }

    pub fn draw(&mut self, ui: &mut Ui, enabled: bool, busy: bool) -> bool {
        let write = enabled && !busy && !self.awaiting_inventory && self.confirmed_move.is_none();
        let mut redraw = false;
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
            if let Some(chosen) = dialog.chosen {
                if let Some((selection, digest, _)) = self.preview.take().filter(|_| chosen == 1 && write) {
                    let action = ArtifactAction::Move { selection, digest };
                    self.begin(&action);
                    self.confirmed_move = Some(action);
                }
                redraw = true;
            }
        }
        let write = write && self.confirmed_move.is_none();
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
                if matches!(&self.pending, Some(Pending::Move { items, .. }) if items.contains(&item.id)) {
                    continue;
                }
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
                        let saved_pending = match &self.pending {
                            Some(Pending::Save { items, package }) if items.contains(&item.id) => {
                                ui.label("Saved", Label::CAPTION);
                                ui.label(package, Label::CAPTION);
                                ui.label(if self.awaiting_inventory { "Refresh needed" } else { "Pending" }, Label::CAPTION);
                                Some(package)
                            }
                            _ => None,
                        };
                        for (i, saved) in item.saved.iter().enumerate() {
                            if saved_pending == Some(&saved.name) { continue; }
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
            self.draw_moving_package(ui);
            for (i, receipt) in rows.extracted.iter().enumerate() {
                if matches!(&self.pending, Some(Pending::PutBack(id)) if id == &receipt.id) {
                    continue;
                }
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
        redraw || self.intent.is_some()
    }

    pub fn take(&mut self) -> Option<ArtifactAction> {
        if self.confirmed_move.is_some() {
            return self.confirmed_move.take();
        }
        let intent = self.intent.take()?;
        if matches!(intent, Intent::List) {
            return Some(ArtifactAction::List);
        }
        let rows = self.rows.as_ref()?;
        let action = match intent {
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
            Intent::PutBack(i) => ArtifactAction::PutBack(rows.extracted.get(i)?.id.clone()),
        };
        self.begin(&action);
        Some(action)
    }

    pub(super) fn begin(&mut self, action: &ArtifactAction) {
        self.pending = match action {
            ArtifactAction::Save(selection) | ArtifactAction::Move { selection, .. } => {
                let items = selection.items.iter().map(|(id, _)| id.clone()).collect();
                let package = selection.saved.as_ref().map_or_else(|| selection.name.clone(), |saved| saved.name.clone());
                Some(if matches!(action, ArtifactAction::Save(_)) {
                    Pending::Save { items, package }
                } else {
                    Pending::Move { items, package }
                })
            }
            ArtifactAction::PutBack(id) => Some(Pending::PutBack(id.clone())),
            _ => None,
        };
        self.started_at = None;
    }

    pub fn replace(&mut self, reply: ArtifactReply) {
        match reply {
            ArtifactReply::List(rows) => {
                self.awaiting_inventory = false;
                self.fail();
                self.rows = Some(rows);
                self.selected.clear();
                self.preview = None;
                self.problem = None;
            }
            ArtifactReply::RefreshFailed(_) => self.awaiting_inventory = true,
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

#[test]
fn project_local_items_show_pending_save_and_restore_a_failed_move() {
    use app_core::readers::project::artifacts::Extraction;
    use pxui::{FrameIn, Role, doc, testing};

    let mut pane = LocalItems::default();
    pane.replace(ArtifactReply::List(Artifacts {
        items: vec![Item {
            id: "skill:original".into(), name: "Original skill".into(),
            content_hash: Some("first".into()), ..Default::default()
        }],
        extraction: Extraction { allowed: true, reason: None },
        ..Default::default()
    }));
    let mut ui = doc::frames(1, &mut |_| {});
    let selection = || Selection {
        items: vec![("skill:original".into(), "first".into())], name: "New package".into(),
        saved: None, operation: Some("fixture".into()),
    };
    let frame = FrameIn::new(860.0, 960.0).time(1.0);
    pane.begin(&ArtifactAction::Save(selection()));
    ui.frame(&frame, &mut |ui| { pane.draw_activity(ui); pane.draw(ui, true, true); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Saved").is_some());
    assert!(testing::find(&ui, Role::Label, "Saving").is_some());
    assert!(testing::find(&ui, Role::Toggle, "Original skill").is_some());
    pane.replace(ArtifactReply::Review {
        selection: selection(), digest: "fixture".into(), paths: vec!["skills/original/SKILL.md".into()],
    });
    let mut draw = |ui: &mut Ui| { pane.draw(ui, true, false); };
    for time in [1.1, 1.4, 1.7] {
        ui.frame(&frame.time(time), &mut draw).unwrap();
    }
    let confirm = ui.a11y_nodes().iter().find(|node| {
        node.is_role(Role::Button) && ui.a11y_name_of(node) == "Move out"
            && node.states & pxui::A11yStates::ENABLED.bits() != 0 && node.rect.w > 0.0 && node.rect.h > 0.0
    }).expect("enabled confirmation button").rect;
    let x = f64::from(confirm.x + confirm.w / 2.0);
    let y = f64::from(confirm.y + confirm.h / 2.0);
    let press = [pxui::Event::pointer(pxui::Event::POINTER_PRESSED, 0, x, y)];
    ui.frame(&frame.time(1.8).events(&press), &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Label, "Library · moved out of this repo").is_none());
    let release = [pxui::Event::pointer(pxui::Event::POINTER_RELEASED, 0, x, y)];
    ui.frame(&frame.time(1.9).events(&release), &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Toggle, "Original skill").is_none());
    assert!(testing::find(&ui, Role::Label, "Library · moved out of this repo").is_some());
    assert!(testing::find(&ui, Role::Label, "Pending").is_some());
    assert!(matches!(pane.take(), Some(ArtifactAction::Move { .. })));
    assert!(pane.take().is_none());
    ui.frame(&frame, &mut |ui| { pane.draw_activity(ui); pane.draw(ui, true, true); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Moving").is_some());
    pane.fail();
    ui.frame(&frame, &mut |ui| { pane.draw_activity(ui); pane.draw(ui, true, false); }).unwrap();
    assert!(testing::find(&ui, Role::Toggle, "Original skill").is_some());
    assert!(testing::find(&ui, Role::Label, "Pending").is_none());

    pane.begin(&ArtifactAction::Move { selection: selection(), digest: "fixture".into() });
    pane.replace(ArtifactReply::RefreshFailed(app_core::client::ErrorKind::Unreachable.into()));
    pane.fail();
    ui.frame(&frame, &mut |ui| { pane.draw_activity(ui); pane.draw(ui, true, false); }).unwrap();
    assert!(testing::find(&ui, Role::Toggle, "Original skill").is_none());
    assert!(testing::find(&ui, Role::Label, "Refresh needed").is_some());
    assert!(testing::find(&ui, Role::Label, "Moving").is_none());
    pane.replace(ArtifactReply::List(Artifacts::default()));
    ui.frame(&frame, &mut |ui| { pane.draw_activity(ui); pane.draw(ui, true, false); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Refresh needed").is_none());
}
