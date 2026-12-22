use super::{AgentLimit, Hour, Machine, Period, UsageReport, Window};

pub fn machines_fixture() -> Vec<Machine> {
    app_core::fixtures::store()
        .gateways
        .into_iter()
        .take(2)
        .map(|gateway| {
            let behind =
                (gateway.id.as_ref() == "fixture-build").then(|| "2 batches behind".into());
            Machine {
                can_change_mesh: behind.is_some(),
                gateway,
                behind,
                needs_update: false,
                schema_mismatch: None,
                removed: false,
                details: vec![("Version".into(), "0.15.0".into())],
                maintenance: super::Maintenance {
                    can_manage: true,
                    update: Some(app_core::readers::machines::UpdateStatus {
                        state: "idle".into(),
                        ..Default::default()
                    }),
                    worktrees: Some(app_core::readers::machines::Worktrees {
                        git: true,
                        worktrees: vec![app_core::readers::machines::Worktree {
                            path: "/tmp/worktrees/review".into(),
                            branch: "review".into(),
                            main: "/tmp/project".into(),
                            dirty: 1,
                            size: 2 << 20,
                            ..Default::default()
                        }],
                    }),
                    settings: Some(app_core::readers::machines::WorktreeSettings {
                        folder: "/tmp/worktrees".into(),
                        clean_after: "7d".into(),
                    }),
                },
            }
        })
        .collect()
}

pub fn usage_fixture() -> UsageReport {
    let hours = [
        Hour {
            start: 0,
            agent: "Codex",
            output_tokens: 1200,
            cost_micros: 300_000,
        },
        Hour {
            start: 7200,
            agent: "Claude Code",
            output_tokens: 400,
            cost_micros: -1,
        },
        Hour {
            start: 14_400,
            agent: "Codex",
            output_tokens: 800,
            cost_micros: 200_000,
        },
        Hour {
            start: 86_400,
            agent: "Claude Code",
            output_tokens: 2100,
            cost_micros: -1,
        },
        Hour {
            start: 259_200,
            agent: "Codex",
            output_tokens: 650,
            cost_micros: 100_000,
        },
        Hour {
            start: 1_209_600,
            agent: "Codex",
            output_tokens: 1700,
            cost_micros: 400_000,
        },
    ];
    let make = |step, labels: &[&str]| {
        let starts: Vec<_> = (0..labels.len() as i64).map(|index| step * index).collect();
        Period::prepare(
            Window {
                starts: &starts,
                labels,
                end: step * labels.len() as i64,
            },
            &hours,
        )
    };
    UsageReport {
        day: make(
            3600,
            &["00:00", "01:00", "02:00", "03:00", "04:00", "05:00"],
        ),
        week: make(
            86_400,
            &[
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday",
            ],
        ),
        month: make(604_800, &["Week 1", "Week 2", "Week 3", "Week 4", "Week 5"]),
        limits: vec![AgentLimit {
            agent: "Codex".into(),
            window: "5 hours".into(),
            usage: "30%".into(),
            reset: "18:30".into(),
        }],
    }
}

#[cfg(test)]
#[test]
fn usage_route_shows_fixture_totals_limits_and_hover() {
    use crate::{AppUi, Route, SystemQuery};
    use app_core::store::Store;
    use pxui::ui::Role;
    use pxui::{Event, FrameIn, Ui, testing};

    let mut app = AppUi::new(Route::System {
        query: SystemQuery::default(),
        anchor: None,
    });
    app.shell_mut().system.set_usage(usage_fixture());
    let store = Store::default();
    let mut frame = |ui: &mut Ui| {
        app.frame(ui, &store);
    };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(1200.0, 800.0), &mut frame).unwrap();
    assert!(
        testing::find(&ui, Role::Label, "5,150").is_some(),
        "{:?}",
        ui.a11y_nodes()
            .iter()
            .map(|node| (ui.a11y_name_of(node), node.rect))
            .collect::<Vec<_>>()
    );
    assert!(testing::find(&ui, Role::Label, "Limits").is_some());
    assert!(testing::find(&ui, Role::Label, "$0.60 reported").is_some());
    let chart = testing::find(&ui, Role::Slider, "Output tokens over time").unwrap();
    let move_to_tuesday = Event::pointer(
        Event::POINTER_MOVED,
        0,
        f64::from(chart.x + chart.w / 6.0),
        f64::from(chart.y + 8.0),
    );
    ui.frame(
        &FrameIn::new(1200.0, 800.0).events(&[move_to_tuesday]),
        &mut frame,
    )
    .unwrap();
    assert!(
        testing::find(&ui, Role::Label, "Tuesday · 2,100 output tokens").is_some(),
        "chart: {chart:?}, labels: {:?}",
        ui.a11y_nodes()
            .iter()
            .map(|node| (ui.a11y_name_of(node), node.rect))
            .collect::<Vec<_>>()
    );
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
        ui.frame(&frame, &mut |ui| { system.draw(ui, &store, &query, anchor.as_deref()); }).unwrap();
    };
    let visible = |ui: &Ui, title| {
        let viewport = ui.a11y_nodes().iter().find(|node| node.is_role(Role::ScrollArea)).expect("Settings scroll view").rect;
        let heading = testing::find(ui, Role::Label, title).expect("section heading");
        assert!(heading.h > 0.0 && heading.y >= viewport.y && heading.y + heading.h <= viewport.y + viewport.h,
            "heading {title} at {heading:?}, viewport is {viewport:?}");
    };
    render(&mut system, &mut ui, "/system#sharing");
    assert!(testing::find(&ui, Role::Label, "Network").is_none());
    system.settings = crate::settings::settings_fixture();
    render(&mut system, &mut ui, "/system#sharing");
    visible(&ui, "Network");
    system.settings.agents = Some((0..20).map(|id| crate::settings::Agent {
        harness: format!("fixture-{id}").into(), name: "Fixture agent".into(), node: None,
        signed_in: false, check_required: false, methods: Vec::new(), sign_out: false,
    }).collect());
    render(&mut system, &mut ui, "/system#sharing");
    visible(&ui, "Network");
    for (link, title) in [("/settings/notifications", "Notifications"), ("/system#agents", "New chats")] {
        render(&mut system, &mut ui, link);
        visible(&ui, title);
    }
}
