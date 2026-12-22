//! Galley's colour tokens (web `ui/src/index.css`) and the looks of pxui's own widgets.
use pxui::geom::Rgba;
use pxui::theme::ColorToken;
use pxui::{FontData, ThemeHandle, Ui, UiDesc};

// One variable face: every weight the web uses, 400 to 750.
const SANS: FontData<'static> = FontData(include_bytes!("../fonts/SourceSans3.ttf"));
// The faces the web's `ui-monospace, Menlo, Consolas, monospace` stack finds, regular then bold.
const MONO_FILES: &[&[&str]] = &[
    &["/System/Library/Fonts/Menlo.ttc"],
    &["/System/Library/Fonts/Core/Menlo.ttc"],
    &["/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf"],
    &["/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf", "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono-Bold.ttf"],
    &["/usr/share/fonts/TTF/DejaVuSansMono.ttf", "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf"],
    &["/usr/share/fonts/google-noto-vf/NotoSansMono[wght].ttf"],
];
/// The font family of code and terminals, for `Label::font`.
pub const MONO: u16 = 1;

static MONO_FACES: std::sync::OnceLock<Vec<FontData<'static>>> = std::sync::OnceLock::new();

// A machine without any of them uses the face built into pxui.
fn fonts() -> &'static [FontData<'static>] {
    static FONTS: std::sync::OnceLock<Vec<FontData<'static>>> = std::sync::OnceLock::new();
    FONTS.get_or_init(|| [vec![SANS], MONO_FACES.get().cloned().unwrap_or_else(|| vec![FontData(pxui::pragmasevka())])].concat())
}

macro_rules! colors {
    ($($(#[$doc:meta])* $name:ident = $light:literal $dark:literal;)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Slot { $($name),* }
        $($(#[$doc])* pub const $name: ColorToken = ColorToken(Slot::$name as u16);)*
        const COLORS: &[(ColorToken, u32, u32)] = &[$(($name, $light, $dark)),*];
    };
}

// Light and dark, 0xRRGGBBAA.
colors! {
    /// The page.
    BG = 0xffffffff 0x000000ff;
    /// Fields and code.
    SURFACE = 0xf2f2f0ff 0x141414ff;
    /// Hover and pressed.
    PRESS = 0xe6e6e3ff 0x262626ff;
    /// Ink; also 2 px edges.
    TEXT = 0x0a0a0aff 0xffffffff;
    /// Quiet ink: metadata only.
    TEXT2 = 0x545454ff 0xa8a8a8ff;
    /// The browser's own radio button: its fill, its ring, and the ring while it cannot be chosen.
    CONTROL = 0xffffffff 0x3b3b3bff;
    CONTROL_EDGE = 0x767676ff 0x858585ff;
    CONTROL_OFF = 0xd1d1d1ff 0x626262ff;
    /// "Your move" fill, never text.
    SIGNAL = 0xc6f432ff 0xc6f432ff;
    ON_SIGNAL = 0x0a0a0aff 0x0a0a0aff;
    /// Hover on the lime slab.
    SLAB_PRESS = 0x0000001a 0x0000001a;
    /// Fields on the lime slab.
    SURFACE_LIGHT = 0xf2f2f0ff 0xf2f2f0ff;
    RING = 0x0a0a0aff 0xc6f432ff;
    DANGER = 0xc4220fff 0xff6a4dff;
    ADD = 0x16964629 0x3cc87833;
    DEL = 0xc4220f24 0xff6a4d33;
    ADD_STRONG = 0x16964652 0x3cc87861;
    DEL_STRONG = 0xc4220f4d 0xff6a4d61;
    /// Behind dialogs.
    SCRIM = 0xffffffe0 0x000000d9;
    /// The 20 % ink line of a loading pane.
    SKELETON = 0x0a0a0a33 0xffffff33;
    CONTEXT_MESSAGES = 0x255bc5ff 0x7facffff;
    CONTEXT_TOOLS = 0x7941aaff 0xd199faff;
    TOMATO = 0xff4d2eff 0xff4d2eff;
    COBALT = 0x2d5bffff 0x2d5bffff;
    VIOLET = 0x8a4dffff 0x8a4dffff;
    TANGERINE = 0xff9500ff 0xff9500ff;
    AQUA = 0x00b8a9ff 0x00b8a9ff;
    PINK = 0xff3d9aff 0xff3d9aff;
    SUN = 0xffc800ff 0xffc800ff;
    LEAF = 0x1f9d55ff 0x3ccf7aff;
}

/// The identity colour of an agent CLI's data (bars, characters), never of a control.
pub fn harness_color(harness: &str) -> ColorToken {
    match harness {
        "claude" => TANGERINE,
        "codex" => COBALT,
        "cursor" => VIOLET,
        "grok" => SUN,
        "opencode" => AQUA,
        "omp" => PINK,
        "agy" => LEAF,
        _ => TEXT2,
    }
}

const LIGHT: &str = "tokens.panel = #ffffff
tokens.foreground = #0a0a0a
tokens.control = #ffffff
tokens.input = #f2f2f0
tokens.track = #f2f2f0
tokens.accent = #0a0a0a
tokens.dark = false
label.text = #0a0a0a
placeholder.text = #545454
menu_key.text = #545454
hint.text = #545454
menu.hover.fill = #0a0a0a
menu.hover.text = #ffffff
menu_danger.text = #c4220f
menu_danger.hover.fill = #c4220f
menu_danger.hover.text = #ffffff
ring.color = #0a0a0a
popup.fill = #ffffff
popup.shadow.color = #0a0a0a
modal.fill = #ffffff
modal.shadow.color = #ffffffe0
modal.shadow2.color = #0a0a0a
tooltip.fill = #ffffff
tooltip.shadow.color = #0a0a0a
field.fill = #f2f2f0
field.focus.border = #0a0a0a
scrollbar.fill = #0a0a0a33
";

const DARK: &str = "tokens.panel = #000000
tokens.foreground = #ffffff
tokens.control = #000000
tokens.input = #141414
tokens.track = #141414
tokens.accent = #ffffff
tokens.dark = true
label.text = #ffffff
placeholder.text = #a8a8a8
menu_key.text = #a8a8a8
hint.text = #a8a8a8
menu.hover.fill = #ffffff
menu.hover.text = #000000
menu_danger.text = #ff6a4d
menu_danger.hover.fill = #ff6a4d
menu_danger.hover.text = #000000
ring.color = #c6f432
popup.fill = #000000
popup.shadow.color = #ffffff
modal.fill = #000000
modal.shadow.color = #000000d9
modal.shadow2.color = #ffffff
tooltip.fill = #000000
tooltip.shadow.color = #ffffff
field.fill = #141414
field.focus.border = #ffffff
scrollbar.fill = #ffffff33
";

// Floating things: a 2 px edge outside the box, as CSS `box-shadow: 0 0 0 2px`; a modal's second shadow is its scrim.
const SHARED: &str = "tokens.ink_ground = none
tokens.space = 4 8 12 16
tokens.radius.small = 0
tokens.radius.medium = 0
tokens.radius.large = 0
tokens.type.display = 24
tokens.type.title = 16
tokens.type.body = 14
tokens.type.label = 12
tokens.density = 1
row_h = 32
control_h = 28
scrollbar_w = 4
scrollbar_gap = 2
ring.width = 2
scroll_view.border_w = 0
popup.border_w = 0
popup.shadow.spread = 2
modal.border_w = 0
modal.shadow.spread = 4096
modal.shadow2.spread = 2
tooltip.border_w = 0
tooltip.shadow.spread = 2
field.border_w = 0
scroll_view.border_w = 0
field.focus.border_w = 2
field.sides = all
label.selection = #c6f432
label.checked.text = #0a0a0a
field.selection = #c6f432
field.checked.text = #0a0a0a
search.selection = #c6f432
search.border_w = 0
scroll_view.border_w = 0
text_area.selection = #c6f432
text_field.body = galley
search_field.body = galley
menu_row.body = galley
picker.body = galley
picker_field.body = galley
separator.fill = #00000000
";

pub struct Theme {
    pub handle: ThemeHandle,
}

impl Theme {
    pub fn open(dark: bool) -> Result<Self, String> {
        let source = [SHARED, if dark { DARK } else { LIGHT }].concat();
        let mut handle = ThemeHandle::parse(&source).map_err(|error| error.to_string())?;
        for &(token, light, night) in COLORS {
            let [r, g, b, a] = if dark { night } else { light }.to_be_bytes();
            handle.set_color(token, Rgba::rgba(r, g, b, a));
        }
        Ok(Self { handle })
    }

    /// Finds the machine's code font with `read`, once per process and before the first `ui_desc`.
    pub fn read_fonts(read: impl Fn(&str) -> Option<Vec<u8>>) {
        MONO_FACES.get_or_init(|| {
            let files = MONO_FILES.iter().find_map(|files| files.iter().map(|path| read(path)).collect::<Option<Vec<_>>>());
            files.map_or_else(|| vec![FontData(pxui::pragmasevka())], |files| files.into_iter().map(|bytes| FontData(Vec::leak(bytes))).collect())
        });
    }

    pub fn ui_desc() -> UiDesc<'static> {
        UiDesc::DEFAULT.font_size(14.0).static_fonts(fonts())
    }

    pub fn apply(&self, ui: &mut Ui) -> Result<(), String> {
        crate::kit::register(ui).and_then(|()| ui.set_theme(&self.handle)).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_source_parses() {
        for dark in [false, true] {
            Theme::open(dark).unwrap().apply(&mut Ui::new(&Theme::ui_desc()).unwrap()).unwrap();
        }
    }

    #[test]
    fn bundled_font_supplies_every_weight() {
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

    #[test]
    fn code_uses_one_width_for_every_letter() {
        let mut ui = Ui::new(&Theme::ui_desc()).unwrap();
        let mut text = ui.text_service();
        let code = pxui::Label::BODY.font(MONO);
        let [thin, wide, bold] = [("iiii", code), ("MMMM", code), ("MMMM", code.bold())].map(|(value, label)| text.width(value, label, None).unwrap());
        assert_eq!((thin, wide), (wide, bold));
    }
}
