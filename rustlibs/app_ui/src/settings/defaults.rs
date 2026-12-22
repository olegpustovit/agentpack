//! What new chats start with: the web's `features/settings/agent-rows.tsx`.
use super::*;
use app_core::readers::settings::AgentDefaults;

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
            Ok(value) => (self.value, self.load_error) = (Some(value), None),
            Err(error) => self.load_error = Some(error),
        }
    }

    pub fn begin(&mut self, setting: DefaultSetting, on: bool) { (self.pending, self.failed) = (Some((setting, on)), None); }

    pub fn finish(&mut self, result: Result<AgentDefaults, Error>) {
        if let Some(change) = self.pending.take() {
            match result {
                Ok(value) => self.loaded(Ok(value)),
                Err(error) if error.kind == ErrorKind::NeedsUpdate => self.loaded(Err(error)),
                Err(error) => self.failed = Some((change, error)),
            }
        }
    }

    pub(super) fn ready(&self) -> bool { self.value.is_some() || self.load_error.is_some() }

    fn shown(&self) -> Option<AgentDefaults> {
        let mut value = self.value?;
        if let Some((setting, on)) = self.pending { value.set(setting, on); }
        Some(value)
    }

    pub(super) fn never_asks(&self) -> bool { self.shown().is_some_and(|value| value.bypass_permissions == Some(true)) }

    /// Returns where the Permissions menu opens.
    pub(super) fn draw(&self, ui: &mut Ui, ledger: Ledger, mine: bool, action: &mut Option<Action>) -> Option<Rect> {
        let mut menu = None;
        if self.load_error.as_ref().is_some_and(|error| error.kind == ErrorKind::NeedsUpdate) {
            ledger.row(ui, "defaults-update", "Update this gateway to change these.", None, Slot::None, "");
            return None;
        }
        if let Some(value) = self.shown() {
            if let Some(never) = value.bypass_permissions {
                ledger.lead(ui, "Permissions", never.then_some(&"Run commands and edit files without asking." as &dyn fmt::Display), false, if mine { First::Word } else { First::Text }, |ui| {
                    let text = if never { "Never ask" } else { "Ask first" };
                    if mine { menu = ledger::value(ui, "permissions", "Permissions", text); } else { ui.label(text, BODY.color(TEXT2)); }
                });
            }
            let tools = value.agentpack_tools;
            for (key, name, note, indent, setting, on) in [
                ("helper-default", "Helper chats skip asking", "", true, DefaultSetting::Helpers, value.auto_approve_helpers.filter(|_| value.bypass_permissions == Some(false))),
                ("tool-default", "agentpack tools", "Helpers, other chats, questions, packages.", false, DefaultSetting::Tools, Some(tools)),
                ("subagent-default", "Replace built-in subagents", "", true, DefaultSetting::Subagents, tools.then_some(value.replace_subagents)),
                ("code-default", "Code mode", "Chats act only through scripts.", true, DefaultSetting::CodeMode, value.code_mode.filter(|_| tools)),
                ("remote-default", "Commands on other machines", "", true, DefaultSetting::RemoteCommands, value.remote_commands.filter(|_| tools && value.code_mode == Some(true))),
            ] {
                let Some(on) = on else { continue };
                ledger.lead(ui, name, (!note.is_empty()).then_some(&note as &dyn fmt::Display), indent, if mine { First::Switch } else { First::Text }, |ui| {
                    if ledger::toggle(ui, ledger, key, name, on, mine) && self.pending.is_none() { *action = Some(Action::ChangeDefault(setting, !on)); }
                });
            }
        }
        if let Some(error) = &self.load_error {
            if ledger::load_error(ui, "new chat defaults", error) { *action = Some(Action::ReadDefaults); }
        }
        if let Some(((setting, on), error)) = &self.failed {
            ui.row(Node::row().w(pxui::ui::Size::Grow).gap(S[4]).align(Align::Center), |ui| {
                ledger::refusal(ui, "Couldn't change new chat defaults:", error);
                if mine && kit::word(ui, "retry-default", "Retry").clicked { *action = Some(Action::ChangeDefault(*setting, *on)); }
            });
        }
        menu
    }
}
