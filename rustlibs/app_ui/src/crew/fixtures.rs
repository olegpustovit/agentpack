use super::*;

pub fn crew_fixture() -> Crew {
    let mut crew = Crew::default();
    crew.replace(
        vec![Agent {
            id: "fixture-agent".into(),
            rev: 2,
            name: "Dana".into(),
            seed: 1,
            job: "Review build results".into(),
            instructions: "Read the latest checks".into(),
            builds: Builds::Ask,
            model: "fixture-model".into(),
            workspace: Some(Target {
                machine: "fixture-desk".into(),
                directory: "/tmp/crew-fixture".into(),
            }),
            ..Agent::default()
        }],
        vec![Thread {
            id: "fixture-thread".into(),
            title: "Build review".into(),
            members: vec!["fixture-agent".into()],
            needs_you: true,
            working: false,
            builds: vec![dispatch::build_origin(
                "session-fixture-00".into(),
                None,
                "Build review",
            )],
            updated_at: "2026-12-01T10:00:00Z".into(),
            context: Some(Context {
                key: "fixture-agent".into(),
                instructions: Some("Read the latest checks".into()),
                summary: Some("Review the previous run.".into()),
                detail: app_core::readers::system_panes::ReceiptDetail {
                    instructions_tokens: Some(5),
                    memories_tokens: Some(6),
                    memories: Some(vec![app_core::readers::system_panes::ReceiptMemory::Fact {
                        id: "fixture-memory".into(),
                        scope: Some("thread".into()),
                        text: Some("Use the fixture checkout".into()),
                    }]),
                    summary_tokens: Some(6),
                    covered_posts: Some(2),
                    posts_count: Some(4),
                    posts_tokens: Some(200),
                    results: Some(vec![app_core::readers::system_panes::ReceiptResult {
                        name: Some("Smoke tests".into()),
                        tokens: None,
                        bytes: Some(24),
                    }]),
                    ..Default::default()
                },
                facts: vec![ReceiptFact {
                    recorded_id: "fixture-memory".into(), live_id: "current-memory".into(),
                    text: "Use the fixture checkout".into(), scope: "thread".into(),
                }],
                context_size: Some("1,200 tokens".into()),
                harness: Some("Codex".into()),
                harness_reason: Some("Forced for this thread".into()),
                turn_session: Some("fixture-turn".into()),
                source_node: Some("fixture-desk".into()),
                ..Context::default()
            }),
            rev: 1,
            ..Thread::default()
        }],
    );
    crew.connections = Some(Ok(vec![Connection {
        id: "fixture-mcp".into(), label: "Build metadata".into(), kind: "header".into(),
        server: Some("https://mcp.example.invalid/tools".into()), status: "connected".into(),
        names: None, plugins: None,
    }]));
    crew.wakes = Some(vec![Wake {
        id: "fixture-wake".into(),
        name: "Review completed builds".into(),
        agent_id: "fixture-agent".into(),
        thread_id: "fixture-thread".into(),
        kind: "build_finished".into(),
        enabled: true,
        rev: 2,
        ..Wake::default()
    }]);
    crew
}

#[test]
fn crew_editor_draws_packages_and_versioned_wake_actions() {
    use pxui::{FrameIn, Role, testing};
    let mut crew = crew_fixture();
    let store = Store::default();
    let route = Route::CrewEdit {
        id: "fixture-agent".into(),
    };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut draw = |ui: &mut Ui| {
        crew.draw(ui, &store, &route);
    };
    ui.frame(&FrameIn::new(740.0, 960.0), &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Button, "Packages").is_some());
    assert!(testing::find(&ui, Role::Label, "Review completed builds").is_some());
    let button = testing::find(&ui, Role::Button, "Delete wake…").unwrap();
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event::pointer(
            kind,
            0,
            f64::from(button.x + button.w / 2.0),
            f64::from(button.y + button.h / 2.0),
        );
        ui.frame(&FrameIn::new(740.0, 960.0).events(&[event]), &mut draw)
            .unwrap();
    }
    assert!(crew.take_action().is_none());
    assert!(crew.confirmation().is_some());
    crew.confirm(true);
    assert!(
        matches!(crew.take_action(), Some(Action::DeleteWake(id, 2)) if id.as_ref() == "fixture-wake")
    );
}

#[test]
fn crew_faces_only_request_motion_for_working_agents() {
    let crew = crew_fixture();
    for (working, reduced, animated) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        for time in [1.0, 1.01, 1.02] {
            ui.frame(
                &pxui::FrameIn::new(120.0, 80.0)
                    .time(time)
                    .reduced_motion(reduced),
                &mut |ui| face(ui, &crew.agents, "fixture-agent", working),
            )
            .unwrap();
        }
        assert_eq!(ui.repaint_at().is_some(), animated);
    }
}

#[cfg(test)]
#[test]
fn crew_owner_sees_agents_and_a_thread_while_guest_opens_build() {
    use crate::{AppUi, SessionQuery};
    use app_core::store::Store;
    use pxui::ui::Role;
    use pxui::{FrameIn, testing};

    let store = Store::default();
    let mut app = AppUi::new(Route::Agents);
    app.shell_mut().crew = crew_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(1200.0, 800.0);
    ui.frame(&frame, &mut |ui| {
        app.frame(ui, &store);
    })
    .unwrap();
    assert!(testing::find(&ui, Role::Radio, "Agents").is_some());
    assert!(testing::find(&ui, Role::Button, "Build review").is_some());
    app.shell_mut().navigate(Route::Thread {
        id: "fixture-thread".into(),
        context: Some("fixture-agent".into()),
    });
    ui.frame(&frame, &mut |ui| {
        app.frame(ui, &store);
    })
    .unwrap();
    assert!(testing::find(&ui, Role::Label, "1,200 tokens").is_some());
    assert!(testing::find(&ui, Role::Label, "Forced for this thread").is_some());
    let target = testing::find(&ui, Role::Button, "Dana").unwrap();
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event::pointer(
            kind,
            0,
            f64::from(target.x + target.w / 2.0),
            f64::from(target.y + target.h / 2.0),
        );
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&[event]), &mut |ui| {
            app.frame(ui, &store);
        })
        .unwrap();
    }
    assert_eq!(
        app.shell().crew.recipient("fixture-thread"),
        Some("fixture-agent")
    );
    assert_eq!(app.shell().crew.recipient("other-thread"), None);

    app.shell_mut().crew.unavailable();
    ui.frame(&frame, &mut |ui| {
        app.frame(ui, &store);
    })
    .unwrap();
    assert!(testing::find(&ui, Role::Radio, "Agents").is_none());
    assert!(testing::find(&ui, Role::Button, "Build review").is_none());
    assert_eq!(
        app.shell_mut().route,
        Route::Sessions {
            filters: SessionQuery::default()
        }
    );
}

#[cfg(test)]
#[test]
fn crew_editor_allows_only_new_agents_to_omit_a_name() {
    let mut draft = Draft {
        job: "Review builds".into(),
        builds_max: "1".into(),
        ..Draft::default()
    };
    assert!(draft.valid());
    draft.id = Some("fixture-agent".into());
    assert!(!draft.valid());
    draft.name = "Dana".into();
    assert!(draft.valid());
    draft.job.clear();
    assert!(!draft.valid());
}

#[test]
fn agents_root_opens_attention_first_on_desktop_and_keeps_the_phone_list() {
    let mut shell = crate::shell::Shell::new(crate::parse("/").unwrap());
    let store = Store::default();
    shell.crew = crew_fixture();
    shell.crew.threads.push(Thread {
        id: "newest".into(), updated_at: "2026-12-02T10:00:00Z".into(),
        ..Thread::default()
    });
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.frame(&pxui::FrameIn::new(390.0, 800.0), &mut |ui| { shell.frame(ui, &store); }).unwrap();
    assert_eq!(shell.route, Route::Agents);
    let desktop = pxui::FrameIn::new(1200.0, 800.0);
    ui.frame(&desktop, &mut |ui| { shell.frame(ui, &store); }).unwrap();
    assert_eq!(shell.route, Route::Thread { id: "fixture-thread".into(), context: None });
    shell.crew.threads[0].needs_you = false;
    shell.navigate(Route::Agents);
    ui.frame(&desktop, &mut |ui| { shell.frame(ui, &store); }).unwrap();
    assert_eq!(shell.route, Route::Thread { id: "newest".into(), context: None });
    shell.crew.threads.clear();
    shell.navigate(Route::Agents);
    ui.frame(&desktop, &mut |ui| { shell.frame(ui, &store); }).unwrap();
    assert_eq!(shell.route, Route::NewThread { with: None });
}

#[test]
fn crew_new_thread_keeps_the_first_member_and_allows_adding_others() {
    use pxui::{FrameIn, Role, testing};
    let mut crew = crew_fixture();
    crew.agents.push(Agent {
        id: "second".into(),
        rev: 1,
        name: "Moss".into(),
        seed: 2,
        job: "Run the tests".into(),
        instructions: "".into(),
        builds: Builds::Ask,
        ..Agent::default()
    });
    let route = Route::NewThread {
        with: Some("second".into()),
    };
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut draw = |ui: &mut Ui| {
        crew.draw(ui, &store, &route);
    };
    ui.frame(&FrameIn::new(480.0, 620.0), &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Label, "First reply from Moss").is_some());
    let dana = testing::find(&ui, Role::Button, "Dana").unwrap();
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event::pointer(
            kind,
            0,
            f64::from(dana.x + dana.w / 2.0),
            f64::from(dana.y + dana.h / 2.0),
        );
        ui.frame(&FrameIn::new(480.0, 620.0).events(&[event]), &mut draw)
            .unwrap();
    }
    assert_eq!(
        crew.new_members(Some("second")),
        [Box::from("second"), Box::from("fixture-agent")]
    );
}

#[test]
fn crew_thread_opens_a_source_outside_the_list_and_restores_a_rejected_delete() {
    use pxui::{Event, FrameIn, Role, testing};

    let mut crew = crew_fixture();
    let store = Store::default();
    let route = Route::Thread { id: "fixture-thread".into(), context: Some("fixture-agent".into()) };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut next = None;
    for (name, time) in [("Open source chat", 1.0), ("Delete thread…", 2.0)] {
        ui.frame(&FrameIn::new(740.0, 960.0).time(time), &mut |ui| { crew.draw(ui, &store, &route); }).unwrap();
        let button = testing::find(&ui, Role::Button, name).unwrap();
        for (index, kind) in [Event::POINTER_PRESSED, Event::POINTER_RELEASED].into_iter().enumerate() {
            let events = [Event::pointer(kind, 0, f64::from(button.x + button.w / 2.0), f64::from(button.y + button.h / 2.0))];
            ui.frame(&FrameIn::new(740.0, 960.0).time(time + 0.01 * (index + 1) as f64).events(&events), &mut |ui| {
                next = crew.draw(ui, &store, &route).or(next.take());
            }).unwrap();
        }
    }
    assert!(matches!(next, Some(Route::Session { machine, id, .. }) if &*machine == "fixture-desk" && &*id == "fixture-turn"));
    assert!(crew.take_action().is_none());
    assert_eq!(crew.confirmation().unwrap().0, "Delete this thread?");
    crew.confirm(true);
    let Some(Action::DeleteThread(id)) = crew.take_action() else { panic!("expected a confirmed deletion") };
    assert!(crew.begin_delete_thread(&id));
    assert!(crew.threads.is_empty());
    crew.replace(Vec::new(), crew_fixture().threads);
    assert!(crew.threads.is_empty());
    crew.finish_delete_thread(&id, Err(&app_core::client::ErrorKind::Unreachable.into()));
    ui.frame(&FrameIn::new(740.0, 960.0).time(3.0), &mut |ui| { crew.draw(ui, &store, &route); }).unwrap();
    let button = testing::find(&ui, Role::Button, "Check thread deletion").unwrap();
    click_thread_menu_item(&mut ui, &FrameIn::new(740.0, 960.0).time(3.1), button, &mut |ui| {
        crew.draw(ui, &store, &route);
    });
    assert!(matches!(crew.take_action(), Some(Action::CheckThreadDeletion(checked)) if checked == id));
    assert!(crew.begin_delete_thread(&id));
    crew.finish_delete_thread(&id, Ok(()));
    assert!(crew.threads.is_empty());
}

#[test]
fn crew_editor_runs_wakes_and_rolls_back_mcp_access() {
    use pxui::{A11yStates, Event, FrameIn, Role, testing};

    let mut crew = crew_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let click = |ui: &mut Ui, role, name, draw: &mut dyn FnMut(&mut Ui)| {
        ui.frame(&FrameIn::new(740.0, 960.0), draw).unwrap();
        let at = testing::find(ui, role, name).unwrap();
        let x = if role == Role::Toggle { at.x + at.w - 24.0 } else { at.x + at.w / 2.0 };
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            let events = [Event::pointer(kind, 0, f64::from(x), f64::from(at.y + at.h / 2.0))];
            ui.frame(&FrameIn::new(740.0, 960.0).events(&events), draw).unwrap();
        }
    };
    click(&mut ui, Role::Button, "Run now", &mut |ui| crew.draw_wakes(ui, "fixture-agent"));
    let Some(Action::RunWake(run)) = crew.take_action() else { panic!("expected a manual wake") };
    assert_eq!(&*run.id, "fixture-wake");
    ui.frame(&FrameIn::new(740.0, 960.0), &mut |ui| crew.draw_wakes(ui, "fixture-agent")).unwrap();
    assert!(testing::find(&ui, Role::Label, "Running trigger").is_some());
    crew.finish_wake_run(run, true);
    click(&mut ui, Role::Button, "Retry run", &mut |ui| crew.draw_wakes(ui, "fixture-agent"));
    assert!(matches!(crew.take_action(), Some(Action::RunWake(run)) if &*run.id == "fixture-wake"));

    click(&mut ui, Role::Toggle, "Build metadata", &mut |ui| { crew.draw_connections(ui, "fixture-agent"); });
    assert!(matches!(crew.take_action(), Some(Action::ChangeConnectors { agent, rev: 2, ids })
        if &*agent == "fixture-agent" && ids.as_slice() == [Box::<str>::from("fixture-mcp")]));
    let checked = |ui: &Ui| ui.a11y_nodes().iter().any(|node| node.is_role(Role::Toggle)
        && ui.a11y_name_of(node) == "Build metadata" && node.states & A11yStates::CHECKED.bits() != 0);
    ui.frame(&FrameIn::new(740.0, 960.0), &mut |ui| { crew.draw_connections(ui, "fixture-agent"); }).unwrap();
    assert!(checked(&ui));
    crew.finish_connectors();
    ui.frame(&FrameIn::new(740.0, 960.0), &mut |ui| { crew.draw_connections(ui, "fixture-agent"); }).unwrap();
    assert!(!checked(&ui));
}

#[test]
fn crew_working_line_uses_the_reported_agent_and_survives_refresh() {
    use pxui::{FrameIn, Role, testing};

    let mut crew = crew_fixture();
    crew.agents.push(Agent { id: "second".into(), name: "Moss".into(), ..Agent::default() });
    crew.threads[0].members.push("second".into());
    crew.threads[0].working = true;
    crew.threads[0].working_agent = "second".into();
    crew.threads[0].needs_you = false;
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let store = Store::default();
    for time in [1.0, 3.0] {
        ui.frame(&FrameIn::new(740.0, 960.0).time(time), &mut |ui| {
            crew.draw_thread(ui, &store, "fixture-thread", None);
        }).unwrap();
    }
    assert!(testing::find(&ui, Role::Label, "Moss").is_some());
    assert!(testing::find(&ui, Role::Label, "Thinking").is_some());
    assert_eq!(crew.threads[0].working_since, Some(1.0));
    let mut refreshed = crew_fixture().threads;
    refreshed[0].working = true;
    refreshed[0].working_agent = "second".into();
    refreshed[0].needs_you = false;
    crew.replace(Vec::new(), refreshed);
    assert_eq!(crew.threads[0].working_since, Some(1.0));
    crew.threads[0].working = false;
    ui.frame(&FrameIn::new(740.0, 960.0).time(4.0), &mut |ui| {
        crew.draw_thread(ui, &store, "fixture-thread", None);
    }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Thinking").is_none());
}

#[test]
fn crew_harness_failure_exposes_trace_and_retries_the_requested_choice() {
    use app_core::client::ErrorKind;
    use pxui::{Event, FrameIn, Role, testing};

    let mut crew = crew_fixture();
    crew.harness_failed("fixture-thread".into(), "claude", Error {
        kind: ErrorKind::Status(409), trace: Some("fixture-trace".into()),
    });
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let store = Store::default();
    ui.frame(&FrameIn::new(740.0, 960.0), &mut |ui| { crew.draw_thread(ui, &store, "fixture-thread", None); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Copy trace").is_some());
    let retry = testing::find(&ui, Role::Button, "Retry coding agent change").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event::pointer(kind, 0, f64::from(retry.x + retry.w / 2.0), f64::from(retry.y + retry.h / 2.0))];
        ui.frame(&FrameIn::new(740.0, 960.0).events(&event), &mut |ui| { crew.draw_thread(ui, &store, "fixture-thread", None); }).unwrap();
    }
    assert!(matches!(crew.take_action(), Some(Action::ThreadHarness { harness: "claude", rev: 1, .. })));
    crew.harness_failed("fixture-thread".into(), "claude", ErrorKind::NeedsUpdate.into());
    ui.frame(&FrameIn::new(740.0, 960.0), &mut |ui| { crew.draw_thread(ui, &store, "fixture-thread", None); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry coding agent change").is_none());
}

#[test]
fn crew_offline_thread_keeps_context_and_disables_live_controls() {
    use pxui::{FrameIn, Role, testing};

    let mut crew = crew_fixture();
    crew.thread_read_failed("fixture-thread".into(), "This thread’s machine is offline");
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let store = Store::default();
    let frame = FrameIn::new(740.0, 960.0);
    ui.frame(&frame, &mut |ui| { crew.draw_thread(ui, &store, "fixture-thread", Some("fixture-agent")); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Open source chat").is_some());
    assert!(testing::find(&ui, Role::Button, "Delete thread…").is_none());
    assert!(testing::find(&ui, Role::Button, "Retry connection").is_some());
    assert!(testing::find(&ui, Role::Label, "This thread’s machine is offline").is_some());
    crew.thread_read_ready("fixture-thread");
    ui.frame(&frame, &mut |ui| { crew.draw_thread(ui, &store, "fixture-thread", None); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Delete thread…").is_some());
}

#[test]
fn crew_thread_menu_opens_member_settings_and_inspector_shows_the_receipt() {
    use pxui::{FrameIn, Role, testing};

    let mut crew = crew_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(740.0, 960.0);
    let mut chosen = None;
    {
        let mut draw = |ui: &mut Ui| {
            chosen = crew.draw_threads(ui).or(chosen.take());
        };
        ui.frame(&frame, &mut draw).unwrap();
        let more = testing::find(&ui, Role::Button, "More").unwrap();
        click_thread_menu_item(&mut ui, &frame, more, &mut draw);
        assert!(testing::find(&ui, Role::MenuItem, "Delete thread…").is_some());
        assert!(testing::find(&ui, Role::MenuItem, "Copy link").is_some());
        let settings = testing::find(&ui, Role::MenuItem, "Agent settings…").unwrap();
        click_thread_menu_item(&mut ui, &frame, settings, &mut draw);
    }
    assert!(matches!(chosen, Some(Route::CrewEdit { id }) if id.as_ref() == "fixture-agent"));

    let replacement = Thread { id: "fixture-thread".into(), ..Thread::default() };
    let agents = std::mem::take(&mut crew.agents);
    crew.replace(agents, vec![replacement]);
    let store = Store::default();
    ui.frame(&frame, &mut |ui| {
        crew.draw_thread(ui, &store, "fixture-thread", Some("fixture-agent"));
    }).unwrap();
    for label in ["Instructions", "Use the fixture checkout", "Summary", "4 posts", "Build results", "Smoke tests"] {
        assert!(testing::find(&ui, Role::Label, label).is_some(), "missing {label}");
    }
}

#[cfg(test)]
fn click_thread_menu_item(
    ui: &mut Ui,
    frame: &pxui::FrameIn<'_>,
    rect: pxui::geom::Rect,
    draw: &mut dyn FnMut(&mut Ui),
) {
    let x = f64::from(rect.x + rect.w / 2.0);
    let y = f64::from(rect.y + rect.h / 2.0);
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = [pxui::Event::pointer(kind, 0, x, y)];
        ui.frame(&frame.events(&event), draw).unwrap();
    }
    ui.frame(frame, draw).unwrap();
}

#[test]
fn crew_saved_roster_opens_a_profile_before_editing() {
    use pxui::{FrameIn, Role, testing};
    let mut crew = crew_fixture();
    let store = Store::default();
    let mut route = crate::parse("/agents/crew?saved=fixture-agent").unwrap();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let draw = |ui: &mut Ui, events: &[pxui::Event], crew: &mut Crew, route: &mut Route| {
        ui.frame(&FrameIn::new(740.0, 960.0).events(events), &mut |ui| {
            if let Some(next) = crew.draw(ui, &store, route) {
                *route = next;
            }
        }).unwrap();
    };
    for (label, expected) in [("Dana", "/agents/crew/fixture-agent"), ("Edit", "/agents/crew/fixture-agent?edit=1")] {
        draw(&mut ui, &[], &mut crew, &mut route);
        if label == "Dana" {
            assert!(ui.a11y_nodes().iter().any(|node| ui.a11y_name_of(node) == "Dana"
                && node.states & pxui::A11yStates::SELECTED.bits() != 0));
        } else {
            assert!(testing::find(&ui, Role::Button, "Save").is_none());
            assert!(testing::find(&ui, Role::Button, "Packages").is_some());
        }
        let control = testing::find(&ui, Role::Button, label).unwrap();
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            draw(&mut ui, &[pxui::Event::pointer(kind, 0, f64::from(control.x + control.w / 2.0),
                f64::from(control.y + control.h / 2.0))], &mut crew, &mut route);
        }
        assert_eq!(route, crate::parse(expected).unwrap());
    }
}

#[test]
fn crew_search_matches_names_titles_and_latest_words_and_receipt_targets_the_live_fact() {
    use pxui::{FrameIn, Role, testing};
    let mut crew = crew_fixture();
    crew.threads[0].last_message = "Compiler completed".into();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(740.0, 960.0);
    for query in ["REVIEW", "dana", "compiler", "review dana"] {
        crew.thread_search = query.into();
        crew.filter_threads();
        ui.frame(&frame, &mut |ui| { crew.draw_threads(ui); }).unwrap();
        assert!(testing::find(&ui, Role::Button, "Build review").is_some());
    }
    crew.thread_search = "absent".into();
    crew.filter_threads();
    ui.frame(&frame, &mut |ui| { crew.draw_threads(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Build review").is_none());
    assert!(testing::find(&ui, Role::Label, "No thread matches.").is_some());

    let store = Store::default();
    let mut draw = |ui: &mut Ui| { crew.draw_thread(ui, &store, "fixture-thread", Some("fixture-agent")); };
    ui.frame(&frame, &mut draw).unwrap();
    let edit = testing::find(&ui, Role::Button, "Edit").unwrap();
    click_thread_menu_item(&mut ui, &frame, edit, &mut draw);
    let input = testing::find(&ui, Role::TextField, "Memory").unwrap();
    click_thread_menu_item(&mut ui, &frame, input, &mut draw);
    let typed = [pxui::Event { text: pxui::Str::from(" revised"), ..pxui::Event::new(pxui::Event::TEXT_INPUT) }];
    ui.frame(&frame.events(&typed), &mut draw).unwrap();
    let save = testing::find(&ui, Role::Button, "Save").unwrap();
    click_thread_menu_item(&mut ui, &frame, save, &mut draw);
    assert!(matches!(crew.take_action(), Some(Action::ChangeReceiptFact(id, crate::settings::MemoryChange::Edit(text)))
        if id.as_ref() == "current-memory" && text.contains("revised")));
    crew.finish_receipt_fact("current-memory", Ok(()));
    let mut draw = |ui: &mut Ui| { crew.draw_thread(ui, &store, "fixture-thread", Some("fixture-agent")); };
    ui.frame(&frame, &mut draw).unwrap();
    let forget = testing::find(&ui, Role::Button, "Forget").unwrap();
    click_thread_menu_item(&mut ui, &frame, forget, &mut draw);
    assert!(matches!(crew.take_action(), Some(Action::ChangeReceiptFact(id, crate::settings::MemoryChange::Forget)) if id.as_ref() == "current-memory"));
    crew.finish_receipt_fact("current-memory", Err(app_core::client::ErrorKind::Unreachable.into()));
    let mut draw = |ui: &mut Ui| { crew.draw_thread(ui, &store, "fixture-thread", Some("fixture-agent")); };
    ui.frame(&frame, &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Label, "Couldn't update this fact").is_some());
}

#[test]
fn crew_working_renders_live_step_and_done_expires() {
    use pxui::{FrameIn, Role, testing};
    let mut crew = crew_fixture();
    crew.threads[0].needs_you = false;
    crew.threads[0].working = true;
    crew.threads[0].activity = Some(TurnActivity {
        id: "turn".into(), agent: "fixture-agent".into(), elapsed: Some(12.0),
        step: Some("Running tests".into()), ..TurnActivity::default()
    });
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let store = Store::default();
    let frame = FrameIn::new(740.0, 960.0);
    ui.frame(&frame.time(20.0), &mut |ui| { crew.draw_thread(ui, &store, "fixture-thread", None); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Running tests").is_some());
    assert_eq!(crew.threads[0].activity.as_ref().and_then(TurnActivity::started_at), Some(8.0));
    crew.threads[0].working = false;
    crew.threads[0].activity = Some(TurnActivity {
        id: "turn".into(), agent: "fixture-agent".into(), elapsed: Some(0.5), done: true, ..Default::default()
    });
    let mut draw = |ui: &mut Ui| { crew.draw_thread(ui, &store, "fixture-thread", None); };
    ui.frame(&frame.time(21.0), &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Label, "Dana · Done").is_some());
    ui.frame(&frame.time(23.0), &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Label, "Dana · Done").is_none());
}
