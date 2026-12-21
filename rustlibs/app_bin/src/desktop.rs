use crate::apple::{
    menu::{MenuAction, MenuBar},
    notify, service, sparkle,
};
use app_core::store::Store;
use app_core::terminal::{GridSize, TermDamage, Terminal};
use app_ui::terminal::PanelIntent;
use app_ui::{AppUi, Route, Theme};
use pxui::{FrameIn, Ui};
use pxui_host::{Accessibility, Events, Graphics, Platform, Window};

pub(super) struct App {
    graphics: Graphics,
    pub(super) ui: Ui,
    pub(super) accessibility: Accessibility,
    platform: Platform,
    menu: MenuBar,
    pub(super) events: Vec<input::Event>,
    wire: Events,
    store: Store,
    app: AppUi,
    theme: Theme,
    redraw: bool,
}

pub(super) struct Frame {
    pub(super) presented: bool,
    #[cfg(feature = "counting")]
    pub(super) toggled: bool,
    #[cfg(feature = "counting")]
    pub(super) build_ns: u64,
    #[cfg(feature = "counting")]
    pub(super) acquire_ns: u128,
}

impl App {
    pub(super) fn open(window: &mut Window, store: Store) -> Result<Self, String> {
        let theme = Theme::open(false).map_err(|e| e)?;
        let mut ui = Ui::new(&Theme::ui_desc()).map_err(|error| error.to_string())?;
        theme.apply(&mut ui).map_err(|e| e)?;
        let graphics = Graphics::open(window, &mut ui).map_err(|error| error.to_string())?;
        let accessibility = Accessibility::open(window).map_err(|error| error.to_string())?;
        let mut platform = Platform::default();
        let sparkle_available = sparkle::start();
        let mut menu = MenuBar::new(sparkle_available, service::status());
        menu.sync(&mut platform)?;
        let app = AppUi::new(Route::Sessions {
            filters: Default::default(),
        });
        Ok(Self {
            graphics,
            ui,
            accessibility,
            platform,
            menu,
            events: Vec::with_capacity(input::EVENT_RESERVE),
            wire: Events::default(),
            store,
            app,
            theme,
            redraw: true,
        })
    }

    #[cfg(feature = "counting")]
    pub(super) fn perf_set_build_search(&mut self, bytes: &[u8]) {
        self.app.shell_mut().build.set_search_bytes(bytes);
    }

    pub(super) fn frame_warm_build_list(
        &mut self,
        window: &mut Window,
        now: f64,
        force: bool,
    ) -> Result<Option<Frame>, String> {
        let (width, height) = window.size();
        let events = self.wire.encode(&self.events);
        let input = FrameIn::new(width as f32, height as f32)
            .time(now)
            .scale(window.scale() as f32)
            .environment(self.platform.environment())
            .keyboard(self.platform.keyboard())
            .events(events);
        self.accessibility.frame(&mut self.ui, input.wire.surface);
        if !(force
            || self.redraw
            || self.ui.wants_frame(events, now)
            || self.graphics.needs_present())
        {
            return Ok(None);
        }
        #[cfg(feature = "counting")]
        let build_started = thread_cpu_time_ns()?;
        let redraw = false;
        self.ui
            .frame(&input, &mut |ui| {
                self.app.warm_build_list(ui, &self.store);
            })
            .map_err(|error| error.to_string())?;
        #[cfg(feature = "counting")]
        let build_ns = thread_cpu_time_ns()? - build_started;
        let presented = if force {
            self.graphics.draw_forced(window, &self.ui, None)
        } else {
            self.graphics.draw(window, &self.ui, None)
        }
        .map_err(|error| error.to_string())?;
        self.platform
            .apply(window, &self.ui)
            .map_err(|error| error.to_string())?;
        self.redraw = redraw;
        Ok(Some(Frame {
            presented,
            #[cfg(feature = "counting")]
            toggled: false,
            #[cfg(feature = "counting")]
            build_ns,
            #[cfg(feature = "counting")]
            acquire_ns: self.graphics.acquire_wall().as_nanos(),
        }))
    }

    pub(super) fn settle_redraw(&mut self) {
        self.redraw = false;
    }

    pub(super) fn update_terminal(&mut self, damage: &TermDamage) -> Result<(), String> {
        self.app
            .shell_mut()
            .terminal
            .apply(&mut self.ui, damage)
            .map_err(|error| error.to_string())?;
        self.redraw = true;
        Ok(())
    }

    #[cfg(feature = "counting")]
    pub(super) fn terminal_open(&mut self) -> bool {
        self.app.shell_mut().terminal.open()
    }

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

    fn handle_terminal_intent(&mut self, fixtures: bool) -> Result<(), String> {
        match self.app.shell_mut().terminal.take_intent() {
            Some(PanelIntent::OpenChild) if fixtures => self.show_fixture_terminal(false),
            Some(PanelIntent::OpenAsSession) if fixtures => self.show_fixture_terminal(true),
            Some(PanelIntent::OpenChild | PanelIntent::OpenAsSession) => {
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
        if let Some(error) = window.take_failure() {
            return Err(error);
        }
        if !open {
            return Ok(false);
        }
        if !self.handle_host_events()? {
            return Ok(false);
        }
        Ok(true)
    }

    fn handle_host_events(&mut self) -> Result<bool, String> {
        let mut quit = false;
        let mut refresh_service = false;
        let mut pending_action: Option<MenuAction> = None;
        for event in &self.events {
            match event {
                input::Event::MenuAction(id) => {
                    if let Some(action) = MenuAction::from_id(*id) {
                        if action == MenuAction::Quit {
                            quit = true;
                        } else {
                            pending_action = Some(action);
                        }
                    }
                }
                input::Event::FocusGained => refresh_service = true,
                input::Event::OpenUrl(url) => {
                    // Route hook for S3.1 deep links; never logs query tokens.
                    let _ = notify::parse_deep_link(url);
                }
                _ => {}
            }
        }
        if quit {
            return Ok(false);
        }
        if let Some(action) = pending_action {
            self.run_menu_action(action);
            refresh_service = false;
        }
        if refresh_service {
            self.menu.set_service_status(service::status());
        }
        self.menu.sync(&mut self.platform)?;
        Ok(true)
    }

    fn run_menu_action(&mut self, action: MenuAction) {
        match action {
            MenuAction::About => service::show_about_panel(),
            MenuAction::Updates => {
                if !sparkle::available() || !sparkle::check_for_updates() {
                    let _ = notify::open_url(&self.platform, notify::RELEASES_URL);
                }
            }
            MenuAction::Quit => {}
            MenuAction::Reconnect => {
                // Reconnect hook for S1 gateway client; refreshes LaunchAgent status now.
                self.menu.set_service_status(service::status());
            }
            MenuAction::StartGateway => {
                self.menu.set_busy(true);
                match service::register() {
                    Ok(status) => self.menu.set_service_status(status),
                    Err(error) => {
                        eprintln!("Agentpack: gateway service register failed: {error}");
                        self.menu.set_service_status(service::status());
                    }
                }
                self.menu.set_busy(false);
            }
            MenuAction::RemoveService => {
                self.menu.set_busy(true);
                match service::unregister() {
                    Ok(status) => self.menu.set_service_status(status),
                    Err(error) => {
                        eprintln!("Agentpack: gateway service unregister failed: {error}");
                        self.menu.set_service_status(service::status());
                    }
                }
                self.menu.set_busy(false);
            }
            MenuAction::OpenLoginItems => service::open_login_items(),
        }
    }

    pub(super) fn frame(
        &mut self,
        window: &mut Window,
        now: f64,
        force: bool,
    ) -> Result<Option<Frame>, String> {
        let (width, height) = window.size();
        let events = self.wire.encode(&self.events);
        let input = FrameIn::new(width as f32, height as f32)
            .time(now)
            .scale(window.scale() as f32)
            .environment(self.platform.environment())
            .keyboard(self.platform.keyboard())
            .events(events);
        self.accessibility.frame(&mut self.ui, input.wire.surface);
        if !(force
            || self.redraw
            || self.ui.wants_frame(events, now)
            || self.graphics.needs_present())
        {
            return Ok(None);
        }

        #[cfg(feature = "counting")]
        let build_started = thread_cpu_time_ns()?;
        let mut redraw = false;
        self.ui
            .frame(&input, &mut |ui| {
                redraw = self.app.frame(ui, &self.store);
            })
            .map_err(|error| error.to_string())?;
        #[cfg(feature = "counting")]
        let build_ns = thread_cpu_time_ns()? - build_started;
        let presented = if force {
            self.graphics.draw_forced(window, &self.ui, None)
        } else {
            self.graphics.draw(window, &self.ui, None)
        }
        .map_err(|error| error.to_string())?;
        self.platform
            .apply(window, &self.ui)
            .map_err(|error| error.to_string())?;
        self.redraw = redraw;
        Ok(Some(Frame {
            presented,
            #[cfg(feature = "counting")]
            toggled: redraw,
            #[cfg(feature = "counting")]
            build_ns,
            #[cfg(feature = "counting")]
            acquire_ns: self.graphics.acquire_wall().as_nanos(),
        }))
    }
}

#[cfg(feature = "counting")]
fn thread_cpu_time_ns() -> Result<u64, String> {
    mem_sys::profile::thread_cpu_time_ns().map_err(|error| error.to_string())
}

pub(super) fn run(smoke: bool, store: Store, fixtures: bool) -> Result<(), String> {
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let mut app = App::open(&mut window, store)?;
    if fixtures {
        app.show_fixture_terminal(false)?;
    }
    while app.pump(&mut window)? {
        let now = window.time();
        let frame = app.frame(&mut window, now, false)?;
        app.handle_terminal_intent(fixtures)?;
        if smoke && frame.is_some_and(|frame| frame.presented) {
            println!("APP_SMOKE_OK");
            return Ok(());
        }
        if !app.redraw {
            window.wait(app.ui.repaint_at());
        }
    }
    if smoke {
        return Err("window closed before first presentation".into());
    }
    Ok(())
}
