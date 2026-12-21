use app_core::store::{Chat, ConfigKind, ConfigRole};
use pxui::{
    ui::{Node, Overlay, Pick},
    Button, PickRow, Picker, Progress, Segment, Segmented, Slider, Toggle, Ui,
};

#[derive(Clone, Copy, Debug)]
pub enum ConfigAction {
    Choose(usize, usize),
    Menu(Option<usize>),
}

pub(super) struct Config {
    choices: Vec<Option<usize>>,
    menu: Option<usize>,
}

impl Config {
    pub(super) fn new(chat: &Chat) -> Self {
        Self {
            choices: vec![None; chat.config.len()],
            menu: None,
        }
    }

    pub(super) fn draw(&self, ui: &mut Ui, chat: &Chat) -> Option<ConfigAction> {
        let mut action = None;
        ui.row(Node::row().gap(8.0).pad_x(16.0).wrap(), |ui| {
            for (i, option) in chat.config.iter().enumerate() {
                ui.id(i as u64, |ui| match &option.kind {
                    ConfigKind::Toggle(on) => {
                        let on = self.choices[i].map_or(*on, |value| value != 0);
                        if ui
                            .toggle("setting", &option.name, on, &Toggle::DEFAULT)
                            .changed
                        {
                            action = Some(ConfigAction::Choose(i, usize::from(!on)));
                        }
                    }
                    ConfigKind::Choice { selected, choices } => {
                        let selection = self.choices[i].unwrap_or(*selected);
                        let simple = choices.iter().all(|choice| {
                            !choice.unavailable && !choice.dangerous && choice.group.is_empty()
                        });
                        if option.role == ConfigRole::Effort && choices.len() > 1 && simple {
                            let response = ui.slider(
                                "effort",
                                level_label(&choices[selection].name),
                                selection as f32,
                                0.0..=(choices.len() - 1) as f32,
                                &Slider::DEFAULT,
                            );
                            if response.response.changed {
                                action =
                                    Some(ConfigAction::Choose(i, response.value.round() as usize));
                            }
                        } else if option.role == ConfigRole::Permissions
                            && choices.len() == 2
                            && simple
                        {
                            let options = [
                                Segment::new(short_mode(&choices[0].name)),
                                Segment::new(short_mode(&choices[1].name)),
                            ];
                            let response = ui.segmented(
                                "permissions",
                                &options,
                                Some(selection),
                                &Segmented::DEFAULT,
                            );
                            if let Some(at) = response.chosen.filter(|_| response.response.changed)
                            {
                                action = Some(ConfigAction::Choose(i, at));
                            }
                        } else {
                            if ui
                                .button("setting", &choices[selection].name, &Button::DEFAULT)
                                .clicked
                            {
                                action = Some(ConfigAction::Menu(Some(i)));
                            }
                            if choices[selection].dangerous {
                                ui.label("Skips approvals", pxui::Label::CAPTION);
                            }
                            if self.menu == Some(i) {
                                let overlay = ui.modal(
                                    "config-menu",
                                    &Overlay::DEFAULT.name(&option.name),
                                    |ui| {
                                        let off = |at: usize| choices[at].unavailable;
                                        let picker = ui.picker(
                                            "config-choices",
                                            &option.name,
                                            "",
                                            &Picker::DEFAULT.off(&off),
                                            &mut |_, rows| {
                                                let mut group = "";
                                                for choice in choices {
                                                    let mut row = PickRow::new(&choice.name);
                                                    if choice.group.as_ref() != group {
                                                        group = &choice.group;
                                                        row = row.heading(group);
                                                    }
                                                    if choice.dangerous {
                                                        row = row.detail("Skips approvals");
                                                    }
                                                    rows.push(row);
                                                }
                                            },
                                        );
                                        if let Pick::Pick(at) = picker.pick {
                                            action = Some(ConfigAction::Choose(i, at as usize));
                                        }
                                        if picker.pick == Pick::Cancel {
                                            action = Some(ConfigAction::Menu(None));
                                        }
                                    },
                                );
                                if !overlay.open {
                                    action = Some(ConfigAction::Menu(None));
                                }
                            }
                        }
                    }
                });
            }
            if let Some(text) = &chat.context {
                ui.progress("context", text, chat.context_fraction, &Progress::DEFAULT);
            }
        });
        action
    }

    pub(super) fn apply(&mut self, action: ConfigAction) {
        match action {
            ConfigAction::Choose(index, value) => {
                self.choices[index] = Some(value);
                self.menu = None;
            }
            ConfigAction::Menu(menu) => self.menu = menu,
        }
    }
}

fn short_mode(label: &str) -> &str {
    label
        .rsplit_once(char::is_whitespace)
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case("permissions"))
        .map_or(label, |(prefix, _)| prefix.trim_end())
}

fn level_label(label: &str) -> &str {
    if label.eq_ignore_ascii_case("xhigh") || label.eq_ignore_ascii_case("x-high") {
        "Extra high"
    } else {
        label
    }
}

#[test]
fn composer_level_labels_preserve_agent_words() {
    assert_eq!(short_mode("Bypass permissions"), "Bypass");
    assert_eq!(short_mode("Full access"), "Full access");
    assert_eq!(level_label("Xhigh"), "Extra high");
    assert_eq!(level_label("Max"), "Max");
}
