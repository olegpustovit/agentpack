use app_core::store::{SessionRow, Store};
use pxui::ui::{int_key, Node, SectionList, SectionPart};
use pxui::{SearchField, Ui};

use super::{history::Paging, visibility::Change};
use crate::route::{Route, SessionQuery};

pub const MAX_VISIBLE: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupBy {
    Project,
    Machine,
}

pub struct BuildList {
    pub query: SessionQuery,
    pub group_by: GroupBy,
    search: [u8; 96],
    search_len: usize,
    visible_len: usize,
    visible_idx: [usize; MAX_VISIBLE],
    dirty: bool,
    rows_revision: u64,
    history: Paging,
    history_changed: bool,
    pub(super) pending_visibility: Option<Change>,
    pub(super) changing_visibility: bool,
    pub(super) pending_open: Option<usize>,
    pub(super) pending_context: Option<(usize, pxui::Point)>,
}

impl BuildList {
    pub fn new(query: SessionQuery) -> Self {
        let mut list = Self {
            query,
            group_by: GroupBy::Project,
            search: [0; 96],
            search_len: 0,
            visible_len: 0,
            visible_idx: [0; MAX_VISIBLE],
            dirty: true,
            rows_revision: 0,
            history: Paging::default(),
            history_changed: false,
            pending_visibility: None,
            changing_visibility: false,
            pending_open: None,
            pending_context: None,
        };
        list.sync_search();
        list
    }

    pub fn sync_route(&mut self, route: &Route) {
        match route {
            Route::Sessions { filters } | Route::Session { filters, .. } => {
                let changed = self.query.q != filters.q || self.query.find != filters.find;
                self.query = filters.clone();
                if changed {
                    self.sync_search();
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn sync_search(&mut self) {
        let value = self
            .query
            .find
            .as_deref()
            .or(self.query.q.as_deref())
            .unwrap_or_default();
        let mut len = value.len().min(self.search.len());
        while !value.is_char_boundary(len) {
            len -= 1;
        }
        self.search[..len].copy_from_slice(&value.as_bytes()[..len]);
        self.search_len = len;
    }

    fn search(&self) -> &str {
        std::str::from_utf8(&self.search[..self.search_len]).unwrap_or_default()
    }

    fn shows_older(&self) -> bool {
        self.query.view_history || !self.search().trim().is_empty()
    }

    pub(super) fn history_changed(&mut self) -> bool {
        std::mem::take(&mut self.history_changed)
    }

    pub fn take_history_request(&mut self) -> Option<Option<Box<str>>> {
        self.history.take_request(self.shows_older())
    }

    pub fn finish_history(&mut self, result: Result<Box<str>, app_core::client::Error>) {
        self.history.finish(result);
        self.dirty = true;
    }

    pub fn clear_history(&mut self) {
        self.history = Paging::default();
    }

    pub fn set_search_bytes(&mut self, bytes: &[u8]) {
        let len = bytes.len().min(self.search.len());
        self.search[..len].copy_from_slice(&bytes[..len]);
        self.search_len = len;
        self.dirty = true;
    }

    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    fn rebuild(&mut self, store: &Store) {
        if !self.dirty {
            return;
        }
        self.visible_len = 0;
        let needle = &self.search[..self.search_len];
        let needle = std::str::from_utf8(needle).unwrap_or_default().trim();
        for (index, row) in store.sessions.iter().chain(&store.history).enumerate() {
            let closed = row.closed_at.is_some() || row.archived_at.is_some();
            if (self.query.view_history && (!closed || !row.parent_id.is_empty()))
                || (!self.query.view_history && needle.is_empty() && closed)
            {
                continue;
            }
            if let Some(node) = self.query.on.as_deref() {
                if row.node_id.as_ref() != node {
                    continue;
                }
            }
            if let Some(by) = self.query.by.as_deref() {
                if row.harness.as_ref() != by {
                    continue;
                }
            }
            if let Some(project) = self.query.project.as_deref() {
                if row.project_key.as_ref() != project {
                    continue;
                }
            }
            if !needle.is_empty() && !matches_find(store, row, needle) {
                continue;
            }
            if self.visible_len < MAX_VISIBLE {
                self.visible_idx[self.visible_len] = index;
                self.visible_len += 1;
            }
        }
        self.dirty = false;
        self.rows_revision = self.rows_revision.wrapping_add(1);
    }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.rebuild(store);
        let mut dirty = false;
        let build_title = ui.label("Build", pxui::Label::TITLE);
        ui.a11y_name(&build_title, "Build list");
        if ui
            .button(
                "build-history",
                if self.query.view_history {
                    "Open chats"
                } else {
                    "History"
                },
                &pxui::Button::DEFAULT,
            )
            .clicked
        {
            self.query.view_history = !self.query.view_history;
            self.history_changed = true;
            self.dirty = true;
            dirty = true;
        }
        let field = SearchField::DEFAULT
            .name("Search sessions")
            .placeholder("Name, project, machine");
        let search = ui.search_field("build-search", self.search(), &field);
        if let Some(value) = search.changed {
            self.set_search_bytes(value.as_bytes());
            dirty = true;
        }
        if self.shows_older() {
            dirty |= self.history.draw(ui);
        }
        let visible_len = self.visible_len;
        let list = SectionList::new(visible_len)
            .row_h(40.0)
            .overlay_scrollbar();
        let mut visibility = None;
        let mut click_open = None;
        let mut context = None;
        let mut draw_rows = |ui: &mut Ui| {
            ui.section_list(
                "build-sessions",
                &list,
                &|i| i as i64,
                &mut |ui, part, _| {
                    if let SectionPart::Row(i) = part {
                        let index = self.visible_idx[i];
                        let Some(row) = store.session_at(index) else {
                            return;
                        };
                        match draw_row(ui, row, i as i64, self.changing_visibility) {
                            Some(RowAction::Open) => click_open = Some(index),
                            Some(RowAction::Visibility(closed)) => {
                                visibility = Some((index, closed))
                            }
                            Some(RowAction::Context(at)) => context = Some((index, at)),
                            None => {}
                        }
                    }
                },
            );
        };
        if visible_len > 0 {
            ui.view_of(
                "build-rows",
                &(self.rows_revision, self.changing_visibility),
                &mut draw_rows,
            );
        } else {
            draw_rows(ui);
        }
        if let Some((index, closed)) = visibility {
            self.pending_visibility = store
                .session_at(index)
                .map(|row| Change::from_row(row, closed));
            dirty = true;
        }
        self.pending_open = click_open;
        self.pending_context = context;
        dirty || context.is_some()
    }

    pub fn warm_scroll_frame(&mut self, ui: &mut Ui, store: &Store) {
        self.rebuild(store);
        let visible_len = self.visible_len;
        let list = SectionList::new(visible_len)
            .row_h(40.0)
            .overlay_scrollbar();
        ui.section_list(
            "build-sessions",
            &list,
            &|i| i as i64,
            &mut |ui, part, _| {
                if let SectionPart::Row(i) = part {
                    let index = self.visible_idx[i];
                    if let Some(row) = store.session_at(index) {
                        let _ = draw_row(ui, row, i as i64, self.changing_visibility);
                    }
                }
            },
        );
    }
}

fn matches_find(store: &Store, row: &SessionRow, find: &str) -> bool {
    let folder = row.directory.rsplit(['/', '\\']).next().unwrap_or_default();
    let machine = store
        .gateways
        .iter()
        .find(|gateway| gateway.id == row.node_id)
        .map_or(row.node_id.as_ref(), |gateway| gateway.name.as_ref());
    let parent = (!row.parent_id.is_empty())
        .then(|| store.session(&row.node_id, &row.parent_id))
        .flatten();
    let working = if row.conversation_state.as_ref() == "working" || row.running {
        "working"
    } else {
        ""
    };
    let fields = [
        row.name.as_ref(),
        row.title.as_ref(),
        row.project_key.as_ref(),
        folder,
        machine,
        row.harness.as_ref(),
        working,
        parent.map_or("", |parent| &parent.name),
    ];
    find.split_whitespace().all(|word| {
        fields.iter().any(|field| {
            field.char_indices().any(|(start, _)| {
                let needle = word.chars().flat_map(char::to_lowercase);
                let mut field = field[start..].chars().flat_map(char::to_lowercase);
                needle.into_iter().all(|ch| field.next() == Some(ch))
            })
        })
    })
}

enum RowAction {
    Open,
    Visibility(bool),
    Context(pxui::Point),
}

fn draw_row(ui: &mut Ui, row: &SessionRow, row_key: i64, changing: bool) -> Option<RowAction> {
    let mut action = None;
    let archived = row.archived_at.is_some();
    let closed = row.closed_at.is_some();
    let needs_you = row.conversation_state.as_ref() == "needs_you";
    let disabled = changing || !row.reachable;
    ui.row(Node::row().gap(6.0), |ui| {
        if needs_you {
            ui.label("Needs you", pxui::Label::CAPTION);
        }
        let button = ui.button(
            int_key(row_key, 3),
            row.name.as_ref(),
            &pxui::Button::DEFAULT,
        );
        if button.secondary {
            let (x, y) = ui.signal(&button.handle).press_point;
            action = Some(RowAction::Context(pxui::Point::new(x as f32, y as f32)));
        } else if button.clicked {
            action = Some(RowAction::Open);
        }
        ui.label(row.harness.as_ref(), pxui::Label::CAPTION);
        if !archived {
            if ui
                .button(
                    int_key(row_key, 4),
                    if closed { "Reopen" } else { "Close" },
                    &pxui::Button::DEFAULT.disabled(disabled),
                )
                .clicked
            {
                action = Some(RowAction::Visibility(!closed));
            }
        }
    });
    action
}

#[cfg(test)]
#[test]
fn build_history_renders_archived_matches_and_find_older() {
    use pxui::{doc, testing, ui::Role};

    let mut store = Store::default();
    let archived = SessionRow {
        id: "old".into(),
        name: "Planning".into(),
        title: "Étude release".into(),
        directory: "/work/app".into(),
        archived_at: Some("fixture".into()),
        ..SessionRow::default()
    };
    store.append_history(vec![archived.clone(), archived]);
    assert_eq!(store.history.len(), 1);
    let mut list = BuildList::new(SessionQuery {
        view_history: true,
        find: Some("étude APP".into()),
        ..SessionQuery::default()
    });
    list.finish_history(Ok("next-page".into()));
    let ui = doc::frames(3, &mut |ui| {
        list.draw(ui, &store);
    });
    assert!(testing::find(&ui, Role::Button, "Planning").is_some());
    assert!(testing::find(&ui, Role::Button, "Find older").is_some());
    assert!(testing::find(&ui, Role::Button, "Close").is_none());
    assert_eq!(list.visible_len, 1);
}

#[cfg(test)]
#[test]
fn session_reopen_frame_emits_the_owning_node_and_saved_id() {
    use pxui::{testing, ui::Role, FrameIn};
    let mut store = Store::default();
    store.history.push(SessionRow {
        id: "earlier".into(),
        node_id: "peer".into(),
        name: "Closed chat".into(),
        closed_at: Some("fixture".into()),
        ..Default::default()
    });
    let mut list = BuildList::new(SessionQuery {
        view_history: true,
        ..SessionQuery::default()
    });
    list.finish_history(Ok("".into()));
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let mut build = |ui: &mut Ui| {
        list.draw(ui, &store);
    };
    for _ in 0..3 {
        ui.frame(&FrameIn::new(1200.0, 800.0), &mut build).unwrap();
    }
    let reopen = testing::find(&ui, Role::Button, "Reopen").unwrap();
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event {
            kind,
            x: (reopen.x + reopen.w / 2.) as f64,
            y: (reopen.y + reopen.h / 2.) as f64,
            ..Default::default()
        };
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&[event]), &mut build)
            .unwrap();
    }
    assert_eq!(
        list.pending_visibility,
        Some(Change {
            node: "peer".into(),
            session: "earlier".into(),
            closed: false
        })
    );
}
