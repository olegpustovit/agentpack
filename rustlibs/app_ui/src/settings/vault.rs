use super::PaneAction;
use app_core::client::Error;
use app_core::readers::{
    project::valid_env_name,
    system_panes::{can_share_with_agents, SecretKind},
};
use pxui::ui::Node;
use pxui::{Button, Label, TextField, Toggle, Ui};

pub(super) struct SecretForm {
    kind: SecretKind,
    label: String,
    address: String,
    fields: Vec<(u64, String, String)>,
    next_id: u64,
    share: bool,
}

impl SecretForm {
    pub(super) fn new(kind: SecretKind) -> Self {
        Self {
            kind,
            label: String::new(),
            address: String::new(),
            fields: vec![(0, String::new(), String::new())],
            next_id: 1,
            share: false,
        }
    }

    pub(super) fn draw(&mut self, ui: &mut Ui) -> Option<PaneAction> {
        let env = self.kind == SecretKind::Variable;
        ui.label(
            if env {
                "Add secret"
            } else {
                "Add token header"
            },
            Label::TITLE,
        );
        field(ui, "secret-label", "Name", &mut self.label, false);
        if !env {
            field(ui, "secret-url", "Server URL", &mut self.address, false);
        }
        let mut remove = None;
        let allow_remove = self.fields.len() > 1;
        for (index, (id, name, value)) in self.fields.iter_mut().enumerate() {
            ui.id(*id, |ui| {
                field(
                    ui,
                    "secret-name",
                    if env { "Variable" } else { "Header" },
                    name,
                    false,
                );
                field(ui, "secret-value", "Secret value", value, true);
                if allow_remove
                    && ui
                        .button("remove-secret-field", "Remove value", &Button::DEFAULT)
                        .clicked
                {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            self.fields.remove(index);
        }
        if ui
            .button(
                "add-secret-field",
                if env { "Add variable" } else { "Add header" },
                &Button::DEFAULT,
            )
            .clicked
        {
            self.fields
                .push((self.next_id, String::new(), String::new()));
            self.next_id += 1;
        }
        if env
            && ui
                .toggle(
                    "secret-agents",
                    "Give to agents on every machine",
                    self.share,
                    &Toggle::DEFAULT,
                )
                .changed
        {
            self.share = !self.share;
        }
        let names = |name: &str| {
            if env {
                valid_env_name(name)
            } else {
                !name.is_empty()
            }
        };
        let duplicate = self.fields.iter().enumerate().any(|(i, (_, name, _))| {
            self.fields[..i].iter().any(|(_, known, _)| {
                if env {
                    known.trim() == name.trim()
                } else {
                    known.trim().eq_ignore_ascii_case(name.trim())
                }
            })
        });
        let reserved = self.share
            && self
                .fields
                .iter()
                .any(|(_, name, _)| !can_share_with_agents(name.trim()));
        if duplicate {
            ui.label("Give each value its own name", Label::CAPTION);
        }
        if reserved {
            ui.label(
                "Host environment variables cannot be given to agents",
                Label::CAPTION,
            );
        }
        if self.share
            && self.fields.iter().any(|(_, name, _)| {
                ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "NODE_OPTIONS"]
                    .iter()
                    .any(|key| key.eq_ignore_ascii_case(name.trim()))
            })
        {
            ui.label("These values change how agents run", Label::CAPTION);
        }
        let ready = !duplicate
            && !reserved
            && (if env {
                !self.label.trim().is_empty()
            } else {
                !self.address.trim().is_empty()
            })
            && self
                .fields
                .iter()
                .all(|(_, name, value)| names(name.trim()) && !value.is_empty());
        if !ui
            .button("save-secret", "Save", &Button::DEFAULT.disabled(!ready))
            .clicked
        {
            return None;
        }
        Some(PaneAction::SaveSecret {
            kind: self.kind,
            address: std::mem::take(&mut self.address),
            label: std::mem::take(&mut self.label),
            values: self
                .fields
                .drain(..)
                .map(|(_, name, value)| (name, value))
                .collect(),
            share: self.share,
        })
    }
}

fn field(ui: &mut Ui, key: &'static str, name: &'static str, value: &mut String, secure: bool) {
    ui.label(name, Label::BODY);
    if let Some(edited) = ui
        .text_field(key, value, &TextField::DEFAULT.name(name).secure(secure))
        .changed
    {
        value.clear();
        value.push_str(edited);
    }
}

pub(super) struct ConnectAttempt {
    address: Box<str>,
    label: Box<str>,
    state: ConnectState,
}

#[derive(Clone)]
pub enum ConnectState {
    Opening,
    Waiting,
    Connected,
    Failed(Error),
}

impl ConnectAttempt {
    pub(super) fn new(address: Box<str>, label: Box<str>) -> Self {
        Self {
            address,
            label,
            state: ConnectState::Opening,
        }
    }

    pub(super) fn state(&mut self, state: ConnectState) {
        self.state = state;
    }

    pub(super) fn busy(&self) -> bool {
        matches!(self.state, ConnectState::Opening | ConnectState::Waiting)
    }

    pub(super) fn draw(&self, ui: &mut Ui, action: &mut Option<PaneAction>) {
        let message = match self.state {
            ConnectState::Opening => "Opening sign-in",
            ConnectState::Waiting => "Finish signing in in your browser",
            ConnectState::Connected => "Connection signed in",
            ConnectState::Failed(_) => "Couldn't complete the connection",
        };
        ui.row(Node::row().gap(8.0), |ui| {
            ui.label(message, Label::BODY);
            if matches!(self.state, ConnectState::Waiting)
                && ui
                    .button("stop-connection-wait", "Stop waiting", &Button::DEFAULT)
                    .clicked
            {
                *action = Some(PaneAction::StopConnectionWait);
            }
            if let ConnectState::Failed(error) = &self.state {
                if let Some(trace) = &error.trace {
                    ui.label(trace, Label::MONO);
                }
                if ui
                    .button("retry-connect", "Retry sign-in", &Button::DEFAULT)
                    .clicked
                {
                    *action = Some(PaneAction::Connect {
                        address: self.address.clone(),
                        label: self.label.clone(),
                    });
                }
            }
        });
    }
}

#[cfg(any(test, feature = "fixtures"))]
pub(super) fn secret_fixture() -> SecretForm {
    let mut form = SecretForm::new(SecretKind::Variable);
    form.label = "Fixture secret".into();
    form.fields[0].1 = "BUILD_TOKEN".into();
    form.fields[0].2 = "synthetic-only".into();
    form
}

#[cfg(test)]
#[test]
fn settings_vault_secret_values_are_secure_in_accessibility() {
    use pxui::{A11yStates, FrameIn, Role};
    let mut form = secret_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(900.0, 900.0), &mut |ui| {
        form.draw(ui);
    })
    .unwrap();
    let secret = ui
        .a11y_nodes()
        .iter()
        .find(|node| node.is_role(Role::TextField) && ui.a11y_name_of(node) == "Secret value")
        .unwrap();
    assert_ne!(secret.states & A11yStates::SECURE.bits(), 0);
    assert_eq!(ui.a11y_value_of(secret), None);
}
