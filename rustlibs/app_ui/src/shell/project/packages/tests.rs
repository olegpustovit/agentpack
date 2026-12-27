use super::*;
use app_core::{
    client::ErrorKind,
    readers::project::packages::{Latest, PackageReply, Updated},
    snapshot::{ProjectData, ProjectPart},
};
use pxui::{FrameIn, Role, testing};

fn sample() -> Project {
    Project {
        available: true,
        packages: Some(
            ["one", "two"]
                .map(|name| Package {
                    module: format!("github.com/owner/{name}").into(),
                    name: name.into(),
                    commit: "a".repeat(40).into(),
                    direct: true,
                    ..Default::default()
                })
                .into(),
        ),
        ..Default::default()
    }
}

#[test]
fn checks_keep_the_last_result_and_updates_show_the_recorded_pin() {
    let mut page = super::super::ProjectPage::fixture();
    page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
    let target = page.target.clone().unwrap();
    let row = sample();
    let packs = row.packages.as_deref().unwrap();
    page.details.row = Some(row.clone());
    let updates = &mut page.packages.updates;
    assert!(matches!(updates.take(), Some(PackageAction::Latest(false))));
    updates.receive(Ok(packs
        .iter()
        .map(|p| Latest { module: p.module.to_uppercase().into(), state: State::Behind, pin: "b".repeat(40).into() })
        .collect()));
    page.begin_part(&target, ProjectPart::Row);
    assert!(page.take_beside().is_none());
    let updates = &mut page.packages.updates;
    updates.check(true);
    assert!(matches!(updates.take(), Some(PackageAction::Latest(true))));
    updates.receive(Err(ErrorKind::Unreachable.into()));
    let ui = pxui::doc::frames(2, &mut |ui| updates.summary(ui, &row, false, true));
    assert!(testing::find(&ui, Role::Label, "2 updates · Couldn’t check for updates · last checked just now").is_some());
    updates.start(packs.iter());
    assert!(matches!(updates.take(), Some(PackageAction::Update(pins)) if pins.len()==2));
    updates.finish(Err(ErrorKind::Unreachable.into()), &mut page.details.row);
    let ui = pxui::doc::frames(2, &mut |ui| updates.summary(ui, &row, false, true));
    assert!(testing::find(&ui, Role::Button, "Retry all").is_some());
    updates.start(packs.iter());
    assert!(matches!(updates.take(), Some(PackageAction::Update(_))));
    let mut refreshed = row.clone();
    refreshed.packages.as_mut().unwrap()[0].commit = "c".repeat(40).into();
    page.finish_part(&target, ProjectPart::Row, Ok(ProjectData::Row(Some(refreshed))));
    assert!(page.details.row.as_ref().unwrap().packages == row.packages);
    let edit = Edit {
        updated: packs.iter().map(|p| Updated { module: p.module.clone(), commit: "d".repeat(40).into() }).collect(),
        ..Default::default()
    };
    page.replace(&target, super::super::Reply::Package(PackageReply::Updated(Ok(edit))));
    assert!(page.details.row.unwrap().packages.unwrap().iter().all(|p| p.commit.starts_with("ddddddd")));
    let updates = &mut page.packages.updates;
    updates.receive(Err(ErrorKind::Status(404).into()));
    assert!(updates.latest(&packs[0].module).is_none() && !updates.supported());
}

#[test]
fn removals_keep_their_own_undo_until_restored_or_reinstalled() {
    let mut p = Packages::default();
    let mut row = Some(sample());
    for id in ["first", "second"] {
        p.intent = Some(Intent::Remove(Removal::Package(0)));
        assert!(matches!(p.take(row.as_ref().unwrap(), &[]), Some(PackageAction::Remove(_))));
        p.removed(Edit { undo: Some(id.into()), ..Default::default() }, &mut row);
    }
    let undo = |p: &mut Packages, row: &Project, id: &str| {
        p.intent = Some(Intent::Undo(0));
        assert!(matches!(p.take(row, &[]),Some(PackageAction::Undo(token)) if &*token == id));
    };
    p.install(Pick::Spec("github.com/OWNER/one".into()));
    p.take_install().unwrap();
    p.installed(Some(ErrorKind::Unreachable.into()));
    undo(&mut p, row.as_ref().unwrap(), "first");
    p.restored(Ok(Edit::default()), &mut row);
    assert_eq!(&*row.as_ref().unwrap().packages.as_ref().unwrap()[0].name, "one");
    undo(&mut p, row.as_ref().unwrap(), "second");
    p.restored(Err(ErrorKind::Status(409).into()), &mut row);
    assert!(p.removed[0].expired);
    p.install(Pick::Spec("github.com/owner/two".into()));
    p.take_install().unwrap();
    p.show_install(row.as_mut().unwrap());
    p.installed(None);
    assert!(p.removed.is_empty());
    assert_eq!(row.unwrap().packages.unwrap().len(), 2);
}

#[test]
fn idle_rows_request_no_frames() {
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    let mut p = Packages { drafts_asked: true, ..Default::default() };
    let row = sample();
    p.updates.receive(Ok(Vec::new()));
    for i in 0..10 {
        ui.frame(&FrameIn::new(900., 600.).time(i as f64), &mut |ui| assert!(!p.draw(ui, &row, &[], true))).unwrap();
    }
    assert!(ui.repaint_at().is_none());
}
