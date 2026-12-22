use super::{OmpChange, PaneAction};
use app_core::client::{Error, ErrorKind};
use app_core::readers::system_panes::{OmpCatalog, OmpAvailability, OmpModel};
use pxui::{Button, Dropdown, Label, Overlay, Pick, PickRow, Picker, Segment, Ui};

pub(super) struct ModelPicker {
    key: Box<str>,
    label: Box<str>,
    query: String,
    selected: Option<usize>,
    level: Option<usize>,
}

impl ModelPicker {
    pub(super) fn new(key: Box<str>, label: Box<str>) -> Self {
        Self {
            key,
            label,
            query: String::new(),
            selected: None,
            level: None,
        }
    }

    pub(super) fn draw(
        &mut self,
        ui: &mut Ui,
        models: Option<&Result<OmpCatalog, Error>>,
        action: &mut Option<PaneAction>,
    ) -> bool {
        let mut done = false;
        let overlay = ui.modal(
            "omp-models",
            &Overlay::DEFAULT.name(&self.label).w_px(560.0),
            |ui| {
                ui.label(&self.label, Label::TITLE);
                let catalog = match models {
                    Some(Ok(catalog)) => catalog,
                    Some(Err(error)) => {
                        ui.label(error.kind.unavailable_label().unwrap_or("Couldn't load models from this gateway"), Label::BODY);
                        if error.kind != ErrorKind::NeedsUpdate && ui
                            .button("retry-model-catalog", "Retry", &Button::DEFAULT)
                            .clicked
                        {
                            *action = Some(PaneAction::ReadOmpModels);
                        }
                        return;
                    }
                    None => {
                        ui.label("Loading models…", Label::CAPTION);
                        return;
                    }
                };
                let models = &catalog.models;
                for message in [&catalog.older, &catalog.unavailable] {
                    if !message.is_empty() { ui.label(message, Label::CAPTION); }
                }
                let matches_model = |model: &OmpModel, query: &str| {
                    role_accepts(&self.key, &model.kind)
                        && query.split_whitespace().all(|word| {
                            contains(&model.name, word) || contains(&model.selector, word)
                        })
                };
                let result = ui.picker(
                    "omp-model-catalog",
                    "Search models",
                    &self.query,
                    &Picker::DEFAULT.slash(false),
                    &mut |query, rows| {
                        for model in models.iter().filter(|model| matches_model(model, query)) {
                            let detail = availability(catalog, &model.selector).map_or(model.selector.as_ref(), |peer| peer.message.as_ref());
                            rows.push(PickRow::new(&model.name).detail(detail));
                        }
                    },
                );
                if result.query != self.query {
                    self.query.clear();
                    self.query.push_str(result.query);
                } else if let Pick::Pick(index) = result.pick {
                    self.selected = models
                        .iter()
                        .enumerate()
                        .filter(|(_, model)| matches_model(model, &self.query))
                        .nth(index as usize)
                        .map(|(index, _)| index);
                    self.level = None;
                } else if result.pick == Pick::Cancel {
                    done = true;
                }
                if !models.iter().any(|model| matches_model(model, &self.query)) {
                    ui.label("No models match", Label::BODY);
                }
                if let Some(model) = self.selected.and_then(|selected| models.get(selected)) {
                    ui.label(&model.selector, Label::BODY);
                    if let Some(peer) = availability(catalog, &model.selector) {
                        draw_availability(ui, peer, action);
                    }
                    let mut options = [Segment::new(""); 9];
                    options[0] = Segment::new("Model default");
                    let count = model.thinking.len().min(options.len() - 1);
                    for (option, level) in options[1..count + 1].iter_mut().zip(&model.thinking) {
                        *option = Segment::new(level);
                    }
                    if count > 0 {
                        let choice = ui.dropdown(
                            "omp-reasoning",
                            "Thinking level",
                            &options[..=count],
                            Some(self.level.unwrap_or(0)),
                            &Dropdown::DEFAULT,
                        );
                        if choice.response.changed {
                            self.level = choice.chosen;
                        }
                    }
                    if ui
                        .button("apply-omp-model", "Apply model", &Button::DEFAULT)
                        .clicked
                    {
                        let level = self
                            .level
                            .and_then(|index| index.checked_sub(1))
                            .and_then(|index| model.thinking.get(index));
                        let value = level.map_or_else(
                            || model.selector.to_string(),
                            |level| format!("{}:{level}", model.selector),
                        );
                        *action = Some(PaneAction::Omp(
                            self.key.clone(),
                            OmpChange::Edit {
                                kind: "string".into(),
                                value,
                            },
                        ));
                        done = true;
                    }
                }
                if ui
                    .button("cancel-omp-model", "Cancel", &Button::DEFAULT)
                    .clicked
                {
                    done = true;
                }
            },
        );
        done || !overlay.open
    }
}

pub(super) fn availability<'a>(catalog: &'a OmpCatalog, selector: &str) -> Option<&'a OmpAvailability> {
    let (provider, _) = selector.split_once('/')?;
    catalog.missing.get(provider)
}

pub(super) fn draw_availability(ui: &mut Ui, peer: &OmpAvailability, action: &mut Option<PaneAction>) {
    ui.label(&peer.message, Label::CAPTION);
    if ui.button("omp-machine-sign-in", "Sign in…", &Button::DEFAULT).clicked {
        *action = Some(PaneAction::OmpSignIn(peer.machine.clone()));
    }
}

fn contains(text: &str, query: &str) -> bool {
    query.is_empty()
        || text
            .as_bytes()
            .windows(query.len())
            .any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
}

fn role_accepts(key: &str, kind: &str) -> bool {
    match key.strip_prefix("modelRoles.").unwrap_or_default() {
        "image" => kind == "image",
        "web" => kind == "search",
        "speech" => kind == "tts",
        "dictation" => kind == "stt",
        "tiny" | "memory" => matches!(kind, "chat" | "tiny"),
        _ => kind == "chat",
    }
}

#[cfg(any(test, feature = "fixtures"))]
pub(super) fn model_fixture() -> OmpModel {
    OmpModel {
        selector: "fixture/fast".into(),
        name: "Fixture Fast".into(),
        kind: "chat".into(),
        thinking: vec!["low".into(), "high".into()],
    }
}

#[cfg(any(test, feature = "fixtures"))]
pub(super) fn catalog_fixture() -> OmpCatalog {
    OmpCatalog {
        models: vec![model_fixture()],
        missing: [("fixture".into(), OmpAvailability { message: "Not signed in on Desk".into(), machine: "fixture-desk".into() })].into(),
        older: "Needs update on Lab".into(), ..Default::default()
    }
}

#[cfg(test)]
#[test]
fn settings_omp_model_picker_filters_kinds_and_searches_case_insensitively() {
    use pxui::{testing, FrameIn, Role};
    assert!(role_accepts("modelRoles.memory", "tiny"));
    assert!(!role_accepts("modelRoles.default", "tiny"));
    let mut picker = ModelPicker::new("modelRoles.default".into(), "Default model".into());
    picker.query.push_str("FIXTURE");
    let mut image = model_fixture();
    image.kind = "image".into();
    image.name = "Fixture Image".into();
    let mut catalog = catalog_fixture();
    catalog.models.push(image);
    let models = Ok(catalog);
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(900.0, 900.0), &mut |ui| {
        picker.draw(ui, Some(&models), &mut None);
    })
    .unwrap();
    let visible = |name| {
        ui.a11y_nodes()
            .iter()
            .any(|node| ui.a11y_name_of(node) == name)
    };
    assert!(visible("Fixture Fast"));
    assert!(!visible("Fixture Image"));
    assert!(visible("Needs update on Lab"));
    assert!(testing::find(&ui, Role::Button, "Cancel").is_some());
}

#[test]
fn older_peer_omp_picker_offers_no_retry_for_a_missing_catalog() {
    use pxui::{Role, doc, testing};
    let mut picker = ModelPicker::new("modelRoles.default".into(), "Default model".into());
    for (kind, label, retry) in [
        (ErrorKind::NeedsUpdate, "Needs update", false),
        (ErrorKind::Status(503), "Couldn't load models from this gateway", true),
    ] {
        let models = Err(kind.into());
        let ui = doc::frames(2, &mut |ui| { picker.draw(ui, Some(&models), &mut None); });
        assert!(testing::find(&ui, Role::Label, label).is_some());
        assert_eq!(testing::find(&ui, Role::Button, "Retry").is_some(), retry);
    }
}
