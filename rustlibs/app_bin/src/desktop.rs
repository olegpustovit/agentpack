use app_core::store::Store;
use pxui::{FrameIn, Ui, UiDesc};
use pxui_host::{Accessibility, Events, Graphics, Platform, Window};

pub(super) struct App {
    graphics: Graphics,
    pub(super) ui: Ui,
    pub(super) accessibility: Accessibility,
    platform: Platform,
    pub(super) events: Vec<input::Event>,
    wire: Events,
    store: Store,
    redraw: bool,
}

pub(super) struct Frame {
    pub(super) presented: bool,
    #[cfg(feature = "counting")]
    pub(super) toggled: bool,
    #[cfg(feature = "counting")]
    pub(super) build_ns: u64,
}

impl App {
    pub(super) fn open(window: &mut Window, store: Store) -> Result<Self, String> {
        let mut ui = Ui::new(&UiDesc::DEFAULT).map_err(|error| error.to_string())?;
        let graphics = Graphics::open(window, &mut ui).map_err(|error| error.to_string())?;
        let accessibility = Accessibility::open(window).map_err(|error| error.to_string())?;
        Ok(Self {
            graphics,
            ui,
            accessibility,
            platform: Platform::default(),
            events: Vec::with_capacity(input::EVENT_RESERVE),
            wire: Events::default(),
            store,
            redraw: true,
        })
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
        Ok(open)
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

        let mut toggle = false;
        #[cfg(feature = "counting")]
        let build_started = thread_cpu_time_ns()?;
        self.ui
            .frame(&input, &mut |ui| toggle = app_ui::app(ui, &self.store))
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
        self.redraw = toggle;
        if toggle {
            self.store.toggle_title();
        }
        Ok(Some(Frame {
            presented,
            #[cfg(feature = "counting")]
            toggled: toggle,
            #[cfg(feature = "counting")]
            build_ns,
        }))
    }
}

#[cfg(feature = "counting")]
fn thread_cpu_time_ns() -> Result<u64, String> {
    mem_sys::profile::thread_cpu_time_ns().map_err(|error| error.to_string())
}

pub(super) fn run(smoke: bool, store: Store) -> Result<(), String> {
    let mut window = Window::open("Agentpack", 1200, 800)?;
    let mut app = App::open(&mut window, store)?;
    while app.pump(&mut window)? {
        let now = window.time();
        let frame = app.frame(&mut window, now, false)?;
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
