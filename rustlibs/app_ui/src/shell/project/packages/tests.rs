use super::*;
use app_core::{
    client::ErrorKind,
    readers::project::packages::{Latest, PackageReply, Updated},
    snapshot::{ProjectData, ProjectPart},
};
use pxui::{Event, FrameIn, Role, testing};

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
        p.intent = Some(Intent::Remove(Own::Package(0)));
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
fn a_completed_check_leaves_omitted_rows_unmarked() {
    let mut p = Packages { drafts_asked: true, ..Default::default() };
    let row = sample();
    let draw = |p: &mut Packages| pxui::doc::frames(2, &mut |ui| { p.draw(ui, &row, &[], true); });
    p.updates.receive(Ok(Vec::new()));
    let ui = draw(&mut p);
    assert!(testing::find(&ui, Role::Label, "Checked just now").is_some());
    assert!(ui.a11y_nodes().iter().any(|n| ui.a11y_name_of(n).starts_with("aaaaaaa")));
    for state in ["Latest", "Not checked"] {
        assert!(testing::find(&ui, Role::Label, state).is_none());
    }
    p.updates.receive(Ok(vec![Latest { module: "github.com/owner/two".into(), state: State::Unknown, pin: "".into() }]));
    let ui = draw(&mut p);
    assert_eq!(ui.a11y_nodes().iter().filter(|n| ui.a11y_name_of(n) == "Not checked").count(), 1);
}

#[test]
fn installing_a_specific_revision_waits_for_a_check_before_showing_latest() {
    for revision in ["@dev", "@v1", "@abcd123", ""] {
        let mut page = super::super::ProjectPage::fixture();
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
        let target = page.target.clone().unwrap();
        let mut old = sample();
        let module = old.packages.as_mut().unwrap().pop().unwrap().module;
        page.details.row = Some(old);
        let p = &mut page.packages;
        p.updates.take().unwrap();
        if revision != "@dev" { p.updates.receive(Ok(Vec::new())); }
        p.install(Pick::Spec(format!("{module}{revision}").into()));
        p.take_install().unwrap();
        page.replace(&target, super::super::Reply::Package(PackageReply::Installed(Ok(Some(sample())))));
        let updates = &mut page.packages.updates;
        if revision.is_empty() {
            assert!(updates.latest(&module).is_some_and(|p| p.state == State::Current));
        } else {
            if revision == "@dev" { updates.receive(Ok(Vec::new())); }
            assert!(updates.latest(&module).is_none());
            assert!(matches!(updates.take(), Some(PackageAction::Latest(false))));
            updates.receive(Ok(Vec::new()));
        }
        assert!(updates.take().is_none());
    }
}

#[test]
fn idle_rows_only_wake_for_a_visible_check_age() {
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    let mut p = Packages { drafts_asked: true, ..Default::default() };
    let row = sample();
    p.updates.receive(Ok(Vec::new()));
    for i in 0..10 {
        ui.frame(&FrameIn::new(900., 600.).time(i as f64), &mut |ui| assert!(!p.draw(ui, &row, &[], true))).unwrap();
    }
    assert_eq!(ui.repaint_at(), Some(60.));
    p.updates.receive(Ok(vec![Latest { module: "github.com/owner/one".into(), state: State::Behind, pin: "b".repeat(40).into() }]));
    for i in 60..70 {
        ui.frame(&FrameIn::new(900., 600.).time(i as f64), &mut |ui| { p.draw(ui, &row, &[], true); }).unwrap();
    }
    assert!(ui.repaint_at().is_none());
}

fn focused_names(ui: &Ui) -> Vec<&str> {
    ui.a11y_nodes().iter().filter(|n| n.states & pxui::A11yStates::FOCUSED.bits() != 0).map(|n| ui.a11y_name_of(n)).collect()
}

fn rows(ui: &mut Ui, p: &mut Packages, row: &Project, time: f64, events: &[Event]) {
    ui.frame(&FrameIn::new(900., 500.).time(time).events(events), &mut |ui| {
        p.draw_rows(ui, row, &[], true);
    })
    .unwrap();
}

fn key(code: input::Key) -> [Event; 2] {
    [Event::key(Event::KEY_PRESSED, code.code()), Event::key(Event::KEY_RELEASED, code.code())]
}

#[test]
fn row_actions_keep_focus_and_guard_only_repeat_pointer_presses() {
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut row = sample();
    let mut p = Packages::default();
    let module: Box<str> = "github.com/owner/one".into();
    p.updates.receive(Ok(vec![Latest { module: module.clone(), state: State::Behind, pin: "b".repeat(40).into() }]));
    for i in 0..3 {
        rows(&mut ui, &mut p, &row, i as f64, &[]);
    }
    rows(&mut ui, &mut p, &row, 3., &key(input::Key::Tab));
    assert!(focused_names(&ui).contains(&"Update one to bbbbbbb"));
    rows(&mut ui, &mut p, &row, 3.01, &key(input::Key::Enter));
    assert!(matches!(p.updates.take(), Some(PackageAction::Update(_))));
    rows(&mut ui, &mut p, &row, 3.02, &[]);
    assert!(focused_names(&ui).contains(&"Updating one"));
    p.updates.finish(Err(ErrorKind::Unreachable.into()), &mut None);
    rows(&mut ui, &mut p, &row, 3.03, &[]);
    let r = testing::find(&ui, Role::Button, "Retry one to bbbbbbb").unwrap();
    let click = |kind| Event::pointer(kind, 0, (r.x + r.w / 2.) as f64, (r.y + r.h / 2.) as f64);
    rows(&mut ui, &mut p, &row, 3.1, &[click(Event::POINTER_PRESSED)]);
    rows(&mut ui, &mut p, &row, 3.2, &[click(Event::POINTER_RELEASED)]);
    assert!(p.updates.take().is_none(), "ignore a second press within 400ms");
    rows(&mut ui, &mut p, &row, 3.25, &key(input::Key::Enter));
    assert!(matches!(p.updates.take(), Some(PackageAction::Update(_))));
    rows(&mut ui, &mut p, &row, 3.3, &[]);
    let mut answer = Some(row);
    p.updates.finish(Ok(Edit { updated: vec![Updated { module, commit: "b".repeat(40).into() }], ..Default::default() }), &mut answer);
    row = answer.unwrap();
    rows(&mut ui, &mut p, &row, 3.4, &[]);
    assert!(focused_names(&ui).contains(&"More for one"));
    rows(
        &mut ui,
        &mut p,
        &row,
        3.5,
        &[Event::key(Event::KEY_PRESSED, input::Key::Shift.code()), Event::key(Event::KEY_PRESSED, input::Key::F10.code())],
    );
    assert!(ui.a11y_nodes().iter().any(|n| ui.a11y_name_of(n) == "Remove"));
    rows(
        &mut ui,
        &mut p,
        &row,
        3.6,
        &[Event::key(Event::KEY_RELEASED, input::Key::F10.code()), Event::key(Event::KEY_RELEASED, input::Key::Shift.code())],
    );
    rows(&mut ui, &mut p, &row, 3.7, &key(input::Key::Escape));
    rows(&mut ui, &mut p, &row, 3.8, &[]);
    assert!(focused_names(&ui).contains(&"More for one"), "after escape {:?}", focused_names(&ui));
    rows(&mut ui, &mut p, &row, 3.9, &key(input::Key::Tab));
    assert!(focused_names(&ui).contains(&"More for two"), "{:?}", focused_names(&ui));
}

#[test]
fn account_menu_checks_only_the_active_login() {
    let mut row = sample();
    let url = "https://example.invalid/mcp";
    let vault = ["Personal", "Work"].map(|name| Connection {
        id: name.into(), label: name.into(), server: Some(url.into()), kind: "oauth".into(),
        status: "connected".into(), names: None, plugins: None,
    });
    for active in [Some("Work"), None] {
        row.mcp = Some(vec![Server { name: "Server".into(), url: Some(url.into()), login: active.map(Into::into), ..Default::default() }]);
        let mut p = Packages::default();
        p.logins.open((0, Default::default()));
        let ui = pxui::doc::frames(3, &mut |ui| { p.draw_rows(ui, &row, &vault, true); });
        for name in ["Personal", "Work", "Add account…"] {
            let item = ui.a11y_nodes().iter().find(|n| n.is_role(Role::MenuItem) && ui.a11y_name_of(n) == name).unwrap();
            assert_eq!(item.states & pxui::A11yStates::CHECKED.bits() != 0, active == Some(name), "{name}");
        }
    }
}

#[test]
fn touch_hold_and_right_click_open_the_package_menu() {
    for touch in [false, true] {
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let row = sample();
        let mut p = Packages::default();
        for i in 0..3 {
            rows(&mut ui, &mut p, &row, i as f64, &[]);
        }
        let r = testing::find(&ui, Role::Label, "one").unwrap();
        let (x, y) = (r.x + 5., r.y + 5.);
        if touch {
            let finger = pxui::Touch::new(1, 1, [x as f64, y as f64], 3., 1., 0);
            let mut event = Event::new(Event::TOUCH);
            event.text = pxui::Str { ptr: (&finger as *const pxui::Touch).cast(), len: size_of::<pxui::Touch>() };
            rows(&mut ui, &mut p, &row, 3., &[event]);
        } else {
            for (i, kind) in [Event::POINTER_PRESSED, Event::POINTER_RELEASED].into_iter().enumerate() {
                rows(&mut ui, &mut p, &row, 3. + i as f64 / 10., &[Event::pointer(kind, 1, x as f64, y as f64)]);
            }
        }
        rows(&mut ui, &mut p, &row, 4., &[]);
        assert!(ui.a11y_nodes().iter().any(|n| ui.a11y_name_of(n) == "Remove"), "touch {touch}");
    }
}

#[test]
fn check_focus_stays_on_summary_and_pending_results_are_installed() {
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let row = sample();
    let mut p = Packages::default();
    let server = ServerSpec::remote("srv".into(), "https://example.invalid/mcp".into());
    p.install(Pick::Server(server.clone()));
    p.install(Pick::Spec("github.com/owner/three@dev".into()));
    for item in [
        CatalogItem { server: Some(server), ..Default::default() },
        CatalogItem { spec: Some("github.com/OWNER/three".into()), ..Default::default() },
    ] {
        assert!(matches!(already_installed(&row, &p.globals, &p.installs, &item), catalog::Availability::Installed));
    }
    let draw = |ui: &mut Ui, p: &mut Packages, time, events: &[Event]| {
        ui.frame(&FrameIn::new(390., 600.).time(time).events(events), &mut |ui| p.updates.summary(ui, &row, false, true)).unwrap();
    };
    p.updates.receive(Err(ErrorKind::Unreachable.into()));
    draw(&mut ui, &mut p, 0., &[]);
    draw(&mut ui, &mut p, 0.5, &[]);
    draw(&mut ui, &mut p, 1., &key(input::Key::Tab));
    assert!(focused_names(&ui).contains(&"Try again"), "{:?}", focused_names(&ui));
    draw(&mut ui, &mut p, 1.1, &key(input::Key::Enter));
    assert!(matches!(p.updates.take(), Some(PackageAction::Latest(true))));
    draw(&mut ui, &mut p, 1.2, &[]);
    assert!(focused_names(&ui).contains(&"Checking for updates"));
    p.updates.receive(Ok(row
        .packages
        .iter()
        .flatten()
        .map(|p| Latest { module: p.module.clone(), state: State::Behind, pin: "b".repeat(40).into() })
        .collect()));
    draw(&mut ui, &mut p, 2., &[]);
    assert!(focused_names(&ui).contains(&"2 updates"));
}

#[test]
fn phone_menu_shows_the_pin_and_remove_keeps_keyboard_undo() {
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    crate::Theme::open(false).unwrap().apply(&mut ui).unwrap();
    ui.set_a11y(true);
    let mut row = Some(sample());
    let mut p = Packages::default();
    let mut clock = 0.;
    let mut draw = |ui: &mut Ui, p: &mut Packages, row: &Option<Project>, events: &[Event]| {
        clock += 0.1;
        ui.frame(&FrameIn::new(390., 781.).time(clock).events(events), &mut |ui| {
            kit::fit(ui);
            ui.column(Node::column().w(pxui::ui::Size::Grow), |ui| {
                p.draw_rows(ui, row.as_ref().unwrap(), &[], true);
            });
        })
        .unwrap();
    };
    for _ in 0..3 {
        draw(&mut ui, &mut p, &row, &[]);
    }
    let more = testing::find(&ui, Role::Button, "More for one").unwrap();
    let second = testing::find(&ui, Role::Button, "More for two").unwrap();
    assert!(more.w >= 44. && more.h >= 44. && second.y - more.y == 64., "{more:?} {second:?}");
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        draw(&mut ui, &mut p, &row, &[Event::pointer(kind, 0, (more.x + 12.) as f64, (more.y + 12.) as f64)]);
    }
    draw(&mut ui, &mut p, &row, &[]);
    assert!(
        ui.a11y_nodes().iter().any(|n| ui.a11y_name_of(n) == "aaaaaaa"),
        "{:?}",
        ui.a11y_nodes().iter().map(|n| ui.a11y_name_of(n)).collect::<Vec<_>>()
    );
    draw(&mut ui, &mut p, &row, &key(input::Key::End));
    draw(&mut ui, &mut p, &row, &key(input::Key::Enter));
    assert!(matches!(p.take(row.as_ref().unwrap(), &[]), Some(PackageAction::Remove(_))));
    draw(&mut ui, &mut p, &row, &[]);
    p.removed(Edit { undo: Some("token".into()), ..Default::default() }, &mut row);
    draw(&mut ui, &mut p, &row, &[]);
    assert_eq!(testing::find(&ui, Role::Button, "More for two"), Some(second));
    assert!(focused_names(&ui).contains(&"Undo removing one"));
    draw(&mut ui, &mut p, &row, &key(input::Key::Enter));
    assert!(matches!(p.take(row.as_ref().unwrap(),&[]),Some(PackageAction::Undo(id)) if &*id=="token"));
}

#[test]
fn changed_pins_request_a_read_and_explain_the_conflict_in_place() {
    use super::super::{Action, ProjectPage, Reply};
    let mut page = ProjectPage::fixture();
    page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
    let target = page.target.clone().unwrap();
    let row = sample();
    page.details.row = Some(row.clone());
    let updates = &mut page.packages.updates;
    updates.take();
    updates.receive(Ok(vec![Latest { module: "github.com/owner/one".into(), pin: "b".repeat(40).into(), state: State::Behind }]));
    updates.start(row.packages.iter().flatten());
    updates.take().unwrap();
    page.replace(&target, Reply::Package(PackageReply::Updated(Err(ErrorKind::Status(409).into()))));
    assert!(matches!(page.take_action(), Some((_, Action::Reload))));
    let ui = pxui::doc::frames(2, &mut |ui| {
        page.packages.draw_rows(ui, &row, &[], true);
    });
    assert!(testing::find(&ui, Role::Label, "Project pins changed").is_some());
}
