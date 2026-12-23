//! Oh My Pi's network-wide settings, opened in New chats: the web's `features/settings/omp-pane.tsx`.
use app_core::text::Text;
use smallvec::SmallVec;
use super::*;
use app_core::readers::system_panes::{OmpAvailability, OmpCatalog, OmpModel};
use pxui::ui::{Align, Justify, Size};
use pxui::Role;

pub struct OmpSetting {
    pub key: Box<str>,
    pub tab: Box<str>,
    pub group: Box<str>,
    pub label: Box<str>,
    pub description: Box<str>,
    pub kind: Box<str>,
    /// What it is now, in words.
    pub value: Box<str>,
    /// What an override replaces, in words.
    pub inherited: Option<Box<str>>,
    /// Its text to edit: the value itself, one item a line, or JSON.
    pub editable: Box<str>,
    /// Edited as one item a line.
    pub lines: bool,
    pub options: Vec<Box<str>>,
    /// Lowercase words a search looks through.
    pub search: Box<str>,
}

#[derive(Clone)]
pub enum OmpChange {
    Reset,
    Toggle(bool),
    Edit { kind: Box<str>, value: String },
}

const TABS: [(&str, &str); 10] = [("roles", "Models"), ("model", "Model"), ("interaction", "Interaction"), ("context", "Context"), ("memory", "Memory"),
    ("files", "Files"), ("shell", "Shell"), ("tools", "Tools"), ("tasks", "Tasks"), ("providers", "Providers")];
const ROLES: [(&str, &str); 11] = [("@default", "Default role"), ("@smol", "Fast role"), ("@slow", "Thinking role"), ("@vision", "Vision role"), ("@plan", "Architect role"),
    ("@commit", "Commit role"), ("@tiny", "Tiny role"), ("@memory", "Memory role"), ("@task", "Subtask role"), ("@advisor", "Advisor role"), ("@widget", "Job widgets role")];
const LEVELS: [&str; 8] = ["off", "minimal", "low", "medium", "high", "xhigh", "max", "auto"];

/// The pane's own choices and the edit under way.
#[derive(Default)]
pub(super) struct View {
    tab: usize,
    changed: bool,
    query: String,
    draft: Option<(Box<str>, String)>,
}

pub(super) struct ValueForm { key: Box<str>, label: Box<str>, sentence: Box<str>, kind: Box<str>, text: String }

pub(super) struct ModelPicker { key: Box<str>, role: Box<str>, query: String, picked: Option<Box<str>>, level: Box<str> }

impl OmpSetting {
    fn role(&self) -> bool { self.key.starts_with("modelRoles.") }
    fn matches(&self, words: &str) -> bool { words.split_whitespace().all(|word| self.search.contains(word)) }
    fn names_role(&self) -> bool { self.kind.as_ref() == "string" && ROLES.iter().any(|(id, _)| *id == self.editable.as_ref()) }
}

// "provider/id[:level]"; only a known level is a suffix, since an id may hold a colon.
fn model_of(value: &str) -> Option<(&str, &str)> {
    let slash = value.find('/')?;
    Some(value.rsplit_once(':').filter(|(selector, level)| selector.len() > slash && LEVELS.contains(level)).unwrap_or((value, "")))
}

fn accepts(key: &str, kind: &str) -> bool {
    match key.strip_prefix("modelRoles.").unwrap_or_default() {
        "image" => kind == "image",
        "web" => kind == "search",
        "speech" => kind == "tts",
        "dictation" => kind == "stt",
        "tiny" | "memory" => matches!(kind, "chat" | "tiny"),
        _ => kind == "chat",
    }
}

fn availability<'a>(catalog: Option<&'a OmpCatalog>, selector: &str) -> Option<&'a OmpAvailability> {
    catalog?.missing.get(selector.split_once('/')?.0)
}

impl Panes {
    fn catalog(&self) -> Option<&OmpCatalog> { self.omp_models.as_ref()?.as_ref().ok() }

    pub(super) fn draw_omp(&mut self, ui: &mut Ui, ledger: Ledger, open: &mut Open) {
        if let Some(error) = &self.omp_read_failure {
            if error.kind == ErrorKind::NeedsUpdate {
                ledger::note(ui, format_args!("Update agentpack on this gateway to manage Oh My Pi settings."));
            } else if ledger::load_error(ui, "Oh My Pi settings", error) {
                self.act(PaneAction::ReadOmp);
            }
        }
        let Some(rows) = self.omp.take() else { return };
        let changed = rows.iter().filter(|row| row.inherited.is_some()).count();
        ui.column(Node::column().w(Size::Grow).gap(S[6]), |ui| {
            ui.column(Node::column().w(Size::Grow).gap(S[2]).pad_y(S[1]), |ui| {
                let filtering = self.view.changed || !self.view.query.trim().is_empty();
                if let Some(tab) = kit::words_in(ui, "omp-tabs", "Oh My Pi settings", &TABS.map(|(_, name)| name), (!filtering).then_some(self.view.tab), *BODY, Node::row().w(Size::Grow).wrap()) {
                    (self.view.tab, self.view.changed) = (tab, false);
                    self.view.query.clear();
                }
                let bar = if phone() { Node::column().align(Align::End) } else { Node::row().align(Align::Center).justify(Justify::End) };
                let bar = ui.node("omp-bar", bar.w(Size::Grow).gap(S[2]));
                ui.within(&bar, &mut |ui| {
                    let count = text!("Changed · {changed}");
                    if let Some(chosen) = kit::words(ui, "omp-show", "Show", &["All", &count], Some(usize::from(self.view.changed)), *BODY) { self.view.changed = chosen == 1; }
                    ui.row(Node::row().w(if phone() { Size::Grow } else { Size::Px(224.0) }), |ui| {
                        let hint = text!("Search {} settings", rows.iter().filter(|row| !row.role()).count());
                        if let Some(query) = ui.search_field("omp-search", &self.view.query, &kit::search("Search Oh My Pi settings", &hint)).changed.map(str::to_owned) { self.view.query = query; }
                    });
                });
            });
            let words = self.view.query.trim().to_lowercase();
            let filtering = self.view.changed || !words.is_empty();
            let shown = |row: &&OmpSetting| if filtering { (!self.view.changed || row.inherited.is_some()) && row.matches(&words) && if words.is_empty() { row.role() || row.tab.as_ref() != "roles" } else { !row.role() } }
                else { row.tab.as_ref() == TABS[self.view.tab].0 };
            let mut act = None;
            let mut rest = rows.iter().filter(shown).peekable();
            if rest.peek().is_none() {
                if self.view.changed && words.is_empty() { ledger::note(ui, format_args!("Nothing is set for every machine yet. Each machine uses its own Oh My Pi settings.")); }
                else { ledger::note(ui, format_args!("No settings match “{}”.", self.view.query.trim())); }
            }
            while let Some(first) = rest.next() {
                ui.id(pxui::ui::key_of(0, &first.key), |ui| { ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
                    let tab = TABS.iter().find(|(id, _)| *id == first.tab.as_ref()).map_or("", |(_, name)| name);
                    if filtering && !first.role() { ledger::form_title(ui, &if first.group.as_ref() == tab || first.tab.as_ref() == "roles" { tab.to_owned() } else { format!("{tab} · {}", first.group) }); }
                    else { ledger::form_title(ui, if filtering { "Model roles" } else { &first.group }); }
                    ui.column(Node::column().w(Size::Grow), |ui| {
                        self.setting(ui, ledger, first, open, &mut act);
                        while let Some(row) = rest.next_if(|row| row.group == first.group && row.tab == first.tab || filtering && row.role() && first.role()) { self.setting(ui, ledger, row, open, &mut act); }
                    });
                    if !filtering && first.group.as_ref() == "Chat roles" { ledger::note(ui, format_args!("Automatic lets Oh My Pi pick from the models each machine can use.")); }
                }); });
            }
            if let Some((draft, action)) = act {
                self.view.draft = draft;
                if action.is_some() { self.action = action; }
            }
        });
        self.omp = Some(rows);
    }

    // One setting; `act` receives the typed draft to keep and what to send.
    fn setting(&self, ui: &mut Ui, ledger: Ledger, row: &OmpSetting, open: &mut Open, act: &mut Option<(Option<(Box<str>, String)>, Option<PaneAction>)>) {
        let pending = self.omp_pending.as_ref().filter(|(key, _)| *key == row.key).map(|(_, change)| change);
        let changed = match pending { Some(change) => !matches!(change, OmpChange::Reset), None => row.inherited.is_some() };
        let send = |change| Some((self.view.draft.clone().filter(|(key, _)| *key != row.key), Some(PaneAction::Omp(row.key.clone(), change))));
        let model = row.role().then(|| model_of(match pending { Some(OmpChange::Edit { value, .. }) => value, Some(OmpChange::Reset) => "", _ => &row.editable })).flatten();
        let missing = model.and_then(|(selector, _)| availability(self.catalog(), selector));
        ui.id(pxui::ui::key_of(1, &row.key), |ui| { ui.column(Node::column().w(Size::Grow), |ui| {
            let mut sign_in = false;
            ledger::form_line(ui, ledger, |ui| {
                ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Baseline), |ui| {
                    if changed { ui.label("changed", *META); }
                    // One word is never cut: it runs out of a narrow column instead.
                    ui.label(&row.label, if changed && !row.label.contains(' ') { *BODY } else { BODY.grow().wrap() });
                });
                if !row.description.is_empty() { ui.label(&row.description, META.grow().wrap()); }
                if let Some(peer) = missing {
                    let inline = !phone() && peer.message.len() < 40;
                    if !inline { ui.label(&peer.message, META.color(TEXT).grow().wrap()); }
                    ui.row(FIT, |ui| {
                        ui.label_fmt(format_args!("{} · ", if inline { &*peer.message } else { "" }), META.color(TEXT));
                        sign_in = kit::text_button(ui, "omp-sign-in", "Sign in…", META.color(TEXT), TEXT, 17.4, false).clicked;
                    });
                }
                if let Some(inherited) = &row.inherited { ui.row(Node::row().w(Size::Grow).padding(Edges::ZERO.t(S[0])), |ui| ledger::note(ui, format_args!("Set for every machine · replaces {inherited}"))); }
            }, |ui| {
                if changed && ledger::small(ui, "reset", "Reset", Level::Ghost, false).clicked { *act = send(OmpChange::Reset); }
                ui.row(FIT.h_px(*CTL), |ui| { let view = ui.view_of("control", &ui.now().to_bits(), |ui| { ui.row(FIT.h_px(*CTL).gap(S[2]).align(Align::Center), |ui| {
                    if row.role() {
                        let (name, color) = model.map_or(("Automatic", TEXT2), |(selector, _)| self.catalog().and_then(|catalog| catalog.models.iter().find(|model| model.selector.as_ref() == selector)).map_or((selector, TEXT), |model| (&model.name, TEXT)));
                        let node = FIT.h_px(*CTL).max_w(320.0).pad_x(18.0).gap(S[2]).align(Align::Center).justify(Justify::Center);
                        let press = kit::press(ui, "model", &text!("{} model", row.label), node, &pxui::Pressable::DEFAULT.look(&kit::EDGE), |ui, _| {
                            ui.label(name, BODY.weight(600).color(color).ellipsis());
                            if let Some((_, level)) = model { thinking(ui, level); }
                        });
                        if press.clicked {
                            let (selector, level) = model.unzip();
                            open.sheet(Sheet::Model(ModelPicker { key: row.key.clone(), role: row.label.clone(), query: String::new(), picked: selector.map(Into::into), level: level.unwrap_or("").into() }));
                            if self.omp_models.is_none() { *act = Some((None, Some(PaneAction::ReadOmpModels))); }
                        }
                        return;
                    }
                    match row.kind.as_ref() {
                        "boolean" => {
                            let on = match pending { Some(OmpChange::Toggle(on)) => *on, Some(OmpChange::Reset) => row.inherited.as_deref() == Some("On"), _ => row.value.as_ref() == "On" };
                            if kit::switch(ui, "value", &row.label, on).clicked { *act = send(OmpChange::Toggle(!on)); }
                        }
                        "enum" => if let Some(at) = ledger::popup(ui, "value", &row.label, self.now(row, pending), Size::Fit, TEXT2) { open.menu = Some((Menu::Choice(row.key.clone()), at)); },
                        "string" if row.names_role() => {
                            let now = self.now(row, pending);
                            let name = ROLES.iter().find(|(id, _)| *id == now).map_or(now, |(_, name)| name);
                            if let Some(at) = ledger::popup(ui, "value", &row.label, name, Size::Fit, TEXT2) { open.menu = Some((Menu::Choice(row.key.clone()), at)); }
                        }
                        "string" | "number" => {
                            let draft = self.view.draft.as_ref().filter(|(key, _)| *key == row.key).map(|(_, text)| text);
                            let number = (row.kind.as_ref() == "number").then_some(120.0);
                            ui.row(Node::row().w_px(number.unwrap_or(208.0)), |ui| {
                                let input = kit::field(ui, "value", draft.map_or(self.now(row, pending), String::as_str), &Field { name: &row.label, placeholder: "Not set", quiet: true, number, ..Field::default() });
                                if let Some(text) = input.changed { *act = Some((Some((row.key.clone(), text)), None)); return; }
                                // Typed values apply on Enter or when the field loses focus.
                                let Some(draft) = draft.filter(|text| self.valid(row, text) && (!input.focused || ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE))) else { return };
                                *act = if *draft == *row.editable { Some((None, None)) } else { send(OmpChange::Edit { kind: row.kind.clone(), value: draft.trim().into() }) };
                            });
                        }
                        _ => {
                            ui.label(&row.value, META.ellipsis());
                            if ledger::small(ui, "edit", "Edit…", Level::Edge, false).clicked {
                                let sentence = if row.description.is_empty() { if row.lines { "One item per line." } else { "A JSON value." }.into() } else { row.description.clone() };
                                open.sheet(Sheet::Value(ValueForm { key: row.key.clone(), label: row.label.clone(), sentence, kind: if row.lines { "lines".into() } else { row.kind.clone() }, text: row.editable.to_string() }));
                            }
                        }
                    }
                }); });
                ledger::fade(ui, &view, pending.is_some()); });
            });
            if let Some(peer) = missing.filter(|_| sign_in) { *act = Some((self.view.draft.clone(), Some(PaneAction::OmpSignIn(peer.machine.clone())))); }
            if self.view.draft.as_ref().is_some_and(|(key, text)| *key == row.key && !self.valid(row, text)) { ledger::problem(ui, "Enter a valid number."); }
            if let Some((key, change, error)) = self.omp_failure.as_ref().filter(|(key, _, _)| *key == row.key) {
                ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center), |ui| {
                    ledger::refusal(ui, "Couldn't save this setting.", error);
                    if ledger::small(ui, "retry", "Retry", Level::Ghost, false).clicked { *act = Some((None, Some(PaneAction::Omp(key.clone(), change.clone())))); }
                });
            }
        }); });
    }

    fn now<'a>(&self, row: &'a OmpSetting, pending: Option<&'a OmpChange>) -> &'a str {
        match pending { Some(OmpChange::Edit { value, .. }) => value, Some(OmpChange::Reset) => row.inherited.as_deref().unwrap_or(""), _ => &row.editable }
    }

    fn valid(&self, row: &OmpSetting, text: &str) -> bool { row.kind.as_ref() != "number" || text.trim().parse::<f64>().is_ok_and(f64::is_finite) }

    pub(super) fn omp_menu(&mut self, ui: &mut Ui, key: &str, at: Rect, action: &mut Option<Action>) -> bool {
        let Some(row) = self.omp.as_ref().and_then(|rows| rows.iter().find(|row| row.key.as_ref() == key)) else { return false };
        let roles = row.names_role();
        let items: Vec<_> = if roles { ROLES.iter().map(|(id, name)| MenuItem::new(name).selected(**id == *row.editable)).collect() }
            else { row.options.iter().map(|option| MenuItem::new(option).selected(*option == row.editable)).collect() };
        let result = kit::menu_grouped(ui, "omp-menu", at, false, &row.label, &items, S[1]);
        if let Some(index) = result.chosen {
            let value: &str = if roles { ROLES[index].0 } else { &row.options[index] };
            if *value != *row.editable { *action = Some(Action::Pane(PaneAction::Omp(key.into(), OmpChange::Edit { kind: row.kind.clone(), value: value.into() }))); }
        }
        result.chosen.is_none() && !result.dismissed
    }
}

impl Settings {
    pub(super) fn value_sheet(&mut self, ui: &mut Ui, form: &mut ValueForm) -> bool {
        ledger::sheet_head(ui, &form.label, &form.sentence);
        let (mut cancel, mut save) = (false, false);
        ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
            ledger::area(ui, "omp-value", &mut form.text, &form.label, if form.kind.as_ref() == "lines" { "One item per line" } else { "" }, 8.0, self.open.fresh);
            if let Some(error) = &self.open.error {
                if matches!(error.kind, ErrorKind::InvalidResponse) { ledger::problem(ui, "Enter valid JSON."); } else { ledger::refusal(ui, "Couldn't save this setting.", error); }
            }
            (cancel, save) = ledger::sheet_foot(ui, &self.open, "Cancel", "Save", true, false);
        });
        if save { self.send(PaneAction::Omp(form.key.clone(), OmpChange::Edit { kind: form.kind.clone(), value: form.text.clone() })); }
        cancel
    }

    pub(super) fn model_sheet(&mut self, ui: &mut Ui, form: &mut ModelPicker) -> bool {
        let mut out = false;
        ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| out = self.model_choice(ui, form));
        out
    }

    fn model_choice(&mut self, ui: &mut Ui, form: &mut ModelPicker) -> bool {
        ledger::sheet_head(ui, &text!("{} model", form.role), &text!("Used by every Oh My Pi session for the {} role.", Text::lowercase(&form.role)));
        if let Some(query) = kit::field(ui, "omp-models-search", &form.query, &Field { name: "Search models", placeholder: "Search models", grab: self.open.fresh, ..Field::default() }).changed { form.query = query; }
        let catalog = match &self.panes.omp_models {
            Some(Ok(catalog)) => catalog,
            Some(Err(error)) if error.kind == ErrorKind::NeedsUpdate => { ledger::note(ui, format_args!("Needs update")); return ledger::sheet_foot(ui, &self.open, "Cancel", "", true, false).0; }
            Some(Err(error)) => {
                if ledger::load_error(ui, "models", error) { self.action = Some(Action::Pane(PaneAction::ReadOmpModels)); }
                return ledger::sheet_foot(ui, &self.open, "Cancel", "", true, false).0;
            }
            None => return ledger::sheet_foot(ui, &self.open, "Cancel", "", true, false).0,
        };
        let query = Text::lowercase(&form.query);
        let shown: SmallVec<[&OmpModel; 32]> = catalog.models.iter().filter(|model| accepts(&form.key, &model.kind) && (Text::lowercase(&model.name).contains(query.as_str()) || Text::lowercase(&model.selector).contains(query.as_str()))).collect();
        let users: SmallVec<[_; 64]> = self.panes.omp.iter().flatten().filter(|row| row.role()).filter_map(|row| Some((row.key.strip_prefix("modelRoles.")?, model_of(&row.editable)?.0))).collect();
        let tall = (ui.content_rect().h * 0.5).min(480.0);
        ui.column(Node::column().w(Size::Grow).margin(Edges::xy(-S[2], 0.0)), |ui| {
            columns(ui, 28.0, ["Model", "Input", "Ctx", "Max out", "$/M in·out"].map(|text| (text, META.size(12.0).weight(500))), |_| {});
            kit::scroll(ui, "omp-models", Node::column().w(Size::Grow).max_h(tall - 28.0), |ui| {
                let mut provider = "";
                for model in &shown {
                    let owner = model.selector.split_once('/').map_or("", |(owner, _)| owner);
                    if owner != provider {
                        provider = owner;
                        ui.row(Node::row().w(Size::Grow).h_px(*ROW).padding(Edges::new(S[2], S[2], S[2], 0.0)).align(Align::Center), |ui| {
                            ui.label(owner, META.weight(600));
                            if let Some(peer) = catalog.missing.get(owner) { ui.label_fmt(format_args!(" · {}", Lower(&peer.message)), *META); }
                        });
                    }
                    model_row(ui, model, &shown, &users, form);
                }
            });
            if shown.is_empty() { ui.row(FIT.pad(S[2]), |ui| { ledger::note(ui, format_args!("{}", if catalog.models.is_empty() { "No machine reports any Oh My Pi models. Sign in to a provider on a machine first." } else { "No models match." })); }); }
        });
        for message in [&catalog.older, &catalog.unavailable] { if !message.is_empty() { ui.label(message, META.grow().wrap()); } }
        drop((shown, users));
        let picked = form.picked.as_ref().and_then(|picked| catalog.models.iter().find(|model| model.selector == *picked));
        ui.row(Node::row().w(Size::Grow).min_h(*CTL).gap(S[2]).align(Align::Center).wrap(), |ui| match picked {
            Some(model) if !model.thinking.is_empty() => {
                ui.label("Thinking", *META);
                let levels: Vec<&str> = std::iter::once("inherit").chain(model.thinking.iter().map(AsRef::as_ref)).collect();
                let current = levels.iter().position(|level| **level == *form.level).unwrap_or(0);
                if let Some(index) = kit::words(ui, "thinking", "Thinking", &levels, Some(current), *BODY) { form.level = if index == 0 { Box::default() } else { levels[index].into() }; }
            }
            Some(_) => { ui.label("This model has no thinking levels.", *META); }
            None => { ui.label("Choose a model.", *META); }
        });
        let level = picked.filter(|model| model.thinking.contains(&form.level)).map_or("", |_| form.level.as_ref());
        if let Some(error) = &self.open.error { ledger::refusal(ui, "Couldn't save this setting.", error); }
        let (cancel, apply) = ledger::sheet_foot(ui, &self.open, "Cancel", &text!("Use for {}", form.role), form.picked.is_some(), false);
        if let Some(picked) = form.picked.as_ref().filter(|_| apply) {
            let value = if level.is_empty() { picked.to_string() } else { format!("{picked}:{level}") };
            self.send(PaneAction::Omp(form.key.clone(), OmpChange::Edit { kind: "string".into(), value }));
        }
        cancel
    }
}

// How hard a model thinks: five squares filled up to its level, then the word.
fn thinking(ui: &mut Ui, level: &str) {
    if level.is_empty() { return; }
    ui.row(FIT.gap(S[1]).align(Align::Center), |ui| {
        let rank = LEVELS[1..7].iter().position(|step| *step == level).unwrap_or(0);
        if rank > 0 { for step in 0..5 { ui.node(step as i64, Node::DEFAULT.w_px(6.0).h_px(6.0).look(pxui::theme::Look::NONE.fill(ink(TEXT)).opacity(if step < rank { 1.0 } else { 0.35 }))); } }
        ui.label(level, META.weight(600));
    });
}

// A sentence inside another: its first letter small.
struct Lower<'a>(&'a str);
impl fmt::Display for Lower<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut chars = self.0.chars();
        if let Some(first) = chars.next() { write!(f, "{}", first.to_lowercase())?; }
        f.write_str(chars.as_str())
    }
}

// The table's five columns: the first grows, the rest end at their right edge.
fn columns(ui: &mut Ui, h: f32, cells: [(&str, pxui::Label); 5], mut after: impl FnMut(&mut Ui)) {
    ui.row(Node::row().w(Size::Grow).h_px(h).align(Align::Center), |ui| {
        for ((text, style), width) in cells.into_iter().zip([0.0, 96.0, 64.0, 72.0, 96.0]) {
            if width == 0.0 {
                ui.row(Node::row().w(Size::Grow).pad_x(S[2]).gap(S[1]).align(Align::Center), |ui| { ui.label(text, style.ellipsis()); after(ui); });
            } else if !phone() {
                ui.row(Node::row().w_px(width).pad_x(S[2]).justify(Justify::End), |ui| { ui.label(text, style.ellipsis()); });
            }
        }
    });
}

fn model_row(ui: &mut Ui, model: &OmpModel, shown: &[&OmpModel], users: &[(&str, &str)], form: &mut ModelPicker) {
    let selected = form.picked.as_ref() == Some(&model.selector);
    let (color, quiet) = if selected { (BG, BG) } else { (TEXT, TEXT2) };
    const INKED: pxui::theme::States = pxui::theme::States::of(pxui::theme::Look::NONE.fill(ink(TEXT)));
    let press = kit::press(ui, pxui::ui::key_of(0, &model.selector), &model.name, Node::row().w(Size::Grow), &pxui::Pressable::DEFAULT.look(if selected { &INKED } else { &WASH }).selected(selected), |ui, _| {
        let tokens = |n: u64| match n { 0 => Text::from("—"), n if n >= 1_000_000 => text!("{}M", (n as f64 / 1e5).round() / 10.0), n => text!("{}K", (n as f64 / 1e3).round()) };
        let price = model.cost.as_ref().map_or_else(|| Text::from("—"), |cost| if cost.input == 0.0 && cost.output == 0.0 { "free".into() } else { text!("${}·{}", cost.input, cost.output) });
        let (context, output) = (tokens(model.context_window), tokens(model.max_tokens));
        let small = BODY.color(quiet);
        columns(ui, *ROW, [(&model.name, BODY.color(color)), (if model.input.iter().any(|kind| kind.as_ref() == "image") { "text, image" } else { "text" }, small), (&context, small), (&output, small), (&price, small)], |ui| {
            // Dated and alias ids share a name; the id tells them apart.
            if shown.iter().any(|other| other.selector != model.selector && other.name == model.name && other.selector.split('/').next() == model.selector.split('/').next()) {
                if let Some((_, id)) = model.selector.split_once('/') { ui.label(id, META.color(quiet)); }
            }
            for (role, _) in users.iter().filter(|(_, selector)| **selector == *model.selector) {
                ui.row(FIT.pad_x(S[1]).look(pxui::theme::Look::NONE.fill(if selected { ink(TEXT) } else { ink(SURFACE) })), |ui| { ui.label(&role.to_uppercase(), META.weight(600).color(quiet)); });
            }
        });
    });
    ui.set_role(&press.handle, Role::Button, if selected { pxui::A11yStates::SELECTED } else { pxui::A11yStates::NONE });
    if press.clicked { form.picked = Some(model.selector.clone()); }
}

#[cfg(any(test, feature = "fixtures"))]
pub(super) fn catalog_fixture() -> OmpCatalog {
    let model = OmpModel { selector: "fixture/fast".into(), name: "Fixture Fast".into(), kind: "chat".into(), thinking: vec!["low".into(), "high".into()], ..Default::default() };
    OmpCatalog {
        models: vec![model],
        missing: [("fixture".into(), OmpAvailability { message: "Not signed in on Desk".into(), machine: "fixture-desk".into() })].into(),
        older: "Needs update on Lab".into(), ..Default::default()
    }
}

#[cfg(feature = "fixtures")]
pub(super) fn picker_fixture() -> ModelPicker { ModelPicker { key: "modelRoles.default".into(), role: "Default".into(), query: String::new(), picked: None, level: Box::default() } }

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::readers::system_panes::OmpModel;
    use pxui::testing::find;

    #[test]
    fn settings_omp_reads_a_level_only_after_the_model() {
        assert_eq!(model_of("fixture/fast:high"), Some(("fixture/fast", "high")));
        assert_eq!(model_of("fixture/fast:2026"), Some(("fixture/fast:2026", "")));
        assert_eq!(model_of("@smol"), None);
        assert!(accepts("modelRoles.memory", "tiny") && !accepts("modelRoles.default", "tiny"));
    }

    #[test]
    fn settings_omp_models_filter_by_kind_and_words_and_offer_retry() {
        let mut catalog = catalog_fixture();
        catalog.models.push(OmpModel { selector: "fixture/image".into(), name: "Fixture Image".into(), kind: "image".into(), ..Default::default() });
        let mut settings = Settings::default();
        settings.panes.omp_models = Some(Ok(catalog));
        let mut form = ModelPicker { key: "modelRoles.default".into(), role: "Default".into(), query: "FIXTURE".into(), picked: None, level: Box::default() };
        let ui = pxui::doc::frames(2, &mut |ui| { settings.model_sheet(ui, &mut form); });
        assert!(find(&ui, Role::Button, "Fixture Fast").is_some());
        assert!(find(&ui, Role::Button, "Fixture Image").is_none());
        for (kind, retry) in [(ErrorKind::NeedsUpdate, false), (ErrorKind::Status(503), true)] {
            settings.panes.omp_models = Some(Err(kind.into()));
            let ui = pxui::doc::frames(2, &mut |ui| { settings.model_sheet(ui, &mut form); });
            assert_eq!(find(&ui, Role::Button, "Retry").is_some(), retry);
        }
    }

    #[test]
    fn settings_omp_rejected_reset_restores_the_network_value() {
        let mut panes = super::super::panes_fixture();
        panes.view.changed = true;
        panes.begin_omp("git.enabled".into(), OmpChange::Reset);
        panes.finish_omp("git.enabled", Err(ErrorKind::Unreachable.into()));
        let ui = pxui::doc::frames(2, &mut |ui| panes.draw_omp(ui, Ledger { wide: true }, &mut Open::default()));
        assert_eq!(panes.omp.as_ref().unwrap()[0].value.as_ref(), "Off");
        assert!(find(&ui, Role::Button, "Retry").is_some());
        assert!(find(&ui, Role::Toggle, "Git integration").is_some());
        assert!(find(&ui, Role::Toggle, "Vim editing").is_none());
    }
}
