//! The project page's Git, Folders and Chats (web `git-identities/commits-as.tsx`, `sessions/{checkout-list,project-page}.tsx`).
use app_core::readers::project::{Target, git::{Binding, Removed}};
use app_core::readers::session_git::CommitsAs;
use app_core::readers::sessions::{Checkout, Project};
use app_core::readers::system_panes::GitIdentity;
use app_core::store::{SessionRow, Store};
use pxui::geom::{Edges, Rect};
use pxui::ui::{Align, Justify, MenuItem, Node, Size, key_of};
use pxui::{Point, Pressable, Ui};
use std::fmt::Write;

use crate::kit::{self, BODY, META, ROW_LIST, S, SIGNAL, TEXT, TEXT2, WASH};
use crate::route::{Route, SessionQuery};
use crate::shell::build_list;
use crate::settings::ledger as form;
use crate::system::ledger;

const SHOWN: usize = 7;

#[derive(Default)]
pub(super) struct Places {
    /// The open pop-up of the Git group: whether it is "Applies to", and its box.
    git: Option<(bool, Rect)>,
    menu: Option<(usize, Point)>,
    /// A checkout its machine asks about before removing it.
    question: Option<(Box<str>, Removed)>,
    gone: Vec<Box<str>>,
    all_chats: bool,
    pub binding: Option<Option<Binding>>,
    pub remove: Option<(Box<str>, bool)>,
}

/// What the page should open.
pub enum Open { Chat(Route), Folder(Box<str>), NewChat(Box<str>) }

fn owner(remote: &str) -> &str { remote.split('/').nth(1).unwrap_or(remote) }

fn not_verified(row: &GitIdentity) -> bool {
    row.github.as_ref().is_some_and(|github| github.noreply.as_deref() != Some(&*row.email) && !github.verified_emails.iter().flatten().any(|email| *email == row.email))
}

fn plural(count: u64, word: &str) -> String { format!("{count} {word}{}", if count == 1 { "" } else { "s" }) }

impl Places {
    /// The machine's answer to a removal.
    pub fn removed(&mut self, directory: Box<str>, outcome: Removed) {
        if outcome == Removed::Gone { self.gone.push(directory); } else { self.question = Some((directory, outcome)); }
    }

    /// Who agents commit as here, where that comes from, and what will go wrong.
    pub fn draw_git(&mut self, ui: &mut Ui, git: &CommitsAs, machine: &str, enabled: bool) {
        let bound = matches!(&*git.via, "repo" | "folder");
        let identity = git.current();
        let mut reason = git.reason();
        if &*git.via == "folder" { let _ = write!(reason, " on {machine}"); }
        let note = identity.map_or_else(|| reason.clone(), |row| format!("{} <{}> · {reason}", row.name, row.email));
        let inherited = match (&*git.via, identity) {
            ("owner" | "github", Some(row)) => row.label.to_string(),
            ("default", Some(row)) => format!("Default ({})", row.label),
            _ => "Inherit".into(),
        };
        let machine_own = "Machine's git settings";
        let value = if !bound { &*inherited } else { identity.map_or(machine_own, |row| &row.label) };
        let scope = if bound { if &*git.via == "repo" { "repo" } else { "folder" } } else if git.remote.is_empty() { "folder" } else { "repo" };
        let mut pressed = None;
        let side = form::Ledger { wide: ledger::wide(ui) };
        form::form_row(ui, Some(side), "Commits as", Some(&note), |ui| {
            if let Some(anchor) = form::popup(ui, "commits-as", "Commits as", value, Size::Fit, TEXT2) { pressed = Some((false, anchor)); }
        });
        let scopes = [("repo", "This repository".to_owned()), ("owner", format!("All {} repositories", owner(&git.remote))), ("folder", format!("This folder on {machine}"))];
        if bound && !git.remote.is_empty() {
            let current = scopes.iter().find(|(id, _)| *id == scope).map_or("", |(_, text)| text);
            form::form_row(ui, Some(side), "Applies to", None, |ui| {
                if let Some(anchor) = form::popup(ui, "applies-to", "Applies to", current, Size::Fit, TEXT2) { pressed = Some((true, anchor)); }
            });
        }
        if pressed.is_some() && enabled { self.git = pressed; }
        let mut warnings = Vec::new();
        if !git.github_setup.is_empty() { warnings.push(git.github_setup.to_string()); }
        if let Some((row, github)) = identity.and_then(|row| Some((row, row.github.as_ref()?))) {
            if git.can_push == Some(false) && !git.remote.is_empty() {
                warnings.push(format!("@{} can't push to {}.", github.login, git.remote.split_once('/').map_or(&*git.remote, |(_, path)| path)));
            }
            if not_verified(row) { warnings.push(format!("Commits won't show Verified: {} isn't on @{}.", row.email, github.login)); }
        }
        for text in &warnings {
            form::form_line(ui, side, |ui| { ui.row(Node::row().w(Size::Grow).gap(S[1]).align(Align::Center), |ui| {
                ui.label("Needs you", META.weight(700).color(TEXT));
                ui.label(text, BODY.grow().wrap());
            }); }, |_| {});
        }
        let mut foot = String::new();
        if identity.is_some_and(|row| !git.repo_email.is_empty() && row.email != git.repo_email) {
            let _ = write!(foot, "This repository's own git config says {}; agents ignore it. ", git.repo_email);
        }
        foot.push_str("Running chats keep the identity they started with.");
        ui.column(Node::column().w(Size::Grow).pad_y(S[3]), |ui| { ui.label(&foot, META.grow().wrap()); });
        let Some((applies, anchor)) = self.git else { return; };
        let items: Vec<MenuItem<'_>> = if applies { scopes.iter().map(|(_, text)| MenuItem::new(text)).collect() } else {
            std::iter::once(MenuItem::new(&inherited)).chain(git.identities.iter().map(|row| MenuItem::new(&row.label))).chain([MenuItem::new(""), MenuItem::new(machine_own)]).collect()
        };
        let menu = kit::menu_under(ui, "git-choices", anchor, true, if applies { "Applies to" } else { "Commits as" }, &items);
        if let Some(at) = menu.chosen {
            self.binding = Some(if applies { Some(Binding { scope: scopes[at].0, identity: git.identity.clone(), replace: true }) }
                else { at.checked_sub(1).map(|at| Binding { scope, identity: git.identities.get(at).map_or_else(|| "".into(), |row| row.id.clone()), replace: false }) });
        }
        if menu.chosen.is_some() || menu.dismissed { self.git = None; }
    }

    /// The main checkout, then the other clones, then the worktrees.
    pub fn folders<'a>(&self, row: &'a Project) -> Vec<&'a Checkout> {
        let mut rows: Vec<_> = row.checkouts.iter().flatten().filter(|row| !self.gone.contains(&row.directory)).collect();
        rows.sort_by_key(|row| match &*row.kind { "main" => 0, "worktree" => 2, _ => 1 });
        rows
    }

    pub fn draw_folders(&mut self, ui: &mut Ui, rows: &[&Checkout], target: &Target, enabled: bool) -> Option<Open> {
        let mut open = None;
        for (at, checkout) in rows.iter().enumerate() {
            let worktree = &*checkout.kind == "worktree";
            let branch = checkout.branch.as_deref().filter(|name| !name.is_empty());
            let folder = &*checkout.directory;
            let name = if worktree { branch.unwrap_or_else(|| folder.rsplit(['/', '\\']).next().unwrap_or(folder)) } else { folder };
            let chats = (checkout.sessions > 0).then(|| plural(checkout.sessions, "chat"));
            let about: Vec<&str> = [if worktree { Some("worktree") } else { branch }, chats.as_deref()].into_iter().flatten().collect();
            let here = checkout.directory == target.directory;
            let row = two_lines(ui, key_of(0, folder), name, &about.join(" · "), here, if here { Some((3.0, TEXT)) } else { None });
            if let Some(at_point) = row.secondary { self.menu = Some((at, at_point)); }
            if row.clicked && !here && enabled { open = Some(Open::Folder(checkout.directory.clone())); }
        }
        if let Some((at, point)) = self.menu {
            let Some(checkout) = rows.get(at) else { self.menu = None; return open; };
            let word = if &*checkout.kind == "worktree" { "Remove…" } else { "Forget…" };
            let menu = kit::menu(ui, "checkout-menu", point, "Checkout", &[MenuItem::new("New chat here").disabled(!enabled), MenuItem::new("Copy path"), MenuItem::new(word).danger().disabled(!enabled)]);
            match menu.chosen {
                Some(0) => open = Some(Open::NewChat(checkout.directory.clone())),
                Some(1) => { let _ = ui.request_clipboard_write(&checkout.directory); }
                Some(_) => self.remove = Some((checkout.directory.clone(), false)),
                None => {}
            }
            if menu.chosen.is_some() || menu.dismissed { self.menu = None; }
        }
        if let Some((directory, why)) = &self.question {
            let worktree = rows.iter().any(|row| row.directory == *directory && &*row.kind == "worktree");
            let (title, action) = if worktree { ("Remove 1 worktree?", "Remove") } else { ("Forget 1 checkout?", "Forget") };
            let body = if *why == Removed::Dirty { "1 worktree with uncommitted changes will be removed." } else { "1 checkout still has an open chat." };
            match kit::confirm(ui, "remove-checkout", title, body, action, true) {
                kit::Answer::Confirmed => { self.remove = Some((directory.clone(), true)); self.question = None; }
                kit::Answer::Cancelled => self.question = None,
                kit::Answer::Open => {}
            }
        }
        open
    }

    /// The open chats of these folders: those that need the person first, then the latest.
    pub fn chats(&self, store: &Store, sessions: &[SessionRow], target: &Target, row: Option<&Project>, rows: &mut Vec<usize>) {
        let local = store.gateways.iter().all(|peer| peer.id != target.machine);
        let folders = |directory: &str| directory == &*target.directory || row.is_some_and(|row| row.checkouts.iter().flatten().any(|row| &*row.directory == directory));
        let now = app_core::time::now_ms();
        rows.clear();
        rows.extend(sessions.iter().enumerate().filter(|(_, chat)| {
            (chat.node_id == target.machine || local && store.gateways.iter().all(|peer| peer.id != chat.node_id))
                && chat.closed_at.is_none() && chat.parent_id.is_empty() && folders(build_list::project_directory(chat))
        }).map(|(at, _)| at));
        rows.sort_unstable_by(|a, b| {
            let (a, b) = (&sessions[*a], &sessions[*b]);
            let needs = |chat| build_list::glyph(store, chat, now) == build_list::Glyph::NeedsYou;
            needs(b).cmp(&needs(a)).then_with(|| build_list::last_activity(b).cmp(&build_list::last_activity(a)))
        });
    }

    pub fn draw_chats(&mut self, ui: &mut Ui, store: &Store, sessions: &[SessionRow], chats: &[usize]) -> Option<Open> {
        let mut open = None;
        let now = app_core::time::now_ms();
        for at in chats.iter().take(if self.all_chats { usize::MAX } else { SHOWN }) {
            let chat = &sessions[*at];
            let needs = build_list::glyph(store, chat, now) == build_list::Glyph::NeedsYou;
            let row = two_lines(ui, key_of(1, &chat.id), &build_list::session_label(chat), &build_list::about(store, chat, now), needs, needs.then_some((6.0, SIGNAL)));
            if row.clicked { open = Some(Open::Chat(Route::Session { machine: chat.node_id.clone(), id: chat.id.clone(), filters: SessionQuery::default() })); }
        }
        if !self.all_chats && chats.len() > SHOWN && kit::word(ui, "all-chats", &text!("All {}", chats.len())).clicked { self.all_chats = true; }
        open
    }
}

struct Row { clicked: bool, secondary: Option<Point> }

/// A row of a name over what is known about it, its bar in the margin.
fn two_lines(ui: &mut Ui, key: i64, name: &str, about: &str, strong: bool, bar: Option<(f32, pxui::theme::ColorToken)>) -> Row {
    let node = Node::column().w(Size::Grow).min_h(*ROW_LIST).justify(Justify::Center).margin(Edges::ZERO.l(-16.0)).padding(Edges::ZERO.l(16.0));
    let row = kit::press(ui, key, name, node, &Pressable::DEFAULT.look(&WASH), |ui, _| {
        ui.label(name, BODY.weight(if strong { 600 } else { 400 }).grow().ellipsis());
        if !about.is_empty() { ui.label(about, META.grow().ellipsis()); }
    });
    if let Some((w, color)) = bar { kit::left_bar(ui, &row.handle, w, color, 0.0); }
    Row { clicked: row.clicked, secondary: build_list::context(ui, &row).then(|| build_list::press_point(ui, &row.handle)) }
}
