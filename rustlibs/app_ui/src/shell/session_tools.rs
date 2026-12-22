//! Git and app controls for the checkout backing the selected chat.
use super::copy_trace;
use app_core::client::{Error, ErrorKind};
use app_core::readers::session_git::{web_url, AppLink, GitAction, GitResult, GitStatus};
use app_core::store::SessionRow;
use pxui::ui::{Node, Size};
use pxui::{AreaCallbacks, Button, Dialog, DialogButton, Label, TextArea, Ui};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub node: Box<str>,
    pub session: Box<str>,
    pub directory: Box<str>,
}

pub enum Action {
    Load(Target, bool),
    Change(Target, GitAction),
    Open(Box<str>),
    AskRebase(Target, Box<str>),
}

#[derive(Default)]
pub struct SessionTools {
    target: Option<Target>,
    load: bool,
    read_only: bool,
    git: Option<GitStatus>,
    links: Vec<AppLink>,
    error: Option<Error>,
    previous: Option<GitAction>,
    rechecking: bool,
    action: Option<Action>,
    pending: bool,
    branch_line: Box<str>,
    git_line: Box<str>,
    review_status: Box<str>,
    review: Option<(Box<str>, Box<str>)>,
    detail: bool,
    inspected: bool,
    dialog: Option<Confirmation>,
    message: String,
    title: Box<str>,
}

#[derive(Clone, Copy)]
enum Confirmation {
    Commit,
    PullRequest,
    Merge,
}

impl SessionTools {
    pub(super) fn palette_git_label(&self, route: &crate::Route) -> Option<&'static str> {
        if self.read_only || self.pending || !matches!((route, &self.target),
            (crate::Route::Session { machine, id, .. }, Some(target)) if *machine == target.node && *id == target.session)
        {
            return None;
        }
        if let Some((label, _)) = &self.review {
            return Some(review_label(label.as_ref() != "Open GitHub compare"));
        }
        let git = self.git.as_ref()?;
        (git.writable_worktree() && git.ahead > 0 && !git.branch.is_empty()).then_some("Create pull request…")
    }

    pub(super) fn request_pull_request(&mut self) {
        if let Some((_, url)) = &self.review {
            self.action = Some(Action::Open(url.clone()));
        } else {
            self.dialog = Some(Confirmation::PullRequest);
        }
    }

    pub fn select(&mut self, row: Option<&SessionRow>) {
        let row = row.filter(|row| {
            row.transport.as_ref() == "acp"
                && !row.directory.is_empty()
                && row.conversation_state.as_ref() != "starting"
        });
        let unchanged = match (&self.target, row) {
            (None, None) => true,
            (Some(current), Some(row)) => {
                current.node == row.node_id
                    && current.session == row.id
                    && current.directory == row.directory
            }
            _ => false,
        };
        let read_only = row.is_none_or(|row| {
            row.archived_at.is_some() || row.closed_at.is_some() || !row.reachable
        });
        if unchanged {
            self.load |= self.read_only && !read_only;
            if read_only {
                self.action = None;
                self.dialog = None;
                self.previous = None;
                self.rechecking = false;
                self.pending = false;
            }
            self.read_only = read_only;
            return;
        }
        *self = Self::default();
        self.read_only = read_only;
        if let Some(row) = row {
            self.target = Some(Target {
                node: row.node_id.clone(),
                session: row.id.clone(),
                directory: row.directory.clone(),
            });
            self.title = if row.name.is_empty() {
                row.title.clone()
            } else {
                row.name.clone()
            };
            self.load = !read_only;
        }
    }

    pub fn refresh(&mut self) {
        self.load |= self.target.is_some() && !self.read_only;
    }

    pub fn take_action(&mut self) -> Option<Action> {
        if self.read_only {
            return None;
        }
        self.action.take().or_else(|| {
            std::mem::take(&mut self.load).then(|| {
                Action::Load(
                    self.target.clone().expect("selected checkout"),
                    self.inspected,
                )
            })
        })
    }

    pub fn loaded(
        &mut self,
        target: &Target,
        result: Result<GitStatus, Error>,
        links: Vec<AppLink>,
    ) {
        if self.target.as_ref() != Some(target) {
            return;
        }
        self.links = links;
        let rechecking = std::mem::take(&mut self.rechecking);
        match result {
            Ok(git) => {
                if rechecking {
                    self.error = None;
                    let eligible = git.writable_worktree();
                    self.dialog = match self.previous.take() {
                        Some(GitAction::Commit(message)) if eligible && git.dirty + git.untracked > 0 => {
                            self.message.clear();
                            self.message.push_str(&message);
                            Some(Confirmation::Commit)
                        }
                        Some(GitAction::PullRequest(branch)) if eligible && git.branch == branch
                            && git.ahead > 0 && git.pr.as_ref().is_none_or(|pr| pr.state.as_ref() != "OPEN")
                            && git.saved_review.is_none() => Some(Confirmation::PullRequest),
                        Some(GitAction::Merge) if eligible && git.ahead > 0 && !git.merged => Some(Confirmation::Merge),
                        _ => None,
                    };
                }
                if self.previous.is_none() {
                    self.error = None;
                }
                if self
                    .git
                    .as_ref()
                    .is_some_and(|prior| prior.branch != git.branch)
                {
                    self.review = None;
                }
                self.branch_line = if git.removed {
                    "Worktree removed".into()
                } else if git.branch.is_empty() {
                    "Branch".into()
                } else if git.ahead == 0 {
                    format!("⑂ {}", git.branch).into_boxed_str()
                } else {
                    format!("⑂ {} ↑{}", git.branch, git.ahead).into_boxed_str()
                };
                let changed = git.dirty + git.untracked;
                self.review_status = match &git.pr {
                    Some(pr) => {
                        let checks = &pr.checks;
                        let outcome = if checks.failed > 0 { format!("{} failed of {}", checks.failed, checks.total) }
                            else if checks.pending > 0 { format!("{} running of {}", checks.pending, checks.total) }
                            else if checks.total > 0 { format!("All {} passed", checks.total) }
                            else { "No checks".into() };
                        format!("Pull request #{} · {} · {outcome}", pr.number, pr.state.to_ascii_lowercase()).into()
                    }
                    None if git.gh => "Checks run after the pull request opens".into(),
                    None => "Install gh to see checks".into(),
                };
                self.git_line = if git.parked {
                    "Parked · Restored when you send".into()
                } else if git.removed {
                    "Worktree removed. The chat stays readable.".into()
                } else if git.merged && git.ahead == 0 {
                    "Merged".into()
                } else {
                    format!(
                        "{} ahead · {} behind · {} changed",
                        git.ahead, git.behind, changed
                    )
                    .into_boxed_str()
                };
                if let Some(pr) = git
                    .pr
                    .as_ref()
                    .filter(|pr| pr.state.as_ref() == "OPEN" && web_url(&pr.url))
                {
                    self.review = Some(("Open pull request".into(), pr.url.clone()));
                }
                if self.review.is_none() {
                    if let Some(saved) = &git.saved_review {
                        self.review = Some((review_label(saved.created).into(), saved.url.clone()));
                    }
                }
                self.git = Some(git);
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn changed(
        &mut self,
        target: &Target,
        action: GitAction,
        result: Result<GitResult, Error>,
    ) -> Option<&'static str> {
        if self.target.as_ref() != Some(target) || self.read_only {
            return None;
        }
        self.pending = false;
        match result {
            Ok(result) => {
                self.previous = None;
                self.error = None;
                self.load = true;
                if !result.url.is_empty() {
                    self.review = Some((review_label(result.created).into(), result.url));
                }
                Some(match action {
                    GitAction::Commit(_) => "Committed",
                    GitAction::PullRequest(_) if result.created => "Pull request created",
                    GitAction::PullRequest(_) => "Branch pushed",
                    GitAction::Merge => "Merged into the main folder",
                })
            }
            Err(error) => {
                self.error = Some(error);
                self.previous = Some(action);
                None
            }
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        let Some(target) = self.target.as_ref() else {
            return false;
        };
        let mut dirty = false;
        ui.row(Node::row().gap(8.0).wrap(), |ui| {
            for (index, link) in self.links.iter().enumerate() {
                if !self.read_only
                    && ui
                        .button(
                            pxui::ui::int_key(index as i64, 1),
                            &link.label,
                            &Button::DEFAULT,
                        )
                        .clicked
                {
                    self.action = Some(Action::Open(link.url.clone()));
                    dirty = true;
                }
            }
            if self
                .git
                .as_ref()
                .is_some_and(|git| git.available || git.parked || git.removed)
            {
                if ui
                    .button(
                        "git-branch",
                        &self.branch_line,
                        &Button::DEFAULT.name("Branch"),
                    )
                    .clicked
                {
                    self.detail = !self.detail;
                    dirty = true;
                }
            } else if !self.read_only && self.git.as_ref().is_some_and(|git| git.deferred) {
                if ui
                    .button("inspect-git", "Inspect Git", &Button::DEFAULT)
                    .clicked
                {
                    self.action = Some(Action::Load(target.clone(), true));
                    self.detail = true;
                    self.inspected = true;
                    dirty = true;
                }
            }
        });
        if self.detail {
            if let Some(git) = &self.git {
                ui.label(&self.git_line, Label::CAPTION);
                if !git.branch.is_empty() && !git.removed && !git.parked {
                    ui.label(&self.review_status, Label::CAPTION);
                }
                if !git.path.is_empty() {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(&git.path, Label::CAPTION);
                        if ui
                            .button("copy-worktree", "Copy path", &Button::DEFAULT)
                            .clicked
                        {
                            let _ = ui.request_clipboard_write(&git.path);
                        }
                    });
                }
                if let Some((label, url)) = &self.review {
                    if ui.button("open-pr", label, &Button::DEFAULT).clicked {
                        self.action = Some(Action::Open(url.clone()));
                        dirty = true;
                    }
                } else if let Some(pr) = git.pr.as_ref().filter(|pr| web_url(&pr.url)) {
                    if ui.button("open-pr", "Open pull request", &Button::DEFAULT).clicked {
                        self.action = Some(Action::Open(pr.url.clone()));
                        dirty = true;
                    }
                }
                if !self.read_only && git.writable_worktree() {
                    let branches = !git.branch.is_empty() && git.ahead > 0;
                    ui.row(Node::row().gap(8.0).wrap(), |ui| {
                        let changed = git.dirty + git.untracked != 0;
                        if ui
                            .button(
                                "commit",
                                if changed {
                                    "Commit…"
                                } else {
                                    "Nothing to commit"
                                },
                                &Button::DEFAULT.disabled(!changed || self.pending || self.rechecking),
                            )
                            .clicked
                        {
                            self.message.clear();
                            self.message.push_str(&self.title);
                            self.dialog = Some(Confirmation::Commit);
                            dirty = true;
                        }
                        if self.review.is_none()
                            && ui
                                .button(
                                    "create-pr",
                                    "Create pull request…",
                                    &Button::DEFAULT.disabled(!branches || self.pending || self.rechecking),
                                )
                                .clicked
                        {
                            self.dialog = Some(Confirmation::PullRequest);
                            dirty = true;
                        }
                        if ui
                            .button(
                                "merge",
                                "Merge…",
                                    &Button::DEFAULT.disabled(!branches || self.pending || self.rechecking),
                            )
                            .clicked
                        {
                            self.dialog = Some(Confirmation::Merge);
                            dirty = true;
                        }
                    });
                }
            }
        }
        if self.pending || self.rechecking {
            ui.label("Pending", Label::CAPTION);
        }
        if let Some(error) = &self.error {
            let missing = matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404));
            let message = if missing {
                "Needs update"
            } else {
                match self.previous.as_ref() {
                    Some(GitAction::Commit(_)) => "Couldn't commit",
                    Some(GitAction::PullRequest(_)) => "Couldn't create pull request",
                    Some(GitAction::Merge) => "Couldn't merge",
                    _ => "Couldn't load Git status",
                }
            };
            ui.label(message, Label::CAPTION);
            copy_trace(ui, error.trace.as_deref());
            if error.kind == ErrorKind::GitMergeConflict && !self.read_only {
                if let Some(git) = &self.git {
                    if ui
                        .button("ask-rebase", "Ask the agent to rebase", &Button::DEFAULT)
                        .clicked
                    {
                        let base = if git.base.is_empty() {
                            "the main folder's branch"
                        } else {
                            &git.base
                        };
                        let prompt = format!("Rebase this branch ({}) onto {base} and resolve the conflicts, then commit.", git.branch);
                        self.action =
                            Some(Action::AskRebase(target.clone(), prompt.into_boxed_str()));
                        dirty = true;
                    }
                }
            }
            if !missing && !self.rechecking
                && !self.read_only
                && ui.button("retry-git", "Retry", &Button::DEFAULT).clicked
            {
                self.rechecking = self.previous.is_some();
                self.action = Some(Action::Load(target.clone(), self.rechecking || self.detail));
                self.error = None;
                dirty = true;
            }
        }
        if let Some(dialog) = self.dialog.filter(|_| !self.read_only) {
            let (title, finish, body) = match dialog {
                Confirmation::Commit => (
                    "Commit changes?",
                    "Commit",
                    "Stages every change in this worktree.",
                ),
                Confirmation::PullRequest => (
                    "Create pull request?",
                    "Create pull request",
                    "Pushes this branch to origin.",
                ),
                Confirmation::Merge => (
                    "Merge into the main folder?",
                    "Merge",
                    "Creates a merge commit in the main folder.",
                ),
            };
            let choices = [
                DialogButton::new("Cancel").cancel(),
                DialogButton::new(finish).primary().disabled(
                    matches!(dialog, Confirmation::Commit) && self.message.trim().is_empty(),
                ),
            ];
            let chosen = ui.dialog(
                "git-confirm",
                title,
                &choices,
                &Dialog::DEFAULT,
                &mut |ui| {
                    ui.label(&self.branch_line, Label::CAPTION);
                    ui.label(body, Label::BODY);
                    if matches!(dialog, Confirmation::Commit) {
                        let response = ui.text_area(
                            "commit-message",
                            &self.message,
                            Node::column().w(Size::Grow).h(Size::Px(74.0)),
                            &TextArea::DEFAULT.name("Commit message"),
                            &AreaCallbacks::DEFAULT,
                        );
                        if let Some(text) = response.changed {
                            self.message.clear();
                            self.message.push_str(text);
                            dirty = true;
                        }
                    }
                },
            );
            if let Some(index) = chosen.chosen {
                self.dialog = None;
                if index == 1 {
                    let action = match dialog {
                        Confirmation::Commit => GitAction::Commit(self.message.trim().into()),
                        Confirmation::PullRequest => GitAction::PullRequest(
                            self.git
                                .as_ref()
                                .map_or_else(Box::<str>::default, |status| status.branch.clone()),
                        ),
                        Confirmation::Merge => GitAction::Merge,
                    };
                    self.action = Some(Action::Change(target.clone(), action));
                    self.pending = true;
                }
                dirty = true;
            }
        }
        dirty
    }
}

fn review_label(created: bool) -> &'static str {
    if created {
        "Open pull request"
    } else {
        "Open GitHub compare"
    }
}

#[cfg(any(test, feature = "fixtures"))]
pub fn fixture(session: &SessionRow) -> SessionTools {
    let mut tools = SessionTools::default();
    tools.select(Some(session));
    let target = tools.target.clone().expect("fixture chat has a checkout");
    tools.loaded(
        &target,
        Ok(GitStatus {
            available: true,
            worktree: true,
            branch: "feature/native".into(),
            base: "main".into(),
            path: session.directory.clone(),
            ahead: 2,
            dirty: 1,
            ..GitStatus::default()
        }),
        vec![AppLink {
            name: "preview".into(),
            label: "Open preview".into(),
            url: "http://localhost:3001".into(),
        }],
    );
    tools.detail = true;
    tools
}

#[cfg(test)]
#[test]
fn chat_git_frame_opens_the_checkout_app_and_confirms_writes() {
    use pxui::{testing, ui::Role, FrameIn};
    let session = SessionRow {
        id: "chat".into(),
        node_id: "peer".into(),
        directory: "/work/fixture".into(),
        name: "Build session tools".into(),
        transport: "acp".into(),
        ..SessionRow::default()
    };
    let mut tools = fixture(&session);
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    let frame = FrameIn::new(1200.0, 800.0);
    for _ in 0..3 {
        ui.frame(&frame, &mut |ui| {
            tools.draw(ui);
        })
        .unwrap();
    }
    let preview = testing::find(&ui, Role::Button, "Open preview").unwrap();
    let git = testing::find(&ui, Role::Button, "Create pull request…").unwrap();
    let assert_click = |ui: &mut Ui, tools: &mut SessionTools, target: pxui::geom::Rect| {
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            let events = [pxui::Event {
                kind,
                x: (target.x + target.w / 2.) as f64,
                y: (target.y + target.h / 2.) as f64,
                ..Default::default()
            }];
            ui.frame(&FrameIn::new(1200.0, 800.0).events(&events), &mut |ui| {
                tools.draw(ui);
            })
            .unwrap();
        }
    };
    assert_click(&mut ui, &mut tools, preview);
    assert!(
        matches!(tools.take_action(), Some(Action::Open(url)) if url.as_ref() == "http://localhost:3001")
    );
    tools.load = false;
    assert_click(&mut ui, &mut tools, git);
    ui.frame(&frame, &mut |ui| {
        tools.draw(ui);
    })
    .unwrap();
    assert!(testing::find(&ui, Role::Dialog, "Create pull request?").is_some());
    assert!(tools.take_action().is_none());
    tools.select(Some(&SessionRow {
        archived_at: Some("fixture".into()),
        ..session
    }));
    ui.frame(&frame, &mut |ui| {
        tools.draw(ui);
    })
    .unwrap();
    assert!(testing::find(&ui, Role::Button, "Create pull request…").is_none());
    assert!(testing::find(&ui, Role::Button, "Open preview").is_none());
}

#[cfg(any(test, feature = "fixtures"))]
pub fn conflict_fixture(session: &SessionRow) -> SessionTools {
    let mut tools = fixture(session);
    let target = tools.target.clone().expect("fixture chat has a checkout");
    let git = tools.git.take().unwrap();
    tools.loaded(
        &target,
        Ok(GitStatus {
            saved_review: Some(GitResult {
                created: false,
                url: "https://github.com/fixture/project/compare/native".into(),
            }),
            ..git
        }),
        Vec::new(),
    );
    tools.changed(
        &target,
        GitAction::Merge,
        Err(ErrorKind::GitMergeConflict.into()),
    );
    tools
}

#[test]
fn git_retry_reads_the_checkout_before_offering_another_commit() {
    use app_core::readers::session_git::{Checks, PullRequest};
    use pxui::{FrameIn, Role, doc, testing};
    let session = SessionRow { id: "chat".into(), node_id: "peer".into(), directory: "/work/fixture".into(), transport: "acp".into(), ..SessionRow::default() };
    let mut tools = fixture(&session);
    let target = tools.target.clone().unwrap();
    tools.load = false;
    let git = tools.git.take().unwrap();
    let failure = Error { kind: ErrorKind::Unreachable, trace: Some("fixture-trace".into()) };
    let pr = PullRequest {
        state: "CLOSED".into(),
        url: "https://github.com/fixture/project/pull/42".into(),
        number: 42,
        checks: Checks { total: 3, failed: 1, pending: 0 },
    };
    tools.loaded(&target, Ok(GitStatus { pr: Some(pr), ..git }), Vec::new());
    tools.changed(&target, GitAction::Commit("Reviewed commit".into()), Err(failure.clone()));
    let mut ui = doc::frames(3, &mut |ui| { tools.draw(ui); });
    let retry = |ui: &mut Ui, tools: &mut SessionTools| {
        let node = ui.a11y_nodes().iter().find(|row| row.is_role(Role::Button) && ui.a11y_name_of(row) == "Retry").unwrap().id;
        ui.inject_a11y(&[pxui::A11yAction { id: node, action_code: 1, ..Default::default() }]);
        ui.frame(&FrameIn::new(1200., 800.).time(ui.now() + 0.1), &mut |ui| { tools.draw(ui); }).unwrap();
        assert!(matches!(tools.take_action(), Some(Action::Load(_, true))));
    };
    assert!(testing::find(&ui, Role::Button, "Copy trace").is_some());
    assert!(testing::find(&ui, Role::Label, "Pull request #42 · closed · 1 failed of 3").is_some());
    assert!(testing::find(&ui, Role::Button, "Open pull request").is_some());
    retry(&mut ui, &mut tools);
    let git = tools.git.take().unwrap();
    tools.loaded(&target, Ok(GitStatus { dirty: 0, ..git }), Vec::new());
    assert!(tools.dialog.is_none());
    assert!(tools.take_action().is_none());

    tools.changed(&target, GitAction::Commit("Reviewed commit".into()), Err(failure));
    ui.frame(&FrameIn::new(1200., 800.).time(ui.now() + 0.1), &mut |ui| { tools.draw(ui); }).unwrap();
    retry(&mut ui, &mut tools);
    let git = tools.git.take().unwrap();
    tools.loaded(&target, Ok(GitStatus { dirty: 1, ..git }), Vec::new());
    assert!(matches!(tools.dialog, Some(Confirmation::Commit)));
    assert_eq!(tools.message, "Reviewed commit");
    assert!(tools.take_action().is_none());
}

#[cfg(test)]
#[test]
fn chat_git_conflict_renders_the_rebase_action_and_saved_review() {
    use pxui::{doc, testing, ui::Role};
    let session = SessionRow {
        id: "chat".into(),
        node_id: "peer".into(),
        directory: "/work/fixture".into(),
        transport: "acp".into(),
        ..SessionRow::default()
    };
    let mut tools = conflict_fixture(&session);
    let mut build = |ui: &mut Ui| {
        tools.draw(ui);
    };
    let mut ui = doc::frames(3, &mut build);
    assert!(testing::find(&ui, Role::Button, "Open GitHub compare").is_some());
    let retry = testing::find(&ui, Role::Button, "Ask the agent to rebase").unwrap();
    testing::click(
        &mut ui,
        (retry.x + retry.w / 2.) as f64,
        (retry.y + retry.h / 2.) as f64,
        &mut build,
    );
    assert!(
        matches!(tools.take_action(), Some(Action::AskRebase(target, prompt))
        if target.session.as_ref() == "chat" && prompt.contains("feature/native") && prompt.contains("onto main"))
    );
}
