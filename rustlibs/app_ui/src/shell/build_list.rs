use app_core::store::{SessionRow, Store};
use pxui::geom::{Rect, Rgba};
use pxui::ui::{Along, Axis, Look, Node, Role, SectionList, SectionPart, Size, int_key};
use pxui::{Button, Fill, Icon, IconButton, Label, Paint, Point, SearchField, Ui};
use std::io::Write;

use super::{COMPACT_WIDTH, history::Paging};
use crate::route::{Route, SessionQuery};

pub const MAX_VISIBLE: usize = 1024;
const FAMILY_PREVIEW: usize = 7;

enum Listed {
    Heading { index: usize, folded: bool },
    Session {
        index: usize,
        depth: bool,
        family: usize,
        attention: bool,
    },
    More {
        root: usize,
        hidden: Option<usize>,
    },
}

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
    rows: Vec<Listed>,
    addresses: Vec<usize>,
    members: Vec<(usize, usize)>,
    families: Vec<(usize, usize, usize)>,
    folded: Vec<(GroupBy, Box<str>)>,
    family: Option<(Box<str>, Box<str>)>,
    show_all: bool,
    selected: Option<(Box<str>, Box<str>)>,
    dirty: bool,
    rows_revision: u64,
    history: Paging,
    query_changed: bool,
    pub(super) pending_open: Option<usize>,
    pub(super) pending_context: Option<(usize, pxui::Point)>,
}

impl BuildList {
    pub fn new(query: SessionQuery) -> Self {
        let mut list = Self {
            group_by: group_by(&query),
            query,
            search: [0; 96],
            search_len: 0,
            rows: Vec::new(),
            addresses: Vec::new(),
            members: Vec::new(),
            families: Vec::new(),
            folded: Vec::new(),
            family: None,
            show_all: false,
            selected: None,
            dirty: true,
            rows_revision: 0,
            history: Paging::default(),
            query_changed: false,
            pending_open: None,
            pending_context: None,
        };
        list.sync_search();
        list
    }

    pub fn sync_route(&mut self, route: &Route) {
        self.selected = match route {
            Route::Session { machine, id, .. } => Some((machine.clone(), id.clone())),
            _ => None,
        };
        match route {
            Route::Sessions { filters } | Route::Session { filters, .. } => {
                let changed = self.query.q != filters.q || self.query.find != filters.find;
                self.group_by = group_by(filters);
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

    pub(super) fn query_changed(&mut self) -> bool {
        std::mem::take(&mut self.query_changed)
    }

    pub fn take_history_request(&mut self) -> Option<Option<Box<str>>> {
        self.history.take_request(self.shows_older())
    }

    pub fn finish_history(&mut self, result: Result<Box<str>, app_core::client::Error>) {
        self.history.finish(result);
        self.invalidate();
    }

    pub fn clear_history(&mut self) {
        self.history = Paging::default();
    }

    pub fn set_search_bytes(&mut self, bytes: &[u8]) {
        let len = bytes.len().min(self.search.len());
        if self.search_len == len && self.search[..len] == bytes[..len] {
            return;
        }
        self.search[..len].copy_from_slice(&bytes[..len]);
        self.search_len = len;
        self.dirty = true;
    }

    pub fn invalidate(&mut self) {
        self.addresses.clear();
        self.dirty = true;
    }

    fn rebuild(&mut self, store: &Store) {
        if !self.dirty {
            return;
        }
        self.rows.clear();
        let needle = &self.search[..self.search_len];
        let needle = std::str::from_utf8(needle).unwrap_or_default().trim();
        let row_at = |index| store.session_at(index).expect("index from store");
        let count = store.sessions.len() + store.history.len();
        if self.addresses.len() != count {
            self.addresses.clear();
            self.addresses.extend(0..count);
            self.addresses.sort_unstable_by_key(|&index| address(row_at(index)));
        }
        self.members.clear();
        self.families.clear();
        for (index, row) in store.sessions.iter().chain(&store.history).enumerate() {
            let closed = row.closed_at.is_some() || row.archived_at.is_some();
            if (self.query.view_history && (!closed || !row.parent_id.is_empty()))
                || (!self.query.view_history
                    && needle.is_empty()
                    && closed
                    && !row.parent_id.is_empty())
                || (row.transport.as_ref() == "shell" && !row.parent_id.is_empty())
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
                if row.project_key.as_ref() != project && project_label(row) != project {
                    continue;
                }
            }
            if !needle.is_empty() && !matches_find(store, row, needle) {
                continue;
            }
            let root = if self.query.view_history {
                index
            } else {
                family_root(store, &self.addresses, index)
            };
            self.members.push((root, index));
        }
        self.members.sort_unstable();
        let mut start = 0;
        for group in self.members.chunk_by(|a, b| a.0 == b.0) {
            let end = start + group.len();
            // Keep each group's families in their original list order.
            self.families.push((group[0].1, start, end));
            start = end;
        }
        let group = self.group_by;
        self.families.sort_unstable_by(|&(a, a_start, _), &(b, b_start, _)| {
            let a_row = row_at(self.members[a_start].0);
            let b_row = row_at(self.members[b_start].0);
            group.key(a_row).cmp(group.key(b_row)).then(a.cmp(&b))
        });
        let mut last_group = None;
        let mut folded = false;
        for &(_, start, end) in &self.families {
            let kids = &self.members[start..end];
            let root = kids[0].0;
            let row = row_at(root);
            let children = || {
                kids.iter()
                    .map(|&(_, index)| index)
                    .filter(|&index| index != root)
            };
            if needle.is_empty()
                && !self.query.view_history
                && (row.closed_at.is_some() || row.archived_at.is_some())
                && !children().any(|index| working(row_at(index)))
            {
                continue;
            }
            let key = group.key(row);
            let show_group = last_group != Some(key);
            if self.rows.len() + usize::from(show_group) >= MAX_VISIBLE {
                break;
            }
            if show_group {
                folded = needle.is_empty() && self.folded.iter().any(|(kind, name)| *kind == group && name.as_ref() == key);
                self.rows.push(Listed::Heading { index: root, folded });
                last_group = Some(key);
            }
            if folded { continue; }
            let chosen = |row: &SessionRow| {
                self.selected
                    .as_ref()
                    .is_some_and(|(node, id)| *node == row.node_id && *id == row.id)
            };
            let expanded = self
                .family
                .as_ref()
                .is_some_and(|(node, id)| *node == row.node_id && *id == row.id);
            let open = expanded || !needle.is_empty();
            let all_open = (expanded && self.show_all) || !needle.is_empty();
            let active = children().any(|index| working(row_at(index)));
            let attention =
                needs_attention(row) || children().any(|index| needs_attention(row_at(index)));
            let family = children().count();
            self.rows.push(Listed::Session {
                index: root,
                depth: false,
                family,
                attention,
            });
            let mut hidden = 0;
            for (position, index) in children().enumerate() {
                let child = row_at(index);
                let short = if active {
                    working(child)
                } else {
                    position < FAMILY_PREVIEW
                } || chosen(child);
                hidden += usize::from(!short);
                if self.rows.len() < MAX_VISIBLE
                    && if open {
                        all_open || short
                    } else {
                        child.parent_id.is_empty() && working(child)
                    }
                {
                    self.rows.push(Listed::Session {
                        index,
                        depth: true,
                        family: 0,
                        attention: needs_attention(child),
                    });
                }
            }
            if open && hidden > 0 && needle.is_empty() && self.rows.len() < MAX_VISIBLE {
                self.rows.push(Listed::More {
                    root,
                    hidden: (!all_open).then_some(hidden),
                });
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
            self.query_changed = true;
            self.dirty = true;
            dirty = true;
        }
        if self.query.on.is_some() || self.query.by.is_some() || self.query.project.is_some() {
            ui.row(Node::row().gap(6.0), |ui| {
                if let Some(node) = self.query.on.as_deref() {
                    let name = store.gateways.iter().find(|gateway| gateway.id.as_ref() == node && !gateway.name.is_empty())
                        .map_or(node, |gateway| gateway.name.as_ref());
                    ui.label_fmt(format_args!("On {name}"), Label::CAPTION);
                }
                if let Some(agent) = self.query.by.as_deref() {
                    ui.label_fmt(format_args!("By {agent}"), Label::CAPTION);
                }
                if let Some(project) = self.query.project.as_deref() { ui.label(project, Label::CAPTION); }
                if ui.button("clear-build-filters", "Show all", &Button::DEFAULT).clicked {
                    self.query.on = None;
                    self.query.by = None;
                    self.query.project = None;
                    self.query_changed = true;
                    self.dirty = true;
                    dirty = true;
                }
            });
        }
        let field = SearchField::DEFAULT
            .name("Search sessions")
            .placeholder("Name, project, machine");
        let search = ui.search_field("build-search", self.search(), &field);
        if let Some(value) = search.changed {
            self.set_search_bytes(value.as_bytes());
            self.query.find = Some(value.into());
            self.query_changed = true;
            dirty = true;
        }
        if self.shows_older() {
            dirty |= self.history.draw(ui);
        }
        let compact = ui.content_rect().w < COMPACT_WIDTH;
        let mut open = None;
        let mut context = None;
        let mut family = None;
        let mut heading = None;
        let mut draw_rows = |ui: &mut Ui| {
            self.draw_rows(ui, store, compact, &mut |index, action| match action {
                RowAction::Open => open = Some(index),
                RowAction::Context(at) => context = Some((index, at)),
                RowAction::Family => family = Some((index, false)),
                RowAction::FamilyMore => family = Some((index, true)),
                RowAction::Group => heading = Some(index),
            });
        };
        if !self.rows.is_empty() {
            ui.view_of("build-rows", &(self.rows_revision, compact, store.gateways.len()), &mut draw_rows);
        } else {
            draw_rows(ui);
        }
        if let Some((index, more)) = family {
            if let Some(row) = store.session_at(index) {
                let same = self
                    .family
                    .as_ref()
                    .is_some_and(|(node, id)| *node == row.node_id && *id == row.id);
                self.family = (!same || more).then(|| (row.node_id.clone(), row.id.clone()));
                self.show_all = more && (!same || !self.show_all);
                self.dirty = true;
                dirty = true;
            }
        }
        if let Some(row) = heading.and_then(|index| store.session_at(index)) {
            let key = self.group_by.key(row);
            if let Some(index) = self.folded.iter().position(|(kind, name)| *kind == self.group_by && name.as_ref() == key) {
                self.folded.swap_remove(index);
            } else {
                self.folded.push((self.group_by, key.into()));
            }
            self.dirty = true;
            dirty = true;
        }
        self.pending_open = open;
        self.pending_context = context;
        dirty || context.is_some()
    }

    pub fn warm_scroll_frame(&mut self, ui: &mut Ui, store: &Store) {
        self.rebuild(store);
        self.draw_rows(
            ui,
            store,
            ui.content_rect().w < COMPACT_WIDTH,
            &mut |_, _| {},
        );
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
        let list = SectionList::new(self.rows.len())
            .row_h(height)
            .overlay_scrollbar();
        ui.section_list(
            "build-sessions",
            &list,
            &|i| i as i64,
            &mut |ui, part, _| {
                if let SectionPart::Row(i) = part {
                    let (index, depth, family, attention) = match &self.rows[i] {
                        Listed::Heading { index, folded } => {
                            if let Some(row) = store.session_at(*index) {
                                let label = match self.group_by {
                                    GroupBy::Project => project_label(row),
                                    GroupBy::Machine => machine_name(store, row),
                                };
                                let button = Button::DEFAULT.selected(!folded).disabled(!self.search().trim().is_empty());
                                if ui.button("group", label, &button).clicked {
                                    action(*index, RowAction::Group);
                                }
                            }
                            return;
                        }
                        Listed::Session {
                            index,
                            depth,
                            family,
                            attention,
                        } => (*index, *depth, *family, *attention),
                        Listed::More { root, hidden } => {
                            let mut bytes = [0; 32];
                            let label = match hidden {
                                Some(hidden) => {
                                    write_label(&mut bytes, format_args!("Show {hidden} more"))
                                }
                                None => "Show less",
                            };
                            if ui.button("family-more", label, &Button::DEFAULT).clicked {
                                action(*root, RowAction::FamilyMore);
                            }
                            return;
                        }
                    };
                    if let Some(row) = store.session_at(index) {
                        if let Some(picked) = draw_row(
                            ui,
                            row,
                            machine_name(store, row),
                            i as i64,
                            height,
                            menu_size,
                            depth,
                            family,
                            attention,
                        ) {
                            action(index, picked);
                        }
                    }
                }
            },
        );
    }
}

fn group_by(query: &SessionQuery) -> GroupBy {
    if query.group.as_deref() == Some("machine") { GroupBy::Machine } else { GroupBy::Project }
}

impl GroupBy {
    fn key(self, row: &SessionRow) -> &str {
        match self {
            Self::Machine => &row.node_id,
            Self::Project if row.project_key.is_empty() => &row.directory,
            Self::Project => &row.project_key,
        }
    }
}

pub(crate) fn project_label(row: &SessionRow) -> &str {
    let key = row.project_key.as_ref();
    let source = if key.is_empty() || key.starts_with("local:") || key.starts_with("dir:") {
        row.directory.as_ref()
    } else {
        key
    };
    source.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or("Unknown project")
}

fn address(row: &SessionRow) -> (&str, &str) {
    (&row.node_id, &row.id)
}

fn family_root(store: &Store, addresses: &[usize], index: usize) -> usize {
    let mut current = index;
    for _ in 0..addresses.len() {
        let row = store.session_at(current).expect("index from store");
        let parent = if row.parent_id.is_empty() {
            &row.origin_id
        } else {
            &row.parent_id
        };
        if parent.is_empty() {
            return current;
        }
        let key = (row.node_id.as_ref(), parent.as_ref());
        let Ok(found) = addresses.binary_search_by_key(&key, |&i| {
            address(store.session_at(i).expect("index from store"))
        }) else {
            return current;
        };
        let next = addresses[found];
        let next_row = store.session_at(next).expect("index from store");
        if next == current
            || (row.parent_id.is_empty()
                && (next_row.project_key != row.project_key
                    || next_row.closed_at.is_some()
                    || next_row.archived_at.is_some()))
        {
            return current;
        }
        current = next;
    }
    index
}

fn write_label<'a>(bytes: &'a mut [u8], label: std::fmt::Arguments<'_>) -> &'a str {
    let capacity = bytes.len();
    let mut rest = &mut *bytes;
    rest.write_fmt(label).expect("family label fits");
    let written = capacity - rest.len();
    std::str::from_utf8(&bytes[..written]).expect("formatted UTF-8")
}

fn needs_attention(row: &SessionRow) -> bool {
    row.conversation_state.as_ref() == "needs_you"
}

fn working(row: &SessionRow) -> bool {
    matches!(
        row.conversation_state.as_ref(),
        "working" | "starting" | "needs_you"
    ) || row.restarting
}

pub(crate) fn machine_name<'a>(store: &'a Store, row: &'a SessionRow) -> &'a str {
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
            if field.is_ascii() && word.is_ascii() {
                return field.as_bytes().windows(word.len()).any(|part| {
                    part.eq_ignore_ascii_case(word.as_bytes())
                });
            }
            field.char_indices().any(|(start, _)| {
                let needle = word.chars().flat_map(char::to_lowercase);
                let mut field = field[start..].chars().flat_map(char::to_lowercase);
                needle.into_iter().all(|ch| field.next() == Some(ch))
            })
        })
    })
}

#[test]
fn build_search_reuses_unchanged_rows_and_matches_ascii_and_unicode() {
    let mut store = Store::default();
    store.sessions.push(SessionRow {
        id: "chat".into(), name: "Conversation notes".into(), title: "ÉTUDE".into(),
        directory: "/work/Kit".into(), ..SessionRow::default()
    });
    let mut list = BuildList::new(SessionQuery::default());
    list.set_search_bytes("NOTES étude kit".as_bytes());
    list.rebuild(&store);
    assert!(list.rows.iter().any(|row| matches!(row, Listed::Session { .. })));
    let revision = list.rows_revision;
    list.set_search_bytes("NOTES étude kit".as_bytes());
    list.rebuild(&store);
    assert_eq!(list.rows_revision, revision);
    list.set_search_bytes(b"does not match");
    list.rebuild(&store);
    assert!(list.rows.is_empty());
    assert_ne!(list.rows_revision, revision);
}

#[test]
fn build_search_reindexes_reordered_sessions_after_refresh() {
    let mut store = Store::default();
    for (id, parent) in [("chat-b", ""), ("chat-a", "chat-b")] {
        store.sessions.push(SessionRow {
            id: id.into(), name: id.into(), parent_id: parent.into(), ..Default::default()
        });
    }
    let mut list = BuildList::new(SessionQuery::default());
    list.set_search_bytes(b"chat");
    list.rebuild(&store);
    assert_eq!(list.addresses, [1, 0]);
    list.set_search_bytes(b"chat-b");
    list.rebuild(&store);
    assert!(list.rows.iter().any(|row| matches!(row, Listed::Session { index: 1, depth: true, .. })));
    store.sessions.swap(0, 1);
    list.invalidate();
    list.rebuild(&store);
    assert_eq!(list.addresses, [0, 1]);
    assert!(list.rows.iter().any(|row| matches!(row, Listed::Session { index: 0, depth: true, .. })));
}

enum RowAction {
    Group,
    Open,
    Context(Point),
    Family,
    FamilyMore,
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
    depth: bool,
    family: usize,
    attention: bool,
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
            if depth {
                ui.node("family-indent", Node::DEFAULT.w_px(10.0));
            }
            let marker = Node::DEFAULT.w_px(6.0).h_px(6.0);
            if attention {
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
            if family != 0 {
                let mut bytes = [0; 32];
                let label = if family == 1 {
                    "1 chat"
                } else {
                    write_label(&mut bytes, format_args!("{family} chats"))
                };
                if ui.button(int_key(key, 5), label, &Button::DEFAULT).clicked {
                    action = Some(RowAction::Family);
                }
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
    assert_eq!(list.rows.iter().filter(|row| matches!(row, Listed::Session { .. })).count(), 1);
}

#[test]
fn build_family_discloses_active_helpers_before_finished_nested_chats() {
    use pxui::{FrameIn, testing};
    let mut store = Store::default();
    for (id, name, parent, origin, state) in [
        ("root", "Root chat", "", "", "idle"),
        ("active", "Active helper", "root", "", "needs_you"),
        ("nested", "Finished nested helper", "active", "", "idle"),
        ("origin", "Finished independent launch", "", "root", "idle"),
    ] {
        store.sessions.push(SessionRow {
            id: id.into(),
            name: name.into(),
            parent_id: parent.into(),
            origin_id: origin.into(),
            node_id: "fixture-peer".into(),
            project_key: "fixture-project".into(),
            conversation_state: state.into(),
            ..SessionRow::default()
        });
    }
    let mut list = BuildList::new(SessionQuery::default());
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let mut draw = |ui: &mut Ui| {
        list.draw(ui, &store);
    };
    let frame = FrameIn::new(700.0, 620.0);
    ui.frame(&frame, &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Button, "Active helper").is_none());
    assert!(testing::find(&ui, Role::Label, "Needs you").is_some());
    for (button, visible) in [
        ("3 chats", true),
        ("Show 2 more", true),
        ("Show less", false),
        ("3 chats", false),
    ] {
        let at = testing::find(&ui, Role::Button, button).unwrap();
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            let event = pxui::Event::pointer(
                kind,
                0,
                f64::from(at.x + at.w / 2.0),
                f64::from(at.y + at.h / 2.0),
            );
            ui.frame(&FrameIn::new(700.0, 620.0).events(&[event]), &mut draw)
                .unwrap();
        }
        ui.frame(&frame, &mut draw).unwrap();
        if button == "3 chats" {
            assert_eq!(
                testing::find(&ui, Role::Button, "Active helper").is_some(),
                visible
            );
        } else {
            assert_eq!(
                testing::find(&ui, Role::Button, "Finished nested helper").is_some(),
                visible
            );
            assert_eq!(
                testing::find(&ui, Role::Button, "Finished independent launch").is_some(),
                visible
            );
        }
    }
}

#[test]
fn session_group_and_project_links_group_and_filter_the_build_list() {
    use pxui::{FrameIn, Role, testing};
    let mut store = Store::default();
    for (id, name, machine, directory) in [("a", "First session", "fixture-a", "/work/One"), ("b", "Second session", "fixture-b", "/work/Two")] {
        store.sessions.push(SessionRow {
            id: id.into(), name: name.into(), node_id: machine.into(), directory: directory.into(),
            transport: "acp".into(), harness: if id == "a" { "claude" } else { "codex" }.into(), ..Default::default()
        });
    }
    let mut list = BuildList::new(SessionQuery::default());
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 620.0);
    ui.frame(&frame, &mut |ui| { list.draw(ui, &store); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "One").is_some());
    assert!(testing::find(&ui, Role::Button, "Two").is_some());
    list.sync_route(&crate::parse("/sessions?group=machine&project=Two").unwrap());
    ui.frame(&frame, &mut |ui| { list.draw(ui, &store); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "fixture-b").is_some());
    assert!(testing::find(&ui, Role::Button, "fixture-a").is_none());
    assert!(testing::find(&ui, Role::Label, "Second session").is_some());
    assert!(testing::find(&ui, Role::Label, "First session").is_none());
    let press = |ui: &mut Ui, list: &mut BuildList, name| {
        let button = testing::find(ui, Role::Button, name).unwrap();
        let mut build = |ui: &mut Ui| { list.draw(ui, &store); };
        testing::click(ui, f64::from(button.x + button.w / 2.0), f64::from(button.y + button.h / 2.0), &mut build);
        testing::frame(ui, &[], &mut build);
    };
    press(&mut ui, &mut list, "fixture-b");
    assert!(testing::find(&ui, Role::Label, "Second session").is_none());
    list.sync_route(&crate::parse("/sessions?group=machine&on=fixture-b&by=codex&find=SECOND").unwrap());
    ui.frame(&frame, &mut |ui| { list.draw(ui, &store); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Second session").is_some());
    press(&mut ui, &mut list, "Show all");
    assert!(list.query.on.is_none());
    assert!(list.query.by.is_none());
    assert!(list.query_changed());
    assert_eq!(list.query.find.as_deref(), Some("SECOND"));
}
