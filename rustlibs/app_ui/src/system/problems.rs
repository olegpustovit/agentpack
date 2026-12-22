//! Recorded problems, a group of Settings (web `ui/src/features/settings/diagnostics-pane.tsx`).
use super::ledger::{self, Line};
use crate::kit::{self, Level, Tone, BODY, META, S, TEXT2, TITLE};
use crate::SystemQuery;
use app_core::client::{Error, ErrorKind};
use app_core::readers::problems::{Change, Issue, Query, Status};
use pxui::geom::Edges;
use pxui::ui::{key_of, Align, Justify, Node, Size};
use pxui::{Handle, KeyCode, Label, Mods, Pressable, Role, Ui};

#[derive(Clone)]
pub enum Action {
    Read(Query),
    Change(Box<str>, Change),
}

/// A recorded problem with every word the page can show, prepared when it is read.
pub struct Problem {
    pub issue: Issue,
    /// "4 occurrences · 2 machines · 12 minutes ago"
    pub seen: Box<str>,
    pub count: Box<str>,
    pub machines: Box<str>,
    pub first: Box<str>,
    pub last: Box<str>,
    /// Each machine's name, and what it recorded.
    /// Each machine's name, node ID, and what it saw.
    pub counts: Vec<[Box<str>; 3]>,
}

pub enum Response {
    List(Vec<Problem>),
    Detail(Problem),
}

#[derive(Default)]
pub struct Problems {
    /// The open problems, which the closed group counts.
    open: Option<Result<Vec<Problem>, Error>>,
    open_count: Box<str>,
    /// Another list, or one problem.
    loaded: Option<(Query, Result<Response, Error>)>,
    shown: bool,
    linked: bool,
    /// The problem last looked at, marked in the list.
    last: Option<Box<str>>,
    sample: bool,
    resolution: Option<Resolution>,
    pending: Option<(Box<str>, Change)>,
    failed: Option<(Box<str>, Change, Error)>,
    action: Option<Action>,
}

struct Resolution {
    id: Box<str>,
    version: String,
    note: String,
    refused: bool,
    held: bool,
}

pub fn query_for(query: &SystemQuery) -> Query {
    match &query.issue {
        Some(id) => Query::Detail(id.clone()),
        None => Query::List(Status::from_query(query.status.as_deref())),
    }
}

impl Problems {
    pub fn take_action(&mut self) -> Option<Action> {
        self.action.take()
    }

    pub fn load(&mut self, query: Query, result: Result<Response, Error>) {
        if query == Query::List(Status::Open) {
            self.open = Some(result.map(|rows| match rows { Response::List(rows) => rows, Response::Detail(row) => vec![row] }));
            let count = self.open.as_ref().and_then(|rows| rows.as_ref().ok()).map_or(0, Vec::len);
            self.open_count = if count == 0 { "None".into() } else { format!("{count} open").into() };
        } else {
            self.loaded = Some((query, result));
        }
    }

    /// The open problems have been asked for and answered.
    pub(crate) fn ready(&self) -> bool { self.open.is_some() }

    pub fn begin(&mut self, id: Box<str>, change: Change) {
        self.failed = None;
        self.pending = Some((id, change));
    }

    pub fn finish(&mut self, id: &str, result: Result<Problem, Error>) {
        let Some((pending, change)) = self.pending.take() else {
            return;
        };
        if pending.as_ref() != id {
            self.pending = Some((pending, change));
            return;
        }
        match result {
            Ok(issue) => {
                self.resolution = None;
                self.action = Some(Action::Read(Query::List(Status::Open)));
                if matches!(&self.loaded, Some((Query::Detail(current), _)) if current.as_ref() == id) {
                    self.load(Query::Detail(pending), Ok(Response::Detail(issue)));
                }
            }
            Err(error) => self.failed = Some((pending, change, error)),
        }
    }

    /// Draws the group; `linked` opens it. Returns its head and where the person went.
    pub(crate) fn draw(&mut self, ui: &mut Ui, current: &SystemQuery, linked: bool) -> (Handle, Option<SystemQuery>) {
        self.shown |= linked && !self.linked;
        self.linked = linked;
        let mut next = None;
        let head = ledger::group(ui, "Problems", if self.open_any() { Line::Acts } else { Line::Plain }, |ui| {
            match &self.open {
                None => kit::working_line(ui),
                Some(Err(error)) => {
                    if show_failure(ui, "Couldn't load problems", error) { self.action = Some(Action::Read(Query::List(Status::Open))); }
                }
                Some(Ok(rows)) => ledger::row(ui, &self.open_count, "", if rows.is_empty() { Line::Plain } else { Line::Acts }, |ui| {
                    ui.row(kit::FIT.min_w(*kit::CTL).justify(Justify::End), |ui| {
                        if kit::word(ui, "problems-toggle", if self.shown { "Hide" } else { "Show" }).clicked { self.shown = !self.shown; }
                    });
                }),
            }
            if self.shown { next = if current.issue.is_some() { self.draw_detail(ui, current) } else { self.draw_list(ui, current) }; }
        });
        (head, next)
    }

    fn open_any(&self) -> bool { matches!(&self.open, Some(Ok(rows)) if !rows.is_empty()) }

    fn draw_list(&mut self, ui: &mut Ui, current: &SystemQuery) -> Option<SystemQuery> {
        const STATUSES: [Status; 4] = [Status::Open, Status::Resolved, Status::Ignored, Status::All];
        let filter = Status::from_query(current.status.as_deref());
        let index = STATUSES.iter().position(|status| *status == filter);
        let mut next = None;
        ui.column(Node::column().w(Size::Grow).gap(S[3]), |ui| {
            if let Some(chosen) = kit::words(ui, "issue-status", "Issue status", &["Open", "Resolved", "Ignored", "All"], index, *BODY).filter(|chosen| Some(*chosen) != index) {
                next = Some(SystemQuery { status: Some(STATUSES[chosen].query().into()), ..current.clone() });
            }
            let rows = if filter == Status::Open { self.open.as_ref().map(|rows| rows.as_ref().map(Vec::as_slice)) } else {
                self.loaded.as_ref().filter(|(query, _)| *query == Query::List(filter)).map(|(_, rows)| rows.as_ref().map(|rows| match rows {
                    Response::List(rows) => rows.as_slice(),
                    Response::Detail(_) => &[],
                }))
            };
            match rows {
                None => kit::working_line(ui),
                // The group's own line already says so.
                Some(Err(_)) if filter == Status::Open => (),
                Some(Err(error)) => {
                    if show_failure(ui, "Couldn't load diagnostic issues", error) { self.action = Some(Action::Read(Query::List(filter))); }
                }
                Some(Ok([])) => {
                    ui.row(Node::row().pad_y(S[2]), |ui| {
                        ui.label(match filter {
                            Status::Open => "No open problems.",
                            Status::Resolved => "No resolved problems.",
                            Status::Ignored => "No ignored problems.",
                            Status::All => "No recorded problems.",
                        }, BODY.color(TEXT2));
                    });
                }
                Some(Ok(rows)) => {
                    let list = ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.b(S[1])).role(Role::List), |ui| {
                        for row in rows {
                            let marked = self.last.as_ref() == Some(&row.issue.fingerprint);
                            let node = Node::column().w(Size::Grow).min_h(*kit::ROW_LIST).justify(Justify::Start).gap(S[0]).pad_x(*kit::MARGIN).pad_y(S[1]);
                            let press = kit::press(ui, key_of(0, &row.issue.fingerprint), &row.issue.title, node, &Pressable::DEFAULT.look(&kit::WASH).selected(marked), |ui, _| {
                                let weight = if marked { 600 } else { 400 };
                                ui.label(&row.issue.title, BODY.weight(weight).grow().ellipsis());
                                ui.label_fmt(format_args!("{} · {}", status(row.issue.status, row.issue.regressed), row.seen), META.weight(weight).grow().ellipsis());
                            });
                            if marked { kit::left_bar(ui, &press.handle, 3.0, kit::TEXT, 0.0); }
                            if press.clicked { next = Some(SystemQuery { issue: Some(row.issue.fingerprint.clone()), ..current.clone() }); }
                        }
                    });
                    ui.a11y_name(&list, "Diagnostic issues");
                }
            }
        });
        if let Some(id) = next.as_ref().and_then(|next| next.issue.as_ref()) { self.last = Some(id.clone()); }
        next
    }

    fn draw_detail(&mut self, ui: &mut Ui, current: &SystemQuery) -> Option<SystemQuery> {
        let selected = current.issue.as_deref();
        let mut next = None;
        ui.column(Node::column().w(Size::Grow).gap(S[4]), |ui| {
            if kit::button(ui, "issue-back", "Back to issues", Level::Ghost).clicked {
                self.resolution = None;
                self.last = selected.map(Into::into);
                next = Some(SystemQuery { issue: None, ..current.clone() });
            }
            match self.loaded.as_ref().filter(|(query, _)| matches!(query, Query::Detail(id) if selected == Some(id.as_ref()))) {
                Some((_, Ok(Response::Detail(problem)))) => {
                    detail(ui, problem, &mut self.resolution, &mut self.sample, &self.pending, &mut self.action);
                    if let Some((id, change, error)) = self.failed.as_ref().filter(|(id, _, _)| *id == problem.issue.fingerprint) {
                        if show_failure(ui, "Couldn't update the issue", error) { self.action = Some(Action::Change(id.clone(), change.clone())); }
                    }
                }
                Some((query, Err(error))) => {
                    if show_failure(ui, "Couldn't load the issue", error) { self.action = Some(Action::Read(query.clone())); }
                }
                _ => kit::working_line(ui),
            }
        });
        next
    }
}

fn status(status: Status, regressed: bool) -> &'static str {
    match status {
        Status::Open if regressed => "Regressed",
        Status::Open => "Open",
        Status::Resolved => "Resolved",
        Status::Ignored => "Ignored",
        Status::All => "All",
    }
}

/// A term and its value: a 120 px column of terms, stacked on a phone.
fn pair(ui: &mut Ui, label: &str, id: &str, value: &str) {
    let phone = kit::phone();
    let node = if phone { Node::column().gap(S[0]) } else { Node::row().gap(S[3]) };
    ui.id(key_of(0, label), |ui| {
        let row = ui.node("pair", node.w(Size::Grow));
        ui.within(&row, &mut |ui| {
            let term: Label = BODY.color(TEXT2);
            ui.label(label, if phone { term } else { term.w_px(120.0) });
            if id.is_empty() { ui.label(value, BODY.grow().wrap()); return; }
            ui.row(Node::row().w(Size::Grow).wrap().align(Align::Baseline), |ui| {
                ui.label(id, code());
                ui.label(value, *BODY);
            });
        });
    });
}

/// The web's `code`: an ID or a sample, in the face of code.
fn code() -> Label { META.color(kit::TEXT).font(kit::MONO) }

fn section(ui: &mut Ui, title: &str, mut f: impl FnMut(&mut Ui)) {
    ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[7])), |ui| {
        ui.label(title, TITLE.role(Role::Heading));
        ui.column(Node::column().w(Size::Grow).gap(S[2]).padding(Edges::ZERO.t(S[2])), |ui| f(ui));
    });
}

fn detail(ui: &mut Ui, problem: &Problem, resolution: &mut Option<Resolution>, sample: &mut bool, pending: &Option<(Box<str>, Change)>, action: &mut Option<Action>) {
    let issue = &problem.issue;
    ui.label(&issue.title, TITLE.grow().wrap().role(Role::Heading));
    let change = pending.as_ref().filter(|(id, _)| *id == issue.fingerprint).map(|(_, change)| change);
    let state = change.map_or(issue.status, Change::status);
    let (version, note): (&str, &str) = match change {
        Some(Change::Resolve { version, note }) => (version, note),
        Some(_) => ("", ""),
        None => (&issue.resolved_version, &issue.note),
    };
    ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
        pair(ui, "Status", "", status(state, issue.regressed && change.is_none()));
        for (label, value) in [
            ("Occurrences", problem.count.as_ref()), ("Machines", &problem.machines), ("First seen", &problem.first), ("Last seen", &problem.last),
            ("Fix version", version), ("Note", note),
        ] {
            if !value.is_empty() { pair(ui, label, "", value); }
        }
    });
    if let Some(form) = resolution.as_mut().filter(|form| form.id == issue.fingerprint && change.is_none()) {
        let (mut submit, mut cancel) = (false, false);
        ui.column(Node::column().w(Size::Grow).gap(if kit::phone() { S[5] } else { S[4] }), |ui| {
            let grab = !form.held;
            let fields = [("fix-version", "Fix version", "v0.14.2", 256, &mut form.version), ("fix-note", "Note (optional)", "", 4096, &mut form.note)];
            for (index, (key, label, placeholder, longest, value)) in fields.into_iter().enumerate() {
                ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                    ui.label(label, *META);
                    let field = kit::field(ui, key, value, &kit::Field { name: label, placeholder, grab: grab && index == 0, ..Default::default() });
                    if let Some(text) = field.changed {
                        *value = text.chars().take(longest).collect();
                        form.refused = false;
                    }
                    form.held |= field.focused;
                    submit |= field.focused && ui.key_pressed(KeyCode::Enter, Mods::NONE);
                });
                if index == 0 { ui.label("A new occurrence at or after this version reopens the issue.", META.grow().wrap()); }
            }
            if form.refused { ui.label("Enter the version containing the fix.", META.color(kit::DANGER)); }
            ui.row(Node::row().w(Size::Grow).justify(Justify::End).gap(S[2]), |ui| {
                cancel = kit::button(ui, "cancel-issue", "Cancel", Level::Ghost).clicked;
                submit |= kit::button(ui, "submit-issue", "Resolve issue", Level::Edge).clicked;
            });
        });
        let version = form.version.trim();
        form.refused |= submit && version.is_empty();
        if submit && !version.is_empty() && pending.is_none() {
            *action = Some(Action::Change(issue.fingerprint.clone(), Change::Resolve { version: version.into(), note: form.note.trim().into() }));
        }
        if cancel { *resolution = None; }
    } else {
        ui.row(Node::row().gap(S[4]).wrap(), |ui| {
            if state != Status::Resolved && kit::button(ui, "resolve-issue", "Resolve…", Level::Edge).clicked {
                *resolution = Some(Resolution { id: issue.fingerprint.clone(), version: String::new(), note: String::new(), refused: false, held: false });
                ui.request_frame();
            }
            let mut send = |change| if pending.is_none() { *action = Some(Action::Change(issue.fingerprint.clone(), change)); };
            if state != Status::Open && kit::button(ui, "reopen-issue", "Reopen", Level::Edge).clicked { send(Change::Reopen); }
            if state != Status::Ignored && kit::button(ui, "ignore-issue", "Ignore", Level::Ghost).clicked { send(Change::Ignore); }
        });
    }
    if !problem.counts.is_empty() {
        section(ui, "Machines", |ui| {
            for [name, node, seen] in &problem.counts { pair(ui, name, node, seen); }
        });
    }
    if let Some(event) = &issue.sample {
        ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
            let press = kit::press(ui, "sample", "Sample event", kit::FIT.align(Align::Center), &Pressable::DEFAULT, |ui, _| {
                let (size, w) = if kit::phone() { (14.0, 18.0) } else { (10.0, 15.0) };
                ui.label(if *sample { "▼" } else { "▶" }, META.size(size).color(kit::TEXT).font(kit::MONO).w_px(w).role(Role::Unknown));
                ui.label("Sample event", BODY.weight(500));
            });
            if press.clicked {
                *sample = !*sample;
                ui.request_frame();
            }
            if *sample {
                ui.row(Node::row().w(Size::Grow).align(Align::Baseline), |ui| {
                    ui.label("Fingerprint ", *META);
                    ui.label(&issue.fingerprint, code().color(TEXT2).grow().wrap_glyph());
                });
                ui.label(event, code().grow().wrap());
            }
        });
    }
    if !issue.recent_traces.is_empty() {
        section(ui, "Recent traces", |ui| { ui.column(Node::column().gap(S[1]), |ui| {
            for trace in &issue.recent_traces {
                let copy = kit::press(ui, key_of(0, trace), "Copy trace", kit::FIT, &Pressable::DEFAULT.look(&kit::WASH), |ui, _| { ui.label(trace, code().line_height(if kit::phone() { 25.5 } else { 20.3 })); });
                if copy.clicked { let _ = ui.request_clipboard_write(trace); }
            }
        }); });
    }
}

fn show_failure(ui: &mut Ui, message: &str, error: &Error) -> bool {
    if error.kind == ErrorKind::NeedsUpdate {
        ui.label("Needs update", *BODY);
        return false;
    }
    let retry = kit::banner(ui, "retry-problems", Tone::Danger, message, "Retry");
    crate::shell::copy_trace(ui, error.trace.as_deref());
    retry
}

#[cfg(any(test, feature = "fixtures"))]
pub fn fixture() -> Problem {
    use app_core::readers::problems::Occurrence;
    Problem {
        issue: Issue {
            fingerprint: "f".repeat(64).into(),
            title: "Project settings could not load".into(),
            count: 4,
            status: Status::Open,
            regressed: true,
            first_seen: "2026-12-20T11:53:00Z".into(),
            last_seen: "2026-12-22T01:04:00Z".into(),
            resolved_version: Box::default(),
            note: Box::default(),
            counts: vec![Occurrence { node_id: "fixture-peer".into(), count: 4, last_version: "v0.14.42".into() }],
            sample: None,
            recent_traces: vec!["a".repeat(32).into()],
        },
        seen: "4 occurrences · 1 machine · 2 hours ago".into(),
        count: "4".into(),
        machines: "Fixture peer".into(),
        first: "12/20/2026, 11:53:00 AM".into(),
        last: "12/22/2026, 1:04:00 AM".into(),
        counts: vec![["Fixture peer".into(), "fixture-peer".into(), " · 4 occurrences · v0.14.42".into()]],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pxui::{testing, FrameIn};

    fn ui() -> Ui {
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        ui
    }

    #[test]
    fn problems_list_selection_preserves_the_active_filter() {
        let mut model = Problems::default();
        let query = SystemQuery { status: Some("all".into()), ..Default::default() };
        model.load(Query::List(Status::Open), Ok(Response::List(Vec::new())));
        model.load(Query::List(Status::All), Ok(Response::List(vec![fixture()])));
        let mut ui = ui();
        ui.frame(&FrameIn::new(1200.0, 800.0), &mut |ui| { model.draw(ui, &query, true); }).unwrap();
        assert!(testing::find(&ui, Role::Label, "None").is_some());
        let issue = testing::find(&ui, Role::Button, "Project settings could not load").unwrap();
        let mut selection = None;
        super::super::fixtures::press(&mut ui, issue, &mut |ui| if let Some(next) = model.draw(ui, &query, true).1 { selection = Some(next); });
        let selected = selection.unwrap();
        assert_eq!(selected.issue, Some(fixture().issue.fingerprint));
        assert_eq!(selected.status, query.status);
    }

    #[test]
    fn problems_details_show_trace_and_restore_status_after_failure() {
        let mut model = Problems::default();
        let id = fixture().issue.fingerprint;
        let query = SystemQuery { issue: Some(id.clone()), ..Default::default() };
        model.load(Query::Detail(id.clone()), Ok(Response::Detail(fixture())));
        let mut ui = ui();
        for (state, expected) in ["Regressed", "Ignored", "Regressed"].into_iter().enumerate() {
            if state == 1 { model.begin(id.clone(), Change::Ignore); }
            if state == 2 { model.finish(&id, Err(ErrorKind::Unreachable.into())); }
            ui.frame(&FrameIn::new(1200.0, 800.0), &mut |ui| { model.draw(ui, &query, true); }).unwrap();
            assert!(testing::find(&ui, Role::Button, "Copy trace").is_some());
            assert!(testing::find(&ui, Role::Label, expected).is_some());
        }
        assert!(testing::find(&ui, Role::Button, "Resolve…").is_some());
        assert!(testing::find(&ui, Role::Button, "Retry").is_some());
    }
}
