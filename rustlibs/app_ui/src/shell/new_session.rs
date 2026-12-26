pub mod github;
pub mod packages;

use app_core::text::Text;
use smallvec::SmallVec;
use app_core::client::{Error, ErrorKind};
use app_core::conversation::Command;
use app_core::readers::{
    agents::AgentAccount,
    launch::{FirstImage, FolderPage, PastChat, Start, StartOptions},
    sessions::{Checkout, Project},
    system_panes::GitIdentity,
};
use app_core::snapshot::View;
use app_core::store::{ConfigKind, ConfigSetting, Store};
use pxui::ui::{Node, Size};
use pxui::{
    Label, Overlay, Picker, Ui,
};

use crate::chat::{composer::Reference, ChatConfig, ConfigAction, ConfigView};
use crate::crew::field::{tagged_area, Area, Tag};
use crate::crew::pick::{picker_foot, Choice, Open};
use crate::kit::{self, BODY, META, S};
use crate::route::Route;
use super::build_list::harness_name;
use pxui::geom::Edges;
use app_core::readers::session_git::CommitsAs;
use crate::crew::{face::Look, Crew};
use pxui::ui::{Align, MenuItem};
use pxui::{Point, Rect};

#[derive(Clone, Debug)]
pub enum Read {
    /// The folders used before.
    Recent,
    Browse(Box<str>),
    CreateFolder { parent: Box<str>, name: Box<str> },
    Found,
    Details(Box<str>),
    Github(github::Request),
    Packages(packages::Read),
    Options(StartOptions),
    /// The conversations the agent can continue in this folder.
    Past(StartOptions),
    /// The files a message can name.
    Files(Box<str>),
}

pub enum Data {
    Recent(Vec<Project>),
    Browse(FolderPage),
    CreatedFolder(FolderPage),
    Found(Vec<Project>),
    Details(Option<Project>),
    Github(github::Data),
    Packages(packages::Data),
    /// What the agent offers in this folder, its commands, and who commits there.
    Options(Vec<ConfigSetting>, Vec<Command>, Option<CommitsAs>),
    Files(Vec<Box<str>>),
    Past(Vec<PastChat>),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Source {
    #[default]
    Recent,
    Browse,
    Github,
}

pub(super) fn worktree_checkout(row: &Checkout) -> bool {
    row.kind.as_ref() != "worktree" && row.branch.as_ref().is_some_and(|branch| !branch.is_empty())
}

/// This gateway's own machine.
pub(crate) const LOCAL: &str = "local";

/// What makes a folder the same project on another machine.
#[derive(Clone)]
struct Ident { name: Box<str>, origin: Option<Box<str>> }

impl Ident {
    fn of(row: &Project) -> Self { Self { name: row.name.clone(), origin: row.project_origin.clone() } }

    /// Its repository says so; its name does where one of them has none.
    fn is(&self, row: &Project) -> bool {
        same_project(&self.name, self.origin.as_deref(), row)
    }
}

fn same_project(name: &str, origin: Option<&str>, row: &Project) -> bool {
    match (origin, row.project_origin.as_deref()) {
        (Some(own), Some(other)) => own.eq_ignore_ascii_case(other),
        _ => name == &*row.name,
    }
}

#[derive(Default)]
struct ProjectLists {
    recent: Vec<Project>,
    found: Vec<Project>,
    recent_done: bool,
    found_done: bool,
    recent_error: Option<Error>,
    found_error: Option<Error>,
}

impl ProjectLists {
    fn rows(&self) -> impl Iterator<Item = &Project> + Clone {
        self.recent.iter().chain(&self.found)
    }

    fn row(&self, index: usize) -> &Project {
        if index < self.recent.len() { &self.recent[index] } else { &self.found[index - self.recent.len()] }
    }
}

#[derive(Default)]
pub struct NewSheet {
    pub open: bool,
    dismissed: bool,
    node: Box<str>,
    picking: Open,
    config: ChatConfig,
    /// Another way to a folder is open in place of the list.
    panel: bool,
    source: Source,
    terminal: bool,
    path: String,
    new_folder: Option<String>,
    prompt: String,
    images: Vec<FirstImage>,
    thumbnails: Vec<Option<pxui::Image>>,
    attach: bool,
    imports: usize,
    attachment_target: u64,
    directory: Box<str>,
    harness: Box<str>,
    /// The agent was chosen by hand, so what loads later leaves it.
    picked_agent: bool,
    past: Vec<PastChat>,
    past_target: Option<StartOptions>,
    past_failed: Option<Error>,
    resuming: bool,
    resume: Option<usize>,
    /// Resume without sending the message.
    resume_only: bool,
    mode: Box<str>,
    identity: Option<Box<str>>,
    projects: ProjectLists,
    lists_asked: Vec<Box<str>>,
    restored: bool,
    saved_choice: Option<(Box<str>, StartOptions)>,
    project_chosen: bool,
    details_loading: bool,
    checkout_detail: Option<Result<Option<Project>, Error>>,
    placed: Option<Box<str>>,
    /// The project chosen before the machine changed, until this one's copy is found.
    wanted: Option<Ident>,
    /// The projects of the other machines, and those not on this one: machine and row.
    others: Vec<(Box<str>, ProjectLists)>,
    elsewhere: Vec<(usize, usize)>,
    folder: Option<FolderPage>,
    /// The folder last asked for, as typed, and whether `folder` is it.
    asked: Box<str>,
    listed: bool,
    folder_fresh: bool,
    folder_choice: usize,
    show_hidden: bool,
    browse_node: Option<Box<str>>,
    folder_field: Option<pxui::Handle>,
    agents: Vec<AgentAccount>,
    agents_errors: std::collections::BTreeMap<Box<str>, Error>,
    agents_loaded: bool,
    /// Each machine's harnesses as last read, shown at once while they are read again.
    agents_known: Vec<(Box<str>, Vec<AgentAccount>)>,
    agents_pending: Vec<Box<str>>,
    lists_pending: Vec<Box<str>>,
    identities_requested: bool,
    /// The machines asked for their harnesses since the sheet opened.
    agents_asked: Vec<Box<str>>,
    identities: Vec<GitIdentity>,
    git: Option<CommitsAs>,
    git_menu: Option<Rect>,
    modes: Vec<Box<str>>,
    option_target: Option<StartOptions>,
    options: Vec<ConfigSetting>,
    options_need_update: bool,
    refresh_options: bool,
    options_loading: bool,
    options_error: Option<Error>,
    commands: Vec<Command>,
    files: Vec<Box<str>>,
    /// The folder "files" is of.
    files_of: Box<str>,
    tag: Tag,
    references: Vec<Reference>,
    option_picks: Vec<(usize, usize)>,
    github: github::Picker,
    packages: packages::Packages,
    include_packages: bool,
    checkout: Box<str>,
    carry: bool,
    read: Option<Read>,
    failed_read: Option<(Read, Error)>,
    generation: u64,
    reading: bool,
    /// The read under way only looks for GitHub repositories, so nothing waits for it.
    searching: bool,
    start: bool,
    saving: Option<Box<str>>,
    progress: Vec<Progress>,
}

#[test]
fn a_recovered_start_keeps_the_new_session_sheet_available() {
    let mut sheet = fixture();
    let store = Store::default();
    assert!(sheet.start_enabled(&store));

    sheet.record_start("recovered-on-another-machine".into(), false);

    assert!(sheet.start_enabled(&store));
}

#[test]
fn new_session_includes_prepared_files_only_in_the_chat_claim() {
    use app_core::images::Attachment;
    use pxui::{FrameIn, Role, testing};
    let mut sheet = fixture();
    let store = app_core::fixtures::store();
    let target = sheet.attachment_target().unwrap();
    sheet.prompt.clear();
    sheet.attachment_started();
    assert!(!sheet.start_enabled(&store));
    assert!(sheet.attachment_finished(target, Ok(vec![Attachment::Bytes {
        name: "start-report.txt".into(), contents: std::sync::Arc::new(b"abc".to_vec()),
    }])));
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for _ in 0..2 {
        ui.frame(&FrameIn::new(1200.0, 900.0), &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }).unwrap();
    }
    assert!(testing::find(&ui, Role::Label, "start-report.txt").is_some());
    let pictures = pxui::images::Images::default();
    let mut wants = pxui::images::Request::default();
    sheet.load_thumbnails(&pictures);
    pictures.requests(None, &mut wants);
    assert!(wants.wants().is_empty());
    sheet.images[0].name = "screen.png".into();
    sheet.load_thumbnails(&pictures);
    pictures.requests(None, &mut wants);
    assert_eq!(wants.path(0), sheet.attached()[0].preview_key().1);
    sheet.images[0].name = "start-report.txt".into();
    assert!(sheet.start_enabled(&store));
    sheet.terminal = true;
    sheet.start = true;
    assert!(sheet.take_start().unwrap().1.first_images.is_empty());
    sheet.terminal = false;
    sheet.start = true;
    let start = sheet.take_start().unwrap().1;
    assert_eq!(&*start.first_images[0].name, "start-report.txt");
    assert_eq!(start.first_images[0].data.as_slice(), b"abc");
    sheet.record_start("test-start".into(), false);
    sheet.await_start_record("test-start".into());
    assert!(!sheet.start_enabled(&store));
    assert_eq!(sheet.images, start.first_images);
    let start = Start { id: "test-start".into(), ..start };
    sheet.clear_recorded_input(&start);
    assert!(sheet.images.is_empty());
}

struct Progress {
    id: Box<str>,
    terminal: bool,
    error: Option<Error>,
    retry: bool,
    since: Option<f64>,
}

impl NewSheet {
    pub fn record_start(&mut self, id: Box<str>, terminal: bool) {
        self.progress.push(Progress {
            id,
            terminal,
            error: None,
            retry: false,
            since: None,
        });
    }

    pub fn await_start_record(&mut self, id: Box<str>) {
        self.saving = Some(id);
    }

    pub fn clear_recorded_input(&mut self, input: &Start) {
        if self.saving.as_ref() != Some(&input.id) {
            return;
        }
        self.saving = None;
        if input.transport.as_ref() == "acp" && self.prompt.trim() == input.first_message.as_ref()
            && self.images == input.first_images
        {
            self.prompt.clear();
            self.images.clear();
        }
    }

    pub fn finish_start(&mut self, id: &str, result: Result<(), Error>) {
        match result {
            Ok(()) => self.progress.retain(|progress| progress.id.as_ref() != id),
            Err(error) => {
                if let Some(progress) = self.progress.iter_mut().find(|progress| progress.id.as_ref() == id) {
                    progress.error = Some(error);
                }
            }
        }
    }

    pub fn take_start_retry(&mut self) -> Option<Box<str>> {
        let progress = self.progress.iter_mut().find(|progress| progress.retry)?;
        progress.retry = false;
        progress.error = None;
        progress.since = None;
        Some(progress.id.clone())
    }

    pub(super) fn draw_progress(&mut self, ui: &mut Ui, route: &Route) -> bool {
        let Some(progress) = self.progress.iter_mut().find(|progress| {
            matches!(route, Route::Session { id, .. } if progress.id == *id)
        }) else {
            return false;
        };
        if let Some(error) = &progress.error {
            progress.retry = draw_start_failure(ui, error);
        } else if progress.terminal {
            let since = *progress.since.get_or_insert_with(|| ui.now());
            ui.row(Node::row().gap(8.0), |ui| crate::chat::working(ui, since, "Starting"));
        }
        progress.retry
    }

    pub fn sync(&mut self, route: &Route) {
        let was_open = self.open;
        self.open = matches!(route, Route::Sessions { filters } | Route::Session { filters, .. } if filters.new);
        if !self.open {
            self.panel = false;
            self.agents_asked.clear();
            self.lists_asked.clear();
            self.identities_requested = false;
        } else if !was_open {
            self.refresh_options = true;
        }
    }

    /// Starts in this folder instead of the last one used.
    pub(super) fn place(&mut self, node: &str, folder: Box<str>) {
        self.placed = Some(folder);
        self.choose_machine(node);
    }

    pub(super) fn launch(&mut self, launch: super::new_menu::Launch, place: Option<(Box<str>, Box<str>)>) {
        use super::new_menu::Launch;
        if let Some((node, folder)) = place { self.place(&node, folder); }
        self.terminal = launch == Launch::Terminal;
        (self.resuming, self.resume) = (false, None);
        if launch == Launch::Worktree {
            if self.source == Source::Github { self.choose_machine(LOCAL); }
            self.checkout = "new".into();
        } else if self.checkout.as_ref() == "new" {
            self.checkout = "".into();
        }
    }

    pub fn reset(&mut self) {
        let generation = self.generation.wrapping_add(1);
        *self = Self {
            generation,
            attachment_target: self.attachment_target.wrapping_add(1),
            ..Self::default()
        };
    }

    pub fn attachment_target(&self) -> Option<u64> {
        (self.open && !self.terminal).then_some(self.attachment_target)
    }

    pub fn take_attach(&mut self) -> Option<u64> {
        if std::mem::take(&mut self.attach) { self.attachment_target() } else { None }
    }

    pub fn attachment_budget(&self, target: u64) -> Option<(usize, u64)> {
        if self.attachment_target() != Some(target) { return None; }
        Some((32usize.saturating_sub(self.images.len()), app_core::images::ATTACHMENT_LIMIT.saturating_sub(self.images.iter().map(|file| file.data.len() as u64).sum())))
    }

    pub fn attachment_started(&mut self) { self.imports += 1; }

    pub fn attachment_finished(&mut self, target: u64, files: Result<Vec<app_core::images::Attachment>, Error>) -> bool {
        if target != self.attachment_target { return true; }
        self.imports = self.imports.saturating_sub(1);
        let Some((slots, remaining)) = self.attachment_budget(target) else { return true; };
        let Ok(files) = files else { return false; };
        if files.len() > slots || files.iter().map(app_core::images::Attachment::resident_bytes).sum::<u64>() > remaining {
            return false;
        }
        self.images.extend(files.into_iter().filter_map(|file| match file {
            app_core::images::Attachment::Bytes { name, contents } if !contents.is_empty() => Some(FirstImage { name, data: contents }),
            _ => None,
        }));
        true
    }

    /// The files waiting to be sent with the first message.
    pub fn attached(&self) -> Vec<app_core::images::Attachment> {
        self.images.iter().map(|file| app_core::images::Attachment::Bytes { name: file.name.clone(), contents: file.data.clone() }).collect()
    }

    /// Takes the pictures of the attached images for the next frame, asking for the missing ones.
    pub fn load_thumbnails(&mut self, images: &pxui::images::Images) {
        self.thumbnails = self.attached().iter().map(|file| crate::chat::composer::thumbnail(images, file)).collect();
    }

    pub(super) fn dismiss(&mut self) { self.dismissed = true; }

    pub fn take_dismissed(&mut self) -> bool {
        std::mem::take(&mut self.dismissed)
    }

    pub fn restore(&mut self, store: &Store) {
        if !self.open || self.restored { return; }
        self.restored = true;
        let choice = store.views.iter().find_map(|view| match view {
            View::Choice(node, target) => Some((node, target)),
            _ => None,
        });
        let starting = self.node.is_empty();
        if starting { self.node = choice.map_or(LOCAL, |(node, _)| node).into(); }
        for view in store.views.iter() {
            match view {
                View::Harnesses(node, agents) => self.agents_known.push((node.clone(), agents.clone())),
                View::Recent(node, rows) if &**node != LOCAL || store.projects.is_empty() => {
                    self.lists_for(node).recent.clone_from(rows);
                }
                View::Found(node, rows) => self.lists_for(node).found.clone_from(rows),
                _ => {}
            }
        }
        if !store.projects.is_empty() { self.lists_for(LOCAL).recent.clone_from(&store.projects); }
        self.show_agents();
        if starting {
            self.path.push_str("~/");
            if let Some((node, target)) = choice {
                let worktree = self.checkout.as_ref() == "new";
                self.pick_project(target.directory.clone(), false);
                if worktree { self.checkout = "new".into(); }
                self.harness.clone_from(&target.harness);
                self.mode.clone_from(&target.mode);
                if !self.mode.is_empty() && !self.modes.contains(&self.mode) { self.modes.push(self.mode.clone()); }
                self.picked_agent = true;
                self.saved_choice = Some((node.clone(), target.clone()));
            }
        }
        self.defaults_from_projects();
        if !self.directory().is_empty() && !self.options_current() {
            self.restore_options(store);
            self.refresh_options = true;
        }
    }

    pub fn save_choice(&mut self, save: impl FnOnce(View) -> bool) {
        if self.source == Source::Github || self.node.is_empty() || self.directory().is_empty() || self.harness.is_empty()
            || self.saved_choice.as_ref().is_some_and(|(node, target)| *node == self.node && self.matches_options(target)) {
            return;
        }
        let target = self.start_options();
        if save(View::Choice(self.node.clone(), target.clone())) { self.saved_choice = Some((self.node.clone(), target)); }
    }

    fn machines<'a>(&'a self, store: &'a Store) -> impl Iterator<Item = &'a str> {
        std::iter::once(&*self.node).filter(|node| !node.is_empty()).chain([LOCAL]).chain(store.gateways.iter().map(|row| &*row.id))
    }

    pub fn next_agents(&mut self, store: &Store) -> Option<Box<str>> {
        if !self.open { return None; }
        let node: Box<str> = self.machines(store).find(|id| self.agents_asked.iter().chain(&self.agents_pending).all(|asked| &**asked != *id))?.into();
        self.agents_asked.push(node.clone());
        self.agents_pending.push(node.clone());
        Some(node)
    }

    pub fn next_lists(&mut self, store: &Store) -> Option<Box<str>> {
        if !self.open { return None; }
        let node: Box<str> = self.machines(store).find(|id| self.lists_asked.iter().chain(&self.lists_pending).all(|asked| &**asked != *id))?.into();
        self.lists_asked.push(node.clone());
        self.lists_pending.push(node.clone());
        let lists = self.lists_for(&node);
        (lists.recent_done, lists.found_done) = (false, false);
        Some(node)
    }

    pub fn needs_identities(&self) -> bool { self.open && !self.identities_requested }

    pub fn requested_identities(&mut self) { self.identities_requested = true; }

    pub fn finish_identities(&mut self, identities: Vec<GitIdentity>) { self.identities = identities; }

    pub fn finish_agents(&mut self, node: &str, agents: Result<Vec<AgentAccount>, Error>) {
        self.agents_pending.retain(|pending| &**pending != node);
        if !self.agents_asked.iter().any(|asked| &**asked == node) { self.agents_asked.push(node.into()); }
        match agents {
            Ok(agents) => {
                self.agents_errors.remove(node);
                self.agents_known.retain(|(known, ..)| &**known != node);
                self.agents_known.push((node.into(), agents));
                if &*self.node == node { self.show_agents(); }
            }
            Err(error) => { self.agents_errors.insert(node.into(), error); }
        }
    }

    fn show_agents(&mut self) {
        let Some((_, agents)) = self.agents_known.iter().find(|(node, ..)| *node == self.node) else { return; };
        self.agents.clone_from(agents);
        self.agents_loaded = true;
        if self.harness.is_empty() {
            self.harness = self.agents.iter().find(|agent| agent.installed).map_or_else(|| "claude".into(), |agent| agent.harness.clone());
        }
    }

    fn lists_for(&mut self, node: &str) -> &mut ProjectLists {
        if &*self.node == node { return &mut self.projects; }
        let index = self.others.iter().position(|(known, _)| &**known == node).unwrap_or_else(|| {
            self.others.push((node.into(), ProjectLists::default()));
            self.others.len() - 1
        });
        &mut self.others[index].1
    }

    pub fn finish_lists(&mut self, node: &str, read: Read, result: Result<Data, Error>) {
        let lists = self.lists_for(node);
        match (read, result) {
            (Read::Recent, result) => {
                lists.recent_done = true;
                lists.recent_error = match result {
                    Ok(Data::Recent(rows)) => { lists.recent = rows; None }
                    Ok(_) => Some(ErrorKind::InvalidResponse.into()),
                    Err(error) => Some(error),
                };
            }
            (Read::Found, result) => {
                lists.found_done = true;
                lists.found_error = match result {
                    Ok(Data::Found(rows)) => { lists.found = rows; None }
                    Ok(_) => Some(ErrorKind::InvalidResponse.into()),
                    Err(error) => Some(error),
                };
            }
            _ => return,
        }
        if lists.recent_done && lists.found_done {
            self.lists_pending.retain(|pending| &**pending != node);
            if !self.lists_asked.iter().any(|asked| &**asked == node) { self.lists_asked.push(node.into()); }
        }
        if let Some(row) = self.projects.rows().find(|row| row.directory == self.directory) {
            add_modes(&mut self.modes, row);
        }
        self.defaults_from_projects();
    }

    pub fn next_read(&mut self, store: &Store) -> Option<(u64, Box<str>, Read)> {
        if !self.open { return None; }
        self.restore(store);
        if self.read.is_none() {
            if let Some(read) = self.packages.take_read() {
                self.queue(Read::Packages(read));
            }
        }
        if self.read.is_none() && !self.reading && self.needs_details() {
            self.queue(Read::Details(self.directory.clone()));
        }
        // Identity, history and file reads can also touch the checkout.
        let can_read_project = self.source == Source::Github || self.project_chosen
            || self.listed_project().is_some_and(|row| !row.details_deferred);
        if can_read_project && self.read.is_none() && !self.reading && !self.terminal && !self.directory().is_empty()
            && self.agents.iter().any(|agent| agent.installed && agent.harness == self.harness)
            && (!self.options_current() || self.refresh_options)
        {
            if !self.options_current() { self.restore_options(store); }
            self.refresh_options = false;
            self.queue(Read::Options(self.start_options()));
        }
        if can_read_project && self.read.is_none() && !self.reading && !self.terminal && self.source != Source::Github && self.options_current() && self.past_target != self.option_target {
            self.past_target = self.option_target.clone();
            self.forget_past();
            if let Some(target) = self.past_target.clone() { self.queue(Read::Past(target)); }
        }
        if can_read_project && self.read.is_none() && !self.reading && !self.terminal && self.source != Source::Github && self.prompt.contains('@') {
            let folder = self.resumed().map_or(self.directory(), |past| &*past.cwd);
            if !folder.is_empty() && *folder != *self.files_of {
                self.files_of = folder.into();
                self.files.clear();
                self.queue(Read::Files(self.files_of.clone()));
            }
        }
        self.read.take().map(|read| {
            let node = if matches!(read, Read::Browse(_) | Read::CreateFolder { .. }) { self.browse_node.as_ref().unwrap_or(&self.node) } else { &self.node };
            (self.generation, node.clone(), read)
        })
    }

    fn forget_past(&mut self) {
        self.past.clear();
        (self.past_failed, self.resume) = (None, None);
    }

    /// The conversation a start continues.
    fn resumed(&self) -> Option<&PastChat> { self.past.get(self.resume.filter(|_| self.resuming && !self.terminal && self.source != Source::Github)?) }

    fn browsed(&mut self, page: FolderPage) {
        self.folder_choice = 0;
        self.folder = Some(page);
        self.listed = true;
    }

    /// Goes to a folder: its path in the field, its folders under it.
    fn enter(&mut self, path: &str) {
        self.path = with_separator(path);
        self.type_path();
    }

    /// Reads the folder the typed path is in; its last part only filters.
    fn type_path(&mut self) {
        self.folder_choice = 0;
        let (folder, _) = split_path(&self.path);
        if folder.is_empty() || *folder == *self.asked && (self.listed || self.reading) { return; }
        (self.asked, self.listed) = (folder.into(), false);
        self.queue(Read::Browse(self.asked.clone()));
    }

    pub fn finish_read(&mut self, generation: u64, read: Read, result: Result<Data, Error>) {
        if generation != self.generation {
            return;
        }
        self.reading = false;
        self.options_loading = false;
        self.details_loading = false;
        let searching = std::mem::take(&mut self.searching);
        if matches!(&read, Read::Details(directory) if directory.as_ref() != self.directory()) { return; }
        match result {
            Ok(Data::Recent(projects)) => { self.projects.recent = projects; self.defaults_from_projects(); },
            Ok(Data::Found(rows)) => { self.projects.found = rows; self.defaults_from_projects(); },
            Ok(Data::Details(row)) => {
                if let Some(row) = &row { add_modes(&mut self.modes, row); }
                self.checkout_detail = Some(Ok(row));
            }
            Ok(Data::Browse(page)) => self.browsed(page),
            Ok(Data::CreatedFolder(page)) => {
                let directory = page.path.clone();
                self.path = with_separator(&directory);
                self.asked = self.path.as_str().into();
                self.browsed(page);
                self.new_folder = None;
                self.panel = false;
                self.pick_browsed_folder(directory);
            }
            Ok(Data::Github(data)) => {
                if let Some(request) = self.github.apply(data) {
                    self.queue(Read::Github(request));
                    (self.searching, self.reading) = (searching, !searching);
                } else if self.wanted.is_some() && self.source == Source::Github && self.github.loaded && self.github.chosen().is_none() {
                    // No GitHub account can clone it.
                    self.browse(Source::Browse);
                }
            }
            Ok(Data::Packages(data)) => self.packages.apply(data),
            Ok(Data::Options(options, commands, git)) => {
                (self.git, self.commands) = (git, commands);
                if self.option_picks.is_empty() { self.options = options; }
                self.options_need_update = false;
            }
            Ok(Data::Past(rows)) => self.past = rows,
            Ok(Data::Files(files)) => self.files = files,
            Err(_) if matches!(read, Read::Files(_)) => {}
            Err(error) if matches!(read, Read::Past(_)) => self.past_failed = Some(error),
            Err(_) if searching => {}
            Err(error) if matches!(read, Read::Options(_)) => {
                self.options_need_update = error.kind == ErrorKind::NeedsUpdate && self.options.is_empty();
                self.options_error = Some(error);
            }
            Err(error) if matches!(read, Read::Details(_)) => self.checkout_detail = Some(Err(error)),
            Err(error) => self.failed_read = Some((read, error)),
        }
    }

    /// Offers these folders and starts in the one asked for, else the last one used with the agent it had.
    fn defaults_from_projects(&mut self) {
        self.index_elsewhere();
        if !self.directory.is_empty() || self.source != Source::Recent { return; }
        let explicit = self.placed.is_some();
        let folder = |project: &Project| project.directory.clone();
        let folder = match &self.wanted {
            _ if self.placed.is_some() => self.placed.take(),
            Some(wanted) => {
                let copy = self.projects().find(|project| wanted.is(project)).map(folder);
                if copy.is_none() { return self.bring(); }
                copy
            }
            None => self.projects.recent.iter().find(|project| project.available).map(folder),
        };
        match folder {
            Some(folder) => {
                let harness = (!self.picked_agent).then(|| std::mem::take(&mut self.harness)).unwrap_or_default();
                let worktree = self.checkout.as_ref() == "new";
                self.pick_project(folder, explicit);
                if worktree { self.checkout = "new".into(); }
                if self.harness.is_empty() { self.harness = harness; }
            }
            None => self.mode = "default".into(),
        }
    }

    /// This machine's projects a chat can start in.
    fn projects(&self) -> impl Iterator<Item = &Project> + Clone { self.projects.rows().filter(|row| row.available) }

    /// The machine has no copy of the wanted project: clones it from GitHub, else a folder has to be chosen.
    fn bring(&mut self) {
        if !self.projects.recent_done || !self.projects.found_done
            || self.projects.recent_error.is_some() || self.projects.found_error.is_some() { return; }
        let origin = self.wanted.as_ref().and_then(|wanted| wanted.origin.as_deref()?.strip_prefix("github.com/")?.split_once('/'));
        match origin.map(|(owner, name)| self.github.clone_of(owner, name)) {
            Some(request) => { self.source = Source::Github; self.queue(Read::Github(request)); }
            None => self.browse(Source::Browse),
        }
    }

    fn index_elsewhere(&mut self) {
        self.elsewhere.clear();
        for (machine, (_, lists)) in self.others.iter().enumerate() {
            for (i, row) in lists.rows().enumerate().filter(|(_, row)| row.available) {
                let same = |other: &Project| same_project(&row.name, row.project_origin.as_deref(), other);
                if !self.projects().any(same) && !self.elsewhere.iter().any(|&(machine, i)| same(self.others[machine].1.row(i))) {
                    self.elsewhere.push((machine, i));
                }
            }
        }
    }

    fn queue(&mut self, read: Read) {
        if self.options_loading && !matches!(read, Read::Options(_)) { self.refresh_options = true; }
        self.options_loading = matches!(read, Read::Options(_));
        self.details_loading = matches!(read, Read::Details(_));
        if self.options_loading { self.options_error = None; }
        self.generation = self.generation.wrapping_add(1);
        self.read = Some(read);
        self.failed_read = None;
        (self.reading, self.searching) = (true, false);
    }

    /// Looks for GitHub repositories while the project list is open; any other read goes first.
    fn find_repositories(&mut self, query: Option<&str>) {
        let Some(query) = query.filter(|_| self.read.is_none() && !self.reading && !self.searching) else { return; };
        if let Some(request) = self.github.find(query) {
            self.generation = self.generation.wrapping_add(1);
            (self.read, self.searching) = (Some(Read::Github(request)), true);
        }
    }

    /// Moves to another machine, with the project chosen here.
    fn choose_machine(&mut self, node: &str) {
        let chosen = if self.source == Source::Github { self.github.chosen() } else { self.projects().find(|row| row.directory == self.directory).map(Ident::of) };
        self.wanted = chosen.or(self.wanted.take()).filter(|_| self.placed.is_none());
        if &*self.node != node {
            let known = self.others.iter().position(|(other, _)| &**other == node).map(|i| self.others.remove(i).1);
            let previous = std::mem::replace(&mut self.node, node.into());
            let previous_lists = std::mem::replace(&mut self.projects, known.unwrap_or_default());
            if !previous.is_empty() { self.others.push((previous, previous_lists)); }
        }
        self.failed_read = None;
        self.agents.clear();
        self.agents_loaded = false;
        if self.browse_node.take().is_none_or(|browse_node| &*browse_node != node) { self.folder = None; }
        (self.asked, self.listed) = ("".into(), false);
        self.new_folder = None;
        self.directory = "".into();
        if !self.picked_agent { self.harness = "".into(); }
        self.identity = None;
        self.github = github::Picker::default();
        self.packages = packages::Packages::default();
        self.checkout = "".into();
        self.carry = true;
        self.mode = "".into();
        self.option_target = None;
        self.options.clear();
        self.option_picks.clear();
        self.path.clear();
        self.path.push_str("~/");
        self.source = Source::Recent;
        self.show_agents();
        self.generation = self.generation.wrapping_add(1);
        (self.read, self.reading, self.searching, self.options_loading) = (None, false, false, false);
        self.project_chosen = false;
        self.details_loading = false;
        self.checkout_detail = None;
        self.defaults_from_projects();
    }

    fn pick_browsed_folder(&mut self, directory: Box<str>) {
        if let Some(node) = self.browse_node.clone() { self.place(&node, directory); } else { self.pick_project(directory, true); }
    }

    fn pick_project(&mut self, directory: Box<str>, explicit: bool) {
        if self.directory == directory {
            self.project_chosen |= explicit;
            return;
        }
        (self.identity, self.git) = (None, None);
        self.directory = directory;
        self.option_target = None;
        self.project_chosen = explicit;
        self.details_loading = false;
        self.checkout_detail = None;
        self.wanted = None;
        self.checkout = "".into();
        self.carry = true;
        let project = self.folder.iter().filter_map(|page| page.row.as_ref())
            .chain(self.projects.rows()).find(|row| row.directory == self.directory);
        self.modes.clear();
        self.modes.push("default".into());
        if let Some(project) = project { add_modes(&mut self.modes, project); }
        let launch = project.and_then(|project| {
            project
                .launches
                .as_deref()
                .and_then(|launches| launches.first())
        });
        self.mode = launch
            .map(|launch| &*launch.mode)
            .filter(|mode| !mode.is_empty())
            .unwrap_or("default")
            .into();
        if self.harness.is_empty() {
            self.harness = launch
                .map(|launch| &*launch.harness)
                .filter(|id| {
                    self.agents
                        .iter()
                        .find(|item| &*item.harness == *id)
                        .is_none_or(|item| item.installed)
                })
                .or_else(|| {
                    self.agents
                        .iter()
                        .find(|item| item.installed)
                        .map(|item| &*item.harness)
                })
                .unwrap_or("claude")
                .into();
        }
    }

    fn directory(&self) -> &str {
        if self.source == Source::Github {
            self.github
                .start()
                .map_or("", |(_, checkout)| checkout.path.as_ref())
        } else {
            &self.directory
        }
    }

    fn start_options(&self) -> StartOptions {
        StartOptions { directory: self.directory().into(), harness: self.harness.clone(), mode: self.mode.clone() }
    }

    fn matches_options(&self, target: &StartOptions) -> bool {
        target.directory.as_ref() == self.directory() && target.harness == self.harness && target.mode == self.mode
    }

    fn options_current(&self) -> bool {
        self.option_target.as_ref().is_some_and(|target| self.matches_options(target))
    }

    fn restore_options(&mut self, store: &Store) {
        let target = self.start_options();
        self.options = store.views.iter().find_map(|view| match view {
            View::Options(node, options_for, options) if *node == self.node && *options_for == target => Some(options.clone()),
            _ => None,
        }).unwrap_or_default();
        self.option_target = Some(target);
        self.options_need_update = false;
        self.options_error = None;
        self.commands.clear();
        self.option_picks.clear();
    }

    fn listed_project(&self) -> Option<&Project> {
        self.folder.iter().filter_map(|page| page.row.as_ref()).chain(self.projects.rows())
            .find(|row| row.directory.as_ref() == self.directory())
    }

    fn needs_details(&self) -> bool {
        self.source != Source::Github && !self.directory.is_empty() && self.checkout_detail.is_none()
            && self.listed_project().map_or(self.project_chosen, |row| {
                if row.details_deferred { self.project_chosen } else { row.summary }
            })
    }

    fn checkouts(&self) -> &[Checkout] {
        match &self.checkout_detail {
            Some(Ok(row)) => row.as_ref(),
            _ => self.listed_project(),
        }.and_then(|row| row.checkouts.as_deref()).unwrap_or_default()
    }

    fn worktree_base(&self) -> Option<&Checkout> {
        self.checkouts().iter().find(|row| row.directory == self.directory && worktree_checkout(row))
    }

    fn has_message(&self) -> bool { !self.prompt.trim().is_empty() || !self.images.is_empty() }

    fn start_label(&self) -> &'static str {
        if self.terminal {
            "Open terminal"
        } else if self.resuming {
            if self.has_message() { "Resume and send" } else { "Resume" }
        } else if self.source == Source::Github
            && self
                .github
                .start()
                .is_some_and(|(_, checkout)| !checkout.reuse)
        {
            "Clone and start chat"
        } else {
            "Start"
        }
    }

    pub fn browser_link(&mut self) -> Option<Box<str>> {
        self.open.then(|| self.packages.take_browser()).flatten()
    }

    pub fn check_package_login(&mut self) -> bool {
        self.open && !self.reading && self.packages.check()
    }

    fn show_packages(&self, store: &Store) -> bool {
        self.source == Source::Github
            && !self.terminal
            && self
                .github
                .start()
                .is_some_and(|(_, checkout)| !checkout.reuse)
            && store
                .gateways
                .iter()
                .find(|row| row.id == self.node)
                .and_then(|row| row.version.as_deref())
                .and_then(version_tuple)
                .is_none_or(|version| version >= (0, 14, 15))
    }

    fn start_enabled(&self, store: &Store) -> bool {
        self.saving.is_none()
            && (!self.show_packages(store) || !self.packages.pending())
            && !self.node.is_empty()
            && !self.directory().is_empty()
            && (self.source == Source::Github || self.checkout.as_ref() != "new" || self.worktree_base().is_some())
            && store
                .gateways
                .iter()
                .find(|gateway| gateway.id == self.node)
                .is_none_or(|gateway| gateway.online)
            && self.agents.iter().any(|agent| agent.installed && agent.harness == self.harness)
            && (self.terminal || (self.imports == 0 && if self.resuming { self.resumed().is_some() } else { self.has_message() }))
    }

    pub fn take_start(&mut self) -> Option<(Box<str>, Start)> {
        if !std::mem::take(&mut self.start) {
            return None;
        }
        let resumed = self.resumed().map(|past| (past.id.clone(), past.cwd.clone()));
        let sends = !self.terminal && !std::mem::take(&mut self.resume_only);
        let github = if self.source == Source::Github {
            Some(self.github.start()?.0.clone())
        } else {
            None
        };
        let worktree = if github.is_none() && resumed.is_none() {
            if self.checkout.as_ref() == "new" { self.worktree_base()?; }
            self.checkout.clone()
        } else {
            "".into()
        };
        let mut start = Start {
            directory: resumed.as_ref().map(|(_, cwd)| cwd).filter(|cwd| !cwd.is_empty()).cloned().unwrap_or_else(|| self.directory().into()),
            git_identity: self.identity.clone(),
            github,
            carry: worktree.as_ref() == "new"
                && self.carry
                && self.checkouts().iter().any(|row| {
                    row.directory == self.directory && row.dirty.is_some_and(|dirty| dirty > 0)
                }),
            worktree_name: if worktree.as_ref() == "new" && !self.terminal {
                self.prompt.trim().into()
            } else {
                "".into()
            },
            worktree,
            harness: self.harness.clone(),
            mode: self.mode.clone(),
            transport: if self.terminal { "terminal" } else { "acp" }.into(),
            first_message: if sends { self.prompt.trim().into() } else { "".into() },
            first_images: if sends { self.images.clone() } else { Vec::new() },
            agent_session_id: resumed.map(|(id, _)| id),
            ..Start::default()
        };
        if std::mem::take(&mut self.include_packages) {
            self.packages.attach(&mut start);
        }
        if !self.terminal && self.options_current() {
            for &(index, pick) in &self.option_picks {
                let option = &self.options[index];
                if let ConfigKind::Choice { choices, .. } = &option.kind {
                    start.set_choice(&option.id, &choices[pick].id);
                }
            }
        }
        Some((self.node.clone(), start))
    }

    /// The new chat, a page in the main pane (web `new-session-sheet.tsx`).
    pub fn draw(&mut self, ui: &mut Ui, store: &Store, crew: &Crew) -> bool {
        if !self.open { return false; }
        self.restore(store);
        let mut dirty = false;
        kit::page(ui, "new-session", |ui| dirty |= self.draw_page(ui, store, crew));
        dirty
    }

    fn draw_page(&mut self, ui: &mut Ui, store: &Store, crew: &Crew) -> bool {
        let mut dirty = false;
        let mut picking = std::mem::take(&mut self.picking);
        ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center), |ui| {
            kit::headline(ui, "New chat", true);
            if !kit::phone() { ui.row(kit::FIT.padding(Edges::ZERO.t(4.0)), |ui| if kit::quiet(ui, "cancel-start", "Close").clicked { self.dismissed = true; dirty = true; }); }
        });
        ui.row(Node::row().w(Size::Grow).wrap().gap(4.0).padding(Edges::ZERO.t(17.0)), |ui| dirty |= self.draw_sentence(ui, store, &mut picking));
        if !self.terminal && !self.directory().is_empty() && !self.options_current() {
            self.restore_options(store);
            self.refresh_options = true;
        }
        dirty |= self.draw_source(ui, store, picking.anchor());
        if self.details_loading { ui.label("Loading checkout details", *META); }
        dirty |= self.draw_failed_read(ui);
        if let Some(error) = self.projects.recent_error.as_ref().or(self.projects.found_error.as_ref()) {
            let message = if self.projects.rows().next().is_some() { "Couldn’t refresh folders. Showing saved folders." }
                else if error.kind == ErrorKind::NeedsUpdate { "Folders · Needs update" }
                else { "Couldn’t load folders" };
            ui.label(message, *META);
        } else if self.lists_asked.iter().any(|node| *node == self.node) && (!self.projects.recent_done || !self.projects.found_done) {
            ui.label("Refreshing folders", *META);
        }
        if let Some(error) = self.agents_errors.get(&self.node) {
            let message = if self.agents_loaded { "Couldn’t refresh harnesses. Showing saved harnesses." }
                else if error.kind == ErrorKind::NeedsUpdate { "This machine’s gateway needs an update to check its harnesses." }
                else { "Couldn’t check which harnesses are installed on this machine." };
            if kit::banner(ui, "harness-load", kit::Tone::Warn, message, "Retry") {
                self.agents_errors.remove(&self.node);
                self.agents_asked.retain(|asked| *asked != self.node);
                dirty = true;
            }
        } else if self.agents_pending.iter().any(|node| *node == self.node) {
            ui.label(if self.agents_loaded { "Refreshing harnesses" } else { "Loading harnesses" }, *META);
        }
        if !self.terminal { dirty |= self.draw_message(ui, store, crew); }
        let packages = self.show_packages(store);
        ui.row(Node::row().w(Size::Grow).gap(S[4]).align(Align::Start).padding(Edges::ZERO.t(S[3])), |ui| {
            ui.row(Node::row().w(Size::Grow).gap(S[4]).wrap().align(Align::Center), |ui| {
                if !self.terminal && kit::quiet(ui, "attach-first-files", "Attach").clicked && self.images.len() < 32 { self.attach = true; dirty = true; }
                dirty |= self.draw_controls(ui, &mut picking);
            });
            if self.resumed().is_some() && self.has_message() && kit::quiet(ui, "resume-only", "Resume only").clicked && self.start_enabled(store) {
                (self.start, self.resume_only, dirty) = (true, true, true);
            }
            if (!self.resuming || self.terminal || self.resumed().is_some()) && kit::primary(ui, "start-session", self.start_label(), !self.start_enabled(store)).clicked {
                (self.start, self.include_packages) = (true, packages);
                dirty = true;
            }
        });
        if packages { dirty |= self.packages.draw(ui); }
        dirty |= self.draw_worktree(ui);
        if self.resuming && !self.terminal && self.source != Source::Github { dirty |= self.draw_past(ui); }
        let hint = if self.directory().is_empty() && !self.reading && !self.node.is_empty() { "Open a folder to start a session." }
            else if store.gateways.iter().any(|row| row.id == self.node && !row.online) { "This machine is offline." }
            else if self.imports != 0 { "Loading attachments…" } else { "" };
        if !hint.is_empty() { ui.label(hint, META.grow().wrap()); }
        if let Some(progress) = self.progress.iter_mut().find(|progress| self.saving.as_ref() == Some(&progress.id)) {
            if let Some(error) = &progress.error {
                progress.retry = draw_start_failure(ui, error);
                dirty |= progress.retry;
            } else {
                ui.label("Pending", *META);
            }
        }
        self.picking = picking;
        dirty
    }

    /// "In project on machine with Agent": each underlined word opens its choices.
    fn draw_sentence(&mut self, ui: &mut Ui, store: &Store, picking: &mut Open) -> bool {
        const PLAIN: Label = BODY.0.size(20.0).line_height(34.0).tracking(-0.015).color(kit::TEXT2);
        const WORD: Label = PLAIN.weight(650).color(kit::TEXT);
        const FOOT: [&str; 2] = ["Browse folders…", "Clone from GitHub…"];
        let mut dirty = false;
        ui.label("In", PLAIN);
        let project = if self.source == Source::Github { self.github.start().map(|(repo, _)| &*repo.name) } else { self.project_name() }.or(self.wanted.as_ref().map(|wanted| &*wanted.name)).unwrap_or("a folder");
        let project = Text::from(project);
        if let Some(path) = picking.filter("start-projects").filter(|text| text.starts_with(['~', '/', '\\']) || text.get(1..3) == Some(":\\")) {
            // A path turns the list into the folder browser.
            self.path = path.into();
            picking.close();
            self.browse(Source::Browse);
            dirty = true;
        }
        // The gateway lists its peers, never itself.
        let status = store.status.as_ref();
        let own = status.and_then(|status| status.node_name.as_deref()).unwrap_or("this machine");
        self.find_repositories(picking.filter("start-projects"));
        let (picked, place, repo, found) = {
            let open = self.projects();
            let current = open.clone().position(|row| row.directory == self.directory);
            let elsewhere = self.elsewhere.iter().map(|&(machine, i)| (&*self.others[machine].0, self.others[machine].1.row(i)));
            let machine = |node: &str| store.gateways.iter().find(|row| *row.id == *node).map_or(own, |row| &*row.name);
            let count = open.clone().count() + self.elsewhere.len();
            let known = |repo: &str| open.clone().chain(elsewhere.clone().map(|(_, row)| row)).filter_map(|row| row.project_origin.as_deref()?.strip_prefix("github.com/")).any(|origin| origin.eq_ignore_ascii_case(repo));
            let repos = self.github.listed(known);
            let found = count + repos.clone().count();
            let items = open.clone().map(|row| Choice { detail: &row.directory, ..Choice::new(&row.name) })
                .chain(elsewhere.clone().map(|(node, row)| Choice { detail: machine(node), ..Choice::new(&row.name) })).chain(repos.clone().map(|(_, name, detail)| Choice { detail, ..Choice::new(name) }));
            let picked = picker_foot(ui, "start-projects", picking, "Project", &project, WORD, items, current, &FOOT);
            let place = picked.and_then(|index| open.clone().map(|row| (&*self.node, row)).chain(elsewhere.clone()).nth(index)).map(|(node, row)| (Box::<str>::from(node), row.directory.clone()));
            let repo = picked.and_then(|index| index.checked_sub(count).and_then(|index| repos.clone().nth(index)).map(|(index, ..)| index));
            (picked, place, repo, found)
        };
        if let Some(index) = picked {
            if let Some((node, directory)) = place {
                self.source = Source::Recent;
                if node == self.node { self.pick_project(directory, true); } else { self.place(&node, directory); }
            } else if let Some(repo) = repo {
                self.browse(Source::Github);
                self.packages = packages::Packages::default();
                if let Some(request) = self.github.choose(repo) { self.queue(Read::Github(request)); }
            } else {
                self.browse([Source::Browse, Source::Github][index - found]);
            }
            dirty = true;
        }
        ui.label("on", PLAIN);
        let machines: SmallVec<[(&str, &str); 64]> = std::iter::once((LOCAL, own)).chain(store.gateways.iter().map(|row| (&*row.id, &*row.name))).collect();
        let current = machines.iter().position(|(id, _)| *id == &*self.node).or_else(|| store.gateways.iter().all(|row| row.id != self.node).then_some(0));
        let machine = current.map_or_else(|| store.gateways.iter().find(|row| row.id == self.node).map_or(own, |row| &*row.name), |index| machines[index].1);
        if machines.len() == 1 { ui.label(machine, PLAIN.color(kit::TEXT)); }
        else if let Some(index) = picker_foot(ui, "machines", picking, "Machine", machine, WORD, machines.iter().map(|(_, name)| Choice::new(name)), current, &[]) {
            if current != Some(index) { self.choose_machine(machines[index].0); }
            dirty = true;
        }
        ui.label("with", PLAIN);
        let agent = if self.harness.is_empty() { "an agent" } else { harness_name(&self.harness) };
        let agent = if self.terminal { text!("{agent} in a terminal") } else { agent.into() };
        let roster = self.harness_roster();
        let current = roster.iter().position(|(id, _)| *id == self.harness.as_ref());
        let foot = [if self.terminal { "Open as a chat instead" } else { "Open in a terminal instead" }];
        let missing = if self.agents_errors.contains_key(&self.node) { "Couldn’t check" }
            else if self.agents_loaded { "Not installed" } else { "Checking…" };
        let items = roster.iter().map(|&(harness, installed)| Choice {
            look: Some(Look::mascot(harness)),
            disabled: !installed,
            detail: if installed { "" } else { missing },
            ..Choice::new(harness_name(harness))
        });
        if let Some(index) = picker_foot(ui, "start-agent", picking, "Harness", &agent, WORD, items, current, &foot) {
            if let Some(&(harness, true)) = roster.get(index) {
                (self.harness, self.picked_agent) = (harness.into(), true);
            } else if index == roster.len() {
                self.terminal = !self.terminal;
            }
            dirty = true;
        }
        dirty
    }

    fn harness_roster(&self) -> [(&str, bool); 7] {
        ["claude", "agent", "codex", "opencode", "grok", "agy", "omp"].map(|id| {
            self.agents.iter().find(|row| row.harness.as_ref() == id || id == "agent" && row.harness.as_ref() == "cursor")
                .map_or((id, false), |row| (row.harness.as_ref(), row.installed))
        })
    }

    fn project_name(&self) -> Option<&str> {
        if self.directory.is_empty() { return None; }
        self.projects.rows().find(|row| row.directory == self.directory).map(|row| &*row.name)
            .or_else(|| self.directory.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next())
    }

    /// Opens another way to find a folder in place of the list.
    fn browse(&mut self, source: Source) {
        (self.source, self.panel, self.identity) = (source, true, None);
        match source {
            Source::Browse => { self.folder_fresh = true; self.type_path(); }
            Source::Github if !self.github.loaded => self.queue(Read::Github(github::Request::Accounts)),
            _ => {}
        }
    }

    fn draw_failed_read(&mut self, ui: &mut Ui) -> bool {
        let (read, error) = match (&self.failed_read, &self.checkout_detail) {
            (Some((read, error)), _) => (Some(read), error),
            (None, Some(Err(error))) if !self.details_loading => (None, error),
            _ => return false,
        };
        // The folder browser says so itself.
        if matches!(read, Some(Read::Browse(_))) && self.panel { return false; }
        if matches!(error.kind, ErrorKind::NeedsUpdate) { ui.label("Needs update", *META); return false; }
        let message = match read {
            None => "Couldn’t load checkout details",
            Some(Read::Github(_)) => "Couldn't load GitHub",
            Some(Read::CreateFolder { .. }) => "Couldn't create folder",
            Some(Read::Packages(packages::Read::Catalog(_))) => "Couldn't reach the catalog",
            Some(Read::Packages(_)) => "Couldn't check package sign-in",
            _ => "Couldn't load folders",
        };
        let mut retry = None;
        ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
            ui.label(message, META.color(kit::DANGER));
            if let Some(trace) = &error.trace { ui.label_fmt(format_args!("Trace {trace}"), *META); }
            if kit::word(ui, "retry-folders", "Retry").clicked {
                retry = Some(read.cloned().unwrap_or_else(|| Read::Details(self.directory.clone())));
            }
        });
        let Some(read) = retry else { return false; };
        self.queue(read);
        true
    }

    /// The first message and its files.
    fn draw_message(&mut self, ui: &mut Ui, store: &Store, crew: &Crew) -> bool {
        let before = self.prompt.len();
        let command = if ui.platform() == pxui::Platform::Apple { pxui::Mods::META } else { pxui::Mods::CTRL };
        let mut enter = ui.key_pressed(pxui::KeyCode::Enter, command);
        let mentions = self.prompt.contains('@');
        if !mentions { self.references.clear(); } else if self.references.is_empty() { self.references = super::session_head::references(store, crew); }
        ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[5])), |ui| {
            let names: Vec<_> = if mentions { self.files.iter().map(|file| &**file).collect() } else { Vec::new() };
            enter |= tagged_area(ui, "first-message", &mut self.prompt, &Area { names: &names, title: "Project files", references: &self.references, commands: &self.commands, name: "First message", placeholder: if self.resuming { "Message (optional)" } else { "Message" }, body: *kit::CHAT, line: 21.75, min: 120.0, max: 360.0, pad: S[3], enter: !kit::phone(), ..Area::DEFAULT }, &mut self.tag);
        });
        let mut dirty = before != self.prompt.len();
        // A phone keyboard's Return stays a new line.
        if enter && self.start_enabled(store) { (self.start, self.include_packages, dirty) = (true, self.show_packages(store), true); }
        if ui.key_pressed(pxui::KeyCode::Char('v'), command) { let _ = ui.request_media_paste(); }
        let mut remove = None;
        for (i, file) in self.images.iter().enumerate() {
            if crate::chat::composer::attached(ui, i, &file.name, self.thumbnails.get(i).and_then(Option::as_ref)) { remove = Some(i); }
        }
        if let Some(index) = remove { self.images.remove(index); self.thumbnails.clear(); dirty = true; }
        dirty
    }

    /// The other ways to a folder, in a list's place under the project's word.
    fn draw_source(&mut self, ui: &mut Ui, store: &Store, anchor: Rect) -> bool {
        if !self.panel { return false; }
        let mut dirty = false;
        let window = ui.content_rect();
        let below = anchor.y + anchor.h + S[1];
        let overlay = Overlay::DEFAULT.name("Folders").w_px(384.0f32.min(window.w - S[6])).max_h_px((window.h - below - S[3]).min(480.0)).padding(0.0).at(Point::new(anchor.x, below));
        let chosen = Text::from(self.directory());
        let mut reveal = None;
        let popup = crate::chat::popover::popover(ui, "folder-source", &overlay, false, 1.0, |ui| {
            ui.column(Node::column().w(Size::Grow).pad_x(S[3]).pad_y(S[2]).gap(S[1]), |ui| {
                if self.reading { ui.label(if self.source == Source::Github { "Loading repositories" } else { "Loading folders" }, *META); }
                match self.source {
                    Source::Github => {
                        if let Some(request) = self.github.draw(ui) {
                            if matches!(request, github::Request::Checkout(_)) { self.packages = packages::Packages::default(); }
                            self.queue(Read::Github(request));
                            dirty = true;
                        }
                        dirty |= self.github.take_changed();
                    }
                    _ => {
                        if let Some(wanted) = &self.wanted { ui.label_fmt(format_args!("{} isn't on this machine. Choose a folder.", wanted.name), *META); }
                        dirty |= self.draw_folder(ui, store, &mut reveal);
                    }
                }
            });
        });
        if let Some(row) = reveal.filter(|_| popup.open) { ui.reveal_descendant(&popup.handle, &row); }
        if !popup.open || *chosen != self.directory() && !self.directory().is_empty() { self.panel = false; dirty = true; }
        dirty
    }

    /// The folder browser: a path whose last part filters, what to do with that folder, then the folders in it.
    fn draw_folder(&mut self, ui: &mut Ui, store: &Store, reveal: &mut Option<pxui::Handle>) -> bool {
        use pxui::{Key, KeyCode, Mods};
        let local = store.status.as_ref().and_then(|status| status.node_name.as_deref()).unwrap_or("this machine");
        let node = self.browse_node.as_deref().unwrap_or(&self.node);
        let mut switch = None;
        ui.row(Node::row().wrap().gap(S[3]), |ui| {
            for (id, name) in std::iter::once((LOCAL, local)).chain(store.gateways.iter().filter(|row| row.online).map(|row| (&*row.id, &*row.name))) {
                if id != node && kit::quiet(ui, pxui::ui::key_of(0, id), &text!("on {name}")).clicked { switch = Some(id); }
            }
        });
        if let Some(id) = switch {
            self.browse_node = (id != &*self.node).then(|| id.into());
            self.folder = None;
            (self.asked, self.listed) = ("".into(), false);
            self.new_folder = None;
            self.folder_fresh = true;
            self.enter("~");
            return true;
        }
        let parent = self.path.strip_suffix(['/', '\\']).and_then(|path| {
            let (parent, _) = split_path(path);
            (!parent.is_empty() && path != "~").then_some(parent)
        });
        let back = parent.is_some() && ui.key_pressed(KeyCode::Backspace, Mods::NONE) && self.folder_field.filter(|field| ui.focused(field)).is_some_and(|field| {
            let edit = ui.load_text_edit(Key::Resolved(field.box_key), &self.path);
            edit.caret.min(edit.anchor) == self.path.len()
        });
        let (_, typed) = split_path(&self.path);
        let keep_tab = self.listed && self.folder.as_ref().is_some_and(|page| {
            let current = usize::from(typed.is_empty());
            self.folder_choice.checked_sub(current).is_some_and(|choice| folder_entries(page, typed, self.show_hidden).nth(choice).is_some())
        });
        let field = kit::field(ui, "folder-path", &self.path, &kit::Field { name: "Folder path", placeholder: "Type a name or path", underlined: true, keep_tab, literal: true, grab: std::mem::take(&mut self.folder_fresh), ..Default::default() });
        self.folder_field = Some(field.handle);
        if let Some(parent) = parent.filter(|_| back && field.focused) {
            self.folder_fresh = true;
            let parent = Box::<str>::from(parent);
            self.enter(&parent);
            return true;
        }
        let mut dirty = field.changed.is_some();
        if let Some(path) = field.changed { self.path = path; self.type_path(); }
        if let Some((read @ Read::Browse(_), error)) = &self.failed_read {
            // A gateway answers a folder that isn't there with 404, which reads as an old gateway everywhere else.
            let missing = error.kind == ErrorKind::NeedsUpdate;
            ui.label(if missing { "No such folder" } else { "Couldn't load folders" }, META.color(kit::DANGER));
            if !missing {
                super::copy_trace(ui, error.trace.as_deref());
                if kit::word(ui, "retry-folder", "Retry").clicked { let read = read.clone(); self.queue(read); return true; }
            }
            return dirty;
        }
        let Some(page) = self.folder.as_ref().filter(|_| self.listed) else { return dirty; };
        let (_, typed) = split_path(&self.path);
        let recent = self.browse_node.as_ref().map_or(self.projects.recent.as_slice(), |node| self.others.iter().find(|(known, _)| known == node).map_or(&[], |(_, lists)| lists.recent.as_slice()));
        let shown = || folder_entries(page, typed, self.show_hidden);
        let current = usize::from(typed.is_empty());
        let count = current + shown().count();
        let (mut next, mut picked) = (None, None);
        let pressed = |key| field.focused && ui.key_pressed(key, Mods::NONE);
        let (down, up, enter, tab) = (pressed(KeyCode::ArrowDown), pressed(KeyCode::ArrowUp), pressed(KeyCode::Enter), pressed(KeyCode::Tab));
        let moved = count > 0 && (down || up);
        self.folder_choice = self.folder_choice.min(count.saturating_sub(1));
        if moved { self.folder_choice = (self.folder_choice + if down { 1 } else { count - 1 }) % count; }
        if !page.parent.is_empty() && kit::quiet(ui, "parent-folder", "Parent folder").clicked { next = Some(page.parent.clone()); }
        if current == 1 {
            let name = page.path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(&page.path);
            let on = field.focused && self.folder_choice == 0;
            let branch = page.row.as_ref().and_then(|project| project.checkouts.as_deref()?.iter().find(|checkout| checkout.directory == page.path)?.branch.as_deref()).unwrap_or("");
            let is_recent = recent.iter().any(|project| project.directory == page.path);
            let hint = folder_hint(branch, is_recent);
            let row = folder_row(ui, -2, "Use this folder", name, &hint, on);
            if moved && on { *reveal = Some(row.handle); }
            if row.clicked || on && enter { picked = Some(page.path.clone()); }
        }
        for (i, entry) in shown().enumerate() {
            let on = field.focused && self.folder_choice == current + i;
            let base = page.path.trim_end_matches(['/', '\\']);
            let is_recent = recent.iter().any(|project| project.directory.strip_prefix(base).and_then(|tail| tail.strip_prefix(['/', '\\'])) == Some(&*entry.name));
            let hint = folder_hint(&entry.git, is_recent);
            let row = folder_row(ui, i as i64, &entry.name, "", &hint, on);
            if moved && on { *reveal = Some(row.handle); }
            if row.clicked || on && (enter || tab) { next = Some(join_folder(&page.path, &entry.name)); }
        }
        if count == current { if current == 1 { ui.label("No folders here.", *META); } else { ui.label_fmt(format_args!("No folder starting with “{typed}”."), *META); } }
        if page.entries.iter().any(|entry| entry.hidden) {
            ui.row(kit::FIT.gap(S[2]).align(pxui::ui::Align::Center), |ui| {
                ui.label("Show hidden folders", *META);
                if kit::switch(ui, "hidden-folders", "Show hidden folders", self.show_hidden).clicked {
                    self.show_hidden = !self.show_hidden;
                    self.folder_choice = 0;
                    dirty = true;
                }
            });
        }
        if page.truncated { ui.label("More folders are available by path", *META); }
        let mut create = None;
        if let Some(name) = &mut self.new_folder {
            if let Some(text) = kit::field(ui, "new-folder-name", name, &kit::Field { name: "Folder name", placeholder: "Folder name", underlined: true, literal: true, ..Default::default() }).changed { *name = text; dirty = true; }
            let trimmed = name.trim();
            let valid = !trimmed.is_empty() && !matches!(trimmed, "." | "..") && !trimmed.contains(['/', '\\', '\0']);
            let mut cancel = false;
            ui.row(Node::row().gap(S[3]).align(Align::Center), |ui| {
                if kit::button_small(ui, "create-folder", "Create folder", kit::Level::Edge, !valid || self.reading).clicked {
                    create = Some(Read::CreateFolder { parent: page.path.clone(), name: trimmed.into() });
                }
                cancel = kit::quiet(ui, "cancel-folder", "Cancel").clicked;
            });
            if cancel { self.new_folder = None; dirty = true; }
        } else if kit::quiet(ui, "new-folder", "New folder").clicked {
            self.new_folder = Some(String::new());
            dirty = true;
        }
        if let Some(path) = picked { self.panel = false; self.pick_browsed_folder(path); return true; }
        if let Some(path) = next { self.folder_fresh = true; self.enter(&path); return true; }
        if let Some(read) = create { self.queue(read); return true; }
        dirty
    }

    /// The quiet words under the message: how the agent runs and where it works.
    fn draw_controls(&mut self, ui: &mut Ui, picking: &mut Open) -> bool {
        let quiet = kit::SMALL.weight(500).color(kit::TEXT2);
        let mut dirty = false;
        if !self.terminal && self.options_current() {
            if self.options_need_update { ui.label("Needs update", *META); }
            if !self.options.is_empty() {
                let picks = &self.option_picks;
                let options = &self.options;
                let pending = |setting: &ConfigSetting| {
                    let index = options.iter().position(|option| option.id == setting.id)?;
                    picks.iter().find(|(row, _)| *row == index).map(|(_, pick)| *pick)
                };
                let action = self.config.draw(ui, &ConfigView { harness: &self.harness, options, pending: &pending, context: None, switch: false, missing: &[], omp_roles: None });
                if let Some(ConfigAction::Choose(index, pick) | ConfigAction::Toggle(index, pick)) = action {
                    if let Some((_, value)) = self.option_picks.iter_mut().find(|(row, _)| *row == index) { *value = pick; } else { self.option_picks.push((index, pick)); }
                    dirty = true;
                }
            }
        }
        if !self.terminal && self.options_current() {
            if self.options_loading {
                ui.label("Refreshing agent options", *META);
            } else if self.options_error.is_some() && !self.options_need_update {
                let message = if self.options.is_empty() { "Couldn’t load agent options" } else { "Couldn’t refresh agent options. Showing saved options." };
                ui.label(message, *META);
                if kit::word(ui, "retry-agent-options", "Retry").clicked { self.refresh_options = true; dirty = true; }
            }
        }
        if self.modes.len() > 1 {
            fn mode_name(mode: &str) -> &str { if mode == "default" { "Default mode" } else { mode } }
            if let Some(index) = picker_foot(ui, "start-mode", picking, "Mode", mode_name(&self.mode), quiet, self.modes.iter().map(|name| Choice::new(mode_name(name))), self.modes.iter().position(|mode| *mode == self.mode), &[]) {
                self.mode = self.modes[index].clone();
                dirty = true;
            }
        }
        if self.source != Source::Github && !self.checkouts().is_empty() {
            let rows = self.checkouts();
            fn branch(row: &Checkout) -> &str { row.branch.as_deref().filter(|branch| !branch.is_empty()).unwrap_or(&row.directory) }
            let here = if self.checkout.is_empty() { &self.directory } else { &self.checkout };
            let current = rows.iter().position(|row| row.directory == *here);
            let value = if self.checkout.as_ref() == "new" { "New worktree" } else { current.map_or("Checkout", |index| branch(&rows[index])) };
            let fresh: &[&str] = if self.worktree_base().is_some() { &["New worktree"] } else { &[] };
            if rows.len() + fresh.len() > 1 {
                if let Some(index) = picker_foot(ui, "checkouts", picking, "Checkout", value, quiet, rows.iter().map(|row| Choice { detail: &row.directory, ..Choice::new(branch(row)) }), current, fresh) {
                    let checkout = rows.get(index).map_or_else(|| "new".into(), |row| row.directory.clone());
                    self.checkout = if checkout == self.directory { "".into() } else { checkout };
                    dirty = true;
                }
            }
        }
        if !self.identities.is_empty() && !self.resuming {
            let inherited = self.git.as_ref().and_then(CommitsAs::current).map_or("machine", |row| &*row.label);
            let current = self.identity.as_ref().and_then(|id| self.identities.iter().find(|row| row.id == *id));
            let value = text!("Git: {}", current.map_or(inherited, |row| &*row.label));
            if let Some(anchor) = crate::settings::ledger::popup(ui, "start-identity", "Git identity", &value, Size::Fit, kit::TEXT) { self.git_menu = Some(anchor); }
            if let Some(anchor) = self.git_menu {
                let items: Vec<_> = std::iter::once(format!("Git: {inherited}")).chain(self.identities.iter().map(|row| format!("Git: {}", row.label))).collect();
                let items: Vec<_> = items.iter().map(|text| MenuItem::new(text)).collect();
                let menu = kit::menu_under(ui, "start-identities", anchor, false, "Git identity", &items);
                if let Some(index) = menu.chosen { self.identity = index.checked_sub(1).map(|index| self.identities[index].id.clone()); }
                if menu.chosen.is_some() || menu.dismissed { self.git_menu = None; dirty = true; }
            }
        }
        if !self.terminal && self.source != Source::Github && (self.resuming || !self.past.is_empty()) {
            let (key, text) = if self.resuming { ("start-fresh", "Start fresh instead") } else { ("resume", "Resume") };
            if kit::quiet(ui, key, text).clicked { (self.resuming, self.resume) = (!self.resuming, None); dirty = true; }
        }
        dirty
    }

    /// The conversations to continue, one line each.
    fn draw_past(&mut self, ui: &mut Ui) -> bool {
        let before = self.resume;
        let mut retry = false;
        if let Some(error) = &self.past_failed {
            ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
                ui.label("Couldn't load conversations.", META.color(kit::DANGER));
                super::copy_trace(ui, error.trace.as_deref());
                retry = kit::word(ui, "retry-past", "Retry").clicked;
            });
        } else if self.past.is_empty() {
            ui.label("Nothing to resume here.", *META);
        }
        ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[5])), |ui| for (index, past) in self.past.iter().enumerate() {
            let title = Some(past.title.trim()).filter(|title| !title.is_empty()).unwrap_or(&past.id);
            let on = self.resume == Some(index);
            let row = kit::press(ui, index as i64, title, Node::row().w(Size::Grow).h_px(*kit::CTL).pad_x(3.0 + S[2]).align(Align::Center), &pxui::Pressable::DEFAULT.look(&kit::WASH).selected(on), |ui, _| {
                ui.label(title, BODY.weight(if on { 600 } else { 400 }).grow().ellipsis());
            });
            if on { kit::left_bar(ui, &row.handle, 3.0, kit::TEXT, 0.0); }
            if row.clicked { self.resume = Some(index); }
        });
        if retry { self.past_target = None; }
        retry || before != self.resume
    }

    /// What a new worktree starts from, and whether it takes the uncommitted changes along.
    fn draw_worktree(&mut self, ui: &mut Ui) -> bool {
        if self.source == Source::Github || self.checkout.as_ref() != "new" { return false; }
        let Some(base) = self.worktree_base() else {
            if self.details_loading || self.needs_details() || matches!(self.checkout_detail, Some(Err(_))) { return false; }
            ui.label("Choose a Git checkout to create a worktree.", META.grow().wrap());
            if kit::word(ui, "choose-worktree-base", "Choose checkout").clicked { self.checkout = "".into(); return true; }
            return false;
        };
        ui.label_fmt(format_args!("{} · {}", base.branch.as_deref().unwrap_or_default(), base.directory), META.grow().wrap());
        let Some(count) = base.dirty.filter(|count| *count > 0) else { return false; };
        let text = text!("Bring {count} uncommitted change{}", if count == 1 { "" } else { "s" });
        let mut clicked = false;
        ui.row(Node::row().gap(S[3]).align(Align::Center), |ui| {
            clicked = kit::switch(ui, "carry-worktree", &text, self.carry).clicked;
            ui.label(&text, *META);
        });
        if clicked { self.carry = !self.carry; }
        clicked
    }
}

fn add_modes(modes: &mut Vec<Box<str>>, project: &Project) {
    let launches = project.launches.iter().flatten().map(|launch| &launch.mode);
    for name in project.modes.iter().flatten().map(|mode| &mode.name).chain(launches) {
        if !name.is_empty() && !modes.contains(name) { modes.push(name.clone()); }
    }
}

fn folder_entries<'a>(page: &'a FolderPage, typed: &'a str, show_hidden: bool) -> impl Iterator<Item = &'a app_core::readers::launch::FolderEntry> + 'a {
    page.entries.iter().filter(move |row| {
        if row.hidden && !show_hidden && !typed.starts_with('.') { return false; }
        let mut name = row.name.chars().flat_map(char::to_lowercase);
        typed.chars().flat_map(char::to_lowercase).all(|ch| name.next() == Some(ch))
    })
}

fn folder_hint(branch: &str, recent: bool) -> Text {
    match (branch, recent) {
        (branch, false) => branch.into(),
        ("", true) => "project".into(),
        (branch, true) => text!("{branch} · project"),
    }
}

/// A folder of the list: its name, path and project hints.
fn folder_row(ui: &mut Ui, key: i64, name: &str, path: &str, hint: &str, on: bool) -> pxui::Response {
    kit::press(ui, key, name, Node::row().w(Size::Grow).min_h(*kit::CTL).gap(S[2]).align(Align::Center), &pxui::Pressable::DEFAULT.look(&kit::WASH).selected(on), |ui, _| {
        ui.label(name, BODY.weight(if on { 650 } else { 400 }).grow().ellipsis());
        if !path.is_empty() { ui.column(Node::column().w(Size::Fit).max_w(160.0), |ui| { ui.label(path, META.ellipsis()); }); }
        if !hint.is_empty() { ui.column(Node::column().w(Size::Fit).max_w(140.0), |ui| { ui.label(hint, META.ellipsis()); }); }
    })
}

fn draw_start_failure(ui: &mut Ui, error: &Error) -> bool {
    let label = if error.kind == ErrorKind::NeedsUpdate { "Needs update" } else { "Couldn't start session" };
    ui.label(label, META.color(kit::DANGER));
    super::copy_trace(ui, error.trace.as_deref());
    kit::word(ui, "retry-start", "Retry").clicked
}

fn choose(
    ui: &mut Ui,
    key: &'static str,
    name: &str,
    off: &dyn Fn(usize) -> bool,
    mut items: impl FnMut(&mut pxui::PickRows),
) -> Option<usize> {
    use pxui::ui::Pick;
    let result = ui.picker(key, name, "", &Picker::DEFAULT.off(off), &mut |_, rows| {
        items(rows)
    });
    if let Pick::Pick(index) = result.pick {
        Some(index as usize)
    } else {
        None
    }
}

fn version_tuple(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()?
        .split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// The folder a typed path is in, and what is typed of a name in it. A bare name belongs to the folder already shown.
fn split_path(path: &str) -> (&str, &str) {
    if path == "~" { return ("~/", ""); }
    path.rfind(['/', '\\']).map_or(("", path), |cut| path.split_at(cut + 1))
}

fn with_separator(path: &str) -> String {
    if path.ends_with(['/', '\\']) { path.into() } else { join_folder(path, "").into() }
}

fn join_folder(base: &str, name: &str) -> Box<str> {
    let windows = base.as_bytes().get(1) == Some(&b':') || base.starts_with("\\\\");
    let separator = if windows { '\\' } else { '/' };
    format!("{}{separator}{name}", base.trim_end_matches(separator)).into_boxed_str()
}

#[cfg(any(test, feature = "fixtures"))]
pub fn fixture() -> NewSheet {
    let mut sheet = NewSheet::default();
    sheet.open = true;
    sheet.choose_machine("local");
    let _ = sheet.read.take();
    sheet.finish_agents(
        "local",
        Ok(vec![AgentAccount {
            harness: "codex".into(),
            label: Some("Codex".into()),
            installed: true,
            ..AgentAccount::default()
        }]),
    );
    sheet.finish_read(
        sheet.generation,
        Read::Recent,
        Ok(Data::Recent(vec![Project {
            directory: "/work/agentpack".into(),
            name: "Agentpack".into(),
            available: true,
            ..Project::default()
        }])),
    );
    sheet.prompt.push_str("Check the fixture");
    sheet.option_target = Some(StartOptions { directory: sheet.directory.clone(), harness: sheet.harness.clone(), mode: sheet.mode.clone() });
    for (name, id, role, choices) in [
        ("Model", "model", app_core::store::ConfigRole::Model, ["Auto", "Fixture model"]),
        ("Reasoning", "reasoning_effort", app_core::store::ConfigRole::Effort, ["Normal", "High"]),
    ] {
        use app_core::store::ConfigChoice;
        sheet.options.push(ConfigSetting { name: name.into(), id: id.into(), role, kind: ConfigKind::Choice {
            selected: 0,
            choices: choices.into_iter().map(|name| ConfigChoice { id: name.into(), name: name.into(), group: "".into(), unavailable: false, disabled_reason: None, dangerous: false }).collect(),
        } });
    }
    sheet
}

#[test]
fn a_project_summary_loads_checkout_details_for_the_current_selection() {
    let mut sheet = fixture();
    let store = Store::default();
    assert!(!sheet.needs_details());
    sheet.projects.recent[0].summary = true;
    assert!(sheet.needs_details());
    sheet.projects.recent[0].details_deferred = true;
    sheet.pick_project("/work/agentpack".into(), false);
    assert!(sheet.next_read(&store).is_none());
    sheet.pick_project("/work/agentpack".into(), true);
    sheet.mode = "review".into();
    let (generation, _, read) = sheet.next_read(&store).unwrap();
    assert!(matches!(&read, Read::Details(path) if path.as_ref() == "/work/agentpack"));
    let details = Project {
        directory: sheet.directory.clone(),
        checkouts: Some(vec![Checkout {
            directory: sheet.directory.clone(), branch: Some("main".into()), ..Checkout::default()
        }]),
        modes: Some(vec![app_core::readers::sessions::ProjectMode { name: "other".into() }]),
        ..Project::default()
    };
    sheet.finish_read(generation, read, Ok(Data::Details(Some(details))));
    assert_eq!(sheet.mode.as_ref(), "review");
    assert!(sheet.modes.iter().any(|mode| mode.as_ref() == "other"));
    assert!(sheet.worktree_base().is_some());

    sheet.pick_project("/work/other".into(), true);
    assert!(sheet.checkouts().is_empty());
    assert!(matches!(sheet.next_read(&store), Some((_, _, Read::Details(path))) if path.as_ref() == "/work/other"));
}

#[test]
fn new_session_model_and_reasoning_are_scoped_to_the_launch_target() {
    use pxui::{FrameIn, Role, testing};
    let mut sheet = fixture();
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(700.0, 420.0), &mut |ui| { sheet.draw_controls(ui, &mut Open::default()); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Auto, normal effort").is_some());
    sheet.option_picks = vec![(0, 1), (1, 1)];
    sheet.start = true;
    let (_, start) = sheet.take_start().unwrap();
    let config = start.config.unwrap();
    assert_eq!(config["model"].as_str(), Some("Fixture model"));
    assert_eq!(config["reasoning_effort"].as_str(), Some("High"));
    sheet.mode = "review".into();
    sheet.start = true;
    assert!(sheet.take_start().unwrap().1.config.is_none());
    assert!(matches!(sheet.next_read(&Store::default()), Some((_, _, Read::Options(target))) if target.mode.as_ref() == "review"));
}

#[test]
fn saved_new_session_draws_on_the_first_frame_and_refresh_keeps_the_choice() {
    use pxui::{FrameIn, Role, testing};
    let seed = fixture();
    let mut store = Store::default();
    store.gateways.push(app_core::store::Gateway { id: "desk".into(), name: "Saved Mac".into(), online: true, ..Default::default() });
    let target = seed.start_options();
    store.views.remember(View::Recent("desk".into(), seed.projects.recent));
    store.views.remember(View::Harnesses("desk".into(), seed.agents));
    store.views.remember(View::Options("desk".into(), target.clone(), seed.options));
    store.views.remember(View::Choice("desk".into(), target));
    let mut sheet = NewSheet { open: true, ..Default::default() };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(900.0, 700.0), &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }).unwrap();
    for name in ["Project: Agentpack", "Machine: Saved Mac", "Harness: Codex", "Auto, normal effort"] {
        assert!(testing::find(&ui, Role::Button, name).is_some(), "{name}");
    }
    sheet.option_picks.push((0, 1));
    let (generation, _, read) = sheet.next_read(&store).unwrap();
    assert!(matches!(read, Read::Options(_)));
    sheet.finish_lists("desk", Read::Recent, Ok(Data::Recent(Vec::new())));
    sheet.finish_agents("desk", Ok(Vec::new()));
    sheet.finish_read(generation, read, Ok(Data::Options(Vec::new(), Vec::new(), None)));
    assert_eq!((&*sheet.node, sheet.directory(), &*sheet.harness), ("desk", "/work/agentpack", "codex"));
    sheet.start = true;
    assert_eq!(sheet.take_start().unwrap().1.config.unwrap()["model"].as_str(), Some("Fixture model"));
}

#[test]
fn older_peer_can_start_a_chat_without_model_options() {
    use pxui::{FrameIn, Role, testing};
    let mut sheet = fixture();
    sheet.option_target = None;
    let store = Store::default();
    let (generation, _, read) = sheet.next_read(&store).unwrap();
    assert!(matches!(read, Read::Options(_)));
    sheet.finish_read(generation, read, Err(ErrorKind::NeedsUpdate.into()));
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&FrameIn::new(700.0, 420.0), &mut |ui| { sheet.draw_controls(ui, &mut Open::default()); }).unwrap();
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Button, "Model").is_none());
    assert!(sheet.start_enabled(&store));
    assert!(matches!(sheet.next_read(&store), Some((_, _, Read::Past(_)))));
}

#[cfg(test)]
#[test]
fn new_session_sheet_submits_the_selected_chat_and_keeps_progress_on_failure() {
    use pxui::{doc, testing, ui::Role};

    let mut sheet = fixture();
    let store = Store::default();
    let mut build = |ui: &mut Ui| {
        sheet.draw(ui, &store, &Crew::default());
    };
    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    ui.set_a11y(true);
    for _ in 0..3 {
        ui.frame(&pxui::FrameIn::new(1200.0, 800.0), &mut build)
            .unwrap();
    }
    let start = testing::find(&ui, Role::Button, "Start").unwrap();
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        let event = pxui::Event {
            kind,
            x: (start.x + start.w / 2.) as f64,
            y: (start.y + start.h / 2.) as f64,
            ..Default::default()
        };
        ui.frame(
            &pxui::FrameIn::new(1200.0, 800.0).events(&[event]),
            &mut build,
        )
        .unwrap();
    }
    let (node, start) = sheet.take_start().expect("start click");
    assert_eq!(node.as_ref(), "local");
    assert_eq!(start.directory.as_ref(), "/work/agentpack");
    assert_eq!(start.harness.as_ref(), "codex");
    assert_eq!(start.first_message.as_ref(), "Check the fixture");
    let route = crate::parse("/sessions/local/test-start").unwrap();
    sheet.record_start("test-start".into(), false);
    let working = doc::frames(2, &mut |ui| { sheet.draw_progress(ui, &route); });
    assert!(testing::find(&working, Role::Label, "Starting").is_none());
    sheet.finish_start("test-start", Err(ErrorKind::Unreachable.into()));
    let ui = doc::frames(2, &mut |ui| {
        sheet.draw_progress(ui, &route);
    });
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
}

#[test]
fn the_first_message_offers_the_agents_commands_and_the_projects_files() {
    use pxui::{testing, ui::Role};
    let mut sheet = fixture();
    sheet.commands = vec![Command { name: "/review".into(), argument: "".into(), text: "Review a change".into() }];
    sheet.prompt = "/re".into();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for _ in 0..3 { ui.frame(&pxui::FrameIn::new(1200.0, 800.0), &mut |ui| { sheet.draw(ui, &Store::default(), &Crew::default()); }).unwrap(); }
    let field = testing::find(&ui, Role::TextArea, "First message").unwrap();
    testing::click(&mut ui, (field.x + field.w - 20.0) as f64, (field.y + 20.0) as f64, &mut |ui| { sheet.draw(ui, &Store::default(), &Crew::default()); });
    testing::key(&mut ui, pxui::KeyCode::Enter, &mut |ui| { sheet.draw(ui, &Store::default(), &Crew::default()); });
    assert_eq!((&*sheet.prompt, sheet.start), ("/review ", false));

    sheet.prompt = "@".into();
    sheet.read = None;
    (sheet.reading, sheet.past_target) = (false, sheet.option_target.clone());
    let (generation, _, read) = sheet.next_read(&Store::default()).unwrap();
    assert!(matches!(&read, Read::Files(folder) if **folder == *sheet.directory));
    sheet.finish_read(generation, read, Ok(Data::Files(vec!["src/main.rs".into()])));
    assert_eq!(sheet.files, ["src/main.rs".into()]);
}

#[test]
fn enter_in_the_first_message_starts_the_chat() {
    use pxui::{doc, testing, ui::Role};
    let mut sheet = fixture();
    let mut build = |ui: &mut Ui| { sheet.draw(ui, &Store::default(), &Crew::default()); };
    let mut ui = doc::frames(3, &mut build);
    let field = testing::find(&ui, Role::TextArea, "First message").unwrap();
    testing::click(&mut ui, (field.x + 20.0) as f64, (field.y + 20.0) as f64, &mut build);
    testing::key(&mut ui, pxui::KeyCode::Enter, &mut build);
    assert_eq!(&*sheet.take_start().expect("Enter starts").1.first_message, "Check the fixture");
}

#[test]
fn a_resumed_chat_goes_on_in_its_folder() {
    let mut sheet = fixture();

    let target = sheet.option_target.clone().unwrap();
    let (generation, _, read) = sheet.next_read(&Store::default()).unwrap();
    assert!(matches!(&read, Read::Past(asked) if *asked == target));
    sheet.finish_read(generation, read, Ok(Data::Past(vec![PastChat { id: "native".into(), title: "Earlier".into(), cwd: "/work/agentpack/wt".into() }])));
    (sheet.resuming, sheet.checkout) = (true, "new".into());
    assert!(!sheet.start_enabled(&Store::default()));
    sheet.resume = Some(0);
    for (only, message) in [(true, ""), (false, "Check the fixture")] {
        (sheet.start, sheet.resume_only) = (true, only);
        let (_, start) = sheet.take_start().unwrap();
        assert_eq!((start.agent_session_id.as_deref(), &*start.directory, &*start.worktree, &*start.first_message), (Some("native"), "/work/agentpack/wt", "", message));
    }
}

#[cfg(any(test, feature = "fixtures"))]
pub fn worktree_fixture() -> NewSheet {
    let mut sheet = fixture();
    sheet.checkout = "new".into();
    sheet.projects.recent[0].checkouts = Some(vec![Checkout {
        directory: sheet.directory.clone(), kind: "checkout".into(),
        branch: Some("main".into()), dirty: Some(1), ..Default::default()
    }]);
    sheet
}

#[cfg(feature = "fixtures")]
pub fn older_worktree_fixture() -> NewSheet {
    let mut sheet = worktree_fixture();
    sheet.options.clear();
    sheet.option_picks.clear();
    sheet.options_need_update = true;
    sheet
}

#[test]
fn new_session_reviews_the_worktree_base_and_requires_a_known_checkout() {
    use pxui::{FrameIn, Role, testing};
    let mut sheet = worktree_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let store = Store::default();
    let frame = FrameIn::new(1200.0, 900.0);
    for _ in 0..3 {
        ui.frame(&frame, &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }).unwrap();
    }
    assert!(testing::find(&ui, Role::Label, "main · /work/agentpack").is_some());
    assert!(testing::find(&ui, Role::Toggle, "Bring 1 uncommitted change").is_some());
    assert!(sheet.start_enabled(&store));
    sheet.start = true;
    assert_eq!(sheet.take_start().unwrap().1.worktree.as_ref(), "new");
    sheet.projects.recent[0].checkouts = None;
    ui.frame(&frame, &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }).unwrap();
    assert!(testing::find(&ui, Role::Button, "Choose checkout").is_some());
    assert!(!sheet.start_enabled(&store));
    sheet.start = true;
    assert!(sheet.take_start().is_none());
}

#[cfg(test)]
#[test]
fn new_session_folder_navigation_keeps_the_owning_machine_and_ignores_stale_reads() {
    let mut sheet = fixture();
    sheet.queue(Read::Browse("/work".into()));
    let (generation, node, _) = sheet.next_read(&Store::default()).unwrap();
    assert_eq!(node.as_ref(), "local");
    sheet.choose_machine("remote");
    sheet.finish_read(
        generation,
        Read::Browse("/work".into()),
        Ok(Data::Browse(FolderPage::default())),
    );
    assert!(sheet.folder.is_none());
    assert_eq!(sheet.next_lists(&Store::default()).as_deref(), Some("remote"));
    assert_eq!(join_folder("/", "work").as_ref(), "/work");
    assert_eq!(join_folder("C:\\work", "test").as_ref(), "C:\\work\\test");
}

#[cfg(any(test, feature = "fixtures"))]
pub fn github_fixture() -> NewSheet {
    let mut sheet = fixture();
    (sheet.source, sheet.panel) = (Source::Github, true);
    sheet.github = github::fixture();
    sheet
}

#[cfg(test)]
#[test]
fn new_session_github_preserves_the_branch_and_checkout_preview() {
    use pxui::{doc, testing, ui::Role};
    let mut sheet = github_fixture();
    let store = Store::default();
    let frame = doc::frames(3, &mut |ui| {
        sheet.draw(ui, &store, &Crew::default());
    });
    assert!(testing::find(&frame, Role::Button, "Clone and start chat").is_some());
    assert!(testing::find(&frame, Role::Button, "feature/native").is_some());
    sheet.start = true;
    let (machine, start) = sheet.take_start().unwrap();
    assert_eq!(machine.as_ref(), "local");
    assert_eq!(start.directory.as_ref(), "/work/fixture-project");
    let repo = start.github.unwrap();
    assert_eq!(repo.branch.as_ref(), "feature/native");
    assert_eq!(repo.account.as_ref(), "fixture-identity");
}

#[cfg(any(test, feature = "fixtures"))]
pub fn packages_fixture() -> NewSheet {
    let mut sheet = github_fixture();
    sheet.packages = packages::fixture();
    sheet
}

#[cfg(test)]
#[test]
fn new_session_packages_separate_pins_and_servers_and_offer_sign_in() {
    use pxui::{doc, testing, ui::Role};
    let mut sheet = packages_fixture();
    let store = Store::default();
    let frame = doc::frames(3, &mut |ui| {
        sheet.draw(ui, &store, &Crew::default());
    });
    assert!(testing::find(&frame, Role::Button, "Sign in").is_some());
    assert!(testing::find(&frame, Role::Button, "Packages").is_some());
    sheet.start = true;
    sheet.include_packages = sheet.show_packages(&store);
    let (_, start) = sheet.take_start().unwrap();
    assert_eq!(start.packages, [Box::<str>::from("fixture/tools")]);
    assert_eq!(start.mcp_servers[0].name.as_ref(), "fixture");
    sheet.terminal = true;
    assert!(!sheet.show_packages(&store));
}

#[cfg(any(test, feature = "fixtures"))]
pub fn browse_fixture() -> NewSheet {
    let mut sheet = fixture();
    (sheet.source, sheet.panel) = (Source::Browse, true);
    sheet.new_folder = Some("new-fixture".into());
    sheet.browsed(FolderPage {
        path: "/work/agentpack".into(),
        parent: "/work".into(),
        ..FolderPage::default()
    });
    sheet
}

#[cfg(test)]
#[test]
fn new_session_project_list_finds_github_repositories_without_holding_anything_up() {
    use app_core::readers::github::{Account, Repo, RepoPage};
    let repos = |names: &[&str]| Ok(Data::Github(github::Data::Repositories(RepoPage {
        repos: names.iter().map(|name| Repo { owner: "acme".into(), name: (*name).into(), default_branch: "main".into() }).collect(),
        next: None,
    }, false)));
    let mut sheet = NewSheet::default();
    sheet.find_repositories(None);
    assert!(sheet.read.is_none());
    sheet.find_repositories(Some(""));
    assert!(matches!(sheet.read.take(), Some(Read::Github(github::Request::Accounts))) && !sheet.reading);
    sheet.finish_read(sheet.generation, Read::Github(github::Request::Accounts), Ok(Data::Github(github::Data::Accounts(vec![Account { id: "me".into(), login: "me".into() }]))));
    let read = sheet.read.take().unwrap();
    assert!(!sheet.reading);
    sheet.finish_read(sheet.generation, read, repos(&["a", "b", "c", "d", "e", "f"]));
    assert_eq!(sheet.github.listed(|repo| repo == "acme/a").map(|(_, name, _)| name).collect::<String>(), "bcdef");
    sheet.find_repositories(Some(""));
    assert!(sheet.read.is_none());
    sheet.find_repositories(Some("deck"));
    let read = sheet.read.take().unwrap();
    sheet.finish_read(sheet.generation, read, Err(ErrorKind::Unreachable.into()));
    assert!(sheet.failed_read.is_none() && !sheet.searching);
    assert!(matches!(sheet.github.choose(1), Some(github::Request::Checkout(repo)) if &*repo.name == "b"));
}

#[cfg(test)]
#[test]
fn new_session_folder_creation_picks_the_created_path() {
    use pxui::{doc, testing, ui::Role};
    let mut sheet = browse_fixture();
    let frame = doc::frames(3, &mut |ui| {
        sheet.draw(ui, &Store::default(), &Crew::default());
    });
    assert!(testing::find(&frame, Role::Button, "Create folder").is_some());
    sheet.finish_read(
        sheet.generation,
        Read::CreateFolder {
            parent: "/work/agentpack".into(),
            name: "new-fixture".into(),
        },
        Ok(Data::CreatedFolder(FolderPage {
            path: "/work/agentpack/new-fixture".into(),
            ..Default::default()
        })),
    );
    assert_eq!(sheet.directory.as_ref(), "/work/agentpack/new-fixture");
    assert!(sheet.new_folder.is_none());
}

#[cfg(test)]
#[test]
fn the_harness_picker_shows_missing_harnesses_and_only_selects_installed_ones() {
    use pxui::{A11yStates, Event, FrameIn, Role, testing};

    let mut sheet = browse_fixture();
    let installed = |id: &str| AgentAccount { harness: id.into(), installed: true, ..AgentAccount::default() };
    sheet.finish_agents(LOCAL, Ok(vec![installed("codex"), installed("omp")]));
    sheet.finish_read(sheet.generation, Read::CreateFolder { parent: "/work/agentpack".into(), name: "Engager".into() },
        Ok(Data::CreatedFolder(FolderPage { path: "/work/agentpack/Engager".into(), ..Default::default() })));
    assert_eq!(sheet.project_name(), Some("Engager"));
    assert!(!sheet.panel);
    let store = Store::default();
    let crew = crate::crew::crew_fixture();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let frame = |ui: &mut Ui, sheet: &mut NewSheet, events: &[Event]| {
        ui.frame(&FrameIn::new(900.0, 600.0).events(events), &mut |ui| { sheet.draw(ui, &store, &crew); }).unwrap();
    };
    let click = |ui: &mut Ui, sheet: &mut NewSheet, at: Rect| {
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            frame(ui, sheet, &[Event::pointer(kind, 0, (at.x + at.w / 2.0).into(), (at.y + at.h / 2.0).into())]);
        }
        frame(ui, sheet, &[]);
    };
    for _ in 0..3 { frame(&mut ui, &mut sheet, &[]); }
    let picker = testing::find(&ui, Role::Button, "Harness: Codex").unwrap();
    click(&mut ui, &mut sheet, picker);
    for agent in &crew.agents {
        assert!(testing::find(&ui, Role::ListItem, &agent.name).is_none());
    }
    for (id, installed) in sheet.harness_roster() {
        let label = harness_name(id);
        let row = ui.a11y_nodes().iter().find(|row| row.is_role(Role::ListItem) && ui.a11y_name_of(row) == label).unwrap();
        assert_eq!(row.states & A11yStates::ENABLED.bits() != 0, installed, "{label}");
    }
    let missing = testing::find(&ui, Role::ListItem, "Claude").unwrap();
    click(&mut ui, &mut sheet, missing);
    assert_eq!(&*sheet.harness, "codex");
    for key in [input::Key::ArrowDown, input::Key::ArrowDown, input::Key::Enter] {
        frame(&mut ui, &mut sheet, &[Event::key(Event::KEY_PRESSED, key.code()), Event::key(Event::KEY_RELEASED, key.code())]);
    }
    assert_eq!(&*sheet.harness, "omp");
    sheet.choose_machine("other");
    assert!(!sheet.start_enabled(&store));
    frame(&mut ui, &mut sheet, &[]);
    let picker = testing::find(&ui, Role::Button, "Harness: Oh My Pi").unwrap();
    click(&mut ui, &mut sheet, picker);
    for (id, _) in sheet.harness_roster() {
        let label = harness_name(id);
        let row = ui.a11y_nodes().iter().find(|row| row.is_role(Role::ListItem) && ui.a11y_name_of(row) == label).unwrap();
        assert_eq!(row.states & A11yStates::ENABLED.bits(), 0, "{label}");
    }
    sheet.finish_agents("other", Err(ErrorKind::Unreachable.into()));
    frame(&mut ui, &mut sheet, &[]);
    assert!(testing::find(&ui, Role::ListItem, "Claude").is_some());
    assert!(testing::find(&ui, Role::Label, "Couldn’t check which harnesses are installed on this machine.").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
    sheet.finish_agents("other", Ok(vec![installed("claude")]));
    assert_eq!(&*sheet.harness, "omp");
    assert!(!sheet.start_enabled(&store));
}

#[cfg(test)]
#[test]
fn agents_show_before_the_folders_and_the_last_launch_then_chooses() {
    use app_core::readers::sessions::ProjectLaunch;
    let agent = |id: &str| AgentAccount { harness: id.into(), installed: true, ..AgentAccount::default() };
    let project = Project {
        directory: "/work/agentpack".into(), name: "Agentpack".into(), available: true,
        launches: Some(vec![ProjectLaunch { harness: "codex".into(), mode: "review".into(), ..Default::default() }]),
        ..Project::default()
    };
    let mut sheet = NewSheet { open: true, ..NewSheet::default() };
    sheet.restore(&Store::default());
    assert_eq!(sheet.next_lists(&Store::default()).as_deref(), Some(LOCAL));
    assert_eq!(sheet.next_agents(&Store::default()).as_deref(), Some(LOCAL));
    sheet.finish_agents(LOCAL, Ok(vec![agent("claude"), agent("codex")]));
    assert!(&*sheet.harness == "claude" && sheet.directory.is_empty(), "the folders are still on their way");
    sheet.finish_lists(LOCAL, Read::Recent, Ok(Data::Recent(vec![project.clone()])));
    assert_eq!((&*sheet.directory, &*sheet.harness), ("/work/agentpack", "codex"));
    (sheet.harness, sheet.picked_agent) = ("claude".into(), true);
    sheet.finish_agents(LOCAL, Ok(vec![agent("claude"), agent("codex")]));
    assert!(&*sheet.harness == "claude");
}

#[cfg(test)]
#[test]
fn harnesses_show_at_once_on_every_machine_whatever_else_is_read() {
    let agent = |id: &str| AgentAccount { harness: id.into(), installed: true, ..AgentAccount::default() };
    let gateway = app_core::store::Gateway { id: "fedora".into(), name: "fedora".into(), online: true, ..Default::default() };
    let store = Store { gateways: vec![gateway], ..Store::default() };
    let claude = |sheet: &NewSheet| sheet.harness_roster()[0] == ("claude", true);
    let mut sheet = NewSheet { open: true, ..NewSheet::default() };
    sheet.choose_machine(LOCAL);
    assert_eq!(sheet.next_agents(&store).as_deref(), Some(LOCAL));
    assert_eq!(sheet.next_agents(&store).as_deref(), Some("fedora"), "before it is chosen");
    assert!(sheet.next_agents(&store).is_none(), "each once");
    // The project is not there, so it is cloned; that request must not cost the harnesses.
    sheet.wanted = Some(Ident { name: "viewer".into(), origin: Some("github.com/me/viewer".into()) });
    sheet.others.push(("fedora".into(), ProjectLists {
        recent: vec![Project { name: "other".into(), directory: "/f/other".into(), available: true, ..Project::default() }],
        recent_done: true, found_done: true, ..Default::default()
    }));
    sheet.choose_machine("fedora");
    assert!(matches!(sheet.read, Some(Read::Github(_))) && !sheet.agents_loaded);
    sheet.finish_agents("fedora", Ok(vec![agent("claude")]));
    assert!(claude(&sheet) && &*sheet.harness == "claude");
    // A failed refresh keeps the installed harness available and reports the failure.
    sheet.finish_agents("fedora", Err(ErrorKind::Unreachable.into()));
    assert!(claude(&sheet) && sheet.agents_errors.contains_key(&sheet.node));
    sheet.reset();
    assert!(sheet.agents_known.is_empty());
}

#[cfg(test)]
#[test]
fn browsing_opens_under_the_project_and_typing_finds_folders() {
    use app_core::readers::launch::FolderEntry;
    use pxui::{doc, testing, ui::Role};
    let store = Store::default();
    let mut sheet = fixture();
    let mut ui = doc::frames(3, &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    fn press(ui: &mut Ui, sheet: &mut NewSheet, store: &Store, name: &str) {
        let at = testing::find(ui, Role::Button, name).unwrap_or_else(|| panic!("no {name}"));
        testing::click(ui, (at.x + at.w / 2.0).into(), (at.y + at.h / 2.0).into(), &mut |ui| { sheet.draw(ui, store, &Crew::default()); });
        for _ in 0..3 { testing::frame(ui, &[], &mut |ui| { sheet.draw(ui, store, &Crew::default()); }); }
    }
    press(&mut ui, &mut sheet, &store, "Project: Agentpack");
    press(&mut ui, &mut sheet, &store, "Browse folders…");
    assert!(matches!(sheet.read.take(), Some(Read::Browse(path)) if &*path == "~/"));
    let page = |path: &str, names: &[&str]| Ok(Data::Browse(FolderPage {
        path: path.into(), parent: "/".into(),
        entries: names.iter().map(|name| FolderEntry { name: (*name).into(), hidden: name.starts_with('.'), ..Default::default() }).collect(),
        ..FolderPage::default()
    }));
    sheet.finish_read(sheet.generation, Read::Browse("~/".into()), page("/me", &[".cache", "Movies", "projects"]));
    for _ in 0..3 { testing::frame(&mut ui, &[], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }); }
    let word = testing::find(&ui, Role::Button, "Project: Agentpack").unwrap();
    let row = testing::find(&ui, Role::Button, "projects").unwrap();
    assert!(row.y > word.y && row.x >= word.x, "{row:?} hangs from {word:?}");
    assert!(testing::find(&ui, Role::Button, ".cache").is_none());
    // A bare name filters what is shown, whatever its case.
    sheet.path = "PRO".into();
    sheet.type_path();
    assert!(sheet.read.is_none());
    for _ in 0..3 { testing::frame(&mut ui, &[], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }); }
    assert!(testing::find(&ui, Role::Button, "Movies").is_none());
    press(&mut ui, &mut sheet, &store, "projects");
    assert_eq!(sheet.path, "/me/projects/");
    assert!(matches!(sheet.read.take(), Some(Read::Browse(path)) if &*path == "/me/projects/"));
    sheet.finish_read(sheet.generation, Read::Browse("/me/projects/".into()), page("/me/projects", &["tool"]));
    for _ in 0..3 { testing::frame(&mut ui, &[], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }); }
    press(&mut ui, &mut sheet, &store, "Use this folder");
    assert!(&*sheet.directory == "/me/projects" && !sheet.panel);
    assert_eq!(split_path("C:\\work\\te"), ("C:\\work\\", "te"));
}

#[cfg(test)]
#[test]
fn projects_never_opened_are_found_by_name() {
    let mut sheet = NewSheet { open: true, ..NewSheet::default() };
    sheet.choose_machine("remote");
    let store = Store::default();
    assert_eq!(sheet.next_lists(&store).as_deref(), Some("remote"));
    assert_eq!(sheet.next_lists(&store).as_deref(), Some(LOCAL));
    assert!(sheet.next_lists(&store).is_none());
    sheet.finish_lists(LOCAL, Read::Found, Ok(Data::Found(vec![Project {
        name: "Discovered".into(), directory: "/discovered".into(), available: true, ..Default::default()
    }])));
    assert_eq!(sheet.elsewhere.len(), 1, "the remote requests have yet to finish");
    sheet.finish_lists("remote", Read::Recent, Err(ErrorKind::Unreachable.into()));
    assert!(sheet.projects.recent_error.is_some());
}

#[cfg(test)]
#[test]
fn another_machine_keeps_the_project_and_the_list_finds_every_machines() {
    use pxui::{doc, testing, ui::Role};
    let project = |name: &str, folder: &str, origin: Option<&str>| Project { name: name.into(), directory: folder.into(), project_origin: origin.map(Into::into), available: true, ..Project::default() };
    let gateway = |id: &str| app_core::store::Gateway { id: id.into(), name: id.into(), online: true, ..Default::default() };
    let store = Store { gateways: vec![gateway("fedora"), gateway("mini")], ..Store::default() };
    let agent = || AgentAccount { harness: "claude".into(), installed: true, ..AgentAccount::default() };
    let viewer = Some("github.com/me/viewer");
    // Answers what the sheet reads until it has nothing left to ask, and returns the last GitHub request.
    let settle = |sheet: &mut NewSheet, mini: &[Project]| {
        let mut asked = None;
        sheet.restore(&store);
        while let Some(node) = sheet.next_agents(&store) { sheet.finish_agents(&node, Ok(vec![agent()])); }
        while let Some(node) = sheet.next_lists(&store) {
            let rows = match &*node {
                "fedora" => vec![project("other", "/f/other", None), project("Viewer", "/f/code-viewer", Some("github.com/Me/viewer"))],
                "mini" => mini.to_vec(),
                _ => vec![project("viewer", "/a/viewer", viewer), project("notes", "/a/notes", None)],
            };
            sheet.finish_lists(&node, Read::Recent, Ok(Data::Recent(rows)));
            sheet.finish_lists(&node, Read::Found, Ok(Data::Found(Vec::new())));
        }
        while let Some((generation, _, read)) = sheet.next_read(&store) {
            let data = match &read {
                Read::Github(github::Request::Accounts) => Data::Github(github::Data::Accounts(vec![app_core::readers::github::Account { id: "1".into(), login: "me".into() }])),
                Read::Github(request) => { asked = Some(request.clone()); break; }
                Read::Options(_) => Data::Options(Vec::new(), Vec::new(), None),
                Read::Past(_) => Data::Past(Vec::new()),
                _ => break,
            };
            sheet.finish_read(generation, read, Ok(data));
        }
        asked
    };
    let mut sheet = NewSheet { open: true, ..NewSheet::default() };
    settle(&mut sheet, &[]);
    assert_eq!(&*sheet.directory, "/a/viewer");
    // The copy of the same repository, not that machine's newest project; and back again.
    sheet.choose_machine("fedora");
    settle(&mut sheet, &[]);
    assert_eq!(&*sheet.directory, "/f/code-viewer");
    sheet.choose_machine(LOCAL);
    assert_eq!((&*sheet.directory, sheet.projects.found_done), ("/a/viewer", true), "known already");
    // No copy there: it is cloned.
    let mini = [project("tool", "/m/tool", None)];
    sheet.lists_asked.retain(|node| &**node != "mini");
    sheet.choose_machine("mini");
    let Some(github::Request::Checkout(repo)) = settle(&mut sheet, &mini) else { panic!("nothing to clone") };
    assert_eq!((&*repo.account, &*repo.owner, &*repo.name, &*repo.branch), ("1", "me", "viewer", ""));
    // One that is on no other machine and in no repository leaves the choice open, with its name.
    let mut sheet = NewSheet { open: true, ..NewSheet::default() };
    settle(&mut sheet, &mini);
    sheet.pick_project("/a/notes".into(), true);
    sheet.choose_machine("mini");
    settle(&mut sheet, &mini);
    assert!(sheet.directory.is_empty() && sheet.panel && !sheet.start_enabled(&store));
    // The list names the projects of the other machines, once each; choosing one moves there.
    let mut sheet = NewSheet { open: true, ..NewSheet::default() };
    settle(&mut sheet, &mini);
    let names: Vec<_> = sheet.elsewhere.iter().map(|&(machine, i)| (&*sheet.others[machine].0, &*sheet.others[machine].1.row(i).name)).collect();
    assert_eq!(names, [("fedora", "other"), ("mini", "tool")]);
    let mut ui = doc::frames(3, &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    for name in ["Project: viewer", "tool"] {
        let at = testing::find(&ui, Role::Button, name).or_else(|| testing::find(&ui, Role::ListItem, name)).unwrap_or_else(|| panic!("no {name}"));
        testing::click(&mut ui, (at.x + at.w / 2.0).into(), (at.y + at.h / 2.0).into(), &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
        for _ in 0..3 { testing::frame(&mut ui, &[], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }); }
    }
    assert_eq!((&*sheet.node, &*sheet.directory), ("mini", "/m/tool"));
}

#[test]
fn folder_browser_keys_move_enter_commit_and_go_up() {
    use app_core::readers::launch::FolderEntry;
    use pxui::{testing, Event};

    let store = Store::default();
    let mut sheet = browse_fixture();
    sheet.path = "/work/agentpack/".into();
    sheet.asked = sheet.path.as_str().into();
    sheet.folder_fresh = true;
    sheet.folder.as_mut().unwrap().entries = ["docs", "src"].map(|name| FolderEntry { name: name.into(), ..Default::default() }).into();
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    crate::Theme::open(false).unwrap().apply(&mut ui).unwrap();
    for _ in 0..3 { testing::frame(&mut ui, &[], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); }); }
    let mut key = |sheet: &mut NewSheet, key: input::Key| {
        for kind in [Event::KEY_PRESSED, Event::KEY_RELEASED] {
            testing::frame(&mut ui, &[Event::key(kind, key.code())], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
        }
    };
    key(&mut sheet, input::Key::ArrowUp);
    assert_eq!(sheet.folder_choice, 2);
    key(&mut sheet, input::Key::ArrowDown);
    key(&mut sheet, input::Key::ArrowDown);
    key(&mut sheet, input::Key::Tab);
    assert_eq!(sheet.path, "/work/agentpack/docs/");
    sheet.browsed(FolderPage { path: "/work/agentpack/docs".into(), parent: "/work/agentpack".into(), ..Default::default() });
    key(&mut sheet, input::Key::Backspace);
    assert_eq!(sheet.path, "/work/agentpack/");
    sheet.browsed(FolderPage { path: "/work/agentpack".into(), parent: "/work".into(), ..Default::default() });
    key(&mut sheet, input::Key::Enter);
    assert_eq!(sheet.directory(), "/work/agentpack");
    assert!(!sheet.panel);
}

#[test]
fn folder_browser_shows_hidden_git_and_recent_hints_and_switches_machines() {
    use app_core::{readers::launch::FolderEntry, store::Gateway};
    use pxui::{doc, testing, Role};

    let store = Store { gateways: vec![Gateway { id: "peer".into(), name: "Peer".into(), online: true, ..Default::default() }], ..Default::default() };
    let mut sheet = browse_fixture();
    sheet.projects.recent.push(Project { directory: "/work/agentpack/docs".into(), available: true, ..Default::default() });
    sheet.folder.as_mut().unwrap().entries = vec![
        FolderEntry { name: "docs".into(), git: "main".into(), ..Default::default() },
        FolderEntry { name: ".cache".into(), hidden: true, ..Default::default() },
    ];
    let mut ui = doc::frames(3, &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    assert!(testing::find(&ui, Role::Label, "main · project").is_some());
    assert!(testing::find(&ui, Role::Button, ".cache").is_none());
    let hidden = testing::find(&ui, Role::Toggle, "Show hidden folders").unwrap();
    testing::click(&mut ui, (hidden.x + hidden.w / 2.0).into(), (hidden.y + hidden.h / 2.0).into(), &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    testing::frame(&mut ui, &[], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    assert!(testing::find(&ui, Role::Button, ".cache").is_some());
    let peer = testing::find(&ui, Role::Button, "on Peer").unwrap();
    testing::click(&mut ui, (peer.x + peer.w / 2.0).into(), (peer.y + peer.h / 2.0).into(), &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    let (generation, node, read) = sheet.next_read(&store).unwrap();
    assert_eq!(&*node, "peer");
    assert!(matches!(&read, Read::Browse(path) if &**path == "~/"));
    assert_eq!(&*sheet.node, LOCAL);
    assert!(sheet.panel);
    sheet.finish_read(generation, read, Ok(Data::Browse(FolderPage { path: "/peer/project".into(), ..Default::default() })));
    testing::frame(&mut ui, &[], &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    let use_folder = testing::find(&ui, Role::Button, "Use this folder").unwrap();
    testing::click(&mut ui, (use_folder.x + use_folder.w / 2.0).into(), (use_folder.y + use_folder.h / 2.0).into(), &mut |ui| { sheet.draw(ui, &store, &Crew::default()); });
    assert_eq!(&*sheet.node, "peer");
    assert_eq!(sheet.directory(), "/peer/project");
}
