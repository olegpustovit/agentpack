//! The card shown while there is no signed-in gateway: sign in, claim, join and "couldn't reach" (web `features/auth`), and the
//! gateway's address, which only an app has to ask for.
use app_core::text::Text;
use app_core::auth::{AuthError, login_errors};
use app_core::readers::status::Status;
use pxui::geom::Edges;
use pxui::theme::Look;
use pxui::ui::{Align, Justify, Node, Role, Size};
use pxui::{KeyCode, Mods, Ui};

use crate::kit::{self, BODY, Field, Level, META, S, SURFACE, TEXT, TEXT2, ink};
use crate::route::Route;

const JOIN_TIMEOUT: f64 = 60.0;

#[derive(Default)]
pub struct GatewayForm {
    pub address: String,
    pub status: Option<Status>,
    pub error: Option<AuthError>,
    pub since: Option<f64>,
    pub unreachable: bool,
    recovery: bool,
    other: bool,
    email: String,
    password: String,
    confirm: String,
    refused: [Option<&'static str>; 3],
    joining_since: Option<f64>,
    loading: crate::LoadingRows,
}

pub enum GatewayAction {
    Connect(String),
    #[cfg(not(target_os = "ios"))]
    Local,
    Retry,
    Authenticate {
        email: String,
        password: String,
        confirm: String,
    },
    ViewSessions,
    Redraw,
}

/// Where signing in leads, in words.
fn destination(route: &Route) -> Option<String> {
    Some(match route {
        Route::Session { machine, id, .. } => format!("Session {id} on {machine}"),
        Route::Sessions { .. } | Route::Project { .. } => "Sessions".into(),
        Route::System { .. } => "System".into(),
        Route::Machine { id } => format!("/machines/{id}"),
        _ => return None,
    })
}

fn title(ui: &mut Ui, text: &str) { ui.label(text, BODY.weight(600).grow().wrap().role(Role::Heading)); }

fn note(ui: &mut Ui, text: &str) { ui.label(text, BODY.color(TEXT2).grow().wrap()); }

fn small(ui: &mut Ui, text: &str) { ui.label(text, META.grow().wrap()); }

/// The card's own button, as wide as the card.
fn wide(ui: &mut Ui, key: &'static str, text: &str, level: Level, disabled: bool) -> bool {
    let mut pressed = false;
    ui.column(Node::column().w(Size::Grow).align(Align::Stretch), |ui| pressed = kit::button_sized(ui, key, text, level, 0.0, disabled).clicked);
    pressed
}

fn trace(ui: &mut Ui, error: &AuthError) { if let Some(trace) = &error.trace { ui.label(trace, kit::KEYS.color(TEXT).grow().wrap()); } }

impl GatewayForm {
    pub fn draw(&mut self, ui: &mut Ui, cached: bool, next: Option<&Route>) -> Option<GatewayAction> {
        kit::fit(ui);
        let mut action = None;
        let next = next.and_then(destination);
        let view = ui.view_size();
        let [top, right, _, left] = ui.environment().safe_area;
        // What the keyboard covers is not page: the card stays centred above it.
        let content = ui.content_rect();
        let bottom = view.height - content.y - content.h;
        let edge = S[7];
        kit::scroll(ui, "gateway", Node::column().w(Size::Grow).h(Size::Grow), |ui| {
            let side = edge - 2.0;
            let page = Node::column().w(Size::Grow).min_h(view.height).padding(Edges::new(side + left, edge + top, side + right, edge + bottom)).align(Align::Center).justify(Justify::Center).gap(S[4]);
            ui.column(page, |ui| {
                // As high as the words under the card, which keeps the card in the middle.
                ui.node("balance", Node::DEFAULT.h_px(*kit::CTL));
                // The 2 px edge lies outside the web's 340 px.
                let card = Node::column().w_px(344f32.min(view.width - left - right - 2.0 * edge + 4.0)).pad(S[6] + 2.0).gap(S[4]).look(Look::NONE.border(ink(TEXT), 2.0));
                ui.column(card, |ui| action = self.draw_card(ui, cached, next.as_deref()));
                action = action.take().or(self.draw_extras(ui));
            });
        });
        action
    }

    fn draw_card(&mut self, ui: &mut Ui, cached: bool, next: Option<&str>) -> Option<GatewayAction> {
        if self.unreachable && !self.other { return draw_unreachable(ui, cached, next.unwrap_or("Sign in"), self.error.as_ref()); }
        let busy = self.since.is_some() && !self.unreachable;
        if self.other || (self.status.is_none() && !busy) { return self.draw_address(ui, cached); }
        if self.status.as_ref().is_some_and(|status| status.joining) { return self.draw_join(ui); }
        self.joining_since = None;
        self.draw_sign_in(ui, busy, next)
    }

    fn draw_sign_in(&mut self, ui: &mut Ui, busy: bool, next: Option<&str>) -> Option<GatewayAction> {
        let known = self.status.is_some();
        let status = self.status.as_ref();
        let claim = status.is_some_and(|status| !status.claimed);
        let (legacy, ready) = (claim && status.is_some_and(|status| status.legacy), status.and_then(|status| status.join_phase.as_deref()) == Some("ready"));
        let node = status.and_then(|status| status.node_name.as_deref()).filter(|_| claim).map(Text::from);
        ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
            title(ui, &if claim { text!("Claim {}", node.as_ref().map_or("your gateway", |node| node)) } else if ready { "Ready to sign in".into() } else { "Sign in to Agentpack".into() });
            if node.is_some() { small(ui, "This machine"); }
            note(ui, if claim { "Create the first owner account for this gateway." } else if ready { "Use your existing Agentpack account on this mesh." } else { "Use your email and password to open your sessions." });
            if claim {
                small(ui, if legacy { "Use the current gateway password (12 to 72 bytes). It will become the password for your owner account." } else { "Use a password that is 12 to 72 bytes long." });
            }
        });
        if let Some(next) = next {
            ui.column(Node::column().w(Size::Grow).pad_x(S[3]).pad_y(S[2]).gap(S[0]).look(Look::NONE.fill(ink(SURFACE))), |ui| {
                small(ui, if claim { "After claiming" } else { "After sign-in" });
                ui.label(next, BODY.weight(600).grow().wrap());
            });
        }
        if !known {
            self.loading.draw(ui, true, "Loading");
            return None;
        }
        let failure = self.error.take();
        // A refusal names its field; the rest is about the password.
        let at = usize::from(!(claim && failure.as_ref().is_some_and(|error| error.message.contains("email"))));
        let mut submit = false;
        let mut retry = false;
        let mut changed = false;
        let mut fields = [
            ("gateway-email", if legacy { "Email for the owner account" } else { "Email" }, &mut self.email),
            ("gateway-password", if legacy { "Current gateway password" } else { "Password" }, &mut self.password),
            ("gateway-confirm", "Confirm password", &mut self.confirm),
        ];
        ui.column(Node::column().w(Size::Grow).gap(if kit::phone() { S[5] } else { S[4] }), |ui| {
            for (index, (key, name, value)) in fields.iter_mut().enumerate().take(if claim && !legacy { 3 } else { 2 }) {
                let failed = failure.as_ref().filter(|_| index == at);
                let error = failed.map(|error| error.message).or(self.refused[index]);
                let field = kit::labelled_field(ui, *key, value, &Field { name, email: index == 0, secure: index > 0, ..Default::default() }, error);
                if let Some(error) = failed {
                    trace(ui, error);
                    retry = kit::text_button(ui, "retry-auth", "Retry", META.weight(600).color(TEXT), TEXT, *kit::CTL, true).clicked;
                }
                submit |= field.focused && ui.key_pressed(KeyCode::Enter, Mods::NONE);
                if let Some(text) = field.changed {
                    **value = text;
                    self.refused[index] = None;
                    changed = true;
                }
            }
        });
        if !changed { self.error = failure; }
        ui.column(Node::column().w(Size::Grow).align(Align::Stretch), |ui| {
            let view = ui.view_of("pending", &ui.now().to_bits(), |ui| submit |= wide(ui, "gateway-submit", if claim { "Claim gateway" } else { "Sign in" }, Level::Primary, false));
            crate::settings::ledger::fade(ui, &view, busy);
        });
        if busy || !(submit || retry) { return changed.then_some(GatewayAction::Redraw); }
        self.refused = login_errors(claim, legacy, &self.email, &self.password, &self.confirm);
        if self.refused.iter().any(Option::is_some) { return Some(GatewayAction::Redraw); }
        Some(GatewayAction::Authenticate { email: self.email.clone(), password: self.password.clone(), confirm: self.confirm.clone() })
    }

    fn draw_join(&mut self, ui: &mut Ui) -> Option<GatewayAction> {
        let status = self.status.as_ref()?;
        let since = *self.joining_since.get_or_insert(ui.now());
        let late = ui.now() >= since + JOIN_TIMEOUT;
        let waiting = status.join_phase.as_deref() == Some("waiting_for_approval");
        ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
            title(ui, if late { "Join check timed out" } else if waiting { "Waiting for approval" } else { "Join your mesh" });
            if let Some(node) = &status.node_name { note(ui, &format!("{node} · this machine")); }
        });
        if late {
            ui.label("Couldn’t finish joining within a minute.", META.color(kit::DANGER).grow().wrap());
            return wide(ui, "retry-join", "Retry", Level::Edge, false).then_some(GatewayAction::Retry);
        }
        if waiting {
            ui.label("Approve this machine under System → Machines on the existing gateway.", BODY.grow().wrap());
        } else {
            let line = ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Center).role(Role::StatusBar), |ui| {
                kit::working_line(ui);
                ui.label("Waiting for accounts", *META);
                ui.label(&app_core::time::clock(((ui.now() - since) * 1000.0) as u64), META.role(Role::Unknown));
            });
            ui.a11y_name(&line, "Waiting for accounts");
        }
        ui.repaint_after(1.0);
        None
    }

    fn draw_address(&mut self, ui: &mut Ui, cached: bool) -> Option<GatewayAction> {
        let mut action = None;
        title(ui, "Connect to a gateway");
        let error = self.error.as_ref().filter(|_| self.status.is_none() && !self.unreachable);
        let field = kit::labelled_field(ui, "gateway-address", &self.address, &Field { name: "Gateway address", literal: true, ..Default::default() }, error.map(|error| error.message));
        if let Some(error) = error { trace(ui, error); }
        let submit = field.focused && ui.key_pressed(KeyCode::Enter, Mods::NONE);
        if let Some(text) = field.changed {
            self.address = text;
            if self.status.is_none() { self.error = None; }
        }
        let empty = self.address.trim().is_empty();
        if wide(ui, "gateway-connect", "Connect", Level::Primary, empty) || submit && !empty { action = Some(GatewayAction::Connect(self.address.clone())); }
        #[cfg(not(target_os = "ios"))]
        if wide(ui, "gateway-local", "Use local gateway", Level::Edge, false) { action = Some(GatewayAction::Local); }
        if self.other {
            if wide(ui, "gateway-cancel", "Cancel", Level::Ghost, false) {
                self.other = false;
                action = Some(GatewayAction::Redraw);
            }
        } else if cached && kit::link(ui, "cached-sessions", "Go to Sessions", *BODY).clicked {
            action = Some(GatewayAction::ViewSessions);
        }
        action
    }

    /// What the web leaves to the address bar and the documentation: small words under the card.
    fn draw_extras(&mut self, ui: &mut Ui) -> Option<GatewayAction> {
        let mut action = None;
        ui.row(kit::FIT.min_h(*kit::CTL).gap(S[5]), |ui| {
            if self.other || self.status.is_none() && !self.unreachable { return; }
            let quiet = |ui: &mut Ui, key: &'static str, text: &str| kit::text_button(ui, key, text, *META, TEXT, *kit::CTL, true).clicked;
            if quiet(ui, "gateway-other", "Other gateway") {
                self.other = true;
                action = Some(GatewayAction::Redraw);
            }
            if !self.unreachable && quiet(ui, "gateway-recovery", "Account recovery") {
                self.recovery = !self.recovery;
                action = Some(GatewayAction::Redraw);
            }
        });
        if self.recovery && !self.other {
            ui.column(Node::column().w(Size::Grow).max_w(344.0).gap(S[1]), |ui| {
                small(ui, "Ask the owner to run ap gateway passwd EMAIL on the gateway machine.");
                small(ui, "To start over, the owner can run ap gateway reset-owner. This removes all accounts and revokes their logins.");
            });
        }
        action
    }
}

fn draw_unreachable(ui: &mut Ui, cached: bool, next: &str, error: Option<&AuthError>) -> Option<GatewayAction> {
    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
        title(ui, "Couldn’t reach the gateway");
        note(ui, "Agentpack couldn’t finish opening this page. Check that the gateway is running and try again.");
    });
    if let Some(error) = error { trace(ui, error); }
    ui.row(Node::row().w(Size::Grow).gap(S[1]), |ui| {
        ui.label("Destination", *BODY);
        ui.label(next, BODY.weight(700).grow().wrap());
    });
    let retry = wide(ui, "retry-gateway", "Retry", Level::Primary, false);
    if cached && kit::link(ui, "cached-sessions", "Go to Sessions", *BODY).clicked { return Some(GatewayAction::ViewSessions); }
    retry.then_some(GatewayAction::Retry)
}

#[cfg(test)]
#[test]
fn gateway_claim_and_sign_in_use_secure_password_fields() {
    use pxui::{testing, Event, FrameIn, Role};
    let frame = FrameIn::new(768.0, 600.0);
    let mut entry = GatewayForm {
        status: Some(Status::default()),
        password: "fixture-private".into(),
        ..GatewayForm::default()
    };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for _ in 0..2 {
        ui.frame(&frame, &mut |ui| { entry.draw(ui, false, None); }).unwrap();
    }
    assert!(testing::find(&ui, Role::Button, "Claim gateway").is_some());
    assert!(testing::find(&ui, Role::TextField, "Confirm password").is_some());
    assert!(ui
        .a11y_nodes()
        .iter()
        .all(|node| ui.a11y_value_of(node) != Some("fixture-private")));
    let submit = |ui: &mut Ui, entry: &mut GatewayForm| {
        let claim = testing::find(ui, Role::Button, "Claim gateway").unwrap();
        let mut submitted = None;
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            let event = Event::pointer(kind, 0, (claim.x + claim.w / 2.0).into(), (claim.y + claim.h / 2.0).into());
            ui.frame(&FrameIn::new(768.0, 600.0).events(&[event]), &mut |ui| submitted = entry.draw(ui, false, None).or(submitted.take())).unwrap();
        }
        submitted
    };
    assert!(matches!(submit(&mut ui, &mut entry), Some(GatewayAction::Redraw)));
    ui.frame(&frame, &mut |ui| { entry.draw(ui, false, None); }).unwrap();
    for refused in ["Enter your email address (up to 254 bytes).", "Passwords do not match."] {
        assert!(testing::find(&ui, Role::Label, refused).is_some(), "{refused}");
    }
    entry.email = "owner@example.com".into();
    entry.confirm = entry.password.clone();
    let submitted = submit(&mut ui, &mut entry);
    assert!(matches!(
        submitted,
        Some(GatewayAction::Authenticate { .. })
    ));
    entry.status.as_mut().unwrap().claimed = true;
    ui.frame(&frame, &mut |ui| { entry.draw(ui, false, None); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Sign in").is_some());
    assert!(testing::find(&ui, Role::TextField, "Confirm password").is_none());
    assert!(testing::find(&ui, Role::TextField, "Gateway address").is_none());
    assert!(testing::find(&ui, Role::Button, "Other gateway").is_some());
    entry.unreachable = true;
    ui.frame(&frame, &mut |ui| { entry.draw(ui, true, None); }).unwrap();
    assert!(testing::find(&ui, Role::Heading, "Couldn’t reach the gateway").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
}

#[cfg(test)]
#[test]
fn gateway_claim_fits_inside_the_phone_safe_area() {
    use pxui::{testing, Environment, FrameIn, Role};
    let mut entry = GatewayForm { status: Some(Status::default()), ..GatewayForm::default() };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(393.0, 852.0).environment(Environment::new([54.0, 0.0, 34.0, 0.0]));
    for _ in 0..3 {
        ui.frame(&frame, &mut |ui| { entry.draw(ui, false, None); }).unwrap();
    }
    let title = testing::find(&ui, Role::Heading, "Claim your gateway").unwrap();
    let action = testing::find(&ui, Role::Button, "Claim gateway").unwrap();
    assert!(title.y >= 54.0);
    assert!(action.y >= title.y + title.h && action.y + action.h < 852.0 - 34.0);

    entry.status = Some(Status { claimed: true, ..Status::default() });
    let keyboard = pxui::Keyboard::new(pxui::Rect::new(0.0, 516.0, 393.0, 336.0), pxui::Keyboard::VALID);
    for _ in 0..3 {
        ui.frame(&frame.keyboard(keyboard), &mut |ui| { entry.draw(ui, false, None); }).unwrap();
    }
    let title = testing::find(&ui, Role::Heading, "Sign in to Agentpack").unwrap();
    let password = ui.a11y_nodes().iter().filter(|node| node.is_role(Role::TextField)).last().unwrap().rect;
    assert!(title.y >= 54.0 && password.y + password.h <= 516.0, "the keyboard covers no field: {title:?} {password:?}");
}

#[cfg(test)]
#[test]
fn gateway_account_recovery_shows_both_owner_commands() {
    use pxui::{FrameIn, Role, testing};
    let mut form = GatewayForm { status: Some(Status { claimed: true, ..Default::default() }), ..Default::default() };
    let mut build = |ui: &mut Ui| { form.draw(ui, false, None); };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(900.0, 760.0), &mut build).unwrap();
    let recovery = testing::find(&ui, Role::Button, "Account recovery").unwrap();
    let x = f64::from(recovery.x + recovery.w / 2.0);
    let y = f64::from(recovery.y + recovery.h / 2.0);
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        ui.frame(&FrameIn::new(900.0, 760.0).events(&[pxui::Event::pointer(kind, 0, x, y)]), &mut build).unwrap();
    }
    assert!(testing::find(&ui, Role::Label, "Ask the owner to run ap gateway passwd EMAIL on the gateway machine.").is_some());
    assert!(testing::find(&ui, Role::Label, "To start over, the owner can run ap gateway reset-owner. This removes all accounts and revokes their logins.").is_some());
}

#[test]
fn enter_in_the_password_signs_in() {
    use pxui::{testing, Event, FrameIn, Role};
    let mut form = GatewayForm { status: Some(Status { claimed: true, ..Status::default() }), email: "owner@example.com".into(), password: "fixture-private".into(), ..GatewayForm::default() };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    crate::Theme::open(false).unwrap().apply(&mut ui).unwrap();
    ui.set_a11y(true);
    let mut frame = |ui: &mut Ui, events: &[Event]| {
        let mut action = None;
        ui.frame(&FrameIn::new(768.0, 600.0).events(events), &mut |ui| action = form.draw(ui, false, None)).unwrap();
        action
    };
    for _ in 0..2 { frame(&mut ui, &[]); }
    let field = testing::find(&ui, Role::TextField, "Password").unwrap();
    let button = testing::find(&ui, Role::Button, "Sign in").unwrap();
    assert_eq!((button.x, button.w), (field.x, field.w));
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] { frame(&mut ui, &[Event::pointer(kind, 0, f64::from(field.x) + 20.0, f64::from(field.y) + 9.0)]); }
    assert!(matches!(frame(&mut ui, &[Event::key(Event::KEY_PRESSED, input::Key::Enter.code())]), Some(GatewayAction::Authenticate { .. })));
}

#[test]
fn gateway_fields_request_their_native_keyboard_traits() {
    use pxui::{Capitalize, Event, FrameIn, ReturnKey, Role, testing};

    let mut form = GatewayForm { status: Some(Default::default()), ..Default::default() };
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let frame = |ui: &mut Ui, form: &mut GatewayForm, events: &[Event]| {
        ui.frame(&FrameIn::new(900.0, 800.0).events(events), &mut |ui| { form.draw(ui, false, None); }).unwrap();
    };
    for (name, literal) in [("Email", true), ("Password", false), ("Confirm password", false), ("Gateway address", true)] {
        form.other = name == "Gateway address";
        frame(&mut ui, &mut form, &[]);
        let field = testing::find(&ui, Role::TextField, name).unwrap();
        let events = [Event::POINTER_PRESSED, Event::POINTER_RELEASED].map(|kind| {
            Event::pointer(kind, 0, (field.x + field.w / 2.0).into(), (field.y + field.h / 2.0).into())
        });
        frame(&mut ui, &mut form, &events);
        assert_eq!(ui.text_traits().return_key(), ReturnKey::Return, "Done would keep Enter from {name}");
        assert_eq!(ui.email_text_input(), name == "Email", "{name}");
        assert_eq!(ui.secure_text_input(), name.ends_with("assword"), "{name}");
        if literal {
            assert_eq!(ui.text_traits().capitalizes(), Capitalize::None);
            assert!(!ui.text_traits().autocorrects());
        }
    }
}
