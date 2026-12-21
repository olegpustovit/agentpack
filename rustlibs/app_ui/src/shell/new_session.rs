use app_core::store::Store;
use pxui::{Overlay, Ui};
use pxui::ui::Presentation;

use crate::route::Route;

#[derive(Clone, Copy, Debug, Default)]
pub struct NewSheet {
    pub open: bool,
    pub machine: usize,
    pub folder: usize,
    pub agent: usize,
    pub terminal: bool,
}

impl NewSheet {
    pub fn sync(&mut self, route: &Route) {
        self.open = matches!(route, Route::Sessions { filters } if filters.new);
    }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store) -> bool {
        if !self.open {
            return false;
        }
        let mut dirty = false;
        ui.modal("new-session", &Overlay::DEFAULT.name("New session").present(Presentation::Bottom), |ui| {
            ui.label("New session", pxui::Label::TITLE);
            if !store.gateways.is_empty() {
                let gateway = &store.gateways[self.machine % store.gateways.len()];
                ui.label(gateway.name.as_ref(), pxui::Label::BODY);
                if ui.button("machine-next", "Next machine", &pxui::Button::DEFAULT).clicked {
                    self.machine = self.machine.wrapping_add(1);
                    dirty = true;
                }
            }
            ui.label("/projects/agentpack", pxui::Label::BODY);
            if ui.button("folder-next", "Next folder", &pxui::Button::DEFAULT).clicked {
                self.folder = self.folder.wrapping_add(1);
                dirty = true;
            }
            ui.label("claude", pxui::Label::BODY);
            if ui.button("start-chat", "Start chat", &pxui::Button::DEFAULT).clicked {
                self.open = false;
                dirty = true;
            }
        });
        dirty
    }

    pub fn contract_started(&self) -> bool {
        !self.open && self.folder > 0
    }
}
