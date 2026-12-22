use super::Action;
use app_core::client::{Error, ErrorKind};
use app_core::readers::settings::{AgentDefaults, DefaultSetting};
use pxui::ui::Node;
use pxui::{Button, Label, Segment, Segmented, Toggle, Ui};

#[derive(Default)]
pub struct Defaults {
    value: Option<AgentDefaults>,
    load_error: Option<Error>,
    pending: Option<(DefaultSetting, bool)>,
    failed: Option<((DefaultSetting, bool), Error)>,
}

impl Defaults {
    pub fn loaded(&mut self, result: Result<AgentDefaults, Error>) {
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.load_error = None;
            }
            Err(error) => self.load_error = Some(error),
        }
    }

    pub fn begin(&mut self, setting: DefaultSetting, on: bool) {
        self.pending = Some((setting, on));
        self.failed = None;
    }

    pub fn finish(&mut self, result: Result<AgentDefaults, Error>) {
        if let Some(change) = self.pending.take() {
            match result {
                Ok(value) => self.loaded(Ok(value)),
                Err(error) if error.kind == ErrorKind::NeedsUpdate => self.loaded(Err(error)),
                Err(error) => self.failed = Some((change, error)),
            }
        }
    }

    pub(super) fn draw(&self, ui: &mut Ui, can_manage: bool, action: &mut Option<Action>) -> Option<pxui::Handle> {
        if self.value.is_none() && self.load_error.is_none() {
            return None;
        }
        let heading = ui.label("New chats", Label::TITLE);
        if self.load_error.as_ref().is_some_and(|error| error.kind == ErrorKind::NeedsUpdate) {
            ui.label("Needs update", Label::CAPTION);
            return Some(heading);
        }
        if let Some(mut value) = self.value {
            if let Some((setting, on)) = self.pending {
                value.set(setting, on);
            }
            let enabled = can_manage && self.pending.is_none();
            if let Some(bypass) = value.bypass_permissions {
                const PERMISSIONS: [Segment; 2] =
                    [Segment::new("Ask first"), Segment::new("Never ask")];
                ui.row(Node::row().gap(12.0), |ui| {
                    ui.label("Permissions", Label::BODY);
                    ui.disabled(!enabled, |ui| {
                        if let Some(choice) = ui
                            .segmented(
                                "permissions",
                                &PERMISSIONS,
                                Some(usize::from(bypass)),
                                &Segmented::DEFAULT.name("Permissions"),
                            )
                            .chosen
                            .filter(|choice| *choice != usize::from(bypass))
                        {
                            *action = Some(Action::ChangeDefault(
                                DefaultSetting::Permissions,
                                choice == 1,
                            ));
                        }
                    });
                });
            }
            for (key, label, setting, current) in [
                (
                    "helper-default",
                    "Helper chats skip asking",
                    DefaultSetting::Helpers,
                    value
                        .auto_approve_helpers
                        .filter(|_| value.bypass_permissions == Some(false)),
                ),
                (
                    "tool-default",
                    "Agentpack tools",
                    DefaultSetting::Tools,
                    Some(value.agentpack_tools),
                ),
                (
                    "subagent-default",
                    "Replace built-in subagents",
                    DefaultSetting::Subagents,
                    value.agentpack_tools.then_some(value.replace_subagents),
                ),
                (
                    "code-default",
                    "Code mode",
                    DefaultSetting::CodeMode,
                    value.code_mode.filter(|_| value.agentpack_tools),
                ),
                (
                    "remote-default",
                    "Commands on other machines",
                    DefaultSetting::RemoteCommands,
                    value
                        .remote_commands
                        .filter(|_| value.agentpack_tools && value.code_mode == Some(true)),
                ),
            ] {
                if let Some(on) = current {
                    if ui
                        .toggle(key, label, on, &Toggle::DEFAULT.disabled(!enabled))
                        .changed
                    {
                        *action = Some(Action::ChangeDefault(setting, !on));
                    }
                }
            }
        }
        if let Some(error) = &self.load_error {
            if show_error(
                ui,
                "Couldn't load new chat defaults",
                error,
                "retry-read-defaults",
                true,
            ) {
                *action = Some(Action::ReadDefaults);
            }
        }
        if let Some(((setting, on), error)) = &self.failed {
            if show_error(
                ui,
                "Couldn't change new chat defaults",
                error,
                "retry-save-default",
                can_manage,
            ) {
                *action = Some(Action::ChangeDefault(*setting, *on));
            }
        }
        Some(heading)
    }
}

fn show_error(ui: &mut Ui, message: &str, error: &Error, key: &'static str, retry: bool) -> bool {
    let mut clicked = false;
    ui.row(Node::row().gap(12.0), |ui| {
        ui.label(message, Label::CAPTION);
        if let Some(trace) = &error.trace {
            ui.label(trace, Label::MONO);
        }
        if retry {
            clicked = ui.button(key, "Retry", &Button::DEFAULT).clicked;
        }
    });
    clicked
}
