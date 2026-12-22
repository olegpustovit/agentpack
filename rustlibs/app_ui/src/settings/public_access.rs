use super::Action;
use app_core::client::{Error, ErrorKind};
use app_core::readers::{
    settings::PublicAccess,
    system_actions::{PublicChange, PublicReport, PublicResult},
};
use pxui::{Button, Label, TextField, Toggle, Ui};

#[derive(Clone, PartialEq, Eq)]
pub enum PublicAction {
    Check(Box<str>),
    Enable {
        requested: Box<str>,
        origin: Box<str>,
    },
    Disable,
}

impl PublicAction {
    pub fn change(&self) -> PublicChange<'_> {
        match self {
            Self::Check(address) => PublicChange::Check(address),
            Self::Enable { origin, .. } => PublicChange::Enable(origin),
            Self::Disable => PublicChange::Disable,
        }
    }

    fn applies_to(&self, candidate: &str) -> bool {
        match self {
            Self::Check(address)
            | Self::Enable {
                requested: address, ..
            } => address.as_ref() == candidate,
            Self::Disable => true,
        }
    }
}

#[derive(Default)]
pub(super) struct PublicForm {
    address: String,
    checked: Option<(Box<str>, Box<str>)>,
    pending: Option<PublicAction>,
    last: Option<(PublicAction, Result<PublicReport, Error>)>,
}

impl PublicForm {
    pub(super) fn begin(&mut self, action: PublicAction) {
        if matches!(action, PublicAction::Check(_)) {
            self.checked = None;
        }
        self.pending = Some(action);
        self.last = None;
    }

    pub(super) fn finish(
        &mut self,
        action: PublicAction,
        report: Result<PublicReport, Error>,
    ) -> Option<PublicAccess> {
        if self.pending.as_ref() != Some(&action) {
            return None;
        }
        self.pending = None;
        if let Ok(report) = &report {
            if let (PublicAction::Check(requested), Some(PublicResult::Verified(origin))) =
                (&action, &report.result)
            {
                self.checked = Some((requested.clone(), origin.clone()));
            }
        }
        match report {
            Ok(PublicReport {
                result: Some(PublicResult::Changed(public)),
                ..
            }) => {
                self.checked = None;
                Some(public)
            }
            report => {
                self.last = Some((action, report));
                None
            }
        }
    }

    pub(super) fn draw(
        &mut self,
        ui: &mut Ui,
        public: &PublicAccess,
        can_manage: bool,
        action: &mut Option<Action>,
    ) {
        let pending = self.pending.is_some();
        let locked = public.pinned || !can_manage;
        if public.enabled {
            if ui
                .toggle(
                    "public",
                    "Public access",
                    true,
                    &Toggle::DEFAULT.disabled(locked || pending),
                )
                .changed
            {
                *action = Some(Action::Public(PublicAction::Disable));
            }
            if let Some(origin) = &public.origin {
                ui.label(origin, Label::CAPTION);
                if ui
                    .button("copy-mcp", "Copy MCP address", &Button::DEFAULT)
                    .clicked
                {
                    let _ = ui.request_clipboard_write(&format!("{origin}/mcp"));
                }
            }
        } else {
            ui.label("Public access", Label::BODY);
        }
        if locked {
            ui.label(
                if public.pinned {
                    "Managed by AGENTPACK_PUBLIC_URL"
                } else {
                    "Only the gateway owner can change public access"
                },
                Label::CAPTION,
            );
            return;
        }
        if !public.enabled && public.catch_all && public.candidate.is_none() {
            let field = TextField::SEARCH.name("Public address");
            ui.disabled(pending, |ui| {
                if let Some(value) = ui
                    .text_field("public-address", &self.address, &field)
                    .changed
                {
                    self.address.clear();
                    self.address.push_str(value);
                }
            });
        }
        let candidate = public.candidate.as_deref().unwrap_or(self.address.trim());
        if let Some(pending) = &self.pending {
            ui.label(
                match pending {
                    PublicAction::Disable => "Turning off public access",
                    PublicAction::Check(_) | PublicAction::Enable { .. } => "Checking HTTPS",
                },
                Label::CAPTION,
            );
            return;
        }
        if !public.enabled {
            if let Some((requested, origin)) = self
                .checked
                .as_ref()
                .filter(|(requested, _)| requested.as_ref() == candidate)
            {
                ui.label("Address passed the public access checks", Label::CAPTION);
                ui.label(origin, Label::CAPTION);
                if ui
                    .button("enable-public", "Enable access", &Button::DEFAULT)
                    .clicked
                {
                    *action = Some(Action::Public(PublicAction::Enable {
                        requested: requested.clone(),
                        origin: origin.clone(),
                    }));
                }
            } else if candidate.is_empty() {
                ui.label(
                    "Only this machine and your tailnet can reach the gateway",
                    Label::CAPTION,
                );
            } else if ui
                .button("check-public", "Check address", &Button::DEFAULT)
                .clicked
            {
                *action = Some(Action::Public(PublicAction::Check(candidate.into())));
            }
        }
        if let Some((attempt, report)) = self
            .last
            .as_ref()
            .filter(|(attempt, _)| attempt.applies_to(candidate))
        {
            let (failure, trace) = match report {
                Ok(report) => {
                    for check in &report.checks {
                        let label = match check.check.as_ref() {
                            "reachable" => "Reachable",
                            "sign_in" => "Sign-in required",
                            "cookies" => "Secure cookies",
                            "mcp" => "MCP sign-in",
                            _ => continue,
                        };
                        ui.label_fmt(
                            format_args!(
                                "{label} · {}",
                                if check.ok { "Passed" } else { "Failed" }
                            ),
                            Label::BODY,
                        );
                        ui.label(&check.detail, Label::CAPTION);
                    }
                    (
                        report
                            .result
                            .is_none()
                            .then_some("Couldn't verify public access"),
                        report.trace.as_deref(),
                    )
                }
                Err(error) => (
                    Some(match (&error.kind, attempt) {
                        (ErrorKind::InvalidResponse, PublicAction::Check(_)) => {
                            "Enter a host name or HTTPS origin without a path"
                        }
                        _ => "Couldn't change public access",
                    }),
                    error.trace.as_deref(),
                ),
            };
            if let Some(failure) = failure {
                ui.label(failure, Label::BODY);
                if let Some(trace) = trace {
                    ui.label(trace, Label::MONO);
                }
                if ui.button("retry-public", "Retry", &Button::DEFAULT).clicked {
                    *action = Some(Action::Public(attempt.clone()));
                }
            }
        }
    }
}
