use super::*;

pub fn panes_fixture() -> Panes {
    let mut panes = Panes::default();
    panes.git = Some(vec![GitIdentity {
        id: "fixture-git".into(),
        label: "Work".into(),
        name: "Fixture Owner".into(),
        email: "work@example.test".into(),
        default: true,
        github: Some(GitHub {
            login: "fixture-owner".into(),
            connected: true,
            verified_emails: vec!["work@example.test".into()],
            noreply: "fixture@noreply.example.test".into(),
            scopes: vec!["repo".into(), "read:packages".into()],
        }),
        fingerprint: Some("SHA256:fixture".into()),
        public_key: Some("ssh-ed25519 fixture-public-key".into()),
        github_ssh_aliases: vec!["github-work".into()],
    }]);
    panes.connections = Some(vec![
        Connection {
            id: "fixture-oauth".into(),
            label: "Build server".into(),
            kind: ConnectionKind::Oauth,
            status: "needs_login".into(),
            server: Some("build.example.test".into()),
            address: Some("https://build.example.test/mcp".into()),
            names: vec![],
            approvals: vec!["fixture/package".into()],
        },
        Connection {
            id: "fixture-secret".into(),
            label: "Build credentials".into(),
            kind: ConnectionKind::Env,
            status: "connected".into(),
            server: None,
            address: None,
            names: vec!["BUILD_TOKEN".into()],
            approvals: vec!["agentpack:agents".into()],
        },
    ]);
    panes.omp = Some(vec![
        OmpSetting {
            key: "git.enabled".into(),
            label: "Git integration".into(),
            group: "Interaction".into(),
            value: "Off".into(),
            inherited: Some("On".into()),
            search: "enable git integration show git branch git.enabled".into(),
            kind: "boolean".into(),
            editable_value: None,
        },
        OmpSetting {
            key: "tui.vimMode".into(),
            label: "Vim editing".into(),
            group: "Interaction".into(),
            value: "Off".into(),
            inherited: None,
            search: "vim editing tui.vimmode".into(),
            kind: "boolean".into(),
            editable_value: None,
        },
    ]);
    panes.memory = Some(vec![
        Fact {
            id: "fixture-memory".into(),
            text: "Run the focused tests".into(),
            lead: None,
            from: Some(("fixture-thread".into(), "Fixture thread".into())),
            meta: ["You · ".into(), "you said · from ".into()], line: "You · you said".into(), scope: "owner".into(), scope_id: "".into(), author: "owner".into(), supersedes: "".into(),
            pinned: true,
            state: MemoryState::Active,
        },
        Fact {
            id: "old-memory".into(),
            text: "Old fixture fact".into(),
            lead: None,
            from: None,
            meta: ["You · replaced · ".into(), "guessed".into()], line: "You · guessed".into(), scope: "owner".into(), scope_id: "".into(), author: "owner".into(), supersedes: "".into(),
            pinned: false,
            state: MemoryState::Replaced,
        },
    ]);
    panes
}

pub fn settings_fixture() -> Settings {
    let target = AgentTarget {
        harness: "grok".into(),
        node: None,
    };
    let mut settings = Settings {
        account: Some("owner@example.test".into()),
        agents: Some(vec![Agent {
            harness: target.harness.clone(),
            name: "Grok".into(),
            node: None,
            signed_in: false,
            check_required: false,
            methods: vec![("grok.com".into(), "Sign in with Grok".into())],
            sign_out: true,
        }]),
        notifications: Some(Notifications {
            status: "Local notifications are active",
            kind: NotificationKind::Local,
            enabled: true,
            can_test: true,
            local_preferences: Some([true, false]),
            system_preferences: [true, false],
            test: NotificationTest::Idle,
            changing: false,
        }),
        network: Some(Network {
            can_manage: true,
            sharing: true,
            allowed_peers: vec!["tag:agents".into(), "fixture-peer".into()],
            public: Some(PublicAccess {
                enabled: false,
                pinned: false,
                origin: None,
                candidate: Some("https://agentpack.example.test".into()),
                catch_all: false,
            }),
        }),
        login: Some(Login {
            github_identity: None,
            github_account: None,
            target,
            id: "fixture-login".into(),
            state: LoginState::Waiting,
            url: "https://login.example.test".into(),
            code: "FIXTURE-123".into(),
            input: LoginInput::Code,
            expires: Some("12:34".into()),
        }),
        ..Settings::default()
    };
    settings.defaults.loaded(Ok(app_core::readers::settings::AgentDefaults {
        agentpack_tools: true,
        replace_subagents: true,
        bypass_permissions: Some(false),
        auto_approve_helpers: Some(false),
        code_mode: Some(true),
        remote_commands: Some(true),
    }));
    settings
}

pub fn shared_agents_fixture() -> Vec<(Box<str>, SharedSignIn)> {
    vec![
        ("Claude".into(), SharedSignIn {
            harness: "claude".into(), state: SharedSignInState::Shared,
            publisher_node: Some("fixture-peer".into()), expires_at: None,
        }),
        ("Codex".into(), SharedSignIn {
            harness: "codex".into(), state: SharedSignInState::Expired,
            publisher_node: None, expires_at: Some("2026-12-22T00:15:00Z".into()),
        }),
    ]
}

#[test]
fn settings_memory_opens_the_origin_and_restores_a_failed_forget() {
    use crate::{AppUi, Route, SystemQuery};
    use app_core::{client::ErrorKind, store::Store};
    use pxui::{testing, Event, FrameIn, Role};

    let route = Route::System { query: SystemQuery::default(), anchor: Some("memory".into()) };
    let mut app = AppUi::new(route.clone());
    app.shell_mut().system.settings.panes = panes_fixture();
    app.shell_mut().system.memory_available = true;
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(1200.0, 800.0);
    ui.frame(&frame, &mut |ui| { app.frame(ui, &store); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "You · pinned · you said · from ").is_some());
    let open = testing::find(&ui, Role::Link, "Fixture thread").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event::pointer(kind, 0, f64::from(open.x + open.w / 2.0), f64::from(open.y + open.h / 2.0))];
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&event), &mut |ui| { app.frame(ui, &store); }).unwrap();
    }
    assert_eq!(app.shell().route, Route::Thread { id: "fixture-thread".into(), context: None });
    app.shell_mut().navigate(route);
    app.shell_mut().system.settings.panes.begin_memory("fixture-memory".into(), MemoryChange::Forget);
    ui.frame(&frame, &mut |ui| { app.frame(ui, &store); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Run the focused tests").is_none());
    app.shell_mut().system.settings.panes.finish_memory("fixture-memory", Err(ErrorKind::Unreachable.into()));
    ui.frame(&frame, &mut |ui| { app.frame(ui, &store); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Run the focused tests").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
}

#[test]
fn settings_connections_follow_browser_completion_and_show_scopes() {
    use app_core::client::ErrorKind;
    use pxui::{FrameIn, Role, testing};

    let mut panes = panes_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    panes.begin_connection("https://build.example.test/mcp".into(), "Build server".into());
    panes.connection_state(ConnectState::Waiting);
    ui.frame(&frame, &mut |ui| { panes.draw(ui, Pane::Connections, None); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Stop waiting").is_some());
    assert!(testing::find(&ui, Role::Label, "fixture/package").is_some());
    assert!(testing::find(&ui, Role::Button, "Revoke access").is_some());
    panes.connection_state(ConnectState::Failed(ErrorKind::Status(410).into()));
    ui.frame(&frame, &mut |ui| { panes.draw(ui, Pane::Connections, None); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Retry sign-in").is_some());
    panes.connection_state(ConnectState::Connected);
    ui.frame(&frame, &mut |ui| { panes.draw(ui, Pane::Connections, None); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Connection signed in").is_some());
}

#[test]
fn settings_vault_shows_shared_sign_ins_and_github_permissions() {
    use pxui::{FrameIn, Role, testing};

    let mut settings = Settings {
        shared_agents: Some(Ok(shared_agents_fixture())),
        panes: panes_fixture(),
        ..Default::default()
    };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    ui.frame(&frame, &mut |ui| {
        settings.draw_shared_agents(ui);
        settings.panes.draw(ui, Pane::Vault, None);
    }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Shared with enrolled machines").is_some());
    assert!(testing::find(&ui, Role::Label, "Sign-in expired").is_some());
    assert!(testing::find(&ui, Role::Label, "read:packages").is_some());
    assert!(testing::find(&ui, Role::Button, "Copy public key").is_some());
    let github = settings.panes.git.as_mut().unwrap()[0].github.as_mut().unwrap();
    github.connected = false;
    ui.frame(&frame, &mut |ui| {
        settings.panes.draw(ui, Pane::Git, None);
    }).unwrap();
    assert!(testing::find(&ui, Role::Label, "GitHub disconnected").is_some());
    assert!(testing::find(&ui, Role::Button, "Sign in to GitHub…").is_some());
    assert!(testing::find(&ui, Role::Button, "Disconnect GitHub…").is_none());
}

#[test]
fn settings_device_notification_options_follow_registration() {
    use pxui::{FrameIn, Role, testing};

    let mut settings = settings_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(ui.a11y_nodes().iter().any(|node| ui.a11y_name_of(node) == "Turn finishes"));

    settings.notifications = Some(Notifications {
        kind: NotificationKind::Push,
        enabled: true,
        can_test: false,
        status: "Registering this device",
        local_preferences: None,
        system_preferences: [true, false],
        test: NotificationTest::Idle,
        changing: false,
    });
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Registering this device").is_some());
    assert!(testing::find(&ui, Role::Button, "Send a test notification").is_none());

    let notifications = settings.notifications.as_mut().unwrap();
    notifications.status = "Push notifications are active";
    notifications.can_test = true;
    notifications.test = NotificationTest::Sent;
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Send a test notification").is_some());
    assert!(testing::find(&ui, Role::Label, "Test notification sent").is_some());
}

#[test]
fn settings_expired_login_removes_the_link_and_code() {
    use app_core::client::ErrorKind;
    use pxui::{FrameIn, Role, testing};

    let mut settings = settings_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let input = FrameIn::new(900.0, 900.0);
    ui.frame(&input, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Expires at 12:34 UTC").is_some());
    assert!(testing::find(&ui, Role::Button, "Copy code").is_some());
    settings.login_check_failed(ErrorKind::Status(410).into());
    ui.frame(&input, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Sign-in expired. Start a new attempt.").is_some());
    assert!(testing::find(&ui, Role::Button, "Open sign-in page").is_none());
    assert!(testing::find(&ui, Role::Button, "Copy code").is_none());
    assert!(testing::find(&ui, Role::Button, "Sign in with Grok").is_some());
}

#[test]
fn settings_defaults_rollback_restores_dependent_controls() {
    use app_core::client::ErrorKind;
    use app_core::readers::settings::DefaultSetting;
    use pxui::{FrameIn, Role, testing};

    let mut settings = settings_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let input = FrameIn::new(900.0, 1050.0);
    let has_remote = |ui: &Ui| ui.a11y_nodes().iter().any(|node| ui.a11y_name_of(node) == "Commands on other machines");
    ui.frame(&input, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(has_remote(&ui));
    settings.defaults.begin(DefaultSetting::Tools, false);
    ui.frame(&input, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(!has_remote(&ui));
    settings.defaults.finish(Err(ErrorKind::Unreachable.into()));
    ui.frame(&input, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(has_remote(&ui));
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
}

#[cfg(test)]
#[test]
fn older_settings_keep_account_and_supported_vault_sections() {
    use app_core::readers::settings::DefaultSetting;
    use pxui::ui::Role;
    use pxui::{FrameIn, Ui, testing};

    let mut settings = settings_fixture();
    settings.agents = None;
    settings.set_login(None);
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 620.0);
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Button, "Sign out").is_some());
    assert!(testing::find(&ui, Role::Button, "Sign in with Grok").is_none());
    settings.defaults.begin(DefaultSetting::Tools, false);
    settings.defaults.finish(Err(ErrorKind::NeedsUpdate.into()));
    ui.frame(&frame, &mut |ui| { settings.defaults.draw(ui, true, &mut None); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "New chats").is_some());
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Toggle, "Agentpack tools").is_none());
    assert!(testing::find(&ui, Role::Button, "Retry").is_none());
    settings.shared_agents = Some(Err(ErrorKind::NeedsUpdate.into()));
    ui.frame(&frame, &mut |ui| { settings.draw_shared_agents(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Agent sign-ins").is_some());
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_none());
    let mut panes = panes_fixture();
    panes.set_needs_update(Pane::Git, true);
    ui.frame(&frame, &mut |ui| { panes.draw(ui, Pane::Vault, None); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Label, "Build credentials").is_some());
    assert!(testing::find(&ui, Role::Button, "Add Git identity").is_none());
}

#[cfg(test)]
#[test]
fn settings_only_offers_public_enable_for_the_checked_address() {
    use pxui::ui::Role;
    use pxui::{testing, FrameIn};

    let mut settings = settings_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Check address").is_some());
    assert!(testing::find(&ui, Role::Button, "Enable access").is_none());
    assert!(testing::find(&ui, Role::Button, "Open sign-in page").is_some());
    assert!(testing::find(&ui, Role::Label, "owner@example.test").is_some());

    assert!(testing::find(&ui, Role::Label, "tag:agents").is_some());
    use app_core::readers::system_actions::{PublicCheck, PublicResult};
    let public = settings.network.as_ref().unwrap().public.as_ref().unwrap();
    let origin = public.candidate.clone().unwrap();
    let action = PublicAction::Check(origin.clone());
    settings.begin_public(action.clone());
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Checking HTTPS").is_some());
    assert!(testing::find(&ui, Role::Button, "Enable access").is_none());
    settings.finish_public(action.clone(), Ok(PublicReport {
        result: None,
        checks: vec![PublicCheck { check: "reachable".into(), ok: false, detail: "Invalid certificate".into() }],
        trace: None,
    }));
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Invalid certificate").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
    settings.begin_public(action.clone());
    settings.finish_public(action, Ok(PublicReport {
        result: Some(PublicResult::Verified(origin)), checks: Vec::new(), trace: None,
    }));
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Enable access").is_some());

    settings
        .network
        .as_mut()
        .unwrap()
        .public
        .as_mut()
        .unwrap()
        .candidate = Some("https://another.example.test".into());
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Check address").is_some());
    assert!(testing::find(&ui, Role::Button, "Enable access").is_none());
}

#[cfg(test)]
#[test]
fn settings_panes_show_public_metadata_and_scope() {
    use crate::{AppUi, Route, SystemQuery};
    use app_core::store::Store;
    use pxui::ui::Role;
    use pxui::{testing, FrameIn};

    let cases = [
        (Pane::Vault, "BUILD_TOKEN"),
        (Pane::Git, "SHA256:fixture"),
        (Pane::Connections, "Needs sign-in"),
        (Pane::Omp, "Set for every machine · replaces On"),
        (Pane::Memory, "Run the focused tests"),
    ];
    let mut app = AppUi::new(Route::Sessions {
        filters: Default::default(),
    });
    app.shell_mut().system.settings.panes = panes_fixture();
    app.shell_mut().system.memory_available = true;
    let store = Store::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for (pane, expected) in cases {
        app.shell_mut().navigate(Route::System {
            query: SystemQuery::default(),
            anchor: Some(pane.anchor().into()),
        });
        ui.frame(&FrameIn::new(1200.0, 800.0), &mut |ui| {
            app.frame(ui, &store);
        })
        .unwrap();
        assert!(
            testing::find(&ui, Role::Label, expected).is_some(),
            "{expected}"
        );
        assert!(testing::find(&ui, Role::Label, "Old fixture fact").is_none());
    }
}

#[cfg(test)]
#[test]
fn settings_login_methods_are_scoped_to_their_agent() {
    use pxui::ui::Role;
    use pxui::{testing, Event, FrameIn};

    let mut settings = settings_fixture();
    let agents = settings.agents.as_mut().unwrap();
    agents[0].methods[0].0 = "default".into();
    agents.push(Agent {
        harness: "claude".into(),
        name: "Claude".into(),
        node: None,
        signed_in: false,
        check_required: true,
        methods: vec![("default".into(), "Sign in with Claude".into())],
        sign_out: false,
    });
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(900.0, 620.0), &mut |ui| { settings.draw(ui); })
        .unwrap();
    assert!(testing::find(&ui, Role::Button, "Check sign-ins").is_some());
    let sign_in = testing::find(&ui, Role::Button, "Sign in with Claude").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = Event::pointer(
            kind,
            0,
            f64::from(sign_in.x + sign_in.w / 2.0),
            f64::from(sign_in.y + sign_in.h / 2.0),
        );
        ui.frame(&FrameIn::new(900.0, 620.0).events(&[event]), &mut |ui| {
            settings.draw(ui);
        })
        .unwrap();
    }
    let Some(Action::Start(target, method)) = settings.take_action() else {
        panic!("the Claude sign-in button did not start a sign-in");
    };
    assert_eq!(&*target.harness, "claude");
    assert_eq!(&*method, "default");
}

#[test]
fn settings_appearance_selects_dark_and_reflects_the_saved_choice() {
    use pxui::{Event, FrameIn, Role, testing};

    let mut settings = settings_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    let dark = testing::find(&ui, Role::Radio, "Dark").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event::pointer(kind, 0, f64::from(dark.x + dark.w / 2.0), f64::from(dark.y + dark.h / 2.0))];
        ui.frame(&FrameIn::new(900.0, 900.0).events(&event), &mut |ui| { settings.draw(ui); }).unwrap();
    }
    let choice = settings.take_theme_change().unwrap();
    assert_eq!(choice, ThemePreference::Dark);
    settings.theme = choice;
    ui.frame(&frame, &mut |ui| { settings.draw(ui); }).unwrap();
    let selected = ui.a11y_nodes().iter().find(|node| node.is_role(Role::Radio) && ui.a11y_name_of(node) == "Dark").unwrap();
    assert_ne!(selected.states & pxui::A11yStates::CHECKED.bits(), 0);
    assert_eq!(settings.take_theme_change(), None);
}
