use pxui::ui::{Node, Presentation, Role};
use pxui::{Overlay, Toast, ToastAnchor, Ui};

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

#[derive(Clone, Debug, Default)]
pub struct Alerts {
    pub hud: Option<Hud>,
    pub banner: Option<Banner>,
    pub confirm: Confirm,
}

impl Alerts {
    pub fn hud_error(&mut self, message: &'static str, trace: impl Into<Box<str>>, id: i64) {
        self.hud_failure(message, Some(trace.into()), id);
    }

    pub fn hud_failure(&mut self, message: &'static str, trace: Option<Box<str>>, id: i64) {
        self.hud = Some(Hud { sticky: true, message, trace, id });
    }

    pub fn hud_success(&mut self, message: &'static str, id: i64) {
        self.hud = Some(Hud { sticky: false, message, trace: None, id });
    }

    pub fn banner_info(&mut self, text: &'static str) {
        self.banner = Some(Banner { text });
    }

    pub fn confirm_irreversible(&mut self, title: &'static str, body: &'static str) {
        self.confirm = Confirm { title, body, open: true, result: None };
    }

    pub fn take_confirmation(&mut self) -> Option<bool> {
        self.confirm.result.take()
    }

    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        if let Some(banner) = self.banner {
            ui.label(banner.text, pxui::Label::BODY);
        }
        if let Some(hud) = &self.hud {
            if hud.sticky {
                let mut dismissed = false;
                let bar = ui.row(Node::row().gap(8.0).role(Role::StatusBar), |ui| {
                    ui.label(hud.message, pxui::Label::CAPTION);
                    if let Some(trace) = &hud.trace {
                        ui.label(trace, pxui::Label::CAPTION);
                    }
                    dismissed = ui.button("dismiss-hud", "Dismiss", &pxui::Button::DEFAULT).clicked;
                });
                ui.a11y_name(&bar, "Failed. Retry");
                if dismissed {
                    self.hud = None;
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
