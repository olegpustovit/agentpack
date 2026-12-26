//! Warm-path allocation checks for the native shell.
mod cold_start;
mod image_cache;
mod terminal;

use crate::desktop::App;
use app_core::store::Store;
use crate::perf_chat::{self, chat_stream, check_chat_frame_budget, present_fixture, CHAT_BUILD_LIMIT, CHAT_CPU_LIMIT, LONG_CHAT_LIMIT, MEASURED_FRAMES, WARMUP_FRAMES};
use input::{Event, Key, MouseButton};
use mem_sys::profile::thread_cpu_time_ns;
use pxui::ui::Role;
use pxui_host::Window;

const MIB: i64 = 1 << 20;
/// Of physical footprint: a bare AppKit window alone maps more RSS than this from shared system files.
const IDLE_LIMIT: i64 = 50 * MIB;

fn check_memory(name: &str, used: i64, limit: i64) -> Result<(), String> {
    if used > limit {
        return Err(format!(
            "Memory {:.1} MiB exceeds the {} MiB {name} budget",
            used as f64 / MIB as f64,
            limit / MIB,
        ));
    }
    Ok(())
}

#[test]
fn memory_budgets_reject_one_byte_over_the_limit() {
    for (name, limit, budget) in [
        ("idle", 50 * MIB, IDLE_LIMIT),
        ("long-chat", 50 * MIB, LONG_CHAT_LIMIT),
    ] {
        assert!(check_memory(name, limit, budget).is_ok());
        assert!(check_memory(name, limit + 1, budget).is_err());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scenario {
    Check,
    IdleFixture,
    SessionList,
    History,
    HistoryPrepend,
    NewSession,
    OlderNewSession,
    BrowseFolders,
    GithubSession,
    StartPackages,
    ChatGit,
    ChatGitConflict,
    CrewDispatch,
    Visibility,
    Palette,
    SessionMenu,
    SessionMove,
    Loading,
    Gateway(&'static str),
    EventLoss,
    ColdStart { snapshot_first: bool },
    Memory,
    Terminal,
    ChatStream,
    Project(app_ui::shell::project::Section),
    Usage,
    Machines,
    Machine,
    Settings,
    SettingsPush,
    SettingsTheme,
    PublicAccess,
    Problems(bool),
    VaultSecret,
    VaultReturn,
    OmpModels(bool),
    Pane(app_ui::settings::Pane),
    OlderMachine,
    OlderSettings,
    OlderVault,
    SystemRetry,
    Crew(&'static str, &'static str),
    FixtureChatStream,
    FixtureLongChatStream,
    MixedChatStream,
    Transcript(bool),
    LongChat,
    ImageCache,
    Fling,
    TextTyping,
    ComposerHints,
    Requests,
    ChatSignIn,
    Working,
    Inspector,
    QuickLook,
    Goal,
    Review,
}

pub(super) fn run(scenario: Scenario, store: Store) -> Result<(), String> {
    if let Scenario::ColdStart { snapshot_first } = scenario {
        return cold_start::run(snapshot_first);
    }
    if scenario == Scenario::ChatStream {
        return chat_stream::run();
    }
    if scenario == Scenario::HistoryPrepend {
        return history_prepend();
    }
    mem_sys::set_peer(pxui::library_counter);
    // Synthetic frames should reach Metal even if another window takes the desktop.
    let high_density = scenario != Scenario::Memory
        || std::env::var_os("AGENTPACK_APP_MEMORY_PROBE_1X").is_none();
    let mut window = Window::open_with("Agentpack", 1200, 800, true, true, high_density)?;
    let store = scenario.store(store);
    let sessions = store.sessions.len();
    let mut app = App::open(&mut window, store, None)?;
    if !matches!(
        scenario,
        Scenario::Check
            | Scenario::IdleFixture
            | Scenario::SessionList
            | Scenario::Memory
            | Scenario::Terminal
            | Scenario::History
            | Scenario::Visibility
            | Scenario::Palette
            | Scenario::SessionMenu
            | Scenario::SessionMove
            | Scenario::Loading
            | Scenario::Gateway(_)
            | Scenario::EventLoss
            | Scenario::Project(_)
            | Scenario::FixtureChatStream
            | Scenario::FixtureLongChatStream
            | Scenario::MixedChatStream
            | Scenario::Transcript(_)
    ) {
        app.open_first_chat()?;
    }
    if let Scenario::Gateway(name) = scenario {
        app.performance_gateway(name);
    }
    if scenario == Scenario::EventLoss {
        app.app.shell_mut().alerts.live_events(
            app_core::events::StreamState::Disconnected, window.time() - 11.0,
        );
        app.ui.set_a11y(true);
    }
    if scenario == Scenario::Terminal {
        app.show_fixture_terminal(false)?;
        app.app.shell_mut().terminal.set_children(
            ["Project shell", "Second shell"].map(|name| app_core::store::SessionRow {
                id: name.into(),
                name: name.into(),
                ..Default::default()
            }).into(),
            Some(0),
        );
    }
    if scenario == Scenario::Palette {
        app.app.shell_mut().alerts.hud_retry_failure(
            "Couldn't load chat details", Some("fixture-trace".into()), 1,
            app_ui::shell::HudRetry::System(1),
        );
        app.perf_open_palette();
    }
    if scenario == Scenario::SessionMenu {
        app.perf_open_session_menu();
    }
    if scenario == Scenario::SessionMove {
        app.perf_open_session_move();
    }
    let mut usage_chart: Option<pxui::geom::Rect> = None;
    app.app.shell_mut().head.details = scenario == Scenario::Inspector;
    if let Some(panel) = match scenario {
        Scenario::QuickLook => Some(app_ui::chat::Panel::QuickLook),
        Scenario::Goal => Some(app_ui::chat::Panel::Goal),
        _ => None,
    } {
        app.app
            .shell_mut()
            .chat
            .as_mut()
            .expect("fixture chat")
            .apply(app_ui::chat::Action::OpenPanel(panel), &app.store);
    }
    if matches!(scenario, Scenario::LongChat | Scenario::Fling) {
        app.app
            .shell_mut()
            .chat
            .as_mut()
            .expect("fixture chat")
            .stop_following();
    }
    if scenario == Scenario::Review {
        let shell = app.app.shell_mut();
        let app_ui::Route::Session { filters, .. } = &mut shell.route else {
            return Err("Missing Review fixture session".into());
        };
        filters.review = true;
        filters.file = Some("review.txt".into());
    }
    if let Scenario::Transcript(open_file) = scenario {
        chat_stream::Stream::transcript(&mut app, open_file)?;
        if !open_file { app.ui.set_a11y(true); }
    }
    let mut stream = match scenario {
        Scenario::FixtureChatStream => Some(chat_stream::Fixture::start(&mut app, 0, false)?),
        Scenario::FixtureLongChatStream => Some(chat_stream::Fixture::start(&mut app, chat_stream::HISTORY_ROWS - 1, false)?),
        Scenario::MixedChatStream => Some(chat_stream::Fixture::start(&mut app, chat_stream::HISTORY_ROWS, true)?),
        _ => None,
    };
    let mut wall = [0; MEASURED_FRAMES];
    let mut present_wall = [0; MEASURED_FRAMES];
    let mut build = [0; MEASURED_FRAMES];
    let mut build_passes = [0; MEASURED_FRAMES];
    let mut prepare = [0; MEASURED_FRAMES];
    let mut finish = [0; MEASURED_FRAMES];
    let mut frame = [0; MEASURED_FRAMES];
    let mut frames = 0;
    let mut allocs = 0;
    let mut ui_layouts = 0;
    let mut pxui_edit_allocs = 0;
    let mut app_allocs = 0;
    let mut typed = 0;
    let mut typing_start = 0;
    let mut point = (600.0, 400.0);
    if scenario == Scenario::TextTyping {
        app.accessibility.force(true);
    }
    if scenario == Scenario::ComposerHints {
        app.app.shell_mut().chat.as_mut().expect("fixture chat").perf_show_composer_hints();
    }
    if scenario == Scenario::Loading {
        app.perf_show_loading();
        app.accessibility.force(true);
    }

    let session_sheet: Option<fn() -> app_ui::shell::new_session::NewSheet> = match scenario {
        Scenario::NewSession => Some(app_ui::shell::new_session::worktree_fixture),
        Scenario::OlderNewSession => Some(app_ui::shell::new_session::older_worktree_fixture),
        Scenario::BrowseFolders => Some(app_ui::shell::new_session::browse_fixture),
        Scenario::GithubSession => Some(app_ui::shell::new_session::github_fixture),
        Scenario::StartPackages => Some(app_ui::shell::new_session::packages_fixture),
        _ => None,
    };
    if let Some(fixture) = session_sheet {
        app.perf_show_new_session(fixture());
    }
    if scenario == Scenario::CrewDispatch {
        app.perf_show_crew_dispatch();
    }
    if matches!(scenario, Scenario::ChatGit | Scenario::ChatGitConflict) {
        app.perf_show_chat_git(scenario == Scenario::ChatGitConflict);
    }
    if matches!(scenario, Scenario::History | Scenario::Visibility) {
        app.perf_show_history(scenario == Scenario::Visibility);
    }
    let search_needle = b"Conversation";
    if scenario == Scenario::SessionList {
        app.app.shell_mut().navigate(app_ui::parse("/sessions?group=machine").unwrap());
        app.settle_redraw();
        app.perf_set_build_search(search_needle);
    }
    if let Scenario::Project(section) = scenario {
        app.perf_show_project(section);
    }
    if scenario == Scenario::Usage {
        app.perf_show_usage();
        app.ui.set_a11y(true);
    }
    if matches!(scenario, Scenario::Machines | Scenario::Machine | Scenario::OlderMachine) {
        app.perf_show_machines(scenario != Scenario::Machines, scenario == Scenario::OlderMachine);
    }
    if matches!(scenario, Scenario::Settings | Scenario::SettingsPush | Scenario::OlderSettings | Scenario::SystemRetry) {
        app.perf_show_settings(scenario == Scenario::SettingsPush);
    }
    if scenario == Scenario::SettingsPush {
        app.app.shell_mut().navigate(app_ui::parse("/system#notifications").unwrap());
    }
    if scenario == Scenario::OlderSettings {
        app.app.shell_mut().system.settings.defaults.loaded(Err(app_core::client::ErrorKind::NeedsUpdate.into()));
    }
    if scenario == Scenario::SettingsTheme {
        app.perf_show_dark_settings()?;
    }
    if scenario == Scenario::PublicAccess {
        app.perf_show_public_access();
    }
    if let Scenario::Problems(detail) = scenario {
        app.perf_show_problems(detail);
    }
    if scenario == Scenario::VaultSecret {
        app.perf_show_vault_secret();
    }
    if scenario == Scenario::VaultReturn {
        app.perf_show_settings_pane(app_ui::settings::Pane::Vault);
        app.app.shell_mut().navigate(app_ui::parse("/system?callback=denied#vault").unwrap());
    }
    if let Scenario::OmpModels(older) = scenario {
        app.perf_show_omp_models(older);
    }
    if scenario == Scenario::SystemRetry {
        app.app.shell_mut().alerts.hud_retry_failure(
            "The gateway hasn't confirmed the outcome.", Some("fixture-trace".into()), 1,
            app_ui::shell::HudRetry::System(1),
        );
    }
    if let Scenario::Pane(pane) = scenario {
        app.perf_show_settings_pane(pane);
    }
    if scenario == Scenario::OlderVault {
        use app_ui::settings::Pane;
        app.perf_show_settings_pane(Pane::Vault);
        let settings = &mut app.app.shell_mut().system.settings;
        settings.panes.needs_update_fixture();
        settings.shared_agents = Some(Err(app_core::client::ErrorKind::NeedsUpdate.into()));
    }
    if let Scenario::Crew(name, path) = scenario {
        app.perf_show_crew(path);
        if name == "crew-menu" {
            app.app.shell_mut().crew.perf_thread_search("review");
            app.app.shell_mut().crew.perf_thread_menu();
            app.ui.set_a11y(true);
        }
        if name == "crew-asks" {
            app.crew_fixture_asks = crate::system_data::crew_ask_fixture();
        }
        if name == "crew-choice" {
            app.crew_fixture_asks = crate::system_data::crew_choice_fixture();
        }
        if name == "crew-offline" {
            app.app.shell_mut().crew.thread_read_failed("fixture-thread".into(), "This thread’s machine is offline");
        }
    }
    present_fixture(&mut app, &mut window)?;
    let images = (scenario == Scenario::ImageCache)
        .then(|| image_cache::load(&mut app, &mut window))
        .transpose()?;
    if scenario == Scenario::Transcript(false) {
        pxui::testing::find(&app.ui, Role::MenuItem, "Copy")
            .ok_or("The transcript row menu was absent on the initial frame")?;
        app.events.clear();
        app.events.extend([Event::KeyPressed(Key::Escape), Event::KeyReleased(Key::Escape)]);
        let time = window.time();
        app.frame(&mut window, time, true)?;
        app.events.clear();
        // The closed menu fades first.
        app.frame(&mut window, time + 1.0, true)?;
        if pxui::testing::find(&app.ui, Role::MenuItem, "Copy").is_some() {
            return Err("The transcript row menu did not close before selection".into());
        }
        let label = app.ui.a11y_nodes().iter().find(|node| app.ui.a11y_name_of(node) == "Check the build output")
            .ok_or("The transcript selection fixture was absent")?;
        app.ui.inject_a11y(&[pxui::A11yAction { id: label.id, action_code: 64, end: 5, ..Default::default() }]);
        present_fixture(&mut app, &mut window)?;
        if !app.ui.a11y_nodes().iter().any(|node| app.ui.a11y_name_of(node) == "Check the build output" && node.selection == [0, 5]) {
            return Err("The transcript did not retain the selected text".into());
        }
        app.ui.set_a11y(false);
    }
    if matches!(scenario, Scenario::Crew("crew-menu", _)) {
        pxui::testing::find(&app.ui, Role::MenuItem, "Agent settings…")
            .ok_or("The Crew thread menu was absent on the initial frame")?;
        app.ui.set_a11y(false);
    }
    if scenario == Scenario::EventLoss {
        pxui::testing::find(&app.ui, Role::Label, "live updates paused")
            .ok_or("The live-events banner was absent on the initial frame")?;
        app.ui.set_a11y(false);
    }
    let now = window.time();
    let mut terminal = (scenario == Scenario::Terminal)
        .then(terminal::Burst::start)
        .transpose()?;
    if terminal.is_some() {
        terminal::check_throughput()?;
    }
    for index in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        if index == WARMUP_FRAMES
            && matches!(
                scenario,
                Scenario::Check | Scenario::IdleFixture | Scenario::Memory
            )
        {
            app.settle_redraw();
        }
        let time = if matches!(scenario, Scenario::FixtureChatStream | Scenario::FixtureLongChatStream) {
            now + index as f64 * 30.0 / 181.0
        } else if scenario == Scenario::MixedChatStream {
            // Rows arrive still in the first moments of an opened chat: skip them, so the warm-up fills the pool of arriving views.
            now + index.min(1) as f64 * 2.0 + index as f64 / 60.0
        } else if matches!(scenario, Scenario::Crew(..)) {
            // A counting clock shapes each digit once: the warm-up lasts long enough to show them all.
            now + index.min(WARMUP_FRAMES) as f64 / 6.0 + index.saturating_sub(WARMUP_FRAMES) as f64 / 60.0
        } else {
            now + index as f64 / 60.0
        };
        let measured = index >= WARMUP_FRAMES;
        // The last frame names its allocations; the p99 columns leave out the slowest frame.
        let _sites = (index + 1 == WARMUP_FRAMES + MEASURED_FRAMES).then(mem_sys::warm_scope);
        if scenario == Scenario::TextTyping && index == WARMUP_FRAMES {
            typing_start = app
                .app
                .shell()
                .chat
                .as_ref()
                .expect("fixture chat")
                .draft_bytes();
        }
        if measured && matches!(scenario, Scenario::IdleFixture | Scenario::Memory) {
            if index == WARMUP_FRAMES && app.ui.repaint_at().is_some_and(|at| at < now + 6.0 * MEASURED_FRAMES as f64) {
                return Err("Idle workload entered measurement with a repaint pending".into());
            }
            app.events.clear();
            mem_sys::local_reset();
            let idle_time =
                now + WARMUP_FRAMES as f64 / 60.0 + 6.0 * (index - WARMUP_FRAMES + 1) as f64;
            frames += usize::from(app.frame(&mut window, idle_time, false)?.is_some());
            allocs += mem_sys::local_alloc_count();
            continue;
        }

        if scenario == Scenario::SessionList && index + 20 >= WARMUP_FRAMES {
            let query = if index % 2 == 0 { search_needle.as_slice() } else { b"Conversatio" };
            app.perf_set_build_search(query);
            app.events.clear();
            let wall_start = std::time::Instant::now();
            mem_sys::local_reset();
            let start = thread_cpu_time_ns().map_err(|error| error.to_string())?;
            let outcome = app
                .frame_warm_build_list(&mut window, time, true)?
                .expect("forced warm build frame");
            let end = thread_cpu_time_ns().map_err(|error| error.to_string())?;
            if measured {
                let sample = index - WARMUP_FRAMES;
                allocs += mem_sys::local_alloc_count();
                app_allocs += mem_sys::own(mem_sys::COUNT_LOCAL_ALLOCS);
                frames += usize::from(outcome.presented);
                build[sample] = outcome.build_ns;
                frame[sample] = end - start;
                present_wall[sample] = wall_start.elapsed().as_nanos() as u64;
                wall[sample] = present_wall[sample].saturating_sub(outcome.acquire_ns);
            }
            continue;
        }
        if let Some(stream) = &mut stream {
            stream.advance(index, WARMUP_FRAMES + MEASURED_FRAMES)?;
        }
        let terminal_damage = terminal
            .as_mut()
            .map(|burst| burst.frame(index))
            .transpose()?;
        let chunk = (scenario == Scenario::TextTyping
            && (index == 3 || measured && index % 2 == 0))
            .then(|| "hello rust".to_owned());
        let wall_start = std::time::Instant::now();
        mem_sys::local_reset();
        let start = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        let before_layouts = app.ui.text_layout_count();
        if let Some(damage) = terminal_damage {
            app.update_terminal(damage)?;
        }
        if !app.pump(&mut window)? {
            return Err("Window closed before performance measurement finished".into());
        }
        // Drive the fixture from synthetic input regardless of other desktop activity.
        app.events.clear();
        if scenario == Scenario::Terminal {
            match index % 20 {
                6 | 8 => app.events.extend([
                    Event::KeyPressed(Key::Ctrl),
                    Event::KeyPressed(Key::KeyChar('\u{60}')),
                ]),
                7 | 9 => app.events.extend([
                    Event::KeyReleased(Key::KeyChar('\u{60}')),
                    Event::KeyReleased(Key::Ctrl),
                ]),
                _ => {}
            }
        }
        if let Some(chart) = usage_chart {
            let fraction = (index % 7) as f64 / 6.0;
            let x = f64::from(chart.x + 2.0) + f64::from(chart.w - 4.0) * fraction;
            app.events
                .push(input::Event::PointerMoved((x, f64::from(chart.y + 8.0))));
        }
        if scenario == Scenario::TextTyping {
            match index {
                1 => app
                    .events
                    .push(Event::PointerPressed(MouseButton::LeftButton, point)),
                2 => app
                    .events
                    .push(Event::PointerReleased(MouseButton::LeftButton, point)),
                _ => {}
            }
        }
        let editing = chunk.is_some();
        if let Some(text) = chunk {
            if measured {
                typed += text.len();
            }
            app.events.push(Event::TextInput(text.into()));
        }
        if app
            .app
            .shell()
            .chat
            .as_ref()
            .is_some_and(|chat| chat.scroll_handle().is_some())
        {
            match scenario {
                Scenario::LongChat => {
                    perf_chat::scroll(&mut app, index);
                }
                Scenario::Fling => {
                    app.events.push(Event::PointerMoved((600.0, 400.0)));
                    app.events.push(Event::Scrolled((0.0, -180.0)));
                }
                _ => {}
            }
        }
        if scenario == Scenario::Review {
            if let Some(list) = app
                .app
                .shell()
                .chat
                .as_ref()
                .and_then(|chat| chat.review_scroll_handle())
            {
                app.ui
                    .set_scroll_offset(&list, 100_000.0 * index as f32 / 181.0);
            }
        }
        let outcome = app.frame(&mut window, time, true)?.expect("forced frame");
        if scenario == Scenario::Terminal && app.terminal_open() && index % 20 != 8 {
            app.terminal_grid()
                .ok_or_else(|| format!("Terminal viewport has no grid on frame {index}"))?;
        }
        let end = thread_cpu_time_ns().map_err(|error| error.to_string())?;
        let allocations = mem_sys::local_alloc_count();
        if scenario == Scenario::Loading && index == WARMUP_FRAMES - 1 {
            for label in ["Loading conversation", "Loading older chats", "Loading earlier messages"] {
                if pxui::testing::find(&app.ui, Role::StatusBar, label).is_none() {
                    return Err(format!("Missing {label} from the warm loading frame"));
                }
            }
        }
        if scenario == Scenario::Usage && index == 0 {
            usage_chart = Some(
                pxui::testing::find(&app.ui, Role::Group, "Output tokens by CLI over the period")
                    .ok_or("Usage chart is missing from the performance frame")?,
            );
        }
        if scenario == Scenario::Check && index == 0 {
            if let Some(anchor) = pxui::testing::find(&app.ui, Role::Button, "Crew")
                .or_else(|| pxui::testing::find(&app.ui, Role::Label, "Build list"))
            {
                point = (
                    (anchor.x + anchor.w / 2.0) as f64,
                    (anchor.y + anchor.h / 2.0) as f64,
                );
            }
        }
        if scenario == Scenario::Terminal && app.terminal_open() == matches!(index % 20, 6 | 7) {
            return Err(format!("Unexpected panel state on terminal frame {index}"));
        }
        let editor_allocations = if editing {
            pxui::library_counter(mem_sys::COUNT_LOCAL_ALLOCS)
        } else {
            0
        };
        if scenario == Scenario::TextTyping && index == 0 {
            let field = pxui::testing::find(&app.ui, Role::TextArea, "Message")
                .ok_or("Performance workload could not find the message composer")?;
            point = (
                (field.x + field.w / 2.0) as f64,
                (field.y + field.h / 2.0) as f64,
            );
        }
        if measured {
            let sample = index - WARMUP_FRAMES;
            frames += usize::from(outcome.presented);
            build[sample] = outcome.build_ns;
            build_passes[sample] = outcome.build_passes;
            prepare[sample] = outcome.prepare_ns;
            finish[sample] = outcome.finish_ns;
            frame[sample] = end - start;
            present_wall[sample] = wall_start.elapsed().as_nanos() as u64;
            wall[sample] = present_wall[sample].saturating_sub(outcome.acquire_ns);
            app_allocs += mem_sys::own(mem_sys::COUNT_LOCAL_ALLOCS);
            allocs += allocations - editor_allocations;
            pxui_edit_allocs += editor_allocations;
            if stream.is_some() {
                ui_layouts += app.ui.text_layout_count() - before_layouts;
            }
        }
    }

    let (name, expected) = match scenario {
        Scenario::Check => ("check", MEASURED_FRAMES),
        Scenario::IdleFixture => ("idle-fixture", 0),
        Scenario::SessionList => ("session-list", MEASURED_FRAMES),
        Scenario::History => ("build-history", MEASURED_FRAMES),
        Scenario::NewSession => ("new-session", MEASURED_FRAMES),
        Scenario::OlderNewSession => ("older-new-session", MEASURED_FRAMES),
        Scenario::BrowseFolders => ("browse-folders", MEASURED_FRAMES),
        Scenario::GithubSession => ("github-session", MEASURED_FRAMES),
        Scenario::StartPackages => ("start-packages", MEASURED_FRAMES),
        Scenario::ChatGit => ("chat-git", MEASURED_FRAMES),
        Scenario::ChatGitConflict => ("chat-git-conflict", MEASURED_FRAMES),
        Scenario::CrewDispatch => ("crew-dispatch", MEASURED_FRAMES),
        Scenario::Visibility => ("session-visibility", MEASURED_FRAMES),
        Scenario::Palette => ("palette", MEASURED_FRAMES),
        Scenario::SessionMenu => ("session-menu", MEASURED_FRAMES),
        Scenario::SessionMove => ("session-move", MEASURED_FRAMES),
        Scenario::Loading => ("loading", MEASURED_FRAMES),
        Scenario::Gateway(name) => (name, MEASURED_FRAMES),
        Scenario::EventLoss => ("live-events-paused", MEASURED_FRAMES),
        Scenario::Memory => ("memory", 0),
        Scenario::Terminal => ("terminal", MEASURED_FRAMES),
        Scenario::ColdStart { .. } | Scenario::ChatStream | Scenario::HistoryPrepend => unreachable!(),
        Scenario::Project(section) => (section.scenario(), MEASURED_FRAMES),
        Scenario::Usage => ("usage", MEASURED_FRAMES),
        Scenario::Machines => ("machines", MEASURED_FRAMES),
        Scenario::Machine => ("machine", MEASURED_FRAMES),
        Scenario::Settings => ("settings", MEASURED_FRAMES),
        Scenario::SettingsPush => ("settings-push", MEASURED_FRAMES),
        Scenario::SettingsTheme => ("settings-theme", MEASURED_FRAMES),
        Scenario::PublicAccess => ("public-access", MEASURED_FRAMES),
        Scenario::Problems(false) => ("problems", MEASURED_FRAMES),
        Scenario::Problems(true) => ("problem-detail", MEASURED_FRAMES),
        Scenario::VaultSecret => ("vault-secret", MEASURED_FRAMES),
        Scenario::VaultReturn => ("vault-return", MEASURED_FRAMES),
        Scenario::OmpModels(false) => ("omp-models", MEASURED_FRAMES),
        Scenario::OmpModels(true) => ("older-omp-models", MEASURED_FRAMES),
        Scenario::Pane(pane) => (pane.anchor(), MEASURED_FRAMES),
        Scenario::OlderMachine => ("older-machine", MEASURED_FRAMES),
        Scenario::OlderSettings => ("older-settings", MEASURED_FRAMES),
        Scenario::OlderVault => ("older-vault", MEASURED_FRAMES),
        Scenario::SystemRetry => ("system-retry", MEASURED_FRAMES),
        Scenario::Crew(name, _) => (name, MEASURED_FRAMES),
        Scenario::FixtureChatStream => ("fixture-chat-stream", MEASURED_FRAMES),
        Scenario::FixtureLongChatStream => ("fixture-long-chat-stream", MEASURED_FRAMES),
        Scenario::MixedChatStream => ("mixed-chat-stream", MEASURED_FRAMES),
        Scenario::Transcript(false) => ("chat-transcript", MEASURED_FRAMES),
        Scenario::Transcript(true) => ("chat-file", MEASURED_FRAMES),
        Scenario::LongChat => ("long-chat", MEASURED_FRAMES),
        Scenario::ImageCache => ("image-cache", MEASURED_FRAMES),
        Scenario::Fling => ("fling", MEASURED_FRAMES),
        Scenario::TextTyping => ("text-typing", MEASURED_FRAMES),
        Scenario::ComposerHints => ("composer-hints", MEASURED_FRAMES),
        Scenario::Requests => ("requests", MEASURED_FRAMES),
        Scenario::ChatSignIn => ("chat-sign-in", MEASURED_FRAMES),
        Scenario::Working => ("working", MEASURED_FRAMES),
        Scenario::Inspector => ("inspector", MEASURED_FRAMES),
        Scenario::QuickLook => ("quick-look", MEASURED_FRAMES),
        Scenario::Goal => ("goal", MEASURED_FRAMES),
        Scenario::Review => ("review", MEASURED_FRAMES),
    };
    if scenario == Scenario::LongChat
        && !app
            .app
            .shell()
            .chat
            .as_ref()
            .is_some_and(|chat| chat.reaches_last_row())
    {
        return Err("The long-chat workload did not reach row 10,000".into());
    }
    if scenario == Scenario::Review {
        let list = app
            .app
            .shell()
            .chat
            .as_ref()
            .and_then(|chat| chat.review_scroll_handle())
            .ok_or("Missing review diff")?;
        if app.ui.scroll(&list).settled < 90_000.0 {
            return Err("The review workload did not scroll through 5,000 lines".into());
        }
    }
    build.sort_unstable();
    frame.sort_unstable();
    wall.sort_unstable();
    present_wall.sort_unstable();
    let footprint = mem_sys::phys_footprint().ok_or("Physical footprint is unavailable")?;
    let footprint_mib = footprint as f64 / MIB as f64;
    let rss = mem_sys::resident_size().ok_or("RSS is unavailable")?;
    let rss_mib = rss as f64 / MIB as f64;
    // Sample before formatting the report, which can initialize stdout's buffer.
    let app_live_bytes = mem_sys::own(mem_sys::COUNT_LIVE);
    let pxui_live_bytes = pxui::library_counter(mem_sys::COUNT_LIVE);
    println!(
        "PERF {name} sessions={sessions} frames={frames} allocs={allocs} app_allocs={app_allocs} build_p99_ms={:.3} frame_p99_ms={:.3} work_wall_p99_ms={:.3} frame_wall_p99_ms={:.3} footprint_mib={footprint_mib:.1} rss_mib={rss_mib:.1}",
        build[98] as f64 / 1_000_000.0,
        frame[98] as f64 / 1_000_000.0,
        wall[98] as f64 / 1_000_000.0,
        present_wall[98] as f64 / 1_000_000.0,
    );
    if matches!(scenario, Scenario::Terminal | Scenario::LongChat | Scenario::FixtureChatStream | Scenario::FixtureLongChatStream | Scenario::MixedChatStream) {
        build_passes.sort_unstable();
        prepare.sort_unstable();
        finish.sort_unstable();
        println!(
            "PERF {name} build_passes_p99={} prepare_p99_ms={:.3} finish_p99_ms={:.3}",
            build_passes[98],
            prepare[98] as f64 / 1e6,
            finish[98] as f64 / 1e6
        );
    }
    if scenario == Scenario::TextTyping {
        if typing_start != 10
            || typed != 500
            || app
                .app
                .shell()
                .chat
                .as_ref()
                .map(app_ui::chat::ChatView::draft_bytes)
                != Some(typing_start + typed)
        {
            return Err("Typing workload did not insert 500 bytes".into());
        }
        println!("PERF text-typing typed={typed} pxui_edit_allocs={pxui_edit_allocs}");
    }
    if let Some((_, images)) = &images {
        images.report(rss)?;
    }
    if matches!(scenario, Scenario::Memory | Scenario::LongChat | Scenario::ImageCache) {
        let extent = window.extent();
        let (width, height) = extent.logical;
        let (drawable_width, drawable_height) = extent.drawable;
        let bytes = app.ui.bytes();
        let renderer = app.renderer_memory();
        println!(
            "MEMORY scenario={name} logical={width}x{height} drawable={drawable_width}x{drawable_height} app_live_bytes={app_live_bytes} pxui_live_bytes={pxui_live_bytes} pxui_atlas_bytes={} pxui_glyph_list_bytes={} pxui_text_undo_bytes={} atlas_texture_bytes={} retained_canvas_bytes={} drawable_bytes={}",
            bytes.atlas,
            bytes.glyph_lists,
            bytes.text_undo,
            renderer.atlas_texture_bytes,
            renderer.retained_canvas_bytes,
            renderer.drawable_bytes,
        );
        // Keep the settled window alive while a profiler reads the process map.
        if std::env::var_os("AGENTPACK_APP_MEMORY_PROBE_WAIT").is_some() {
            use std::io::Read;
            let _ = std::io::stdin().read(&mut [0]);
        }
    }
    let streams = stream.is_some();
    if let Some(stream) = stream {
        println!("PERF {name} ui_layouts={ui_layouts}");
        // The mixed turn passes 64 steps, where its list of step rows doubles once.
        let turn_growth = u64::from(scenario == Scenario::MixedChatStream);
        if app_allocs != 0 { print_allocation_sites(name); }
        if !stream.finished(&app, WARMUP_FRAMES + MEASURED_FRAMES)
            || ui_layouts != 0
            || app_allocs > turn_growth
            || allocs > chat_stream::BUFFER_GROWTH
        {
            return Err(format!(
                "Fixture stream requires every update, zero UI layouts, at most {turn_growth} app allocations and {} in pxui",
                chat_stream::BUFFER_GROWTH
            ));
        }
    }
    if scenario == Scenario::FixtureLongChatStream && build_passes[98] != 1 {
        return Err("The long fixture stream requires one build at p99".into());
    }
    if frames != expected || allocs != 0 && !streams {
        print_allocation_sites(name);
        return Err(format!(
            "Performance workload {name} expected {expected} frames and zero allocations"
        ));
    }
    if matches!(
        scenario,
        Scenario::SessionList | Scenario::FixtureChatStream | Scenario::FixtureLongChatStream | Scenario::MixedChatStream
            | Scenario::LongChat | Scenario::Fling
    )
    {
        // Waiting for the display to release a drawable (16 ms at 60 Hz) is not frame work.
        let (build_limit, cpu_limit) = match scenario {
            Scenario::SessionList => (2_500_000, 3_500_000),
            // Unpaced: a line is added about every three frames. The owner set these on 2026-12-23.
            Scenario::FixtureChatStream | Scenario::FixtureLongChatStream | Scenario::MixedChatStream => (2_500_000, 4_000_000),
            _ => (CHAT_BUILD_LIMIT, CHAT_CPU_LIMIT),
        };
        check_chat_frame_budget(name, build_limit, cpu_limit, build[98], frame[98], wall[98])?;
    }
    if scenario == Scenario::Terminal && wall[98] >= 8_000_000 {
        return Err("Terminal frame work wall p99 exceeded 8 ms".into());
    }
    if scenario == Scenario::Memory {
        check_memory("idle", footprint, IDLE_LIMIT)?;
    }
    if scenario == Scenario::IdleFixture {
        chat_stream::check_idle_wake(&mut app, &mut window)?;
    }
    if scenario == Scenario::LongChat {
        check_memory("long-chat", footprint, LONG_CHAT_LIMIT)?;
    }
    Ok(())
}

impl Scenario {
    fn store(self, store: Store) -> Store {
        if matches!(
            self,
            Self::Check | Self::IdleFixture | Self::Project(_)
        ) {
            return store;
        }
        if matches!(
            self,
            Self::Terminal
                | Self::ChatGit
                | Self::ChatGitConflict
                | Self::CrewDispatch
                | Self::Palette
                | Self::SessionMenu
                | Self::SessionMove
        ) {
            return app_core::fixtures::store();
        }
        if self == Self::Memory {
            // Nothing works, so nothing moves: this measures an app at rest.
            let mut store = app_core::fixtures::store_with_session_rows(1000);
            for row in &mut store.sessions { if &*row.conversation_state != "needs_you" { row.conversation_state = "idle".into(); } }
            return store;
        }
        if self == Self::SessionList {
            let mut store = app_core::fixtures::store_with_session_rows(1000);
            let parent = store.sessions[0].id.clone();
            let node = store.sessions[0].node_id.clone();
            for row in &mut store.sessions[1..=4] {
                row.parent_id = parent.clone();
                row.node_id = node.clone();
                row.transport = "acp".into();
            }
            return store;
        }
        let mut store = app_core::fixtures::store();
        if self == Self::ComposerHints {
            use app_core::store::{ConfigChoice, ConfigKind, ConfigRole, ConfigSetting};
            for (id, name, role, choices) in [
                ("model", "Model", ConfigRole::Model, ["Fast", "Thorough"]),
                ("effort", "Reasoning effort", ConfigRole::Effort, ["High", "Extra high"]),
            ] {
                store.chats[0].config.push(ConfigSetting {
                    id: id.into(), name: name.into(), role,
                    kind: ConfigKind::Choice { selected: 0, choices: choices.into_iter().map(|name| ConfigChoice {
                        id: name.into(), name: name.into(), group: "".into(), unavailable: false, disabled_reason: None, dangerous: false,
                    }).collect() },
                });
            }
        }
        if matches!(self, Self::Requests | Self::Inspector) {
            return store;
        }
        if self == Self::ChatSignIn {
            use app_core::store::{Request, RequestKind, RequestOption};
            store.chats[0].requests = vec![Request {
                id: "claude".into(),
                kind: RequestKind::SignIn,
                title: "Sign in to continue this chat.".into(),
                options: vec![RequestOption {
                    id: "console".into(),
                    label: "Claude Console".into(),
                    primary: true,
                    ..Default::default()
                }],
                ..Default::default()
            }];
            return store;
        }
        store.chats[0].requests.clear();
        if self == Self::Working {
            store.chats[0].working = true;
        }
        if self == Self::Review {
            store.chats[0].diffs = app_core::review::files(
                &[app_core::review::DiffBlock {
                    path: "review.txt",
                    before: "",
                    after: &"Fixture diff line\n".repeat(5_000),
                    turn: 1,
                    row: 1,
                }],
                "",
            );
        }
        let count = if matches!(self, Self::LongChat | Self::Fling | Self::ImageCache) {
            10_000
        } else {
            1
        };
        perf_chat::messages(&mut store, count);
        store
    }
}

fn history_prepend() -> Result<(), String> {
    use app_core::conversation::{Kind, Row};
    use app_ui::{chat::LiveRows, SessionQuery};
    use pxui::{FrameIn, Node, Ui};

    mem_sys::set_peer(pxui::library_counter);
    app_ui::Theme::read_fonts(|path| std::fs::read(path).ok());
    let mut ui = Ui::new(&app_ui::Theme::ui_desc()).map_err(|error| error.to_string())?;
    let mut view = LiveRows::default();
    let images = pxui::images::Images::default();
    let store = Store::default();
    let query = SessionQuery::default();
    let row = |id| Row { id, kind: Kind::User, text: "Fixture message".into(), ..Default::default() };
    let recent: Vec<_> = (100..150).map(row).collect();
    let earlier: Vec<_> = (1..100).map(row).collect();
    let render = |view: &mut LiveRows, ui: &mut Ui, earlier: &[Row]| -> Result<bool, String> {
        let prepended = view.prepare(earlier, &recent, "");
        ui.frame(&FrameIn::new(500.0, 360.0), &mut |ui| {
            ui.column(Node::column().h_px(320.0), |ui| {
                view.draw(ui, earlier, &recent, &images, &store, Some(("fixture", "chat", &query)));
            });
        }).map_err(|error| error.to_string())?;
        view.finish(ui);
        Ok(prepended)
    };
    for _ in 0..8 { render(&mut view, &mut ui, &[])?; }
    if !render(&mut view, &mut ui, &earlier)? {
        return Err("The earlier history page did not reach the measured transcript".into());
    }
    for _ in 0..WARMUP_FRAMES { render(&mut view, &mut ui, &earlier)?; }
    let mut allocs = 0;
    for _ in 0..MEASURED_FRAMES {
        mem_sys::local_reset();
        render(&mut view, &mut ui, &earlier)?;
        allocs += mem_sys::local_alloc_count();
    }
    println!("PERF history-prepend frames={MEASURED_FRAMES} allocs={allocs}");
    if allocs == 0 { Ok(()) } else { Err("The measured transcript allocated after prepending history".into()) }
}

/// Prints where the app allocated in the last measured frame, most frequent first.
fn print_allocation_sites(name: &str) {
    let mut sites = std::collections::BTreeMap::<String, usize>::new();
    for report in mem_sys::take_reports() {
        let calls = report.lines()
            .filter_map(|line| line.trim().strip_prefix("at ")?.split_once("/app_")
                .map(|(_, at)| at.rsplit_once(':').map_or(at, |(line, _)| line)))
            .take(3).collect::<Vec<_>>().join(" < ");
        *sites.entry(calls).or_default() += 1;
    }
    let mut sites = sites.into_iter().collect::<Vec<_>>();
    sites.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (site, count) in sites {
        println!("ALLOC {name} {count} {site}");
    }
}
