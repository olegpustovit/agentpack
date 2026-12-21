mod alerts;
mod build_list;
mod history;
pub mod new_session;
pub mod project;
pub mod session_tools;
pub mod visibility;

pub use alerts::Alerts;

use app_core::store::Store;
use pxui::ui::Segment;
use pxui::{KeyCode, Mods, Ui};

use crate::crew::Crew;
use crate::route::{Route, SessionQuery};
use crate::terminal::TerminalPane;
use crate::system::System;
use build_list::BuildList;
use new_session::NewSheet;
use project::ProjectPage;


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListSwitch {
    Agents,
    Build,
}

pub struct Shell {
    pub route: Route,
    pub list: ListSwitch,
    pub build: BuildList,
    pub new_sheet: NewSheet,
    pub session_tools: session_tools::SessionTools,
    pub visibility: visibility::Visibility,
    pub project: ProjectPage,
    pub alerts: Alerts,
    pub terminal: TerminalPane,
    pub system: System,
    pub crew: Crew,
}

impl Shell {
    pub fn new(route: Route) -> Self {
        let list = match route {
            Route::Sessions { .. } | Route::Session { .. } | Route::Project { .. } => ListSwitch::Build,
            _ => ListSwitch::Agents,
        };
        let build = BuildList::new(match &route {
            Route::Sessions { filters } | Route::Session { filters, .. } => filters.clone(),
            _ => SessionQuery::default(),
        });
        let mut shell = Self {
            route,
            list,
            build,
            new_sheet: NewSheet::default(),
            session_tools: session_tools::SessionTools::default(),
            visibility: visibility::Visibility::default(),
            project: ProjectPage::fixture(),
            alerts: Alerts::default(),
            terminal: TerminalPane::default(),
            system: System::default(),
            crew: Crew::default(),
        };
        shell.sync_route_bits();
        shell
    }

    pub fn navigate(&mut self, route: Route) {
        match (&self.route, &route) {
            (Route::Session { machine, id, .. }, Route::Session { machine: next_machine, id: next_id, .. })
                if machine == next_machine && id == next_id => {},
            _ => self.terminal = TerminalPane::default(),
        }
        self.route = route;
        self.sync_route_bits();
    }

    fn sync_route_bits(&mut self) {
        self.build.sync_route(&self.route);
        self.new_sheet.sync(&self.route);
        self.project.sync(&self.route);
        self.list = match self.route {
            Route::Sessions { .. } | Route::Session { .. } | Route::Project { .. } => ListSwitch::Build,
            Route::System { .. } | Route::Machine { .. } => ListSwitch::Build,
            Route::Agents | Route::Crew | Route::CrewEdit { .. } | Route::NewThread { .. } | Route::Thread { .. } => ListSwitch::Agents,
            _ => self.list,
        };
    }

    pub fn shortcuts(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        if self.crew.available() && ui.key_pressed(KeyCode::Char('1'), Mods::META) {
            self.navigate(Route::Agents);
            dirty = true;
        }
        if ui.key_pressed(KeyCode::Char('2'), Mods::META) {
            self.list = ListSwitch::Build;
            self.navigate(Route::Sessions { filters: SessionQuery::default() });
            dirty = true;
        }
        if ui.key_pressed(KeyCode::Char('3'), Mods::META) {
            self.navigate(Route::System { query: Default::default(), anchor: Some(Box::from("usage")) });
            dirty = true;
        }
        dirty
    }

    pub fn frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.frame_with_session(ui, store, None)
    }

    pub(crate) fn frame_with_session(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        mut session: Option<&mut dyn FnMut(&mut Ui)>,
    ) -> bool {
        self.build.changing_visibility = self.visibility.pending();
        let mut dirty = self.shortcuts(ui);
        if self.crew.denied() && matches!(self.route, Route::Agents | Route::Crew | Route::CrewEdit { .. } | Route::NewThread { .. } | Route::Thread { .. }) {
            self.navigate(Route::Sessions { filters: SessionQuery::default() });
            dirty = true;
        }
        use pxui::ui::{Node, Size};
        ui.row(Node::row().w(Size::Grow).h(Size::Grow), |ui| {
            ui.column(Node::column().w(Size::Px(288.0)).h(Size::Grow), |ui| {
                dirty |= self.list_column(ui, store);
                if matches!(self.route, Route::Session { .. }) {
                    dirty |= self.build.draw(ui, store);
                }
            });
            ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
                dirty |= self.alerts.draw(ui);
                dirty |= self.visibility.draw(ui);
                dirty |= self.new_sheet.draw_progress(ui, &self.route);
                dirty |= self.main_view(ui, store, &mut session);
            });
        });
        if let Some(session) = self.build.pending_open.take().and_then(|index| store.session_at(index)) {
            self.navigate(Route::Session {
                machine: session.node_id.clone(),
                id: session.id.clone(),
                filters: self.build.query.clone(),
            });
            dirty = true;
        }
        if self.build.history_changed() {
            let filters = match &mut self.route {
                Route::Sessions { filters } | Route::Session { filters, .. } => Some(filters),
                _ => None,
            };
            if let Some(filters) = filters {
                filters.view_history = self.build.query.view_history;
            }
        }
        let add_pending = self.system.machines.pending_add();
        self.system.settings.collect_pane_action();
        let settings_confirm = self.system.settings.confirmation();
        if !self.alerts.confirm.open {
            if add_pending {
                dirty = true;
                self.alerts.confirm_irreversible("Add machine to the mesh?", "The machine receives shared accounts, chat history and Vault connections. Add this machine on that peer to start syncing.");
            } else if let Some((title, body)) = settings_confirm {
                dirty = true;
                self.alerts.confirm_irreversible(title, body);
            }
        }
        if add_pending || settings_confirm.is_some() {
            if let Some(confirmed) = self.alerts.take_confirmation() {
                if add_pending {
                    self.system.machines.confirm_add(confirmed);
                } else {
                    self.system.settings.confirm(confirmed);
                }
            }
        }
        dirty |= self.new_sheet.draw(ui, store);
        if self.new_sheet.take_dismissed() {
            if let Route::Sessions { filters } | Route::Session { filters, .. } = &mut self.route {
                filters.new = false;
            }
            self.new_sheet.sync(&self.route);
        }
        dirty
    }

    fn list_column(&mut self, ui: &mut Ui, _store: &Store) -> bool {
        let mut dirty = false;
        if self.crew.available() {
            let selected = Some(match self.list { ListSwitch::Agents => 0, ListSwitch::Build => 1 });
            let pick = ui.segmented("list-switch", &[Segment::new("Agents"), Segment::new("Build")], selected, &pxui::Segmented::DEFAULT.name("Agents and Build"));
            if pick.chosen == Some(0) && selected != Some(0) { self.navigate(Route::Agents); dirty = true; }
            if pick.chosen == Some(1) && selected != Some(1) { self.navigate(Route::Sessions { filters: SessionQuery::default() }); dirty = true; }
            if ui.button("nav-crew", "Crew", &pxui::Button::DEFAULT).clicked { self.navigate(Route::Crew); dirty = true; }
        } else if ui.button("nav-build", "Build", &pxui::Button::DEFAULT).clicked {
            self.navigate(Route::Sessions { filters: SessionQuery::default() });
            dirty = true;
        }
        if ui.button("nav-system", "System", &pxui::Button::DEFAULT).clicked { self.navigate(Route::System { query: Default::default(), anchor: Some(Box::from("usage")) }); dirty = true; }
        if self.crew.available() && self.list == ListSwitch::Agents {
            if let Some(route) = self.crew.draw_threads(ui) {
                self.navigate(route);
                dirty = true;
            }
        }
        dirty
    }

    fn main_view(&mut self, ui: &mut Ui, store: &Store, chat: &mut Option<&mut dyn FnMut(&mut Ui)>) -> bool {
        match &self.route {
            Route::Sessions { .. } => {
                if ui.button("new-session-button", "New session", &pxui::Button::DEFAULT).clicked {
                    let mut filters = self.build.query.clone();
                    filters.new = true;
                    self.navigate(Route::Sessions { filters });
                    true
                } else {
                    self.build.draw(ui, store)
                }
            }
            Route::Session { machine, id, .. } => {
                if let Some((thread, origin)) = self.crew.build_origin(id) {
                    if ui.button("source-crew-thread", &origin.label, &pxui::Button::DEFAULT).clicked {
                        self.navigate(Route::Thread { id: thread.id.clone(), context: None });
                        return true;
                    }
                }
                let session = store.session(machine, id);
                let full = session.is_some_and(|row| row.transport.as_ref() != "acp");
                if let Some(row) = session.filter(|row| !row.directory.is_empty()) {
                    if ui.button("session-project", "Project", &pxui::Button::DEFAULT).clicked {
                        self.navigate(Route::Project { machine: row.node_id.clone(), folder: row.directory.clone(), install: false, find: None });
                        return true;
                    }
                }
                let mut dirty = false;
                if !full { dirty |= self.session_tools.draw(ui); }
                match (full, chat.as_mut()) {
                    (false, Some(draw)) => draw(ui),
                    _ => { ui.label(if full { "Terminal" } else { id.as_ref() }, pxui::Label::TITLE); }
                }
                self.terminal.draw(ui, full) | dirty
            }
            Route::Project { .. } => self.project.draw(ui),
            Route::System { query, anchor } => {
                if let Some(route) = self.system.draw(ui, store, query, anchor.as_deref()) {
                    self.navigate(route);
                    true
                } else {
                    false
                }
            }
            Route::Agents | Route::Crew | Route::CrewEdit { .. } | Route::NewThread { .. } | Route::Thread { .. } => {
                if !self.crew.available() {
                    ui.label("Checking Crew access", pxui::Label::BODY);
                    return false;
                }
                let next = self.crew.draw(ui, &self.route);
                if matches!(self.route, Route::Thread { .. } | Route::NewThread { .. }) {
                    if let Some(draw) = chat.as_mut() { draw(ui); }
                }
                if let Some(route) = next {
                    self.navigate(route);
                    true
                } else {
                    false
                }
            }
            Route::Machine { id } => {
                if let Some(route) = self.system.machines.draw_detail(ui, store, id) {
                    self.navigate(route);
                    true
                } else {
                    false
                }
            }
            Route::Login { .. } => { ui.label("Sign in", pxui::Label::TITLE); false }
        }
    }

    pub fn take_visibility_action(&mut self) -> Option<visibility::Change> {
        self.visibility.take_action().or_else(|| self.build.pending_visibility.take())
    }

    pub fn warm_build_list(&mut self, ui: &mut Ui, store: &Store) { self.build.warm_scroll_frame(ui, store); }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use app_core::fixtures;
    use pxui::testing;
    use pxui::ui::Role;
    use pxui::{doc, Event};

    #[test]
    fn cmd2_shows_build_list() {
        const META: u32 = 0x11_0000 + 12;
        let store = fixtures::store();
        let mut shell = Shell::new(Route::Agents);
        let mut build = |ui: &mut pxui::Ui| { let _ = shell.frame(ui, &store); };
        let mut ui = doc::frames(1, &mut build);
        let events = [
            Event::key(Event::KEY_PRESSED, META),
            Event::key(Event::KEY_PRESSED, '2' as u32),
            Event::key(Event::KEY_RELEASED, '2' as u32),
            Event::key(Event::KEY_RELEASED, META),
        ];
        testing::frame(&mut ui, &events, &mut build);
        assert!(matches!(shell.route, Route::Sessions { .. }));
        assert!(testing::find(&ui, Role::Label, "Build list").is_some());
    }

    #[test]
    fn opening_build_row_renders_the_session_in_the_shell() {
        let store = fixtures::store_with_session_rows(3);
        let row = &store.sessions[0];
        let mut shell = Shell::new(Route::Sessions { filters: SessionQuery::default() });
        let mut build = |ui: &mut Ui| {
            shell.frame_with_session(ui, &store, Some(&mut |ui| {
                ui.label("Live conversation", pxui::Label::TITLE);
            }));
        };
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        ui.set_a11y(true);
        let mut frame = |ui: &mut Ui, events: &[Event]| {
            let input = pxui::FrameIn::new(1200.0, 800.0).events(events);
            ui.frame(&input, &mut build).unwrap();
        };
        for _ in 0..3 {
            frame(&mut ui, &[]);
        }
        let target = testing::find(&ui, Role::Button, &row.name).expect("session row");
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            frame(&mut ui, &[Event {
                kind,
                x: (target.x + target.w / 2.0) as f64,
                y: (target.y + target.h / 2.0) as f64,
                ..Event::default()
            }]);
        }
        frame(&mut ui, &[]);
        assert!(matches!(shell.route, Route::Session { machine, id, .. } if machine == row.node_id && id == row.id));
        assert!(testing::find(&ui, Role::Label, "Live conversation").is_some());
    }

    #[test]
    fn failure_hud_shows_retry_and_trace() {
        let store = fixtures::store();
        let mut shell = Shell::new(Route::Sessions { filters: SessionQuery::default() });
        let trace = String::from("t-fail-1");
        shell.alerts.hud_error("Save failed", trace, 1);
        let mut build = |ui: &mut pxui::Ui| { let _ = shell.frame(ui, &store); };
        let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
        ui.set_a11y(true);
        ui.frame(&pxui::FrameIn::new(1200.0, 800.0), &mut build).unwrap();
        assert!(testing::find(&ui, Role::Label, "t-fail-1").is_some());
        assert!(testing::find(&ui, Role::StatusBar, "Failed. Retry").is_some());
    }
}
