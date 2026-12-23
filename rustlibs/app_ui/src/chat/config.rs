//! The words under the composer: permissions, model and effort, context, with their menus (web "chat-config.tsx", "context-meter.tsx").
use app_core::text::Text;
use smallvec::SmallVec;
use super::composer::small_edge;
use super::popover::{chevron, menu, menu_rows, popover, Picked, Row};
use crate::kit::{self, ink, BODY, CTL, META, S, SMALL, SURFACE, TEXT, TEXT2};
use crate::shell::session_head::harness_name;
use app_core::store::{ConfigKind, ConfigRole, ConfigSetting};
use pxui::theme::ColorToken;
use pxui::ui::{Look, Node, Overlay, Size, States};
use pxui::{Fill, KeyCode, Mods, Point, Pressable, Rect, Response, Rgba, Role, Ui};

#[derive(Clone, Copy, Debug)]
pub enum ConfigAction {
    Choose(usize, usize),
    Toggle(usize, usize),
    Role { model: (usize, usize), effort: Option<(usize, usize)> },
    OmpSettings,
    /// The chat carries on with another agent.
    ContinueWith(&'static str),
    /// Sends the agent's own /compact or /context.
    Compact,
    Report,
    /// A menu opened or closed.
    Menu,
}

/// What the agent reported of its context window.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub percent: u8,
    pub label: &'a str,
    pub used: u64,
    pub limit: u64,
    /// Tokens of messages, tools and the rest, estimated from the chat; none where the agent has its own report.
    pub parts: Option<[u64; 3]>,
    pub report: bool,
    pub compact: bool,
}

pub struct ConfigView<'a> {
    pub harness: &'a str,
    pub options: &'a [ConfigSetting],
    pub pending: &'a dyn Fn(&ConfigSetting) -> Option<usize>,
    pub context: Option<Context<'a>>,
    /// Another agent can take the chat over.
    pub switch: bool,
    /// The agents its machine does not have.
    pub missing: &'a [Box<str>],
    /// Oh My Pi chat roles, when the settings page can be opened from here.
    pub omp_roles: Option<&'a [(&'static str, Box<str>)]>,
}

const LIT: States = States::of(Look::NONE.fill(ink(SURFACE)));
const AGENTS: [&str; 7] = ["claude", "codex", "grok", "omp", "opencode", "cursor", "agy"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    Permissions,
    Effort { models: bool, agents: bool },
    Context,
}

#[derive(Default)]
pub struct Config {
    choices: Vec<Option<usize>>,
    open: Option<(Open, Rect)>,
    lit: Option<usize>,
    model: Rect,
    drag: Option<usize>,
    confirm: Option<&'static str>,
    wanted: bool,
}

impl Config {
    #[cfg(any(test, feature = "fixtures"))]
    pub(super) fn new(chat: &app_core::store::Chat) -> Self { Self { choices: vec![None; chat.config.len()], ..Self::default() } }

    /// The context popover is open, so its breakdown is wanted.
    pub fn shows_context(&self) -> bool { matches!(self.open, Some((Open::Context, _))) }

    pub fn shows_models(&self) -> bool { matches!(self.open, Some((Open::Effort { models: true, .. }, _))) }

    /// The agents that could take over are listed, so which of them are installed is wanted.
    pub fn shows_agents(&self) -> bool { matches!(self.open, Some((Open::Effort { agents: true, .. }, _))) }

    /// The model in use, when there is a choice of them.
    pub fn model_name(options: &[ConfigSetting]) -> Option<&str> {
        options.iter().find_map(|option| match &option.kind {
            ConfigKind::Choice { selected, choices } if option.role == ConfigRole::Model => choices.get(*selected).map(|choice| recommended(&choice.name)),
            _ => None,
        })
    }

    /// Opens the model and effort popover, as its word does.
    pub fn show_model(&mut self) { self.wanted = true; }

    pub fn draw<'a>(&mut self, ui: &mut Ui, view: &ConfigView<'a>) -> Option<ConfigAction> {
        let mut action = None;
        let selected = |i: usize| {
            let option = &view.options[i];
            (view.pending)(option).or_else(|| self.choices.get(i).copied().flatten())
        };
        let choice = |role: ConfigRole| view.options.iter().enumerate().find_map(|(i, option)| match &option.kind {
            ConfigKind::Choice { selected: at, choices } if option.role == role => {
                let at = selected(i).filter(|&at| at < choices.len()).unwrap_or(*at);
                (at < choices.len()).then_some((i, at, choices.as_slice()))
            }
            _ => None,
        });
        let (permissions, model, effort) = (choice(ConfigRole::Permissions), choice(ConfigRole::Model), choice(ConfigRole::Effort));
        let fast = view.options.iter().enumerate().any(|(i, option)| {
            matches!(option.kind, ConfigKind::Toggle(on) if selected(i).map_or(on, |at| at != 0)) && Text::lowercase(&option.name).contains("fast")
        });
        let model_name = model.map_or_else(|| harness_name(view.harness), |(_, at, choices)| recommended(&choices[at].name));
        let mut open = None;
        if let Some((_, at, choices)) = permissions {
            let word = chosen(ui, "permissions", &text!("Permissions: {}", choices[at].name), &[short_mode(&choices[at].name)], if choices[at].dangerous { kit::DANGER } else { TEXT });
            if word.clicked { open = Some((Open::Permissions, ui.rect(&word.handle))); }
        }
        if !view.options.is_empty() || view.switch {
            let level = effort.filter(|(_, at, choices)| &*choices[*at].id != "default").map(|(_, at, choices)| Text::lowercase(level_label(&choices[at].name)));
            let mut words = SmallVec::<[&str; 16]>::new();
            if fast { words.push("fast"); }
            words.push(model_name);
            if let Some(level) = &level { words.push(level); }
            let effort = level.as_ref().map(|level| text!("{level} effort")).unwrap_or_default();
            let name = Text::joined(", ", [model_name, &effort, if fast { "Fast mode" } else { "" }]);
            let word = chosen(ui, "model-effort", &name, &words, TEXT);
            if std::mem::take(&mut self.wanted) || word.clicked { open = Some((Open::Effort { models: false, agents: false }, ui.rect(&word.handle))); }
        }
        if let Some(context) = view.context {
            let color = if context.percent >= 90 { kit::DANGER } else { TEXT2 };
            let word = kit::text_button(ui, "context", context.label, SMALL.color(color), color, *CTL, false);
            ui.a11y_name(&word.handle, &text!("Context {}% full", context.percent));
            if word.clicked { open = Some((Open::Context, ui.rect(&word.handle))); }
        }
        if let Some(next) = open {
            self.open = if self.open.is_some_and(|(open, _)| std::mem::discriminant(&open) == std::mem::discriminant(&next.0)) { None } else { Some(next) };
            self.lit = None;
            return Some(ConfigAction::Menu);
        }
        match self.open {
            Some((Open::Permissions, anchor)) => {
                let Some((option, at, choices)) = permissions else { self.open = None; return None };
                let mut rows = SmallVec::<[_; 16]>::new();
                rows.push(Row::head("Permissions"));
                for (i, choice) in choices.iter().enumerate() {
                    if choice.dangerous && i > 0 && !choices[i - 1].dangerous { rows.push(Row::Gap(11.0)); }
                    rows.push(Row::Item { text: &choice.name, note: "", checked: Some(i == at), keys: "", danger: choice.dangerous, off: choice.unavailable, action: ConfigAction::Choose(option, i) });
                }
                match menu(ui, "permission-menu", "Permissions", Point::new(anchor.x, anchor.y - 6.0), 0.0, 192.0, false, &rows, &mut self.lit) {
                    Picked::Row(next) => action = Some(next),
                    Picked::Closed => self.close(&mut action),
                    Picked::Nothing => {}
                }
            }
            Some((Open::Effort { models, agents }, anchor)) => {
                let levels: SmallVec<[_; 16]> = effort.iter().flat_map(|(_, _, choices)| choices.iter().enumerate()).filter(|(_, level)| &*level.id != "default" && !level.unavailable).collect();
                let slider = levels.len() > 1;
                let (line, word_h) = if kit::phone() { (21.25, *CTL) } else { (17.5, 24.0) };
                let h = 16.0 + word_h + if effort.is_some() { line } else { 0.0 } + if slider { S[3] + 28.0 } else { 0.0 };
                let at = Point::new(super::popover::over(ui, anchor, 272.0), anchor.y - 6.0 - h);
                let mut toggle = false;
                let popup = popover(ui, "model-effort-menu", &Overlay::DEFAULT.name("Model and effort").at(at).w_px(272.0).h_px(h), true, S[3], |ui| {
                    ui.column(Node::column().w(Size::Grow).gap(S[3]), |ui| {
                        ui.column(Node::column().w(Size::Grow).align(pxui::ui::Align::Center), |ui| {
                            if let Some((_, at, choices)) = effort { ui.label(level_label(&choices[at].name), BODY.weight(600).line_height(line)); }
                            let word = kit::press(ui, "model", "Choose a model", kit::FIT.h_px(word_h).pad_x(S[1]).gap(S[0]).align(pxui::ui::Align::Center), &Pressable::DEFAULT.look(if models { &LIT } else { &kit::WASH }), |ui, _| {
                                ui.label(if model.is_some() { model_name } else { "Options" }, META.weight(600));
                                let icon = ui.node("chevron", Node::DEFAULT.w_px(14.0).h_px(14.0));
                                chevron(ui, &icon, TEXT2);
                            });
                            self.model = ui.rect(&word.handle);
                            toggle = word.clicked;
                        });
                        if let (Some((option, at, _)), true) = (effort, slider) {
                            let now = levels.iter().position(|(i, _)| *i == at);
                            let names: SmallVec<[_; 16]> = levels.iter().map(|(_, level)| level_label(&level.name)).collect();
                            if let Some(next) = level_slider(ui, &view.options[option].name, &names, now, &mut self.drag) { action = Some(ConfigAction::Choose(option, levels[next].0)); }
                        }
                    });
                });
                if toggle {
                    self.open = Some((Open::Effort { models: !models, agents: false }, anchor));
                    self.lit = None;
                    action = Some(ConfigAction::Menu);
                } else if models {
                    let rows = |emit: &mut dyn FnMut(Row<'a, ConfigAction>)| {
                        let have_rows = std::cell::Cell::new(false);
                        let mut push = |row| { emit(row); have_rows.set(true); };
                        if let Some((option, at, choices)) = model {
                            for &(name, ref value) in view.omp_roles.unwrap_or_default() {
                                let Some((selector, level)) = app_core::readers::system_panes::omp_role_model(value) else { continue };
                                let Some(index) = choices.iter().position(|choice| !choice.unavailable && choice.id.as_ref() == selector) else { continue };
                                let effort = effort.and_then(|(option, _, choices)| choices.iter().position(|choice| !choice.unavailable && choice.id.as_ref() == level).map(|index| (option, index)));
                                if !have_rows.get() { push(Row::head("Roles")); }
                                push(Row::Item { text: name, note: &choices[index].name, checked: None, keys: level, danger: false, off: false, action: ConfigAction::Role { model: (option, index), effort } });
                            }
                            if have_rows.get() { push(Row::Gap(11.0)); }
                            push(Row::head("Model"));
                            choices.iter().enumerate().map(|(i, choice)| Row::Item { text: &choice.name, note: choice.disabled_reason.as_deref().unwrap_or(if choice.unavailable { "Unavailable" } else { "" }), checked: Some(i == at), keys: "", danger: false, off: choice.unavailable, action: ConfigAction::Choose(option, i) }).for_each(&mut push);
                        }
                        if let Some((option, at, choices)) = effort {
                            if let Some(default) = choices.iter().position(|choice| &*choice.id == "default").filter(|default| *default != at) {
                                if have_rows.get() { push(Row::Gap(11.0)); }
                                push(Row::Item { text: "Default effort", note: "", checked: None, keys: "", danger: false, off: false, action: ConfigAction::Choose(option, default) });
                            }
                        }
                        for (i, option) in view.options.iter().enumerate().filter(|(_, option)| matches!(option.role, ConfigRole::Other)) {
                            if have_rows.get() { push(Row::Gap(11.0)); }
                            match &option.kind {
                                ConfigKind::Toggle(on) => {
                                    let on = selected(i).map_or(*on, |at| at != 0);
                                    push(Row::Item { text: &option.name, note: "", checked: Some(on), keys: "", danger: false, off: false, action: ConfigAction::Toggle(i, usize::from(!on)) });
                                }
                                ConfigKind::Choice { selected: current, choices } => {
                                    let current = selected(i).unwrap_or(*current);
                                    push(Row::head(&option.name));
                                    choices.iter().enumerate().map(|(at, choice)| Row::Item { text: &choice.name, note: "", checked: Some(at == current), keys: "", danger: false, off: choice.unavailable, action: ConfigAction::Choose(i, at) }).for_each(&mut push);
                                }
                            }
                        }
                        if view.omp_roles.is_some() {
                            if have_rows.get() { push(Row::Gap(11.0)); }
                            push(Row::Item { text: "Oh My Pi settings…", note: "", checked: None, keys: "", danger: false, off: false, action: ConfigAction::OmpSettings });
                        }
                        if view.switch {
                            if have_rows.get() { push(Row::Gap(11.0)); }
                            push(Row::More { text: "Continue with", open: agents, action: ConfigAction::Menu });
                        }
                    };
                    let word = self.model;
                    let (picked, w) = menu_rows(ui, "model-menu", "Model", Point::new(word.x + word.w / 2.0, word.y - 6.0), 0.5, 224.0, true, &rows, &mut self.lit);
                    if agents {
                        let agent_rows = AGENTS.map(|id| {
                            let missing = view.missing.iter().any(|name| &**name == id);
                            Row::Item { text: harness_name(id), note: if missing { "Not installed" } else { "" }, checked: None, keys: "", danger: false, off: missing || id == view.harness, action: ConfigAction::ContinueWith(id) }
                        });
                        let mut lit = None;
                        let at = Point::new(word.x + (word.w + w) / 2.0 - 2.0, word.y - 6.0);
                        if let Picked::Row(ConfigAction::ContinueWith(id)) = menu(ui, "agents-menu", "Continue with", at, 0.0, 192.0, true, &agent_rows, &mut lit) {
                            self.confirm = Some(id);
                            self.close(&mut action);
                        }
                    }
                    match picked {
                        Picked::Row(ConfigAction::Menu) => {
                            self.open = Some((Open::Effort { models: true, agents: !agents }, anchor));
                            action = Some(ConfigAction::Menu);
                        }
                        Picked::Row(next) => action = Some(next),
                        _ => {}
                    }
                }
                if !popup.open { self.close(&mut action); }
            }
            Some((Open::Context, anchor)) => {
                let Some(context) = view.context else { self.open = None; return None };
                if let Some(next) = self.context(ui, &context, anchor) { action = Some(next); }
            }
            None => {}
        }
        if let Some(id) = self.confirm {
            let name = harness_name(id);
            let (title, body) = (format!("Switch to {name}?"), format!("Your next message goes to {name} with a summary of this conversation."));
            match kit::confirm(ui, "switch-agent", &title, &body, title.trim_end_matches('?'), false) {
                kit::Answer::Open => {}
                answer => {
                    self.confirm = None;
                    action = Some(if answer == kit::Answer::Confirmed { ConfigAction::ContinueWith(id) } else { ConfigAction::Menu });
                }
            }
        }
        action
    }

    fn close(&mut self, action: &mut Option<ConfigAction>) {
        self.open = None;
        self.lit = None;
        action.get_or_insert(ConfigAction::Menu);
    }

    fn context(&mut self, ui: &mut Ui, context: &Context<'_>, anchor: Rect) -> Option<ConfigAction> {
        let mut action = None;
        let own = [("Used", kit::CONTEXT_MESSAGES, context.used)];
        let split = context.parts.map(|[messages, tools, rest]| [("Messages", kit::CONTEXT_MESSAGES, messages), ("Tool activity", kit::CONTEXT_TOOLS, tools), ("Unattributed", TEXT2, rest)]);
        let parts = split.as_ref().map_or(&own[..], |parts| &parts[..]);
        let note = match (context.parts.is_some(), context.report) {
            (true, _) => "The agent reports total usage. The breakdown is estimated from chat history.",
            (false, true) => "Claude’s breakdown opens in the chat.",
            (false, false) => "Claude reports total context usage.",
        };
        let lines = ui.text_service().measure(note, META.wrap(), Some(216.0)).map_or(17.4, |text| text.height);
        let (head, button) = if kit::phone() { (25.0, *CTL) } else { (19.0, 24.0) };
        let h = 24.0 + head + 6.0 + (parts.len() + 1) as f32 * 24.0 - 4.0 + lines + button + 4.0 * S[3];
        let at = Point::new(super::popover::over(ui, anchor, 240.0), anchor.y - 6.0 - h);
        let popup = popover(ui, "context-menu", &Overlay::DEFAULT.name("Context").at(at).w_px(240.0).h_px(h), true, S[4], |ui| {
            ui.column(Node::column().w(Size::Grow).gap(S[3]), |ui| {
                ui.row(Node::row().w(Size::Grow).h_px(head).align(pxui::ui::Align::Center).gap(S[2]), |ui| {
                    ui.label("Context", kit::HEAD.grow());
                    ui.label_fmt(format_args!("{} of {}", tokens(context.used), tokens(context.limit)), *META);
                });
                let bar = ui.node("bar", Node::DEFAULT.w(Size::Grow).h_px(6.0).look(Look::NONE.fill(ink(SURFACE))));
                let (limit, fills) = (context.limit.max(1) as f32, [0, 1, 2].map(|i| parts.get(i).map(|(_, color, tokens)| (*color, *tokens as f32))));
                ui.canvas(&bar, move |paint, rect| {
                    let mut x = rect.x;
                    for (color, tokens) in fills.into_iter().flatten().filter(|(_, tokens)| *tokens > 0.0) {
                        let w = rect.w * tokens / limit;
                        paint.fill(Rect::new(x, rect.y, w.min(rect.x + rect.w - x), rect.h), Fill::new(ink(color)));
                        x += w + 1.0;
                    }
                });
                ui.column(Node::column().w(Size::Grow).margin(pxui::ui::Edges::ZERO.t(-2.0).b(-2.0)), |ui| {
                    let free = ("Free", SURFACE, context.limit.saturating_sub(context.used));
                    for (i, (name, color, count)) in parts.iter().copied().chain([free]).enumerate() {
                        let last = i == parts.len();
                        ui.row(Node::row().w(Size::Grow).h_px(24.0).align(pxui::ui::Align::Center).gap(S[2]), |ui| {
                            ui.id(i as u64, |ui| { ui.node("swatch", Node::DEFAULT.w_px(8.0).h_px(8.0).look(Look::NONE.fill(ink(color)))); });
                            ui.label(name, META.color(if last { TEXT2 } else { TEXT }).grow());
                            ui.label_fmt(format_args!("{}{}", if split.is_some() && !last { "≈ " } else { "" }, tokens(count)), *META);
                        });
                    }
                });
                ui.label(note, META.wrap().grow());
                ui.row(kit::FIT.gap(S[2]), |ui| {
                    if context.report && small_edge(ui, "report", "Run /context").clicked { action = Some(ConfigAction::Report); }
                    if super::composer::small_button(ui, "compact", "Compact", kit::Level::Edge, !context.compact).clicked { action = Some(ConfigAction::Compact); }
                });
            });
        });
        if !popup.open || action.is_some() { self.close(&mut action); }
        action
    }

    pub fn apply(&mut self, action: ConfigAction) {
        if matches!(action, ConfigAction::Role { .. } | ConfigAction::OmpSettings) {
            self.open = None;
            self.lit = None;
        }
        if let ConfigAction::Choose(index, value) | ConfigAction::Toggle(index, value) = action {
            if let Some(choice) = self.choices.get_mut(index) { *choice = Some(value); }
            // Toggles and the effort slider can be adjusted again in place.
            if matches!(action, ConfigAction::Choose(..)) && !matches!(self.open, Some((Open::Effort { models: false, .. }, _))) { self.open = None; }
            self.lit = None;
        }
    }
}

/// A changeable value under the composer: 13 px words, each underlined.
fn chosen(ui: &mut Ui, key: &'static str, name: &str, words: &[&str], color: ColorToken) -> Response {
    kit::press(ui, key, name, kit::FIT.h_px(*CTL).gap(S[6]).align(pxui::ui::Align::Center), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
        for word in words {
            let label = SMALL.color(color).ellipsis();
            let text = ui.label(word, label);
            let baseline = ui.text_service().measure("x", label, None).map_or(0.0, |metrics| metrics.baseline);
            ui.canvas_over(&text, move |paint, rect| paint.fill(Rect::new(rect.x, (rect.y + baseline).round() + 4.0, rect.w, 2.0), Fill::new(ink(color))));
        }
    })
}

/// A track of levels that fills to a square thumb. A drag previews; the release or a key sets the level.
fn level_slider(ui: &mut Ui, name: &str, levels: &[&str], value: Option<usize>, drag: &mut Option<usize>) -> Option<usize> {
    let last = levels.len() - 1;
    let node = Node::DEFAULT.w(Size::Grow).h_px(28.0).look(Look::NONE.fill(ink(SURFACE)));
    let track = ui.pressable("level", node, &Pressable::DEFAULT, |_, _| {});
    let rect = ui.rect(&track.handle);
    let signal = ui.signal(&track.handle);
    let at = |x: f32| (((x - rect.x - 14.0) / (rect.w - 28.0).max(1.0)).clamp(0.0, 1.0) * last as f32).round() as usize;
    let mut next = None;
    if signal.pressed || signal.dragging { *drag = Some(at(signal.pointer.0)); }
    if signal.released { next = drag.take().filter(|level| Some(*level) != value); }
    if ui.focused(&track.handle) {
        let pressed = |keys: [KeyCode; 2]| keys.into_iter().any(|key| ui.key_pressed(key, Mods::NONE));
        if pressed([KeyCode::ArrowRight, KeyCode::ArrowUp]) { next = Some(value.map_or(0, |at| (at + 1).min(last))); }
        if pressed([KeyCode::ArrowLeft, KeyCode::ArrowDown]) { next = Some(value.map_or(0, |at| at.saturating_sub(1))); }
        if ui.key_pressed(KeyCode::Home, Mods::NONE) { next = Some(0); }
        if ui.key_pressed(KeyCode::End, Mods::NONE) { next = Some(last); }
    }
    let shown = drag.or(value);
    ui.set_role(&track.handle, Role::Slider, pxui::A11yStates::NONE);
    ui.a11y_name(&track.handle, &text!("{name}: {}", shown.map_or("Default", |at| levels[at])));
    ui.canvas_over(&track.handle, move |paint, rect| {
        let x = |level: usize| rect.x + 14.0 + (rect.w - 28.0) * level as f32 / last as f32;
        if let Some(shown) = shown { paint.fill(Rect::new(rect.x, rect.y, x(shown) + 14.0 - rect.x, rect.h), Fill::new(ink(TEXT))); }
        for level in 0..=last {
            let color = if shown.is_some_and(|shown| level <= shown) { Rgba { a: 140, ..paint.color(kit::BG) } } else { Rgba { a: 115, ..paint.color(TEXT2) } };
            paint.fill(Rect::new(x(level) - 2.0, rect.y + 12.0, 4.0, 4.0), Fill::new(color));
        }
        if let Some(shown) = shown {
            let thumb = Rect::new(x(shown) - 14.0, rect.y, 28.0, 28.0);
            paint.fill(Rect::new(thumb.x - 1.0, thumb.y - 0.5, 30.0, 30.0), Fill::new(Rgba::rgba(0, 0, 0, 36)));
            paint.fill(thumb, Fill::new(Rgba::rgb(255, 255, 255)));
        }
    });
    next
}

/// "84k", "1.2M".
fn tokens(count: u64) -> String {
    if count >= 999_500 { format!("{:.1}M", count as f64 / 1e6).replace(".0M", "M") } else if count >= 1000 { format!("{}k", (count as f64 / 1000.0).round()) } else { count.to_string() }
}

fn recommended(name: &str) -> &str {
    let at = name.len().saturating_sub("(recommended)".len());
    if name.get(at..).is_some_and(|end| end.eq_ignore_ascii_case("(recommended)")) { name[..at].trim_end() } else { name }
}

fn short_mode(label: &str) -> &str {
    label
        .rsplit_once(char::is_whitespace)
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case("permissions"))
        .map_or(label, |(prefix, _)| prefix.trim_end())
}

fn level_label(label: &str) -> &str {
    if label.eq_ignore_ascii_case("xhigh") || label.eq_ignore_ascii_case("x-high") { "Extra high" } else { label }
}

#[test]
fn composer_level_labels_preserve_agent_words() {
    assert_eq!(short_mode("Bypass permissions"), "Bypass");
    assert_eq!(short_mode("Full access"), "Full access");
    assert_eq!(level_label("Xhigh"), "Extra high");
    assert_eq!(level_label("Max"), "Max");
    assert_eq!(recommended("Opus 5.5 (recommended)"), "Opus 5.5");
    assert_eq!([tokens(840), tokens(84_400), tokens(999_600), tokens(1_250_000)], ["840", "84k", "1M", "1.2M"]);
}

#[test]
fn live_configuration_frame_shows_gateway_options_and_the_pending_choice() {
    use app_core::store::ConfigChoice;
    use pxui::testing;

    let options = [ConfigSetting {
        id: "model".into(), name: "Model".into(), role: ConfigRole::Model,
        kind: ConfigKind::Choice { selected: 0, choices: ["Fast", "Thorough"].into_iter().map(|name| ConfigChoice {
            id: name.into(), name: name.into(), group: "".into(), unavailable: false, disabled_reason: None, dangerous: false,
        }).collect() },
    }];
    let mut config = Config::default();
    let view = |pending| ConfigView { harness: "claude", options: &options, pending, context: None, switch: false, missing: &[], omp_roles: None };
    // The composer is at the bottom of the window: its menus open upwards.
    let low = |ui: &mut Ui| { ui.node("space", Node::DEFAULT.h_px(200.0)); };
    let mut ui = crate::doc::frames(2, &mut |ui| { low(ui); config.draw(ui, &view(&|_| None)); });
    let word = testing::find(&ui, Role::Button, "Fast").unwrap();
    let mut draw = |ui: &mut Ui| { low(ui); config.draw(ui, &view(&|_| Some(1))); };
    testing::frame(&mut ui, &[], &mut draw);
    assert!(testing::find(&ui, Role::Button, "Thorough").is_some());
    testing::click(&mut ui, f64::from(word.x + 4.0), f64::from(word.y + word.h / 2.0), &mut draw);
    testing::frame(&mut ui, &[], &mut draw);
    let word = testing::find(&ui, Role::Button, "Choose a model").unwrap();
    let mut picked = None;
    let mut draw = |ui: &mut Ui| { low(ui); if let Some(ConfigAction::Choose(option, choice)) = config.draw(ui, &view(&|_| None)) { picked = Some((option, choice)); } };
    testing::click(&mut ui, f64::from(word.x + word.w / 2.0), f64::from(word.y + word.h / 2.0), &mut draw);
    testing::frame(&mut ui, &[], &mut draw);
    let row = testing::find(&ui, Role::MenuItem, "Thorough").unwrap();
    testing::click(&mut ui, f64::from(row.x + 20.0), f64::from(row.y + row.h / 2.0), &mut draw);
    assert_eq!(picked, Some((0, 1)));
}
