mod alerts;
mod build_list;
mod new_session;
mod project;

use app_core::store::Store;
use pxui::ui::Segment;
use pxui::{KeyCode, Mods, Ui};

use crate::route::{Route, SessionQuery};
use crate::terminal::TerminalPane;
use alerts::Alerts;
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
    pub project: ProjectPage,
    pub alerts: Alerts,
    pub terminal: TerminalPane,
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
            project: ProjectPage::fixture(),
            alerts: Alerts::default(),
            terminal: TerminalPane::default(),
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
            _ => self.list,
        };
    }

    pub fn shortcuts(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        if ui.key_pressed(KeyCode::Char('1'), Mods::META) {
            self.list = ListSwitch::Agents;
            self.route = Route::Agents;
            dirty = true;
        }
        if ui.key_pressed(KeyCode::Char('2'), Mods::META) {
            self.list = ListSwitch::Build;
            self.route = Route::Sessions { filters: SessionQuery::default() };
            dirty = true;
        }
        if ui.key_pressed(KeyCode::Char('3'), Mods::META) {
            self.route = Route::System { query: Default::default(), anchor: Some(Box::from("usage")) };
            dirty = true;
        }
        dirty
    }

    pub fn frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.build.apply_pending();
        let mut dirty = self.shortcuts(ui);
        use pxui::ui::{Node, Size};
        ui.row(Node::row().w(Size::Grow).h(Size::Grow), |ui| {
            ui.column(Node::column().w(Size::Px(288.0)), |ui| {
                dirty |= self.list_column(ui, store);
            });
            ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
                dirty |= self.main_view(ui, store);
            });
        });
        if let Some(session) = self.build.pending_open.take().and_then(|index| store.sessions.get(index)) {
            self.navigate(Route::Session {
                machine: session.node_id.clone(),
                id: session.id.clone(),
                filters: self.build.query.clone(),
            });
            dirty = true;
        }
        dirty |= self.alerts.draw(ui);
        dirty |= self.new_sheet.draw(ui, store);
        dirty
    }

    fn list_column(&mut self, ui: &mut Ui, _store: &Store) -> bool {
        let mut dirty = false;
        let selected = Some(match self.list { ListSwitch::Agents => 0, ListSwitch::Build => 1 });
        let pick = ui.segmented("list-switch", &[Segment::new("Agents"), Segment::new("Build")], selected, &pxui::Segmented::DEFAULT.name("Agents and Build"));
        if pick.chosen == Some(0) && selected != Some(0) { self.list = ListSwitch::Agents; self.route = Route::Agents; dirty = true; }
        if pick.chosen == Some(1) && selected != Some(1) { self.list = ListSwitch::Build; self.route = Route::Sessions { filters: SessionQuery::default() }; dirty = true; }
        if ui.button("nav-crew", "Crew", &pxui::Button::DEFAULT).clicked { self.route = Route::Crew; dirty = true; }
        if ui.button("nav-system", "System", &pxui::Button::DEFAULT).clicked { self.route = Route::System { query: Default::default(), anchor: Some(Box::from("usage")) }; dirty = true; }
        dirty
    }

    fn main_view(&mut self, ui: &mut Ui, store: &Store) -> bool {
        match &self.route {
            Route::Sessions { .. } => self.build.draw(ui, store),
            Route::Session { machine, id, .. } => {
                let full = store.sessions.iter().any(|session| {
                    session.id == *id && session.node_id == *machine && session.transport.as_ref() != "acp"
                });
                ui.label(if full { "Terminal" } else { id.as_ref() }, pxui::Label::TITLE);
                self.terminal.draw(ui, full)
            }
            Route::Project { .. } => self.project.draw(ui),
            Route::System { anchor, .. } => { ui.label(anchor.as_deref().unwrap_or("usage"), pxui::Label::TITLE); false }
            Route::Agents | Route::Crew | Route::CrewEdit { .. } | Route::NewThread { .. } | Route::Thread { .. } => { ui.label("Agents", pxui::Label::TITLE); false }
            Route::Machine { id } => { ui.label(id.as_ref(), pxui::Label::TITLE); false }
            Route::Login { .. } => { ui.label("Sign in", pxui::Label::TITLE); false }
        }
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
    fn failure_hud_shows_retry_and_trace() {
        let store = fixtures::store();
        let mut shell = Shell::new(Route::Sessions { filters: SessionQuery::default() });
        shell.alerts.hud_error("Save failed", "t-fail-1", 1);
        let mut build = |ui: &mut pxui::Ui| { let _ = shell.frame(ui, &store); };
        let ui = doc::frames(1, &mut build);
        assert!(testing::find(&ui, Role::Label, "t-fail-1").is_some());
        assert!(testing::find(&ui, Role::StatusBar, "Failed. Retry").is_some());
    }
}
