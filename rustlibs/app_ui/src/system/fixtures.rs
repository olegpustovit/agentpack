use super::{AgentLimit, Cli, Hour, LimitWindow, LimitsReport, Machine, MachineDetail, Period, UsageReport, Window, WorktreeRow, Worktrees};

pub fn machines_fixture() -> Vec<Machine> {
    app_core::fixtures::store()
        .gateways
        .into_iter()
        .take(2)
        .map(|gateway| {
            let peer = gateway.id.as_ref() == "fixture-build";
            let words: Box<str> = if peer { "sync failed · 2 batches behind".into() } else { "This machine".into() };
            Machine {
                local: !peer,
                member: true,
                enrolled: peer,
                can_manage: true,
                can_stop: !peer,
                update_label: "Update".into(),
                updating_words: words.clone(),
                words,
                detail: Some(MachineDetail {
                    state: if gateway.online { "Online".into() } else { "Offline".into() },
                    system: Some("linux arm64 · 8 cores".into()),
                    clis: vec![Cli {
                        harness: "codex".into(),
                        name: "Codex".into(),
                        note: "1.0.0 · signed out".into(),
                        methods: vec![("browser".into(), "ChatGPT".into())],
                        sign_out: false,
                    }],
                    ..Default::default()
                }),
                maintenance: super::Maintenance {
                    update: Some(app_core::readers::machines::UpdateStatus { state: "idle".into(), ..Default::default() }),
                    worktrees: Some(Worktrees {
                        summary: "1 worktree · 2 MB".into(),
                        rows: vec![WorktreeRow {
                            name: "review".into(),
                            note: "project · 1 uncommitted file · 2 MB".into(),
                            confirm: ("Discard 1 uncommitted file?".into(), "Removes the worktree for review.".into()),
                            tree: app_core::readers::machines::Worktree {
                                path: "/tmp/worktrees/review".into(),
                                branch: "review".into(),
                                main: "/tmp/project".into(),
                                dirty: 1,
                                size: 2 << 20,
                                ..Default::default()
                            },
                        }],
                    }),
                    settings: Some(app_core::readers::machines::WorktreeSettings { folder: "/tmp/worktrees".into(), clean_after: "7d".into() }),
                },
                gateway,
                ..Default::default()
            }
        })
        .collect()
}

pub fn usage_fixture() -> (UsageReport, LimitsReport) {
    let hour = |start, agent, project, output_tokens, cost_micros| Hour { start, agent, project, output_tokens, cost_micros };
    let hours = [
        hour(0, "codex", "api", 1200, 300_000),
        hour(7200, "claude", "web", 400, -1),
        hour(14_400, "codex", "api", 800, 200_000),
        hour(86_400, "claude", "web", 2100, -1),
        hour(259_200, "codex", "api", 650, 100_000),
        hour(1_209_600, "codex", "api", 1700, 400_000),
    ];
    let make = |step, labels: &[&str]| {
        let starts: Vec<_> = (0..labels.len() as i64).map(|index| step * index).collect();
        let labels = labels.iter().map(|label| ((*label).into(), (*label).into())).collect();
        Period::prepare(Window { starts: &starts, labels, end: step * starts.len() as i64 }, &hours, &|harness| if harness == "codex" { "Codex" } else { "Claude" })
    };
    (UsageReport {
        periods: [
            make(3600, &["00:00", "01:00", "02:00", "03:00", "04:00", "05:00"]),
            make(86_400, &["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]),
            make(604_800, &["Week 1", "Week 2", "Week 3", "Week 4", "Week 5"]),
        ],
        ..Default::default()
    }, LimitsReport {
        limits: Some(Box::new(|_| {
            let window = |left: f32, label: &str, reset: &str| LimitWindow { left, percent: if left == 0.0 { "Used up".into() } else { format!("{left}% left").into() }, label: label.into(), reset: reset.into(), pace: None };
            let agent = |harness: &str, name: &str, spare: &str, age: &str, windows| AgentLimit { harness: harness.into(), name: name.into(), spare: spare.into(), age: age.into(), windows };
            vec![
                agent("claude", "Claude", "", "", vec![window(62.0, "Week, all models", "resets Wed, Dec 30"), window(4.0, "Week, Fable", "resets in 35 m")]),
                agent("codex", "Codex", "1 free reset, use by Dec 26", "", vec![window(30.0, "5 hours", "resets today 6:30 PM")]),
                agent("cursor", "Cursor CLI", "", "as of 8 hours ago", vec![window(40.0, "Total", "resets Mon, Dec 28"), window(41.0, "Auto models", "resets Mon, Dec 28"), window(17.0, "API models", "resets Mon, Dec 28")]),
                agent("agy", "Antigravity", "", "", vec![window(0.0, "Week, Gemini Models", "back Thu 2:26 PM")]),
            ]
        })),
        ..Default::default()
    })
}

/// Presses the middle of `rect` in a 1200 x 800 window.
#[cfg(test)]
pub(super) fn press(ui: &mut pxui::Ui, rect: pxui::geom::Rect, build: &mut dyn FnMut(&mut pxui::Ui)) {
    use pxui::{Event, FrameIn};
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event::pointer(kind, 0, f64::from(rect.x + rect.w / 2.0), f64::from(rect.y + rect.h / 2.0))];
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&event), build).unwrap();
    }
}

#[cfg(test)]
#[test]
fn usage_route_shows_fixture_totals_limits_and_hover() {
    use crate::{AppUi, Route, SystemQuery};
    use app_core::store::Store;
    use pxui::ui::Role;
    use pxui::{Event, FrameIn, Ui, testing};

    let mut app = AppUi::new(Route::System { query: SystemQuery::default(), anchor: None });
    app.shell_mut().system.set_usage(usage_fixture());
    let store = Store::default();
    let mut frame = |ui: &mut Ui| {
        app.frame(ui, &store);
    };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(1200.0, 800.0), &mut frame).unwrap();
    for (role, name) in [
        (Role::Label, "5K"), (Role::Label, "$0.60 reported"), (Role::Heading, "Limits"), (Role::Progress, "Codex 5 hours: 30% left, resets today 6:30 PM"),
        (Role::Button, "this week"), (Role::Label, "Top projects"),
    ] {
        let role = if name == "Top projects" { Role::Heading } else { role };
        assert!(testing::find(&ui, role, name).is_some(), "{name}");
    }
    let bar = testing::find(&ui, Role::Button, "Tuesday: 2K tokens · Claude 2K").unwrap();
    let hover = Event::pointer(Event::POINTER_MOVED, 0, f64::from(bar.x + bar.w / 2.0), f64::from(bar.y + 8.0));
    ui.frame(&FrameIn::new(1200.0, 800.0).events(&[hover]), &mut frame).unwrap();
    ui.frame(&FrameIn::new(1200.0, 800.0), &mut frame).unwrap();
    assert!(testing::find(&ui, Role::Label, "Tuesday").is_some());
    assert!(testing::find(&ui, Role::Button, "this week").is_none());
}

#[test]
fn a_worktree_with_changes_is_removed_only_after_its_question() {
    use super::{MachineAction, Store, System};
    use app_core::readers::machines::WorktreeAction;
    use pxui::{testing, FrameIn, Role, Ui};

    let mut system = System::default();
    system.machines.replace(machines_fixture());
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(1200.0, 800.0);
    let mut build = |ui: &mut Ui| { system.draw_machine(ui, &store, "fixture-build"); };
    ui.frame(&frame, &mut build).unwrap();
    let removes: Vec<_> = ui.a11y_nodes().iter().filter(|node| node.role == Role::Button as u32 && ui.a11y_name_of(node) == "Remove…").map(|node| node.rect).collect();
    // The machine's own row comes first, then the worktree's.
    press(&mut ui, removes[1], &mut build);
    ui.frame(&frame, &mut build).unwrap();
    let confirm = testing::find(&ui, Role::Button, "Discard and remove").expect("the question names what is lost");
    press(&mut ui, confirm, &mut build);
    assert!(matches!(system.machines.take_action(),
        Some(MachineAction::Worktrees(node, WorktreeAction::Remove { discard: true, .. })) if node.as_ref() == "fixture-build"));
    assert!(system.machines.take_action().is_none());
}

#[test]
fn an_offline_peer_can_leave_the_mesh_and_a_removed_one_can_return() {
    use super::{Store, System};
    use pxui::{testing, FrameIn, Role, Ui};

    let mut rows = machines_fixture();
    let peer = rows.iter_mut().find(|row| row.enrolled).unwrap();
    peer.gateway.online = false;
    let mut system = System::default();
    system.machines.replace(rows);
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(1200.0, 800.0);
    let mut build = |ui: &mut Ui| { system.draw_machine(ui, &store, "fixture-build"); };
    ui.frame(&frame, &mut build).unwrap();
    assert!(testing::find(&ui, Role::Button, "Sync now").is_none());
    let remove = testing::find(&ui, Role::Button, "Remove…").unwrap();
    press(&mut ui, remove, &mut build);
    ui.frame(&frame, &mut build).unwrap();
    let confirm = testing::find(&ui, Role::Button, "Remove").unwrap();
    press(&mut ui, confirm, &mut build);
    assert_eq!(system.machines.take_mesh_change(), Some(("fixture-build".into(), false)));

    let mut rows = machines_fixture();
    let peer = rows.iter_mut().find(|row| row.enrolled).unwrap();
    (peer.enrolled, peer.member, peer.can_add) = (false, false, true);
    system.machines.replace(rows);
    let query = crate::SystemQuery::default();
    let mut build = |ui: &mut Ui| { system.draw(ui, &store, &query, Some("machines")); };
    ui.frame(&frame, &mut build).unwrap();
    let add = testing::find(&ui, Role::Button, "Add to sync").unwrap();
    press(&mut ui, add, &mut build);
    ui.frame(&frame, &mut build).unwrap();
    let confirm = testing::find(&ui, Role::Button, "Add").unwrap();
    press(&mut ui, confirm, &mut build);
    assert_eq!(system.machines.take_mesh_change(), Some(("fixture-build".into(), true)));
}

#[test]
fn vault_return_shows_result_and_dismisses_only_callback_query() {
    use super::{Route, Store, System};
    use pxui::{FrameIn, Role, Ui, testing};
    let mut system = System::default();
    system.settings.panes = crate::settings::panes_fixture();
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    let mut query = crate::SystemQuery { oauth_login: Some("fixture-login".into()), ..Default::default() };
    assert!(system.settings.panes.begin_connection_return("fixture-login"));
    assert!(!system.settings.panes.begin_connection_return("fixture-login"));
    system.settings.panes.finish_connection_return("unrelated", crate::settings::ConnectState::Connected);
    ui.frame(&frame, &mut |ui| { system.draw(ui, &store, &query, Some("vault")); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Checking sign-in").is_some());
    system.settings.panes.finish_connection_return("fixture-login", crate::settings::ConnectState::Connected);
    ui.frame(&frame, &mut |ui| { system.draw(ui, &store, &query, Some("vault")); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Connection signed in").is_some());
    query.callback = Some("denied".into());
    query.range = Some("week".into());
    ui.frame(&frame, &mut |ui| { system.draw(ui, &store, &query, Some("vault")); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "The server declined sign-in.").is_some());
    let done = testing::find(&ui, Role::Button, "Done").unwrap();
    let mut next = None;
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event::pointer(kind, 0, f64::from(done.x + done.w / 2.0), f64::from(done.y + done.h / 2.0));
        ui.frame(&FrameIn::new(900.0, 900.0).events(&[event]), &mut |ui| {
            next = system.draw(ui, &store, &query, Some("vault")).or(next.take());
        }).unwrap();
    }
    assert_eq!(next, Some(Route::System { query: crate::SystemQuery { range: Some("week".into()), ..Default::default() }, anchor: Some("vault".into()) }));
}

#[test]
fn settings_links_reveal_the_heading_after_late_sections_arrive() {
    use super::{Store, System};
    use pxui::{FrameIn, Role, Ui, testing};

    let store = Store::default();
    let mut system = System::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(560.0, 220.0);
    let render = |system: &mut System, ui: &mut Ui, anchor| {
        let crate::Route::System { query, anchor } = crate::parse(anchor).unwrap() else { panic!("System link") };
        // The first frame places the group, the second scrolls to it, the third shows it.
        for _ in 0..3 { ui.frame(&frame, &mut |ui| { system.draw(ui, &store, &query, anchor.as_deref()); }).unwrap(); }
    };
    let visible = |ui: &Ui, title| {
        let viewport = ui.a11y_nodes().iter().find(|node| node.is_role(Role::ScrollArea)).expect("Settings scroll view").rect;
        let heading = testing::find(ui, Role::Heading, title).expect("section heading");
        assert!(heading.h > 0.0 && heading.y >= viewport.y && heading.y + heading.h <= viewport.y + viewport.h,
            "heading {title} at {heading:?}, viewport is {viewport:?}");
    };
    render(&mut system, &mut ui, "/system#sharing");
    system.settings = crate::settings::settings_fixture();
    system.settings.close_fixture();
    render(&mut system, &mut ui, "/system#sharing");
    visible(&ui, "Network");
    system.settings.shared_agents = Some(Ok(crate::settings::shared_agents_fixture()));
    system.settings.panes = crate::settings::panes_fixture();
    render(&mut system, &mut ui, "/system#sharing");
    visible(&ui, "Network");
    for (link, title) in [("/settings/notifications", "Notifications"), ("/system#agents", "New chats")] {
        render(&mut system, &mut ui, link);
        visible(&ui, title);
    }
}

#[test]
fn usage_and_limits_fail_and_retry_independently() {
    use super::{Store, System, UsagePart};
    use crate::SystemQuery;
    use app_core::client::{Error, ErrorKind};
    use pxui::{testing, FrameIn, Role, Ui};

    let error = || Error { kind: ErrorKind::Status(503), trace: Some("fixture-usage-trace".into()) };
    let mut system = System::default();
    let (usage, _) = usage_fixture();
    system.load_usage(Ok(usage));
    system.load_limits(Err(error()));
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(1200.0, 800.0);
    for (title, role, content, part) in [
        ("Couldn't load limits: HTTP 503", Role::Label, "5K", UsagePart::Limits),
        ("Couldn't load usage: HTTP 503", Role::Heading, "Limits", UsagePart::Tokens),
    ] {
        if part == UsagePart::Tokens {
            system.load_usage(Err(error()));
            system.load_limits(Ok(usage_fixture().1));
        }
        let mut build = |ui: &mut Ui| { system.draw(ui, &store, &SystemQuery::default(), None); };
        ui.frame(&frame, &mut build).unwrap();
        assert!(testing::find(&ui, Role::Label, title).is_some());
        assert!(testing::find(&ui, role, content).is_some());
        let retry = testing::find(&ui, Role::Button, "Retry").unwrap();
        press(&mut ui, retry, &mut build);
        assert_eq!(system.take_usage_retry(), Some(part));
    }

}

#[test]
fn machine_detail_failure_shows_cause_and_trace_and_retries() {
    use super::{MachineAction, Store, System};
    use app_core::client::{Error, ErrorKind};
    use pxui::{testing, FrameIn, Role, Ui};

    let mut rows = machines_fixture();
    let machine = rows.iter_mut().find(|row| row.gateway.id.as_ref() == "fixture-build").unwrap();
    machine.detail.as_mut().unwrap().failure = Some(Error { kind: ErrorKind::Status(503), trace: Some("fixture-machine-trace".into()) });
    let mut system = System::default();
    system.machines.replace(rows);
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut build = |ui: &mut Ui| { system.draw_machine(ui, &store, "fixture-build"); };
    ui.frame(&FrameIn::new(1200.0, 800.0), &mut build).unwrap();
    assert!(testing::find(&ui, Role::Label, "Couldn't read details: HTTP 503").is_some());
    assert!(testing::find(&ui, Role::Label, "Trace fixture-machine-trace").is_some());
    let retry = testing::find(&ui, Role::Button, "Retry").unwrap();
    press(&mut ui, retry, &mut build);
    assert!(matches!(system.machines.take_action(), Some(MachineAction::ReadDetails(node)) if &*node == "fixture-build"));
}
