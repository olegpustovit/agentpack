#[cfg(target_os = "macos")]
use crate::apple::{
    menu::{MenuAction, MenuBar},
    notify, service, sparkle,
};
use crate::live_view::{self, LiveView};
use crate::image_worker::AttachmentTarget;
use crate::runtime::Runtime;
use crate::startup::{Connection, Probe, Ready, Setup, SignOutWorker};
use app_core::auth::Auth;
use app_core::preferences::ThemePreference;
use app_core::store::Store;
#[cfg(feature = "fixtures")]
use app_core::terminal::{GridSize, TermDamage, Terminal};
#[cfg(feature = "fixtures")]
use app_ui::chat::ChatView;
use app_ui::terminal::PanelIntent;
use app_ui::{AppUi, Route, Theme};
use pxui::{Appearance, FrameIn, Ui};
#[cfg(target_os = "macos")]
use pxui_host::MetalWarmup;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use pxui_host::Accessibility;
use pxui_host::{ClipboardMedia, DialogKind, Events, Graphics, Platform, Window};

pub(super) struct App {
    graphics: Graphics,
    pub(super) ui: Ui,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) accessibility: Accessibility,
    platform: Platform,
    #[cfg(target_os = "macos")]
    menu: Option<MenuBar>,
    /// The window's title bar, drawn behind by the page, and its height (0 in full screen).
    #[cfg(target_os = "macos")]
    title_bar: (Option<pxui_host::Chrome>, f32),
    pub(super) events: Vec<input::Event>,
    #[cfg(target_os = "linux")]
    linux_links: Option<std::sync::mpsc::Receiver<Route>>,
    wire: Events,
    pub(super) store: Store,
    pub(super) app: AppUi,
    theme: Theme,
    theme_preference: ThemePreference,
    theme_config: Option<std::path::PathBuf>,
    terminal_sizes: app_core::preferences::TerminalSizes,
    /// The count on the Dock icon.
    #[cfg(target_os = "macos")]
    badge: usize,
    runtime: Option<Runtime>,
    pending_runtime: Option<PendingRuntime>,
    startup_focus: bool,
    startup_visible: bool,
    connection: Option<Connection>,
    sign_outs: SignOutWorker,
    image_namespace: usize,
    // The host uses one delivery revision across worker generations and fixture uploads.
    image_delivery: u64,
    live_view: LiveView,
    attachment_dialog: Option<(i64, AttachmentTarget)>,
    clipboard_target: Option<AttachmentTarget>,
    crew_view: LiveView,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    crew_fixture: crate::system_data::CrewFeed,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) crew_fixture_asks: Vec<app_ui::crew::Ask>,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    loading_fixture: bool,
    #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
    pub(super) stream: Option<crate::perf_chat::chat_stream::Stream>,
    text_worker: Option<pxui::TextWorker>,
    redraw: bool,
}

struct PendingRuntime {
    setup: Setup,
    ready: Ready,
    account: Box<str>,
    at: f64,
}

pub(super) struct Frame {
    pub(super) presented: bool,
    #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
    pub(super) acquire_ns: u64,
    #[cfg(all(any(target_os = "macos", target_os = "ios", target_os = "linux"), feature = "counting"))]
    pub(super) build_ns: u64,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) build_passes: usize,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) prepare_ns: u64,
    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) finish_ns: u64,
}

impl App {
    pub(super) fn open(window: &mut Window, store: Store, theme_config: Option<std::path::PathBuf>) -> Result<Self, String> {
        let theme_preference = theme_config.as_deref().map_or_else(ThemePreference::default, ThemePreference::load);
        let platform = Platform::new(window);
        let theme = Theme::open(dark_theme(theme_preference, platform.appearance()))?;
        Theme::read_fonts(|path| std::fs::read(path).ok());
        let mut ui = Ui::new(&Theme::ui_desc()).map_err(|error| error.to_string())?;
        theme.apply(&mut ui).map_err(|e| e)?;
        // Emoji and the scripts the bundled faces lack.
        // shortcut: not on iOS, whose emoji images are in Apple's own `emjc` format and would draw as blanks; enable once pxui reads it.
        #[cfg(not(target_os = "ios"))]
        let _ = ui.text_service().enable_system_fonts();
        #[cfg(target_os = "macos")]
        let mut graphics = Graphics::open_direct(window, &mut ui).map_err(|error| error.to_string())?;
        #[cfg(not(target_os = "macos"))]
        let mut graphics = Graphics::open(window, &mut ui).map_err(|error| error.to_string())?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let accessibility = Accessibility::open(window).map_err(|error| error.to_string())?;
        graphics.set_image_byte_limit(24 * 1024 * 1024).map_err(|error| error.to_string())?;
        // Before the first picture: a change of limits drops every loaded one.
        graphics.configure_images(window.scale() as f32, pxui::images::MAX_SIDE).map_err(|error| error.to_string())?;
        let route = Route::Sessions { filters: Default::default() };
        let mut app = AppUi::new(route);
        let terminal_sizes = theme_config.as_deref().map(app_core::preferences::load_terminal_sizes).unwrap_or_default();
        app.shell_mut().terminal.set_sizes(terminal_sizes);
        app.shell_mut().build.set_folded(theme_config.as_deref().map(app_core::preferences::load_folded).unwrap_or_default());
        let mut sign_outs = SignOutWorker::default();
        if let Some(data) = &theme_config {
            if sign_outs.start(Some(data.clone())).is_err() {
                eprintln!("Couldn't start gateway sign-out worker");
            }
        }
        #[cfg(target_os = "macos")]
        let chrome = window.token().ok().and_then(|layer| pxui_host::Chrome::open(layer, (480.0, 400.0)).ok());
        Ok(Self {
            graphics,
            ui,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            accessibility,
            platform,
            #[cfg(target_os = "macos")]
            menu: None,
            #[cfg(target_os = "macos")]
            title_bar: (chrome, -1.0),
            events: Vec::with_capacity(input::EVENT_RESERVE),
            #[cfg(target_os = "linux")]
            linux_links: None,
            wire: Events::default(),
            store,
            app,
            theme,
            theme_preference,
            theme_config,
            terminal_sizes,
            #[cfg(target_os = "macos")]
            badge: 0,
            runtime: None,
            pending_runtime: None,
            startup_focus: false,
            startup_visible: true,
            connection: None,
            sign_outs,
            image_namespace: 0,
            image_delivery: 0,
            live_view: LiveView::default(),
            attachment_dialog: None,
            clipboard_target: None,
            crew_view: LiveView::default(),
            #[cfg(all(target_os = "macos", feature = "counting"))]
            crew_fixture: Default::default(),
            #[cfg(all(target_os = "macos", feature = "counting"))]
            crew_fixture_asks: Vec::new(),
            #[cfg(all(target_os = "macos", feature = "counting"))]
            loading_fixture: false,
            #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
            stream: None,
            text_worker: None,
            redraw: true,
        })
    }

    #[cfg(all(any(target_os = "macos", target_os = "ios"), feature = "counting"))]
    pub(super) fn open_first_chat(&mut self) -> Result<(), String> {
        let first = self.store.chats.first();
        if let Some(row) = first.and_then(|chat| {
            self.store
                .sessions
                .iter()
                .find(|row| row.id == chat.session_id)
        }) {
            self.app.shell_mut().navigate(Route::Session {
                machine: row.node_id.clone(),
                id: row.id.clone(),
                filters: Default::default(),
            });
        }
        self.prepare_chat()
    }

    fn prepare_chat(&mut self) -> Result<(), String> {
        #[cfg(feature = "fixtures")]
        if self.runtime.is_none() && matches!(self.app.shell().route, Route::System { .. }) && !self.app.shell().system.has_usage() {
            self.app.shell_mut().system.set_usage(app_ui::system::usage_fixture());
        }
        let Route::Session { .. } = &self.app.shell().route else {
            return Ok(());
        };
        if self.text_worker.is_some() {
            return Ok(());
        }
        if self.runtime.is_some() {
            let worker = pxui::TextWorker::new().map_err(|error| error.to_string())?;
            self.ui
                .set_text_worker(Some(&worker))
                .map_err(|error| error.to_string())?;
            self.text_worker = Some(worker);
            return Ok(());
        }
        #[cfg(feature = "fixtures")]
        self.prepare_fixture_chat()?;
        Ok(())
    }

    #[cfg(feature = "fixtures")]
    fn prepare_fixture_chat(&mut self) -> Result<(), String> {
        let Route::Session { machine, id, .. } = &self.app.shell().route else {
            return Ok(());
        };
        if !self.store.chats.iter().any(|chat| chat.session_id == *id)
            || !self.store.sessions.iter().any(|row| {
                row.node_id == *machine && row.id == *id && row.transport.as_ref() == "acp"
            })
        {
            return Ok(());
        }
        let Some(mut chat) = ChatView::new(&self.store) else {
            return Ok(());
        };
        // Fixture images have no blob files. Feed a small RGBA sample through the host's normal upload path.
        let mut pixels = [0; 48 * 32 * 4];
        for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let gray = if (i / 48 / 8 + i % 48 / 8) % 2 == 0 {
                180
            } else {
                80
            };
            pixel.copy_from_slice(&[gray, gray, gray, 255]);
        }
        let key = pxui::images::Want::new(1, 64).expect("valid fixture image key");
        let epoch = self.graphics.images().epoch();
        self.image_delivery += 1;
        self.graphics
            .upload_image(key, epoch, self.image_delivery, Some((48, 32, &pixels)))
            .map_err(|error| error.to_string())?;
        chat.set_preview_image(self.graphics.images().get(1, "", 48.0, None));
        let worker = pxui::TextWorker::new().map_err(|error| error.to_string())?;
        self.ui
            .set_text_worker(Some(&worker))
            .map_err(|error| error.to_string())?;
        self.text_worker = Some(worker);
        self.app.shell_mut().chat = Some(chat);
        Ok(())
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_set_build_search(&mut self, bytes: &[u8]) {
        self.app.shell_mut().build.set_search_bytes(bytes);
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_new_session(&mut self, sheet: app_ui::shell::new_session::NewSheet) {
        let shell = self.app.shell_mut();
        shell.new_sheet = sheet;
        shell.navigate(app_ui::parse("/sessions?new").unwrap());
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_crew_dispatch(&mut self) {
        let session = self
            .store
            .sessions
            .iter()
            .find(|row| row.id.as_ref() == "session-fixture-00")
            .unwrap();
        let shell = self.app.shell_mut();
        shell.crew = app_ui::crew::crew_fixture();
        shell.navigate(Route::Session {
            machine: session.node_id.clone(),
            id: session.id.clone(),
            filters: Default::default(),
        });
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_chat_git(&mut self, conflict: bool) {
        let session = self
            .store
            .sessions
            .iter()
            .find(|row| row.transport.as_ref() == "acp" && !row.directory.is_empty())
            .unwrap();
        let tools = if conflict {
            app_ui::shell::session_tools::conflict_fixture(session)
        } else {
            app_ui::shell::session_tools::fixture(session)
        };
        let shell = self.app.shell_mut();
        shell.navigate(Route::Session {
            machine: session.node_id.clone(),
            id: session.id.clone(),
            filters: Default::default(),
        });
        shell.session_tools = tools;
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_history(&mut self, visibility: bool) {
        let earlier = app_core::store::SessionRow {
            id: "history-fixture".into(),
            name: "Earlier conversation".into(),
            archived_at: (!visibility).then(|| "fixture".into()),
            closed_at: visibility.then(|| "fixture".into()),
            ..Default::default()
        };
        let shell = self.app.shell_mut();
        shell.navigate(app_ui::parse("/sessions?view=history&find=conversation").unwrap());
        shell.build.finish_history(Ok("next-page".into()));
        if visibility {
            let change = app_ui::shell::visibility::Change::from_row(&earlier, false);
            shell
                .visibility
                .finish(change, Err(app_core::client::ErrorKind::Unreachable.into()));
        }
        self.store.append_history(vec![earlier]);
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_loading(&mut self) {
        let shell = self.app.shell_mut();
        shell.navigate(app_ui::parse("/sessions/fixture/slow?view=history&find=conversation").unwrap());
        assert_eq!(shell.build.take_history_request(), Some(None));
        self.loading_fixture = true;
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_project(&mut self, section: app_ui::shell::project::Section) {
        let shell = self.app.shell_mut();
        shell.navigate(Route::Project {
            machine: "fixture-desk".into(),
            folder: "/fixture/agentpack".into(),
            install: false,
            find: None,
        });
        shell.project.perf_fixture(section);
        if section == app_ui::shell::project::Section::Packages {
            shell.navigate(app_ui::parse("/sessions/project/fixture-desk/%2Ffixture%2Fagentpack?install=1&find=fi").unwrap());
        }
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_open_palette(&mut self) {
        self.app.shell_mut().open_palette();
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_open_session_menu(&mut self) {
        self.app.shell_mut().open_session_menu(&self.store.sessions[0], pxui::Point::new(30.0, 100.0));
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_open_session_move(&mut self) {
        use app_core::readers::session_actions::{MoveDestination, MovePreview};
        let row = self.store.sessions.iter().find(|row| row.transport.as_ref() == "acp" && !row.directory.is_empty()).unwrap();
        let shell = self.app.shell_mut();
        shell.open_session_move(row);
        shell.receive_session_move_preview(MovePreview {
            node: row.node_id.clone(), session: row.id.clone(), branch: "topic · 2 commits · 1 changed file".into(),
            destinations: self.store.gateways.iter().filter(|peer| peer.id != row.node_id).map(|peer| MoveDestination {
                node: peer.id.clone(), local: None, summary: "Has fixture checkout".into(), needs_update: false,
            }).collect(),
        });
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_usage(&mut self) {
        let shell = self.app.shell_mut();
        shell.system.set_usage(app_ui::system::usage_fixture());
        shell.navigate(Route::System {
            query: Default::default(),
            anchor: None,
        });
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_machines(&mut self, detail: bool, older: bool) {
        let shell = self.app.shell_mut();
        let mut rows = app_ui::system::machines_fixture();
        if older {
            if let Some(row) = rows.iter_mut().find(|row| row.gateway.id.as_ref() == "fixture-build") {
                row.needs_update = true;
                row.maintenance.update = None;
            }
        }
        shell.system.machines.replace(rows);
        shell.navigate(if detail {
            Route::Machine {
                id: "fixture-build".into(),
            }
        } else {
            Route::System {
                query: Default::default(),
                anchor: Some("machines".into()),
            }
        });
    }

    fn refresh_theme(&mut self) -> Result<(), String> {
        self.redraw |= apply_theme_preference(&mut self.theme, &mut self.ui, self.theme_preference, self.platform.appearance())?;
        Ok(())
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_dark_settings(&mut self) -> Result<(), String> {
        self.theme_preference = ThemePreference::Dark;
        self.perf_show_settings(false);
        self.refresh_theme()
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_settings(&mut self, push: bool) {
        let shell = self.app.shell_mut();
        shell.system.settings = app_ui::settings::settings_fixture();
        if push {
            use app_ui::settings::{NotificationKind, NotificationTest};
            let notifications = shell.system.settings.notifications.as_mut().unwrap();
            notifications.kind = NotificationKind::Push;
            notifications.status = "Push notifications are active";
            notifications.local_preferences = Some([true, false]);
            notifications.test = NotificationTest::Sent;
        }
        shell.navigate(Route::System {
            query: Default::default(),
            anchor: Some("settings".into()),
        });
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_public_access(&mut self) {
        use app_core::readers::system_actions::{PublicCheck, PublicReport};
        use app_ui::settings::PublicAction;

        self.perf_show_settings(false);
        let settings = &mut self.app.shell_mut().system.settings;
        let origin = settings.network.as_ref().and_then(|network| network.public.as_ref())
            .and_then(|public| public.candidate.clone()).expect("public access fixture");
        let action = PublicAction::Check(origin);
        settings.begin_public(action.clone());
        settings.finish_public(action, Ok(PublicReport {
            result: None,
            checks: vec![PublicCheck { check: "reachable".into(), ok: false, detail: "Invalid certificate".into() }],
            trace: None,
        }));
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_problems(&mut self, detail: bool) {
        use app_core::readers::problems::{Query, Status};
        use app_ui::system::problems::Response;
        let issue = app_ui::system::problems::fixture();
        let shell = self.app.shell_mut();
        let query = if detail {
            let id = issue.issue.fingerprint.clone();
            shell.system.problems.load(Query::Detail(id.clone()), Ok(Response::Detail(issue)));
            app_ui::SystemQuery { issue: Some(id), ..Default::default() }
        } else {
            shell.system.problems.load(Query::List(Status::Open), Ok(Response::List(vec![issue])));
            Default::default()
        };
        shell.navigate(Route::System { query, anchor: Some("problems".into()) });
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_settings_pane(&mut self, pane: app_ui::settings::Pane) {
        let shell = self.app.shell_mut();
        shell.system.settings.panes = app_ui::settings::panes_fixture();
        if pane == app_ui::settings::Pane::Vault {
            shell.system.settings.shared_agents = Some(Ok(app_ui::settings::shared_agents_fixture()));
        }
        if pane == app_ui::settings::Pane::Connections {
            shell.system.settings.panes.begin_connection(app_ui::settings::Connect { address: "https://build.example.test/mcp".into(), label: "Build server".into(), ..Default::default() });
            shell.system.settings.connection_state(app_ui::settings::ConnectState::Waiting);
        }
        shell.system.memory_available = true;
        shell.navigate(Route::System {
            query: Default::default(),
            anchor: Some(pane.anchor().into()),
        });
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_vault_secret(&mut self) {
        self.perf_show_settings_pane(app_ui::settings::Pane::Vault);
        self.app.shell_mut().system.settings.open_secret_fixture();
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_omp_models(&mut self, older: bool) {
        self.perf_show_settings_pane(app_ui::settings::Pane::Omp);
        self.app.shell_mut().system.settings.open_omp_models_fixture(older);
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn perf_show_crew(&mut self, path: &str) {
        let shell = self.app.shell_mut();
        shell.crew = app_ui::crew::crew_fixture();
        shell.navigate(app_ui::parse(path).expect("valid Crew fixture route"));
        self.crew_view.crew_target(&shell.route);
        if matches!(shell.route, Route::Thread { .. }) {
            let thread = &mut shell.crew.threads[0];
            thread.working = true;
            thread.needs_you = false;
            thread.working_agent = "fixture-agent".into();
            thread.activity = Some(app_ui::crew::TurnActivity {
                id: "fixture-turn".into(), agent: "fixture-agent".into(),
                elapsed: Some(12.0), step: Some("Running tests".into()), ..Default::default()
            });
            shell.crew.agents.push(app_ui::crew::Agent {
                id: "fixture-visitor".into(), name: "Visitor".into(), ..Default::default()
            });
            shell.crew.preview_addressing("fixture-thread", "@Dana review this with @Visitor");
            self.crew_fixture = crate::system_data::crew_timeline_fixture();
            if let (Some(chat), app_ui::crew::PostKind::Build { node, session, .. }) = (self.store.sessions.first(), &mut self.crew_fixture.posts[0].kind) {
                (*node, *session) = (chat.node_id.clone(), chat.id.clone());
            }
            let mut reply = app_core::conversation::Row {
                id: 6,
                text: "The focused checks passed.\n\n[Build](/sessions/fixture-desk/session-fixture-00)\n\n[Private chat](/sessions/fixture-desk/private-fixture)".into(),
                kind: app_core::conversation::Kind::Agent,
                ..Default::default()
            };
            reply.prepare_markdown(false);
            self.crew_fixture.rows.push(reply);
            self.crew_fixture.posts.push(app_ui::crew::Post { id: 6, by: "fixture-agent".into(), kind: app_ui::crew::PostKind::Reply { first: true } });
        }
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn frame_warm_build_list(
        &mut self,
        window: &mut Window,
        now: f64,
        force: bool,
    ) -> Result<Option<Frame>, String> {
        let (width, height) = window.size();
        let events = self.wire.encode(&self.events);
        let input = self.platform.frame_input(FrameIn::new(width as f32, height as f32)
            .time(now)
            .scale(window.scale() as f32)
            .events(events));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.accessibility.frame(&mut self.ui, input.wire.surface);
        if !(force
            || self.redraw
            || self.ui.wants_frame(events, now)
            || self.graphics.needs_present())
        {
            return Ok(None);
        }
        #[cfg(all(target_os = "macos", feature = "counting"))]
        let build_started = thread_cpu_time_ns()?;
        let redraw = false;
        self.ui
            .frame(&input, &mut |ui| {
                self.app.warm_build_list(ui, &self.store);
            })
            .map_err(|error| error.to_string())?;
        #[cfg(all(target_os = "macos", feature = "counting"))]
        let build_ns = thread_cpu_time_ns()? - build_started;
        let presented = if force {
            self.graphics.draw_forced(window, &self.ui, None)
        } else {
            self.graphics.draw(window, &self.ui, None)
        }
        .map_err(|error| error.to_string())?;
        if let Err(error) = self.platform.apply(window, &self.ui) {
            #[cfg(not(target_os = "ios"))]
            return Err(error.to_string());
            #[cfg(target_os = "ios")]
            warn_platform_once(&error);
        }
        self.redraw = redraw;
        Ok(Some(Frame {
            presented,
            #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
            acquire_ns: self.graphics.acquire_wall().as_nanos() as u64,
            #[cfg(all(target_os = "macos", feature = "counting"))]
            build_ns,
            build_passes: 0,
            prepare_ns: 0,
            finish_ns: 0,
        }))
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn settle_redraw(&mut self) {
        self.redraw = false;
    }

    #[cfg(feature = "fixtures")]
    pub(super) fn update_terminal(&mut self, damage: &TermDamage) -> Result<(), String> {
        self.app
            .shell_mut()
            .terminal
            .apply(&mut self.ui, damage)
            .map_err(|error| error.to_string())?;
        self.redraw = true;
        Ok(())
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn renderer_memory(&self) -> pxui_host::RendererMemory {
        self.graphics.renderer_memory()
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn image_probe(&mut self) -> (&mut Graphics, &Ui, &mut u64) {
        (&mut self.graphics, &self.ui, &mut self.image_delivery)
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn terminal_open(&mut self) -> bool {
        self.app.shell_mut().terminal.open()
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn terminal_grid(&mut self) -> Option<GridSize> {
        self.app.shell_mut().terminal.grid(&self.ui)
    }

    #[cfg(feature = "fixtures")]
    pub(super) fn show_fixture_terminal(&mut self, full: bool) -> Result<(), String> {
        let session = if full {
            "session-fixture-05"
        } else {
            "session-fixture-00"
        };
        let row = self
            .store
            .sessions
            .iter()
            .find(|row| row.id.as_ref() == session)
            .ok_or("Terminal fixture session is missing")?;
        self.app.shell_mut().navigate(Route::Session {
            machine: row.node_id.clone(),
            id: row.id.clone(),
            filters: Default::default(),
        });
        let mut terminal = Terminal::new(GridSize::DEFAULT);
        let mut damage = TermDamage::default();
        terminal.ingest(b"$ echo Agentpack\r\nAgentpack\r\n$ ");
        terminal.snapshot(&mut damage);
        self.update_terminal(&damage)
    }

    fn handle_terminal_intent(&mut self, _fixtures: bool) -> Result<(), String> {
        match self.app.shell_mut().terminal.take_intent() {
            #[cfg(feature = "fixtures")]
            Some(PanelIntent::OpenChild(_)) if _fixtures => self.show_fixture_terminal(false),
            #[cfg(feature = "fixtures")]
            Some(PanelIntent::OpenAsSession) if _fixtures => self.show_fixture_terminal(true),
            Some(
                intent @ (PanelIntent::Toggle | PanelIntent::OpenChild(_) | PanelIntent::SelectChild(_) | PanelIntent::CloseChild(_) | PanelIntent::OpenAsSession | PanelIntent::Retry),
            ) => {
                if let Some(runtime) = &mut self.runtime {
                    runtime.sync_terminal(&self.store, self.app.shell_mut());
                    runtime.terminal_intent(intent, &self.store, self.app.shell_mut());
                    self.redraw = true;
                    return Ok(());
                }
                if intent == PanelIntent::Toggle { return Ok(()); }
                self.app
                    .shell_mut()
                    .alerts
                    .banner_info("Terminal connection is unavailable");
                self.redraw = true;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(super) fn pump(&mut self, window: &mut Window) -> Result<bool, String> {
        self.events.clear();
        let open = self
            .platform
            .pump(window, &mut self.events)
            .map_err(|error| error.to_string())?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if let Some(error) = window.take_failure() {
            #[cfg(target_os = "macos")]
            return Err(error);
            #[cfg(target_os = "ios")]
            warn_platform_once(&error);
        }
        if !open {
            return Ok(false);
        }
        self.refresh_theme()?;
        // UIKit supplies the authoritative pause/resume state on the iOS callback.
        #[cfg(target_os = "ios")]
        self.events.retain(|event| !matches!(event, input::Event::VisibilityChanged(_)));
        self.handle_host_events(window)
    }

    fn attachment_error(&mut self, message: &'static str) {
        self.app
            .shell_mut()
            .alerts
            .hud_failure(message, None, self.ui.frame_index() as i64);
        self.redraw = true;
    }

    fn queue_attachments(&mut self, target: AttachmentTarget, media: ClipboardMedia) {
        let Some(runtime) = &mut self.runtime else { return; };
        let sheet = &mut self.app.shell_mut().new_sheet;
        let (budget, launch) = match &target {
            AttachmentTarget::Launch(id) => (sheet.attachment_budget(*id), true),
            AttachmentTarget::Chat(key) if key.node.is_empty() => (self.crew_view.thread_budget(&key.session), false),
            AttachmentTarget::Chat(key) if runtime.selected.as_ref() == Some(key) => (self.live_view.attachment_budget(&self.store, runtime), false),
            AttachmentTarget::Chat(_) => return,
        };
        if let Some((slots, remaining)) = budget {
            if runtime.prepare_attachments(target, media, slots, remaining) && launch {
                sheet.attachment_started();
            }
            self.redraw = true;
        }
    }

    fn pick_attachments(&mut self, window: &mut Window, target: AttachmentTarget) {
        if self.attachment_dialog.is_some() { return; }
        match window.show_dialog(&[], None, DialogKind::OpenFiles) {
            Ok(id) => self.attachment_dialog = Some((id, target)),
            Err(_) => self.attachment_error("Couldn’t open the file picker"),
        }
    }

    fn handle_host_events(&mut self, window: &mut Window) -> Result<bool, String> {
        #[cfg(not(target_os = "ios"))]
        follow_visibility(&mut self.events, self.startup_visible, window.visible().map_err(|error| error.to_string())?);
        #[cfg(target_os = "macos")]
        let mut quit = false;
        let mut refresh_service = false;
        #[cfg(target_os = "macos")]
        let mut pending_action: Option<MenuAction> = None;
        #[cfg(target_os = "linux")]
        let mut open_route = self.linux_links.as_ref().and_then(|links| links.try_iter().last());
        #[cfg(not(target_os = "linux"))]
        let mut open_route = None;
        let mut clipboard = None;
        let mut picked = None;
        let mut dropped = None;
        let launch = self.app.shell().new_sheet.attachment_target();
        let mut attachment_error = None;
        for event in &self.events {
            match event {
                #[cfg(target_os = "macos")]
                input::Event::MenuAction(id) => {
                    if let Some(action) = MenuAction::from_id(*id) {
                        if action == MenuAction::Quit {
                            quit = true;
                        } else {
                            pending_action = Some(action);
                        }
                    }
                }
                input::Event::FocusGained => {
                    self.startup_focus = true;
                    refresh_service = true;
                }
                input::Event::FocusLost => self.startup_focus = false,
                input::Event::VisibilityChanged(visible) => self.startup_visible = *visible,
                input::Event::FilesDropped { paths: Ok(paths), .. } => {
                    if let Some(target) = launch {
                        dropped = Some((AttachmentTarget::Launch(target), ClipboardMedia::Files(paths.iter().map(|path| pxui_host::FileSelection::from(path.as_str())).collect())));
                    }
                    self.redraw = true;
                }
                input::Event::ClipboardMedia(id) => {
                    if let Some(target) = self.clipboard_target.take() {
                        if let Some(media) = self.platform.take_clipboard_media(*id) {
                            clipboard = Some((target, media));
                        }
                    }
                }
                input::Event::FileDialog { id, result }
                    if self
                        .attachment_dialog
                        .as_ref()
                        .is_some_and(|(active, _)| active == id) =>
                {
                    if let Some((id, target)) = self.attachment_dialog.take() {
                        match result {
                            Ok(paths) if paths.is_empty() => {}
                            Ok(paths) => match self.platform.take_dialog_files(window, id, paths) {
                                Ok(files) => picked = Some((target, ClipboardMedia::Files(files))),
                                Err(_) => {
                                    attachment_error = Some("Couldn’t load the selected files")
                                }
                            },
                            Err(_) => attachment_error = Some("Couldn’t choose files"),
                        }
                    }
                }
                input::Event::OpenUrl(url) => {
                    open_route = deep_link(url).or(open_route);
                }
                _ => {}
            }
        }
        #[cfg(target_os = "macos")]
        if quit {
            return Ok(false);
        }
        if let Some(message) = attachment_error {
            self.attachment_error(message);
        }
        for (target, media) in [clipboard, picked, dropped].into_iter().flatten() {
            self.queue_attachments(target, media);
        }
        #[cfg(target_os = "macos")]
        if let Some(action) = pending_action {
            self.run_menu_action(action);
            refresh_service = false;
        }
        #[cfg(target_os = "macos")]
        if refresh_service {
            if let Some(menu) = &mut self.menu {
                menu.set_service_status(service::status());
            }
        }
        let show = open_route.is_some();
        if (refresh_service
            || matches!(&open_route, Some(Route::System { anchor: Some(anchor), .. }) if anchor.as_ref() == "vault"))
            && self.app.shell_mut().new_sheet.check_package_login()
        {
            if matches!(&open_route, Some(Route::System { anchor: Some(anchor), .. }) if anchor.as_ref() == "vault")
            {
                open_route = None;
            }
            self.redraw = true;
        }
        if let Some(route) = open_route {
            let route = match route {
                Route::Login { ref return_to } if self.store.auth == Auth::SignedIn => {
                    return_to.as_deref().and_then(app_ui::login_destination).unwrap_or_else(build_route)
                }
                route => route,
            };
            if let Some(connection) = &mut self.connection {
                if self.runtime.is_none() && connection.visible {
                    connection.destination = Some(route.clone());
                }
            }
            self.app.shell_mut().navigate(route);
            if let Some(runtime) = &mut self.runtime {
                runtime.reload_system();
            }
            self.sync_session();
            self.redraw = true;
        }
        if let Some(runtime) = &mut self.runtime {
            self.redraw |= runtime.events(&self.events, &self.platform);
            if show {
                runtime.show();
            }
        }
        if show {
            window.show()?;
        }
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.menu {
            menu.sync(&mut self.platform)?;
        }
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    fn run_menu_action(&mut self, action: MenuAction) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        match action {
            MenuAction::About => service::show_about_panel(),
            MenuAction::Updates => {
                if !sparkle::available() || !sparkle::check_for_updates() {
                    let _ = notify::open_url(&self.platform, notify::RELEASES_URL);
                }
            }
            MenuAction::Settings => {
                self.app.shell_mut().navigate(Route::System {
                    query: Default::default(), anchor: Some("settings".into()),
                });
                self.redraw = true;
            }
            MenuAction::Quit => {}
            MenuAction::Reconnect => {
                if let Some(runtime) = &mut self.runtime {
                    runtime.reconnect();
                }
                menu.set_service_status(service::status());
            }
            MenuAction::StartGateway => {
                menu.set_busy(true);
                match service::register() {
                    Ok(status) => menu.set_service_status(status),
                    Err(error) => {
                        eprintln!("Agentpack: gateway service register failed: {error}");
                        menu.set_service_status(service::status());
                    }
                }
                menu.set_busy(false);
            }
            MenuAction::RemoveService => {
                menu.set_busy(true);
                match service::unregister() {
                    Ok(status) => menu.set_service_status(status),
                    Err(error) => {
                        eprintln!("Agentpack: gateway service unregister failed: {error}");
                        menu.set_service_status(service::status());
                    }
                }
                menu.set_busy(false);
            }
            MenuAction::OpenLoginItems => service::open_login_items(),
            MenuAction::Standard(command) => {
                unsafe extern "C" { fn ap_standard_command(command: i64); }
                // SAFETY: menu actions run on the main thread.
                unsafe { ap_standard_command(command); }
            }
        }
    }

    fn sync_session(&mut self) {
        let Some(runtime) = &mut self.runtime else {
            if let Route::Session { machine, id, .. } = &self.app.shell().route {
                self.live_view.select_cached(machine, id);
            }
            return;
        };
        self.crew_view.crew_target(&self.app.shell().route);
        let selected = match &self.app.shell_mut().route {
            Route::Session { machine, id, .. }
                if !self
                    .store
                    .session(machine, id)
                    .is_some_and(|row| row.transport.as_ref() != "acp") =>
            {
                Some((machine.as_ref(), id.as_ref()))
            }
            _ => None,
        };
        let session_changed = runtime.select(&mut self.ui, &mut self.store, selected);
        if session_changed {
            self.live_view.select(runtime.selected.as_ref());
            self.redraw = true;
        }
    }

    #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
    pub(super) fn performance_session(&mut self) {
        self.app.shell_mut().navigate(Route::Session {
            machine: "fixture".into(),
            id: "chat-stream".into(),
            filters: Default::default(),
        });
    }

    #[cfg(all(target_os = "macos", feature = "counting"))]
    pub(super) fn performance_gateway(&mut self, mode: &'static str) {
        let mut connection = crate::startup::Connection::default();
        connection.visible = true;
        connection.form.unreachable = mode == "gateway-unreachable";
        if !connection.form.unreachable {
            connection.form.status = Some(app_core::readers::status::Status {
                claimed: mode == "gateway-sign-in",
                node_name: Some("Fixture gateway".into()),
                ..Default::default()
            });
        }
        self.connection = Some(connection);
        self.redraw = true;
    }

    pub(super) fn frame(
        &mut self,
        window: &mut Window,
        now: f64,
        force: bool,
    ) -> Result<Option<Frame>, String> {
        #[cfg(all(target_os = "macos", feature = "counting"))]
        let prepare_started = thread_cpu_time_ns()?;
        if self.pending_runtime.as_ref().is_some_and(|pending| now >= pending.at) {
            let pending = self.pending_runtime.take().expect("runtime start is due");
            self.start_runtime(window, pending)?;
        }
        if let Some(connection) = &mut self.connection {
            let ready = connection.drain(now, &mut self.redraw);
            let gateway_changed = ready.as_ref().is_some_and(|(setup, _, _)| {
                connection.cached_gateway_changed(&setup.gateway)
            });
            if std::mem::take(&mut connection.discard_snapshot) || gateway_changed {
                self.store = Store::default();
                self.live_view.clear();
                self.crew_view.clear();
                let shell = self.app.shell_mut();
                shell.new_sheet.reset();
                shell.new_sheet.sync(&shell.route);
                shell.project.connect();
                shell.sessions_changed();
            }
            if let Some((setup, status, mut ready)) = ready {
                let route = connection.destination.take().unwrap_or_else(|| self.app.shell().route.clone());
                let route = match route {
                    Route::Login { return_to } => return_to.as_deref()
                        .and_then(app_ui::login_destination).unwrap_or_else(build_route),
                    route => route,
                };
                let account = status.email.clone();
                self.store.apply_refresh(app_core::events::Update::Status(Ok(status)));
                self.app.shell_mut().navigate(route);
                if let Some(sessions) = ready.sessions.take() {
                    self.store.apply_refresh(app_core::events::Update::Sessions(Ok(sessions)));
                    self.app.shell_mut().sessions_changed();
                    // Occluded windows still need to start their workers.
                    self.pending_runtime = Some(PendingRuntime { setup, ready, account, at: now + 0.25 });
                } else {
                    self.start_runtime(window, PendingRuntime { setup, ready, account, at: now })?;
                }
            }
        }
        let mut signed_out = false;
        if let Some(runtime) = &mut self.runtime {
            runtime.sync_terminal(&self.store, self.app.shell_mut());
            let was_signed_in = self.store.auth == Auth::SignedIn;
            let changed = runtime.drain(
                &mut self.store,
                &mut self.ui,
                &mut self.graphics,
                &mut self.image_delivery,
                &self.platform,
                self.app.shell_mut(),
                now,
            );
            if let Some((target, result)) = runtime.take_attachments() {
                let attached = match target {
                    AttachmentTarget::Launch(id) => self.app.shell_mut().new_sheet.attachment_finished(id, result),
                    AttachmentTarget::Chat(key) if key.node.is_empty() => {
                        let budget = self.crew_view.thread_budget(&key.session);
                        budget.is_none() || result.is_ok_and(|files| self.crew_view.attach_prepared(files, budget, &self.store, runtime))
                    }
                    AttachmentTarget::Chat(key) if runtime.selected.as_ref() == Some(&key) => {
                        let budget = self.live_view.attachment_budget(&self.store, runtime);
                        result.is_ok_and(|files| self.live_view.attach_prepared(files, budget, &self.store, runtime))
                    }
                    AttachmentTarget::Chat(_) => true,
                };
                if !attached {
                    self.app.shell_mut().alerts.hud_failure(
                        "Couldn’t load attachments. Choose up to 32 files and 20 MiB in total.",
                        None,
                        self.ui.frame_index() as i64,
                    );
                }
                self.redraw = true;
            }
            if changed {
                if runtime.take_chat_row_order_change() { self.live_view.rows.invalidate_index(); }
                if runtime.take_chat_caught_up() { self.live_view.rows.settle(); }
                self.live_view.rows.changed();
                self.crew_view.rows.changed();
                self.redraw = true;
            }
            if was_signed_in && self.store.auth == Auth::SignedOut {
                signed_out = true;
            }
            #[cfg(target_os = "macos")]
            if changed || signed_out {
                let count = if signed_out { 0 } else { app_ui::shell::Shell::needs_you(&self.store) };
                if std::mem::replace(&mut self.badge, count) != count { crate::apple::service::set_badge(count); }
            }
            runtime.sync_terminal(&self.store, self.app.shell_mut());
            self.redraw |= runtime
                .terminal
                .damage(&mut self.ui, &mut self.app.shell_mut().terminal)
                .map_err(|error| error.to_string())?;
        }
        if signed_out {
            self.finish_sign_out()?;
        }
        if let Some(runtime) = &mut self.runtime {
            self.redraw |= self.live_view.prepare_drafts(&mut self.crew_view, &self.store, runtime);
            let shell = self.app.shell_mut();
            self.redraw |= self.live_view.sync_head(&self.store, runtime, &shell.route, &mut shell.head);
            self.redraw |= self
                .live_view
                .prepare(&self.store, runtime, &self.app.shell().route, now);
        }
        #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
        if let Some(stream) = &mut self.stream {
            self.redraw |= stream.drain(&mut self.ui)?;
        }
        self.prepare_chat()?;
        let (width, height) = window.size();
        let events = self.wire.encode(&self.events);
        let input = self.platform.frame_input(FrameIn::new(width as f32, height as f32)
            .time(now)
            .scale(window.scale() as f32)
            .events(events));
        // Its height changes only with an event: a resize, or full screen.
        #[cfg(target_os = "macos")]
        if let Some(bar) = self.title_bar.0.as_ref().filter(|_| self.title_bar.1 < 0.0 || !self.events.is_empty()) {
            let height = bar.snapshot().map_or(0.0, |state| state.top_inset as f32);
            self.redraw |= height != self.title_bar.1;
            self.title_bar.1 = height;
        }
        #[cfg(target_os = "macos")]
        let input = {
            let mut environment = self.platform.environment();
            environment.safe_area[0] = self.title_bar.1.max(0.0);
            input.environment(environment)
        };
        // Apple systems say how scrollers look; elsewhere a thumb floats while its page moves, so no gutter shifts a column.
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let input = input.environment(self.platform.environment().overlay_scrollers(true));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.accessibility.frame(&mut self.ui, input.wire.surface);
        if !(force
            || self.redraw
            || self.ui.wants_frame(events, now)
            || self.graphics.surface_changed(window)
            || self.graphics.needs_present())
        {
            return Ok(None);
        }
        // Pictures in a chat are up to a column wide.
        self.graphics.configure_images(window.scale() as f32, pxui::images::MAX_SIDE).map_err(|error| error.to_string())?;

        #[cfg(all(any(target_os = "macos", target_os = "ios", target_os = "linux"), feature = "counting"))]
        let build_started = thread_cpu_time_ns()?;
        let mut redraw = false;
        let mut action = None;
        let mut gateway_action = None;
        #[cfg(all(target_os = "macos", feature = "counting"))]
        let mut build_passes = 0;
        #[cfg(feature = "fixtures")]
        if let Some(chat) = &mut self.app.shell_mut().chat {
            chat.set_time(now);
        }
        let mut crew_action = None;
        let mut attach_to = None;
        let mut cached_route = None;
        let shell = self.app.shell_mut();
        shell.system.settings.theme = self.theme_preference;
        let compact = self.runtime.as_ref().is_some_and(|runtime| live_view::can_compact(&self.store, runtime));
        shell.prepare_palette(&self.store, compact);
        shell.new_sheet.load_thumbnails(self.graphics.images());
        let crew_route = matches!(&shell.route, Route::Thread { .. } | Route::NewThread { .. });
        let thread = if let Route::Thread { id, .. } = &shell.route { id.as_ref() } else { "" };
        if !thread.is_empty() && self.runtime.is_some() {
            shell.crew.preview_addressing(thread, self.crew_view.crew_input());
        }
        let crew_log = match &self.runtime {
            Some(runtime) => runtime.crew_log(thread),
            #[cfg(all(target_os = "macos", feature = "counting"))]
            None => live_view::CrewLog { feed: Some(&self.crew_fixture), asks: &self.crew_fixture_asks, ..Default::default() },
            #[cfg(not(all(target_os = "macos", feature = "counting")))]
            None => Default::default(),
        };
        self.ui
            .frame(&input, &mut |ui| {
                #[cfg(all(target_os = "macos", feature = "counting"))]
                {
                    build_passes += 1;
                }
                if let Some(connection) = self.connection.as_mut().filter(|connection| connection.visible) {
                    if let Some(action) = connection.form.draw(ui, !self.store.sessions.is_empty(), connection.destination.as_ref()) {
                        gateway_action = Some(action);
                    }
                    return;
                }
                #[cfg(all(target_os = "macos", feature = "counting"))]
                if self.loading_fixture {
                    redraw = self.app.frame_with_session(ui, &self.store, &mut |ui, _, _| {
                        self.live_view.draw_loading(ui, true);
                        let mut reads = crate::runtime::ChatReads::default();
                        reads.earlier_pending = true;
                        live_view::draw_earlier(ui, &mut self.live_view.earlier_loading, 7, &reads);
                    });
                    return;
                }
                #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
                if let Some(stream) = &mut self.stream {
                    redraw = self.app.frame_with_session(ui, &self.store, &mut |ui, _, _| {
                        stream.draw(ui, self.graphics.images(), &self.store);
                    });
                    return;
                }
                if crew_route && (self.runtime.is_some() || cfg!(all(target_os = "macos", feature = "counting"))) {
                    redraw = self.app.frame_with_session(ui, &self.store, &mut |ui, route, part| {
                        let app_ui::shell::ChatPart::Thread(crew, panes) = part else { return };
                        crew_action = self.crew_view.draw_crew(ui, route, (crew, panes), crew_log, &self.store, self.graphics.images()).or(crew_action.take());
                    });
                    return;
                }
                redraw = if let Some(runtime) = &self.runtime {
                    self.app
                        .frame_with_session(ui, &self.store, &mut |ui, route, part| {
                            action = self.live_view.draw(
                                ui,
                                &self.store,
                                runtime,
                                self.graphics.images(),
                                route,
                                part,
                            ).or(action.take());
                        })
                } else if self.connection.is_some() && self.store.status.is_none() {
                    self.app.frame_with_session(ui, &self.store, &mut |ui, route, _| {
                        cached_route = self.live_view.draw_cached(ui, &self.store, self.graphics.images(), route);
                    })
                } else {
                    self.app.frame(ui, &self.store)
                };
            })
            .map_err(|error| error.to_string())?;
        #[cfg(all(any(target_os = "macos", target_os = "ios", target_os = "linux"), feature = "counting"))]
        let build_ns = thread_cpu_time_ns()? - build_started;
        let presented = if force {
            self.graphics.draw_forced(window, &self.ui, None)
        } else {
            self.graphics.draw(window, &self.ui, None)
        }
        .map_err(|error| error.to_string())?;
        if let Err(error) = self.platform.apply(window, &self.ui) {
            #[cfg(not(target_os = "ios"))]
            return Err(error.to_string());
            #[cfg(target_os = "ios")]
            warn_platform_once(&error);
        }
        if let Some(route) = cached_route {
            self.app.shell_mut().navigate(route);
            redraw = true;
        }
        if let Some(address) = self.live_view.rows.take_external_link().or_else(|| self.crew_view.rows.take_external_link()) {
            if let Some(route) = address.strip_prefix("agentpack:/").and_then(|path| app_ui::parse(path).ok()) {
                self.app.shell_mut().navigate(route);
                redraw = true;
            } else if crate::apple::notify::open_url(&self.platform, &address).is_err() {
                self.app.shell_mut().alerts.hud_failure("Couldn't open the link", None, self.ui.frame_index() as i64);
                redraw = true;
            }
        }
        if !self.events.is_empty() && !self.connection.as_ref().is_some_and(|connection| connection.visible) {
            redraw |= self.app.shell_mut().finish_view_shortcut(&mut self.ui, &self.store);
        }
        if self.ui.media_paste_requested() {
            self.clipboard_target = self.app.shell().new_sheet.attachment_target().map(AttachmentTarget::Launch).or_else(|| {
                open_thread(&self.app.shell().route).or_else(|| self.runtime.as_ref().and_then(|runtime| runtime.selected.clone())).map(AttachmentTarget::Chat)
            });
        }
        if let Some(target) = self.app.shell_mut().new_sheet.take_attach() {
            self.pick_attachments(window, AttachmentTarget::Launch(target));
            redraw = true;
        }
        for event in &self.events {
            if let input::Event::FilesDropped {
                paths: Ok(paths), ..
            } = event
            {
                if self.app.shell().new_sheet.open { continue; }
                if let Some(runtime) = &mut self.runtime {
                    let thread = open_thread(&self.app.shell().route);
                    let budget = match &thread {
                        Some(key) => self.crew_view.thread_budget(&key.session),
                        None => self.live_view.attachment_budget(&self.store, runtime),
                    };
                    if let (Some(key), Some((slots, remaining))) = (thread.or_else(|| runtime.selected.clone()), budget) {
                        let files = paths.iter().map(|path| path.as_str().into()).collect();
                        runtime.prepare_attachments(
                            AttachmentTarget::Chat(key), ClipboardMedia::Files(files), slots, remaining,
                        );
                        redraw = true;
                    }
                } else {
                    #[cfg(feature = "fixtures")]
                    {
                        redraw |= self.app.shell_mut().attach_files(paths);
                    }
                }
            }
        }
        #[cfg(all(target_os = "macos", feature = "counting"))]
        let finish_started = thread_cpu_time_ns()?;
        #[cfg(feature = "fixtures")]
        {
            redraw |= self.app.finish_frame(&mut self.ui, &self.store);
        }
        #[cfg(all(target_os = "macos", feature = "counting"))]
        let finish_ns = thread_cpu_time_ns()? - finish_started;
        self.redraw = redraw;
        if let Some(preference) = self.app.shell_mut().system.settings.take_theme_change() {
            if self.theme_config.as_deref().is_none_or(|config| preference.save(config).is_ok()) {
                self.theme_preference = preference;
            } else {
                self.app.shell_mut().alerts.hud_failure(
                    "Couldn’t save appearance.", None, self.ui.frame_index() as i64,
                );
            }
            self.redraw = true;
        }
        if let Some(sizes) = self.app.shell_mut().terminal.sizes().filter(|sizes| *sizes != self.terminal_sizes) {
            self.terminal_sizes = sizes;
            if let Some(config) = &self.theme_config { let _ = app_core::preferences::save_terminal_sizes(config, sizes); }
        }
        if let (Some(folded), Some(config)) = (self.app.shell_mut().build.take_folds(), &self.theme_config) { let _ = app_core::preferences::save_folded(config, folded); }
        self.refresh_theme()?;
        if let (Some(connection), Some(action)) = (&mut self.connection, gateway_action) {
            if matches!(action, app_ui::gateway::GatewayAction::ViewSessions) {
                self.app.shell_mut().navigate(build_route());
            }
            connection.action(action, now, crate::runtime::wake_window(window));
            self.redraw = true;
        }
        if let Some(runtime) = &mut self.runtime {
            self.redraw |= self.live_view.rows.finish(&self.ui);
            self.live_view.prewarm(&self.ui, &self.store, runtime, &self.app.shell().route);
            if let Some(action) = action {
                match action {
                    live_view::Action::Navigate(route) => self.app.shell_mut().navigate(route),
                    live_view::Action::Compose(app_ui::chat::ComposerAction::Attach) => {
                        if self.attachment_dialog.is_none() {
                            if let Some(target) = runtime.selected.clone() {
                                match window.show_dialog(&[], None, DialogKind::OpenFiles) {
                                    Ok(id) => self.attachment_dialog = Some((id, AttachmentTarget::Chat(target))),
                                    Err(_) => self.app.shell_mut().alerts.hud_failure(
                                        "Couldn’t open the file picker",
                                        None,
                                        self.ui.frame_index() as i64,
                                    ),
                                }
                            }
                        }
                    }
                    action => {
                        self.live_view
                            .apply(action, runtime, &mut self.store, self.app.shell_mut())
                    }
                }
                self.redraw = true;
            }
            if let Some(live_view::Action::Navigate(route)) = crew_action {
                self.app.shell_mut().navigate(route);
                self.redraw = true;
            } else if let Some(live_view::Action::Compose(app_ui::chat::ComposerAction::Attach)) = crew_action {
                attach_to = open_thread(&self.app.shell().route);
            } else if let Some(action) = crew_action {
                let shell = self.app.shell_mut();
                match &shell.route {
                    Route::Thread { id, .. } => {
                        let recipient = shell.crew.thread_recipient(id, self.crew_view.crew_input());
                        self.crew_view.apply_crew(action, runtime, &self.store, Some(&shell.crew), Some(id), recipient, &[])
                    }
                    Route::NewThread { with } => {
                        let first = if let live_view::Action::CrewStart(agent) = &action { Some(agent.clone()) } else { None };
                        let (members, text) = (shell.crew.new_members(with.as_deref()).to_vec(), self.crew_view.crew_input().to_owned());
                        self.crew_view.apply_crew(action, runtime, &self.store, None, None, first.as_deref(), &members);
                        if first.is_some() && self.crew_view.crew_input().is_empty() {
                            shell.crew.start_thread(members, &text);
                            shell.navigate(Route::Thread { id: app_ui::crew::STARTING.into(), context: None });
                        }
                    }
                    _ => {}
                }
                self.redraw = true;
            }
            self.redraw |= runtime.session_actions(self.app.shell_mut(), &mut self.store);
            if self.app.shell_mut().take_compact_context() && live_view::can_compact(&self.store, runtime) {
                runtime.send(app_core::chat_controls::Operation::Prompt {
                    text: "/compact".into(), files: Vec::new(), steer: false, image_supported: None,
                });
                self.redraw = true;
            }
            runtime.visibility_actions(self.app.shell_mut(), &mut self.store);
            runtime.checkout_actions(self.app.shell_mut(), &self.platform);
            runtime.launch_actions(self.app.shell_mut(), &mut self.store, &self.platform);
            runtime.terminal_input(&mut self.ui, self.app.shell_mut());
            runtime.system_actions(self.app.shell_mut(), &mut self.store, &self.platform, &mut self.sign_outs);
            if self.app.shell_mut().alerts.take_event_retry() {
                runtime.retry_events();
            }
            if let Some(retry) = self.app.shell_mut().alerts.take_retry() {
                runtime.retry_hud(retry);
            }
            self.redraw |= runtime.show_failure(self.app.shell_mut());
            let view = if crew_route { &self.crew_view } else { &self.live_view };
            let sheet = &self.app.shell().new_sheet;
            let first = sheet.attached();
            runtime.request_images(if sheet.open { &first } else { view.attached() }, &self.graphics, &self.ui, open_thread(&self.app.shell().route));
            self.redraw |= runtime.sync_outputs(&mut self.live_view.rows);
        } else if self.connection.is_some() && self.store.status.is_none() {
            self.redraw |= self.live_view.rows.finish(&self.ui);
        }
        if self.runtime.is_some() && self.store.auth == Auth::SignedOut {
            self.finish_sign_out()?;
        }
        #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
        if let Some(stream) = &mut self.stream {
            self.redraw |= stream.finish(&self.ui);
        }
        if let Some(thread) = attach_to { self.pick_attachments(window, AttachmentTarget::Chat(thread)); }
        if crew_route {
            self.redraw |= self.crew_view.rows.finish(&self.ui);
        }
        self.sync_session();
        if presented {
            if let Some(pending) = &mut self.pending_runtime {
                pending.at = now;
            }
        }
        Ok(Some(Frame {
            presented,
            #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
            acquire_ns: self.graphics.acquire_wall().as_nanos() as u64,
            #[cfg(all(any(target_os = "macos", target_os = "ios", target_os = "linux"), feature = "counting"))]
            build_ns,
            #[cfg(all(target_os = "macos", feature = "counting"))]
            build_passes,
            #[cfg(all(target_os = "macos", feature = "counting"))]
            prepare_ns: build_started - prepare_started,
            #[cfg(all(target_os = "macos", feature = "counting"))]
            finish_ns,
        }))
    }

    #[cfg(not(target_os = "ios"))]
    pub(super) fn wait_for_work(&self, window: &mut Window, deadline: Option<f64>) {
        if self.redraw || self.graphics.surface_changed(window) {
            return;
        }
        window.wait(self.next_wake(window.time(), deadline));
    }

    pub(super) fn next_wake(&self, now: f64, deadline: Option<f64>) -> Option<f64> {
        let login = self.runtime.as_ref().and_then(Runtime::login_wait)
            .map(|wait| now + wait.as_secs_f64());
        [self.ui.repaint_at(), deadline, login, self.connection.as_ref().and_then(Connection::deadline), self.pending_runtime.as_ref().map(|pending| pending.at)]
            .into_iter().flatten().min_by(f64::total_cmp)
    }

    fn finish_startup(
        &mut self,
        window: &Window,
        setup: Option<Setup>,
        fixtures: bool,
    ) -> Result<(), String> {
        if !fixtures && self.connection.is_none() {
            self.start_connection(window, setup, None);
        }
        #[cfg(target_os = "macos")]
        {
            let mut menu = MenuBar::new(sparkle::start(), service::status());
            menu.sync(&mut self.platform)?;
            self.menu = Some(menu);
        }
        Ok(())
    }

    pub(super) fn start_connection(&mut self, window: &Window, setup: Option<Setup>, probe: Option<Probe>) {
        let mut connection = Connection::default();
        let cached = !self.store.sessions.is_empty() || !self.store.cached_chats.is_empty();
        connection.start(setup, cached, window.time(), crate::runtime::wake_window(window), probe);
        self.connection = Some(connection);
        self.redraw = true;
    }

    fn start_runtime(&mut self, window: &Window, pending: PendingRuntime) -> Result<(), String> {
        let mut runtime = Runtime::start(crate::runtime::wake_window(window), pending.setup, pending.ready, pending.account)
            .map_err(|error| error.to_string())?;
        let focus = if self.startup_focus {
            input::Event::FocusGained
        } else {
            input::Event::FocusLost
        };
        self.redraw |= runtime.events(
            &[focus, input::Event::VisibilityChanged(self.startup_visible)],
            &self.platform,
        );
        self.runtime = Some(runtime);
        self.sync_session();
        Ok(())
    }

    fn finish_sign_out(&mut self) -> Result<(), String> {
        self.live_view.clear();
        self.crew_view.clear();
        self.runtime = None;
        self.image_namespace = self.image_namespace.wrapping_add(1);
        self.graphics.sync_images(self.image_namespace).map_err(|error| error.to_string())?;
        if let Some(connection) = &mut self.connection {
            connection.signed_out(self.store.status.clone(), &self.app.shell().route);
        }
        self.redraw = true;
        Ok(())
    }
}

/// The Crew thread on screen. Its files are its own, kept apart from a chat's by having no machine.
fn open_thread(route: &Route) -> Option<crate::network::ChatKey> {
    let Route::Thread { id, .. } = route else { return None };
    (id.as_ref() != app_ui::crew::STARTING).then(|| crate::network::ChatKey { node: "".into(), session: id.clone() })
}

/// A window hears that it was covered and never that it came back, so its own state decides what the app is told:
/// a hidden app stops loading chats, replies and everything else.
#[cfg(not(target_os = "ios"))]
fn follow_visibility(events: &mut Vec<input::Event>, was: bool, visible: bool) {
    events.retain(|event| !matches!(event, input::Event::VisibilityChanged(_)));
    if visible != was { events.push(input::Event::VisibilityChanged(visible)); }
}

#[cfg(all(test, not(target_os = "ios")))]
#[test]
fn a_window_uncovered_without_an_event_is_visible_again() {
    use input::Event::{FocusGained, VisibilityChanged};
    let mut events = vec![VisibilityChanged(false)];
    follow_visibility(&mut events, true, false);
    assert_eq!(events, [VisibilityChanged(false)]);
    let mut events = vec![FocusGained];
    follow_visibility(&mut events, false, true);
    assert_eq!(events, [FocusGained, VisibilityChanged(true)]);
    follow_visibility(&mut events, true, true);
    assert_eq!(events, [FocusGained]);
}

fn build_route() -> Route {
    Route::Sessions { filters: Default::default() }
}

pub(super) fn deep_link(url: &str) -> Option<Route> {
    let path = url.strip_prefix("agentpack://")?.split(['?', '#']).next()?;
    if path.trim_matches('/').is_empty() {
        return None;
    }
    match app_ui::parse(url).ok()? {
        Route::Session {
            ref machine,
            ref id,
            ..
        } if !app_core::conversation::valid_id(machine)
            || !app_core::conversation::valid_id(id) =>
        {
            None
        }
        route => Some(route),
    }
}

#[cfg(test)]
#[test]
fn notification_deep_link_selects_a_valid_session() {
    assert!(
        matches!(deep_link("agentpack://sessions/desk/one"), Some(Route::Session { machine, id, .. }) if &*machine == "desk" && &*id == "one")
    );
    assert_eq!(deep_link("agentpack://sessions/desk/.."), None);
    assert_eq!(deep_link("agentpack:///"), None);
    assert_eq!(deep_link("https://example.com/sessions/desk/one"), None);
}

fn dark_theme(preference: ThemePreference, appearance: Appearance) -> bool {
    match (preference, appearance) {
        (ThemePreference::Dark, _) | (ThemePreference::System, Appearance::Dark) => true,
        (ThemePreference::Light, _) | (ThemePreference::System, Appearance::Light | Appearance::Unknown) => false,
    }
}

fn apply_theme_preference(theme: &mut Theme, ui: &mut Ui, preference: ThemePreference, appearance: Appearance) -> Result<bool, String> {
    let dark = dark_theme(preference, appearance);
    if dark == ui.theme().tokens.is_dark() {
        return Ok(false);
    }
    let next = Theme::open(dark)?;
    next.apply(ui)?;
    *theme = next;
    Ok(true)
}

#[test]
fn system_theme_matches_appearance_in_the_frame_that_reports_it() {
    let mut ui = Ui::new(&Theme::ui_desc()).unwrap();
    let mut theme = Theme::open(false).unwrap();
    theme.apply(&mut ui).unwrap();
    for (preference, appearance, dark, changed) in [
        (ThemePreference::System, Appearance::Unknown, false, false),
        (ThemePreference::System, Appearance::Dark, true, true),
        (ThemePreference::System, Appearance::Light, false, true),
        (ThemePreference::Light, Appearance::Dark, false, false),
        (ThemePreference::Dark, Appearance::Light, true, true),
        (ThemePreference::System, Appearance::Unknown, false, true),
    ] {
        assert_eq!(apply_theme_preference(&mut theme, &mut ui, preference, appearance).unwrap(), changed);
        ui.frame(&FrameIn::new(320., 240.).appearance(appearance), &mut |ui| {
            assert_eq!(ui.system_appearance(), appearance);
            assert_eq!(ui.theme().tokens.is_dark(), dark);
        }).unwrap();
    }
}

#[cfg(all(any(target_os = "macos", target_os = "ios", target_os = "linux"), feature = "counting"))]
fn thread_cpu_time_ns() -> Result<u64, String> {
    crate::perf_chat::thread_cpu_time_ns().map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
pub(super) fn open_startup_window() -> Result<Window, String> {
    unsafe extern "C" { fn ap_launch_without_menu(); }
    // SAFETY: called on the main thread before SDL makes the application.
    unsafe { ap_launch_without_menu(); }
    let mut window = Window::open_with("Agentpack", 1200, 800, true, true, true)?;
    // Without it macOS greys out the full-screen button.
    window.set_resizable(true)?;
    Ok(window)
}

#[cfg(target_os = "macos")]
pub(super) fn reveal_startup(app: &mut App, window: &mut Window) -> Result<Option<Frame>, String> {
    let mut frame = None;
    window.show_prepared(&mut |window| {
        let now = window.time();
        frame = app.frame(window, now, false)?;
        Ok(())
    })?;
    Ok(frame)
}

#[cfg(not(target_os = "ios"))]
pub(super) fn run(
    smoke: bool,
    fixtures: bool,
    initial_route: Option<Route>,
    #[cfg(target_os = "linux")] initial_url: Option<&str>,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let listener = if smoke || fixtures {
        None
    } else {
        use crate::linux_links::Launch;
        match crate::linux_links::launch(initial_url).map_err(|error| format!("App link socket: {error}"))? {
            Launch::Listen(socket) => Some(socket),
            Launch::Forwarded => return Ok(()),
            Launch::Standalone => None,
        }
    };
    let (restore, probe) = if !fixtures && !smoke {
        let (restore, probe) = Probe::spawn(|| crate::startup::restore(false), crate::startup::TOKEN_STORAGE, None)
            .map_err(|error| error.to_string())?;
        (Some(restore), Some(probe))
    } else {
        (None, None)
    };
    #[cfg(target_os = "macos")]
    let warmup = MetalWarmup::start_device();
    let (mut window, mut app, mut setup) = std::thread::scope(|scope| {
        let local_restore = restore.is_none().then(|| scope.spawn(|| crate::startup::restore(fixtures)));
        #[cfg(target_os = "macos")]
        let mut window = open_startup_window()?;
        #[cfg(not(target_os = "macos"))]
        let mut window = Window::open("Agentpack", 1200, 800)?;
        let config = (!fixtures && !smoke).then(app_core::gateway::config_dir).and_then(Result::ok);
        let mut app = App::open(&mut window, Store::default(), config)?;
        let (store, setup) = match local_restore {
            Some(local) => local.join().unwrap_or_default(),
            None => restore.expect("desktop startup reader").recv().unwrap_or_default(),
        };
        app.store = store;
        Ok::<_, String>((window, app, setup))
    })?;
    #[cfg(target_os = "linux")]
    if let Some(listener) = listener {
        app.linux_links = Some(crate::linux_links::receive(listener, crate::runtime::wake_window(&window))
            .map_err(|error| format!("App link listener: {error}"))?);
    }
    #[cfg(target_os = "macos")]
    drop(warmup);
    #[cfg(feature = "fixtures")]
    if fixtures {
        app.show_fixture_terminal(false)?;
    }
    if !fixtures {
        app.app.shell_mut().project.connect();
    }
    if let Some(route) = initial_route {
        app.app.shell_mut().navigate(route);
        app.sync_session();
    }
    if let Some(probe) = probe {
        app.start_connection(&window, setup.take(), Some(probe));
    }
    #[cfg(target_os = "macos")]
    let first_presented = reveal_startup(&mut app, &mut window)?.is_some_and(|frame| frame.presented);
    #[cfg(not(target_os = "macos"))]
    let first_presented = false;
    if smoke && first_presented {
        println!("APP_SMOKE_OK");
        return Ok(());
    }
    // Let an occluded launch start its workers even if it cannot present.
    let mut startup_deadline = if first_presented {
        app.finish_startup(&window, setup.take(), fixtures)?;
        None
    } else {
        Some(window.time() + 0.25)
    };
    while app.pump(&mut window)? {
        let now = window.time();
        let frame = app.frame(&mut window, now, false)?;
        app.handle_terminal_intent(fixtures)?;
        let presented = frame.is_some_and(|frame| frame.presented);
        if smoke && presented {
            println!("APP_SMOKE_OK");
            return Ok(());
        }
        if startup_deadline.is_some_and(|deadline| presented || now >= deadline) {
            startup_deadline = None;
            app.finish_startup(&window, setup.take(), fixtures)?;
        }
        app.wait_for_work(&mut window, startup_deadline);
    }
    if smoke {
        return Err("window closed before first presentation".into());
    }
    Ok(())
}

#[cfg(target_os = "ios")]
fn warn_platform_once(error: &dyn std::fmt::Display) {
    static WARNING: std::sync::Once = std::sync::Once::new();
    WARNING.call_once(|| eprintln!("Agentpack: platform request failed: {error}"));
}

#[cfg(target_os = "ios")]
pub(super) fn run(
    smoke: bool,
    fixtures: bool,
    mut initial_route: Option<Route>,
) -> Result<(), String> {
    use pxui_sdl::ios::{Schedule, Signal};

    let (store, setup) = std::thread::spawn(move || crate::startup::restore(fixtures)).join().unwrap_or_default();
    let (mut store, mut setup) = (Some(store), setup);
    let mut app = None;
    let mut active = true;
    let mut started = false;
    pxui_sdl::ios::run("Agentpack", 1200, 800, Box::new(move |window, signal| {
        if signal == Signal::Initialize {
            let config = (!fixtures && !smoke).then(app_core::gateway::config_dir).and_then(Result::ok);
            let mut instance = App::open(window, store.take().unwrap_or_default(), config)?;
            if !fixtures {
                let shell = instance.app.shell_mut();
                shell.project.connect();
                if setup.is_none() {
                    shell.navigate(Route::Login { return_to: None });
                }
            }
            if let Some(route) = initial_route.take() {
                instance.app.shell_mut().navigate(route);
                instance.sync_session();
            }
            app = Some(instance);
            return Ok(Schedule::NextFrame);
        }
        if signal == Signal::Finish {
            app = None;
            return Ok(Schedule::Exit);
        }
        let Some(app) = &mut app else { return Ok(Schedule::Exit) };
        if matches!(signal, Signal::Paused | Signal::Resumed) {
            active = signal == Signal::Resumed;
            app.startup_visible = active;
            if let Some(runtime) = &mut app.runtime {
                runtime.events(&[input::Event::VisibilityChanged(active)], &app.platform);
            }
            if active {
                return Ok(Schedule::NextFrame);
            }
            if let Some(runtime) = &app.runtime {
                runtime.drafts.flush();
            }
            return Ok(Schedule::WaitUntil(None));
        }
        if !app.pump(window)? {
            return Ok(Schedule::Exit);
        }
        if !active {
            return Ok(Schedule::WaitUntil(None));
        }
        if signal != Signal::Frame {
            return Ok(Schedule::NextFrame);
        }
        let presented = app.frame(window, window.time(), false)?.is_some_and(|frame| frame.presented);
        app.handle_terminal_intent(fixtures)?;
        if presented && smoke {
            println!("APP_SMOKE_OK");
            return Ok(Schedule::Exit);
        }
        if presented && !started {
            started = true;
            app.finish_startup(window, setup.take(), fixtures)?;
        }
        Ok(if app.redraw || app.graphics.needs_present() {
            Schedule::NextFrame
        } else {
            Schedule::WaitUntil(app.next_wake(window.time(), None))
        })
    }))
}
