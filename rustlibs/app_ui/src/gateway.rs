use app_core::auth::AuthError;
use app_core::readers::status::Status;
use pxui::ui::{Node, Size};
use pxui::{Button, Capitalize, Label, ReturnKey, Spinner, TextField, Ui};

const DONE: TextField<'static> = TextField::DEFAULT.action(ReturnKey::Done);
const LITERAL: TextField<'static> = DONE.autocorrect(false).capitalization(Capitalize::None);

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

impl GatewayForm {
    pub fn draw(&mut self, ui: &mut Ui, cached: bool) -> Option<GatewayAction> {
        let mut action = None;
        let known = self.status.is_some();
        let busy = self.since.is_some() && !self.unreachable;
        let checking = known && busy;
        let joining = self.status.as_ref().is_some_and(|status| status.joining);
        let [top, right, bottom, left] = ui.environment().safe_area;
        let padding = pxui::geom::Edges::new(32.0 + left, 24.0 + top, 32.0 + right, 24.0 + bottom);
        ui.scroll_view("gateway", Node::column().w(Size::Grow).h(Size::Grow).padding(padding).gap(12.0), |ui| {
            if self.unreachable {
                ui.label("Couldn’t reach the gateway", Label::TITLE);
                ui.label("Agentpack couldn’t finish opening this page. Check that the gateway is running and try again.", Label::BODY);
                if ui.button("retry-gateway", "Retry", &Button::DEFAULT).clicked {
                    action = Some(GatewayAction::Retry);
                }
            } else if let Some(status) = &self.status {
                let claim = !status.claimed;
                let legacy = status.legacy;
                ui.label(if claim { "Claim your gateway" } else { "Sign in to Agentpack" }, Label::TITLE);
                if let Some(name) = &status.node_name {
                    ui.label(name, Label::BODY);
                }
                if joining {
                    ui.label("Waiting for accounts", Label::BODY);
                } else {
                    ui.label(if claim {
                        "Create the first owner account for this gateway."
                    } else {
                        "Use your email and password to open your sessions."
                    }, Label::BODY);
                    if claim {
                        ui.label("On the gateway machine, run ap gateway claim EMAIL.", Label::CAPTION);
                    }
                    ui.disabled(checking, |ui| {
                        let name = if claim && legacy { "Email for the owner account" } else { "Email" };
                        if let Some(value) = ui.text_field("gateway-email", &self.email, &LITERAL.email_keyboard(true).name(name)).changed {
                            value.clone_into(&mut self.email);
                            self.error = None;
                        }
                        let name = if claim && legacy { "Current gateway password" } else { "Password" };
                        if let Some(value) = ui.text_field("gateway-password", &self.password, &DONE.name(name).secure(true)).changed {
                            value.clone_into(&mut self.password);
                            self.error = None;
                        }
                        if claim && !legacy {
                            const CONFIRM: TextField<'static> = DONE.name("Confirm password").secure(true);
                            if let Some(value) = ui.text_field("gateway-confirm", &self.confirm, &CONFIRM).changed {
                                value.clone_into(&mut self.confirm);
                                self.error = None;
                            }
                        }
                        let label = if claim { "Claim gateway" } else { "Sign in" };
                        let submit = ui.button("gateway-submit", label, &Button::DEFAULT).clicked;
                        self.draw_error(ui);
                        let retry = self.error.is_some() && ui.button("retry-auth", "Retry", &Button::DEFAULT).clicked;
                        if !checking && (submit || retry) {
                            action = Some(GatewayAction::Authenticate {
                                email: self.email.clone(),
                                password: self.password.clone(),
                                confirm: self.confirm.clone(),
                            });
                        }
                    });
                }
            } else {
                ui.label("Connect to a gateway", Label::TITLE);
            }
            if let Some(since) = self.since.filter(|_| busy) {
                let step = if checking { "Checking sign-in" } else { "Reconnecting" };
                ui.row(Node::row().gap(8.0), |ui| {
                    ui.spinner("gateway-working", "Working", &Spinner::DEFAULT);
                    ui.label(step, Label::BODY);
                    let elapsed = (ui.now() - since).max(0.0) as u64;
                    ui.label_digits(format_args!("{}:{:02}", elapsed / 60, elapsed % 60), Label::MONO);
                });
                ui.repaint_after(1.0);
            } else if !joining {
                if ui.button("gateway-recovery", "Account recovery", &Button::DEFAULT).clicked {
                    self.recovery = !self.recovery;
                    action = Some(GatewayAction::Redraw);
                }
                if self.recovery {
                    ui.label("Ask the owner to run ap gateway passwd EMAIL on the gateway machine.", Label::BODY);
                    ui.label("To start over, the owner can run ap gateway reset-owner. This removes all accounts and revokes their logins.", Label::BODY);
                }
                let other = !known || self.unreachable || self.other;
                if !other && ui.button("gateway-other", "Other gateway", &Button::DEFAULT).clicked {
                    self.other = true;
                    action = Some(GatewayAction::Redraw);
                }
                if other {
                    const ADDRESS: TextField<'static> = LITERAL.name("Gateway address");
                    if let Some(value) = ui.text_field("gateway-address", &self.address, &ADDRESS).changed {
                        value.clone_into(&mut self.address);
                        if !known {
                            self.error = None;
                        }
                    }
                    if !known {
                        self.draw_error(ui);
                    }
                }
                ui.row(Node::row().gap(8.0), |ui| {
                    if other && ui.button("gateway-connect", "Connect", &Button::DEFAULT.disabled(self.address.trim().is_empty())).clicked {
                        action = Some(GatewayAction::Connect(self.address.clone()));
                    }
                    #[cfg(not(target_os = "ios"))]
                    if other && ui.button("gateway-local", "Use local gateway", &Button::DEFAULT).clicked {
                        action = Some(GatewayAction::Local);
                    }
                    if cached && ui.button("cached-sessions", "Go to Sessions", &Button::DEFAULT).clicked {
                        action = Some(GatewayAction::ViewSessions);
                    }
                });
            }
        });
        action
    }

    fn draw_error(&self, ui: &mut Ui) {
        if let Some(error) = &self.error {
            ui.label(error.message, Label::BODY);
            crate::shell::copy_trace(ui, error.trace.as_deref());
        }
    }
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
        ui.frame(&frame, &mut |ui| { entry.draw(ui, false); }).unwrap();
    }
    assert!(testing::find(&ui, Role::Button, "Claim gateway").is_some());
    assert!(testing::find(&ui, Role::TextField, "Confirm password").is_some());
    assert!(ui
        .a11y_nodes()
        .iter()
        .all(|node| ui.a11y_value_of(node) != Some("fixture-private")));
    let claim = testing::find(&ui, Role::Button, "Claim gateway").unwrap();
    let x = f64::from(claim.x + claim.w / 2.0);
    let y = f64::from(claim.y + claim.h / 2.0);
    let mut submitted = None;
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        ui.frame(&FrameIn::new(768.0, 600.0).events(&[Event::pointer(kind, 0, x, y)]), &mut |ui| {
            if let Some(action) = entry.draw(ui, false) {
                submitted = Some(action);
            }
        }).unwrap();
    }
    assert!(matches!(
        submitted,
        Some(GatewayAction::Authenticate { .. })
    ));
    entry.status.as_mut().unwrap().claimed = true;
    ui.frame(&frame, &mut |ui| { entry.draw(ui, false); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Sign in").is_some());
    assert!(testing::find(&ui, Role::TextField, "Confirm password").is_none());
    assert!(testing::find(&ui, Role::TextField, "Gateway address").is_none());
    assert!(testing::find(&ui, Role::Button, "Other gateway").is_some());
    entry.unreachable = true;
    ui.frame(&frame, &mut |ui| { entry.draw(ui, true); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Couldn’t reach the gateway").is_some());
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
        ui.frame(&frame, &mut |ui| { entry.draw(ui, false); }).unwrap();
    }
    let title = testing::find(&ui, Role::Label, "Claim your gateway").unwrap();
    let action = testing::find(&ui, Role::Button, "Claim gateway").unwrap();
    assert!(title.y >= 54.0);
    assert!(action.y >= title.y + title.h && action.y + action.h < 852.0 - 34.0);
}

#[cfg(test)]
#[test]
fn gateway_account_recovery_shows_both_owner_commands() {
    use pxui::{FrameIn, Role, testing};
    let mut form = GatewayForm { status: Some(Status { claimed: true, ..Default::default() }), ..Default::default() };
    let mut build = |ui: &mut Ui| { form.draw(ui, false); };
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
fn gateway_fields_request_their_native_keyboard_traits() {
    use pxui::{Event, FrameIn, Role, testing};

    let mut form = GatewayForm { status: Some(Default::default()), other: true, ..Default::default() };
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let mut frame = |ui: &mut Ui, events: &[Event]| {
        ui.frame(&FrameIn::new(900.0, 800.0).events(events), &mut |ui| { form.draw(ui, false); }).unwrap();
    };
    frame(&mut ui, &[]);
    for (name, literal) in [("Email", true), ("Password", false), ("Confirm password", false), ("Gateway address", true)] {
        let field = testing::find(&ui, Role::TextField, name).unwrap();
        let events = [Event::POINTER_PRESSED, Event::POINTER_RELEASED].map(|kind| {
            Event::pointer(kind, 0, (field.x + field.w / 2.0).into(), (field.y + field.h / 2.0).into())
        });
        frame(&mut ui, &events);
        assert_eq!(ui.text_traits().return_key(), ReturnKey::Done, "{name}");
        assert_eq!(ui.email_text_input(), name == "Email", "{name}");
        assert_eq!(ui.secure_text_input(), name.ends_with("assword"), "{name}");
        if literal {
            assert_eq!(ui.text_traits().capitalizes(), Capitalize::None);
            assert!(!ui.text_traits().autocorrects());
        }
    }
}
