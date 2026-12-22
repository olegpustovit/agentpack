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
                summary: None,
                context_size: Some("1,200 tokens".into()),
                harness: Some("Codex".into()),
                harness_reason: Some("Forced for this thread".into()),
                ..Context::default()
            }),
            rev: 1,
            ..Thread::default()
        }],
    );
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
