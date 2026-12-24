//! The project page's Git, Folders and Chats (web `git-identities/commits-as.tsx`, `sessions/{checkout-list,project-page}.tsx`).
use app_core::readers::project::{Target, git::{Binding, Removed}};
use app_core::readers::session_git::CommitsAs;
use app_core::readers::sessions::{Checkout, Project};
use app_core::readers::system_panes::GitIdentity;
use app_core::store::{SessionRow, Store};
use pxui::geom::{Edges, Rect};
use pxui::ui::{Align, Justify, MenuItem, Node, Size, key_of};
use pxui::{KeyCode, Mods, Point, Pressable, Ui};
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
    menu: Option<(Box<str>, Point)>,
    marked: Option<Vec<Box<str>>>,
    anchor: Option<Box<str>>,
    question: Vec<(Box<str>, Removed)>,
    gone: Vec<Box<str>>,
    removing: Vec<Box<str>>,
    failed: Vec<(Box<str>, Box<str>, bool)>,
    force: bool,
    all_chats: bool,
    pub binding: Option<Option<Binding>>,
    remove: Option<(Vec<Box<str>>, bool)>,
}

/// What the page should open.
pub enum Open { Chat(Route), Folder(Box<str>), NewChat(Box<str>), GlobalPackages }

fn owner(remote: &str) -> &str { remote.split('/').nth(1).unwrap_or(remote) }

fn not_verified(row: &GitIdentity) -> bool {
    row.github.as_ref().is_some_and(|github| github.noreply.as_deref() != Some(&*row.email) && !github.verified_emails.iter().flatten().any(|email| *email == row.email))
}

fn plural(count: u64, word: &str) -> app_core::text::Text { text!("{count} {word}{}", if count == 1 { "" } else { "s" }) }

fn worktree(row: &Checkout) -> bool { row.kind.as_ref() == "worktree" }

/// The main checkout, then the other clones, then the worktrees.
fn folders<'a, 'b>(rows: &'a [Checkout], gone: &'b [Box<str>], removing: &'b [Box<str>]) -> impl Iterator<Item = &'a Checkout> + use<'a, 'b> {
    (0..3).flat_map(move |rank| rows.iter().filter(move |row| {
        let kind = match row.kind.as_ref() { "main" => 0, "worktree" => 2, _ => 1 };
        kind == rank && !gone.contains(&row.directory) && !removing.contains(&row.directory)
    }))
}

#[derive(Clone, Copy)]
enum FolderGesture { Single, Range, Toggle, All }

impl Places {
    pub fn show_folders(&self, rows: &[Checkout]) -> bool {
        folders(rows, &self.gone, &self.removing).nth(1).is_some()
            || !self.removing.is_empty() || !self.question.is_empty() || !self.failed.is_empty()
    }

    pub fn removed(&mut self, outcomes: Vec<(Box<str>, Removed)>) {
        self.removing.clear();
        for (directory, outcome) in outcomes {
            match outcome {
                Removed::Gone => {
                    if let Some(marked) = &mut self.marked { marked.retain(|row| *row != directory); }
                    self.gone.push(directory);
                }
                Removed::Failed(error) => self.failed.push((directory, error, self.force)),
                blocked => self.question.push((directory, blocked)),
            }
        }
    }

    pub fn removal_failed(&mut self) { self.removing.clear(); }

    pub fn take_removal(&mut self) -> Option<(Vec<Box<str>>, bool)> {
        let (directories, force) = self.remove.take()?;
        self.removing.clone_from(&directories);
        self.failed.retain(|(directory, _, _)| !directories.contains(directory));
        self.force = force;
        Some((directories, force))
    }

    fn selected(&self, active: &str, directory: &str) -> bool {
        self.marked.as_ref().map_or(active == directory, |marked| marked.iter().any(|row| row.as_ref() == directory))
    }

    fn mark_folders(&mut self, rows: &[Checkout], active: &Box<str>, row: &Checkout, gesture: FolderGesture) {
        let visible = || folders(rows, &self.gone, &self.removing);
        match gesture {
            FolderGesture::Single => self.marked = None,
            FolderGesture::All => self.marked = Some(visible().filter(|row| worktree(row)).map(|row| row.directory.clone()).collect()),
            FolderGesture::Range => {
                let anchor = self.anchor.as_ref().unwrap_or(active);
                let from = visible().position(|row| row.directory == *anchor);
                if let Some(to) = visible().position(|item| item.directory == row.directory) {
                    let range = build_list::selection_range(from, to);
                    self.marked = Some(visible().enumerate().filter(|(at, _)| range.contains(at)).map(|(_, row)| row.directory.clone()).collect());
                }
            }
            FolderGesture::Toggle => {
                let marked = self.marked.get_or_insert_with(|| visible().filter(|row| row.directory == *active).map(|row| row.directory.clone()).collect());
                if let Some(at) = marked.iter().position(|item| *item == row.directory) { marked.remove(at); }
                else { marked.push(row.directory.clone()); }
            }
        }
        if matches!(gesture, FolderGesture::Single | FolderGesture::Toggle) { self.anchor = Some(row.directory.clone()); }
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

    pub fn draw_folders(&mut self, ui: &mut Ui, rows: &[Checkout], target: &Target, enabled: bool, dirty: &mut bool) -> Option<Open> {
        let enabled = enabled && self.removing.is_empty();
        let mut open = None;
        let mut gesture = None;
        let mut delete = false;
        let active = &target.directory;
        for checkout in folders(rows, &self.gone, &self.removing) {
            let is_worktree = worktree(checkout);
            let branch = checkout.branch.as_deref().filter(|name| !name.is_empty());
            let folder = &*checkout.directory;
            let name = if is_worktree { branch.unwrap_or_else(|| folder.rsplit(['/', '\\']).next().unwrap_or(folder)) } else { folder };
            let about = if is_worktree { "worktree" } else { branch.unwrap_or_default() };
            let chats = (checkout.sessions > 0).then(|| plural(checkout.sessions, "chat"));
            let about = text!("{about}{}{}", if !about.is_empty() && chats.is_some() { " · " } else { "" }, chats.as_ref().map_or("", |value| value.as_str()));
            let selected = self.selected(active, folder);
            let row = two_lines(ui, key_of(0, folder), name, &about, selected, true, selected.then_some((3.0, TEXT)));
            if let Some(at_point) = row.secondary { self.menu = Some((checkout.directory.clone(), at_point)); }
            if row.clicked && enabled {
                gesture = Some((checkout, if ui.key_down(KeyCode::Shift) { FolderGesture::Range }
                    else if ui.key_down(KeyCode::Meta) || ui.key_down(KeyCode::Ctrl) { FolderGesture::Toggle }
                    else { FolderGesture::Single }));
            }
            if row.focused && enabled && self.menu.is_none() && self.question.is_empty() {
                if ui.key_pressed(KeyCode::Char('a'), Mods::META) || ui.key_pressed(KeyCode::Char('a'), Mods::CTRL) {
                    gesture = Some((checkout, FolderGesture::All));
                }
                delete |= ui.key_pressed(KeyCode::Delete, Mods::NONE) || ui.key_pressed(KeyCode::Backspace, Mods::NONE);
            }
        }
        if let Some((checkout, gesture)) = gesture {
            self.mark_folders(rows, active, checkout, gesture);
            if matches!(gesture, FolderGesture::Single) && checkout.directory != *active { open = Some(Open::Folder(checkout.directory.clone())); }
            *dirty = true;
        }
        let mut remove_from = None;
        if let Some((folder, point)) = &self.menu {
            if let Some(checkout) = folders(rows, &self.gone, &self.removing).find(|row| row.directory == *folder) {
                let targets = |row: &Checkout| if self.selected(active, folder) { self.selected(active, &row.directory) } else { row.directory == *folder };
                let removing_worktrees = folders(rows, &self.gone, &self.removing).any(|row| targets(row) && worktree(row));
                let word = if removing_worktrees { "Remove…" } else { "Forget…" };
                let menu = kit::menu(ui, "checkout-menu", *point, "Checkout", &[MenuItem::new("New chat here").disabled(!enabled), MenuItem::new("Copy path"), MenuItem::new(word).danger().disabled(!enabled)]);
                match menu.chosen {
                    Some(0) => open = Some(Open::NewChat(checkout.directory.clone())),
                    Some(1) => { let _ = ui.request_clipboard_write(&checkout.directory); }
                    Some(_) => remove_from = Some(checkout),
                    None => {}
                }
                if menu.chosen.is_some() || menu.dismissed { self.menu = None; }
            } else { self.menu = None; }
        }
        if delete || remove_from.is_some() {
            let single = remove_from.filter(|row| !self.selected(active, &row.directory));
            let directories: Vec<_> = folders(rows, &self.gone, &self.removing)
                .filter(|row| single.map_or_else(|| self.selected(active, &row.directory), |item| item.directory == row.directory))
                .map(|row| row.directory.clone()).collect();
            if !directories.is_empty() { self.remove = Some((directories, false)); *dirty = true; }
        }
        for (directory, error, force) in &self.failed {
            ui.id(key_of(2, directory), |ui| ledger::row(ui, directory, error, ledger::Line::Acts, |ui| {
                if enabled && kit::word(ui, "retry-checkout-removal", "Retry").clicked {
                    self.remove = Some((vec![directory.clone()], *force));
                    *dirty = true;
                }
            }));
        }
        if !self.question.is_empty() {
            let worktrees = self.question.iter().filter(|(directory, _)| rows.iter().any(|row| row.directory == *directory && worktree(row))).count();
            let others = self.question.len() - worktrees;
            let work = plural(worktrees as u64, "worktree");
            let other = plural(others as u64, "checkout");
            let title = match (worktrees, others) {
                (0, _) => text!("Forget {other}?"), (_, 0) => text!("Remove {work}?"), _ => text!("Remove {work} and forget {other}?"),
            };
            let dirty_count = self.question.iter().filter(|(_, why)| *why == Removed::Dirty).count() as u64;
            let open_count = self.question.len() as u64 - dirty_count;
            let dirty_note = text!("{} with uncommitted changes will be removed.", plural(dirty_count, "worktree"));
            let open_note = text!("{} still {} open {}.", plural(open_count, "checkout"), if open_count == 1 { "has an" } else { "have" }, if open_count == 1 { "chat" } else { "chats" });
            let body = match (dirty_count, open_count) {
                (0, _) => open_note, (_, 0) => dirty_note, _ => text!("{dirty_note} {open_note}"),
            };
            match kit::confirm(ui, "remove-checkouts", &title, &body, if worktrees > 0 { "Remove" } else { "Forget" }, true) {
                kit::Answer::Confirmed if enabled => {
                    self.remove = Some((self.question.drain(..).map(|(directory, _)| directory).collect(), true));
                    *dirty = true;
                }
                kit::Answer::Cancelled => { self.question.clear(); *dirty = true; }
                _ => {}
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
            let row = two_lines(ui, key_of(1, &chat.id), &build_list::session_label(chat), &build_list::about(store, chat, now), needs, false, needs.then_some((6.0, SIGNAL)));
            if row.clicked { open = Some(Open::Chat(Route::Session { machine: chat.node_id.clone(), id: chat.id.clone(), filters: SessionQuery::default() })); }
        }
        if !self.all_chats && chats.len() > SHOWN && kit::word(ui, "all-chats", &text!("All {}", chats.len())).clicked { self.all_chats = true; }
        open
    }
}

struct Row { clicked: bool, focused: bool, secondary: Option<Point> }

/// A row of a name over what is known about it, its bar in the margin.
fn two_lines(ui: &mut Ui, key: i64, name: &str, about: &str, strong: bool, selectable: bool, bar: Option<(f32, pxui::theme::ColorToken)>) -> Row {
    let node = Node::column().w(Size::Grow).min_h(*ROW_LIST).justify(Justify::Center).margin(Edges::ZERO.l(-16.0)).padding(Edges::ZERO.l(16.0));
    let row = kit::press(ui, key, name, node, &Pressable::DEFAULT.look(&WASH).focus_on_click(selectable).selected(selectable && strong), |ui, _| {
        ui.label(name, BODY.weight(if strong { 600 } else { 400 }).grow().ellipsis());
        if !about.is_empty() { ui.label(about, META.grow().ellipsis()); }
    });
    if let Some((w, color)) = bar { kit::left_bar(ui, &row.handle, w, color, 0.0); }
    Row { clicked: row.clicked, focused: row.focused, secondary: build_list::context(ui, &row).then(|| build_list::press_point(ui, &row.handle)) }
}

#[test]
fn project_checkouts_selects_worktrees_and_confirms_blockers_together() {
    use pxui::{Event, Role, doc, testing};
    let rows = [
        Checkout { directory: "/main".into(), kind: "main".into(), ..Default::default() },
        Checkout { directory: "/one".into(), kind: "worktree".into(), ..Default::default() },
        Checkout { directory: "/two".into(), kind: "worktree".into(), ..Default::default() },
        Checkout { directory: "/three".into(), kind: "worktree".into(), ..Default::default() },
    ];
    let target = Target { machine: "desk".into(), directory: "/main".into() };
    let mut places = Places::default();
    places.mark_folders(&rows, &target.directory, &rows[2], FolderGesture::Range);
    assert!(places.selected("/main", "/one"));
    assert!(places.selected("/main", "/two"));
    assert!(!places.selected("/main", "/three"));
    places.mark_folders(&rows, &target.directory, &rows[1], FolderGesture::Toggle);
    assert!(!places.selected("/main", "/one"));
    let mut draw = |ui: &mut Ui| { places.draw_folders(ui, &rows, &target, true, &mut false); };
    let mut ui = doc::frames(2, &mut draw);
    let main = testing::find(&ui, Role::Button, "/main").unwrap();
    testing::click(&mut ui, f64::from(main.x + 35.0), f64::from(main.y + 10.0), &mut draw);
    const CTRL: u32 = 0x11_0000 + 10;
    testing::frame(&mut ui, &[
        Event::key(Event::KEY_PRESSED, CTRL),
        Event::key(Event::KEY_PRESSED, u32::from('a')),
    ], &mut draw);
    testing::frame(&mut ui, &[
        Event::key(Event::KEY_RELEASED, u32::from('a')),
        Event::key(Event::KEY_RELEASED, CTRL),
    ], &mut draw);
    testing::key(&mut ui, KeyCode::Backspace, &mut draw);
    let (directories, force) = places.take_removal().unwrap();
    assert_eq!(directories, [Box::<str>::from("/one"), "/two".into(), "/three".into()]);
    assert!(!force);
    places.removed(vec![("/one".into(), Removed::Dirty), ("/two".into(), Removed::OpenChat), ("/three".into(), Removed::Gone)]);
    let mut draw = |ui: &mut Ui| { places.draw_folders(ui, &rows, &target, true, &mut false); };
    let mut ui = doc::frames(2, &mut draw);
    assert!(testing::find(&ui, Role::Heading, "Remove 2 worktrees?").is_some());
    assert!(testing::find(&ui, Role::Label, "1 worktree with uncommitted changes will be removed. 1 checkout still has an open chat.").is_some());
    let remove = testing::find(&ui, Role::Button, "Remove").unwrap();
    testing::click(&mut ui, f64::from(remove.x + 5.0), f64::from(remove.y + 5.0), &mut draw);
    assert_eq!(places.take_removal(), Some((vec!["/one".into(), "/two".into()], true)));
}
