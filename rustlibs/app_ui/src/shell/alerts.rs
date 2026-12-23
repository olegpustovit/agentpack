use app_core::events::StreamState;
use pxui::ui::{Align, Node, Role, Size};
use pxui::{Pressable, Ui};

use crate::kit::{self, CTL, DANGER, LIST_PAD, META, S, TEXT, TEXT2, WASH};

pub fn copy_trace(ui: &mut Ui, trace: Option<&str>) {
    if let Some(trace) = trace {
        if kit::text_button(ui, "copy-trace", "Copy trace", META.weight(600), TEXT, *CTL, true).clicked {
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
    action: &'static str,
    pub open: bool,
    result: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    Send(u64),
    System(i64),
    /// The last action on a chat.
    Session,
}

#[derive(Clone, Debug, Default)]
pub struct Alerts {
    pub hud: Option<Hud>,
    hud_until: Option<f64>,
    pub banner: Option<Banner>,
    pub confirm: Confirm,
    stream: Option<StreamState>,
    disconnected_at: Option<f64>,
    machine_offline: bool,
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

    pub(super) fn take_session_retry(&mut self) -> bool { self.clicked_retry.take_if(|retry| *retry == Retry::Session).is_some() }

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
        self.hud_until = None;
        self.retry = None;
    }

    pub fn banner_info(&mut self, text: &'static str) {
        self.banner = Some(Banner { text });
    }

    pub fn live_events(&mut self, state: StreamState, now: f64) {
        self.stream = Some(state);
        if matches!(state, StreamState::Disconnected | StreamState::Unreachable) {
            self.disconnected_at.get_or_insert(now);
        } else {
            self.disconnected_at = None;
        }
    }

    /// The gateway answers but its machine has no network. It is the one thing to say: other machines' states are unknown.
    pub fn machine_offline(&mut self, offline: bool) { self.machine_offline = offline; }

    pub fn take_event_retry(&mut self) -> bool {
        std::mem::take(&mut self.retry_events)
    }

    #[cfg(feature = "fixtures")]
    pub fn events_connected(&self) -> bool {
        self.stream == Some(StreamState::Connected)
    }

    fn event_label(&self, now: f64) -> Option<&'static str> {
        if self.machine_offline && self.stream == Some(StreamState::Connected) { return Some("This machine is offline"); }
        match self.stream? {
            StreamState::NeedsUpdate => Some("Needs update"),
            state if self.disconnected_at.is_some_and(|since| now >= since + 10.0) => {
                Some(if state == StreamState::Unreachable { "offline" } else { "live updates paused" })
            }
            _ => None,
        }
    }

    pub fn confirm_irreversible(&mut self, title: &'static str, body: &'static str) {
        // The button repeats the question's verb: "Retire agent?" is answered by "Retire".
        let action = title.split_whitespace().next().unwrap_or("Confirm");
        self.confirm = Confirm { title, body, action, open: true, result: None };
    }

    pub fn take_confirmation(&mut self) -> Option<bool> {
        self.confirm.result.take()
    }

    /// The line over the list while the gateway's live updates are paused; healthy takes no space.
    pub(super) fn draw_connection(&mut self, ui: &mut Ui) -> bool {
        let Some(label) = self.event_label(ui.now()) else {
            if let Some(since) = self.disconnected_at { ui.repaint_after((since + 10.0 - ui.now()).max(0.0)); }
            return false;
        };
        ui.row(Node::row().w(Size::Grow).h_px(*CTL).pad_x(*LIST_PAD).gap(S[0]).align(Align::Center).role(Role::StatusBar), |ui| {
            ui.label(label, META.weight(600).color(TEXT));
            // Nothing to try again: the gateway sees the network return by itself.
            if self.stream == Some(StreamState::Connected) { return; }
            ui.label(" · ", META.weight(600).color(TEXT).role(Role::Unknown));
            self.retry_events |= kit::text_button(ui, "retry-live-events", "retry", META.weight(700).color(TEXT), TEXT, *CTL, false).clicked;
        });
        self.retry_events
    }

    /// The latest outcome, over the column's foot: a success for four seconds, a failure until it is handled.
    pub(super) fn draw_activity(&mut self, ui: &mut Ui) -> bool {
        let Some(hud) = &self.hud else { return false };
        if !hud.sticky {
            let until = *self.hud_until.get_or_insert(ui.now() + 4.0);
            if ui.now() < until {
                ui.repaint_after(until - ui.now());
                activity(ui, hud.message, false, &[]);
                return false;
            }
            self.dismiss_activity();
            return true;
        }
        let words = [("Retry", self.retry.is_some()), ("Copy trace", hud.trace.is_some()), ("Dismiss", true)];
        match activity(ui, hud.message, true, &words) {
            Some("Retry") => self.retry_activity(),
            Some("Copy trace") => { let _ = ui.request_clipboard_write(hud.trace.as_deref().unwrap_or_default()); }
            Some(_) => self.dismiss_activity(),
            None => return false,
        }
        true
    }

    /// The page's banner and the open confirmation.
    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        if let Some(banner) = self.banner { kit::banner(ui, "banner", kit::Tone::Info, banner.text, ""); }
        if !self.confirm.open { return false; }
        let answer = kit::confirm(ui, "shell-confirm", self.confirm.title, self.confirm.body, self.confirm.action, true);
        if answer == kit::Answer::Open { return false; }
        self.confirm.open = false;
        self.confirm.result = Some(answer == kit::Answer::Confirmed);
        true
    }
}

/// One line of words in the column: what happened, then what can be done about it. Returns the word pressed.
pub(super) fn activity(ui: &mut Ui, message: &str, failed: bool, words: &[(&'static str, bool)]) -> Option<&'static str> {
    let mut pressed = None;
    // One word fits beside the message, which then ends in an ellipsis; more of them wrap under it.
    let single = words.iter().filter(|(_, shown)| *shown).count() < 2;
    let row = Node::row().w(Size::Grow).pad_x(*LIST_PAD).gap(S[3]).align(Align::Center).role(Role::StatusBar);
    // A view fills a column that has a height, so this one gives it none.
    ui.column(Node::column().w(Size::Grow), |ui| { crate::motion::arrive(ui, pxui::ui::key_of(0, message), crate::motion::Move::Set, 0.0, |ui| {
    let line = ui.row(if single { row } else { row.wrap() }, |ui| {
        let label = if failed { META.weight(600).color(DANGER) } else { META.color(TEXT) };
        ui.row((if single { Node::row().w(Size::Grow) } else { kit::FIT }).pad_y(S[0]), |ui| { ui.label(message, if single { label.grow().ellipsis() } else { label.wrap() }); });
        for &(word, _) in words.iter().filter(|(_, shown)| *shown) {
            let node = kit::FIT.h_px(if kit::phone() { *CTL } else { 24.0 }).pad_x(S[3]).align(Align::Center);
            let press = kit::press(ui, word, word, node, &Pressable::DEFAULT.look(&WASH), |ui, _| { ui.label(word, META.weight(600).color(if word == "Dismiss" { TEXT2 } else { TEXT })); });
            if press.clicked { pressed = Some(word); }
        }
    });
    ui.a11y_name(&line, message);
    }); });
    pressed
}

#[cfg(test)]
#[test]
fn live_events_offer_retry_after_ten_seconds_and_clear_on_reconnect() {
    use pxui::{FrameIn, testing};
    let mut alerts = Alerts::default();
    alerts.live_events(StreamState::Disconnected, 2.0);
    let mut ui = pxui::doc::frames(1, &mut |ui| { alerts.draw_connection(ui); });
    for (now, visible) in [(11.999, false), (12.0, true)] {
        ui.frame(&FrameIn::new(700.0, 400.0).time(now), &mut |ui| {
            alerts.draw_connection(ui);
            ui.button("active", "Send", &pxui::Button::DEFAULT);
        }).unwrap();
        assert_eq!(testing::find(&ui, Role::Label, "live updates paused").is_some(), visible);
        assert!(testing::find(&ui, Role::Button, "Send").is_some());
    }
    alerts.live_events(StreamState::Unreachable, 12.0);
    assert_eq!(alerts.event_label(12.0), Some("offline"));
    alerts.live_events(StreamState::NeedsUpdate, 12.0);
    assert_eq!(alerts.event_label(12.0), Some("Needs update"));
    alerts.live_events(StreamState::Connected, 12.0);
    assert_eq!(alerts.event_label(12.0), None);
    alerts.machine_offline(true);
    ui.frame(&FrameIn::new(700.0, 400.0).time(12.0), &mut |ui| { alerts.draw_connection(ui); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "This machine is offline").is_some());
    assert!(testing::find(&ui, Role::Button, "retry").is_none());
}

#[test]
fn a_success_leaves_after_four_seconds_and_a_failure_stays() {
    use pxui::{FrameIn, testing};

    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let mut alerts = Alerts::default();
    alerts.hud_success("Saved", 1);
    let shown = |ui: &mut Ui, alerts: &mut Alerts, at: f64, text: &str| {
        ui.frame(&FrameIn::new(288.0, 600.0).time(at), &mut |ui| { ui.label("Build", pxui::Label::BODY); alerts.draw_activity(ui); }).unwrap();
        testing::find(ui, Role::Label, text).is_some()
    };
    assert!(shown(&mut ui, &mut alerts, 1.0, "Saved"));
    assert!(!shown(&mut ui, &mut alerts, 5.1, "Saved"));
    alerts.hud_retry_failure("Request failed", Some("fixture-trace".into()), 2, Retry::System(1));
    for at in [6.0, 60.0] { assert!(shown(&mut ui, &mut alerts, at, "Request failed")); }
}
