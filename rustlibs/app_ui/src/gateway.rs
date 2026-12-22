use app_core::auth::AuthError;
use app_core::readers::status::Status;
use pxui::ui::{Node, Size};
use pxui::{Button, Label, Spinner, TextField, Ui};

#[derive(Default)]
pub struct GatewayForm {
    pub address: String,
    pub status: Option<Status>,
    pub error: Option<AuthError>,
    pub since: Option<f64>,
    pub unreachable: bool,
    recovery: bool,
    email: String,
    password: String,
    confirm: String,
}

pub enum GatewayAction {
    Connect(String),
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
        ui.column(Node::column().w(Size::Grow).h(Size::Grow).pad_x(32.0).pad_y(24.0).gap(12.0), |ui| {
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
                        if let Some(value) = ui.text_field("gateway-email", &self.email, &TextField::DEFAULT.name(name)).changed {
                            value.clone_into(&mut self.email);
                            self.error = None;
                        }
                        let name = if claim && legacy { "Current gateway password" } else { "Password" };
                        if let Some(value) = ui.text_field("gateway-password", &self.password, &TextField::DEFAULT.name(name).secure(true)).changed {
                            value.clone_into(&mut self.password);
                            self.error = None;
                        }
                        if claim && !legacy {
                            const CONFIRM: TextField<'static> = TextField::DEFAULT.name("Confirm password").secure(true);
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
                const ADDRESS: TextField<'static> = TextField::DEFAULT.name("Gateway address");
                if let Some(value) = ui.text_field("gateway-address", &self.address, &ADDRESS).changed {
                    value.clone_into(&mut self.address);
                    if !known {
                        self.error = None;
                    }
                }
                if !known {
                    self.draw_error(ui);
                }
                ui.row(Node::row().gap(8.0), |ui| {
                    if ui.button("gateway-connect", "Connect", &Button::DEFAULT.disabled(self.address.trim().is_empty())).clicked {
                        action = Some(GatewayAction::Connect(self.address.clone()));
                    }
                    if ui.button("gateway-local", "Use local gateway", &Button::DEFAULT).clicked {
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
            if let Some(trace) = &error.trace {
                ui.label(trace, Label::MONO);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn gateway_claim_and_sign_in_use_secure_password_fields() {
    use pxui::{testing, Role};
    let mut entry = GatewayForm {
        status: Some(Status::default()),
        password: "fixture-private".into(),
        ..GatewayForm::default()
    };
    let mut ui = pxui::doc::frames(2, &mut |ui| {
        entry.draw(ui, false);
    });
    assert!(testing::find(&ui, Role::Button, "Claim gateway").is_some());
    assert!(testing::find(&ui, Role::TextField, "Confirm password").is_some());
    assert!(ui
        .a11y_nodes()
        .iter()
        .all(|node| ui.a11y_value_of(node) != Some("fixture-private")));
    entry.status.as_mut().unwrap().claimed = true;
    testing::frame(&mut ui, &[], &mut |ui| {
        entry.draw(ui, false);
    });
    assert!(testing::find(&ui, Role::Button, "Sign in").is_some());
    assert!(testing::find(&ui, Role::TextField, "Confirm password").is_none());
    entry.unreachable = true;
    testing::frame(&mut ui, &[], &mut |ui| {
        entry.draw(ui, true);
    });
    assert!(testing::find(&ui, Role::Label, "Couldn’t reach the gateway").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
}
