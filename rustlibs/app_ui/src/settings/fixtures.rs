use super::*;
use app_core::readers::system_panes::GitKey;

pub fn panes_fixture() -> Panes {
    let mut panes = Panes::default();
    panes.git = Some(Ok(vec![GitIdentity {
        id: "fixture-git".into(), label: "Work".into(), name: "Fixture Owner".into(), email: "work@example.test".into(), default: true, uses: 2,
        github: Some(GitHub { login: "fixture-owner".into(), connected: true, verified_emails: vec!["work@example.test".into()],
            noreply: "fixture@noreply.example.test".into(), scopes: vec!["repo".into(), "read:packages".into()] }),
        key: Some(GitKey { public_key: "ssh-ed25519 fixture-public-key".into(), on_github: true, ..Default::default() }),
        github_ssh_aliases: vec!["github-work".into()],
    }]));
    panes.connections = Some(Ok(vec![
        Connection { id: "fixture-oauth".into(), label: "Build server".into(), kind: ConnectionKind::Oauth, status: "needs_login".into(), server: Some("Example".into()),
            address: Some("https://build.example.test/mcp".into()), names: vec![], approvals: vec!["fixture/package".into()], default: false },
        Connection { id: "fixture-secret".into(), label: "Build credentials".into(), kind: ConnectionKind::Env, status: "connected".into(), server: None,
            address: None, names: vec!["BUILD_TOKEN".into()], approvals: vec!["agentpack:agents".into()], default: false },
    ]));
    let setting = |key: &str, group: &str, label: &str, inherited: Option<&str>| OmpSetting {
        key: key.into(), tab: if key.starts_with("modelRoles") { "roles" } else { "interaction" }.into(), group: group.into(), label: label.into(), description: Box::default(),
        kind: if key.starts_with("modelRoles") { "string" } else { "boolean" }.into(), value: "Off".into(), inherited: inherited.map(Into::into), editable: Box::default(),
        lines: false, options: Vec::new(), search: format!("{label} {key}").to_lowercase().into(),
    };
    panes.omp = Some(vec![
        setting("git.enabled", "Interaction", "Git integration", Some("On")),
        setting("tui.vimMode", "Interaction", "Vim editing", None),
        setting("modelRoles.default", "Chat roles", "Default", None),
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
    let target = AgentTarget { harness: "grok".into(), node: None };
    let grok = || Agent { harness: target.harness.clone(), name: "Grok".into(), node: None, machine: "Fixture".into(), methods: vec![("grok.com".into(), "Grok".into())], sign_out: true };
    let mut settings = Settings {
        account: Some("owner@example.test".into()),
        machine: Some(Machine { name: "Fixture".into(), version: "0.0.0".into(), platform: "linux".into(), omp: true }),
        agents: Some(vec![grok()]),
        notifications: Some(Notifications { status: "Only while the app is open.", kind: NotificationKind::Local, enabled: true, can_test: true, blocked: false,
            local_preferences: Some([true, false]), system_preferences: [true, false], test: NotificationTest::Idle, changing: false }),
        network: Some(Network {
            can_manage: true, sharing: true, allowed_peers: vec!["tag:agents".into(), "fixture-peer".into()],
            public: Some(PublicAccess { enabled: false, pinned: false, origin: None, candidate: Some("https://agentpack.example.test".into()), catch_all: false }),
        }),
        ..Settings::default()
    };
    settings.open.sheet(Sheet::SignIn(target.harness.clone()));
    settings.found_agent("grok", Ok(Some(grok())));
    settings.set_login(Some(Login { github_identity: None, github_account: None, target, id: "fixture-login".into(), state: LoginState::Waiting,
        url: "https://login.example.test".into(), code: "FIXTURE-123".into(), input: LoginInput::Code, vault: None, expires: Some("9:05 PM".into()) }));
    settings.defaults.loaded(Ok(app_core::readers::settings::AgentDefaults {
        agentpack_tools: true, replace_subagents: true, bypass_permissions: Some(false), auto_approve_helpers: Some(false), code_mode: Some(true), remote_commands: Some(true),
    }));
    use app_core::readers::global_packages::{Globals, Item};
    settings.globals.state.loaded(Ok(Globals {
        packages: vec![Item { id: "fixture-global".into(), kind: "mcp".into(), name: "docs".into(), summary: "docs.example.test".into(),
            scopes: [("*".into(), true)].into(), ..Default::default() }],
        ..Default::default()
    }));
    settings
}

pub fn shared_agents_fixture() -> Vec<SharedAgent> {
    let row = |harness: &str, state, expires: Option<&str>| SharedAgent { harness: harness.into(), state, target: AgentTarget { harness: harness.into(), node: None }, machine: "Fixture".into(), expires: expires.map(Into::into) };
    vec![row("claude", SharedSignInState::Shared, Some("3 h")), row("codex", SharedSignInState::Expired, None)]
}

impl Settings {
    #[cfg(feature = "fixtures")]
    pub fn open_secret_fixture(&mut self) { self.open.sheet(Sheet::Secret(vault::secret_fixture())); }

    #[cfg(feature = "fixtures")]
    pub fn open_omp_models_fixture(&mut self, older: bool) {
        self.panes.omp_models = Some(if older { Err(ErrorKind::NeedsUpdate.into()) } else { Ok(omp::catalog_fixture()) });
        self.open.sheet(Sheet::Model(omp::picker_fixture()));
    }

    /// Closes what the fixture opened over the page.
    pub fn close_fixture(&mut self) { (self.open, self.login) = (Open::default(), None); }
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
    assert!(testing::find(&ui, Role::Label, "You · pinned · you said · from Fixture thread").is_some());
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

#[cfg(test)]
mod tests {
    use super::*;
    use pxui::testing::find;
    use pxui::{A11yStates, Event, FrameIn, Role};

    struct Page { ui: Ui, settings: Settings, problems: Problems }

    fn draw(ui: &mut Ui, settings: &mut Settings, problems: &mut Problems) {
        let page = kit::page(ui, "settings", |ui| { settings.draw(ui, &SystemQuery::default(), None, problems); });
        settings.draw_over(ui, &page, None, problems);
    }

    impl Page {
        fn new(settings: Settings) -> Self {
            let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
            ui.set_a11y(true);
            let mut page = Self { ui, settings, problems: Default::default() };
            page.frame();
            page.frame();
            page
        }

        fn frame(&mut self) {
            let Self { ui, settings, problems } = self;
            ui.frame(&FrameIn::new(1000.0, 2400.0), &mut |ui| draw(ui, settings, problems)).unwrap();
        }

        fn press(&mut self, role: Role, name: &str) {
            let at = find(&self.ui, role, name).unwrap_or_else(|| panic!("no {name}"));
            let Self { ui, settings, problems } = self;
            for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
                let event = [Event::pointer(kind, 0, f64::from(at.x + at.w / 2.0), f64::from(at.y + at.h / 2.0))];
                ui.frame(&FrameIn::new(1000.0, 2400.0).events(&event), &mut |ui| draw(ui, settings, problems)).unwrap();
            }
            self.frame();
        }

        fn shows(&self, role: Role, name: &str) -> bool { find(&self.ui, role, name).is_some() }
    }

    fn page() -> Page {
        let mut settings = settings_fixture();
        settings.close_fixture();
        settings.shared_agents = Some(Ok(shared_agents_fixture()));
        settings.panes = panes_fixture();
        Page::new(settings)
    }

    #[test]
    fn settings_vault_lists_what_agents_have_and_who_uses_it() {
        let mut page = page();
        for text in ["Signed in · expires in 3 h", "commits as work@example.test · default · @fixture-owner · shared with enrolled machines", "Scopes · repo, read:packages",
            "SSH aliases · github-work", "Example · needs sign-in · used by package", "BUILD_TOKEN · MCP servers · agents"] {
            assert!(page.shows(Role::Label, text), "{text}");
        }
        assert!(page.shows(Role::Label, "Codex"));
        assert!(page.shows(Role::Label, "Needs sign-in"));
        assert!(page.shows(Role::Button, "Sign in again"));
        page.settings.panes.git.as_mut().unwrap().as_mut().unwrap()[0].github.as_mut().unwrap().connected = false;
        page.frame();
        page.settings.open.menu = Some((Menu::Git("fixture-git".into()), Rect::new(500.0, 300.0, 28.0, 28.0)));
        page.frame();
        assert!(page.shows(Role::MenuItem, "Sign in to GitHub…") && !page.shows(Role::MenuItem, "Disconnect GitHub…"));
    }

    #[test]
    fn vault_sign_in_uses_the_machine_found_for_the_attempt() {
        let mut page = page();
        page.settings.start_sign_in("claude".into());
        assert!(matches!(page.settings.action.take(), Some(Action::FindAgent(harness)) if harness.as_ref() == "claude"));
        page.settings.found_agent("claude", Ok(Some(Agent {
            harness: "claude".into(), name: "Claude".into(), node: Some("linux-peer".into()),
            machine: "Linux peer".into(), methods: vec![("claudeai".into(), "Claude account".into())], sign_out: true,
        })));
        page.frame();
        assert!(page.shows(Role::Label, "Signing in on Linux peer"));
        page.press(Role::Button, "Sign in with Claude account");
        assert!(matches!(page.settings.action.take(), Some(Action::Start(target, method)) if target.node.as_deref() == Some("linux-peer") && method.as_ref() == "claudeai"));
    }

    #[test]
    fn settings_connections_follow_the_browser() {
        let mut page = page();
        page.settings.panes.begin_connection(Connect { address: "https://build.example.test/mcp".into(), label: "Build server".into(), ..Default::default() });
        page.settings.connection_state(ConnectState::Waiting);
        page.frame();
        assert!(page.shows(Role::Button, "Stop waiting"));
        page.settings.connection_state(ConnectState::Failed(ErrorKind::Status(410).into()));
        page.frame();
        assert!(page.shows(Role::Button, "Try again"));
        page.settings.connection_state(ConnectState::Connected);
        page.frame();
        assert!(!page.shows(Role::Button, "Try again"));
    }

    #[test]
    fn settings_device_notification_options_follow_registration() {
        let mut page = page();
        assert!(page.shows(Role::Toggle, "Turn finishes") && page.shows(Role::Button, "Send test"));
        let notifications = page.settings.notifications.as_mut().unwrap();
        (notifications.can_test, notifications.local_preferences, notifications.status) = (false, None, "Registering this device");
        page.frame();
        assert!(page.shows(Role::Label, "Registering this device") && !page.shows(Role::Button, "Send test"));
        let notifications = page.settings.notifications.as_mut().unwrap();
        (notifications.can_test, notifications.test) = (true, NotificationTest::Sent);
        page.frame();
        assert!(page.shows(Role::Button, "Test sent"));
    }

    #[test]
    fn settings_expired_login_removes_the_link_and_code() {
        let mut page = Page::new(settings_fixture());
        assert!(page.shows(Role::Label, "Expires at 9:05 PM") && page.shows(Role::Button, "Copy code"));
        page.settings.login_check_failed(ErrorKind::Status(410).into());
        page.frame();
        assert!(!page.shows(Role::Button, "Open sign-in page") && !page.shows(Role::Button, "Copy code"));
        page.press(Role::Button, "Retry");
        page.press(Role::Button, "Sign in with Grok");
        assert!(matches!(page.settings.take_action(), Some(Action::Start(target, method)) if &*target.harness == "grok" && &*method == "grok.com"));
    }

    #[test]
    fn settings_closing_a_sign_in_cancels_it() {
        let mut page = Page::new(settings_fixture());
        page.settings.take_action();
        page.press(Role::Button, "Cancel");
        assert!(matches!(page.settings.take_action(), Some(Action::Cancel(_, id)) if &*id == "fixture-login"));
        assert!(page.settings.open.sheet.is_none() && page.settings.login.is_none());
    }

    #[test]
    fn settings_defaults_rollback_restores_dependent_controls() {
        let mut page = page();
        assert!(page.shows(Role::Toggle, "Commands on other machines"));
        page.settings.defaults.begin(DefaultSetting::Tools, false);
        page.frame();
        assert!(!page.shows(Role::Toggle, "Commands on other machines"));
        page.settings.defaults.finish(Err(ErrorKind::Unreachable.into()));
        page.frame();
        assert!(page.shows(Role::Toggle, "Commands on other machines") && page.shows(Role::Button, "Retry"));
    }

    #[test]
    fn older_settings_keep_account_and_supported_vault_sections() {
        let mut page = page();
        page.settings.defaults.loaded(Err(ErrorKind::NeedsUpdate.into()));
        page.settings.shared_agents = Some(Err(ErrorKind::NeedsUpdate.into()));
        page.settings.panes.git = Some(Err(ErrorKind::NeedsUpdate.into()));
        page.frame();
        for text in ["Update this gateway to change these.", "Agent sign-ins need an update of this machine.", "Git identities need an update of this machine.", "Build credentials"] {
            assert!(page.shows(Role::Label, text), "{text}");
        }
        assert!(page.shows(Role::Button, "Sign out") && !page.shows(Role::Toggle, "agentpack tools") && !page.shows(Role::Button, "Retry"));
    }

    #[test]
    fn settings_only_offers_public_enable_for_the_checked_address() {
        use app_core::readers::system_actions::PublicResult;
        let mut page = page();
        page.press(Role::Toggle, "Public access");
        page.press(Role::Button, "Check address");
        let Some(Action::Public(action)) = page.settings.take_action() else { panic!("no check") };
        page.settings.begin_public(action.clone());
        page.frame();
        assert!(page.shows(Role::Label, "Checking HTTPS"));
        let origin: Box<str> = "https://agentpack.example.test".into();
        page.settings.finish_public(action, Ok(PublicReport { checks: Vec::new(), result: Some(PublicResult::Verified(origin)), trace: None }));
        page.frame();
        assert!(page.shows(Role::Button, "Enable access"));
        page.settings.network.as_mut().unwrap().public.as_mut().unwrap().candidate = Some("https://another.example.test".into());
        page.frame();
        assert!(page.shows(Role::Button, "Check address") && !page.shows(Role::Button, "Enable access"));
    }

    #[test]
    fn settings_theme_menu_selects_dark() {
        let mut page = page();
        page.press(Role::ComboBox, "Theme: Auto");
        page.press(Role::MenuItem, "Dark");
        assert_eq!(page.settings.take_theme_change(), Some(ThemePreference::Dark));
    }

    #[test]
    fn settings_deleting_an_identity_asks_about_its_key() {
        let mut page = page();
        page.settings.open.menu = Some((Menu::Git("fixture-git".into()), Rect::new(500.0, 300.0, 28.0, 28.0)));
        page.frame();
        page.press(Role::MenuItem, "Delete…");
        assert!(page.shows(Role::Label, "This also removes 2 bindings. Running chats keep it until they restart."));
        page.press(Role::Toggle, "Also remove the key from GitHub");
        page.press(Role::Button, "Delete");
        assert!(matches!(page.settings.take_action(), Some(Action::Pane(PaneAction::DeleteGit { remove_key: false, .. }))));
    }

    #[test]
    fn settings_replacing_a_secret_keeps_its_id_and_hides_the_value() {
        let mut page = page();
        let row = page.settings.panes.connection("fixture-secret").unwrap();
        let form = vault::SecretForm::replace(row);
        page.settings.open.sheet(Sheet::Secret(form));
        page.frame();
        page.frame();
        let secret = page.ui.a11y_nodes().iter().find(|node| node.is_role(Role::TextField) && page.ui.a11y_name_of(node) == "Value 1").unwrap();
        assert_ne!(secret.states & A11yStates::SECURE.bits(), 0);
        page.press(Role::Button, "Save");
        assert!(page.settings.take_action().is_none(), "an empty value is not saved");
        page.settings.type_secret("synthetic-only");
        page.frame();
        page.press(Role::Button, "Save");
        assert!(matches!(page.settings.take_action(), Some(Action::Pane(PaneAction::SaveSecret { id: Some(id), values, given: true, .. }))
            if &*id == "fixture-secret" && values == [("BUILD_TOKEN".to_owned(), "synthetic-only".to_owned())]));
    }

    #[test]
    fn settings_rename_keeps_the_connection_and_refuses_a_taken_name() {
        let mut page = page();
        let rename = |text: &str| Sheet::Rename { id: "fixture-secret".into(), was: "Fixture secret".into(), text: text.into() };
        page.settings.open.sheet(rename(" Deploy "));
        page.frame();
        page.frame();
        page.press(Role::Button, "Save");
        assert!(matches!(page.settings.take_action(), Some(Action::Pane(PaneAction::RenameConnection(id, name))) if &*id == "fixture-secret" && &*name == "Deploy"));
        let other = page.settings.panes.connections.iter().flatten().flatten().find(|row| &*row.id != "fixture-secret").unwrap().label.to_uppercase();
        (page.settings.open.busy, page.settings.open.error) = (false, None);
        page.settings.open.sheet(rename(&other));
        page.frame();
        page.frame();
        page.press(Role::Button, "Save");
        assert!(page.settings.take_action().is_none());
    }

    impl Settings {
        fn type_secret(&mut self, value: &str) {
            if let Some(Sheet::Secret(form)) = &mut self.open.sheet { form.fill(value); }
        }
    }
}

#[test]
fn memory_read_failure_shows_cause_and_trace_and_retries() {
    use app_core::client::{Error, ErrorKind};
    use pxui::{testing, Event, FrameIn, Role, Ui};

    let mut panes = Panes::default();
    panes.load_memory(Err(Error { kind: ErrorKind::Status(503), trace: Some("fixture-memory-trace".into()) }));
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(1200.0, 800.0), &mut |ui| panes.draw_memory(ui)).unwrap();
    assert!(testing::find(&ui, Role::Label, "Couldn't load memory: HTTP 503").is_some());
    assert!(testing::find(&ui, Role::Label, "Trace fixture-memory-trace").is_some());
    let retry = testing::find(&ui, Role::Button, "Retry").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event::pointer(kind, 0, f64::from(retry.x + retry.w / 2.0), f64::from(retry.y + retry.h / 2.0))];
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&event), &mut |ui| panes.draw_memory(ui)).unwrap();
    }
    assert!(matches!(panes.action, Some(PaneAction::ReadMemory)));
}
