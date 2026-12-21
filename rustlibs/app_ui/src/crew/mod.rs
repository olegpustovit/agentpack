pub mod dispatch;

use crate::Route;
use pxui::ui::{Node, Segment, Size};
use pxui::{AreaCallbacks, Button, Label, Segmented, TextArea, TextField, Ui};

#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::crew_fixture;

#[derive(Default)]
pub struct Crew {
    available: Option<bool>,
    pub agents: Vec<Agent>,
    pub threads: Vec<Thread>,
    draft: Option<Draft>,
    drafted_for: Option<Box<str>>,
    action: Option<Action>,
}

pub struct Agent {
    pub id: Box<str>,
    pub rev: u64,
    pub name: Box<str>,
    pub job: Box<str>,
    pub instructions: Box<str>,
    pub builds: Builds,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Builds {
    #[default]
    Never,
    Ask,
    Auto,
}

pub struct Thread {
    pub id: Box<str>,
    pub title: Box<str>,
    pub members: Vec<Box<str>>,
    pub needs_you: bool,
    pub working: bool,
    pub context: Option<Context>,
    pub builds: Vec<dispatch::BuildOrigin>,
    pub updated_at: Box<str>,
}

pub struct Context {
    pub key: Box<str>,
    pub instructions: Option<Box<str>>,
    pub summary: Option<Box<str>>,
    pub context_size: Option<Box<str>>,
}

#[derive(Clone, Default)]
pub struct Draft {
    pub id: Option<Box<str>>,
    pub rev: u64,
    pub name: String,
    pub job: String,
    pub instructions: String,
    pub builds: Builds,
}

pub enum Action {
    SaveAgent(Draft),
}

impl Crew {
    pub fn replace(&mut self, agents: Vec<Agent>, mut threads: Vec<Thread>) {
        threads.sort_by_key(|row| (!row.needs_you, !row.working));
        self.available = Some(true);
        self.agents = agents;
        self.threads = threads;
    }

    pub fn unavailable(&mut self) {
        *self = Self::default();
        self.available = Some(false);
    }

    pub fn available(&self) -> bool {
        self.available == Some(true)
    }

    pub(crate) fn denied(&self) -> bool {
        self.available == Some(false)
    }

    pub fn take_action(&mut self) -> Option<Action> {
        self.action.take()
    }

    pub fn selected_agent(&self, with: Option<&str>) -> Option<&str> {
        with.and_then(|id| self.agents.iter().find(|row| row.id.as_ref() == id))
            .or(self.agents.first())
            .map(|row| row.id.as_ref())
    }

    pub(crate) fn draw_threads(&self, ui: &mut Ui) -> Option<Route> {
        let mut next = None;
        if ui
            .button("create-thread", "New thread", &Button::DEFAULT)
            .clicked
        {
            next = Some(Route::NewThread { with: None });
        }
        ui.list(
            "crew-threads",
            self.threads.len(),
            48.0,
            &|index| pxui::ui::key_of(0, &self.threads[index].id),
            |ui, index| {
                let thread = &self.threads[index];
                ui.column(Node::column().w(Size::Grow).gap(4.0), |ui| {
                    if ui
                        .button("open-thread", thread.title(), &Button::DEFAULT)
                        .clicked
                    {
                        next = Some(Route::Thread {
                            id: thread.id.clone(),
                            context: None,
                        });
                    }
                    if thread.needs_you {
                        ui.label("Needs you", Label::CAPTION);
                    } else if thread.working {
                        ui.label("Working", Label::CAPTION);
                    }
                });
            },
        );
        next
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui, route: &Route) -> Option<Route> {
        let mut next = None;
        if let Route::Thread { id, context } = route {
            ui.column(Node::column().w(Size::Grow).pad_x(16.0).gap(8.0), |ui| {
                next = self.draw_thread(ui, id, context.as_deref());
            });
            return next;
        }
        ui.scroll_view(
            "crew-pane",
            Node::column()
                .w(Size::Grow)
                .h(Size::Grow)
                .pad(24.0)
                .gap(12.0),
            |ui| match route {
                Route::Agents => {
                    ui.label("Agents", Label::TITLE);
                    if self.threads.is_empty() {
                        ui.label("No threads yet", Label::BODY);
                    }
                }
                Route::NewThread { with } => {
                    ui.label("New thread", Label::TITLE);
                    let agent = with
                        .as_deref()
                        .and_then(|id| self.agents.iter().find(|row| row.id.as_ref() == id))
                        .or(self.agents.first());
                    if let Some(agent) = agent {
                        ui.label_fmt(format_args!("With {}", agent.name), Label::BODY);
                    } else {
                        ui.label("Create a Crew agent to start a thread", Label::BODY);
                    }
                    for agent in &self.agents {
                        if ui
                            .button(
                                pxui::ui::key_of(0, &agent.id),
                                &agent.name,
                                &Button::DEFAULT
                                    .selected(with.as_deref() == Some(agent.id.as_ref())),
                            )
                            .clicked
                        {
                            next = Some(Route::NewThread {
                                with: Some(agent.id.clone()),
                            });
                        }
                    }
                }
                Route::Crew => next = self.draw_agents(ui),
                Route::CrewEdit { id } => next = self.draw_editor(ui, id),
                _ => {}
            },
        );
        next
    }

    fn draw_agents(&self, ui: &mut Ui) -> Option<Route> {
        let mut next = None;
        ui.label("Crew", Label::TITLE);
        if ui
            .button("create-agent", "New agent", &Button::DEFAULT)
            .clicked
        {
            next = Some(Route::CrewEdit { id: "new".into() });
        }
        if self.agents.is_empty() {
            ui.label("No agents yet", Label::BODY);
        }
        for agent in &self.agents {
            ui.id(pxui::ui::key_of(0, &agent.id), |ui| {
                ui.row(Node::row().gap(12.0), |ui| {
                    if ui
                        .button("open-agent", &agent.name, &Button::DEFAULT)
                        .clicked
                    {
                        next = Some(Route::CrewEdit {
                            id: agent.id.clone(),
                        });
                    }
                    ui.label(&agent.job, Label::BODY);
                });
            });
        }
        next
    }

    fn draw_thread(&self, ui: &mut Ui, id: &str, context: Option<&str>) -> Option<Route> {
        let Some(thread) = self.threads.iter().find(|row| row.id.as_ref() == id) else {
            ui.label("Thread is unavailable", Label::TITLE);
            return None;
        };
        ui.label(thread.title(), Label::TITLE);
        for member in &thread.members {
            if let Some(agent) = self.agents.iter().find(|agent| &agent.id == member) {
                ui.label(&agent.name, Label::CAPTION);
            }
        }
        let selected = thread
            .context
            .as_ref()
            .filter(|row| Some(row.key.as_ref()) == context);
        if let Some(selected) = selected {
            ui.label("Context", Label::TITLE);
            for value in [
                &selected.context_size,
                &selected.instructions,
                &selected.summary,
            ]
            .into_iter()
            .flatten()
            {
                ui.label(value, Label::BODY.wrap().grow());
            }
        }
        if let Some(receipt) = &thread.context {
            let label = if selected.is_some() {
                "Close context"
            } else {
                "Context"
            };
            if ui.button("thread-context", label, &Button::DEFAULT).clicked {
                return Some(Route::Thread {
                    id: thread.id.clone(),
                    context: selected.is_none().then(|| receipt.key.clone()),
                });
            }
        }
        None
    }

    fn draw_editor(&mut self, ui: &mut Ui, id: &str) -> Option<Route> {
        if self.drafted_for.as_deref() != Some(id) {
            let agent = self.agents.iter().find(|agent| agent.id.as_ref() == id);
            if agent.is_none() && id != "new" {
                ui.label("Agent is unavailable", Label::TITLE);
                return None;
            }
            self.draft = Some(agent.map_or_else(Draft::default, Draft::from));
            self.drafted_for = Some(id.into());
        }
        let draft = self.draft.as_mut().expect("editor draft");
        let creating = draft.id.is_none();
        ui.label(
            if creating { "New agent" } else { "Edit agent" },
            Label::TITLE,
        );
        ui.label("Name", Label::BODY);
        if let Some(value) = ui
            .text_field("agent-name", &draft.name, &TextField::DEFAULT.name("Name"))
            .changed
        {
            draft.name.clear();
            draft.name.push_str(value);
        }
        edit_area(ui, "agent-job", "Job", &mut draft.job);
        if !creating {
            edit_area(
                ui,
                "agent-instructions",
                "Instructions",
                &mut draft.instructions,
            );
            let options = [
                Segment::new("Never"),
                Segment::new("Ask first"),
                Segment::new("Auto"),
            ];
            const BUILDS: [Builds; 3] = [Builds::Never, Builds::Ask, Builds::Auto];
            let selected = BUILDS.iter().position(|policy| *policy == draft.builds);
            if let Some(pick) = ui
                .segmented(
                    "agent-builds",
                    &options,
                    selected,
                    &Segmented::DEFAULT.name("Builds"),
                )
                .chosen
            {
                draft.builds = BUILDS[pick];
            }
        }
        if ui
            .button(
                "save-agent",
                if creating { "Create" } else { "Save" },
                &Button::DEFAULT.disabled(!draft.valid()),
            )
            .clicked
        {
            self.action = Some(Action::SaveAgent(draft.clone()));
        }
        if ui
            .button("cancel-agent", "Cancel", &Button::DEFAULT)
            .clicked
        {
            self.draft = None;
            self.drafted_for = None;
            return Some(Route::Crew);
        }
        None
    }
}

impl Thread {
    fn title(&self) -> &str {
        if self.title.is_empty() {
            "Untitled thread"
        } else {
            &self.title
        }
    }
}

impl Draft {
    fn valid(&self) -> bool {
        let name = self.name.trim();
        !self.job.trim().is_empty()
            && (self.id.is_none() || !name.is_empty())
            && name.chars().count() <= 18
    }
}

impl From<&Agent> for Draft {
    fn from(agent: &Agent) -> Self {
        Self {
            id: Some(agent.id.clone()),
            rev: agent.rev,
            name: agent.name.to_string(),
            job: agent.job.to_string(),
            instructions: agent.instructions.to_string(),
            builds: agent.builds,
        }
    }
}

fn edit_area(ui: &mut Ui, key: &'static str, label: &'static str, draft: &mut String) {
    ui.label(label, Label::BODY);
    let style = TextArea::DEFAULT.wrap(true).name(label);
    let layout = Node::DEFAULT.w(Size::Grow).h_px(72.0);
    if let Some(value) = ui
        .text_area(key, draft, layout, &style, &AreaCallbacks::DEFAULT)
        .changed
    {
        draft.clear();
        draft.push_str(value);
    }
}
