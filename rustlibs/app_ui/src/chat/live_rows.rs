use app_core::conversation::{Attachment, Kind, MarkdownBand, PREWARM_ROWS_PER_EDGE, Row};
use app_core::store::Store;
use pxui::images::Images;
use pxui::ui::{Menu, MenuContext, MenuItem, Node, SectionList, SectionPart};
use pxui::{Button, Handle, ImageStyle, Label, Point, Ui};

use super::{markdown, panels, END_LINE, END_TOLERANCE, REPLY_TEXT, ROW_ESTIMATE};
use crate::{Route, SessionQuery};

pub enum MessageAction {
    Quote(Box<str>),
    Fork,
    Retry { text: Box<str>, files: Option<Box<app_core::prompt::RecordedFiles>> },
}

pub struct LiveRows {
    list: Option<Handle>,
    mounted: std::ops::Range<usize>,
    viewport_height: f32,
    warmed: Option<(std::ops::Range<usize>, f32)>,
    filter_subagent: bool,
    tail: Option<Handle>,
    text: Option<Handle>,
    follow: bool,
    reveal: bool,
    earliest: Option<u64>,
    prepended: usize,
    indexed: Option<(usize, usize)>,
    selection_revision: u64,
    subagent: String,
    indices: Vec<usize>,
    hidden: bool,
    visible_indices: Vec<usize>,
    redraw: bool,
    expanded: Vec<u64>,
    preview: Option<(u64, usize)>,
    file: Option<Box<str>>,
    action_menu: Option<(u64, Point)>,
    content_menu: Option<markdown::CopyMenu>,
    external_link: Option<Box<str>>,
    action: Option<MessageAction>,
    quote: bool,
    fork: bool,
    retry: bool,
    retry_images: bool,
    progress_since: Option<f64>,
    progress_step: String,
}

impl Default for LiveRows {
    fn default() -> Self {
        Self {
            list: None,
            mounted: 0..0,
            viewport_height: 0.0,
            warmed: None,
            filter_subagent: false,
            tail: None,
            text: None,
            follow: true,
            reveal: true,
            earliest: None,
            prepended: 0,
            indexed: None,
            selection_revision: 0,
            subagent: String::new(),
            indices: Vec::new(),
            hidden: false,
            visible_indices: Vec::new(),
            redraw: false,
            expanded: Vec::new(),
            preview: None,
            file: None,
            action_menu: None,
            content_menu: None,
            external_link: None,
            action: None,
            quote: false,
            fork: false,
            retry: false,
            retry_images: false,
            progress_since: None,
            progress_step: String::new(),
        }
    }
}

impl LiveRows {
    pub fn set_progress(&mut self, progress: Option<(f64, &str)>) {
        self.progress_since = progress.map(|(since, _)| since);
        if let Some((_, step)) = progress.filter(|(_, step)| *step != self.progress_step) {
            self.progress_step.clear();
            self.progress_step.push_str(step);
        }
    }

    pub fn take_file(&mut self) -> Option<Box<str>> {
        self.file.take()
    }

    pub fn take_external_link(&mut self) -> Option<Box<str>> { self.external_link.take() }

    pub fn allow_message_actions(&mut self, quote: bool, fork: bool, retry: bool, retry_images: bool) {
        self.quote = quote;
        self.fork = fork;
        self.retry = retry;
        self.retry_images = retry_images;
    }

    pub fn take_message_action(&mut self) -> Option<MessageAction> {
        self.action.take()
    }

    #[cfg(feature = "fixtures")]
    pub fn perf_expand_tool(&mut self, id: u64) {
        self.expanded.push(id);
    }

    #[cfg(feature = "fixtures")]
    pub fn perf_open_row_menu(&mut self, id: u64) {
        self.action_menu = Some((id, Point::new(420.0, 180.0)));
    }

    pub fn invalidate_index(&mut self) {
        self.indexed = None;
        self.selection_revision = self.selection_revision.wrapping_add(1);
    }

    pub fn changed(&mut self) {
        // A first replay batch can replace a short cached transcript at the same length.
        if self
            .indexed
            .is_some_and(|(earlier, live)| earlier + live <= app_core::conversation::ROW_BATCH)
        {
            self.indexed = None;
        }
    }

    pub fn jump_to_latest(&mut self) {
        self.follow = true;
        self.reveal = true;
        self.prepended = 0;
    }

    pub fn prepare(&mut self, earlier: &[Row], rows: &[Row], subagent: &str) -> bool {
        let scope_changed = self.subagent != subagent;
        if scope_changed {
            self.subagent.clear();
            self.subagent.push_str(subagent);
            self.jump_to_latest();
            self.preview = None;
            self.action_menu = None;
            self.content_menu = None;
        }
        let earliest = earlier.first().or_else(|| rows.first()).map(|row| row.id);
        let old_head = std::mem::replace(&mut self.earliest, earliest);
        let added = old_head.filter(|old| !scope_changed && self.list.is_some()
            && earlier.first().is_some_and(|row| row.id < *old)).map_or(0, |old| {
            earlier.iter().take_while(|row| row.id < old).filter(|row| !row.hidden && row.subagent == subagent).count()
        });
        if added > 0 {
            self.follow = false;
            self.reveal = false;
            self.prepended += added;
        }
        if scope_changed || old_head.is_some_and(|id| Some(id) != earliest)
            || self.indexed.is_some_and(|(pages, live)| earlier.len() + rows.len() < pages + live)
        {
            self.selection_revision = self.selection_revision.wrapping_add(1);
        }
        let start = if let Some((pages, live)) = self.indexed.filter(|&(pages, live)| {
            !scope_changed && old_head == earliest && pages == earlier.len() && live <= rows.len()
        }) {
            pages + live
        } else {
            self.warmed = None;
            self.indices.clear();
            self.hidden = false;
            self.visible_indices.clear();
            0
        };
        self.indexed = Some((earlier.len(), rows.len()));
        let added_rows = earlier[start.min(earlier.len())..].iter().chain(&rows[start.saturating_sub(earlier.len())..]);
        for (i, row) in (start..).zip(added_rows) {
            if row.hidden {
                if !self.hidden {
                    self.warmed = None;
                    self.visible_indices.extend(0..i);
                    self.hidden = true;
                }
            } else {
                if self.hidden { self.visible_indices.push(i); }
                if row.subagent == subagent { self.indices.push(i); }
            }
        }
        added > 0
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        earlier: &[Row],
        rows: &[Row],
        images: &Images,
        store: &Store,
        sub: Option<(&str, &str, &SessionQuery)>,
    ) -> Option<Route> {
        let filtered = sub.is_some();
        if self.filter_subagent != filtered {
            self.filter_subagent = filtered;
            self.warmed = None;
        }
        let indices = std::mem::take(if filtered { &mut self.indices } else { &mut self.visible_indices });
        let indexed = filtered || self.hidden;
        let count = if indexed { indices.len() } else { earlier.len() + rows.len() };
        let at = |i| {
            let index = if indexed { indices[i] } else { i };
            earlier
                .get(index)
                .unwrap_or_else(|| &rows[index - earlier.len()])
        };
        self.mounted = count..0;
        self.tail = None;
        self.text = None;
        let mut route = None;
        if let Some(list) = self.list.filter(|_| self.prepended != 0) {
            ui.keep_scroll_on_prepend(&list, std::mem::take(&mut self.prepended));
        }
        self.reveal = false;
        let list = ui.section_list(
            "thread",
            &SectionList::new(count)
                .row_h(ROW_ESTIMATE)
                .measured()
                .follow_end(self.follow)
                .overlay_scrollbar()
                .trail(if count == 0 && self.progress_since.is_some() { END_LINE + 24.0 } else { END_LINE }),
            &|i| at(i).id as i64,
            &mut |ui, part, _| match part {
                SectionPart::Row(i) => {
                    self.mounted.start = self.mounted.start.min(i);
                    self.mounted.end = i + 1;
                    if let Some(next) = self.row(ui, at(i), images, store, sub) {
                        route = Some(next);
                    }
                    if i + 1 == count { draw_progress(ui, self.progress_since, &self.progress_step); }
                }
                SectionPart::Trailing => {
                    if count == 0 { draw_progress(ui, self.progress_since, &self.progress_step); }
                    self.tail = Some(ui.node("end", Node::DEFAULT.h_px(END_LINE)))
                }
                _ => {}
            },
        );
        markdown::copy_selected_rows(ui, &list.handle, count, self.selection_revision, &mut self.content_menu, &mut |i, write| {
            let row = at(i);
            markdown::write_row_text(row, self.expanded.contains(&row.id), write);
        });
        if let Some((id, point)) = self.action_menu {
            if let Some(row) = earlier.iter().chain(rows).find(|row| row.id == id) {
                self.row_menu(ui, row, point, earlier, rows);
            } else {
                self.action_menu = None;
            }
        }
        if let Some(open) = self.content_menu.as_ref().and_then(|menu| menu.draw(ui)) {
            let menu = self.content_menu.take().unwrap();
            if open {
                match menu.open {
                    Some(markdown::OpenContent::Web) => self.external_link = Some(menu.text),
                    Some(markdown::OpenContent::File) => self.file = Some(menu.text),
                    Some(markdown::OpenContent::Session) => route = crate::parse(&menu.text).ok(),
                    None => {}
                }
            }
        }
        if filtered { self.indices = indices; } else { self.visible_indices = indices; }
        self.list = Some(list.handle);
        if !self.follow
            && ui
                .button("latest", "Jump to latest", &Button::DEFAULT)
                .clicked
        {
            self.jump_to_latest();
        }
        if let Some((id, index)) = self.preview {
            if let Some(file) = earlier
                .iter()
                .chain(rows)
                .find(|r| r.id == id)
                .and_then(|row| row.image.iter().chain(&row.attachments).nth(index))
            {
                let pixels = pixels(images, file, ui.view_size().width.max(126.0));
                if panels::quick_look(ui, pixels.as_ref()) {
                    self.preview = None;
                }
            } else {
                self.preview = None;
            }
        }
        route
    }

    pub fn finish(&mut self, ui: &Ui) -> bool {
        let Some(list) = self.list else { return false };
        let rect = ui.rect(&list);
        self.viewport_height = rect.h;
        if rect.h <= 0.0 {
            return false;
        }
        let at_end = self.tail.is_some_and(|tail| {
            let end = ui.rect(&tail);
            end.h > 0.0 && end.y + end.h <= rect.y + rect.h + END_TOLERANCE
        });
        let previous = self.follow;
        if !self.reveal {
            self.follow = at_end;
        }
        std::mem::take(&mut self.redraw) || self.reveal || previous != self.follow
    }

    pub fn prewarm(&mut self, earlier: &[Row], rows: &[Row], width: f32,
        send: impl FnOnce(f32, MarkdownBand) -> bool,
    ) {
        if self.mounted.is_empty() || self.viewport_height <= 0.0 {
            return;
        }
        let indices = if self.filter_subagent { Some(&self.indices) } else { self.hidden.then_some(&self.visible_indices) };
        let count = indices.map_or(earlier.len() + rows.len(), Vec::len);
        let mounted = self.mounted.start.min(count)..self.mounted.end.min(count);
        let fringe = ((2.0 * self.viewport_height / ROW_ESTIMATE).ceil() as usize).min(PREWARM_ROWS_PER_EDGE);
        let band = mounted.start.saturating_sub(fringe)..(mounted.end + fringe).min(count);
        let old = self.warmed.as_ref().filter(|(_, old_width)| *old_width == width).map(|(old, _)| old);
        if old == Some(&band) {
            return;
        }
        let mut markdown = [const { None }; 2 * PREWARM_ROWS_PER_EDGE];
        let mut used = 0;
        let uncovered = |edge: std::ops::Range<usize>| {
            let start = old.map_or(edge.end, |old| old.start.min(edge.end));
            let end = old.map_or(edge.end, |old| old.end.max(edge.start));
            (edge.start..start).chain(end..edge.end)
        };
        let above = uncovered(band.start..mounted.start).rev();
        let below = uncovered(mounted.end..band.end);
        for index in above.chain(below) {
            let index = indices.map_or(index, |indices| indices[index]);
            let row = earlier.get(index).unwrap_or_else(|| &rows[index - earlier.len()]);
            if let Some(value) = &row.markdown {
                markdown[used] = Some(value.clone());
                used += 1;
            }
        }
        if used == 0 || send(width, markdown) {
            self.warmed = Some((band, width));
        }
    }

    pub fn text_width(&self, ui: &Ui) -> Option<f32> {
        let width = self.text.map(|text| ui.rect(&text).w)
            .or_else(|| self.list.map(|list| ui.rect(&list).w - 32.0))?;
        (width.is_finite() && width > 0.0).then_some(width)
    }

    fn row_menu(&mut self, ui: &mut Ui, row: &Row, point: Point, earlier: &[Row], rows: &[Row]) {
        let message = matches!(row.kind, Kind::Agent | Kind::User);
        let retry = (message && self.retry).then(|| retry_prompt(earlier, rows, row, self.retry_images)).flatten();
        let expanded = self.expanded.contains(&row.id);
        let mut items = [MenuItem::new("Copy row"); 4];
        let mut actions = [0; 4];
        let mut count = 1;
        for (enabled, action, label) in [
            (message && self.quote, 1, "Quote in reply"),
            (message && self.fork, 2, "Fork conversation"),
            (retry.is_some(), 3, "Retry last message"),
            (matches!(row.kind, Kind::Tool | Kind::Thought), 4, if expanded { "Collapse" } else { "Expand" }),
        ] {
            if enabled {
                items[count] = MenuItem::new(label);
                actions[count] = action;
                count += 1;
            }
        }
        let selection = ui.menu("message-context", point, &items[..count], &Menu::DEFAULT.context(MenuContext::DEFAULT).name("Message actions"));
        match selection.chosen.map(|i| actions[i]) {
            Some(0) => {
                let text = if row.kind == Kind::Tool || row.text.is_empty() { &row.title } else { &row.text };
                let _ = ui.request_clipboard_write(text);
            }
            Some(1) => self.action = Some(MessageAction::Quote(row.text.as_str().into())),
            Some(2) => self.action = Some(MessageAction::Fork),
            Some(3) => self.action = retry.map(|prompt| MessageAction::Retry {
                text: prompt.text.as_str().into(), files: prompt.recorded_files.clone(),
            }),
            Some(4) => self.toggle_row(row.id),
            _ => {}
        }
        if selection.dismissed || selection.chosen.is_some() { self.action_menu = None; }
    }

    fn toggle_row(&mut self, id: u64) {
        self.redraw = true;
        if let Some(i) = self.expanded.iter().position(|expanded| *expanded == id) {
            self.expanded.swap_remove(i);
        } else {
            self.expanded.push(id);
        }
    }

    fn row(
        &mut self,
        ui: &mut Ui,
        row: &Row,
        images: &Images,
        store: &Store,
        sub: Option<(&str, &str, &SessionQuery)>,
    ) -> Option<Route> {
        let mut route = None;
        let handle = ui.column(
            Node::column()
                .flags(super::CONTEXT_HIT)
                .pad_x(16.0)
                .pad_y(super::ROW_PADDING_Y)
                .gap(3.0),
            |ui| {
                match row.kind {
                    Kind::User => {
                        let label = super::rows::user(ui, &row.text);
                        markdown::select_text(ui, &row.text, &label, Some(0), &mut self.content_menu);
                    }
                    Kind::Thought if !self.expanded.contains(&row.id) => {
                        markdown::selectable_label(ui, &row.text, REPLY_TEXT.lines(2), Some(0), &mut self.content_menu);
                    }
                    Kind::Tool => {
                        let expanded = self.expanded.iter().position(|id| *id == row.id);
                        ui.row(Node::row().gap(8.0), |ui| {
                            ui.label(super::rows::tool_status(&row.status), Label::CAPTION);
                            let title = if row.title.is_empty() {
                                "Tool"
                            } else {
                                &row.title
                            };
                            let button = ui.button("tool", title, &Button::DEFAULT);
                            if button.clicked { self.toggle_row(row.id); }
                            if let Some(point) = super::context_point(ui, &button.handle) {
                                self.action_menu = Some((row.id, point));
                            }
                        });
                        if expanded.is_some() {
                            for (i, path) in row.diffs.iter().enumerate() {
                                ui.id(i as u64, |ui| {
                                    if let Some(menu) = markdown::copy_label(ui, path, Label::CAPTION, "Copy path") {
                                        self.content_menu = Some(menu);
                                    }
                                });
                            }
                            if let Some(cell) = &row.cell {
                                let mut offset = 0;
                                let mut select = |ui: &mut Ui, text: &str| {
                                    markdown::selectable_label(ui, text, Label::MONO.wrap().grow(), Some(offset), &mut self.content_menu);
                                    if !text.is_empty() { offset += text.len() + 1; }
                                };
                                if !cell.source.is_empty() {
                                    ui.label("Script", Label::CAPTION.bold());
                                    select(ui, &cell.source);
                                    if ui.button("copy-script", "Copy script", &Button::DEFAULT).clicked {
                                        let _ = ui.request_clipboard_write(&cell.source);
                                    }
                                }
                                for result in [&cell.output, &cell.result, &cell.error].into_iter().filter(|text| !text.is_empty()) {
                                    select(ui, result);
                                }
                                for (_, call) in &cell.calls {
                                    ui.label(&call.title, Label::CAPTION.bold());
                                    ui.label(super::rows::tool_status(&call.status), Label::CAPTION);
                                    if !call.text.is_empty() {
                                        select(ui, &call.text);
                                    }
                                }
                            } else if !row.text.is_empty() {
                                markdown::selectable_label(ui, &row.text, Label::MONO.wrap().grow(), Some(0), &mut self.content_menu);
                            }
                        }
                    }
                    Kind::Subagent => {
                        ui.label(&row.title, Label::CAPTION.bold());
                        ui.label(&row.status, Label::CAPTION);
                        if let Some((machine, id, filters)) = sub {
                            if !row.target.is_empty()
                                && ui.button("open", "Open", &Button::DEFAULT).clicked
                            {
                                route = Some(Route::Session {
                                    machine: machine.into(),
                                    id: id.into(),
                                    filters: SessionQuery {
                                        sub: Some(row.target.as_str().into()),
                                        review: false,
                                        file: None,
                                        ..filters.clone()
                                    },
                                });
                            }
                        }
                    }
                    _ => {
                        if !row.title.is_empty() {
                            ui.label(&row.title, Label::CAPTION.bold());
                        }
                        if let Some(text) = &row.markdown {
                            let card_label = if row.kind == Kind::Rich { "Build" } else { "Session" };
                            let files = sub.and_then(|(node, id, _)| store.session(node, id))
                                .is_some_and(|chat| chat.reachable && chat.archived_at.is_none());
                            let mut links = markdown::Links { files, row_selection: true, ..Default::default() };
                            markdown::draw(ui, text, store, card_label, &mut links);
                            route = links.route;
                            if let Some(file) = links.file { self.file = Some(file); }
                            if let Some(menu) = links.copy { self.content_menu = Some(menu); }
                        } else if !row.text.is_empty() {
                            self.text = Some(markdown::selectable_label(ui, &row.text, REPLY_TEXT, Some(0), &mut self.content_menu));
                        }
                    }
                }
                if matches!(row.kind, Kind::Agent | Kind::User) && !row.text.is_empty() {
                    let menu = ui.button("message-actions", "…", &Button::DEFAULT.name("Message actions"));
                    if menu.clicked || menu.secondary {
                        let rect = ui.rect(&menu.handle);
                        self.action_menu = Some((row.id, Point::new(rect.x, rect.y + rect.h)));
                        self.redraw = true;
                    }
                }
                for (i, file) in row.image.iter().chain(&row.attachments).enumerate() {
                    ui.id(i as u64, |ui| {
                        let mut draw = |ui: &mut Ui| {
                            if row.initial_prompt {
                                ui.label(&file.name, Label::CAPTION);
                            }
                            if let Some(image) = pixels(images, file, 126.0) {
                                let _ = ui.image(
                                    "attachment",
                                    &file.name,
                                    &image,
                                    &ImageStyle::DEFAULT.w_px(126.0).h_px(64.0),
                                );
                                let label = if row.initial_prompt { "Quick Look" } else { &file.name };
                                if ui.button("preview", label, &Button::DEFAULT).clicked {
                                    self.preview = Some((row.id, i));
                                }
                            } else if !row.initial_prompt {
                                if let Some(size) = file.size {
                                    ui.label_fmt(format_args!("{} · {} bytes", file.name, size), Label::CAPTION);
                                } else {
                                    ui.label(&file.name, Label::CAPTION);
                                }
                            }
                        };
                        if row.initial_prompt {
                            ui.row(Node::row().h_px(64.0).gap(8.0), draw);
                        } else {
                            draw(ui);
                        }
                    });
                }
            },
        );
        if let Some(point) = super::context_point(ui, &handle).filter(|_| !row.text.is_empty() || !row.title.is_empty()) {
            self.action_menu = Some((row.id, point));
        }
        route
    }
}

fn retry_prompt<'a>(earlier: &'a [Row], rows: &'a [Row], reply: &Row, images: bool) -> Option<&'a Row> {
    let last = |kind| earlier.iter().chain(rows).rfind(|row| row.kind == kind && row.subagent.is_empty());
    if last(Kind::Agent)?.id != reply.id { return None; }
    let prompt = last(Kind::User)?;
    if let Some(files) = &prompt.recorded_files {
        (!files.requires_image || images).then_some(prompt)
    } else {
        (prompt.image.is_none() && prompt.attachments.is_empty() && !prompt.text.trim().is_empty()).then_some(prompt)
    }
}

fn draw_progress(ui: &mut Ui, since: Option<f64>, step: &str) {
    if let Some(since) = since {
        ui.row(Node::row().gap(8.0).pad_x(16.0), |ui| {
            if step == "Pending" {
                ui.label(step, Label::CAPTION);
            } else {
                super::working(ui, since, step);
            }
        });
    }
}

fn pixels(images: &Images, file: &Attachment, width: f32) -> Option<pxui::Image> {
    let id = u64::from_str_radix(file.sha.get(..16)?, 16).ok()?;
    images.get((id as usize).max(1), &file.sha, width, None)
}

#[cfg(test)]
#[test]
fn subagent_index_refreshes_after_a_cached_replay_and_scope_change() {
    let mut decoder = app_core::conversation::Conversation::default();
    for (seq, sub) in [(1, ""), (2, "helper"), (3, "other"), (4, "helper")] {
        let event = format!(
            r#"{{"seq":{seq},"kind":"agent_message_chunk","payload":{{"_subagent":"{sub}","text":{{"text":"fixture"}}}}}}"#
        );
        decoder.ingest(event.as_bytes()).unwrap();
    }
    let mut rows = decoder.rows().to_vec();
    let mut view = LiveRows::default();
    view.prepare(&[], &rows, "helper");
    assert_eq!(view.indices, [1, 3]);
    rows.swap(0, 1);
    view.changed();
    view.prepare(&[], &rows, "helper");
    assert_eq!(view.indices, [0, 3]);
    view.prepare(&[], &rows, "");
    assert_eq!(view.indices, [1]);
}

#[cfg(test)]
#[test]
fn transcript_index_extends_appends_and_rebuilds_after_replacement() {
    let rows = |id| Row { id, ..Row::default() };
    let mut live: Vec<_> = (3..=10_000).map(rows).collect();
    let earlier = [rows(1), rows(2)];
    let mut view = LiveRows::default();
    view.prepare(&earlier, &live, "");
    assert_eq!(view.indices.len(), 10_000);

    live.push(Row { hidden: true, ..rows(10_001) });
    live.push(Row { subagent: "helper".into(), ..rows(10_002) });
    view.changed();
    view.prepare(&earlier, &live, "");
    assert_eq!(view.indices.len(), 10_000);
    assert_eq!(view.visible_indices.len(), 10_001);
    assert_eq!(view.visible_indices.last(), Some(&10_001));

    live[1].subagent = "helper".into();
    view.invalidate_index();
    view.prepare(&earlier, &live, "helper");
    assert_eq!(view.indices, [3, 10_001]);
    view.prepare(&earlier[..1], &live, "helper");
    assert_eq!(view.indices, [2, 10_000]);
}

#[cfg(test)]
#[test]
fn earlier_and_live_rows_share_the_keyed_transcript() {
    use pxui::{testing, Size};
    let earlier = [Row {
        id: 2,
        kind: Kind::Agent,
        text: "Earlier reply".into(),
        ..Row::default()
    }];
    let live = [Row {
        id: 12,
        kind: Kind::User,
        text: "Live prompt".into(),
        ..Row::default()
    }];
    let mut view = LiveRows::default();
    let images = Images::default();
    let filters = SessionQuery::default();
    view.prepare(&earlier, &live, "");
    let mut build = |ui: &mut Ui| {
        ui.column(Node::column().h(Size::Grow), |ui| {
            view.draw(
                ui,
                &earlier,
                &live,
                &images,
                &Store::default(),
                Some(("peer", "chat", &filters)),
            );
        });
    };
    let ui = pxui::doc::frames(2, &mut build);
    assert!(testing::find(&ui, pxui::Role::Label, "Earlier reply").is_some());
    assert!(testing::find(&ui, pxui::Role::Label, "Live prompt").is_some());
}

#[cfg(test)]
#[test]
fn live_progress_follows_the_last_message() {
    use pxui::{testing, Role, Size};
    let rows = [
        Row { id: 1, kind: Kind::User, text: "First prompt".into(), ..Row::default() },
        Row { id: 2, kind: Kind::Agent, text: "Latest reply".into(), ..Row::default() },
    ];
    let mut view = LiveRows::default();
    view.prepare(&[], &rows, "");
    view.set_progress(Some((0.0, "Working")));
    let images = Images::default();
    let store = Store::default();
    let ui = pxui::doc::frames(2, &mut |ui| {
        ui.column(Node::column().h(Size::Grow), |ui| {
            view.draw(ui, &[], &rows, &images, &store, None);
        });
    });
    let reply = testing::find(&ui, Role::Label, "Latest reply").unwrap();
    let progress = testing::find(&ui, Role::Label, "Working").unwrap();
    assert!(progress.y >= reply.y + reply.h);
}

#[cfg(test)]
#[test]
fn live_rows_follow_growth_until_the_reader_scrolls_up() {
    use pxui::{FrameIn, Size};
    let images = Images::default();
    let row = |id| Row {
        id,
        kind: Kind::Agent,
        text: "A reply with a variable height. ".repeat((id as usize % 5) + 1),
        ..Row::default()
    };
    let mut rows: Vec<_> = (1..=10_000).map(row).collect();
    let mut view = LiveRows::default();
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    let render = |view: &mut LiveRows, ui: &mut Ui, rows: &[Row]| {
        view.prepare(&[], rows, "");
        let mut builds = 0;
        ui.frame(&FrameIn::new(500.0, 300.0), &mut |ui| {
            builds += 1;
            ui.column(Node::column().h(Size::Grow), |ui| {
                view.draw(ui, &[], rows, &images, &Store::default(), None);
            });
        })
        .unwrap();
        view.finish(ui);
        builds
    };
    let assert_tail = |view: &LiveRows, ui: &Ui| {
        let tail = ui.rect(&view.tail.unwrap());
        let list = ui.rect(&view.list.unwrap());
        assert!((tail.y + tail.h - list.y - list.h).abs() < 0.1);
    };
    render(&mut view, &mut ui, &rows);
    render(&mut view, &mut ui, &rows);
    let offset = ui.scroll(&view.list.unwrap()).settled;
    assert!(offset > 1_000.0);
    rows.last_mut().unwrap().text.push_str(&"More of the same reply. ".repeat(12));
    view.changed();
    assert_eq!(render(&mut view, &mut ui, &rows), 1, "growing the last row");
    assert_tail(&view, &ui);
    rows.push(row(10_001));
    view.changed();
    assert_eq!(render(&mut view, &mut ui, &rows), 1, "appending a row");
    assert_tail(&view, &ui);
    assert!(ui.scroll(&view.list.unwrap()).settled > offset);

    ui.set_scroll_offset(&view.list.unwrap(), 0.0);
    render(&mut view, &mut ui, &rows);
    assert!(!view.follow);
    rows.push(row(10_002));
    view.changed();
    render(&mut view, &mut ui, &rows);
    assert_eq!(ui.scroll(&view.list.unwrap()).settled, 0.0);
    view.jump_to_latest();
    render(&mut view, &mut ui, &rows);
    render(&mut view, &mut ui, &rows);
    assert!(ui.scroll(&view.list.unwrap()).settled > offset);
}

#[test]
fn history_prepend_retains_the_reading_row_at_the_same_offset() {
    use pxui::{FrameIn, Role, testing};
    let earlier = [
        Row { id: 2, kind: Kind::User, text: "A tall history row. ".repeat(12), ..Default::default() },
        Row { id: 3, kind: Kind::User, text: "Short history".into(), ..Default::default() },
    ];
    let rows: Vec<_> = (10..46).map(|id| Row {
        id, kind: Kind::User, text: format!("Message {id}"), ..Default::default()
    }).collect();
    let images = Images::default();
    let store = Store::default();
    let filters = SessionQuery::default();
    let mut view = LiveRows::default();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let render = |view: &mut LiveRows, ui: &mut Ui, history: &[Row]| {
        let prepended = view.prepare(history, &rows, "");
        ui.frame(&FrameIn::new(500.0, 300.0), &mut |ui| {
            ui.column(Node::column().h_px(240.0), |ui| {
                view.draw(ui, history, &rows, &images, &store, Some(("peer", "chat", &filters)));
            });
        }).unwrap();
        view.finish(ui);
        prepended
    };
    for _ in 0..3 { render(&mut view, &mut ui, &[]); }
    ui.set_scroll_offset(&view.list.unwrap(), 11.0);
    for _ in 0..2 { render(&mut view, &mut ui, &[]); }
    let reading = |ui: &Ui| testing::find(ui, Role::Label, "Message 11").map(|rect| rect.y);
    let before = reading(&ui).expect("message 11 is visible before the page arrives");
    assert!(render(&mut view, &mut ui, &earlier));
    assert_eq!(reading(&ui), Some(before));
    assert!(ui.scroll(&view.list.unwrap()).settled > 11.0, "the viewport moved with the reading row");
    assert!(!render(&mut view, &mut ui, &earlier));
    assert_eq!(reading(&ui), Some(before));
}

#[test]
fn recorded_cell_expands_source_results_and_nested_tool() {
    use pxui::{doc, testing, Role};
    let mut chat = app_core::conversation::Conversation::default();
    for event in [
        r#"{"seq":1,"kind":"tool_call","payload":{"toolCallId":"script-cell-fixture","status":"in_progress","title":"Execute","rawInput":{"code":"text(42)"}}}"#,
        r#"{"seq":2,"kind":"tool_call","payload":{"toolCallId":"child","title":"Read notes","_cell":"script-cell-fixture","status":"in_progress"}}"#,
        r#"{"seq":3,"kind":"tool_call_update","payload":{"toolCallId":"child","_cell":"script-cell-fixture","status":"completed","rawOutput":"Fixture notes"}}"#,
        r#"{"seq":4,"kind":"tool_call_update","payload":{"toolCallId":"script-cell-fixture","status":"completed","rawOutput":{"cell_id":"fixture","output":"42","result":{"ok":true}}}}"#,
    ] {
        chat.ingest(event.as_bytes()).unwrap();
    }
    assert_eq!(chat.rows().iter().filter(|row| !row.hidden).count(), 1);
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    let mut build = |ui: &mut Ui| { view.row(ui, &chat.rows()[0], &images, &store, None); };
    let mut ui = doc::frames(2, &mut build);
    assert!(testing::find(&ui, Role::Label, "Fixture notes").is_none());
    let expand = testing::find(&ui, Role::Button, "Execute").unwrap();
    testing::click(&mut ui, f64::from(expand.x + expand.w / 2.0), f64::from(expand.y + expand.h / 2.0), &mut build);
    testing::frame(&mut ui, &[], &mut build);
    for text in ["text(42)", "42\n{\"ok\":true}", "Fixture notes"] {
        assert!(testing::find(&ui, Role::Label, text).is_some(), "missing {text:?}");
    }
}

#[test]
fn message_menu_quotes_the_selected_history_row() {
    use pxui::{doc, testing, Role};
    let rows = [Row { id: 8, kind: Kind::Agent, text: "Selected historical reply".into(), ..Default::default() }];
    let mut view = LiveRows::default();
    view.allow_message_actions(true, true, true, true);
    let images = Images::default();
    let store = Store::default();
    let mut build = |ui: &mut Ui| { view.draw(ui, &rows, &[], &images, &store, None); };
    let mut ui = doc::frames(3, &mut build);
    let button = testing::find(&ui, Role::Button, "Message actions").unwrap();
    testing::click(&mut ui, f64::from(button.x + button.w / 2.0), f64::from(button.y + button.h / 2.0), &mut build);
    testing::frame(&mut ui, &[], &mut build);
    let quote = testing::find(&ui, Role::MenuItem, "Quote in reply").unwrap();
    testing::click(&mut ui, f64::from(quote.x + quote.w / 2.0), f64::from(quote.y + quote.h / 2.0), &mut build);
    assert!(matches!(view.take_message_action(), Some(MessageAction::Quote(text)) if text.as_ref() == "Selected historical reply"));
}

#[test]
fn chat_secondary_press_copies_the_nearest_content_or_the_message_row() {
    use pxui::{doc, testing, Role};
    let text = "Reply **here**\n\n[reference](https://example.invalid/docs)\n\n\x60\x60\x60\nfixture code\n\x60\x60\x60";
    let rows = [Row { id: 1, kind: Kind::Agent, text: text.into(), markdown: Some(std::sync::Arc::new(app_core::markdown::Markdown::parse(text, false, false))), ..Default::default() }];
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    let mut build = |ui: &mut Ui| { view.draw(ui, &[], &rows, &images, &store, None); };
    let mut ui = doc::frames(3, &mut build);
    for (caption, label, expected) in [
        ("Reply here", "Copy row", text),
        ("reference", "Copy link", "https://example.invalid/docs"),
        ("fixture code\n", "Copy code", "fixture code"),
    ] {
        let target = testing::find(&ui, Role::Label, caption).unwrap();
        super::context_click(&mut ui, target, &mut build);
        let item = testing::find(&ui, Role::MenuItem, label).unwrap();
        testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
        assert_eq!(ui.clipboard_request().map(str::trim), Some(expected));
    }
    super::select_read_only(&mut ui, "Reply here", 6, 10, &mut build);
    let reply = testing::find(&ui, Role::Label, "Reply here").unwrap();
    assert!(reply.h > 0.0, "styled reply needs a line box for pointer selection");
    super::context_click(&mut ui, reply, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Copy selection").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(ui.clipboard_request(), Some("here"));
    let link = testing::find(&ui, Role::Label, "reference").unwrap();
    super::context_click(&mut ui, link, &mut build);
    let item = testing::find(&ui, Role::MenuItem, "Open link").unwrap();
    testing::click(&mut ui, (item.x + item.w / 2.0).into(), (item.y + item.h / 2.0).into(), &mut build);
    assert_eq!(view.take_external_link().as_deref(), Some("https://example.invalid/docs"));
}

#[test]
fn transcript_selection_copies_rendered_blocks_and_streamed_rows() {
    use pxui::{Role, doc, testing};
    let mut first = Row { id: 1, text: "**First**\n\nSecond".into(), ..Default::default() };
    first.prepare_markdown(false);
    let last = std::cell::RefCell::new([Row { id: 2, text: "Streaming".into(), ..Default::default() }]);
    let mut view = LiveRows::default();
    let images = Images::default();
    let store = Store::default();
    let changed = std::cell::Cell::new(false);
    let mut build = |ui: &mut Ui| {
        let earlier = std::slice::from_ref(&first);
        let rows = last.borrow();
        if changed.replace(false) { view.changed(); }
        view.prepare(earlier, &*rows, "");
        view.draw(ui, earlier, &*rows, &images, &store, None);
    };
    let mut ui = doc::frames(3, &mut build);
    let start = testing::find(&ui, Role::Label, "First").unwrap();
    let end = testing::find(&ui, Role::Label, "Streaming").unwrap();
    super::drag_read_only(&mut ui, start, end, &mut build);
    last.borrow_mut()[0].text.push_str(" grows");
    changed.set(true);
    super::copy_read_only(&mut ui, &mut build);
    assert_eq!(ui.clipboard_request(), Some("First\nSecond\nStreaming"));
}

#[test]
fn retry_last_message_uses_the_parent_prompt_and_preserves_attachment_safety() {
    let mut prompt = Row { id: 1, kind: Kind::User, text: "Parent prompt".into(), ..Default::default() };
    let rows = [Row { id: 2, kind: Kind::Agent, text: "Reply".into(), ..Default::default() },
        Row { id: 3, kind: Kind::User, subagent: "helper".into(), text: "Helper prompt".into(), ..Default::default() }];
    assert_eq!(retry_prompt(std::slice::from_ref(&prompt), &rows, &rows[0], true).map(|row| row.text.as_str()), Some("Parent prompt"));
    assert!(retry_prompt(std::slice::from_ref(&prompt), &rows, &rows[1], true).is_none());
    prompt.image = Some(Attachment { sha: "a".repeat(64).into(), name: "Fixture".into(), size: Some(12), file: false });
    assert!(retry_prompt(&[prompt], &rows, &rows[0], true).is_none());
}

#[test]
fn legacy_wait_result_updates_the_cell_and_leaves_no_standalone_wait() {
    use pxui::{doc, testing, Role};
    let mut chat = app_core::conversation::Conversation::default();
    for event in [
        r#"{"seq":1,"kind":"tool_call","payload":{"toolCallId":"execute","title":"mcp__agentpack__execute","rawInput":{"code":"return 42"}}}"#,
        r#"{"seq":2,"kind":"tool_call_update","payload":{"toolCallId":"execute","status":"completed","rawOutput":{"cell_id":"old","running":true}}}"#,
        r#"{"seq":3,"kind":"tool_call","payload":{"toolCallId":"wait","title":"wait_cell","rawInput":{"cell_id":"old"}}}"#,
    ] {
        chat.ingest(event.as_bytes()).unwrap();
    }
    let mut view = LiveRows::default();
    view.expanded.push(1);
    let images = Images::default();
    let store = Store::default();
    let build = |view: &mut LiveRows, ui: &mut Ui, chat: &app_core::conversation::Conversation| {
        view.prepare(&[], chat.rows(), "");
        ui.column(Node::column().h(pxui::Size::Grow), |ui| {
            view.draw(ui, &[], chat.rows(), &images, &store, None);
        });
    };
    let mut ui = doc::frames(3, &mut |ui| build(&mut view, ui, &chat));
    assert!(testing::find(&ui, Role::Button, "wait_cell").is_some());
    chat.ingest(br#"{"seq":4,"kind":"tool_call_update","payload":{"toolCallId":"wait","status":"completed","rawOutput":{"cell_id":"old","output":"Archived output"}}}"#).unwrap();
    view.changed();
    testing::frame(&mut ui, &[], &mut |ui| build(&mut view, ui, &chat));
    assert!(testing::find(&ui, Role::Button, "wait_cell").is_none());
    assert!(testing::find(&ui, Role::Label, "Archived output").is_some());
}
