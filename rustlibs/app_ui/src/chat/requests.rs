pub use app_core::chat_controls::Input as Value;
use app_core::store::{Request, RequestFieldKind, RequestKind};
use pxui::{
    ui::{Look, Node, Overlay, Pick},
    Button, Label, PickRow, Picker, Rgba, TextField, Toggle, Ui,
};

const MARKER: Rgba = Rgba::rgb(169, 236, 58);
const PRIMARY: Button = Button::DEFAULT.label(Label::BODY.bold());
const SECONDARY: Button = Button::DEFAULT;
const QUIET: Button = Button::DEFAULT.label(Label::CAPTION);

#[derive(Clone, Copy, Debug)]
pub enum RequestAction {
    Choice(usize),
    Submit,
    SignIn,
    More,
    OpenChoices(usize),
    SelectField(usize, usize),
    CloseChoices,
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
    SignIn {
        harness: Box<str>,
        method: Box<str>,
    },
}

#[derive(Default)]
pub struct Dock {
    pub answers: Vec<Answer>,
    cursor: usize,
    more: bool,
    choices: Option<usize>,
    fields: Vec<FieldInput>,
}

#[derive(Default)]
struct FieldInput {
    text: String,
    checked: bool,
    selected: Option<usize>,
}

impl Dock {
    pub fn reset(&mut self, requests: &[Request]) {
        self.cursor = 0;
        self.prepare(requests);
    }

    pub fn prepare(&mut self, requests: &[Request]) {
        self.fields.clear();
        self.more = false;
        self.choices = None;
        if let Some(request) = requests.get(self.cursor) {
            self.fields
                .extend(request.fields.iter().map(|_| FieldInput {
                    text: String::with_capacity(256),
                    ..FieldInput::default()
                }));
        }
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub(super) fn open(&self, requests: &[Request]) -> bool {
        self.cursor < requests.len()
    }

    pub fn draw(&mut self, ui: &mut Ui, requests: &[Request]) -> Option<RequestAction> {
        let request = requests.get(self.cursor)?;
        let mut action = None;
        ui.column(Node::column().pad_x(16.0).gap(4.0), |ui| {
            ui.row(Node::row().gap(8.0), |ui| {
                ui.node(
                    "needs-you-marker",
                    Node::DEFAULT
                        .w_px(3.0)
                        .h_px(18.0)
                        .look(Look::NONE.fill(MARKER)),
                );
                ui.label("Needs you", Label::CAPTION.bold());
            });
            ui.label(&request.title, super::rows::BODY);
            if let Some(detail) = &request.detail {
                ui.label(detail, Label::MONO.wrap().grow());
            }
            match request.kind {
                RequestKind::SignIn => {
                    if self.more && request.options.len() > 1 {
                        for (i, option) in request.options.iter().enumerate() {
                            if ui.button(i as u64, &option.label, &PRIMARY).clicked {
                                action = Some(RequestAction::Choice(i));
                            }
                        }
                    } else if ui.button("sign-in", "Sign in", &PRIMARY).clicked {
                        action = Some(if request.options.len() > 1 {
                            RequestAction::More
                        } else {
                            RequestAction::SignIn
                        });
                    }
                }
                RequestKind::Permission | RequestKind::Elicitation if request.fields.is_empty() => {
                    ui.row(Node::row().gap(8.0).wrap(), |ui| {
                        let extra = request.options.iter().any(|option| option.remembered);
                        for (i, option) in request.options.iter().enumerate() {
                            if option.remembered && !self.more {
                                continue;
                            }
                            if ui
                                .button(
                                    i as u64,
                                    &option.label,
                                    if option.primary { &PRIMARY } else { &SECONDARY },
                                )
                                .clicked
                            {
                                action = Some(RequestAction::Choice(i));
                            }
                        }
                        if extra && ui.button("more-options", "More options", &QUIET).clicked {
                            action = Some(RequestAction::More);
                        }
                    });
                }
                _ => {
                    for (i, (field, input)) in
                        request.fields.iter().zip(&mut self.fields).enumerate()
                    {
                        ui.id(i as u64, |ui| match &field.kind {
                            RequestFieldKind::Boolean => {
                                if ui
                                    .toggle("value", &field.label, input.checked, &Toggle::DEFAULT)
                                    .changed
                                {
                                    input.checked = !input.checked;
                                }
                            }
                            RequestFieldKind::Choices(options) => {
                                ui.label(&field.label, Label::CAPTION);
                                let selected = input
                                    .selected
                                    .map_or("Choose", |at| options[at].label.as_ref());
                                if ui.button("value", selected, &SECONDARY).clicked {
                                    action = Some(RequestAction::OpenChoices(i));
                                }
                                if self.choices == Some(i) {
                                    let response = ui.modal(
                                        "choices",
                                        &Overlay::DEFAULT.name(&field.label),
                                        |ui| {
                                            let pick = ui.picker(
                                                "picker",
                                                &field.label,
                                                "",
                                                &Picker::DEFAULT,
                                                &mut |_, rows| {
                                                    for option in options {
                                                        rows.push(PickRow::new(&option.label));
                                                    }
                                                },
                                            );
                                            if let Pick::Pick(at) = pick.pick {
                                                action = Some(RequestAction::SelectField(
                                                    i,
                                                    at as usize,
                                                ));
                                            }
                                            if pick.pick == Pick::Cancel {
                                                action = Some(RequestAction::CloseChoices);
                                            }
                                        },
                                    );
                                    if !response.open {
                                        action = Some(RequestAction::CloseChoices);
                                    }
                                }
                            }
                            RequestFieldKind::Text | RequestFieldKind::Number => {
                                ui.label(&field.label, Label::CAPTION);
                                let value = ui.text_field(
                                    "value",
                                    &input.text,
                                    &TextField::DEFAULT.name(&field.label),
                                );
                                if let Some(text) = value.changed {
                                    input.text.clear();
                                    input.text.push_str(text);
                                }
                            }
                        });
                    }
                    if ui
                        .button("submit", "Submit", &PRIMARY.disabled(!self.valid(request)))
                        .clicked
                    {
                        action = Some(RequestAction::Submit);
                    }
                }
            }
        });
        action
    }

    fn valid(&self, request: &Request) -> bool {
        request
            .fields
            .iter()
            .zip(&self.fields)
            .all(|(field, input)| match field.kind {
                RequestFieldKind::Number => {
                    input.text.trim().parse::<f64>().is_ok_and(f64::is_finite)
                        || (!field.required && input.text.trim().is_empty())
                }
                RequestFieldKind::Text => !field.required || !input.text.trim().is_empty(),
                RequestFieldKind::Choices(_) => !field.required || input.selected.is_some(),
                RequestFieldKind::Boolean => true,
            })
    }

    pub fn apply(&mut self, action: RequestAction, requests: &[Request]) {
        let Some(request) = requests.get(self.cursor) else {
            return;
        };
        let answer = match action {
            RequestAction::Choice(index) if request.kind == RequestKind::Permission => {
                Answer::Permission {
                    request_id: request.id.clone(),
                    option_id: request.options[index].id.clone(),
                }
            }
            RequestAction::Choice(index) if request.kind == RequestKind::SignIn => Answer::SignIn {
                harness: request.id.clone(),
                method: request.options[index].id.clone(),
            },
            RequestAction::Choice(index) => Answer::Choice {
                request_id: request.id.clone(),
                value: request.options[index].id.clone(),
            },
            RequestAction::Submit if self.valid(request) => Answer::Elicitation {
                request_id: request.id.clone(),
                values: request
                    .fields
                    .iter()
                    .zip(&self.fields)
                    .filter_map(|(field, input)| {
                        let value = match &field.kind {
                            RequestFieldKind::Text => Value::Text(input.text.clone()),
                            RequestFieldKind::Number => {
                                Value::Number(input.text.trim().parse().ok()?)
                            }
                            RequestFieldKind::Boolean => Value::Boolean(input.checked),
                            RequestFieldKind::Choices(options) => {
                                Value::Text(options[input.selected?].id.to_string())
                            }
                        };
                        Some((field.id.clone(), value))
                    })
                    .collect(),
            },
            RequestAction::SignIn => Answer::SignIn {
                harness: request.id.clone(),
                method: request
                    .options
                    .first()
                    .map_or_else(Box::default, |option| option.id.clone()),
            },
            RequestAction::More => {
                self.more = !self.more;
                return;
            }
            RequestAction::OpenChoices(i) => {
                self.choices = Some(i);
                return;
            }
            RequestAction::SelectField(i, at) => {
                self.fields[i].selected = Some(at);
                self.choices = None;
                return;
            }
            RequestAction::CloseChoices => {
                self.choices = None;
                return;
            }
            RequestAction::Submit => return,
        };
        self.answers.push(answer);
        self.cursor += 1;
        self.prepare(requests);
    }
}
