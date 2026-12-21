use super::*;

pub fn settings_fixture() -> Settings {
    let target = AgentTarget {
        harness: "grok".into(),
        node: None,
    };
    Settings {
        account: Some("owner@example.test".into()),
        agents: Some(vec![Agent {
            harness: target.harness.clone(),
            name: "Grok".into(),
            node: None,
            signed_in: false,
            methods: vec![("grok.com".into(), "Sign in with Grok".into())],
            sign_out: true,
        }]),
        notifications: Some(Notifications {
            kind: NotificationKind::Local,
            enabled: true,
            can_test: true,
        }),
        network: Some(Network {
            can_manage: true,
            sharing: true,
            public: Some(Public {
                enabled: false,
                pinned: false,
                origin: None,
                candidate: Some("https://agentpack.example.test".into()),
                catch_all: false,
                verified: None,
            }),
        }),
        login: Some(Login {
            target,
            id: "fixture-login".into(),
            state: LoginState::Waiting,
            url: "https://login.example.test".into(),
            code: "FIXTURE-123".into(),
            input: LoginInput::Code,
        }),
        ..Settings::default()
    }
}

#[cfg(test)]
#[test]
fn settings_only_offers_public_enable_for_the_checked_address() {
    use pxui::ui::Role;
    use pxui::{testing, FrameIn};

    let mut settings = settings_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 620.0);
    ui.frame(&frame, &mut |ui| settings.draw(ui)).unwrap();
    assert!(testing::find(&ui, Role::Button, "Check address").is_some());
    assert!(testing::find(&ui, Role::Button, "Enable access").is_none());
    assert!(testing::find(&ui, Role::Button, "Open sign-in page").is_some());
    assert!(testing::find(&ui, Role::Label, "owner@example.test").is_some());

    let public = settings.network.as_mut().unwrap().public.as_mut().unwrap();
    let origin = public.candidate.clone().unwrap();
    public.verified = Some((origin.clone(), origin));
    ui.frame(&frame, &mut |ui| settings.draw(ui)).unwrap();
    assert!(testing::find(&ui, Role::Button, "Enable access").is_some());

    settings
        .network
        .as_mut()
        .unwrap()
        .public
        .as_mut()
        .unwrap()
        .candidate = Some("https://another.example.test".into());
    ui.frame(&frame, &mut |ui| settings.draw(ui)).unwrap();
    assert!(testing::find(&ui, Role::Button, "Check address").is_some());
    assert!(testing::find(&ui, Role::Button, "Enable access").is_none());
}
