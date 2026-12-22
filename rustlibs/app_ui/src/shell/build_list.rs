use app_core::store::{SessionRow, Store};
use pxui::geom::{Rect, Rgba};
use pxui::ui::{int_key, Along, Axis, Look, Node, Role, SectionList, SectionPart, Size};
use pxui::{Button, Fill, Icon, IconButton, Label, Paint, Point, SearchField, Ui};

use super::{history::Paging, COMPACT_WIDTH};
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
        let compact = ui.content_rect().w < COMPACT_WIDTH;
        let mut open = None;
        let mut context = None;
        let mut draw_rows = |ui: &mut Ui| {
            self.draw_rows(ui, store, compact, &mut |index, action| match action {
                RowAction::Open => open = Some(index),
                RowAction::Context(at) => context = Some((index, at)),
            });
        };
        if self.visible_len > 0 {
            ui.view_of("build-rows", &(self.rows_revision, compact), &mut draw_rows);
        } else {
            draw_rows(ui);
        }
        self.pending_open = open;
        self.pending_context = context;
        dirty || context.is_some()
    }

    pub fn warm_scroll_frame(&mut self, ui: &mut Ui, store: &Store) {
        self.rebuild(store);
        self.draw_rows(ui, store, ui.content_rect().w < COMPACT_WIDTH, &mut |_, _| {});
    }

    fn draw_rows(
        &self,
        ui: &mut Ui,
        store: &Store,
        compact: bool,
        action: &mut dyn FnMut(usize, RowAction),
    ) {
        let height = if compact { 64.0 } else { 40.0 };
        let menu_size = if compact { 44.0 } else { 28.0 };
        let list = SectionList::new(self.visible_len)
            .row_h(height)
            .overlay_scrollbar();
        ui.section_list(
            "build-sessions",
            &list,
            &|i| i as i64,
            &mut |ui, part, _| {
                if let SectionPart::Row(i) = part {
                    let index = self.visible_idx[i];
                    if let Some(row) = store.session_at(index) {
                        if let Some(picked) = draw_row(
                            ui,
                            row,
                            machine_name(store, row),
                            i as i64,
                            height,
                            menu_size,
                        ) {
                            action(index, picked);
                        }
                    }
                }
            },
        );
    }
}

fn machine_name<'a>(store: &'a Store, row: &'a SessionRow) -> &'a str {
    store
        .gateways
        .iter()
        .find(|gateway| gateway.id == row.node_id)
        .filter(|gateway| !gateway.name.is_empty())
        .map_or(row.node_id.as_ref(), |gateway| gateway.name.as_ref())
}

fn matches_find(store: &Store, row: &SessionRow, find: &str) -> bool {
    let folder = row.directory.rsplit(['/', '\\']).next().unwrap_or_default();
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
        machine_name(store, row),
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
    Context(Point),
}

const NEEDS_YOU: Rgba = Rgba::rgb(198, 244, 50);

fn draw_more(paint: &mut Paint<'_>, rect: Rect, ink: Rgba, _: u32) {
    let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    for dx in [-5.0, 0.0, 5.0] {
        paint.circle((x + dx, y), 1.4, Some(Fill::new(ink)), None);
    }
}

fn draw_row(
    ui: &mut Ui,
    row: &SessionRow,
    machine: &str,
    key: i64,
    height: f32,
    menu_size: f32,
) -> Option<RowAction> {
    let name = if row.name.is_empty() {
        row.title.as_ref()
    } else {
        row.name.as_ref()
    };
    let name = if name.is_empty() {
        row.id.as_ref()
    } else {
        name
    };
    let mut action = None;
    ui.row(
        Node::row()
            .w(Size::Grow)
            .h_px(height)
            .center()
            .gap(6.0)
            .pad_x(8.0),
        |ui| {
            let marker = Node::DEFAULT.w_px(6.0).h_px(6.0);
            if row.conversation_state.as_ref() == "needs_you" {
                let dot = ui.node(
                    "state",
                    marker
                        .role(Role::Label)
                        .look(Look::NONE.fill(NEEDS_YOU).radius(3.0)),
                );
                ui.a11y_name(&dot, "Needs you");
            } else {
                ui.node("state", marker);
            }
            let open = ui.button_content(
                int_key(key, 3),
                &Button::DEFAULT
                    .size(Size::Grow, Size::Px(height))
                    .centered()
                    .axis(Axis::Column)
                    .content_align(Along::Start)
                    .name(name),
                |ui, _| {
                    ui.label(name, Label::BODY.weight(600).grow().ellipsis());
                    let meta = Label::CAPTION.grow().ellipsis();
                    let agent = row.harness.as_ref();
                    if agent.is_empty() || machine.is_empty() {
                        ui.label(if agent.is_empty() { machine } else { agent }, meta);
                    } else {
                        ui.label_fmt(format_args!("{agent} · {machine}"), meta);
                    }
                },
            );
            if open.secondary {
                let (x, y) = ui.signal(&open.handle).press_point;
                action = Some(RowAction::Context(Point::new(x as f32, y as f32)));
            } else if open.clicked {
                action = Some(RowAction::Open);
            }
            let more = ui.icon_button(
                int_key(key, 4),
                Icon::draw(draw_more, 0),
                "Session actions",
                &IconButton::sized(menu_size, menu_size),
            );
            if more.clicked {
                let at = ui.rect(&more.handle);
                action = Some(RowAction::Context(Point::new(at.x, at.y + at.h)));
            }
        },
    );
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
