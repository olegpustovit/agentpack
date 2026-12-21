use super::*;

pub fn crew_fixture() -> Crew {
    let mut crew = Crew::default();
    crew.replace(
        vec![Agent {
            id: "fixture-agent".into(),
            rev: 2,
            name: "Dana".into(),
            job: "Review build results".into(),
            instructions: "Read the latest checks".into(),
            builds: Builds::Ask,
        }],
        vec![Thread {
            id: "fixture-thread".into(),
            title: "Build review".into(),
            members: vec!["fixture-agent".into()],
            needs_you: true,
            working: false,
            builds: vec![dispatch::build_origin("session-fixture-00".into(), None, "Build review")],
            updated_at: "2026-12-01T10:00:00Z".into(),
            context: Some(Context {
                key: "fixture-agent".into(),
                instructions: Some("Read the latest checks".into()),
                summary: None,
                context_size: Some("1,200 tokens".into()),
            }),
        }],
    );
    crew
}

#[cfg(test)]
#[test]
fn crew_owner_sees_agents_and_a_thread_while_guest_opens_build() {
    use crate::{AppUi, SessionQuery};
    use app_core::store::Store;
    use pxui::ui::Role;
    use pxui::{testing, FrameIn};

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
