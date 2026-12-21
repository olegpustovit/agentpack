use pxui::Ui;

/// Key bar above the software keyboard for the chat terminal.
pub fn draw(ui: &mut Ui) -> bool {
    let keyboard = ui.keyboard();
    if keyboard.flags & pxui::Keyboard::VALID == 0 || keyboard.frame[3] <= 0.0 {
        return false;
    }
    let mut dirty = false;
    ui.row(pxui::ui::Node::row(), |ui| {
        for (id, label) in [
            ("term-esc", "Esc"),
            ("term-tab", "Tab"),
            ("term-ctrl", "Ctrl"),
            ("term-left", "←"),
            ("term-right", "→"),
        ] {
            if ui.button(id, label, &pxui::Button::DEFAULT).clicked {
                dirty = true;
            }
        }
    });
    dirty
}
