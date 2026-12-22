use pxui::{FontData, ThemeHandle, Ui, UiDesc};

// The collection shares identical tables between the regular and semibold faces.
const FONT_DATA: [FontData<'static>; 1] = [FontData(include_bytes!("../fonts/SourceSans3.ttc"))];

const LIGHT: &str = r#"tokens.panel = #ffffff
tokens.foreground = #0a0a0a
tokens.control = #ffffff
tokens.input = #f2f2f0
tokens.track = #f2f2f0
tokens.accent = #0a0a0a
tokens.ink_ground = none
tokens.space = 4 8 12 16
tokens.radius.small = 0
tokens.radius.medium = 0
tokens.radius.large = 0
tokens.type.display = 24
tokens.type.title = 20
tokens.type.body = 14
tokens.type.label = 12
tokens.dark = false
tokens.density = 1
row_h = 40
control_h = 28
scrollbar_w = 4
scrollbar_gap = 2
"#;

const DARK: &str = r#"tokens.panel = #000000
tokens.foreground = #ffffff
tokens.control = #000000
tokens.input = #141414
tokens.track = #141414
tokens.accent = #ffffff
tokens.ink_ground = none
tokens.space = 4 8 12 16
tokens.radius.small = 0
tokens.radius.medium = 0
tokens.radius.large = 0
tokens.type.display = 24
tokens.type.title = 20
tokens.type.body = 14
tokens.type.label = 12
tokens.dark = true
tokens.density = 1
row_h = 40
control_h = 28
scrollbar_w = 4
scrollbar_gap = 2
"#;

pub struct Theme {
    pub handle: ThemeHandle,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_source_parses() {
        Theme::open(false).unwrap();
        Theme::open(true).unwrap();
    }

    #[test]
    fn bundled_collection_supplies_both_font_weights() {
        let mut ui = Ui::new(&Theme::ui_desc()).unwrap();
        let mut text = ui.text_service();
        let sample = "Checkout fiancée — 0123";
        let mut semibold = pxui::TextSpan::new(0, sample.len() as u32);
        semibold.weight = 600;
        let [regular_width, semibold_width] = [&[][..], &[semibold][..]].map(|spans| {
            text.measure_spans(sample, pxui::Label::BODY, None, spans)
                .unwrap()
                .width
        });
        assert!(regular_width > 0.0 && semibold_width > 0.0);
        assert_ne!(regular_width, semibold_width);
    }
}

impl Theme {
    pub fn open(dark: bool) -> Result<Self, String> {
        let source = if dark { DARK } else { LIGHT };
        let handle = ThemeHandle::parse(source).map_err(|error| error.to_string())?;
        Ok(Self { handle })
    }

    pub fn ui_desc() -> UiDesc<'static> {
        UiDesc::DEFAULT.font_size(14.0).static_fonts(&FONT_DATA)
    }

    pub fn apply(&self, ui: &mut Ui) -> Result<(), String> {
        ui.set_theme(&self.handle).map_err(|error| error.to_string())
    }
}
