use crate::Theme;
use pxui::{FrameIn, Ui};

/// `pxui::doc::frames` with the app's own fonts.
pub fn frames(n: usize, build: &mut dyn FnMut(&mut Ui)) -> Ui {
    let mut ui = Ui::new(&Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for _ in 0..n { ui.frame(&FrameIn::new(320.0, 240.0), build).unwrap(); }
    ui
}
