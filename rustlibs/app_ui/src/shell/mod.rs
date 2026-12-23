mod alerts;
pub(crate) mod build_list;
mod history;
mod new_menu;
pub mod new_session;
mod palette;
pub mod project;
mod row_menu;
pub mod session_head;
pub mod session_tools;
pub mod visibility;

pub use alerts::{copy_trace, Alerts, Retry as HudRetry};
pub use build_list::session_label;

use app_core::text::Text;
use app_core::store::{SessionRow, Store};
use pxui::ui::{Align, Node, Size};
use pxui::{KeyCode, Mods, Ui};

#[cfg(any(test, feature = "fixtures"))]
use crate::chat::{Action, ChatView};
use crate::crew::Crew;
use crate::kit::{self, CTL, HERO, LIST_PAD, LIST_W, S};
use crate::route::{Route, SessionQuery};
use crate::system::System;
use crate::terminal::TerminalPane;
use build_list::BuildList;
use new_session::NewSheet;
use project::ProjectPage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListSwitch {
    Agents,
    Build,
}

/// What the host draws of the open chat: the shell places each.
pub enum ChatPart<'a> {
    /// The transcript, with the sign-in its agent may need, and everything under it.
    Chat(&'a mut crate::settings::Settings),
    /// The changes review, over the chat, its header and its terminal.
    Review,
    /// The changed files in the details panel.
    Changes,
    /// A Crew thread's log and composer under its head, or the new thread's page.
    Thread(&'a mut Crew, &'a mut crate::settings::Panes),
}

pub struct Shell {
    pub route: Route,
    pub list: ListSwitch,
    pub build: BuildList,
    pub new_sheet: NewSheet,
    pub session_tools: session_tools::SessionTools,
    pub head: session_head::ChatHead,
    pub visibility: visibility::Visibility,
    pub project: ProjectPage,
    pub alerts: Alerts,
    pub terminal: TerminalPane,
    pub system: System,
    pub crew: Crew,
    #[cfg(any(test, feature = "fixtures"))]
    pub chat: Option<ChatView>,
    #[cfg(any(test, feature = "fixtures"))]
    chat_drawn: bool,
    #[cfg(any(test, feature = "fixtures"))]
    chat_action: Option<Action>,
    palette: palette::Palette,
    row_menu: row_menu::RowMenu,
    new_menu: Option<new_menu::NewMenu>,
    go_at: Option<f64>,
    compact_requested: bool,
    find_grab: bool,
    find_focused: bool,
    /// What the column shows: System, else Agents or Build.
    column: (bool, bool),
    /// The chat last on screen, which Build comes back to.
    pub last_chat: Option<(Box<str>, Box<str>)>,
}

fn closable(row: &SessionRow) -> bool { row.reachable && row.closed_at.is_none() && row.archived_at.is_none() }

/// The page a route shows, whatever is chosen on it.
fn page_of(route: &Route) -> u64 {
    pxui::hash_of(&match route {
        Route::Sessions { filters } => (1, "", if filters.new { "new" } else { "" }),
        Route::Session { filters, .. } if filters.new => (1, "", "new"),
        Route::Session { machine, id, .. } => (2, &**machine, &**id),
        Route::Project { machine, folder, .. } => (3, &**machine, &**folder),
        Route::Thread { id, .. } => (4, "", &**id),
        Route::NewThread { .. } => (5, "", ""),
        Route::Agents => (6, "", ""),
        Route::Crew { .. } => (7, "", ""),
        Route::CrewAgent { id, .. } => (8, "", &**id),
        Route::CrewEdit { id } => (9, "", &**id),
        Route::Machine { id } => (10, "", &**id),
        Route::System { .. } => (11, "", ""),
        Route::Login { .. } => (12, "", ""),
    })
}

/// One of the two big words that switch the list.
fn view_word(ui: &mut Ui, key: &'static str, text: &str, current: bool) -> bool {
    let press = kit::press(ui, key, text, kit::FIT, &pxui::Pressable::DEFAULT.selected(current), |ui, state| {
        if current { return kit::chosen_word(ui, text, *HERO); }
        ui.label(text, HERO.weight(600).color(if state.hovered { kit::TEXT } else { kit::TEXT2 }));
    });
    press.clicked
}

/// A word in the column's footer, underlined on its own page.
fn foot_word(ui: &mut Ui, key: &'static str, text: &str, current: bool) -> bool {
    let press = kit::press(ui, key, text, kit::FIT.h_px(*CTL).align(Align::Center).padding(pxui::geom::Edges::ZERO.b(2.0)), &pxui::Pressable::DEFAULT.look(&kit::WASH).selected(current), |ui, _| {
        ui.label(text, kit::BODY.weight(700));
    });
    if current {
        ui.canvas_over(&press.handle, |paint, rect| paint.fill(pxui::geom::Rect::new(rect.x, rect.y + rect.h - 2.0, rect.w, 2.0), pxui::Fill::new(kit::ink(kit::TEXT))));
    }
    press.clicked
}

impl Shell {
    pub fn new(route: Route) -> Self {
        let list = match route {
            Route::Sessions { .. } | Route::Session { .. } | Route::Project { .. } => {
                ListSwitch::Build
            }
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
            head: Default::default(),
            visibility: visibility::Visibility::default(),
            project: ProjectPage::fixture(),
            alerts: Alerts::default(),
            terminal: TerminalPane::default(),
            system: System::default(),
            crew: Crew::default(),
            #[cfg(any(test, feature = "fixtures"))]
            chat: None,
            #[cfg(any(test, feature = "fixtures"))]
            chat_drawn: false,
            #[cfg(any(test, feature = "fixtures"))]
            chat_action: None,
            palette: palette::Palette::default(),
            row_menu: row_menu::RowMenu::default(),
            new_menu: None,
            go_at: None,
            compact_requested: false,
            find_grab: false,
            find_focused: false,
            column: (false, false),
            last_chat: None,
        };
        shell.sync_route_bits();
        shell
    }

    /// Closes this chat and, when it is one of the rows picked, all of them; reopens a closed one.
    fn close(&mut self, store: &Store, row: &SessionRow) {
        let picked = self.build.picked(store);
        let rows = if picked.iter().any(|other| other.id == row.id && other.node_id == row.node_id) { picked } else { vec![row] };
        let changes = self.row_menu.close(store, &rows);
        if !changes.is_empty() {
            self.build.unpick();
            self.visibility.queue(changes);
        }
    }

    pub fn navigate(&mut self, route: Route) {
        self.go_at = None;
        self.new_menu = None;
        if matches!(route, Route::NewThread { .. }) && self.route != route {
            self.crew.reset_new_thread();
        }
        match (&self.route, &route) {
            (
                Route::Session { machine, id, .. },
                Route::Session {
                    machine: next_machine,
                    id: next_id,
                    ..
                },
            ) if machine == next_machine && id == next_id => {}
            _ => self.terminal = TerminalPane::default(),
        }
        #[cfg(any(test, feature = "fixtures"))]
        {
            self.chat_drawn = false;
            self.chat_action = None;
        }
        if !matches!((&self.route, &route), (Route::Thread { id, .. }, Route::Thread { id: next, .. }) if id == next) { self.crew.left_thread(); }
        self.route = route;
        self.palette.invalidate();
        self.sync_route_bits();
    }

    fn sync_route_bits(&mut self) {
        if let Route::Session { machine, id, .. } = &self.route { self.last_chat = Some((machine.clone(), id.clone())); }
        self.build.sync_route(&self.route);
        self.new_sheet.sync(&self.route);
        self.project.sync(&self.route);
        let column = |route: &Route, list| (matches!(route, Route::System { .. } | Route::Machine { .. }), list == ListSwitch::Agents);
        let before = self.column;
        self.list = match self.route {
            Route::Sessions { .. } | Route::Session { .. } | Route::Project { .. } => {
                ListSwitch::Build
            }
            Route::System { .. } | Route::Machine { .. } => ListSwitch::Build,
            Route::Agents
            | Route::Crew { .. }
            | Route::CrewAgent { .. } | Route::CrewEdit { .. }
            | Route::NewThread { .. }
            | Route::Thread { .. } => ListSwitch::Agents,
            _ => self.list,
        };
        self.column = column(&self.route, self.list);
        // What the column shows arrives when it changes.
        if self.column != before { self.build.arrive(); self.crew.shown += 1; }
        if matches!(self.route, Route::Sessions { .. }) { self.build.keep_place(); }
    }

    /// How many chats need the person, for the app's badge.
    pub fn needs_you(store: &Store) -> usize { store.sessions.iter().filter(|row| palette::needs_you(row)).count() }

    pub fn shortcuts(&mut self, ui: &mut Ui) -> bool {
        let pressed = |number| {
            let key = KeyCode::Char(number);
            !ui.key_pressed(key, Mods::SHIFT)
                && (ui.key_pressed(key, Mods::META)
                    || (!self.terminal.open()
                        && ui.key_pressed(key, Mods::CTRL)
                        && !ui.key_pressed(key, Mods::CTRL.with(Mods::ALT))))
        };
        ['1', '2', '3'].into_iter()
            .find(|&number| (number != '1' || self.crew.has_agents()) && pressed(number))
            .is_some_and(|number| self.switch_view(number))
    }

    fn switch_view(&mut self, number: char) -> bool {
        let route = match number {
            '1' if self.crew.has_agents() => Route::Agents,
            '2' => Route::Sessions { filters: SessionQuery::default() },
            '3' => Route::System { query: Default::default(), anchor: Some("usage".into()) },
            _ => return false,
        };
        self.navigate(route);
        true
    }

    pub fn finish_view_shortcut(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let terminal = matches!(&self.route, Route::Session { machine, id, .. }
            if store.session(machine, id).is_some_and(|row| row.transport.as_ref() != "acp"));
        if ui.text_input_focused() || terminal || self.terminal.open() || self.palette.open
            || self.alerts.confirm.open || matches!(self.route, Route::Login { .. })
        {
            self.go_at = None;
            return false;
        }
        let now = ui.now();
        let keys = ['g', '1', '2', '3'];
        let plain = keys.map(|key| ui.key_pressed(KeyCode::Char(key), Mods::NONE));
        let Ok(input) = ui.routed_input(None) else { return false; };
        let mut number = None;
        for event in input.events() {
            if event.kind == pxui::Event::FOCUS_LOST {
                self.go_at = None;
            }
            if event.kind != pxui::Event::KEY_PRESSED {
                continue;
            }
            let prefix = self.go_at.take().is_some_and(|start| now - start < 1.5);
            if let Some(key) = keys.into_iter().zip(plain)
                .find_map(|(key, plain)| (plain && u32::from(key) == event.code).then_some(key))
            {
                if key == 'g' {
                    self.go_at = Some(now);
                } else if prefix {
                    number = Some(key);
                }
            }
        }
        number.is_some_and(|key| self.switch_view(key))
    }

    pub fn frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.frame_with_session(ui, store, None)
    }

    pub(crate) fn frame_with_session(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        mut session: Option<&mut dyn FnMut(&mut Ui, &Route, ChatPart<'_>)>,
    ) -> bool {
        crate::kit::fit(ui);
        #[cfg(any(test, feature = "fixtures"))]
        {
            self.chat_drawn = false;
            self.chat_action = None;
        }
        let (mut dirty, local) = self.row_menu.draw(ui, store, &self.route, self.visibility.pending());
        if self.alerts.take_session_retry() { self.row_menu.retry(); }
        if let Some(local) = local {
            match local {
                row_menu::Local::Rename(node, id) => if let Some(row) = store.session(&node, &id) { self.build.begin_rename(row); },
                row_menu::Local::Route(route) => self.navigate(route),
                row_menu::Local::Reconnect(route) => {
                    if !matches!((&self.route, &route), (Route::Session { machine, id, .. }, Route::Session { machine: node, id: session, .. }) if machine == node && id == session) {
                        self.navigate(route);
                    }
                    self.terminal.request_reconnect();
                }
                row_menu::Local::Close(node, id) => if let Some(row) = store.session(&node, &id) { self.close(store, row); },
                row_menu::Local::Visibility(changes) => {
                    self.build.unpick();
                    self.visibility.queue(changes);
                }
            }
        }
        dirty |= self.palette_frame(ui, store);
        if !self.palette.open {
            dirty |= self.shortcuts(ui);
            if ui.key_pressed(KeyCode::Char('j'), palette::COMMAND.with(Mods::SHIFT)) {
                if let Some(row) = palette::next_needs_you(&self.route, store) {
                    self.navigate(palette::session_route(row));
                    dirty = true;
                }
            }
            // Backspace stays the text's own key while one is being edited.
            let close = ui.key_pressed(KeyCode::Delete, palette::COMMAND) || (!ui.text_input_focused() && ui.key_pressed(KeyCode::Backspace, palette::COMMAND));
            let row = self.build.picked(store).first().copied().or_else(|| match &self.route {
                Route::Session { machine, id, .. } => store.session(machine, id),
                _ => None,
            });
            if let Some(row) = row.filter(|row| close && closable(row)) {
                self.close(store, row);
                dirty = true;
            }
        }
        if self.crew.denied()
            && matches!(
                self.route,
                Route::Agents
                    | Route::Crew { .. }
                    | Route::CrewAgent { .. } | Route::CrewEdit { .. }
                    | Route::NewThread { .. }
                    | Route::Thread { .. }
            )
        {
            self.navigate(Route::Sessions {
                filters: SessionQuery::default(),
            });
            dirty = true;
        }
        crate::motion::page(ui, page_of(&self.route));
        let content = ui.content_rect();
        if !kit::phone() && self.route == Route::Agents && self.crew.available() {
            let route = self.crew.threads.iter()
                .max_by_key(|thread| (thread.needs_you, thread.updated_at.as_ref()))
                .map_or(Route::NewThread { with: None }, |thread| Route::Thread {
                    id: thread.id.clone(), context: None,
                });
            self.navigate(route);
            dirty = true;
        }
        let mut pane = |shell: &mut Self, ui: &mut Ui| {
            let mut dirty = shell.alerts.draw(ui);
            dirty |= shell.new_sheet.draw_progress(ui, &shell.route);
            dirty | shell.main_view(ui, store, &mut session)
        };
        if kit::phone() {
            let view = ui.view_size();
            let [safe_top, safe_right, safe_bottom, safe_left] = ui.environment().safe_area;
            let padding = pxui::geom::Edges::new(
                content.x.max(safe_left),
                content.y.max(safe_top),
                (view.width - content.x - content.w).max(safe_right),
                (view.height - content.y - content.h).max(safe_bottom),
            );
            let page = ui.node("compact-page", Node::column().w(Size::Grow).h(Size::Grow).padding(padding));
            if !matches!(self.route, Route::Agents | Route::Sessions { .. } | Route::System { .. } | Route::Login { .. })
                && !self.alerts.confirm.open
                && !self.new_sheet.open
                && ui.gesture(&page, &pxui::GestureOpts::DEFAULT.edge_back()).back_committed
            {
                dirty |= self.compact_back();
            }
            let over = self.new_sheet.open || !matches!(self.route, Route::Agents | Route::Sessions { .. } | Route::System { .. } | Route::Login { .. });
            ui.within(&page, &mut |ui| crate::motion::pushed(ui, over, |ui| {
                match self.route {
                    _ if self.new_sheet.open => dirty |= self.back_word(ui),
                    Route::Agents | Route::Sessions { .. } => {
                        dirty |= self.list_column(ui, store);
                        dirty |= self.alerts.draw(ui) | self.new_sheet.draw_progress(ui, &self.route);
                        return;
                    }
                    // System keeps the Agents / Build switch instead of a back word.
                    Route::System { .. } | Route::Machine { .. } => dirty |= self.column_head(ui, store, false),
                    // These carry their own way back.
                    Route::Session { .. } | Route::Thread { .. } | Route::CrewAgent { .. } | Route::CrewEdit { .. } | Route::Login { .. } => {}
                    _ => dirty |= self.back_word(ui),
                }
                dirty |= self.alerts.draw_connection(ui) | self.alerts.draw_activity(ui) | self.visibility.draw(ui, store);
                ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| dirty |= pane(self, ui));
            }));
        } else {
            // Both columns run up behind a Mac's title bar; what they hold starts under its buttons.
            let bar = ui.environment().safe_area[0];
            let under = |top: f32| pxui::geom::Edges::ZERO.t(top.max(0.0));
            ui.row(Node::row().w(Size::Grow).h(Size::Grow), |ui| {
                ui.column(Node::column().w_px(LIST_W).h(Size::Grow).padding(under(bar - S[2])), |ui| dirty |= self.list_column(ui, store));
                ui.column(Node::column().w(Size::Grow).h(Size::Grow).padding(under(bar)), |ui| dirty |= pane(self, ui));
            });
        }
        if let Some(session) = self
            .build
            .pending_open
            .take()
            .and_then(|index| store.session_at(index))
        {
            self.navigate(Route::Session {
                machine: session.node_id.clone(),
                id: session.id.clone(),
                filters: self.build.query.clone(),
            });
            dirty = true;
        }
        match self.build.place.take() {
            Some(build_list::Place::NewChat { node, folder }) => {
                self.navigate(Route::Sessions { filters: SessionQuery { new: true, ..self.build.query.clone() } });
                self.new_sheet.place(&node, folder);
                dirty = true;
            }
            Some(build_list::Place::Settings { node, folder }) => {
                self.navigate(Route::Project { machine: node, folder, install: false, find: None });
                dirty = true;
            }
            None => {}
        }
        if self.build.query_changed() {
            let filters = match &mut self.route {
                Route::Sessions { filters } | Route::Session { filters, .. } => Some(filters),
                _ => None,
            };
            if let Some(filters) = filters {
                *filters = SessionQuery { new: filters.new, sub: filters.sub.take(), review: filters.review, file: filters.file.take(), ..self.build.query.clone() };
            }
        }
        if let Some((index, at)) = self.build.pending_menu.take() {
            if let Some(row) = store.session_at(index) {
                self.row_menu.open(row, at);
                dirty = true;
            }
        }
        if let Some((node, id, name)) = self.build.renamed.take() {
            if let Some(row) = store.session(&node, &id) {
                self.row_menu.submit(row, app_core::readers::session_actions::SessionChange::Rename(name));
                dirty = true;
            }
        }
        self.system.machines.schedule(ui);
        self.system.settings.collect_pane_action();
        if self.new_sheet.take_dismissed() {
            if let Route::Sessions { filters } | Route::Session { filters, .. } = &mut self.route {
                filters.new = false;
            }
            self.new_sheet.sync(&self.route);
        }
        kit::leaving_menu(ui);
        dirty
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub fn finish_frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        const SEND_FAILURE: i64 = 20;
        let Some(chat) = self.chat.as_mut().filter(|_| self.chat_drawn) else {
            return false;
        };
        let mut dirty = chat.finish_frame(ui, store);
        let action = self.chat_action.take();
        let next = action.and_then(|action| chat.action_route(action, &self.route, store));
        if let Some(action) = action.filter(|action| {
            !matches!(
                action,
                Action::OpenSubagent(_)
                    | Action::OpenSession(_)
                    | Action::Parent
                    | Action::Review(_)
            )
        }) {
            chat.apply(action, store);
            dirty = true;
        }
        if chat.send_failed() && self.alerts.hud.is_none() {
            self.alerts
                .hud_error("Couldn't send a message", "", SEND_FAILURE);
            dirty = true;
        } else if !chat.send_failed()
            && self
                .alerts
                .hud
                .as_ref()
                .is_some_and(|hud| hud.id == SEND_FAILURE)
        {
            self.alerts.hud = None;
            dirty = true;
        }
        if let Some(route) = next {
            self.navigate(route);
            dirty = true;
        }
        dirty
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub fn attach_files(&mut self, paths: &[String]) -> bool {
        if let Some(chat) = self.chat.as_mut().filter(|_| self.chat_drawn) {
            chat.attach_files(paths);
            return true;
        }
        false
    }

    fn compact_back(&mut self) -> bool {
        let parent = match &self.route {
            Route::Session { machine, id, filters } if filters.sub.is_some() => Route::Session {
                machine: machine.clone(),
                id: id.clone(),
                filters: SessionQuery { sub: None, ..filters.clone() },
            },
            Route::Session { .. } | Route::Project { .. } => Route::Sessions { filters: self.build.query.clone() },
            Route::Thread { .. } | Route::NewThread { .. } | Route::Crew { .. } => Route::Agents,
            Route::CrewAgent { .. } | Route::CrewEdit { .. } => Route::Crew { saved: None },
            Route::Machine { .. } => Route::System { query: Default::default(), anchor: Some("machines".into()) },
            _ => return false,
        };
        self.navigate(parent);
        true
    }

    /// The left column, a phone's whole first page: the view words, the list, then where else there is to go.
    fn list_column(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let agents = self.list == ListSwitch::Agents && self.crew.has_agents();
        let system = matches!(self.route, Route::System { .. } | Route::Machine { .. });
        let mut dirty = self.alerts.draw_connection(ui) | self.column_head(ui, store, !system);
        ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
            if system {
                if let Some(route) = self.system.draw_nav(ui, &self.route) {
                    self.navigate(route);
                    dirty = true;
                }
            } else if !agents {
                self.build.set_menu(self.row_menu.row_opened());
                dirty |= self.build.draw(ui, store, &self.crew);
            } else if let Some(route) = self.crew.draw_threads(ui, store, &self.route) {
                self.navigate(route);
                dirty = true;
            }
        });
        dirty |= self.alerts.draw_activity(ui) | self.visibility.draw(ui, store);
        let y = if kit::phone() { S[1] } else { S[2] };
        // The rule over it takes a point of its own.
        let foot_pad = pxui::geom::Edges::xy(*LIST_PAD, y).t(y + 1.0);
        let foot = ui.row(Node::row().w(Size::Grow).padding(foot_pad).gap(S[5]).align(Align::Center), |ui| {
            let crew = matches!(self.route, Route::Crew { .. } | Route::CrewAgent { .. } | Route::CrewEdit { .. });
            if self.crew.available() && foot_word(ui, "nav-crew", "Crew", crew) {
                self.navigate(Route::Crew { saved: None });
                dirty = true;
            }
            if foot_word(ui, "nav-system", "System", system) {
                self.navigate(Route::System { query: Default::default(), anchor: Some("usage".into()) });
                dirty = true;
            }
        });
        kit::rule(ui, &foot, true);
        dirty
    }

    /// The column's first line: Agents and Build, or Build alone without agents, then what the list offers. Neither view is current in
    /// System.
    fn column_head(&mut self, ui: &mut Ui, store: &Store, list: bool) -> bool {
        let mut go = None;
        let mut dirty = false;
        let phone = kit::phone();
        let crew = self.crew.has_agents();
        let system = matches!(self.route, Route::System { .. } | Route::Machine { .. });
        let agents = self.list == ListSwitch::Agents && crew;
        let find = if agents { &self.crew.find } else { &self.build.query.find }.as_deref().map(Text::from);
        let mut next = None;
        ui.column(Node::column().w(Size::Grow).pad_x(*LIST_PAD).padding(pxui::geom::Edges::new(*LIST_PAD, if phone { S[2] } else { S[6] }, *LIST_PAD, S[2])), |ui| {
            ui.row(Node::row().w(Size::Grow).h_px(if find.is_some() && list && !phone { 32.0 } else if list { f32::max(40.0, *CTL) } else { 40.0 }).gap(S[4]).align(Align::Center), |ui| {
                ui.row(Node::row().w(Size::Grow).gap(S[4]).align(Align::Center), |ui| {
                    if crew && view_word(ui, "view-agents", "Agents", agents && !system) { go = Some(Route::Agents); }
                    if !crew && !system {
                        ui.label("Build", HERO.role(pxui::Role::Heading));
                    } else if view_word(ui, "view-build", "Build", !agents && !system) {
                        go = Some(Route::Sessions { filters: self.build.query.clone() });
                    }
                });
                if !list { return; }
                let new = kit::quiet(ui, "new", "New");
                if !agents && build_list::context(ui, &new) {
                    self.new_menu = Some(new_menu::NewMenu::new(build_list::press_point(ui, &new.handle), store));
                    dirty = true;
                } else if new.clicked {
                    go = Some(if agents { Route::NewThread { with: None } } else { Route::Sessions { filters: SessionQuery { new: true, ..self.build.query.clone() } } });
                }
                if find.is_none() && kit::quiet(ui, "find", "Find").clicked { next = Some(Some(Box::default())); }
            });
            if !list { return; }
            if ui.key_pressed(KeyCode::Char('f'), palette::COMMAND) { next = Some(Some(find.as_deref().map(|find| find.as_str()).unwrap_or_default().into())); }
            let Some(text) = &find else { return };
            let (name, placeholder) = if agents { ("Find a thread", "Title, agent, words") } else { ("Find a chat", "Name, project, machine") };
            let field = kit::field(ui, "find-text", text, &kit::Field { name, placeholder, underlined: true, grab: self.find_grab, ..Default::default() });
            let left = self.find_focused && !field.focused && text.is_empty();
            self.find_grab = false;
            self.find_focused = field.focused;
            if let Some(text) = field.changed { next = Some(Some(text.into())); }
            if field.focused && ui.key_pressed(KeyCode::Escape, Mods::NONE) || left { next = Some(None); }
        });
        if let Some(choice) = self.new_menu.as_ref().and_then(|menu| menu.draw(ui)) {
            let menu = self.new_menu.take().expect("an open menu");
            if let Some((launch, place)) = choice.and_then(|index| menu.choose(index)) {
                go = Some(Route::Sessions { filters: SessionQuery { new: true, ..self.build.query.clone() } });
                self.new_sheet.launch(launch, place);
            }
            dirty = true;
        }
        if let Some(next) = next {
            self.find_grab = next.is_some() && !self.find_focused;
            if agents { self.crew.set_find(next); } else { self.build.set_find(next); }
            dirty = true;
        }
        if let Some(route) = go {
            self.navigate(route);
            dirty = true;
        }
        dirty
    }

    /// A phone's way back from a page without its own head.
    fn back_word(&mut self, ui: &mut Ui) -> bool {
        let text = if self.list == ListSwitch::Agents && self.crew.has_agents() { "‹ Agents" } else { "‹ Build" };
        let mut back = false;
        ui.row(Node::row().w(Size::Grow).pad_x(*kit::MARGIN), |ui| back = kit::text_button(ui, "back", text, kit::BODY.weight(700), kit::TEXT, *CTL, true).clicked);
        if back && self.new_sheet.open { self.new_sheet.dismiss(); return true; }
        back && self.compact_back()
    }

    fn main_view(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        chat: &mut Option<&mut dyn FnMut(&mut Ui, &Route, ChatPart<'_>)>,
    ) -> bool {
        if self.new_sheet.open {
            let dirty = self.new_sheet.draw(ui, store, &self.crew);
            if std::mem::take(&mut self.new_sheet.new_agent) { self.navigate(Route::CrewEdit { id: "new".into() }); }
            return dirty;
        }
        match &self.route {
            // The chat last opened, else one that waits for the person, else the latest; a phone stays on the list.
            Route::Sessions { .. } if kit::phone() => false,
            Route::Sessions { filters } => {
                if filters.new { return false; }
                let open = || store.sessions.iter().filter(|row| {
                    filters.on.as_ref().is_none_or(|node| *node == row.node_id) && row.closed_at.is_none() && row.archived_at.is_none()
                });
                let last = open().find(|row| self.last_chat.as_ref().is_some_and(|(node, id)| *node == row.node_id && *id == row.id));
                let Some(row) = last
                    .or_else(|| open().filter(|row| palette::needs_you(row)).min_by_key(|row| build_list::machine_rank(store, row)))
                    .or_else(|| open().filter(|row| row.parent_id.is_empty()).max_by_key(|row| (row.reachable, build_list::last_activity(row))))
                else { return false };
                self.navigate(Route::Session { machine: row.node_id.clone(), id: row.id.clone(), filters: filters.clone() });
                true
            }
            Route::Session {
                machine,
                id,
                ..
            } => {
                let row = store.session(machine, id);
                if row.is_some_and(|row| row.transport.as_ref() != "acp") {
                    let row = row.expect("a terminal session has a row");
                    let place = session_head::place(store, row);
                    let back = kit::phone() && self.back_word(ui);
                    let (dirty, asked) = self.terminal.draw_session(ui, &session_head::session_label(row), &place, row.archived_at.is_none() && row.reachable);
                    match asked {
                        Some(crate::terminal::Asked::Rename) => self.build.begin_rename(row),
                        Some(crate::terminal::Asked::Settings) => self.navigate(Route::System { query: Default::default(), anchor: Some("settings".into()) }),
                        None => {}
                    }
                    return back | dirty | asked.is_some();
                }
                let review = matches!(&self.route, Route::Session { filters, .. } if filters.review);
                let mut dirty = false;
                let details = self.head.details && row.is_some();
                // In a window up to 1040 px wide the details cover the chat instead of sharing its width.
                let window = ui.content_rect().w;
                let over = window <= 1040.0;
                ui.row(Node::row().w(Size::Grow).h(Size::Grow), |ui| {
                    ui.stack(Node::stack().w(Size::Grow).h(Size::Grow), |ui| {
                        let room = ui.content_rect().h;
                        ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
                            if !self.terminal.maximized() {
                                ui.id("chat", |ui| { ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
                                    if let Some(row) = row { dirty |= self.session_head(ui, store, row); }
                                    if let Some(draw) = chat.as_mut() {
                                        draw(ui, &self.route, ChatPart::Chat(&mut self.system.settings));
                                        return;
                                    }
                                    #[cfg(any(test, feature = "fixtures"))]
                                    if let Some(index) = row.and_then(|row| store.chats.iter().position(|chat| chat.session_id == row.id)) {
                                        if self.chat.is_none() {
                                            self.chat = ChatView::new(store);
                                        }
                                        if let Some(chat) = &mut self.chat {
                                            if let Route::Session { filters, .. } = &self.route { chat.sync_route(store, index, filters); }
                                            ui.id(index as u64, |ui| self.chat_action = chat.frame(ui, store));
                                            self.chat_drawn = true;
                                        }
                                        return;
                                    }
                                    if let (None, Route::Session { id, .. }) = (row, &self.route) { ui.label(id, *crate::kit::BODY); }
                                }); });
                            }
                            let host = crate::terminal::Host {
                                machine: match (row, &self.route) {
                                    (Some(row), _) => build_list::machine_name(store, row),
                                    (None, Route::Session { machine, .. }) => machine,
                                    _ => "",
                                },
                                directory: row.map_or("", |row| &row.directory),
                                worktree_of: row.and_then(|row| row.worktree_of.as_deref()),
                                offline: row.is_some_and(|row| !row.reachable),
                                no_network: store.offline(),
                            };
                            dirty |= self.terminal.draw_panel(ui, &host, room);
                        });
                        if review {
                            if let Some(draw) = chat.as_mut() { draw(ui, &self.route, ChatPart::Review); }
                        }
                        if details && over {
                            let (w, pane) = (LIST_W.min(window - 64.0), if kit::phone() { window } else { window - LIST_W });
                            dirty |= self.session_details(ui, Node::column().w_px(w).h_px(room).at(pane - w, 0.0), chat);
                        }
                    });
                    if details && !over { dirty |= self.session_details(ui, Node::column().w_px(LIST_W).h(Size::Grow), chat); }
                });
                dirty | self.session_tools.draw_dialog(ui)
            }
            Route::Project { .. } => {
                let dirty = self.project.draw(ui, store);
                let Some((machine, open)) = self.project.take_open() else { return dirty; };
                match open {
                    project::Open::Chat(route) => self.navigate(route),
                    project::Open::Folder(folder) => self.navigate(Route::Project { machine, folder, install: false, find: None }),
                    project::Open::NewChat(folder) => {
                        self.navigate(Route::Sessions { filters: SessionQuery { new: true, ..self.build.query.clone() } });
                        self.new_sheet.place(&machine, folder);
                    }
                }
                true
            }
            Route::System { query, anchor } => {
                if let Some(route) = self.system.draw(ui, store, query, anchor.as_deref()) {
                    self.navigate(route);
                    true
                } else {
                    false
                }
            }
            Route::Agents
            | Route::Crew { .. }
            | Route::CrewAgent { .. } | Route::CrewEdit { .. }
            | Route::NewThread { .. }
            | Route::Thread { .. } => {
                if !self.crew.available() {
                    ui.label("Checking Crew access", pxui::Label::BODY);
                    return false;
                }
                if let Route::CrewAgent { id, oauth_login } = &self.route {
                    if self.system.settings.panes.draw_connection_return(ui, oauth_login.as_deref(), None) {
                        self.navigate(Route::CrewAgent { id: id.clone(), oauth_login: None });
                        return true;
                    }
                }
                let next = self.crew.draw(ui, store, &self.route, &mut self.system.settings.panes, chat.as_deref_mut());
                if let Some(route) = next {
                    self.navigate(route);
                    true
                } else {
                    false
                }
            }
            Route::Machine { id } => {
                if let Some(route) = self.system.draw_machine(ui, store, id) {
                    self.navigate(route);
                    true
                } else {
                    false
                }
            }
            Route::Login { .. } => {
                ui.label("Sign in", pxui::Label::TITLE);
                #[cfg(target_os = "ios")]
                ui.label("Secure gateway sign-in is unavailable in this build.", pxui::Label::BODY);
                false
            }
        }
    }

    pub fn take_session_action(
        &mut self,
    ) -> Option<app_core::readers::session_actions::SessionCommand> {
        self.row_menu.command.take()
    }

    pub fn begin_session_action(&mut self) { self.row_menu.begin(); }

    pub fn finish_session_action(
        &mut self,
        command: app_core::readers::session_actions::SessionCommand,
        result: Result<(), &app_core::client::Error>,
    ) {
        self.row_menu.finish(command, result);
    }

    pub fn reset_session_actions(&mut self) { self.row_menu = Default::default(); }

    pub fn take_visibility_action(&mut self) -> Option<visibility::Change> {
        self.visibility.take_action()
    }

    pub fn sessions_changed(&mut self) {
        self.build.invalidate();
        self.palette.invalidate();
    }

    pub fn open_palette(&mut self) {
        self.palette.open(false);
    }

    pub fn take_compact_context(&mut self) -> bool {
        std::mem::take(&mut self.compact_requested)
    }

    pub fn open_session_menu(&mut self, row: &app_core::store::SessionRow, at: pxui::Point) {
        self.row_menu.open(row, build_list::MenuAt::Point(at));
    }

    pub fn open_session_move(&mut self, row: &app_core::store::SessionRow) {
        self.row_menu.move_sheet(row);
    }

    pub fn take_session_move_preview(&mut self, store: &Store) -> Option<app_core::store::SessionRow> {
        self.row_menu.take_move_request(store)
    }

    pub fn receive_session_move_preview(&mut self, preview: app_core::readers::session_actions::MovePreview) {
        self.row_menu.receive_move(preview);
    }

    pub fn fork_session(&mut self, row: &app_core::store::SessionRow) -> bool {
        self.row_menu.submit(row, app_core::readers::session_actions::SessionChange::Fork)
    }

    /// The New chat sheet for the project of `row`.
    pub fn new_chat_like(&mut self, row: &app_core::store::SessionRow) {
        self.build.place = Some(build_list::Place::NewChat { node: row.node_id.clone(), folder: build_list::project_directory(row).into() });
    }

    /// Starts a chat whose agent did not start again; `trace` names a failed preparation.
    pub fn retry_start(&mut self, row: &app_core::store::SessionRow, trace: Option<Box<str>>) -> bool {
        self.row_menu.submit(row, app_core::readers::session_actions::SessionChange::Resume(trace))
    }

    pub fn warm_build_list(&mut self, ui: &mut Ui, store: &Store) {
        self.build.warm_scroll_frame(ui, store);
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use app_core::fixtures;
    use pxui::testing;
    use pxui::ui::Role;
    use crate::doc;
    use pxui::{Event, FrameIn};

    #[test]
    fn attention_wraps_and_palette_opens_a_waiting_chat() {
        let mut store = fixtures::store();
        store.sessions.truncate(3);
        for row in &mut store.sessions {
            row.running = true;
            row.reachable = true;
            row.conversation_state = "needs_you".into();
        }
        store.sessions[1].reachable = false;
        let mut shell = Shell::new(palette::session_route(&store.sessions[2]));
        let mut ui = doc::frames(1, &mut |ui| {
            shell.frame(ui, &store);
        });
        let modifier = 0x11_0000
            + if palette::COMMAND == Mods::META {
                12
            } else {
                10
            };
        let shift = 0x11_0000 + 9;
        testing::frame(
            &mut ui,
            &[
                Event::key(Event::KEY_PRESSED, modifier),
                Event::key(Event::KEY_PRESSED, shift),
                Event::key(Event::KEY_PRESSED, 'j' as u32),
                Event::key(Event::KEY_RELEASED, 'j' as u32),
                Event::key(Event::KEY_RELEASED, shift),
                Event::key(Event::KEY_RELEASED, modifier),
            ],
            &mut |ui| {
                shell.frame(ui, &store);
            },
        );
        assert_eq!(shell.route, palette::session_route(&store.sessions[0]));
        assert!(!shell.terminal.open());
        shell.open_palette();
        shell.prepare_palette(&store, false);
        let mut build = |ui: &mut Ui| {
            shell.frame(ui, &store);
        };
        testing::frame(&mut ui, &[], &mut build);
        assert!(testing::find(&ui, Role::Heading, "Needs you").is_some());
        assert!(testing::find(&ui, Role::ListItem, &store.sessions[1].name).is_none());
        testing::key(&mut ui, KeyCode::Enter, &mut build);
        assert!(!shell.palette.open);
        assert_eq!(shell.route, palette::session_route(&store.sessions[0]));
    }

    #[test]
    fn lifecycle_frame_confirms_stop_and_routes_move_to_the_selected_peer() {
        use app_core::readers::session_actions::{MoveDestination, MovePreview, SessionChange};
        let mut store = fixtures::store();
        store.sessions.truncate(1);
        let row = &mut store.sessions[0];
        row.directory = "/fixture/project".into();
        row.transport = "acp".into();
        row.running = true;
        store.gateways.push(app_core::store::Gateway { id: "destination".into(), name: "Destination".into(), online: true, ..Default::default() });
        let row = &store.sessions[0];
        let mut shell = Shell::new(palette::session_route(row));
        shell.open_session_menu(row, pxui::Point::new(30.0, 100.0));
        let frame = |ui: &mut Ui, shell: &mut Shell, events: &[Event]| {
            let time = ui.now() + 0.1;
            ui.frame(
                &pxui::FrameIn::new(960.0, 720.0).time(time).events(events),
                &mut |ui| {
                    shell.frame(ui, &store);
                },
            )
            .unwrap();
        };
        let click = |ui: &mut Ui, shell: &mut Shell, role, name| {
            let id = ui.a11y_nodes().iter().find(|row| row.is_role(role) && ui.a11y_name_of(row) == name)
                .unwrap_or_else(|| panic!("{name} missing")).id;
            ui.inject_a11y(&[pxui::A11yAction { id, action_code: 1, ..Default::default() }]);
            frame(ui, shell, &[]);
        };
        let mut ui = doc::frames(1, &mut |_| {});
        frame(&mut ui, &mut shell, &[]);
        frame(&mut ui, &mut shell, &[]);
        click(&mut ui, &mut shell, Role::MenuItem, "Stop agent…");
        assert!(shell.take_session_action().is_none());
        frame(&mut ui, &mut shell, &[]);
        click(&mut ui, &mut shell, Role::Button, "Stop Agent");
        assert_eq!(shell.take_session_action().unwrap().change, SessionChange::Stop);
        shell.open_session_move(row);
        assert_eq!(shell.take_session_move_preview(&store).unwrap().id, row.id);
        shell.receive_session_move_preview(MovePreview {
            node: row.node_id.clone(), session: row.id.clone(), branch: "topic · 2 commits · 1 changed file".into(),
            destinations: vec![
                MoveDestination { node: "here".into(), local: Some(app_core::store::Gateway { id: "here".into(), name: "This laptop".into(), online: true, ..Default::default() }), summary: "Has project".into(), needs_update: false },
                MoveDestination { node: "destination".into(), local: None, summary: "Clones project".into(), needs_update: false },
            ],
        });
        frame(&mut ui, &mut shell, &[]);
        assert!(testing::find(&ui, Role::Radio, "This laptop").is_some());
        assert!(testing::find(&ui, Role::Label, "Clones project").is_some());
        assert!(testing::find(&ui, Role::Label, "topic · 2 commits · 1 changed file").is_some());
        click(&mut ui, &mut shell, Role::Radio, "Destination");
        assert!(shell.take_session_action().is_none());
        click(&mut ui, &mut shell, Role::Button, "Stop and move");
        let command = shell.take_session_action().unwrap();
        assert_eq!(command.change, SessionChange::Move("destination".into()));
        assert_eq!(command.node, row.node_id);
    }

    #[test]
    fn build_rows_keep_their_title_metadata_and_menu_together() {
        use app_core::store::{Gateway, SessionRow};

        let mut store = Store::default();
        store.gateways.push(Gateway {
            id: "peer".into(),
            name: "Mac mini".into(),
            online: true,
            ..Default::default()
        });
        store.sessions = vec![
            SessionRow {
                id: "review".into(),
                node_id: "peer".into(),
                name: "Review the changes".into(),
                harness: "codex".into(),
                conversation_state: "needs_you".into(),
                transport: "acp".into(),
                running: true,
                reachable: true,
                ..Default::default()
            },
            SessionRow {
                id: "finish".into(),
                transport: "acp".into(),
                reachable: true,
                node_id: "peer".into(),
                name: "Finish the draft".into(),
                harness: "claude".into(),
                ..Default::default()
            },
        ];
        for (width, height, safe_area, row_h, list_right) in [
            (393.0, 852.0, [54.0, 0.0, 34.0, 0.0], 64.0, 393.0),
            (1200.0, 800.0, [0.0; 4], 44.0, 288.0),
        ] {
            let mut shell = Shell::new(Route::Agents);
            shell.crew.unavailable();
            shell.navigate(if width <= 760.0 { Route::Sessions { filters: SessionQuery::default() } } else { palette::session_route(&store.sessions[0]) });
            let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
            crate::Theme::open(false).unwrap().apply(&mut ui).unwrap();
            ui.set_a11y(true);
            let input = pxui::FrameIn::new(width, height).environment(pxui::Environment::new(safe_area));
            for _ in 0..3 {
                ui.frame(&input, &mut |ui| { shell.frame(ui, &store); }).unwrap();
            }
            assert!(testing::find(&ui, Role::Heading, "Needs you").is_some());
            for (title, detail) in [("Review the changes", "needs you · Codex · Mac mini"), ("Finish the draft", "Claude · Mac mini")] {
                let open = testing::find(&ui, Role::Button, title).unwrap();
                let name = testing::find(&ui, Role::Label, title).unwrap();
                let detail = testing::find(&ui, Role::Label, detail).unwrap();
                assert_eq!(name.x, detail.x);
                assert!(open.y <= name.y && name.y + name.h <= detail.y + 0.5 && detail.y + detail.h <= open.y + open.h, "{name:?} {detail:?}");
                assert_eq!((open.h, open.x + open.w), (row_h, list_right));
                // A phone opens the menu with a long press.
                let more = testing::find(&ui, Role::Button, &format!("More actions for {title}"));
                assert_eq!(more.map(|more| (more.w, more.h)), (width > 760.0).then_some((28.0, 28.0)));
            }
            let bars = ui.layers().flat_map(|layer| layer.instances.iter()).filter(|instance| instance.color == [198, 244, 50, 255]);
            // Once in "Needs you" and once in its project.
            assert_eq!(bars.count(), 2);
        }
    }

    #[test]
    fn session_reopen_frame_emits_the_owning_node_and_saved_id() {
        let mut store = Store::default();
        store.history.push(app_core::store::SessionRow {
            id: "earlier".into(),
            node_id: "peer".into(),
            name: "Closed chat".into(),
            closed_at: Some("fixture".into()),
            reachable: true,
            ..Default::default()
        });
        let mut shell = Shell::new(Route::Sessions {
            filters: SessionQuery { find: Some("closed".into()), ..Default::default() },
        });
        let mut ui = doc::frames(1, &mut |_| {});
        let frame = |ui: &mut Ui, shell: &mut Shell, event: &[Event]| {
            let time = ui.now() + 0.1;
            ui.frame(&pxui::FrameIn::new(393.0, 852.0).time(time).events(event),
                &mut |ui| { shell.frame(ui, &store); }).unwrap();
        };
        for _ in 0..3 { frame(&mut ui, &mut shell, &[]); }
        let closed = testing::find(&ui, Role::Button, "Closed chat").unwrap();
        let (x, y) = (f64::from(closed.x + closed.w / 2.0), f64::from(closed.y + closed.h / 2.0));
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            frame(&mut ui, &mut shell, &[Event::pointer(kind, 1, x, y)]);
        }
        frame(&mut ui, &mut shell, &[]);
        let reopen = ui.a11y_nodes().iter().find(|node| {
            node.is_role(Role::MenuItem) && ui.a11y_name_of(node) == "Reopen"
        }).unwrap().id;
        ui.inject_a11y(&[pxui::A11yAction { id: reopen, action_code: 1, ..Default::default() }]);
        frame(&mut ui, &mut shell, &[]);
        assert_eq!(shell.take_visibility_action(), Some(visibility::Change {
            node: "peer".into(), session: "earlier".into(), closed: false,
        }));
    }

    #[test]
    fn the_phone_list_comes_back_where_it_stood() {
        let mut store = fixtures::store();
        let row = store.sessions[0].clone();
        for at in 0..60 { store.sessions.push(app_core::store::SessionRow { id: format!("more-{at}").into(), project_key: format!("/work/{at}").into(), directory: format!("/work/{at}").into(), ..row.clone() }); }
        let mut shell = Shell::new(Route::Sessions { filters: Default::default() });
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        let mut frames = |ui: &mut Ui, shell: &mut Shell, from: f64| for at in 0..4 {
            ui.frame(&FrameIn::new(390.0, 800.0).time(from + at as f64), &mut |ui| { shell.frame(ui, &store); }).unwrap();
        };
        frames(&mut ui, &mut shell, 1.0);
        let list = shell.build.list_handle().unwrap();
        ui.set_scroll_offset(&list, 700.0);
        frames(&mut ui, &mut shell, 10.0);
        shell.navigate(Route::Session { machine: row.node_id.clone(), id: row.id.clone(), filters: Default::default() });
        frames(&mut ui, &mut shell, 20.0);
        shell.navigate(Route::Sessions { filters: Default::default() });
        frames(&mut ui, &mut shell, 30.0);
        assert_eq!(ui.scroll(&shell.build.list_handle().unwrap()).settled, 700.0);
    }

    #[test]
    fn compact_edge_back_pops_the_helper_then_the_session() {
        use pxui::{FrameIn, Str, Touch};

        let store = fixtures::store();
        let row = &store.sessions[0];
        let mut shell = Shell::new(Route::Session {
            machine: row.node_id.clone(), id: row.id.clone(),
            filters: SessionQuery { sub: Some("fixture-helper".into()), ..Default::default() },
        });
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        for (index, start) in [1.0, 3.0].into_iter().enumerate() {
            ui.frame(&FrameIn::new(390.0, 800.0).time(start), &mut |ui| { shell.frame(ui, &store); }).unwrap();
            for (phase, x, elapsed) in [(0, 4.0, 0.01), (1, 100.0, 0.03), (1, 260.0, 0.06), (2, 260.0, 0.08)] {
                let touch = Touch::new(1, 1, [x, 200.0], start + elapsed, 1.0, phase);
                let mut event = Event::new(Event::TOUCH);
                event.text = Str { ptr: (&touch as *const Touch).cast(), len: size_of::<Touch>() };
                ui.frame(&FrameIn::new(390.0, 800.0).time(start + elapsed).events(&[event]), &mut |ui| { shell.frame(ui, &store); }).unwrap();
            }
            ui.frame(&FrameIn::new(390.0, 800.0).time(start + 1.0), &mut |ui| { shell.frame(ui, &store); }).unwrap();
            if index == 0 {
                assert!(matches!(&shell.route, Route::Session { filters, .. } if filters.sub.is_none()));
            } else {
                assert!(matches!(shell.route, Route::Sessions { .. }));
            }
        }
    }

    #[test]
    fn compact_head_and_foot_stay_inside_the_safe_area() {
        let store = fixtures::store();
        let mut shell = Shell::new(Route::Sessions { filters: SessionQuery::default() });
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let input = pxui::FrameIn::new(393.0, 852.0)
            .environment(pxui::Environment::new([54.0, 0.0, 34.0, 0.0]));
        for _ in 0..3 {
            ui.frame(&input, &mut |ui| { shell.frame(ui, &store); }).unwrap();
        }
        let build = testing::find(&ui, Role::Heading, "Build").expect("the Build word");
        let system = testing::find(&ui, Role::Button, "System").expect("the System word");
        assert!(build.y >= 54.0 && system.y > build.y && system.y + system.h <= 852.0 - 34.0);
    }

    #[test]
    fn choosing_a_chat_closes_new_chat() {
        let store = fixtures::store();
        let mut shell = Shell::new(Route::Sessions { filters: SessionQuery { new: true, ..SessionQuery::default() } });
        shell.navigate(Route::Sessions { filters: SessionQuery { new: true, ..SessionQuery::default() } });
        shell.new_sheet.sync(&shell.route);
        assert!(shell.new_sheet.open);
        shell.build.pending_open = Some(0);
        let mut build = |ui: &mut pxui::Ui| { let _ = shell.frame(ui, &store); };
        doc::frames(2, &mut build);
        assert!(!shell.new_sheet.open);
        assert!(matches!(&shell.route, Route::Session { filters, .. } if !filters.new));
        // Finding from an open New chat keeps it open, and the chat chosen then still closes it.
        shell.navigate(Route::Sessions { filters: SessionQuery { new: true, ..SessionQuery::default() } });
        assert!(!shell.build.query.new);
        shell.build.pending_open = Some(0);
        doc::frames(2, &mut |ui| { let _ = shell.frame(ui, &store); });
        assert!(matches!(&shell.route, Route::Session { filters, .. } if !filters.new));
    }

    #[test]
    fn build_opens_the_last_chat_then_another_once_it_closes() {
        let mut store = fixtures::store();
        for row in &mut store.sessions { row.conversation_state = "idle".into(); row.closed_at = None; row.archived_at = None; }
        let build = || Route::Sessions { filters: SessionQuery::default() };
        let open = |shell: &Shell| match &shell.route { Route::Session { id, .. } => id.clone(), route => panic!("no chat is open: {route:?}") };
        let draw = |shell: &mut Shell, store: &Store| {
            let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
            for _ in 0..2 { ui.frame(&FrameIn::new(1200.0, 800.0), &mut |ui| { shell.frame(ui, store); }).unwrap(); }
        };
        let mut shell = Shell::new(build());
        draw(&mut shell, &store);
        let latest = open(&shell);
        let other = store.sessions.iter().position(|row| row.id != latest).unwrap();
        shell.navigate(palette::session_route(&store.sessions[other]));
        shell.navigate(Route::System { query: Default::default(), anchor: None });
        shell.navigate(build());
        draw(&mut shell, &store);
        assert_eq!(open(&shell), store.sessions[other].id);
        store.sessions[other].closed_at = Some("fixture".into());
        shell.navigate(build());
        draw(&mut shell, &store);
        assert_eq!(open(&shell), latest);
    }

    #[test]
    fn shift_picks_a_range_that_closes_together_and_the_alert_hugs_the_foot() {
        let command = 0x11_0000 + if palette::COMMAND == Mods::META { 12 } else { 10 };
        const SHIFT: u32 = 0x11_0000 + 9;
        let mut store = fixtures::store();
        store.sessions.truncate(4);
        for (at, row) in store.sessions.iter_mut().enumerate() {
            (row.name, row.project_key, row.directory) = (format!("Chat {at}").into(), "one".into(), "/projects/one".into());
            (row.conversation_state, row.reachable, row.closed_at, row.archived_at) = ("idle".into(), true, None, None);
            (row.waiting, row.parent_id, row.origin_id, row.started_by) = (Default::default(), "".into(), "".into(), None);
            row.started_at = Some(format!("2026-01-0{}T00:00:00Z", 9 - at).into());
        }
        let mut shell = Shell::new(Route::Sessions { filters: SessionQuery::default() });
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let frame = |ui: &mut Ui, shell: &mut Shell, store: &Store, events: &[Event]| {
            let time = ui.now() + 0.1;
            ui.frame(&FrameIn::new(1200.0, 800.0).time(time).events(events), &mut |ui| { shell.frame(ui, store); }).unwrap();
        };
        for _ in 0..3 { frame(&mut ui, &mut shell, &store, &[]); }
        let click = |ui: &mut Ui, shell: &mut Shell, name: &str| {
            let row = testing::find(ui, Role::Button, name).expect("a chat row");
            let (x, y) = (f64::from(row.x + 40.0), f64::from(row.y + row.h / 2.0));
            for kind in [Event::POINTER_MOVED, Event::POINTER_PRESSED, Event::POINTER_RELEASED] { frame(ui, shell, &store, &[Event::pointer(kind, 0, x, y)]); }
            frame(ui, shell, &store, &[]);
        };
        click(&mut ui, &mut shell, "Chat 0");
        frame(&mut ui, &mut shell, &store, &[Event::key(Event::KEY_PRESSED, SHIFT)]);
        click(&mut ui, &mut shell, "Chat 2");
        frame(&mut ui, &mut shell, &store, &[Event::key(Event::KEY_RELEASED, SHIFT)]);
        assert_eq!(shell.build.picked(&store).len(), 3);
        assert!(matches!(&shell.route, Route::Session { id, .. } if *id == store.sessions[0].id), "picking opens nothing");
        let backspace = 0x11_0000 + 7;
        frame(&mut ui, &mut shell, &store, &[Event::key(Event::KEY_PRESSED, command), Event::key(Event::KEY_PRESSED, backspace)]);
        frame(&mut ui, &mut shell, &store, &[Event::key(Event::KEY_RELEASED, backspace), Event::key(Event::KEY_RELEASED, command)]);
        let closed: Vec<_> = std::iter::from_fn(|| shell.take_visibility_action()).collect();
        assert_eq!(closed.iter().map(|change| &change.session).collect::<Vec<_>>(), store.sessions[..3].iter().map(|row| &row.id).collect::<Vec<_>>());
        for _ in &closed { shell.visibility.begin(); }
        for change in closed { shell.visibility.finish(change, Ok(())); }
        for _ in 0..3 { frame(&mut ui, &mut shell, &store, &[]); }
        let (alert, undo, foot) = (testing::find(&ui, Role::Label, "Closed 3 sessions").unwrap(), testing::find(&ui, Role::Button, "Undo").unwrap(), testing::find(&ui, Role::Button, "System").unwrap());
        assert!(foot.y - alert.y < 70.0 && (undo.y + undo.h / 2.0 - alert.y - alert.h / 2.0).abs() < 2.0, "{alert:?} {undo:?} {foot:?}");
    }

    #[test]
    fn cmd2_shows_build_list() {
        const META: u32 = 0x11_0000 + 12;
        let store = fixtures::store();
        let mut shell = Shell::new(Route::Agents);
        let mut build = |ui: &mut pxui::Ui| {
            let _ = shell.frame(ui, &store);
        };
        let mut ui = doc::frames(1, &mut build);
        let events = [
            Event::key(Event::KEY_PRESSED, META),
            Event::key(Event::KEY_PRESSED, '2' as u32),
            Event::key(Event::KEY_RELEASED, '2' as u32),
            Event::key(Event::KEY_RELEASED, META),
        ];
        testing::frame(&mut ui, &events, &mut build);
        assert!(matches!(shell.route, Route::Sessions { .. }));
        assert!(testing::find(&ui, Role::Button, "Find").is_some());
    }

    #[test]
    fn numbered_shortcuts_accept_control_and_option_command_and_gate_crew() {
        const CTRL: u32 = 0x11_0000 + 10;
        const ALT: u32 = 0x11_0000 + 11;
        const META: u32 = 0x11_0000 + 12;
        let store = fixtures::store();
        let mut shell = Shell::new(crate::parse("/sessions").unwrap());
        shell.crew.unavailable();
        let mut ui = doc::frames(1, &mut |ui| { shell.frame(ui, &store); });
        for (number, modifiers, expected) in [
            ('1', &[CTRL][..], "/sessions"),
            ('3', &[CTRL, ALT][..], "/sessions"),
            ('3', &[ALT, META][..], "/system#usage"),
            ('2', &[CTRL][..], "/sessions"),
        ] {
            let events = modifiers.iter().copied().chain([number as u32])
                .map(|code| Event::key(Event::KEY_PRESSED, code))
                .chain([number as u32].into_iter().chain(modifiers.iter().copied())
                    .map(|code| Event::key(Event::KEY_RELEASED, code)))
                .collect::<Vec<_>>();
            testing::frame(&mut ui, &events, &mut |ui| { shell.frame(ui, &store); });
            assert_eq!(shell.route, crate::parse(expected).unwrap(), "{number} with {modifiers:?}");
        }
    }

    #[test]
    fn go_number_shortcuts_expire_reset_and_leave_text_fields_alone() {
        let store = fixtures::store();
        let mut shell = Shell::new(crate::parse("/sessions").unwrap());
        let mut ui = doc::frames(2, &mut |ui| { shell.frame(ui, &store); });
        let press = |ui: &mut Ui, shell: &mut Shell, time, key: char| {
            let events = [Event::key(Event::KEY_PRESSED, key.into()), Event::key(Event::KEY_RELEASED, key.into())];
            ui.frame(&pxui::FrameIn::new(900.0, 620.0).time(time).events(&events), &mut |ui| {
                shell.frame(ui, &store);
            }).unwrap();
            shell.finish_view_shortcut(ui, &store)
        };
        for (time, key) in [(0.1, '3'), (0.2, 'g'), (0.3, 'x'), (0.4, '3'), (0.5, 'g'), (2.1, '3'), (2.2, 'g')] {
            assert!(!press(&mut ui, &mut shell, time, key));
        }
        assert!(press(&mut ui, &mut shell, 2.3, '3'));
        assert_eq!(shell.route, crate::parse("/system#usage").unwrap());
        shell.navigate(crate::parse("/sessions").unwrap());
        let frame = pxui::FrameIn::new(900.0, 620.0).time(2.4);
        ui.frame(&frame, &mut |ui| { shell.frame(ui, &store); }).unwrap();
        shell.build.set_find(Some("".into()));
        ui.frame(&frame.time(2.45), &mut |ui| { shell.frame(ui, &store); }).unwrap();
        let field = testing::find(&ui, Role::TextField, "Find a chat").unwrap();
        for (time, kind) in [(2.5, Event::POINTER_PRESSED), (2.6, Event::POINTER_RELEASED)] {
            let event = Event::pointer(kind, 0, f64::from(field.x + field.w / 2.0), f64::from(field.y + field.h / 2.0));
            ui.frame(&frame.time(time).events(&[event]), &mut |ui| { shell.frame(ui, &store); }).unwrap();
        }
        assert!(ui.text_input_focused());
        assert!(!press(&mut ui, &mut shell, 3.0, 'g'));
        assert!(!press(&mut ui, &mut shell, 3.1, '3'));
        assert!(!matches!(shell.route, Route::System { .. }));
    }

    #[test]
    fn opening_build_row_renders_the_session_in_the_shell() {
        let store = fixtures::store_with_session_rows(3);
        let row = &store.sessions[0];
        let mut shell = Shell::new(Route::Sessions {
            filters: SessionQuery::default(),
        });
        let mut build = |ui: &mut Ui| {
            shell.frame_with_session(
                ui,
                &store,
                Some(&mut |ui, _, _| {
                    ui.label("Live conversation", pxui::Label::TITLE);
                }),
            );
        };
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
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
            frame(
                &mut ui,
                &[Event {
                    kind,
                    x: (target.x + target.w / 2.0) as f64,
                    y: (target.y + target.h / 2.0) as f64,
                    ..Event::default()
                }],
            );
        }
        frame(&mut ui, &[]);
        assert!(
            matches!(shell.route, Route::Session { machine, id, .. } if machine == row.node_id && id == row.id)
        );
        assert!(testing::find(&ui, Role::Label, "Live conversation").is_some());
    }

    #[test]
    fn failure_hud_shows_retry_and_trace() {
        let store = fixtures::store();
        let mut shell = Shell::new(Route::Sessions {
            filters: SessionQuery::default(),
        });
        let trace = String::from("t-fail-1");
        shell.alerts.hud_retry_failure("The gateway hasn't confirmed the outcome.", Some(trace.into()), 1, HudRetry::System(1));
        let mut build = |ui: &mut pxui::Ui| {
            let _ = shell.frame(ui, &store);
        };
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        ui.frame(&pxui::FrameIn::new(1200.0, 800.0), &mut build)
            .unwrap();
        assert!(testing::find(&ui, Role::Label, "The gateway hasn't confirmed the outcome.").is_some());
        assert!(testing::find(&ui, Role::Button, "Copy trace").is_some());
        assert!(testing::find(&ui, Role::Button, "Dismiss").is_some());
        let retry = testing::find(&ui, Role::Button, "Retry").unwrap();
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            let event = Event::pointer(kind, 0, (retry.x + retry.w / 2.0).into(), (retry.y + retry.h / 2.0).into());
            ui.frame(&pxui::FrameIn::new(1200.0, 800.0).events(&[event]), &mut build).unwrap();
        }
        assert_eq!(shell.alerts.take_retry(), Some(HudRetry::System(1)));
        assert_eq!(shell.alerts.take_retry(), None);
    }

    #[test]
    fn build_list_opens_a_chat_and_its_helper_route() {
        let mut store = fixtures::store();
        store.sessions.truncate(3);
        let mut app = crate::AppUi::new(crate::parse("/sessions").unwrap());
        let mut ui = doc::frames(0, &mut |_| {});
        app_frame(&mut app, &mut ui, &store, &[]);
        app_frame(&mut app, &mut ui, &store, &[]);
        click(&mut app, &mut ui, &store, "Helper threads");
        assert!(
            matches!(&app.shell().route, Route::Session { machine, id, .. }
            if machine.as_ref() == "fixture-linux" && id.as_ref() == "session-fixture-02"),
            "route {:?}",
            app.shell().route
        );
        click(&mut app, &mut ui, &store, "Open");
        assert!(matches!(&app.shell().route, Route::Session { filters, .. }
            if filters.sub.is_some()));
        assert!(testing::find(&ui, Role::Button, "Back to the conversation").is_some());
        click(&mut app, &mut ui, &store, "Back to the conversation");
        assert!(
            matches!(&app.shell().route, Route::Session { filters, .. } if filters.sub.is_none())
        );
        click(&mut app, &mut ui, &store, "Rich messages");
        click(&mut app, &mut ui, &store, "Related chat");
        assert!(
            matches!(&app.shell().route, Route::Session { machine, id, .. }
            if machine.as_ref() == "fixture-desk" && id.as_ref() == "session-fixture-00")
        );
    }

    fn click(app: &mut crate::AppUi, ui: &mut Ui, store: &Store, name: &str) {
        let button =
            testing::find(ui, Role::Button, name).unwrap_or_else(|| panic!("missing {name}"));
        let x = f64::from(button.x + button.w / 2.0);
        let y = f64::from(button.y + button.h / 2.0);
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            app_frame(
                app,
                ui,
                store,
                &[Event {
                    kind,
                    x,
                    y,
                    ..Default::default()
                }],
            );
        }
        app_frame(app, ui, store, &[]);
    }

    #[test]
    fn review_deep_link_selects_its_file_and_escape_clears_the_route() {
        use app_core::review::{files, DiffBlock};
        let mut store = fixtures::store();
        store.chats[0].diffs = files(
            &[
                DiffBlock {
                    path: "alpha.rs",
                    before: "",
                    after: "alpha",
                    turn: 1,
                    row: 1,
                },
                DiffBlock {
                    path: "src/other file.rs",
                    before: "",
                    after: "other",
                    turn: 1,
                    row: 2,
                },
            ],
            "",
        );
        let url = "agentpack://sessions/fixture-desk/session-fixture-00?review=1&file=src%2Fother%20file.rs";
        let mut app = crate::AppUi::new(crate::parse(url).unwrap());
        let mut ui = doc::frames(0, &mut |_| {});
        app_frame(&mut app, &mut ui, &store, &[]);
        app_frame(&mut app, &mut ui, &store, &[]);
        assert!(
            testing::find(&ui, Role::Group, "Review changes").is_some(),
            "route {:?}, drawn {}, review {:?}",
            app.shell().route,
            app.shell().chat_drawn,
            app.shell()
                .chat
                .as_ref()
                .and_then(ChatView::review_scroll_handle)
        );
        assert!(testing::find(&ui, Role::Button, "src/other file.rs").is_some());
        const ESCAPE: u32 = 0x11_0000 + 6;
        app_frame(
            &mut app,
            &mut ui,
            &store,
            &[
                Event::key(Event::KEY_PRESSED, ESCAPE),
                Event::key(Event::KEY_RELEASED, ESCAPE),
            ],
        );
        assert!(matches!(&app.shell().route, Route::Session { filters, .. }
            if !filters.review && filters.file.is_none()));
        app_frame(&mut app, &mut ui, &store, &[]);
        assert!(testing::find(&ui, Role::Group, "Review changes").is_none());
    }

    fn app_frame(app: &mut crate::AppUi, ui: &mut Ui, store: &Store, events: &[Event]) {
        ui.frame(&FrameIn::new(1200.0, 900.0).events(events), &mut |ui| {
            app.frame(ui, store);
        })
        .unwrap();
        app.finish_frame(ui, store);
    }

    #[test]
    fn terminal_panel_preserves_the_active_chat() {
        use app_core::terminal::{GridSize, TermDamage, Terminal};
        use input::Key;

        let store = fixtures::store();
        let route = crate::parse("/sessions/fixture-desk/session-fixture-00").unwrap();
        let mut app = crate::AppUi::new(route.clone());
        let mut ui = doc::frames(0, &mut |_| {});
        let mut terminal = Terminal::new(GridSize::DEFAULT);
        let mut damage = TermDamage::default();
        terminal.ingest(b"Fixture terminal");
        terminal.snapshot(&mut damage);
        app.shell_mut().terminal.apply(&mut ui, &damage).unwrap();
        app_frame(&mut app, &mut ui, &store, &[]);
        assert!(testing::find(&ui, Role::Label, "Conversation tools").is_some());
        assert!(testing::find(&ui, Role::Label, "Fixture terminal").is_some());

        let keys = [
            Event::key(Event::KEY_PRESSED, Key::Ctrl.code()),
            Event::key(Event::KEY_PRESSED, Key::KeyChar('`').code()),
        ];
        app_frame(&mut app, &mut ui, &store, &keys);
        app_frame(&mut app, &mut ui, &store, &[]);
        assert_eq!(app.shell().route, route);
        assert!(testing::find(&ui, Role::Label, "Conversation tools").is_some());
        assert!(testing::find(&ui, Role::Label, "Fixture terminal").is_none());
    }
}
