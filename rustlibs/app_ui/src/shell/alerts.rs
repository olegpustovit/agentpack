use pxui::ui::{Node, Presentation, Role};
use pxui::{Overlay, Toast, ToastAnchor, Ui};
use app_core::events::StreamState;

pub fn copy_trace(ui: &mut Ui, trace: Option<&str>) {
    if let Some(trace) = trace {
        ui.label(trace, pxui::Label::CAPTION);
        if ui.button("copy-trace", "Copy trace", &pxui::Button::DEFAULT).clicked {
            let _ = ui.request_clipboard_write(trace);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Hud {
    pub sticky: bool,
    pub message: &'static str,
    pub trace: Option<Box<str>>,
    pub id: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Banner {
    pub text: &'static str,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Confirm {
    pub title: &'static str,
    pub body: &'static str,
    pub open: bool,
    result: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    Send(u64),
    System(i64),
}

#[derive(Clone, Debug, Default)]
pub struct Alerts {
    pub hud: Option<Hud>,
    pub banner: Option<Banner>,
    pub confirm: Confirm,
    stream: Option<StreamState>,
    disconnected_at: Option<f64>,
    retry_events: bool,
    retry: Option<Retry>,
    clicked_retry: Option<Retry>,
}

impl Alerts {
    pub fn hud_error(&mut self, message: &'static str, trace: impl Into<Box<str>>, id: i64) {
        self.hud_failure(message, Some(trace.into()), id);
    }

    pub fn hud_failure(&mut self, message: &'static str, trace: Option<Box<str>>, id: i64) {
        self.hud = Some(Hud { sticky: true, message, trace, id });
        self.retry = None;
    }

    pub fn hud_retry_failure(&mut self, message: &'static str, trace: Option<Box<str>>, id: i64, retry: Retry) {
        self.hud_failure(message, trace, id);
        self.retry = Some(retry);
    }

    pub fn take_retry(&mut self) -> Option<Retry> {
        self.clicked_retry.take()
    }

    pub(super) fn can_retry(&self) -> bool {
        self.retry.is_some()
    }

    pub(super) fn retry_activity(&mut self) {
        if self.retry.is_some() {
            self.clicked_retry = self.retry.take();
            self.hud = None;
        }
    }

    pub(super) fn dismiss_activity(&mut self) {
        self.hud = None;
        self.retry = None;
    }

    pub fn hud_success(&mut self, message: &'static str, id: i64) {
        self.hud = Some(Hud { sticky: false, message, trace: None, id });
        self.retry = None;
    }

    pub fn banner_info(&mut self, text: &'static str) {
        self.banner = Some(Banner { text });
    }

    pub fn live_events(&mut self, state: StreamState, now: f64) {
        self.stream = Some(state);
        if state == StreamState::Disconnected {
            self.disconnected_at.get_or_insert(now);
        } else {
            self.disconnected_at = None;
        }
    }

    pub fn take_event_retry(&mut self) -> bool {
        std::mem::take(&mut self.retry_events)
    }

    #[cfg(feature = "fixtures")]
    pub fn events_connected(&self) -> bool {
        self.stream == Some(StreamState::Connected)
    }

    fn event_label(&self, now: f64) -> Option<&'static str> {
        match self.stream? {
            StreamState::NeedsUpdate => Some("Needs update"),
            StreamState::Disconnected if self.disconnected_at.is_some_and(|since| now >= since + 10.0) => {
                Some("live updates paused")
            }
            _ => None,
        }
    }

    pub fn confirm_irreversible(&mut self, title: &'static str, body: &'static str) {
        self.confirm = Confirm { title, body, open: true, result: None };
    }

    pub fn take_confirmation(&mut self) -> Option<bool> {
        self.confirm.result.take()
    }

    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        if let Some(label) = self.event_label(ui.now()) {
            ui.row(Node::row().gap(8.0), |ui| {
                ui.label(label, pxui::Label::BODY);
                if ui.button("retry-live-events", "Retry", &pxui::Button::DEFAULT).clicked {
                    self.retry_events = true;
                    dirty = true;
                }
            });
        } else if let Some(since) = self.disconnected_at {
            ui.repaint_after((since + 10.0 - ui.now()).max(0.0));
        }
        if let Some(banner) = self.banner {
            ui.label(banner.text, pxui::Label::BODY);
        }
        if let Some(hud) = &self.hud {
            if hud.sticky {
                let mut dismissed = false;
                let bar = ui.row(Node::row().gap(8.0).role(Role::StatusBar), |ui| {
                    ui.label(hud.message, pxui::Label::CAPTION);
                    copy_trace(ui, hud.trace.as_deref());
                    if let Some(retry) = self.retry {
                        if ui.button("retry-hud", "Retry", &pxui::Button::DEFAULT).clicked {
                            self.clicked_retry = Some(retry);
                            dismissed = true;
                        }
                    }
                    dismissed |= ui.button("dismiss-hud", "Dismiss", &pxui::Button::DEFAULT).clicked;
                });
                ui.a11y_name(&bar, if self.retry.is_some() { "Failed. Retry" } else { "Failed" });
                if dismissed {
                    self.dismiss_activity();
                    dirty = true;
                }
            } else {
                let toast = ui.toasts_at(
                    "shell-hud",
                    &[Toast::new(hud.id, hud.message)],
                    4.0,
                    ToastAnchor::TopRight,
                );
                if toast.chosen_id == Some(hud.id) {
                    self.hud = None;
                    dirty = true;
                }
            }
        }
        if self.confirm.open {
            let mut result = None;
            let response = ui.modal("shell-confirm", &Overlay::DEFAULT.name(self.confirm.title).present(Presentation::Centered), |ui| {
                ui.label(self.confirm.body, pxui::Label::BODY);
                if ui.button("confirm-yes", "Confirm", &pxui::Button::DEFAULT).clicked { result = Some(true); }
                if ui.button("confirm-no", "Cancel", &pxui::Button::DEFAULT).clicked { result = Some(false); }
            });
            if !response.open && result.is_none() { result = Some(false); }
            if result.is_some() {
                self.confirm.open = false;
                self.confirm.result = result;
                dirty = true;
            }
        }
        dirty
    }
}

#[cfg(test)]
#[test]
fn live_events_offer_retry_after_ten_seconds_and_clear_on_reconnect() {
    use pxui::{FrameIn, testing};
    let mut alerts = Alerts::default();
    alerts.live_events(StreamState::Disconnected, 2.0);
    let mut ui = pxui::doc::frames(1, &mut |ui| { alerts.draw(ui); });
    for (now, visible) in [(11.999, false), (12.0, true)] {
        ui.frame(&FrameIn::new(700.0, 400.0).time(now), &mut |ui| {
            alerts.draw(ui);
            ui.button("active", "Send", &pxui::Button::DEFAULT);
        }).unwrap();
        assert_eq!(testing::find(&ui, Role::Label, "live updates paused").is_some(), visible);
        assert!(testing::find(&ui, Role::Button, "Send").is_some());
    }
    alerts.live_events(StreamState::NeedsUpdate, 12.0);
    assert_eq!(alerts.event_label(12.0), Some("Needs update"));
    alerts.live_events(StreamState::Connected, 12.0);
    assert_eq!(alerts.event_label(12.0), None);
}
