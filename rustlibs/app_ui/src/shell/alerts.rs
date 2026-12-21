use pxui::{Overlay, Toast, Ui};
use pxui::ui::Presentation;

#[derive(Clone, Copy, Debug, Default)]
pub struct Hud {
    pub sticky: bool,
    pub message: &'static str,
    pub trace: &'static str,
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
}

#[derive(Clone, Debug, Default)]
pub struct Alerts {
    pub hud: Option<Hud>,
    pub banner: Option<Banner>,
    pub confirm: Confirm,
}

impl Alerts {
    pub fn hud_error(&mut self, message: &'static str, trace: &'static str, id: i64) {
        self.hud = Some(Hud { sticky: true, message, trace, id });
    }

    pub fn hud_success(&mut self, message: &'static str, id: i64) {
        self.hud = Some(Hud { sticky: false, message, trace: "", id });
    }

    pub fn banner_info(&mut self, text: &'static str) {
        self.banner = Some(Banner { text });
    }

    pub fn confirm_irreversible(&mut self, title: &'static str, body: &'static str) {
        self.confirm = Confirm { title, body, open: true };
    }

    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        if let Some(banner) = self.banner {
            ui.label(banner.text, pxui::Label::BODY);
            dirty = true;
        }
        if let Some(hud) = self.hud {
            let text = if hud.sticky { "Failed. Retry" } else { hud.message };
            let toast = [Toast::new(hud.id, text)];
            let _chosen = ui.toasts("shell-hud", &toast, if hud.sticky { 0.0 } else { 4.0 });
            if hud.sticky {
                ui.label(hud.trace, pxui::Label::CAPTION);
            } else {
                self.hud = None;
            }
        }
        if self.confirm.open {
            let mut closed = false;
            ui.modal("shell-confirm", &Overlay::DEFAULT.name(self.confirm.title).present(Presentation::Centered), |ui| {
                ui.label(self.confirm.body, pxui::Label::BODY);
                closed |= ui.button("confirm-yes", "Confirm", &pxui::Button::DEFAULT).clicked;
                closed |= ui.button("confirm-no", "Cancel", &pxui::Button::DEFAULT).clicked;
            });
            if closed {
                self.confirm.open = false;
                dirty = true;
            }
        }
        dirty
    }
}
