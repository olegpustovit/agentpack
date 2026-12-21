use app_core::readers::{
    project::{Apps, EnvChange, valid_env_name},
    system_panes::Connection,
};
use pxui::{Button, Label, TextField, Toggle, Ui, ui::Node};

#[derive(Default)]
pub(super) struct Env {
    draft: Option<Draft>,
    intent: Option<Intent>,
    issue: Option<&'static str>,
}

#[derive(Default)]
struct Draft {
    row: Option<usize>,
    name: String,
    value: String,
    secret: bool,
}

#[derive(Clone, Copy)]
enum Intent {
    Add,
    Edit(usize),
    Save,
    Remove(usize),
    Bind(usize, usize),
    Cancel,
}

impl Env {
    pub fn draw(&mut self, ui: &mut Ui, apps: &Apps, vault: &[Connection], enabled: bool) -> bool {
        let write = enabled && !apps.read_only();
        ui.label("Environment", Label::TITLE);
        if apps.read_only() {
            ui.label("Read-only", Label::CAPTION);
        }
        if apps.env.is_empty() {
            ui.label("No variables", Label::BODY);
        }
        for (i, row) in apps.env.iter().enumerate() {
            ui.id(i as u64, |ui| {
                ui.row(Node::row().gap(8.0), |ui| {
                    ui.label(&row.name, Label::BODY);
                    if row.secret {
                        ui.label(
                            if row.optional {
                                "Secret · optional"
                            } else {
                                "Secret"
                            },
                            Label::CAPTION,
                        );
                        ui.label(if row.bound { "set" } else { "Not set" }, Label::BODY);
                    } else {
                        ui.label(row.value.as_deref().unwrap_or(""), Label::MONO);
                        if write && ui.button("edit-var", "Edit", &Button::DEFAULT).clicked {
                            self.intent = Some(Intent::Edit(i));
                        }
                    }
                    if write && ui.button("remove-var", "Remove", &Button::DEFAULT).clicked {
                        self.intent = Some(Intent::Remove(i));
                    }
                });
                if write && row.secret {
                    for (at, source) in vault.iter().enumerate().filter(|(_, source)| {
                        source
                            .names
                            .as_deref()
                            .is_some_and(|names| names.contains(&row.name))
                    }) {
                        ui.id(at as u64, |ui| {
                            if ui
                                .button("bind-var", &source.label, &Button::DEFAULT)
                                .clicked
                            {
                                self.intent = Some(Intent::Bind(i, at));
                            }
                        });
                    }
                }
            });
        }
        if let Some(draft) = self.draft.as_mut().filter(|_| write) {
            if draft.row.is_none() {
                edit(ui, "var-name", "Variable name", &mut draft.name);
                if ui
                    .toggle("var-secret", "Vault secret", draft.secret, &Toggle::DEFAULT)
                    .changed
                {
                    draft.secret = !draft.secret;
                }
            }
            if !draft.secret {
                edit(ui, "var-value", "Value", &mut draft.value);
            }
            if let Some(issue) = self.issue {
                ui.label(issue, Label::BODY);
            }
            ui.row(Node::row().gap(8.0), |ui| {
                if ui.button("save-var", "Save", &Button::DEFAULT).clicked {
                    self.intent = Some(Intent::Save);
                }
                if ui.button("cancel-var", "Cancel", &Button::DEFAULT).clicked {
                    self.intent = Some(Intent::Cancel);
                }
            });
        } else if write
            && ui
                .button("add-var", "Add variable", &Button::DEFAULT)
                .clicked
        {
            self.intent = Some(Intent::Add);
        }
        self.intent.is_some()
    }

    pub fn take(&mut self, apps: &Apps, vault: &[Connection]) -> Option<EnvChange> {
        let intent = self.intent.take()?;
        if apps.read_only() {
            return None;
        }
        self.issue = None;
        match intent {
            Intent::Add => self.draft = Some(Draft::default()),
            Intent::Edit(i) => {
                let row = apps.env.get(i)?;
                self.draft = Some(Draft {
                    row: Some(i),
                    name: row.name.to_string(),
                    value: row.value.as_deref().unwrap_or("").into(),
                    secret: false,
                });
            }
            Intent::Cancel => self.draft = None,
            Intent::Save => {
                let draft = self.draft.as_ref()?;
                let name = draft.name.trim();
                if !valid_env_name(name) {
                    self.issue = Some(
                        "Use letters, digits and underscores, starting with a letter or underscore.",
                    );
                    return None;
                }
                if draft.row.is_none() && apps.env.iter().any(|row| row.name.as_ref() == name) {
                    self.issue = Some("That variable is already set.");
                    return None;
                }
                return Some(if draft.secret {
                    EnvChange::Declare(name.into())
                } else {
                    EnvChange::Set {
                        name: name.into(),
                        value: draft.value.as_str().into(),
                    }
                });
            }
            Intent::Remove(i) => return Some(EnvChange::Remove(apps.env.get(i)?.name.clone())),
            Intent::Bind(i, at) => {
                return Some(EnvChange::Bind {
                    name: apps.env.get(i)?.name.clone(),
                    credential: vault.get(at)?.id.clone(),
                });
            }
        }
        None
    }

    pub fn saved(&mut self) {
        self.draft = None;
        self.issue = None;
    }
}

fn edit(ui: &mut Ui, key: &'static str, label: &'static str, value: &mut String) {
    if let Some(text) = ui
        .text_field(key, value, &TextField::DEFAULT.name(label))
        .changed
    {
        value.clear();
        value.push_str(text);
    }
}

#[test]
fn project_environment_snapshot_preserves_status_without_editing_controls() {
    use app_core::readers::project::Variable;
    use pxui::{Role, doc, testing};
    let mut env = Env::default();
    let mut apps = Apps {
        source: "snapshot".into(),
        apps: Vec::new(),
        env: vec![Variable {
            name: "FIXTURE_TOKEN".into(),
            secret: true,
            optional: true,
            ..Default::default()
        }],
    };
    let ui = doc::frames(2, &mut |ui| {
        env.draw(ui, &apps, &[], true);
    });
    assert!(testing::find(&ui, Role::Label, "Read-only").is_some());
    assert!(testing::find(&ui, Role::Label, "Not set").is_some());
    assert!(testing::find(&ui, Role::Button, "Add variable").is_none());
    apps.source = "repo".into();
    let ui = doc::frames(2, &mut |ui| {
        env.draw(ui, &apps, &[], true);
    });
    assert!(testing::find(&ui, Role::Button, "Add variable").is_some());
    env.draft = Some(Draft {
        name: "1BAD".into(),
        ..Draft::default()
    });
    env.intent = Some(Intent::Save);
    assert!(env.take(&apps, &[]).is_none());
    assert!(env.issue.is_some());
}
