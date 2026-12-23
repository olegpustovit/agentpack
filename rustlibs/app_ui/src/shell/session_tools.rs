//! Git and app controls for the checkout backing the selected chat.
use super::copy_trace;
use app_core::client::{Error, ErrorKind};
use app_core::readers::session_git::{web_url, AppLink, GitAction, GitResult, GitStatus};
use app_core::store::SessionRow;
use crate::kit::{self, Level, BODY, META, S, TEXT2};
use crate::chat::popover::{menu, Picked, Row};
use pxui::ui::{Edges, Justify, Node, Size};
use pxui::{Rect, Ui};

const MACHINE: &str = "Machine's git settings";

/// What a worktree chat's More menu and Branch section can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GitItem {
    Commit,
    PullRequest,
    Merge,
}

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
    place_line: Box<str>,
    merge_line: Box<str>,
    menu: Option<(Rect, Option<usize>)>,
    copied_until: f64,
    /// The identity menu's anchor and its lit row.
    identity: Option<(Rect, Option<usize>)>,
    inspected: bool,
    dialog: Option<Confirmation>,
    message: String,
    /// Give the message the keyboard once its sheet shows.
    grab: bool,
    title: Box<str>,
}

#[derive(Clone, Copy)]
enum Confirmation {
    Commit,
    PullRequest,
    Merge,
    Identity(usize),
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
                if !matches!(self.action, Some(Action::Open(_) | Action::Load(..))) { self.action = None; }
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
            self.load = row.reachable;
        }
    }

    pub fn refresh(&mut self) {
        self.load |= self.target.is_some() && !self.read_only;
    }

    pub fn take_action(&mut self) -> Option<Action> {
        self.action.take().filter(|action| !self.read_only || matches!(action, Action::Open(_) | Action::Load(..))).or_else(|| {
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
                    "".into()
                } else if git.ahead == 0 {
                    format!("⑂ {}", git.branch).into_boxed_str()
                } else {
                    format!("⑂ {} ↑{}", git.branch, git.ahead).into_boxed_str()
                };
                let branch = if git.branch.is_empty() { "detached" } else { &git.branch };
                self.place_line = if git.base.is_empty() { branch.into() } else { format!("{branch} → {}", git.base).into() };
                self.merge_line = format!("Merge into {}…", if git.base.is_empty() { "main" } else { &git.base }).into();
                self.review_status = match &git.pr {
                    Some(pr) => {
                        let checks = &pr.checks;
                        let outcome = if checks.failed > 0 { format!("{} failed of {}", checks.failed, checks.total) }
                            else if checks.pending > 0 { format!("{} running of {}", checks.pending, checks.total) }
                            else if checks.total > 0 { format!("All {} passed", checks.total) }
                            else { "None".into() };
                        format!("#{} {} · {outcome}", pr.number, pr.state.to_ascii_lowercase()).into()
                    }
                    None => "No pull request".into(),
                };
                let changed = git.dirty + git.untracked;
                let files = match changed { 0 => "clean".to_owned(), 1 => "1 changed file".to_owned(), n => format!("{n} changed files") };
                self.git_line = [
                    git.parked.then(|| "Parked".to_owned()),
                    (git.ahead > 0).then(|| format!("{} ahead", git.ahead)),
                    (git.behind > 0 && !git.parked).then(|| format!("{} behind", git.behind)),
                    (!git.parked || changed > 0).then_some(files),
                    (git.merged && git.ahead == 0 && !git.parked).then(|| "merged".to_owned()),
                ].into_iter().flatten().collect::<Vec<_>>().join(" · ").into();
                if let Some(pr) = git
                    .pr
                    .as_ref()
                    .filter(|pr| pr.state.as_ref() == "OPEN" && web_url(&pr.url))
                {
                    self.review = Some((format!("Pull request #{}", pr.number).into(), pr.url.clone()));
                }
                if git.pr.is_none() {
                    if let Some((label, _)) = &self.review { self.review_status = label.clone(); }
                }
                if self.review.is_none() {
                    if let Some(saved) = &git.saved_review {
                        self.review = Some((review_label(saved.created).into(), saved.url.clone()));
                        if git.pr.is_none() { self.review_status = review_label(saved.created).into(); }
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
                if matches!(action, GitAction::Identity(_)) { return None; }
                if !result.url.is_empty() {
                    self.review_status = review_label(result.created).into();
                    self.review = Some((review_label(result.created).into(), result.url));
                }
                Some(match action {
                    GitAction::Commit(_) => "Committed",
                    GitAction::PullRequest(_) if result.created => "Pull request created",
                    GitAction::PullRequest(_) => "Branch pushed",
                    _ => "Merged into the main folder",
                })
            }
            Err(error) => {
                self.error = Some(error);
                self.previous = Some(action);
                None
            }
        }
    }

    pub(super) fn links(&self) -> &[AppLink] { if self.read_only { &[] } else { &self.links } }

    /// The branch and its unpushed commits, or empty.
    pub(super) fn branch(&self) -> &str {
        if self.git.as_ref().is_some_and(|git| git.available || git.removed) { &self.branch_line } else { "" }
    }

    pub fn open(&mut self, url: Box<str>) { self.action = Some(Action::Open(url)); }

    fn worktree(&self) -> Option<&GitStatus> { self.git.as_ref().filter(|git| git.writable_worktree() && !self.read_only) }

    /// The worktree's rows of the chat's More menu: what each does, its text and whether it can be pressed.
    pub(super) fn menu(&self) -> impl Iterator<Item = (GitItem, &str, bool)> {
        let busy = self.pending || self.rechecking;
        let existing = self.review.as_ref().map(|(label, _)| (GitItem::PullRequest, label.as_ref(), true));
        let worktree = self.worktree();
        worktree.into_iter().flat_map(move |git| {
            let changed = git.dirty + git.untracked != 0;
            let review = match &self.review {
                Some((label, _)) => (GitItem::PullRequest, label.as_ref(), true),
                None => (GitItem::PullRequest, "Create pull request…", !busy && git.ahead > 0 && !git.branch.is_empty()),
            };
            [(GitItem::Commit, if changed { "Commit…" } else { "Nothing to commit" }, changed && !busy), review]
        }).chain(existing.filter(|_| worktree.is_none() && self.git.as_ref().is_some_and(|git| git.available && git.worktree)))
    }

    pub(super) fn choose(&mut self, item: GitItem) {
        match item {
            GitItem::Commit => {
                self.message.clear();
                self.message.push_str(&self.title);
                self.dialog = Some(Confirmation::Commit);
                self.grab = true;
            }
            GitItem::PullRequest => self.request_pull_request(),
            GitItem::Merge => self.dialog = Some(Confirmation::Merge),
        }
    }

    /// The Branch section of the details panel.
    pub(super) fn draw_branch(&mut self, ui: &mut Ui) -> bool {
        let Some(target) = self.target.as_ref() else { return false };
        let mut dirty = false;
        let mut choose = None;
        let Some(git) = self.git.as_ref().filter(|git| git.available || git.parked || (git.removed && git.worktree)) else {
            if !self.read_only && self.git.as_ref().is_some_and(|git| git.deferred) {
                section(ui, "Branch", |_| {}, |ui| {
                    if kit::button(ui, "inspect-git", "Load Git details", Level::Edge).clicked {
                        self.action = Some(Action::Load(target.clone(), true));
                        self.inspected = true;
                        dirty = true;
                    }
                });
            }
            return dirty;
        };
        let live = git.writable_worktree() && !git.path.is_empty();
        let mut branch_menu = None;
        section(ui, "Branch", |ui| {
            if live { branch_menu = more_button(ui, "branch-actions", "Branch actions"); }
        }, |ui| {
            if git.removed {
                ui.label("Worktree removed. The chat stays readable.", META.wrap().grow());
                return;
            }
            fact(ui, if git.worktree { "Worktree" } else { "Branch" }, &self.place_line);
            fact(ui, "State", &self.git_line);
            if git.parked {
                ui.label("Restored when you send.", *META);
            } else if !git.branch.is_empty() {
                let review = match &git.pr {
                    Some(pr) => web_url(&pr.url).then_some(("Open pull request", &pr.url)),
                    None => self.review.as_ref().map(|(label, url)| (label.as_ref(), url)),
                };
                match review {
                    Some((label, url)) => {
                        if fact_link(ui, label, "Review", &self.review_status).clicked {
                            self.action = Some(Action::Open(url.clone()));
                            dirty = true;
                        }
                    }
                    None => fact(ui, "Review", &self.review_status),
                }
            }
        });
        if let Some(anchor) = branch_menu { self.menu = if self.menu.is_some() { None } else { Some((anchor, None)) }; dirty = true; }
        if let Some((anchor, lit)) = self.menu.as_mut().filter(|_| live) {
            let left = self.copied_until - ui.now();
            if left > 0.0 { ui.repaint_after(left); }
            let items = [
                Row::Item { text: if left > 0.0 { "Copied" } else { "Copy path" }, note: "", checked: None, keys: "", danger: false, off: false, action: false },
                Row::Item { text: &self.merge_line, note: "", checked: None, keys: "", danger: false, off: self.read_only || self.pending || self.rechecking || git.ahead == 0, action: true },
            ];
            let height = crate::chat::popover::menu_height(&items);
            let below = anchor.y + anchor.h + 4.0 + height;
            let y = if below <= ui.content_rect().h - 5.0 { below } else { anchor.y - 4.0 };
            match menu(ui, "branch-menu", "Branch actions", pxui::Point::new(anchor.x + anchor.w, y), 1.0, 150.0, false, &items, lit) {
                Picked::Row(false) => {
                    if ui.request_clipboard_write(&git.path).is_ok() { self.copied_until = ui.now() + 1.5; }
                    dirty = true;
                }
                Picked::Row(true) => { self.menu = None; choose = Some(GitItem::Merge); dirty = true; }
                Picked::Closed => { self.menu = None; dirty = true; }
                Picked::Nothing => {}
            }
        }
        if let Some(item) = choose { self.choose(item); }
        dirty | self.draw_error(ui)
    }

    /// The details panel's last section: who the chat's commits are by.
    pub(super) fn draw_commits(&mut self, ui: &mut Ui) -> bool {
        let Some(commits) = self.git.as_ref().and_then(|git| git.commits.as_ref()) else { return false };
        let current = commits.current();
        let missing = current.is_none() && !commits.identity.is_empty();
        let shown = self.identity.is_some();
        let mut anchor = None;
        section(ui, "Commits as", |_| {}, |ui| {
            let quiet = META.wrap().grow();
            ui.label(current.map_or(if missing { "Deleted identity" } else { MACHINE }, |row| &row.label), META.weight(500).color(kit::TEXT).wrap().grow());
            if let Some(row) = current { ui.label_fmt(format_args!("{} <{}>", row.name, row.email), quiet); }
            ui.label(&commits.reason(), quiet);
            if let Some(key) = current.and_then(|row| row.key.as_ref()) { ui.label(&key.fingerprint, META.font(kit::MONO).wrap().grow()); }
            if !commits.github_setup.is_empty() { ui.label(&commits.github_setup, quiet); }
            if missing { ui.label("Restart and choose another identity.", quiet); }
            if self.read_only { return; }
            let press = kit::press(ui, "identity", "Change identity", kit::FIT.h_px(*kit::CTL).padding(Edges::new(S[3], 0.0, S[2], 0.0)).gap(S[2]).align(pxui::ui::Align::Center), &pxui::Pressable::DEFAULT.disabled(self.pending), |ui, _| {
                ui.label(current.map_or(MACHINE, |row| &row.label), BODY.ellipsis());
                let icon = ui.node("chevron", Node::DEFAULT.w_px(12.0).h_px(12.0));
                ui.canvas(&icon, |paint, rect| {
                    let (x, y, stroke) = (rect.x + 3.0, rect.y + 4.5, pxui::Stroke::new(kit::ink(TEXT2)));
                    paint.line((x, y), (x + 3.0, y + 3.0), stroke);
                    paint.line((x + 3.0, y + 3.0), (x + 6.0, y), stroke);
                });
            });
            if press.clicked { anchor = Some(ui.rect(&press.handle)); }
        });
        if let Some(anchor) = anchor { self.identity = if shown { None } else { Some((anchor, None)) }; return true; }
        let Some((anchor, lit)) = &mut self.identity else { return false };
        let own = commits.identities.iter().position(|row| row.id == commits.identity).unwrap_or(commits.identities.len());
        let name = |at: usize, label: &str| if at == own { label.to_owned() } else { format!("Restart with {label}") };
        let names: Vec<_> = commits.identities.iter().map(|row| &*row.label).chain([MACHINE]).enumerate().map(|(at, label)| name(at, label)).collect();
        let mut rows: Vec<_> = names.iter().enumerate().map(|(at, text)| Row::Item { text, note: commits.identities.get(at).map_or("", |row| &row.email), checked: None, keys: "", danger: false, off: false, action: at }).collect();
        rows.insert(names.len() - 1, Row::head("No identity"));
        let picked = menu(ui, "identity-menu", "Change identity", pxui::Point::new(anchor.x, anchor.y - S[1]), 0.0, anchor.w, false, &rows, lit);
        if matches!(picked, Picked::Nothing) { return false; }
        if let Picked::Row(at) = picked { if at != own { self.dialog = Some(Confirmation::Identity(at)); } }
        self.identity = None;
        true
    }

    /// A failed Git step, with what can be done about it.
    fn draw_error(&mut self, ui: &mut Ui) -> bool {
        let (Some(error), Some(target)) = (&self.error, &self.target) else { return false };
        let missing = matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404));
        let message = if missing { "Needs update" } else {
            match self.previous.as_ref() {
                Some(GitAction::Commit(_)) => "Couldn't commit.",
                Some(GitAction::PullRequest(_)) => "Couldn't create the pull request.",
                Some(GitAction::Merge) => "Couldn't merge.",
                Some(GitAction::Identity(_)) => "Couldn't restart the chat.",
                _ => "Couldn't load Git status.",
            }
        };
        let mut dirty = false;
        let mut retry = false;
        ui.column(Node::column().w(Size::Grow).pad_x(S[5]).gap(S[1]), |ui| {
            ui.label(message, META.color(kit::DANGER).wrap().grow());
            copy_trace(ui, error.trace.as_deref());
            if error.kind == ErrorKind::GitMergeConflict && !self.read_only {
                if let Some(git) = &self.git {
                    if kit::button(ui, "ask-rebase", "Ask the agent to rebase", Level::Edge).clicked {
                        let base = if git.base.is_empty() { "the main folder's branch" } else { &git.base };
                        let prompt = format!("Rebase this branch ({}) onto {base} and resolve the conflicts, then commit.", git.branch);
                        self.action = Some(Action::AskRebase(target.clone(), prompt.into_boxed_str()));
                        dirty = true;
                    }
                }
            }
            retry = !missing && !self.rechecking && !self.read_only && kit::button(ui, "retry-git", "Retry", Level::Edge).clicked;
        });
        if retry {
            self.rechecking = self.previous.is_some();
            self.action = Some(Action::Load(target.clone(), self.rechecking || self.inspected));
            self.error = None;
            dirty = true;
        }
        dirty
    }

    /// The commit sheet and the pull request and merge confirmations.
    pub(super) fn draw_dialog(&mut self, ui: &mut Ui) -> bool {
        let (Some(dialog), Some(target), Some(git)) = (self.dialog, self.target.as_ref(), self.git.as_ref()) else { return false };
        if self.read_only { return false; }
        let mut accepted = None;
        let open = match dialog {
            Confirmation::Commit => {
                let (mut text, mut answer) = (None, kit::Answer::Open);
                let open = kit::sheet(ui, "git-commit", "Commit", 520.0, |ui| {
                    let changed = git.dirty + git.untracked;
                    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                        ui.label_fmt(format_args!("Commit {changed} {}", if changed == 1 { "file" } else { "files" }), kit::TITLE.role(pxui::Role::Heading));
                        ui.label_fmt(format_args!("Stages every change in the worktree and commits it on {}.", git.branch), META.wrap().grow());
                    });
                    text = crate::chat::area(ui, "commit-message", "Commit message", "", &self.message, 4.0, std::mem::take(&mut self.grab));
                    answer = kit::sheet_actions(ui, "Commit", self.message.trim().is_empty());
                });
                if answer == kit::Answer::Confirmed { accepted = Some(GitAction::Commit(self.message.trim().into())); }
                if let Some(text) = text { self.message = text; }
                open && answer != kit::Answer::Cancelled
            }
            Confirmation::PullRequest => {
                let body = format!("Pushes branch {} to origin. Once pushed, you can open the pull request or finish creating it on GitHub.", git.branch);
                let answer = kit::confirm(ui, "git-pr", "Create pull request?", &body, "Create pull request", false);
                if answer == kit::Answer::Confirmed { accepted = Some(GitAction::PullRequest(git.branch.clone())); }
                answer == kit::Answer::Open
            }
            Confirmation::Merge => {
                let commits = format!("{} {}", git.ahead, if git.ahead == 1 { "commit" } else { "commits" });
                let body = format!("Creates a merge commit in the main folder with {commits}. Refused if the main folder has uncommitted changes.");
                let title = format!("Merge {} into {}?", git.branch, if git.base.is_empty() { "main" } else { &git.base });
                let answer = kit::confirm(ui, "git-merge", &title, &body, "Merge", false);
                if answer == kit::Answer::Confirmed { accepted = Some(GitAction::Merge); }
                answer == kit::Answer::Open
            }
            Confirmation::Identity(at) => {
                let row = git.commits.as_ref().and_then(|commits| commits.identities.get(at));
                let title = row.map_or("Restart with the machine's git settings?".to_owned(), |row| format!("Restart with “{}”?", row.label));
                let answer = kit::confirm(ui, "git-identity", &title, "The agent restarts and keeps the conversation. Its next commits use the new identity.", "Restart", false);
                if answer == kit::Answer::Confirmed { accepted = Some(GitAction::Identity(row.map_or_else(Box::default, |row| row.id.clone()))); }
                answer == kit::Answer::Open
            }
        };
        let done = accepted.is_some();
        if let Some(action) = accepted {
            self.action = Some(Action::Change(target.clone(), action));
            self.pending = true;
        }
        if done || !open { self.dialog = None; }
        done || !open
    }
}

/// A titled block of the details panel, 12 px in, with its action at the end of the title.
pub(crate) fn section(ui: &mut Ui, title: &'static str, action: impl FnMut(&mut Ui), body: impl FnMut(&mut Ui)) { section_text(ui, title, title, action, body) }

pub(crate) fn section_text(ui: &mut Ui, key: &'static str, title: &str, mut action: impl FnMut(&mut Ui), mut body: impl FnMut(&mut Ui)) {
    ui.id(key, |ui| {
        ui.column(Node::column().w(Size::Grow).pad_x(S[4]).pad_y(S[4]), |ui| {
            ui.row(Node::row().w(Size::Grow).align(pxui::ui::Align::Center).gap(S[2]), |ui| {
                ui.label(title, kit::TITLE.grow().ellipsis().role(pxui::Role::Heading));
                action(ui);
            });
            ui.column(Node::column().w(Size::Grow).padding(pxui::ui::Edges::ZERO.t(S[2])).gap(S[1]), |ui| body(ui));
        });
    });
}

/// A ⋯ button; reports where its menu hangs when pressed.
pub(crate) fn more_button(ui: &mut Ui, key: &'static str, name: &str) -> Option<pxui::Rect> {
    let (size, k) = if kit::phone() { (32.0, 17.0 / 14.0) } else { (28.0, 1.0) };
    // It gives its line the height of a control, as every heading with an action has.
    let mut press = None;
    ui.row(kit::FIT.h_px(*kit::CTL).align(pxui::ui::Align::Center), |ui| press = Some(kit::press(ui, key, name, kit::FIT.w_px(size).h_px(size).align(pxui::ui::Align::Center).justify(Justify::Center), &pxui::Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
        let icon = ui.node("dots", Node::DEFAULT.w_px(14.0).h_px(14.0));
        ui.canvas(&icon, move |paint, rect| {
            for x in [-4.1, 0.0, 4.1] { paint.circle((rect.x + 7.0 + x * k, rect.y + 7.0), 1.2 * k, Some(pxui::Fill::new(kit::ink(kit::TEXT))), None); }
        });
    })));
    press.filter(|press| press.clicked).map(|press| ui.rect(&press.handle))
}

// A quiet name with its value at the end of the line.
fn fact(ui: &mut Ui, name: &str, value: &str) { ui.row(FACT, |ui| fact_text(ui, name, value)); }

fn fact_link(ui: &mut Ui, opens: &str, name: &str, value: &str) -> pxui::Response {
    kit::press(ui, "review-link", opens, FACT, &pxui::Pressable::DEFAULT, |ui, _| fact_text(ui, name, value))
}

const FACT: Node = Node::row().w(Size::Grow).gap(S[3]);

fn fact_text(ui: &mut Ui, name: &str, value: &str) {
    ui.label(name, *META);
    ui.row(Node::row().w(Size::Grow).justify(Justify::End), |ui| { ui.label(value, META.color(kit::TEXT).ellipsis()); });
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
    tools
}

// The Branch section and the sheets it opens, as the chat's window draws them.
#[cfg(test)]
fn draw_git(tools: &mut SessionTools, ui: &mut Ui) {
    tools.draw_branch(ui);
    tools.draw_dialog(ui);
}

#[cfg(test)]
#[test]
fn chat_git_opens_the_checkout_app_and_confirms_writes() {
    use crate::doc;
    use pxui::{testing, ui::Role};
    let session = SessionRow {
        id: "chat".into(),
        node_id: "peer".into(),
        directory: "/work/fixture".into(),
        name: "Build session tools".into(),
        transport: "acp".into(),
        ..SessionRow::default()
    };
    let mut tools = fixture(&session);
    tools.load = false;
    assert_eq!(&*tools.links()[0].label, "Open preview");
    let rows: Vec<_> = tools.menu().map(|(_, text, enabled)| (text.to_owned(), enabled)).collect();
    assert_eq!(rows, [("Commit…".to_owned(), true), ("Create pull request…".to_owned(), true)]);
    tools.choose(GitItem::PullRequest);
    let ui = doc::frames(3, &mut |ui| draw_git(&mut tools, ui));
    assert!(testing::find(&ui, Role::Dialog, "Create pull request?").is_some());
    assert!(tools.take_action().is_none());
    tools.select(Some(&SessionRow { archived_at: Some("fixture".into()), ..session }));
    let ui = doc::frames(3, &mut |ui| draw_git(&mut tools, ui));
    assert!(testing::find(&ui, Role::Dialog, "Create pull request?").is_none());
    assert!(tools.menu().next().is_none() && tools.links().is_empty());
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
    use crate::doc;
    use pxui::{FrameIn, Role, testing};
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
    let mut ui = doc::frames(3, &mut |ui| draw_git(&mut tools, ui));
    let retry = |ui: &mut Ui, tools: &mut SessionTools| {
        let node = ui.a11y_nodes().iter().find(|row| row.is_role(Role::Button) && ui.a11y_name_of(row) == "Retry").unwrap().id;
        ui.inject_a11y(&[pxui::A11yAction { id: node, action_code: 1, ..Default::default() }]);
        ui.frame(&FrameIn::new(1200., 800.).time(ui.now() + 0.1), &mut |ui| draw_git(tools, ui)).unwrap();
        assert!(matches!(tools.take_action(), Some(Action::Load(_, true))));
    };
    assert!(testing::find(&ui, Role::Button, "Copy trace").is_some());
    assert!(testing::find(&ui, Role::Label, "#42 closed · 1 failed of 3").is_some());
    assert!(testing::find(&ui, Role::Button, "Open pull request").is_some());
    retry(&mut ui, &mut tools);
    let git = tools.git.take().unwrap();
    tools.loaded(&target, Ok(GitStatus { dirty: 0, ..git }), Vec::new());
    assert!(tools.dialog.is_none());
    assert!(tools.take_action().is_none());

    tools.changed(&target, GitAction::Commit("Reviewed commit".into()), Err(failure));
    ui.frame(&FrameIn::new(1200., 800.).time(ui.now() + 0.1), &mut |ui| draw_git(&mut tools, ui)).unwrap();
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
    use crate::doc;
    use pxui::{testing, ui::Role};
    let session = SessionRow {
        id: "chat".into(),
        node_id: "peer".into(),
        directory: "/work/fixture".into(),
        transport: "acp".into(),
        ..SessionRow::default()
    };
    let mut tools = conflict_fixture(&session);
    let mut build = |ui: &mut Ui| draw_git(&mut tools, ui);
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

#[test]
fn branch_review_opens_the_displayed_pull_request() {
    use app_core::readers::session_git::PullRequest;
    use pxui::{testing, Role};

    let session = SessionRow { id: "chat".into(), node_id: "peer".into(), directory: "/work/fixture".into(), transport: "acp".into(), ..SessionRow::default() };
    let mut tools = conflict_fixture(&session);
    let target = tools.target.clone().unwrap();
    let git = tools.git.take().unwrap();
    let url = "https://github.com/fixture/project/pull/42";
    tools.loaded(&target, Ok(GitStatus {
        pr: Some(PullRequest { number: 42, state: "MERGED".into(), url: url.into(), ..Default::default() }),
        ..git
    }), Vec::new());
    let mut draw = |ui: &mut Ui| { tools.draw_branch(ui); };
    let mut ui = crate::doc::frames(3, &mut draw);
    let row = testing::find(&ui, Role::Button, "Open pull request").unwrap();
    testing::click(&mut ui, f64::from(row.x + row.w / 2.0), f64::from(row.y + row.h / 2.0), &mut draw);
    assert!(matches!(tools.take_action(), Some(Action::Open(opened)) if opened.as_ref() == url));
}

#[test]
fn read_only_chat_can_open_its_existing_review() {
    let session = SessionRow { id: "chat".into(), node_id: "peer".into(), directory: "/work/fixture".into(), transport: "acp".into(), ..SessionRow::default() };
    let mut tools = conflict_fixture(&session);
    let session = SessionRow { closed_at: Some("fixture".into()), ..session };
    tools.select(Some(&session));
    let (item, _, enabled) = tools.menu().next().unwrap();
    assert!(enabled);
    tools.choose(item);
    tools.select(Some(&session));
    assert!(matches!(tools.take_action(), Some(Action::Open(url)) if url.as_ref() == "https://github.com/fixture/project/compare/native"));
}

#[test]
fn branch_copy_path_keeps_the_menu_open() {
    use pxui::{testing, Role};

    let session = SessionRow { id: "chat".into(), node_id: "peer".into(), directory: "/work/fixture".into(), transport: "acp".into(), ..SessionRow::default() };
    let mut tools = fixture(&session);
    let mut draw = |ui: &mut Ui| { tools.draw_branch(ui); };
    let mut ui = crate::doc::frames(3, &mut draw);
    for (role, label) in [(Role::Button, "Branch actions"), (Role::MenuItem, "Copy path")] {
        let row = testing::find(&ui, role, label).unwrap();
        testing::click(&mut ui, f64::from(row.x + row.w / 2.0), f64::from(row.y + row.h / 2.0), &mut draw);
        testing::frame(&mut ui, &[], &mut draw);
    }
    assert!(testing::find(&ui, Role::MenuItem, "Copied").is_some());
}
