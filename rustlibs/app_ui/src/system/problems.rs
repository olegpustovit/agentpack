use crate::SystemQuery;
use app_core::client::{Error, ErrorKind};
use app_core::readers::problems::{Change, Issue, Query, Response, Status};
use pxui::ui::Node;
use pxui::{Button, Label, Segment, Segmented, TextField, Ui};

#[derive(Clone)]
pub enum Action {
    Read(Query),
    Change(Box<str>, Change),
}

#[derive(Default)]
pub struct Problems {
    loaded: Option<(Query, Result<Response, Error>)>,
    resolution: Option<(Box<str>, String, String)>,
    pending: Option<(Box<str>, Change)>,
    failed: Option<(Box<str>, Change, Error)>,
    action: Option<Action>,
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
        self.loaded = Some((query, result));
    }

    pub fn begin(&mut self, id: Box<str>, change: Change) {
        self.failed = None;
        self.pending = Some((id, change));
    }

    pub fn finish(&mut self, id: &str, result: Result<Issue, Error>) {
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
                if matches!(&self.loaded, Some((Query::Detail(current), _)) if current.as_ref() == id)
                {
                    self.load(Query::Detail(pending), Ok(Response::Detail(issue)));
                }
            }
            Err(error) => self.failed = Some((pending, change, error)),
        }
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui, current: &SystemQuery) -> Option<SystemQuery> {
        ui.label("Problems", Label::TITLE);
        let filter = Status::from_query(current.status.as_deref());
        let selected = current.issue.as_deref();
        if selected.is_some() {
            if ui
                .button("issue-back", "Back to problems", &Button::DEFAULT)
                .clicked
            {
                self.resolution = None;
                return Some(SystemQuery {
                    issue: None,
                    ..current.clone()
                });
            }
        } else {
            const STATUSES: [Status; 4] =
                [Status::Open, Status::Resolved, Status::Ignored, Status::All];
            const LABELS: [Segment; 4] = [
                Segment::new("Open"),
                Segment::new("Resolved"),
                Segment::new("Ignored"),
                Segment::new("All"),
            ];
            let index = STATUSES.iter().position(|status| *status == filter);
            let choice = ui.segmented(
                "issue-status",
                &LABELS,
                index,
                &Segmented::DEFAULT.name("Problem status"),
            );
            if let Some(chosen) = choice.chosen.filter(|chosen| Some(*chosen) != index) {
                return Some(SystemQuery {
                    status: Some(STATUSES[chosen].query().into()),
                    ..current.clone()
                });
            }
        }
        let loaded = self.loaded.as_ref().filter(|(query, _)| match query {
            Query::List(status) => selected.is_none() && *status == filter,
            Query::Detail(id) => selected == Some(id.as_ref()),
        });
        match loaded {
            Some((_, Ok(Response::List(rows)))) => {
                if rows.is_empty() {
                    ui.label("No problems in this view", Label::BODY);
                }
                for issue in rows {
                    if ui
                        .button(
                            pxui::ui::key_of(0, &issue.fingerprint),
                            &issue.title,
                            &Button::DEFAULT,
                        )
                        .clicked
                    {
                        return Some(SystemQuery {
                            issue: Some(issue.fingerprint.clone()),
                            ..current.clone()
                        });
                    }
                    ui.label_fmt(
                        format_args!(
                            "{} · {} occurrences · {} machines",
                            status(issue.status, issue.regressed),
                            issue.count,
                            issue.counts.len()
                        ),
                        Label::CAPTION,
                    );
                }
            }
            Some((_, Ok(Response::Detail(issue)))) => {
                detail(
                    ui,
                    issue,
                    &mut self.resolution,
                    &self.pending,
                    &mut self.action,
                );
                if let Some((id, change, error)) = self
                    .failed
                    .as_ref()
                    .filter(|(id, _, _)| id == &issue.fingerprint)
                {
                    if show_failure(ui, "Couldn't update this problem", error) {
                        self.action = Some(Action::Change(id.clone(), change.clone()));
                    }
                }
            }
            Some((query, Err(error))) => {
                if show_failure(ui, "Couldn't load problems", error) {
                    self.action = Some(Action::Read(query.clone()));
                }
            }
            None => {
                ui.label("Loading problems…", Label::CAPTION);
            }
        }
        None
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

fn detail(
    ui: &mut Ui,
    issue: &Issue,
    resolution: &mut Option<(Box<str>, String, String)>,
    pending: &Option<(Box<str>, Change)>,
    action: &mut Option<Action>,
) {
    ui.label(&issue.title, Label::TITLE);
    let pending_here = pending.as_ref().filter(|(id, _)| id == &issue.fingerprint);
    let current = pending_here.map_or(issue.status, |(_, change)| change.status());
    ui.label_fmt(
        format_args!(
            "{} · {} occurrences",
            status(current, issue.regressed && pending_here.is_none()),
            issue.count
        ),
        Label::BODY,
    );
    ui.label_fmt(
        format_args!("First seen {}", issue.first_seen),
        Label::CAPTION,
    );
    ui.label_fmt(
        format_args!("Last seen {}", issue.last_seen),
        Label::CAPTION,
    );
    if !issue.resolved_version.is_empty() {
        ui.label_fmt(
            format_args!("Fix version {}", issue.resolved_version),
            Label::BODY,
        );
    }
    if !issue.note.is_empty() {
        ui.label(&issue.note, Label::BODY);
    }
    if pending_here.is_some() {
        ui.label("Saving change…", Label::CAPTION);
    } else if let Some((_, version, note)) = resolution
        .as_mut()
        .filter(|(id, _, _)| id == &issue.fingerprint)
    {
        field(ui, "fix-version", "Fix version", version);
        field(ui, "fix-note", "Note (optional)", note);
        let (version, note) = (version.trim(), note.trim());
        let invalid = version.is_empty() || version.len() > 256 || note.len() > 4096;
        if ui
            .button(
                "submit-issue",
                "Resolve issue",
                &Button::DEFAULT.disabled(invalid || pending.is_some()),
            )
            .clicked
        {
            *action = Some(Action::Change(
                issue.fingerprint.clone(),
                Change::Resolve {
                    version: version.into(),
                    note: note.into(),
                },
            ));
        }
        if ui
            .button("cancel-issue", "Cancel", &Button::DEFAULT)
            .clicked
        {
            *resolution = None;
        }
    } else {
        ui.row(Node::row().gap(8.0), |ui| {
            let button = Button::DEFAULT.disabled(pending.is_some());
            if issue.status != Status::Resolved
                && ui.button("resolve-issue", "Resolve…", &button).clicked
            {
                *resolution = Some((issue.fingerprint.clone(), String::new(), String::new()));
            }
            if issue.status != Status::Open && ui.button("reopen-issue", "Reopen", &button).clicked
            {
                *action = Some(Action::Change(issue.fingerprint.clone(), Change::Reopen));
            }
            if issue.status != Status::Ignored
                && ui.button("ignore-issue", "Ignore", &button).clicked
            {
                *action = Some(Action::Change(issue.fingerprint.clone(), Change::Ignore));
            }
        });
    }
    if !issue.counts.is_empty() {
        ui.label("Machines", Label::TITLE);
        for count in &issue.counts {
            ui.label_fmt(
                format_args!(
                    "{} · {} occurrences · {}",
                    count.node_id, count.count, count.last_version
                ),
                Label::BODY,
            );
        }
    }
    if !issue.recent_traces.is_empty() {
        ui.label("Recent traces", Label::TITLE);
        for trace in &issue.recent_traces {
            ui.row(Node::row().gap(8.0), |ui| {
                ui.label(trace, Label::MONO);
                if ui
                    .button(pxui::ui::key_of(0, trace), "Copy trace", &Button::DEFAULT)
                    .clicked
                {
                    let _ = ui.request_clipboard_write(trace);
                }
            });
        }
    }
}

fn field(ui: &mut Ui, key: &'static str, label: &'static str, value: &mut String) {
    ui.label(label, Label::BODY);
    if let Some(changed) = ui
        .text_field(key, value, &TextField::DEFAULT.name(label))
        .changed
    {
        value.clear();
        value.push_str(changed);
    }
}

fn show_failure(ui: &mut Ui, message: &str, error: &Error) -> bool {
    if error.kind == ErrorKind::NeedsUpdate {
        ui.label("Update the gateway to manage problems", Label::BODY);
        return false;
    }
    ui.label(message, Label::BODY);
    if let Some(trace) = &error.trace {
        ui.label(trace, Label::MONO);
    }
    ui.button("retry-problems", "Retry", &Button::DEFAULT)
        .clicked
}

#[cfg(any(test, feature = "fixtures"))]
pub fn fixture() -> Issue {
    use app_core::readers::problems::Occurrence;
    Issue {
        fingerprint: "f".repeat(64).into(),
        title: "Project settings could not load".into(),
        count: 4,
        status: Status::Open,
        regressed: true,
        first_seen: "2026-12-20 11:53 UTC".into(),
        last_seen: "2026-12-22 01:04 UTC".into(),
        resolved_version: Box::default(),
        note: Box::default(),
        counts: vec![Occurrence {
            node_id: "fixture-peer".into(),
            count: 4,
            last_version: "v0.14.42".into(),
        }],
        recent_traces: vec!["a".repeat(32).into()],
    }
}

#[cfg(test)]
#[test]
fn problems_list_selection_preserves_the_active_filter() {
    use pxui::{testing, Event, FrameIn, Role};

    let mut model = Problems::default();
    let issue = fixture();
    let id = issue.fingerprint.clone();
    let query = SystemQuery {
        status: Some("all".into()),
        ..Default::default()
    };
    model.load(Query::List(Status::All), Ok(Response::List(vec![issue])));
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    ui.frame(&frame, &mut |ui| {
        model.draw(ui, &query);
    })
    .unwrap();
    let issue = testing::find(&ui, Role::Button, "Project settings could not load").unwrap();
    let mut selection = None;
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event::pointer(
            kind,
            0,
            f64::from(issue.x + issue.w / 2.0),
            f64::from(issue.y + issue.h / 2.0),
        )];
        let frame = FrameIn::new(900.0, 900.0).events(&event);
        ui.frame(&frame, &mut |ui| {
            if let Some(next) = model.draw(ui, &query) {
                selection = Some(next);
            }
        })
        .unwrap();
    }
    let selected = selection.unwrap();
    assert_eq!(selected.issue, Some(id));
    assert_eq!(selected.status, query.status);
}

#[cfg(test)]
#[test]
fn problems_details_show_trace_and_restore_status_after_failure() {
    use pxui::{testing, FrameIn, Role};
    let mut model = Problems::default();
    let issue = fixture();
    let id = issue.fingerprint.clone();
    let query = SystemQuery {
        issue: Some(id.clone()),
        ..Default::default()
    };
    model.load(Query::Detail(id.clone()), Ok(Response::Detail(issue)));
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(900.0, 900.0);
    for (state, expected) in [(0, "Regressed"), (1, "Ignored"), (2, "Regressed")] {
        if state == 1 {
            model.begin(id.clone(), Change::Ignore);
        }
        if state == 2 {
            model.finish(&id, Err(ErrorKind::Unreachable.into()));
        }
        ui.frame(&frame, &mut |ui| {
            model.draw(ui, &query);
        })
        .unwrap();
        assert!(testing::find(&ui, Role::Button, "Copy trace").is_some());
        assert!(testing::find(&ui, Role::Label, &format!("{expected} · 4 occurrences")).is_some());
    }
    assert!(testing::find(&ui, Role::Button, "Resolve…").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
}
