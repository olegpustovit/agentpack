use app_core::readers::{
    project::{Apps, EnvChange, valid_env_name},
    system_panes::Connection,
};
use crate::kit::{self, Level, META, S};
use pxui::geom::Edges;
use pxui::ui::{Align, Node, Size};
use pxui::{MenuItem, Rect, Ui};

#[derive(Default)]
pub(super) struct Env {
    draft: Option<Draft>,
    intent: Option<Intent>,
    issue: Option<&'static str>,
    /// The open list of Vault choices: for a variable, or of names not declared yet.
    menu: Option<(Option<usize>, Rect)>,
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
    /// The name at this place in that Vault connection.
    Declare(usize, usize),
    Cancel,
}

impl Env {
    pub fn draw(&mut self, ui: &mut Ui, apps: &Apps, vault: &[Connection], enabled: bool, cached: bool) -> bool {
        let write = enabled && !apps.read_only();
        for (i, row) in apps.env.iter().enumerate() {
            let note = match (row.secret, row.optional) { (true, true) => "Secret · optional", (true, false) => "Secret", _ => "" };
            ui.id(i as u64, |ui| {
                super::line(ui, &row.name, note, false, |_| {}, |ui, hot| {
                    if !row.secret {
                        let text = row.value.as_deref().filter(|value| !value.is_empty()).unwrap_or(if cached { "Saved value unavailable" } else { "empty" });
                        if !write { ui.label(text, kit::KEYS.color(kit::TEXT)); }
                        else if kit::value(ui, "edit-var", text, kit::KEYS.color(kit::TEXT), *kit::CTL).clicked { self.intent = Some(Intent::Edit(i)); }
                    } else if row.bound {
                        ui.row(kit::FIT.padding(Edges::ZERO.t(if kit::phone() { 0.0 } else { S[2] })), |ui| { ui.label("set", *META); });
                    } else if !write {
                        ui.label("Not set", *META);
                    } else {
                        let color = if row.optional { kit::TEXT } else { kit::DANGER };
                        let word = kit::text_button(ui, "set-var", "Not set", kit::SMALL.weight(700).color(color), color, *kit::CTL, true);
                        if word.clicked { self.menu = Some((Some(i), ui.rect(&word.handle))); }
                    }
                    if write && super::rare(ui, "remove-var", "Remove", &text!("Remove {}", row.name), hot) { self.intent = Some(Intent::Remove(i)); }
                });
            });
        }
        if let Some(draft) = self.draft.as_mut().filter(|_| write) {
            ui.row(Node::row().w(Size::Grow).padding(Edges::ZERO.t(S[2])).gap(S[2]).align(Align::Center), |ui| {
                if draft.row.is_none() { edit(ui, "var-name", "Name", "NAME", &mut draft.name); }
                if !draft.secret { edit(ui, "var-value", "Value", "Value", &mut draft.value); }
                if draft.row.is_none() {
                    let style = if draft.secret { kit::SMALL.weight(700) } else { kit::SMALL.color(kit::TEXT2) };
                    if kit::text_button(ui, "var-secret", "Secret", style, kit::TEXT, *kit::CTL, true).clicked { draft.secret = !draft.secret; }
                }
                if kit::button_small(ui, "save-var", if draft.row.is_none() { "Add" } else { "Save" }, Level::Edge, false).clicked { self.intent = Some(Intent::Save); }
                if kit::quiet(ui, "cancel-var", "Cancel").clicked { self.intent = Some(Intent::Cancel); }
            });
            if let Some(issue) = self.issue { ui.label(issue, META.color(kit::DANGER).grow().wrap()); }
        } else {
            super::adder(ui, S[4], |ui| {
                if !write && apps.env.is_empty() { ui.label("No variables", *META); }
                if apps.read_only() { ui.label("Read-only", *META); }
                if !write { return; }
                if kit::word(ui, "add-var", "Add variable").clicked { self.intent = Some(Intent::Add); }
                if undeclared(apps, vault).next().is_some() {
                    let word = kit::word(ui, "from-vault", "From Vault");
                    if word.clicked { self.menu = Some((None, ui.rect(&word.handle))); }
                }
            });
        }
        if let Some((row, anchor)) = self.menu.filter(|_| write) {
            let choices: Vec<(String, Intent)> = match row {
                Some(i) => holders(vault, apps.env.get(i).map_or("", |row| &row.name)).map(|(at, source)| (format!("From {}", source.label), Intent::Bind(i, at))).collect(),
                None => undeclared(apps, vault).map(|(at, name, source)| (name.to_owned(), Intent::Declare(at, source))).collect(),
            };
            let items: Vec<_> = choices.iter().map(|(text, _)| MenuItem::new(text)).collect();
            let menu = kit::menu_under(ui, "vault-choices", anchor, false, if row.is_some() { "Set from Vault" } else { "From Vault" }, &items);
            if let Some(chosen) = menu.chosen { self.intent = Some(choices[chosen].1); }
            if menu.chosen.is_some() || menu.dismissed { self.menu = None; }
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
            Intent::Declare(name, source) => return Some(EnvChange::Declare(vault.get(source)?.names.as_ref()?.get(name)?.clone())),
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

/// The Vault connections holding `name`.
fn holders<'a>(vault: &'a [Connection], name: &'a str) -> impl Iterator<Item = (usize, &'a Connection)> {
    vault.iter().enumerate().filter(move |(_, source)| source.names.iter().flatten().any(|held| held.as_ref() == name))
}

/// Vault names this project could use and does not declare yet: the place in its connection, the name, the connection.
fn undeclared<'a>(apps: &'a Apps, vault: &'a [Connection]) -> impl Iterator<Item = (usize, &'a str, usize)> {
    vault.iter().enumerate().flat_map(|(source, row)| row.names.iter().flatten().enumerate().map(move |(at, name)| (at, &**name, source)))
        .filter(move |(_, name, source)| !apps.env.iter().any(|row| row.name.as_ref() == *name) && holders(vault, name).next().is_some_and(|(first, _)| first == *source))
}

fn edit(ui: &mut Ui, key: &'static str, name: &str, placeholder: &str, value: &mut String) {
    if let Some(text) = kit::field(ui, key, value, &kit::Field { name, placeholder, literal: true, ..Default::default() }).changed { *value = text; }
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
        env.draw(ui, &apps, &[], true, false);
    });
    assert!(testing::find(&ui, Role::Label, "Read-only").is_some());
    assert!(testing::find(&ui, Role::Label, "Not set").is_some());
    assert!(testing::find(&ui, Role::Button, "Add variable").is_none());
    apps.source = "repo".into();
    let ui = doc::frames(2, &mut |ui| {
        env.draw(ui, &apps, &[], true, false);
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
