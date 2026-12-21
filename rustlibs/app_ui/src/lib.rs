#![forbid(unsafe_code)]

use app_core::store::Store;
use pxui::{ui::Node, Button, Label, Ui};

pub fn app(ui: &mut Ui, store: &Store) -> bool {
    let mut toggle = false;
    ui.column(Node::column(), |ui| {
        ui.label(store.title, Label::TITLE);
        toggle = ui
            .button("switch-label", "Switch label", &Button::DEFAULT)
            .clicked;
    });
    toggle
}
