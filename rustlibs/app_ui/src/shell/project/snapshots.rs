use app_core::readers::project::snapshots::{
    Diff, History, Snapshot, SnapshotAction, SnapshotReply,
};
use pxui::{Button, Dialog, DialogButton, Label, TextField, Ui, ui::Node};

#[derive(Default)]
pub(super) struct Snapshots {
    available: Option<Vec<Snapshot>>,
    history: Option<History>,
    preview: Option<(Box<str>, Box<str>, Diff)>,
    files: Option<(usize, bool)>,
    name: String,
    intent: Option<Intent>,
}

#[derive(Clone, Copy)]
enum Intent {
    List,
    Open(usize),
    Capture,
    Revise,
    Preview(usize),
    Restore,
}

impl Snapshots {
    pub fn draw(&mut self, ui: &mut Ui, enabled: bool, busy: bool) -> bool {
        let write = enabled && !busy;
        let mut redraw = false;
        ui.label("Snapshots", Label::TITLE);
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
        redraw || self.intent.is_some()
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
        })
    }

    pub fn replace(&mut self, reply: SnapshotReply) {
        match reply {
            SnapshotReply::List(rows) => self.available = Some(rows),
            SnapshotReply::History(history) => {
                self.files = None;
                self.history = Some(history);
            }
            SnapshotReply::Preview {
                pack,
                revision,
                diff,
            } => self.preview = Some((pack, revision, diff)),
            SnapshotReply::Restored => self.preview = None,
        }
    }
}

#[test]
fn project_snapshot_frame_lists_history_and_previews_restore() {
    use app_core::readers::project::snapshots::{Revision, Snapshot};
    use pxui::{Role, doc, testing};
    let mut view = Snapshots {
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
        view.draw(ui, true, false);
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
        view.draw(ui, true, false);
    });
    assert!(testing::find(&ui, Role::Button, "Restore").is_some());
    view.intent = Some(Intent::Restore);
    assert!(
        matches!(view.take(), Some(SnapshotAction::Restore { digest, .. }) if digest.as_ref() == "accepted")
    );
}
