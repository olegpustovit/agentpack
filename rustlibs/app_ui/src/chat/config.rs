use app_core::store::{ConfigKind, ConfigRole, ConfigSetting};
use pxui::{
    ui::{Node, Overlay, Pick},
    Button, PickRow, Picker, Segment, Segmented, Slider, Toggle, Ui,
};

#[derive(Clone, Copy, Debug)]
pub enum ConfigAction {
    Choose(usize, usize),
    Menu(Option<usize>),
}

#[derive(Default)]
pub struct Config {
    choices: Vec<Option<usize>>,
    menu: Option<Box<str>>,
}

impl Config {
    #[cfg(any(test, feature = "fixtures"))]
    pub(super) fn new(chat: &app_core::store::Chat) -> Self {
        Self {
            choices: vec![None; chat.config.len()],
            menu: None,
        }
    }

    pub fn draw(
        &self,
        ui: &mut Ui,
        options: &[ConfigSetting],
        context: Option<(&str, Option<f32>)>,
        pending: &dyn Fn(&ConfigSetting) -> Option<usize>,
    ) -> Option<ConfigAction> {
        let mut action = None;
        if options.is_empty() {
            if let Some((text, fraction)) = context {
                super::context_meter(ui, text, fraction);
            }
            return None;
        }
        ui.row(Node::row().gap(8.0).pad_x(16.0).wrap(), |ui| {
            for (i, option) in options.iter().enumerate() {
                let choice = pending(option).or_else(|| self.choices.get(i).copied().flatten());
                ui.id(pxui::ui::key_of(0, &option.id), |ui| match &option.kind {
                    ConfigKind::Toggle(on) => {
                        let on = choice.map_or(*on, |value| value != 0);
                        if ui
                            .toggle("setting", &option.name, on, &Toggle::DEFAULT)
                            .changed
                        {
                            action = Some(ConfigAction::Choose(i, usize::from(!on)));
                        }
                    }
                    ConfigKind::Choice { selected, choices } => {
                        let selection = choice.filter(|&index| index < choices.len()).unwrap_or(*selected);
                        if selection >= choices.len() {
                            return;
                        }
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
                            if self.menu.as_deref() == Some(option.id.as_ref()) {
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
            if let Some((text, fraction)) = context {
                super::context_meter(ui, text, fraction);
            }
        });
        action
    }

    pub fn apply(&mut self, options: &[ConfigSetting], action: ConfigAction) {
        match action {
            ConfigAction::Choose(index, value) => {
                if let Some(choice) = self.choices.get_mut(index) {
                    *choice = Some(value);
                }
                self.menu = None;
            }
            ConfigAction::Menu(menu) => self.menu = menu.and_then(|index| options.get(index)).map(|option| option.id.clone()),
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

#[test]
fn live_configuration_frame_shows_gateway_options_and_the_pending_choice() {
    use app_core::store::ConfigChoice;
    use pxui::{Role, testing};

    let options = [ConfigSetting {
        id: "model".into(), name: "Model".into(), role: ConfigRole::Model,
        kind: ConfigKind::Choice { selected: 0, choices: ["Fast", "Thorough"].into_iter().map(|name| ConfigChoice {
            id: name.into(), name: name.into(), group: "".into(), unavailable: false, dangerous: false,
        }).collect() },
    }];
    let config = Config::default();
    let mut ui = pxui::doc::frames(2, &mut |ui| { config.draw(ui, &options, None, &|_| None); });
    assert!(testing::find(&ui, Role::Button, "Fast").is_some());
    testing::frame(&mut ui, &[], &mut |ui| { config.draw(ui, &options, None, &|_| Some(1)); });
    assert!(testing::find(&ui, Role::Button, "Thorough").is_some());
}
