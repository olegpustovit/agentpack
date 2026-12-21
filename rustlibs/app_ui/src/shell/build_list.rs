use app_core::store::{SessionRow, Store};
use pxui::ui::{SectionList, SectionPart, Node, int_key};
use pxui::{SearchField, Ui};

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
    closed: [bool; 128],
    visible_len: usize,
    visible_idx: [usize; MAX_VISIBLE],
    dirty: bool,
    pub pending_close: Option<usize>,
    pub(super) pending_open: Option<usize>,
}

impl BuildList {
    pub fn new(query: SessionQuery) -> Self {
        Self {
            query,
            group_by: GroupBy::Project,
            search: [0; 96],
            search_len: 0,
            closed: [false; 128],
            visible_len: 0,
            visible_idx: [0; MAX_VISIBLE],
            dirty: true,
            pending_close: None,
            pending_open: None,
        }
    }

    pub fn sync_route(&mut self, route: &Route) {
        match route {
            Route::Sessions { filters } | Route::Session { filters, .. } => {
                self.query = filters.clone();
                self.dirty = true;
            }
            _ => {}
        }
    }

    pub fn set_search_bytes(&mut self, bytes: &[u8]) {
        let len = bytes.len().min(self.search.len());
        self.search[..len].copy_from_slice(&bytes[..len]);
        self.search_len = len;
        self.dirty = true;
    }

    pub fn invalidate(&mut self) {
        self.closed.fill(false);
        self.pending_close = None;
        self.dirty = true;
    }

    pub fn apply_pending(&mut self) {
        if let Some(index) = self.pending_close.take() {
            if index < self.closed.len() {
                self.closed[index] = true;
                self.dirty = true;
            }
        }
    }

    fn rebuild(&mut self, store: &Store) {
        if !self.dirty {
            return;
        }
        self.visible_len = 0;
        let needle = &self.search[..self.search_len];
        for (index, row) in store.sessions.iter().enumerate() {
            let closed = row.closed_at.is_some() || self.closed.get(index).copied().unwrap_or(false);
            if self.query.view_history != closed {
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
            if !needle.is_empty() && !contains_insensitive(row.name.as_bytes(), needle) {
                continue;
            }
            if self.visible_len < MAX_VISIBLE {
                self.visible_idx[self.visible_len] = index;
                self.visible_len += 1;
            }
        }
        self.dirty = false;
    }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store) -> bool {
        self.rebuild(store);
        let mut dirty = false;
        let build_title = ui.label("Build", pxui::Label::TITLE);
        ui.a11y_name(&build_title, "Build list");
        let search_str = std::str::from_utf8(&self.search[..self.search_len]).unwrap_or("");
        let field = SearchField::DEFAULT.name("Search sessions").placeholder("Search");
        let search = ui.search_field("build-search", search_str, &field);
        if let Some(value) = search.changed {
            self.set_search_bytes(value.as_bytes());
            dirty = true;
        }
        let visible_len = self.visible_len;
        let list = SectionList::new(visible_len).row_h(40.0).overlay_scrollbar();
        let mut click_close = None;
        let mut click_open = None;
        ui.section_list("build-sessions", &list, &|i| i as i64, &mut |ui, part, _| {
            if let SectionPart::Row(i) = part {
                let index = self.visible_idx[i];
                let Some(row) = store.sessions.get(index) else { return };
                match draw_row(ui, row, i as i64) {
                    Some(RowAction::Open) => click_open = Some(index),
                    Some(RowAction::Close) => click_close = Some(index),
                    None => {}
                }
            }
        });
        if click_close.is_some() {
            self.pending_close = click_close;
            dirty = true;
        }
        self.pending_open = click_open;
        dirty
    }

    pub fn warm_scroll_frame(&mut self, ui: &mut Ui, store: &Store) {
        self.rebuild(store);
        let visible_len = self.visible_len;
        let list = SectionList::new(visible_len).row_h(40.0).overlay_scrollbar();
        ui.section_list("build-sessions", &list, &|i| i as i64, &mut |ui, part, _| {
            if let SectionPart::Row(i) = part {
                let index = self.visible_idx[i];
                if let Some(row) = store.sessions.get(index) {
                    let _ = draw_row(ui, row, i as i64);
                }
            }
        });
    }
}

fn contains_insensitive(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    hay.windows(needle.len()).any(|w| w.iter().zip(needle).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

enum RowAction {
    Open,
    Close,
}

fn draw_row(ui: &mut Ui, row: &SessionRow, row_key: i64) -> Option<RowAction> {
    let mut action = None;
    ui.row(Node::row().gap(6.0), |ui| {
        if row.conversation_state.as_ref() == "needs_you" {
            ui.label("Needs you", pxui::Label::CAPTION);
        }
        if ui.button(int_key(row_key, 3), row.name.as_ref(), &pxui::Button::DEFAULT).clicked {
            action = Some(RowAction::Open);
        }
        ui.label(row.harness.as_ref(), pxui::Label::CAPTION);
        if ui.button(int_key(row_key, 4), "Close", &pxui::Button::DEFAULT).clicked {
            action = Some(RowAction::Close);
        }
    });
    action
}
