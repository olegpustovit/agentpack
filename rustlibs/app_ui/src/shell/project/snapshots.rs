use app_core::readers::project::snapshots::{
    Conflict, Diff, History, PackAction, Snapshot, SnapshotAction, SnapshotReply,
};
use app_core::readers::sessions::Project;
use pxui::ui::{Align, Node, Size};
use pxui::{Button, Dialog, DialogButton, Label, Overlay, TextField, Ui};

use crate::kit::{self, S};
use crate::settings::ledger::popup_small;
use pxui::{MenuItem, Rect};

#[derive(Default)]
pub(super) struct Snapshots {
    available: Option<Vec<Snapshot>>,
    history: Option<History>,
    preview: Option<(Box<str>, Box<str>, Diff)>,
    files: Option<(usize, bool)>,
    name: String,
    intent: Option<Intent>,
    menu: Option<Rect>,
    open: bool,
    conflict: Option<(Conflict, Vec<Option<usize>>)>,
    move_pack: Option<(PackAction, Box<str>, Box<str>)>,
}

#[derive(Clone, Copy)]
enum Intent {
    List,
    Open(usize),
    Capture,
    Revise,
    Preview(usize),
    Restore,
    Conflict,
    Resolve,
    MovePack,
}

impl Snapshots {
    /// Where the project's pack is kept, a button that opens what can be done with it (web `project-pack.tsx`).
    pub fn draw_pack(&mut self, ui: &mut Ui, project: &Project, busy: bool) {
        let (Some(pack), Some(key)) = (&project.pack, project.key.as_deref()) else { return; };
        let split = pack.heads.len() > 1;
        let (label, moves): (&str, &[(PackAction, &str)]) = match pack.state.as_ref() {
            "folded" => ("In agentpack", &[(PackAction::Eject, "Eject to repo…")]),
            "ejected" => ("In repo", &[(PackAction::Fold, "Fold into agentpack…")]),
            "conflict" => ("Conflict", &[(PackAction::UseRepository, "Use the repo's"), (PackAction::FoldAgain, "Fold again…")]),
            "missing_here" => ("In repo · not on this branch", &[]),
            _ => return,
        };
        let chip = popup_small(ui, "project-pack", label, !project.available || busy);
        kit::expandable(ui, &chip.handle, self.menu.is_some());
        if chip.clicked { self.menu = Some(ui.rect(&chip.handle)); }
        let Some(anchor) = self.menu else { return; };
        let ready = !split && !pack.preview_digest.is_empty();
        let items: Vec<_> = moves.iter().map(|(_, text)| MenuItem::new(text).disabled(!ready)).chain([MenuItem::new("History")]).collect();
        let menu = kit::menu_under(ui, "project-pack-menu", anchor, false, "Project pack", &items);
        if let Some(at) = menu.chosen {
            match moves.get(at) {
                Some((action, _)) => self.move_pack = Some((*action, key.into(), pack.preview_digest.clone())),
                None => (self.open, self.intent) = (true, Some(Intent::List)),
            }
        }
        if menu.chosen.is_some() || menu.dismissed { self.menu = None; }
    }

    /// The dialogs over the page: moving the pack, and its history.
    /// What the pack needs decided, above the packages.
    pub fn draw_banner(&mut self, ui: &mut Ui, project: &Project, busy: bool) {
        let (Some(pack), Some(key)) = (&project.pack, project.key.as_deref()) else { return; };
        let split = pack.heads.len() > 1;
        if &*pack.state != "conflict" && !split { return; }
        let banner = |ui: &mut Ui, text: &str, f: &mut dyn FnMut(&mut Ui)| {
            ui.row(Node::row().w(Size::Grow).wrap().pad_x(*kit::MARGIN).pad_y(S[2]).gap(S[4]).align(Align::Center), |ui| {
                ui.label(text, kit::BODY.weight(600).wrap());
                f(ui);
            });
        };
        if &*pack.state == "conflict" {
            let counts: Vec<String> = [(pack.added, "added"), (pack.changed, "changed"), (pack.removed, "removed")].into_iter().filter(|(count, _)| *count > 0).map(|(count, word)| format!("{count} {word}")).collect();
            let counts = if counts.is_empty() { String::new() } else { format!(" ({})", counts.join(", ")) };
            let ready = !busy && !split && !pack.preview_digest.is_empty();
            let mut choice = None;
            banner(ui, &format!("This checkout's agentpack.toml differs from agentpack's pack{counts}."), &mut |ui| {
                if kit::button_small(ui, "pack-use-repo", "Use the repo's", kit::Level::Edge, !ready).clicked { choice = Some(PackAction::UseRepository); }
                if kit::button_small(ui, "pack-fold-again", "Fold again", kit::Level::Edge, !ready).clicked { choice = Some(PackAction::FoldAgain); }
                if kit::button_small(ui, "pack-compare", "Compare", kit::Level::Ghost, busy).clicked { (self.open, self.intent) = (true, Some(Intent::List)); }
            });
            if let Some(action) = choice { self.move_pack = Some((action, key.into(), pack.preview_digest.clone())); }
        }
        if split {
            banner(ui, "This pack has conflicting saved revisions.", &mut |ui| {
                if kit::button_small(ui, "pack-resolve", "Resolve…", kit::Level::Edge, busy).clicked { (self.open, self.intent) = (true, Some(Intent::List)); }
            });
        }
    }

    pub fn draw(&mut self, ui: &mut Ui, project: Option<&Project>, busy: bool) -> bool {
        let write = project.is_some_and(|row| row.available) && !busy;
        let mut redraw = false;
        if let Some((action, _, _)) = &self.move_pack {
            let (title, detail) = match action {
                PackAction::Fold | PackAction::FoldAgain => ("Fold the project pack?", "Store the project pack in Agentpack and remove its files from this checkout."),
                PackAction::Eject => ("Eject the project pack?", "Write agentpack.toml and pack.lock into this checkout."),
                PackAction::UseRepository => ("Use the repository's project pack?", "Keep this checkout's pack files and use them as the project definition."),
            };
            let response = ui.dialog("move-project-pack", title,
                &[DialogButton::new("Cancel").cancel(), DialogButton::new("Continue").danger()],
                &Dialog::DEFAULT, &mut |ui| { ui.label(detail, Label::BODY); });
            if response.chosen == Some(1) && write {
                self.intent = Some(Intent::MovePack);
            } else if response.chosen.is_some() {
                self.move_pack = None;
                redraw = true;
            }
        }
        if self.open {
            let open = kit::sheet(ui, "pack-history", "Pack history", 672.0, |ui| {
                ui.label("Pack history", *kit::TITLE);
                redraw |= self.draw_history(ui, write, busy);
            });
            if !open { (self.open, self.files) = (false, None); redraw = true; }
        }
        redraw |= self.draw_choices(ui, write);
        redraw || self.intent.is_some()
    }

    fn draw_history(&mut self, ui: &mut Ui, write: bool, busy: bool) -> bool {
        let mut redraw = false;
        if let Some((at, lock)) = self.files {
            if let Some(row) = self
                .history
                .as_ref()
                .and_then(|history| history.revisions.get(at))
            {
                let lines = if lock { &row.lock } else { &row.manifest };
                ui.label(
                    if lock { "pack.lock" } else { "agentpack.toml" },
                    Label::TITLE,
                );
                if ui.button("close-file", "Back", &Button::DEFAULT).clicked {
                    self.files = None;
                    redraw = true;
                }
                ui.list(
                    "snapshot-file-lines",
                    lines.len(),
                    18.0,
                    &|i| i as i64,
                    |ui, i| {
                        ui.label(&lines[i], Label::MONO);
                    },
                );
                return redraw;
            }
        }
        if ui
            .button(
                "read-snapshots",
                "Show snapshots",
                &Button::DEFAULT.disabled(busy),
            )
            .clicked
        {
            self.intent = Some(Intent::List);
        }
        if let Some(value) = ui
            .text_field(
                "snapshot-name",
                &self.name,
                &TextField::DEFAULT.name("Snapshot name"),
            )
            .changed
        {
            self.name.clear();
            self.name.push_str(value);
        }
        if ui
            .button(
                "capture-snapshot",
                "Save snapshot",
                &Button::DEFAULT.disabled(!write || self.name.trim().is_empty()),
            )
            .clicked
        {
            self.intent = Some(Intent::Capture);
        }
        if let Some(rows) = &self.available {
            if rows.is_empty() {
                ui.label("No snapshots", Label::BODY);
            }
            for (i, row) in rows.iter().enumerate() {
                ui.id(i as u64, |ui| {
                    if ui
                        .button("open-snapshot", &row.name, &Button::DEFAULT.disabled(busy))
                        .clicked
                    {
                        self.intent = Some(Intent::Open(i));
                    }
                });
            }
        }
        if let Some(history) = &self.history {
            ui.label(&history.agentpack.name, Label::TITLE);
            let conflict = history.agentpack.heads.len() > 1;
            if conflict {
                ui.label("This pack has conflicting saved revisions.", Label::BODY);
                if ui.button("resolve-snapshot-conflict", "Review conflicting revisions", &Button::DEFAULT.disabled(!write)).clicked {
                    self.intent = Some(Intent::Conflict);
                }
            }
            if ui
                .button(
                    "capture-revision",
                    "Save revision",
                    &Button::DEFAULT.disabled(!write || conflict),
                )
                .clicked
            {
                self.intent = Some(Intent::Revise);
            }
            for (i, rev) in history.revisions.iter().enumerate() {
                ui.id(i as u64, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(
                            if rev.label.is_empty() {
                                rev.id.get(..7).unwrap_or(&rev.id)
                            } else {
                                &rev.label
                            },
                            Label::BODY,
                        );
                        ui.label(&rev.created_at, Label::CAPTION);
                        if ui
                            .button("manifest", "agentpack.toml", &Button::DEFAULT)
                            .clicked
                        {
                            self.files = Some((i, false));
                            redraw = true;
                        }
                        if ui.button("lock", "pack.lock", &Button::DEFAULT).clicked {
                            self.files = Some((i, true));
                            redraw = true;
                        }
                        if ui
                            .button("compare", "Compare", &Button::DEFAULT.disabled(!write))
                            .clicked
                        {
                            self.intent = Some(Intent::Preview(i));
                        }
                    });
                });
            }
        }
        redraw
    }

    fn draw_choices(&mut self, ui: &mut Ui, write: bool) -> bool {
        let mut redraw = false;
        if let Some((conflict, choices)) = &mut self.conflict {
            let mut cancel = false;
            let overlay = kit::modal(ui, "resolve-pack", &Overlay::DEFAULT.name("Resolve saved revisions"), |ui| {
                ui.label("Choose a revision for each conflicting field", Label::TITLE);
                for (field, selected) in conflict.fields.iter().zip(choices.iter_mut()) {
                    ui.id(pxui::ui::key_of(0, &field.path), |ui| {
                        ui.label(if field.name.is_empty() { &field.path } else { &field.name }, Label::BODY);
                        for (index, (head, value)) in field.values.iter().enumerate() {
                            ui.row(Node::row().gap(8.0), |ui| {
                                if ui.button(index as u64, head.get(..7).unwrap_or(head), &Button::DEFAULT.selected(*selected == Some(index))).clicked {
                                    *selected = Some(index);
                                }
                                ui.label(if value.is_empty() { "Removed" } else { value }, Label::CAPTION);
                            });
                        }
                    });
                }
                if conflict.fields.is_empty() { ui.label("No conflicting fields in the current heads", Label::BODY); }
                ui.row(Node::row().gap(8.0), |ui| {
                    cancel = ui.button("cancel-resolution", "Cancel", &Button::DEFAULT).clicked;
                    if ui.button("apply-resolution", "Resolve revisions", &Button::DEFAULT.disabled(!write || choices.is_empty() || choices.iter().any(Option::is_none))).clicked {
                        self.intent = Some(Intent::Resolve);
                    }
                });
            });
            if cancel || !overlay.open { self.conflict = None; redraw = true; }
        }
        if let Some((_, _, diff)) = &self.preview {
            let buttons = [
                DialogButton::new("Cancel").cancel(),
                DialogButton::new("Restore").danger(),
            ];
            let response = ui.dialog(
                "restore-snapshot",
                "Restore snapshot?",
                &buttons,
                &Dialog::DEFAULT,
                &mut |ui: &mut Ui| {
                    for (label, rows) in [
                        ("Add", &diff.add),
                        ("Update", &diff.update),
                        ("Remove", &diff.remove),
                    ] {
                        if !rows.is_empty() {
                            ui.label(label, Label::BODY);
                            for module in rows {
                                ui.label(module, Label::MONO);
                            }
                        }
                    }
                    if diff.add.is_empty() && diff.update.is_empty() && diff.remove.is_empty() {
                        ui.label("No package changes", Label::BODY);
                    }
                },
            );
            if response.chosen == Some(1) && write {
                self.intent = Some(Intent::Restore);
            } else if response.chosen.is_some() {
                self.preview = None;
                redraw = true;
            }
        }
        redraw
    }

    pub fn take(&mut self) -> Option<SnapshotAction> {
        Some(match self.intent.take()? {
            Intent::List => SnapshotAction::List,
            Intent::Open(i) => SnapshotAction::History(self.available.as_ref()?.get(i)?.id.clone()),
            Intent::Capture => SnapshotAction::Save {
                name: self.name.trim().into(),
                existing: None,
            },
            Intent::Revise => {
                let pack = &self.history.as_ref()?.agentpack;
                SnapshotAction::Save {
                    name: pack.name.clone(),
                    existing: Some(pack.id.clone()),
                }
            }
            Intent::Preview(i) => {
                let history = self.history.as_ref()?;
                SnapshotAction::Preview {
                    pack: history.agentpack.id.clone(),
                    revision: history.revisions.get(i)?.id.clone(),
                }
            }
            Intent::Restore => {
                let (pack, revision, diff) = self.preview.take()?;
                SnapshotAction::Restore {
                    pack,
                    revision,
                    digest: diff.preview_digest,
                }
            }
            Intent::Conflict => SnapshotAction::Conflict(self.history.as_ref()?.agentpack.id.clone()),
            Intent::MovePack => {
                let (action, key, digest) = self.move_pack.take()?;
                SnapshotAction::MovePack { action, key, digest }
            }
            Intent::Resolve => {
                let (conflict, selected) = self.conflict.as_ref()?;
                let choices = conflict.fields.iter().zip(selected).map(|(field, choice)| {
                    let head = field.values.keys().nth((*choice)?)?;
                    Some((field.path.clone(), head.clone()))
                }).collect::<Option<_>>()?;
                SnapshotAction::Resolve { pack: self.history.as_ref()?.agentpack.id.clone(), heads: conflict.heads.clone(), choices }
            }
        })
    }

    pub fn replace(&mut self, reply: SnapshotReply) {
        match reply {
            SnapshotReply::List(rows) => self.available = Some(rows),
            SnapshotReply::History(history) => {
                self.files = None;
                self.conflict = None;
                self.history = Some(history);
            }
            SnapshotReply::Preview {
                pack,
                revision,
                diff,
            } => self.preview = Some((pack, revision, diff)),
            SnapshotReply::Restored => self.preview = None,
            SnapshotReply::Conflict(conflict) => {
                let selected = vec![None; conflict.fields.len()];
                self.conflict = Some((conflict, selected));
            }
        }
    }
}

#[test]
fn project_snapshot_frame_lists_history_and_previews_restore() {
    use app_core::readers::project::snapshots::{Revision, Snapshot};
    use pxui::{Role, doc, testing};
    let project = Project { available: true, ..Default::default() };
    let mut view = Snapshots {
        open: true,
        history: Some(History {
            agentpack: Snapshot {
                id: "p".into(),
                name: "Fixture pack".into(),
                heads: vec!["r".into()],
            },
            revisions: vec![Revision {
                id: "r".into(),
                label: "At launch".into(),
                created_at: "2026-01-01".into(),
                manifest: Vec::new(),
                lock: Vec::new(),
            }],
        }),
        ..Default::default()
    };
    let ui = doc::frames(2, &mut |ui| {
        view.draw(ui, Some(&project), false);
    });
    assert!(testing::find(&ui, Role::Button, "Compare").is_some());
    assert!(testing::find(&ui, Role::Label, "At launch").is_some());
    view.replace(SnapshotReply::Preview {
        pack: "p".into(),
        revision: "r".into(),
        diff: Diff {
            add: vec!["module".into()],
            preview_digest: "accepted".into(),
            ..Default::default()
        },
    });
    let ui = doc::frames(2, &mut |ui| {
        view.draw(ui, Some(&project), false);
    });
    assert!(testing::find(&ui, Role::Button, "Restore").is_some());
    view.intent = Some(Intent::Restore);
    assert!(
        matches!(view.take(), Some(SnapshotAction::Restore { digest, .. }) if digest.as_ref() == "accepted")
    );
}

#[test]
fn project_pack_move_carries_the_reviewed_checkout_and_digest() {
    use app_core::readers::sessions::Pack;
    use pxui::{Role, doc, testing};
    let project = Project {
        available: true, key: Some("fixture-checkout".into()),
        pack: Some(Pack { state: "folded".into(), preview_digest: "reviewed".into(), ..Default::default() }),
        ..Default::default()
    };
    let mut view = Snapshots::default();
    let ui = doc::frames(2, &mut |ui| { view.draw_pack(ui, &project, false); });
    assert!(testing::find(&ui, Role::Button, "In agentpack").is_some());
    view.move_pack = Some((PackAction::Eject, project.key.unwrap(), project.pack.unwrap().preview_digest));
    view.intent = Some(Intent::MovePack);
    assert!(matches!(view.take(), Some(SnapshotAction::MovePack { key, digest, action: PackAction::Eject })
        if key.as_ref() == "fixture-checkout" && digest.as_ref() == "reviewed"));
}
