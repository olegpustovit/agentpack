use super::*;
#[cfg(test)]
use super::face::{face, Mood};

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
            lead: "fixture-agent".into(),
            replied: vec!["fixture-agent".into()],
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
                usage: Some((1_200, 200_000)),
                harness: Some("codex".into()),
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

#[cfg(test)]
use pxui::{testing, Event, FrameIn, Role};
#[cfg(test)]
use input::Key;

/// A Crew screen that a test clicks through.
#[cfg(test)]
struct Stage {
    ui: Ui,
    crew: Crew,
    panes: Panes,
    store: Store,
    route: Route,
    now: f64,
}

#[cfg(test)]
impl Stage {
    fn new(path: &str) -> Self {
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let mut stage = Self { ui, crew: crew_fixture(), panes: Panes::default(), store: Store::default(), route: crate::parse(path).unwrap(), now: 1.0 };
        stage.frame(&[]);
        // A thread asks once which agents are signed in.
        stage.crew.take_action();
        stage
    }

    // The log and the field of a thread are the host's; these are the parts Crew draws there.
    fn frame(&mut self, events: &[Event]) {
        self.now += 0.05;
        let Self { ui, crew, panes, store, route, now } = self;
        let mut next = None;
        ui.frame(&FrameIn::new(1200.0, 960.0).time(*now).events(events), &mut |ui| {
            let mut body = |ui: &mut Ui, route: &Route, part: crate::shell::ChatPart<'_>| {
                let crate::shell::ChatPart::Thread(crew, _) = part else { return };
                match route {
                    Route::Thread { id, .. } => { crew.draw_working(ui, id); crew.draw_unavailable(ui, id); }
                    Route::NewThread { with } => { crew.draw_new_thread(ui, with.as_deref(), &mut "Hello".into(), false); }
                    _ => {}
                }
            };
            next = crew.draw(ui, store, route, panes, Some(&mut body)).or(next.take());
        }).unwrap();
        if let Some(next) = next { *route = next; }
    }

    fn at(&self, role: Role, name: &str) -> (f64, f64) {
        let rect = testing::find(&self.ui, role, name).unwrap_or_else(|| panic!("no {role:?} {name}"));
        (f64::from(rect.x + rect.w / 2.0), f64::from(rect.y + rect.h / 2.0))
    }

    fn click(&mut self, role: Role, name: &str) { self.press(role, name, 0); }

    fn press(&mut self, role: Role, name: &str, button: u32) {
        self.frame(&[]);
        let (x, y) = self.at(role, name);
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] { self.frame(&[Event::pointer(kind, button, x, y)]); }
        self.frame(&[]);
    }

    fn shows(&self, name: &str) -> bool { self.ui.a11y_nodes().iter().any(|node| self.ui.a11y_name_of(node) == name) }
}

#[test]
fn crew_faces_only_request_motion_for_working_agents() {
    let look = crew_fixture().agents[0].look;
    for (mood, reduced, animated) in [(Mood::Idle, false, false), (Mood::Thinking, true, false), (Mood::Thinking, false, true)] {
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        for time in [1.0, 1.01, 1.02] {
            ui.frame(&FrameIn::new(120.0, 80.0).time(time).reduced_motion(reduced), &mut |ui| { face(ui, "face", &look, "Dana", 32.0, mood); }).unwrap();
        }
        assert_eq!(ui.repaint_at().is_some(), animated);
    }
}

#[test]
fn crew_owner_sees_agents_and_a_thread_while_guest_opens_build() {
    let store = Store::default();
    let mut app = crate::AppUi::new(Route::Agents);
    app.shell_mut().crew = crew_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(1200.0, 800.0);
    let shows = |ui: &Ui, name: &str| ui.a11y_nodes().iter().any(|node| ui.a11y_name_of(node) == name);
    ui.frame(&frame, &mut |ui| { app.frame(ui, &store); }).unwrap();
    assert!(shows(&ui, "Agents") && shows(&ui, "Build review"));
    app.shell_mut().crew.unavailable();
    ui.frame(&frame, &mut |ui| { app.frame(ui, &store); }).unwrap();
    assert!(!shows(&ui, "Build review"));
    assert_eq!(app.shell_mut().route, Route::Sessions { filters: crate::SessionQuery::default() });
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
fn a_new_agent_needs_a_job_and_stands_in_the_list_while_it_is_made() {
    let mut stage = Stage::new("/agents/crew/new");
    stage.click(Role::Button, "Create");
    assert!(stage.shows("Say what it should do."));
    assert!(stage.crew.take_action().is_none());
    stage.crew.draft.as_mut().unwrap().job = "Review builds".into();
    stage.click(Role::Button, "Create");
    assert!(matches!(stage.crew.take_action(), Some(Action::SaveAgent(draft)) if draft.id.is_none() && draft.job == "Review builds"));
    assert_eq!(stage.route, Route::Crew { saved: Some(builder::PENDING.into()) });
    stage.frame(&[]);
    assert!(stage.shows("New agent"));
    stage.crew.create_failed();
    assert_eq!(stage.crew.agents.len(), 1);
}

#[test]
fn a_new_thread_starts_with_the_chosen_agent_and_waits_in_the_list() {
    let mut stage = Stage::new("/agents/new-thread?with=second");
    stage.crew.agents.push(Agent { id: "second".into(), name: "Moss".into(), ..Agent::default() });
    stage.frame(&[]);
    assert!(stage.shows("Remove Moss") && !stage.shows("Remove Dana"));
    stage.crew.new_members = Some(vec!["second".into(), "fixture-agent".into()]);
    assert_eq!(stage.crew.first_recipient(None, "@Dana, look").as_deref(), Some("fixture-agent"));
    assert_eq!(stage.crew.first_recipient(None, "Look").as_deref(), Some("second"));

    stage.crew.start_thread(vec!["second".into()], "Check the build\nand report");
    let before = crew_fixture();
    stage.crew.replace(before.agents, before.threads);
    let titles = |crew: &Crew| crew.threads.iter().map(|row| (row.id.to_string(), row.title.to_string())).collect::<Vec<_>>();
    assert_eq!(titles(&stage.crew), [("fixture-thread".into(), "Build review".into()), (STARTING.into(), "Check the build".into())]);
    stage.crew.thread_started("made");
    assert_eq!(titles(&stage.crew)[1].0, "made");
}

#[test]
fn a_rejected_thread_deletion_comes_back_and_is_checked_first() {
    let mut stage = Stage::new("/agents/t/fixture-thread");
    stage.click(Role::Button, "More");
    stage.click(Role::MenuItem, "Delete thread");
    assert!(stage.crew.take_action().is_none());
    assert!(matches!(stage.crew.confirming, Some(Confirming::Thread(_))));
    let id = Box::<str>::from("fixture-thread");
    assert!(stage.crew.begin_delete_thread(&id));
    stage.crew.replace(Vec::new(), crew_fixture().threads);
    assert!(stage.crew.threads.is_empty());
    stage.crew.finish_delete_thread(&id, Err(&app_core::client::ErrorKind::Unreachable.into()));
    stage.click(Role::Button, "More");
    stage.click(Role::MenuItem, "Check thread deletion");
    assert!(matches!(stage.crew.take_action(), Some(Action::CheckThreadDeletion(checked)) if checked == id));
    assert!(stage.crew.begin_delete_thread(&id));
    stage.crew.finish_delete_thread(&id, Ok(()));
    assert!(stage.crew.threads.is_empty());
}

#[test]
fn an_agents_page_runs_triggers_and_rolls_back_mcp_access() {
    let mut stage = Stage::new("/agents/crew/fixture-agent");
    stage.click(Role::Button, "Run Review completed builds now");
    let Some(Action::RunWake(run)) = stage.crew.take_action() else { panic!("expected a manual run") };
    assert!(stage.shows("Running trigger"));
    let key = run.id.clone();
    stage.crew.finish_wake_run(run, true);
    stage.click(Role::Button, "Run Review completed builds now");
    assert!(matches!(stage.crew.take_action(), Some(Action::RunWake(run)) if run.id == key));

    let checked = |stage: &Stage| stage.ui.a11y_nodes().iter().any(|node| node.is_role(Role::Toggle)
        && stage.ui.a11y_name_of(node) == "Build metadata" && node.states & pxui::A11yStates::CHECKED.bits() != 0);
    stage.click(Role::Toggle, "Build metadata");
    assert!(matches!(stage.crew.take_action(), Some(Action::ChangeConnectors { agent, rev: 2, ids })
        if &*agent == "fixture-agent" && ids.as_slice() == [Box::<str>::from("fixture-mcp")]));
    assert!(checked(&stage));
    stage.crew.finish_connectors();
    stage.frame(&[]);
    assert!(!checked(&stage));

    stage.click(Role::Button, "Packages");
    assert_eq!(stage.route, crate::parse("/sessions/project/fixture-desk/%2Ftmp%2Fcrew-fixture?find=").unwrap());
}

#[test]
fn an_older_peers_mcp_access_says_so_and_still_leads_to_the_vault() {
    let mut stage = Stage::new("/agents/crew/fixture-agent");
    stage.crew.connections = Some(Err(app_core::client::ErrorKind::NeedsUpdate.into()));
    stage.frame(&[]);
    assert!(stage.shows("Needs update") && !stage.shows("Retry"));
    stage.click(Role::Button, "Connect server");
    assert_eq!(stage.route, crate::parse("/system#connections").unwrap());
}

#[test]
fn the_working_line_names_the_agent_its_step_and_then_done() {
    let mut stage = Stage::new("/agents/t/fixture-thread");
    stage.crew.agents.push(Agent { id: "second".into(), name: "Moss".into(), ..Agent::default() });
    let thread = |step: Option<&str>| {
        let mut thread = crew_fixture().threads.remove(0);
        (thread.needs_you, thread.working, thread.working_agent) = (false, true, "second".into());
        thread.activity = Some(TurnActivity { id: "turn".into(), agent: "second".into(), elapsed: Some(12.0), step: step.map(Box::from), ..TurnActivity::default() });
        thread
    };
    stage.crew.threads = vec![thread(Some("Running tests"))];
    stage.now = 20.0;
    stage.frame(&[]);
    assert!(stage.shows("Moss is working") && stage.shows(" · Running tests"));
    crate::motion::test_on(true);
    stage.frame(&[]);
    assert!(stage.shows(" · Running tests"), "the sweep keeps its words readable");
    crate::motion::test_on(false);
    let since = stage.crew.threads[0].working_since;
    let agents = std::mem::take(&mut stage.crew.agents);
    stage.crew.replace(agents, vec![Thread { activity: None, ..thread(None) }]);
    assert_eq!(stage.crew.threads[0].working_since, since);
    stage.frame(&[]);
    stage.crew.threads[0].working = false;
    stage.crew.threads[0].activity = None;
    stage.frame(&[]);
    assert!(stage.shows(" · Done"));
    stage.now += 1.0;
    stage.frame(&[]);
    assert!(!stage.shows(" · Done"));
}

#[test]
fn an_offline_thread_keeps_its_context_and_offers_no_live_control() {
    let mut stage = Stage::new("/agents/t/fixture-thread?context=fixture-agent");
    assert!(stage.shows("Coding agent"));
    stage.crew.thread_read_failed("fixture-thread".into(), "This thread’s machine is offline");
    stage.frame(&[]);
    assert!(stage.shows("This thread’s machine is offline") && stage.shows("Open source chat"));
    assert!(!stage.shows("Coding agent") && !stage.shows("Forget"));
    stage.click(Role::Button, "Retry");
    assert!(matches!(stage.crew.take_action(), Some(Action::ReadThread)));
    stage.click(Role::Button, "Open source chat");
    assert!(matches!(&stage.route, Route::Session { machine, id, .. } if &**machine == "fixture-desk" && &**id == "fixture-turn"));
}

#[test]
fn a_receipt_shows_what_the_turn_was_given_and_changes_the_live_fact() {
    let mut stage = Stage::new("/agents/t/fixture-thread?context=fixture-agent");
    for text in ["1% of 200k", "Codex · Forced for this thread", "Instructions", "Summary", "Build results", "Smoke tests"] { assert!(stage.shows(text), "missing {text}"); }
    let fact = |id: &str, supersedes: &str, state| crate::settings::Fact {
        id: id.into(), supersedes: supersedes.into(), state, text: format!("fact {id}").into(), lead: None, from: None, pinned: false,
        meta: Default::default(), line: "this thread · you".into(), scope: "thread".into(), scope_id: "fixture-thread".into(), author: "owner".into(),
    };
    use crate::settings::{MemoryChange, MemoryState, PaneAction};
    stage.panes.load_memory(Ok(vec![fact("fixture-memory", "", MemoryState::Replaced), fact("current", "fixture-memory", MemoryState::Active)]));
    stage.frame(&[]);
    assert!(stage.shows("fact current"));
    stage.click(Role::Button, "Forget");
    assert!(matches!(stage.panes.take_action(), Some(PaneAction::Memory(id, MemoryChange::Forget)) if &*id == "current"));
}

#[test]
fn a_finished_threads_news_stands_where_its_line_stood() {
    let (store, mut crew) = (Store::default(), crew_fixture());
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    crew.threads[0].last_message = "All green".into();
    let mut line = |working: bool, now: f64| {
        (crew.threads[0].needs_you, crew.threads[0].working) = (false, working);
        ui.frame(&FrameIn::new(300.0, 400.0).time(now), &mut |ui| { crew.draw_threads(ui, &store, &Route::Agents); }).unwrap();
        ui.a11y_nodes().iter().find(|node| ui.a11y_name_of(node).starts_with("Dana ·")).map(|node| (node.rect.x, node.rect.y, node.rect.h, ui.a11y_name_of(node).contains("working")))
    };
    line(true, 1.0);
    let (x, y, h, _) = line(true, 1.1).filter(|line| line.3).expect("the working line");
    line(false, 1.2);
    assert_eq!(line(false, 1.3), Some((x, y, h, false)));
}

#[test]
fn an_agent_can_be_kept_off_this_machine_and_a_project_without_chats() {
    let mut stage = Stage::new("/agents/crew/fixture-agent?edit=1");
    stage.store.status = Some(app_core::readers::status::Status { node_name: Some("Own desk".into()), ..Default::default() });
    stage.store.projects = vec![app_core::readers::sessions::Project { key: Some("github.com/fixture/quiet".into()), ..Default::default() }];
    stage.click(Role::Button, "More");
    stage.click(Role::Button, "Exclude a machine: Exclude a machine");
    stage.click(Role::ListItem, "Own desk");
    stage.click(Role::Button, "Exclude a project: Exclude a project");
    stage.click(Role::ListItem, "quiet");
    assert!(stage.shows("Remove exclusion Own desk") && stage.shows("Remove exclusion quiet"));
    stage.click(Role::Button, "Save");
    assert!(matches!(stage.crew.take_action(), Some(Action::SaveAgent(draft)) if *draft.exclude_machines == ["local".into()] && *draft.exclude_projects == ["github.com/fixture/quiet".into()]));
}

#[test]
fn a_right_click_on_a_thread_leads_to_its_agents_settings() {
    let mut stage = Stage::new("/agents");
    let draw = |stage: &mut Stage, events: &[Event]| {
        stage.now += 0.05;
        let Stage { ui, crew, store, route, now, .. } = stage;
        let mut next = None;
        ui.frame(&FrameIn::new(288.0, 960.0).time(*now).events(events), &mut |ui| next = crew.draw_threads(ui, store, route).or(next.take())).unwrap();
        next
    };
    let mut next = None;
    draw(&mut stage, &[]);
    for (role, name, button) in [(Role::Link, "Build review", 1), (Role::MenuItem, "Agent settings…", 0)] {
        let (x, y) = stage.at(role, name);
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] { next = draw(&mut stage, &[Event::pointer(kind, button, x, y)]).or(next); }
        next = draw(&mut stage, &[]).or(next);
    }
    assert_eq!(next, Some(Route::CrewEdit { id: "fixture-agent".into() }));
}

#[test]
fn crew_editor_opens_one_list_of_choices_and_the_arrows_pick_from_it() {
    let mut stage = Stage::new("/agents/crew/fixture-agent?edit=1");
    let body = stage.ui.a11y_nodes().iter().map(|node| stage.ui.a11y_name_of(node)).find(|name| name.starts_with("Body: ")).unwrap().to_owned();
    assert_ne!(body, "Body: Bear");
    stage.click(Role::Button, &body);
    assert!(stage.shows("Waddle") && !stage.shows("Blep"), "only the body's choices show");
    for code in [Key::ArrowDown, Key::ArrowDown, Key::ArrowDown, Key::Enter] {
        for kind in [Event::KEY_PRESSED, Event::KEY_RELEASED] { stage.frame(&[Event::key(kind, code.code())]); }
    }
    stage.frame(&[]);
    assert!(stage.shows("Body: Bear") && !stage.shows("Waddle"));
}

#[test]
fn crew_saved_roster_opens_a_profile_before_editing() {
    let mut stage = Stage::new("/agents/crew?saved=fixture-agent");
    assert!(stage.ui.a11y_nodes().iter().any(|node| stage.ui.a11y_name_of(node) == "Dana" && node.states & pxui::A11yStates::SELECTED.bits() != 0));
    stage.click(Role::Link, "Dana");
    assert_eq!(stage.route, crate::parse("/agents/crew/fixture-agent").unwrap());
    stage.frame(&[]);
    assert!(!stage.shows("Save"));
    stage.click(Role::Button, "Edit");
    assert_eq!(stage.route, crate::parse("/agents/crew/fixture-agent?edit=1").unwrap());
}

#[test]
fn thread_search_matches_titles_agents_and_the_latest_words() {
    let mut crew = crew_fixture();
    crew.threads[0].last_message = "Compiler completed".into();
    for (query, found) in [("REVIEW", 1), ("dana", 1), ("compiler", 1), ("review dana", 1), ("absent", 0)] {
        crew.set_find(Some(query.into()));
        assert_eq!(crew.thread_matches.len(), found, "{query}");
    }
}
