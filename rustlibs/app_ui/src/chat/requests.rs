//! The lime slab where the agent asks: permissions, questions, forms, links and sign-ins (web "request-cards.tsx").
pub use app_core::chat_controls::Input as Value;
use app_core::text::Text;
use crate::kit::{self, ink, BODY, CTL, META, ON_SIGNAL, S, SIGNAL, SMALL};
use app_core::store::{Request, RequestFieldKind, RequestKind};
use pxui::ui::{Align, Edges, Flags, Justify, Look, Node, Size, States};
use pxui::{KeyCode, Label, Mods, Pressable, ProseArea, Response, Role, Ui};

#[derive(Clone, Copy, Debug)]
pub enum RequestAction {
    Choice(usize),
    /// Marks one of several answers.
    Mark(usize),
    /// Sends the marked answers or the form.
    Submit,
    More,
    /// Picks an option of a form's field.
    Pick(usize, usize),
    /// Opens the page the agent asks for.
    Open,
    Reply(&'static str),
}

pub enum Answer {
    Permission {
        request_id: Box<str>,
        option_id: Box<str>,
    },
    Choice {
        request_id: Box<str>,
        value: Box<str>,
    },
    Elicitation {
        request_id: Box<str>,
        values: Vec<(Box<str>, Value)>,
    },
}

/// Who asks, for what place, and which of how many it is.
#[derive(Clone, Copy, Default)]
pub struct Asker<'a> {
    pub agent: &'a str,
    pub scope: &'a str,
    /// Open requests, the shown one included.
    pub count: usize,
}

#[derive(Default)]
pub struct Dock {
    pub answers: Vec<Answer>,
    cursor: usize,
    more: bool,
    marked: Vec<usize>,
    fields: Vec<FieldInput>,
}

#[derive(Default)]
struct FieldInput {
    text: String,
    checked: bool,
    picked: Vec<usize>,
}

const QUIET: States = States::of(Look::NONE).hover(Look::NONE.fill(ink(kit::SLAB_PRESS)));
const EDGE: States = States::of(Look::NONE.border(ink(ON_SIGNAL), 2.0)).hover(Look::NONE.fill(ink(kit::SLAB_PRESS)).border(ink(ON_SIGNAL), 2.0)).disabled(Look::NONE.border(ink(ON_SIGNAL), 2.0).opacity(0.4));
const INKED: States = States::of(Look::NONE.fill(ink(ON_SIGNAL))).hover(Look::NONE.fill(ink(ON_SIGNAL)).opacity(0.85)).disabled(Look::NONE.fill(ink(ON_SIGNAL)).opacity(0.4));

/// How wide a button is: its words, a share of its row, or a full row where its words wrap.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wide { Hug, Share, Row }

/// A button on the lime: inked when "on", else a 2 px edge. "small" is 24 px high.
fn choice(ui: &mut Ui, key: impl Into<pxui::Key>, text: &str, detail: &str, on: bool, small: bool, wide: Wide, label: Label) -> Response {
    let stacked = wide == Wide::Row;
    let color = if on { SIGNAL } else { ON_SIGNAL };
    let pad = if small { S[3] } else { S[5] } + if on { 0.0 } else { 2.0 };
    let h = if small && !kit::phone() { 24.0 } else { *CTL };
    let node = if stacked { Node::column().w(Size::Grow).pad_x(pad).pad_y(S[1] + if on { 0.0 } else { 2.0 }) } else { kit::FIT.w(if wide == Wide::Share { Size::Grow } else { Size::Fit }).h_px(h).pad_x(pad).align(Align::Center).justify(Justify::Center) };
    kit::press(ui, key, text, node, &Pressable::DEFAULT.look(if on { &INKED } else { &EDGE }), |ui, _| {
        ui.label(text, if stacked { label.color(color).wrap().grow() } else { label.color(color) });
        if !detail.is_empty() { ui.label(detail, META.weight(600).color(color).wrap().grow()); }
    })
}

// Answers beside each other, or one under the other.
fn flow(ui: &mut Ui, stacked: bool, f: impl FnMut(&mut Ui)) {
    if stacked { ui.column(Node::column().w(Size::Grow).gap(S[1]), f); } else { ui.row(kit::FIT.wrap().w(Size::Grow).gap(S[1]).row_gap(S[1]), f); }
}

// "run this command" for a tool the agent named, or its own sentence.
fn title(request: &Request, agent: &str) -> Text {
    let tool = &*request.title;
    if request.kind != RequestKind::Permission || tool.contains(' ') { return tool.into(); }
    let does: Text = match tool {
        "execute" | "terminal" | "Bash" => "run this command".into(),
        "edit" => "edit this file".into(),
        "read" => "read this file".into(),
        "fetch" => "fetch this page".into(),
        "" | "Permission" => "continue".into(),
        _ => text!("use {tool}"),
    };
    text!("Allow {} to {does}?", if agent.is_empty() { "the agent" } else { agent })
}

fn request_text(ui: &mut Ui, text: &str, style: Label) {
    let label = ui.label(text, style.wrap().grow());
    ui.selectable_text(&label);
}

pub(super) fn inline_permission<'a>(ui: &mut Ui, request: &'a Request) -> Option<&'a str> {
    let mut option_id = None;
    ui.id(pxui::ui::key_of(0, &request.id), |ui| { ui.column(Node::column().w(Size::Grow).gap(S[2]).pad(S[3]).look(Look::NONE.fill(ink(kit::SURFACE))), |ui| {
        request_text(ui, &title(request, ""), BODY.weight(600));
        if let Some(detail) = &request.detail { request_text(ui, detail, META.font(kit::MONO)); }
        ui.row(Node::row().w(Size::Grow).gap(S[2]).wrap(), |ui| {
            for option in &request.options {
                let level = if option.primary { kit::Level::Primary } else { kit::Level::Edge };
                if kit::button_small(ui, pxui::ui::key_of(0, &option.id), &option.label, level, false).clicked { option_id = Some(option.id.as_ref()); }
            }
        });
    }); });
    option_id
}

impl Dock {
    pub fn reset(&mut self, requests: &[Request]) {
        self.cursor = 0;
        self.prepare(requests);
    }

    pub fn prepare(&mut self, requests: &[Request]) {
        self.fields.clear();
        self.marked.clear();
        self.more = false;
        if let Some(request) = requests.get(self.cursor) {
            self.fields.extend(request.fields.iter().map(|_| FieldInput::default()));
        }
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub(super) fn open(&self, requests: &[Request]) -> bool { self.cursor < requests.len() }

    pub fn draw(&mut self, ui: &mut Ui, requests: &[Request], asker: &Asker<'_>) -> Option<RequestAction> {
        let request = requests.get(self.cursor)?;
        let mut action = None;
        let title = title(request, asker.agent);
        let slab = |ui: &mut Ui, f: &mut dyn FnMut(&mut Ui)| {
            let node = Node::column().w(Size::Grow).pad(S[5]).look(Look::NONE.fill(ink(SIGNAL))).role(Role::Group);
            let news = crate::motion::news(ui);
            crate::motion::live(ui, pxui::ui::key_of(0, &title), crate::motion::Move::Card, news, |ui| {
                let slab = ui.column(node, |ui| f(ui));
                ui.a11y_name(&slab, &title);
            });
        };
        let ink_word = |label: Label| label.color(ON_SIGNAL);
        let mut body = |ui: &mut Ui| {
            let head = |ui: &mut Ui| {
                ui.row(Node::row().w(Size::Grow).gap(S[3]), |ui| {
                    request_text(ui, &title, ink_word(kit::HEAD.line_height(if kit::phone() { 25.0 } else { 20.0 })));
                    if asker.count > 1 { ui.label_fmt(format_args!("1 of {}", asker.count), ink_word(SMALL.line_height(20.0))); }
                });
            };
            if request.kind == RequestKind::Permission {
                let deny = request.options.iter().position(|option| !option.primary && !option.remembered);
                let allow = request.options.iter().position(|option| option.primary && !option.remembered);
                let known = deny.is_some() || allow.is_some();
                let rest = || request.options.iter().enumerate().filter(move |(i, _)| Some(*i) != deny && Some(*i) != allow);
                let wide = !kit::phone();
                let share = if wide { Wide::Hug } else { Wide::Share };
                let buttons = |ui: &mut Ui, action: &mut Option<RequestAction>, more: &mut bool| {
                    ui.row(Node::row().w(if wide { Size::Fit } else { Size::Grow }).gap(S[3]).align(Align::Center).justify(Justify::End), |ui| {
                        if known && rest().next().is_some() {
                            let word = kit::press(ui, "more-options", "More options", kit::FIT.h_px(*CTL).align(Align::Center), &Pressable::DEFAULT.look(&QUIET), |ui, _| { ui.label("More options", ink_word(SMALL.weight(700))); });
                            if word.clicked { *more = true; }
                        }
                        for (i, on) in [(deny, false), (allow, true)] {
                            if let Some(i) = i {
                                if choice(ui, i as u64, &request.options[i].label, "", on, false, share, SMALL.weight(700)).clicked { *action = Some(RequestAction::Choice(i)); }
                            }
                        }
                        if !known {
                            for (i, option) in rest() {
                                if choice(ui, i as u64, &option.label, "", false, false, share, SMALL.weight(700)).clicked { *action = Some(RequestAction::Choice(i)); }
                            }
                        }
                    });
                };
                let ask = |ui: &mut Ui| {
                    ui.column(Node::column().w(Size::Grow), |ui| {
                        head(ui);
                        if let Some(detail) = &request.detail {
                            let mono = if request.title.contains(' ') { *SMALL } else { SMALL.font(kit::MONO) };
                            ui.id("command", |ui| { ui.column(Node::column().w(Size::Grow).max_h(128.0).margin(Edges::ZERO.t(S[1])).flags(Flags::SCROLL.or(Flags::CLIP)), |ui| request_text(ui, detail, ink_word(mono))); });
                        }
                        if !asker.scope.is_empty() { ui.row(Node::row().w(Size::Grow).margin(Edges::ZERO.t(S[1])), |ui| request_text(ui, asker.scope, ink_word(*META))); }
                    });
                };
                let mut more = false;
                if wide {
                    ui.row(Node::row().w(Size::Grow).gap(S[5]).align(Align::Center), |ui| {
                        ask(ui);
                        buttons(ui, &mut action, &mut more);
                    });
                } else {
                    ui.column(Node::column().w(Size::Grow).gap(S[3]), |ui| {
                        ask(ui);
                        buttons(ui, &mut action, &mut more);
                    });
                }
                if more { action = Some(RequestAction::More); }
                if self.more && known {
                    ui.row(Node::row().w(Size::Grow).margin(Edges::ZERO.t(S[3])).gap(S[4]).row_gap(S[4]).justify(Justify::End).wrap(), |ui| {
                        for (i, option) in rest() {
                            ui.column(Node::column().w(Size::Fit).gap(4.0), |ui| {
                                if choice(ui, i as u64, &option.label, "", false, false, Wide::Hug, SMALL.weight(700)).clicked { action = Some(RequestAction::Choice(i)); }
                                if option.remembered { ui.label("The CLI remembers this choice", ink_word(*META)); }
                            });
                        }
                    });
                }
                return;
            }
            if !asker.agent.is_empty() && request.kind == RequestKind::Elicitation {
                ui.row(kit::FIT.margin(Edges::ZERO.b(S[1])), |ui| { ui.label_fmt(format_args!("{} asks", asker.agent), ink_word(*SMALL)); });
            }
            head(ui);
            if let Some(detail) = request.detail.as_ref() { request_text(ui, detail, ink_word(*META)); }
            if !request.fields.is_empty() {
                self.form(ui, request, &mut action);
                return;
            }
            if let Some(link) = &request.link {
                ui.row(kit::FIT.margin(Edges::ZERO.t(S[2])).gap(S[1]).row_gap(S[1]).wrap(), |ui| {
                    let small = META.weight(600);
                    if let Some(host) = host(link) {
                        if choice(ui, "open", &format!("Open {host}"), "", true, true, Wide::Hug, small).clicked { action = Some(RequestAction::Open); }
                    }
                    if choice(ui, "done", "Done", "", false, true, Wide::Hug, small).clicked { action = Some(RequestAction::Reply("done")); }
                    if choice(ui, "decline", "Decline", "", false, true, Wide::Hug, small).clicked { action = Some(RequestAction::Reply("decline")); }
                });
                return;
            }
            // Buttons never wrap, so long answers get a full-width row each that does.
            let stacked = request.options.iter().any(|option| option.label.chars().count() > 40);
            ui.row(Node::row().w(Size::Grow).margin(Edges::ZERO.t(S[2])), |ui| flow(ui, stacked, |ui| {
                for (i, option) in request.options.iter().enumerate() {
                    let on = self.marked.contains(&i);
                    if choice(ui, i as u64, &option.label, "", on, false, if stacked { Wide::Row } else { Wide::Hug }, BODY.weight(600)).clicked {
                        action = Some(if request.multiple { RequestAction::Mark(i) } else { RequestAction::Choice(i) });
                    }
                }
                if request.multiple && submit(ui, false, self.marked.is_empty()) { action = Some(RequestAction::Submit); }
            }));
        };
        // The slab runs from edge to edge on a phone.
        if kit::phone() { slab(ui, &mut body); } else { super::column(ui, "request", Edges::ZERO, |ui| slab(ui, &mut body)); }
        action
    }

    fn form(&mut self, ui: &mut Ui, request: &Request, action: &mut Option<RequestAction>) {
        let quick = self.quick(request);
        ui.column(Node::column().w(Size::Grow).margin(Edges::ZERO.t(S[2])).gap(S[3]), |ui| {
            for (i, (field, input)) in request.fields.iter().zip(&mut self.fields).enumerate() {
                ui.id(i as u64, |ui| { ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                    if !field.label.is_empty() { request_text(ui, &field.label, META.weight(600).color(ON_SIGNAL)); }
                    if !field.text.is_empty() { request_text(ui, &field.text, META.color(ON_SIGNAL)); }
                    match &field.kind {
                        RequestFieldKind::Choices(options) => {
                            let stacked = options.iter().any(|option| option.label.chars().count() > 40 || !option.text.is_empty());
                            flow(ui, stacked, |ui| {
                                for (at, option) in options.iter().enumerate() {
                                    if choice(ui, at as u64, &option.label, &option.text, input.picked.contains(&at), true, if stacked { Wide::Row } else { Wide::Hug }, META.weight(600)).clicked { *action = Some(RequestAction::Pick(i, at)); }
                                }
                            });
                        }
                        RequestFieldKind::Boolean => {
                            if choice(ui, "value", if input.checked { "Yes" } else { "No" }, "", input.checked, true, Wide::Hug, META.weight(600)).clicked { input.checked = !input.checked; }
                        }
                        RequestFieldKind::Text | RequestFieldKind::Number => {
                            if let Some(text) = answer_field(ui, &field.label, &input.text) { input.text = text; }
                        }
                    }
                }); });
            }
            if !quick {
                ui.row(kit::FIT, |ui| {
                    if submit(ui, true, !self.valid(request)) { *action = Some(RequestAction::Submit); }
                });
            }
        });
        let command = if ui.platform() == pxui::Platform::Apple { Mods::META } else { Mods::CTRL };
        if !quick && self.valid(request) && self.fields.iter().any(|field| !field.text.is_empty()) && ui.key_pressed(KeyCode::Enter, command) { *action = Some(RequestAction::Submit); }
    }

    // One question with options and nothing else to fill answers on click.
    fn quick(&self, request: &Request) -> bool {
        matches!(&request.fields[..], [field] if !field.multiple && matches!(field.kind, RequestFieldKind::Choices(_)))
    }

    fn valid(&self, request: &Request) -> bool {
        request.fields.iter().zip(&self.fields).all(|(field, input)| match field.kind {
            RequestFieldKind::Number => {
                input.text.trim().parse::<f64>().is_ok_and(f64::is_finite) || (!field.required && input.text.trim().is_empty())
            }
            RequestFieldKind::Text => !field.required || !input.text.trim().is_empty(),
            RequestFieldKind::Choices(_) => !field.required || !input.picked.is_empty(),
            RequestFieldKind::Boolean => true,
        })
    }

    pub fn apply(&mut self, action: RequestAction, requests: &[Request]) {
        let Some(request) = requests.get(self.cursor) else { return };
        let answer = match action {
            RequestAction::Choice(index) if request.kind == RequestKind::Permission => Answer::Permission {
                request_id: request.id.clone(),
                option_id: request.options[index].id.clone(),
            },
            RequestAction::Choice(index) => Answer::Choice {
                request_id: request.id.clone(),
                value: request.options[index].id.clone(),
            },
            RequestAction::Reply(value) => Answer::Choice { request_id: request.id.clone(), value: value.into() },
            RequestAction::Mark(index) => { toggle(&mut self.marked, index); return; }
            RequestAction::Submit if request.fields.is_empty() => {
                if self.marked.is_empty() { return; }
                self.marked.sort_unstable();
                let ids: Vec<_> = self.marked.iter().filter_map(|&index| request.options.get(index)).map(|option| &*option.id).collect();
                Answer::Choice { request_id: request.id.clone(), value: app_core::chat_controls::list(&ids) }
            }
            RequestAction::Pick(field, at) if !self.quick(request) => {
                let picked = &mut self.fields[field].picked;
                if !request.fields[field].multiple && picked.first() != Some(&at) { picked.clear(); }
                toggle(picked, at);
                return;
            }
            RequestAction::Pick(field, at) => {
                self.fields[field].picked = vec![at];
                self.form_answer(request)
            }
            RequestAction::Submit if self.valid(request) => self.form_answer(request),
            RequestAction::More => {
                self.more = !self.more;
                return;
            }
            RequestAction::Submit | RequestAction::Open => return,
        };
        self.answers.push(answer);
        self.cursor += 1;
        self.prepare(requests);
    }

    fn form_answer(&self, request: &Request) -> Answer {
        Answer::Elicitation {
            request_id: request.id.clone(),
            values: request.fields.iter().zip(&self.fields).filter_map(|(field, input)| {
                let value = match &field.kind {
                    RequestFieldKind::Text => Value::Text(input.text.clone()),
                    RequestFieldKind::Number => Value::Number(input.text.trim().parse().ok()?),
                    RequestFieldKind::Boolean => Value::Boolean(input.checked),
                    RequestFieldKind::Choices(options) if field.multiple => Value::List(input.picked.iter().map(|&at| options[at].id.clone()).collect()),
                    RequestFieldKind::Choices(options) => Value::Text(options[*input.picked.first()?].id.to_string()),
                };
                Some((field.id.clone(), value))
            }).collect(),
        }
    }
}

fn toggle(list: &mut Vec<usize>, index: usize) {
    if let Some(at) = list.iter().position(|&other| other == index) { list.remove(at); } else { list.push(index); }
}

fn host(link: &str) -> Option<&str> {
    let rest = link.strip_prefix("https://").or_else(|| link.strip_prefix("http://"))?;
    rest.split(['/', '?', '#']).next().filter(|host| !host.is_empty())
}

fn submit(ui: &mut Ui, primary: bool, off: bool) -> bool {
    // A phone has no keys to name.
    let keys = if kit::phone() { "" } else if ui.platform() == pxui::Platform::Apple { "⌘↵" } else { "Ctrl+↵" };
    let color = if primary { SIGNAL } else { ON_SIGNAL };
    let pad = S[3] + if primary { 0.0 } else { 2.0 };
    let node = kit::FIT.h_px(if kit::phone() { *CTL } else { 24.0 }).pad_x(pad).gap(S[2]).align(Align::Center);
    let press = kit::press(ui, "submit", "Submit", node, &Pressable::DEFAULT.look(if primary { &INKED } else { &EDGE }).disabled(off), |ui, _| {
        ui.label("Submit", META.weight(600).color(color));
        if !keys.is_empty() {
            let keys = ui.label(keys, META.weight(600).font(kit::MONO).color(color));
            super::fade(ui, &keys, color, 0.7);
        }
    });
    press.clicked && !off
}

// A one-line field on the lime, light in both themes.
fn answer_field(ui: &mut Ui, name: &str, value: &str) -> Option<String> {
    let enter = ui.key_pressed(KeyCode::Enter, Mods::NONE);
    let options = ProseArea {
        body: BODY.color(ON_SIGNAL).line_height(20.0), name, placeholder: if name == "Other" { "Your own answer (optional)" } else { "" },
        placeholder_ink: ink(ON_SIGNAL), caret_ink: ink(ON_SIGNAL), menu_input: enter, ..ProseArea::DEFAULT
    };
    let node = Node::column().w(Size::Grow).h_px(*CTL).align(Align::Start).pad_x(S[4] + 2.0).pad_y((*CTL - 20.0) / 2.0).look(Look::NONE.fill(ink(kit::SURFACE_LIGHT)));
    let area = ui.text_area_prose("value", value, node, &options).expect("the field is laid out");
    let (changed, focused, handle) = (area.changed.map(|text| text.replace(['\n', '\r'], " ")), area.response.focused, area.response.handle);
    if focused { ui.canvas_over(&handle, |paint, rect| paint.stroke(rect, pxui::Stroke::new(ink(ON_SIGNAL)).width(2.0))); }
    changed
}

#[test]
fn a_long_question_wraps_inside_the_card_and_can_be_copied() {
    use app_core::store::RequestField;
    use pxui::{FrameIn, testing};

    const TITLE: &str = "The agent keeps working while you answer. An answer sent after it finishes is not delivered.";
    const QUESTION: &str = "Choose the release target and explain whether this update should go to both desktop machines today or whether only the MacBook Air should receive it at first.";
    let requests = [Request { id: "q".into(), title: TITLE.into(), kind: RequestKind::Elicitation, fields: vec![
        RequestField { id: "release".into(), label: QUESTION.into(), text: "Choose a target for this release.".into(), ..Default::default() },
    ], ..Default::default() }];
    let mut dock = Dock::default();
    dock.prepare(&requests);
    let mut build = |ui: &mut Ui| { dock.draw(ui, &requests, &Asker { agent: "Codex", count: 2, ..Default::default() }); };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for width in [1400.0, 320.0] {
        for _ in 0..2 { ui.frame(&FrameIn::new(width, 420.0), &mut build).unwrap(); }
        let slab = testing::find(&ui, Role::Group, TITLE).unwrap();
        let prompt = testing::find(&ui, Role::Label, QUESTION).unwrap();
        let field = testing::find(&ui, Role::TextArea, QUESTION).unwrap();
        assert!(prompt.x >= slab.x && prompt.x + prompt.w <= slab.x + slab.w);
        assert!(prompt.y + prompt.h <= field.y);
        if width == 320.0 { assert!(prompt.h > 35.0, "{prompt:?}"); }
    }
    let prompt = testing::find(&ui, Role::Label, QUESTION).unwrap();
    let start = pxui::Rect::new(prompt.x, prompt.y + 7.0, prompt.w, 0.0);
    let end = pxui::Rect::new(prompt.x, prompt.y + prompt.h - 7.0, prompt.w, 0.0);
    super::drag_read_only(&mut ui, start, end, &mut build);
    super::copy_read_only(&mut ui, &mut build);
    assert_eq!(ui.clipboard_request(), Some(QUESTION));

    super::select_read_only(&mut ui, QUESTION, 0, 18, &mut build);
    super::copy_read_only(&mut ui, &mut build);
    assert_eq!(ui.clipboard_request(), Some("Choose the release"));
}

#[test]
fn a_question_with_several_answers_sends_the_marked_ones_in_order() {
    use app_core::store::RequestOption;
    let option = |id: &str| RequestOption { id: id.into(), label: id.into(), ..Default::default() };
    let requests = [Request { id: "q".into(), kind: RequestKind::Elicitation, multiple: true, options: vec![option("a"), option("b"), option("c")], ..Default::default() }];
    let mut dock = Dock::default();
    dock.prepare(&requests);
    for action in [RequestAction::Submit, RequestAction::Mark(2), RequestAction::Mark(1), RequestAction::Mark(0), RequestAction::Mark(1), RequestAction::Submit] { dock.apply(action, &requests); }
    assert!(matches!(&dock.answers[..], [Answer::Choice { value, .. }] if &**value == "[\"a\",\"c\"]"));
}

#[test]
fn permission_titles_say_what_the_tool_does() {
    let ask = |title: &str| Request { title: title.into(), kind: RequestKind::Permission, ..Default::default() };
    assert_eq!(title(&ask("Bash"), "Claude"), "Allow Claude to run this command?");
    assert_eq!(title(&ask("WebSearch"), ""), "Allow the agent to use WebSearch?");
    assert_eq!(title(&ask("Ada wants to start a build"), "Ada"), "Ada wants to start a build");
}
