use app_core::Store;
use pxui::{FrameIn, Ui, UiDesc};
use pxui_host::{Accessibility, Events, Graphics, Platform, Window};

pub fn run(smoke: bool) -> Result<(), String> {
    let mut window = Window::open("Agentpack", 1200, 800).map_err(|error| error.to_string())?;
    let mut ui = Ui::new(&UiDesc::DEFAULT).map_err(|error| error.to_string())?;
    let mut graphics = Graphics::open(&mut window, &mut ui).map_err(|error| error.to_string())?;
    let mut accessibility = Accessibility::open(&mut window).map_err(|error| error.to_string())?;
    let mut platform = Platform::default();
    let mut events = Vec::with_capacity(input::EVENT_RESERVE);
    let mut wire = Events::default();
    let mut store = Store::default();
    let mut redraw = true;

    loop {
        events.clear();
        if !platform
            .pump(&mut window, &mut events)
            .map_err(|error| error.to_string())?
        {
            return if smoke {
                Err("window closed before first presentation".into())
            } else {
                Ok(())
            };
        }
        if let Some(error) = window.take_failure() {
            return Err(error);
        }
        let now = window.time();
        let events = wire.encode(&events);
        let (width, height) = window.size();
        let input = FrameIn::new(width as f32, height as f32)
            .time(now)
            .scale(window.scale() as f32)
            .environment(platform.environment())
            .keyboard(platform.keyboard())
            .events(events);
        accessibility.frame(&mut ui, input.wire.surface);
        if redraw || ui.wants_frame(events, now) || graphics.needs_present() {
            let mut toggle = false;
            ui.frame(&input, &mut |ui| toggle = app_ui::app(ui, &store))
                .map_err(|error| error.to_string())?;
            let presented = graphics
                .draw(&mut window, &ui, None)
                .map_err(|error| error.to_string())?;
            platform
                .apply(&mut window, &ui)
                .map_err(|error| error.to_string())?;
            if smoke && presented {
                println!("APP_SMOKE_OK");
                return Ok(());
            }
            redraw = toggle;
            if toggle {
                store.toggle_title();
                continue;
            }
        }
        window.wait(ui.repaint_at());
    }
}
