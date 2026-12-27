mod apps;
mod artifacts;
mod env;
mod packages;
mod places;
mod snapshots;

use app_core::client::{Error, ErrorKind};
use app_core::readers::project::apps::{AppAction, AppReply};
use app_core::readers::project::artifacts::{ArtifactAction, ArtifactReply};
use app_core::readers::project::packages::{PackageAction, PackageReply};
use app_core::readers::global_packages;
use app_core::readers::project::git::{Binding, Removed};
use app_core::readers::project::snapshots::{SnapshotAction, SnapshotReply};
use app_core::readers::session_git::CommitsAs;
use app_core::snapshot::{ProjectData, ProjectPart, View};
use app_core::store::{SessionRow, Store};
use app_core::readers::{
    project::{Apps, EnvChange, Target, Variable},
    sessions::Project,
    system_panes::Connection,
};
pub(super) use places::Open;
use crate::kit::{self, BODY, CTL, META, S};
use crate::system::ledger::{self, Line};
use pxui::geom::Edges;
use pxui::ui::{Align, Node, Size, int_key};

/// The row under a section's lines that adds one.
fn adder(ui: &mut Ui, gap: f32, f: impl FnMut(&mut Ui)) {
    ui.row(Node::row().w(Size::Grow).min_h(*CTL).gap(gap).align(Align::Center), f);
}

/// A line's rarer word: seen while the pointer is on the line or the word holds the keyboard.
pub(crate) fn rare(ui: &mut Ui, key: &'static str, text: &str, name: &str, hot: bool) -> bool {
    let seen = hot || ui.box_of_key(key).is_some_and(|word| ui.focused(&word));
    let style = kit::SMALL.weight(500).color(kit::TEXT2);
    let w = ui.text_service().width(text, style, None).unwrap_or(0.0).ceil();
    kit::press(ui, key, name, kit::FIT.min_w(w).h_px(*CTL).align(Align::Center), &pxui::Pressable::DEFAULT.look(&kit::WASH), |ui, _| if seen { ui.label(text, style); }).clicked
}

/// A line of the page (web `project-row.tsx`): its state in the margin, the name over where it is from, then its controls. A narrow
/// page puts the state last.
pub(crate) fn line(ui: &mut Ui, name: &str, meta: &str, dim: bool, state: impl FnMut(&mut Ui), controls: impl FnMut(&mut Ui, bool)) {
    line_in(ui, true, name, meta, if dim { BODY.color(kit::TEXT2) } else { *BODY }, state, controls);
}

/// `line` with its name's style, on the baseline of 28 px controls or as tight as its words.
fn line_in(ui: &mut Ui, controlled: bool, name: &str, meta: &str, style: pxui::Label, mut state: impl FnMut(&mut Ui), mut controls: impl FnMut(&mut Ui, bool)) {
    let wide = ledger::wide(ui);
    let node = Node::row().w(Size::Grow).gap(S[3]).flags(pxui::ui::Flags::CLICKABLE);
    let node = if wide { node.pad_y(if controlled { S[1] + S[2] } else { S[2] }) } else { node.min_h(*kit::ROW_LIST).pad_y(S[1]).align(Align::Center) };
    let row = ui.node("line", node);
    let hot = kit::phone() || ui.hovered(&row, true);
    ui.within(&row, &mut |ui| {
        if wide { ui.row(Node::row().w_px(96.0).min_h(if controlled { *CTL } else { 0.0 }).align(Align::Start), |ui| state(ui)); }
        ui.column(if wide { Node::column().w_px(ledger::SUBJECT).shrink(1.0).padding(Edges::ZERO.t(if controlled { 3.85 } else { 0.0 })) } else { Node::column().w(Size::Grow) }, |ui| {
            ui.label(name, style.grow().ellipsis());
            if !meta.is_empty() { ui.label(meta, META.grow().ellipsis()); }
        });
        controls(ui, hot);
        if !wide { state(ui); }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Environment,
    Snapshots,
    LocalItems,
    Packages,
    Apps,
}

impl Section {
    pub fn scenario(self) -> &'static str {
        match self {
            Self::Environment => "project-environment",
            Self::Snapshots => "project-snapshots",
            Self::LocalItems => "project-local-items",
            Self::Packages => "project-packages",
            Self::Apps => "project-apps",
        }
    }
}

pub enum Action {
    Env(EnvChange),
    Snapshot(SnapshotAction),
    Artifact(ArtifactAction),
    Package(PackageAction),
    Globals(global_packages::Action),
    App(AppAction),
    OpenApp(Box<str>),
    Git(Option<Binding>),
    /// Removes a checkout; true takes its uncommitted changes and open chats along.
    RemoveCheckouts(Vec<Box<str>>, bool),
    /// Reads the page again.
    Reload,
    ReadChats,
}

pub enum Reply {
    Environment(Apps),
    Chats(Result<Vec<SessionRow>, Error>),
    Snapshot(SnapshotReply),
    Artifact(ArtifactReply),
    Package(PackageReply),
    Globals(global_packages::Reply),
    App(AppReply),
    Git(Option<CommitsAs>),
    CheckoutsRemoved(Vec<(Box<str>, Removed)>),
}

#[derive(Default)]
struct Details {
    git: Option<CommitsAs>,
    row: Option<Project>,
    apps: Option<Apps>,
    vault: Vec<Connection>,
}

struct PartStatus {
    cached: bool,
    live: bool,
    loading: bool,
    error: Option<Error>,
}

impl Default for PartStatus {
    fn default() -> Self { Self { cached: false, live: false, loading: true, error: None } }
}

impl PartStatus {
    fn visible(&self) -> bool { self.loading && !self.cached && !self.live || self.error.is_some() }

    fn heading(&self, ui: &mut Ui, section: &str, reload: &mut bool) {
        let line = kit::FIT.h_px(if section == "project" { if kit::phone() {21.} else {17.4} } else if kit::phone() {20.} else {*CTL}).gap(S[2]).align(Align::Center);
        let margin = section != "project" && ledger::wide(ui);
        ui.row(if margin { line.at(0., *CTL) } else { line }, |ui| {
            let Some(error) = &self.error else { return; };
            if error.kind == ErrorKind::NeedsUpdate { ui.label("Needs update", *META); return; }
            let label = if self.cached || self.live { "Couldn’t refresh" } else if section == "project" { "Couldn’t load project" } else { "Couldn’t load" };
            ui.label(label, META.color(kit::DANGER));
            let retry = kit::press(ui, "retry-part", &text!("Retry {section}"), kit::FIT.h_px(*CTL).min_w(*CTL).align(Align::Center), &pxui::Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
                ui.label("Retry", kit::SMALL.weight(700));
            });
            *reload |= retry.clicked;
        });
    }

    fn loading(&self, ui: &mut Ui, loading: &str) {
        if self.visible() && self.error.is_none() { ui.label(loading, *META); }
    }
}
use pxui::{SearchField, Ui};

use crate::route::Route;

#[derive(Clone, Copy, Debug)]
pub struct PackageRow {
    pub name: &'static str,
    pub installed: bool,
}

const FIXTURE_PACKAGES: [PackageRow; 2] = [
    PackageRow {
        name: "ponytail",
        installed: true,
    },
    PackageRow {
        name: "deploy",
        installed: false,
    },
];

pub struct ProjectPage {
    pub install_focus: bool,
    pub find: [u8; 64],
    pub find_len: usize,
    pub rows: [PackageRow; 2],
    pub mcp_signed_in: bool,
    pub app_running: bool,
    connected: bool,
    target: Option<Target>,
    details: Details,
    parts: [PartStatus; ProjectPart::ALL.len()],
    restored: bool,
    env: env::Env,
    open: Option<places::Open>,
    reload: bool,
    read_chats: bool,
    chats_loaded: bool,
    chats_in_flight: bool,
    chats_loading: crate::LoadingRows,
    chats_error: Option<Error>,
    chat_rows: Option<Vec<SessionRow>>,
    chat_order: Vec<usize>,
    places: places::Places,
    snapshots: snapshots::Snapshots,
    artifacts: artifacts::LocalItems,
    packages: packages::Packages,
    apps: apps::AppPane,
    busy: bool,
    package_busy: bool,
}

impl ProjectPage {
    pub fn fixture() -> Self {
        Self {
            install_focus: false,
            find: [0; 64],
            find_len: 0,
            rows: FIXTURE_PACKAGES,
            mcp_signed_in: false,
            app_running: false,
            connected: false,
            target: None,
            details: Details::default(),
            parts: Default::default(),
            restored: false,
            env: env::Env::default(),
            open: None,
            reload: false,
            read_chats: false,
            chats_loaded: false,
            chats_in_flight: false,
            chats_loading: Default::default(),
            chats_error: None,
            chat_rows: None,
            chat_order: Vec::new(),
            places: places::Places::default(),
            snapshots: snapshots::Snapshots::default(),
            artifacts: artifacts::LocalItems::default(),
            packages: packages::Packages::default(),
            apps: apps::AppPane::default(),
            busy: false,
            package_busy: false,
        }
    }

    pub fn sync(&mut self, route: &Route) {
        if let Route::Project {
            machine,
            folder,
            install,
            find,
        } = route
        {
            if !self
                .target
                .as_ref()
                .is_some_and(|target| target.matches(machine, folder))
            {
                self.details = Details::default();
                self.parts = Default::default();
                self.restored = false;
                self.env = env::Env::default();
                self.open = None;
                self.reload = false;
                self.read_chats = true;
                self.chats_loaded = false;
                self.chats_loading = Default::default();
                self.chats_in_flight = false;
                self.chats_error = None;
                self.chat_rows = None;
                self.places = places::Places::default();
                self.snapshots = snapshots::Snapshots::default();
                self.artifacts = artifacts::LocalItems::default();
                self.packages = packages::Packages::default();
                self.apps = apps::AppPane::default();
                self.busy = false;
                self.target = Some(Target {
                    machine: machine.clone(),
                    directory: folder.clone(),
                });
            } else {
                self.request_chats();
            }
            self.packages.updates.check(false);
            self.find_len = 0;
            self.install_focus = *install;
            if *install || find.is_some() {
                self.packages.search.seed(find.as_deref().unwrap_or(""), *install);
            }
            if let Some(find) = find {
                let bytes = find.as_bytes();
                let len = bytes.len().min(self.find.len());
                self.find[..len].copy_from_slice(&bytes[..len]);
                self.find_len = len;
            }
        }
    }

    pub fn connect(&mut self) {
        self.connected = true;
        self.apps = apps::AppPane::default();
        self.packages = packages::Packages::default();
        self.packages.updates.check(false);
        self.artifacts = artifacts::LocalItems::default();
        self.snapshots = snapshots::Snapshots::default();
        self.details = Details::default();
        self.parts = Default::default();
        self.restored = false;
        self.read_chats = self.target.is_some();
        self.chats_loaded = false;
        self.chats_loading = Default::default();
        self.chats_in_flight = false;
        self.chats_error = None;
        self.chat_rows = None;
        self.env = env::Env::default();
        self.busy = false;
    }

    pub fn request_chats(&mut self) {
        if self.target.is_some() && self.chats_loaded { self.read_chats = true; }
    }

    pub fn take_chats_request(&mut self) -> Option<Target> {
        if self.chats_in_flight || !std::mem::take(&mut self.read_chats) { return None; }
        self.chats_in_flight = true;
        self.target.clone()
    }

    /// Global packages, the catalog search and installs, which wait for nothing else on this page.
    pub fn take_beside(&mut self) -> Option<(Target, Action)> {
        let target = self.target.as_ref()?;
        let packages = &mut self.packages;
        let action = std::mem::take(&mut packages.read_globals).then_some(global_packages::Action::Read)
            .or_else(|| packages.search.take())
            .or_else(|| packages.globals.take().map(global_packages::Action::Change))
            .map(Action::Globals)
            .or_else(|| (!packages.installing()).then(|| packages.updates.take()).flatten().map(Action::Package))
            .or_else(|| packages.take_install().map(Action::Package))?;
        Some((target.clone(), action))
    }

    pub fn begin_part(&mut self, target: &Target, part: ProjectPart) {
        if self.target.as_ref() == Some(target) {
            self.parts[part as usize].loading = true;
        }
    }

    pub fn finish_part(&mut self, target: &Target, part: ProjectPart, result: Result<ProjectData, Error>) {
        if self.target.as_ref() != Some(target) { return; }
        let status = &mut self.parts[part as usize];
        status.loading = false;
        match result {
            Ok(data) => {
                status.live = true;
                status.error = None;
                self.apply_part(data);
            }
            Err(error) => status.error = Some(error),
        }
    }

    fn apply_part(&mut self, data: ProjectData) {
        match data {
            ProjectData::Row(row) if self.packages.installing() || self.packages.updates.updating() => self.packages.held = Some(row),
            ProjectData::Row(row) => self.details.row = row,
            ProjectData::Apps(apps) => self.details.apps = Some(apps),
            ProjectData::Vault(vault) => self.details.vault = vault,
            ProjectData::Git(git) => self.details.git = git,
            ProjectData::Globals(globals) => self.packages.globals.loaded(Ok(globals)),
        }
    }

    fn restore(&mut self, store: &Store) {
        if self.restored || self.target.is_none() { return; }
        self.restored = true;
        for view in store.views.iter() {
            let View::Project(target, data) = view else { continue; };
            if self.target.as_ref() != Some(target) { continue; }
            let status = &mut self.parts[data.part() as usize];
            if !status.live {
                status.cached = true;
                self.apply_part(data.clone());
            }
        }
    }

    pub fn replace(&mut self, target: &Target, reply: Reply) {
        if self.target.as_ref() == Some(target) {
            match reply {
                Reply::Environment(apps) => {
                    self.details.apps = Some(apps);
                    self.env.saved();
                }
                Reply::Chats(chats) => {
                    self.chats_in_flight = false;
                    self.chats_loaded = true;
                    self.chats_error = match chats {
                        Ok(rows) => { self.chat_rows = Some(rows); None }
                        Err(error) => Some(error),
                    };
                    return;
                }
                Reply::Globals(reply) => {
                    match reply {
                        global_packages::Reply::Read(result) => self.packages.globals.loaded(result),
                        global_packages::Reply::Changed(result) => self.packages.globals.finish(result),
                        global_packages::Reply::Catalog(result) => self.packages.search.merge(result),
                        global_packages::Reply::Search { id, result } => self.packages.search.merge_live(id, result),
                        _ => {}
                    }
                    return;
                }
                Reply::Snapshot(reply) => {
                    self.reload |= matches!(reply, SnapshotReply::Restored);
                    self.snapshots.replace(reply);
                }

                Reply::Artifact(reply) => self.artifacts.replace(reply),
                Reply::Package(PackageReply::Latest(result)) => {
                    self.packages.updates.receive(result);
                    return;
                }
                Reply::Package(PackageReply::Updated(result)) => {
                    self.reload |= match &result { Ok(edit) => edit.project.is_none(), Err(e) => e.error.kind == ErrorKind::Status(409) };
                    if let Some(row) = self.packages.held.take().flatten() { self.details.row = Some(row); }
                    self.packages.updates.finish(result, &mut self.details.row);
                    return;
                }
                Reply::Package(PackageReply::Removed(result)) => {
                    self.reload |= result.project.is_none();
                    self.packages.removed(result, &mut self.details.row);
                }
                Reply::Package(PackageReply::Restored(result)) => {
                    self.reload |= result.as_ref().is_ok_and(|edit| edit.project.is_none());
                    self.packages.restored(result, &mut self.details.row);
                }
                Reply::Package(PackageReply::Installed(result)) => {
                    let held = self.packages.held.take();
                    if let Ok(row) = &result {
                        self.reload |= row.is_none();
                        self.packages.install_status(row.as_ref());
                    }
                    match result {
                        Ok(Some(row)) => {
                            self.details.row = Some(row);
                            self.packages.installed(None);
                        }
                        Ok(None) => {
                            // A held read may predate the write. Prefer any new rows (including a marketplace's actual modules).
                            let changed = held.as_ref().and_then(Option::as_ref).zip(self.details.row.as_ref())
                                .is_some_and(|(new, old)| new.packages != old.packages || new.mcp != old.mcp);
                            if let Some(Some(row)) = held { self.details.row = Some(row); }
                            if !changed { if let Some(row) = &mut self.details.row { self.packages.show_install(row); } }
                            self.packages.installed(None);
                        }
                        Err(error) => {
                            if let Some(row) = held { self.details.row = row; }
                            self.packages.installed(Some(error));
                        }
                    }
                    return;
                }
                Reply::Package(PackageReply::Project(row)) => {
                    self.details.row = row;
                }
                Reply::Package(PackageReply::ServerDefinition(spec)) => self.packages.install_definition(spec),
                Reply::Package(PackageReply::Draft(reply)) => {
                    self.packages.install_drafts(reply, &mut self.details.row);
                }
                Reply::Package(PackageReply::ServerEdited(row)) => {
                    self.packages.finish_edit();
                    self.details.row = row;
                }
                Reply::Package(PackageReply::Login(server, Ok(login))) => self.packages.begin_login(server, login),
                Reply::Package(PackageReply::Login(server, Err(refused))) => self.packages.refuse_login(&server, &refused),
                Reply::Package(PackageReply::LoginChecked(state)) => self.packages.finish_login(state),
                Reply::Package(PackageReply::LoginBound(row, vault)) => {
                    self.packages.finish_login(app_core::readers::system_panes::McpLoginState::Connected);
                    self.details.row = row;
                    self.details.vault = vault;
                }
                Reply::Git(git) => self.details.git = git,
                Reply::CheckoutsRemoved(outcomes) => self.places.removed(outcomes),
                Reply::App(reply) => {
                    if let Some(apps) = self.apps.reply(reply) {
                        self.details.apps = Some(apps);
                    }
                }
            }
            self.busy = false;
        }
    }

    pub fn failed(&mut self, target: &Target, kind: ErrorKind) {
        if self.target.as_ref() == Some(target) {
            self.places.removal_failed();
            self.artifacts.fail();
            self.busy = false;
            self.apps.failed(kind);
            self.packages.failed();
        }
    }

    pub fn take_action(&mut self) -> Option<(Target, Action)> {
        if self.busy {
            return None;
        }
        let target = self.target.as_ref()?;
        if std::mem::take(&mut self.reload) { return Some((target.clone(), Action::Reload)); }
        if let Some(url) = self.packages.open_url.take() { return Some((target.clone(), Action::OpenApp(url))); }
        let details = &self.details;
        let ready = details.row.as_ref().filter(|row| row.available);
        let env = ready.zip(details.apps.as_ref()).and_then(|(_, apps)| self.env.take(apps, &details.vault)).map(Action::Env);
        let action = env
            .or_else(|| self.packages.take(details.row.as_ref()?, &details.vault).map(Action::Package))
            .or_else(|| Some(match self.apps.take(details.apps.as_ref()?, &target.directory)? {
                apps::AppCommand::Server(action) => Action::App(action),
                apps::AppCommand::Open(url) => Action::OpenApp(url),
            }))
            .or_else(|| self.places.binding.take().map(Action::Git))
            .or_else(|| self.places.take_removal().map(|(directories, force)| Action::RemoveCheckouts(directories, force)))
            .or_else(|| self.artifacts.take().map(Action::Artifact))
            .or_else(|| self.snapshots.take().map(Action::Snapshot))?;
        self.package_busy = matches!(action, Action::Package(_));
        self.busy = !matches!(action, Action::OpenApp(_));
        Some((target.clone(), action))
    }

    #[doc(hidden)]
    pub fn perf_fixture(&mut self, section: Section) {
        self.connect();
        if section == Section::LocalItems {
            use app_core::readers::project::artifacts::{Artifacts, Extraction, Item, Receipt, Saved};
            self.artifacts.replace(ArtifactReply::List(Artifacts {
                items: vec![Item {
                    id: "skill:fixture".into(),
                    name: "Fixture skill".into(),
                    kind: "skill".into(),
                    content_hash: Some("fixture-hash".into()),
                    saved: vec![Saved { id: "saved".into(), name: "toolkit".into(), revision: "old".into(), state: "changed".into() }],
                    ..Default::default()
                }],
                extraction: Extraction { allowed: true, reason: None },
                extracted: vec![Receipt {
                    name: "Moved fixture".into(),
                    id: "receipt".into(),
                }],
                ..Default::default()
            }));
            self.artifacts.begin(&ArtifactAction::Move {
                selection: app_core::readers::project::artifacts::Selection {
                    items: vec![("skill:fixture".into(), "fixture-hash".into())],
                    name: "Fixture package".into(), saved: None, operation: Some("fixture".into()),
                },
                digest: "fixture".into(),
            });
            self.busy = true;
        }
        if section == Section::Snapshots {
            use app_core::readers::project::snapshots::{History, Revision, Snapshot};
            self.snapshots.replace(SnapshotReply::History(History {
                agentpack: Snapshot {
                    id: "fixture".into(),
                    name: "Fixture pack".into(),
                    heads: vec!["revision".into()],
                },
                revisions: vec![Revision {
                    id: "revision".into(),
                    label: "At launch".into(),
                    created_at: "2026-01-01".into(),
                    manifest: Vec::new(),
                    lock: Vec::new(),
                }],
            }));
        }
        if section == Section::Packages {
            use app_core::readers::project::packages::{Catalog, CatalogItem, ServerSpec};
            self.packages.updates.take();
            self.packages.updates.receive(Ok(Vec::new()));
            self.packages.search.merge(Ok(Catalog { items: vec![CatalogItem {
                name: "Fixture command server".into(), description: Some("MCP on another machine".into()), spec: None,
                server: Some(ServerSpec { name: "fixture-command".into(), command: Some("fixture-launcher".into()), ..Default::default() }),
            }], partial: false }));
        }
        self.details = Details {
            row: Some(Project {
                name: "Agentpack".into(),
                available: true,
                key: Some("fixture-checkout".into()),
                pack: Some(app_core::readers::sessions::Pack {
                    state: "ejected".into(), preview_digest: "fixture".into(), ..Default::default()
                }),
                packages: Some(vec![app_core::readers::project::packages::Package {
                    name: "Fixture package".into(),
                    module: "github.com/fixture/app".into(),
                    commit: "123456789".into(),
                    url: "https://github.com/fixture/app".into(),
                    direct: true,
                    ..Default::default()
                }]),
                mcp: Some(vec![app_core::readers::project::packages::Server {
                    name: "Fixture server".into(),
                    url: Some("https://fixture.invalid/mcp".into()),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            vault: Vec::new(),
            git: None,
            apps: Some(Apps {
                source: "repo".into(),
                apps: vec![app_core::readers::project::apps::App {
                    name: "fixture-app".into(),
                    spec: app_core::readers::project::apps::Spec {
                        run: "bun run dev".into(),
                        prepare: vec!["bun install".into(), "bun run setup".into()],
                        ..Default::default()
                    },
                    instance: Some(app_core::readers::project::apps::Instance {
                        state: "running".into(),
                        url: Some("http://localhost:4321/".into()),
                        run_id: Some("run".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                env: vec![
                    Variable {
                        name: "RUN_MODE".into(),
                        value: Some("fixture".into()),
                        ..Default::default()
                    },
                    Variable {
                        name: "FIXTURE_TOKEN".into(),
                        secret: true,
                        ..Default::default()
                    },
                ],
            }),
        };
        self.parts = std::array::from_fn(|_| PartStatus { live: true, loading: false, ..Default::default() });
        if section == Section::Apps {
            self.apps.perf_edit_first(self.details.apps.as_ref().unwrap());
        }
    }

    fn draw_connected(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let mut dirty = false;
        kit::page(ui, "project-page", |ui| dirty |= self.draw_page(ui, store));
        dirty
    }

    /// Everything a project loads, on one page (web `sessions/project-page.tsx`).
    fn draw_page(&mut self, ui: &mut Ui, store: &Store) -> bool {
        use places::Open;
        let Some(target) = &self.target else { return false; };
        let details = &self.details;
        let row = details.row.as_ref();
        let [project_status, apps_status, vault_status, git_status, globals_status] = &self.parts;
        let folder = target.directory.trim_end_matches(['/', '\\']);
        let name = row.map(|row| &*row.name).filter(|name| !name.is_empty()).unwrap_or_else(|| folder.rsplit(['/', '\\']).next().unwrap_or(folder));
        // The gateway lists its peers, never itself.
        let peer = store.gateways.iter().find(|peer| peer.id == target.machine);
        let machine = peer.map(|peer| &*peer.name).or_else(|| store.status.as_ref().and_then(|status| status.node_name.as_deref())).filter(|name| !name.is_empty()).unwrap_or(&target.machine);
        let ready = row.is_some_and(|row| row.available && row.error.is_empty());
        let offline = store.offline() || peer.is_some_and(|peer| !peer.online);
        self.packages.offline = offline;
        self.packages.cached = !project_status.live;
        let enabled = ready && !self.busy && !offline;
        let write = enabled && project_status.live;
        let saved_write = write || self.busy && self.package_busy && ready && project_status.live && !offline;

        let chat_rows = self.chat_rows.as_deref().unwrap_or(&store.sessions);
        self.places.chats(store, chat_rows, target, row, &mut self.chat_order);
        let (mut dirty, mut open) = (false, None);
        let header = if kit::phone() { Node::column().gap(12.).margin(Edges::ZERO.t(-S[4])) } else { Node::row().gap(S[3]) };
        let header = ui.node("project-header", header.w(Size::Grow));
        ui.within(&header, &mut |ui| {
            ui.column(Node::column().w(Size::Grow), |ui| {
                kit::headline(ui, name, true);
                if project_status.error.is_none() { ui.label_fmt(format_args!("{machine} · {}", target.directory), META.grow().ellipsis()); }
                if offline { ui.label("Offline. Saved project, read only.", *BODY); }
                if project_status.error.is_some() { project_status.heading(ui, "project", &mut self.reload); }
            });
            if ready && !offline {
                ui.row(kit::FIT.gap(S[3]), |ui| {
                    if let Some(row) = row { self.snapshots.draw_pack(ui, row, self.busy); }
                    if kit::primary(ui, "new-chat-here", "New chat here", self.busy).clicked { open = Some(Open::NewChat(target.directory.clone())); }
                });
            }
        });
        project_status.loading(ui, "Refreshing project");
        if !ready && !project_status.loading && (project_status.error.is_none() || row.is_some()) {
            let reason = row.map(|row| if row.available { &*row.error } else { &*row.unavailable_reason })
                .filter(|text| !text.is_empty()).unwrap_or("Project folder unavailable.");
            ui.label(reason, BODY.grow().wrap());
            ui.row(Node::row().gap(S[6]).align(Align::Center).padding(Edges::ZERO.t(S[4])), |ui| {
                if kit::primary(ui, "another-folder", "Choose another folder", false).clicked { open = Some(Open::NewChat("".into())); }
            });
        }
        if self.busy && !self.package_busy && !self.artifacts.draw_activity(ui) { ui.label("Saving change", *META); }
        if let Some(row) = row.filter(|_| ready) {
            ledger::group(ui, "Packages", Line::Plain, |ui| {
                self.snapshots.draw_banner(ui, row, self.busy);
                self.artifacts.draw_moving_package(ui);
                dirty |= self.packages.draw(ui, row, &details.vault, write);
            });
            if self.artifacts.shown() {
                let mut all = false;
                let items = std::cell::RefCell::new(&mut self.artifacts);
                ledger::group_with(ui, "In this repo", Line::Fact, |ui| all = items.borrow_mut().draw_select(ui), |ui| dirty |= items.borrow_mut().draw(ui, true, self.busy));
                if all { self.artifacts.select_all(); dirty = true; }
            } else {
                dirty |= self.artifacts.draw(ui, true, self.busy);
            }
        }
        if globals_status.visible() || self.packages.has_globals(row) {
            ledger::group_with(ui, "Global packages", Line::Fact, |ui| globals_status.heading(ui, "Global packages", &mut self.reload), |ui| {
                globals_status.loading(ui, "Refreshing global packages");
                dirty |= self.packages.draw_globals(ui, row, write && globals_status.live);
            });
        }
        if !offline && (details.apps.is_some() || apps_status.visible()) {
            let first = if details.apps.as_ref().is_some_and(|a| !a.apps.is_empty()) { Line::Item } else { Line::Plain };
            ledger::group_with(ui, "Apps", first, |ui| apps_status.heading(ui, "Apps", &mut self.reload), |ui| {
                apps_status.loading(ui, "Refreshing apps and environment");
                if let Some(apps) = &details.apps { dirty |= self.apps.draw(ui, apps, saved_write && apps_status.live); }
            });
        }
        if !offline && (details.apps.is_some() || vault_status.visible()) {
            let first = if details.apps.as_ref().is_some_and(|a| !a.env.is_empty()) { Line::Item } else { Line::Plain };
            ledger::group_with(ui, "Environment", first, |ui| vault_status.heading(ui, "Environment", &mut self.reload), |ui| {
                vault_status.loading(ui, "Refreshing Vault");
                if let Some(apps) = &details.apps { dirty |= self.env.draw(ui, apps, &details.vault, saved_write && apps_status.live && vault_status.live, apps_status.cached && !apps_status.live); }
            });
        }
        if let Some(row) = row {
            let folders = row.checkouts.as_deref().unwrap_or_default();
            if self.places.show_folders(folders) {
                ledger::group(ui, "Folders", Line::Plain, |ui| {
                    open = self.places.draw_folders(ui, folders, target, write, &mut dirty).or(open.take());
                });
            }
        }
        if details.git.is_some() || git_status.visible() {
            ledger::group_with(ui, "Git", Line::Fact, |ui| git_status.heading(ui, "Git", &mut self.reload), |ui| {
                git_status.loading(ui, "Refreshing Git identity");
                if let Some(git) = &details.git { self.places.draw_git(ui, git, machine, write && git_status.live); }
            });
        }
        if !self.chat_order.is_empty() || !self.chats_loaded || self.chats_error.is_some() {
            ledger::group(ui, "Chats", Line::Plain, |ui| {
                if let Some(error) = &self.chats_error {
                    self.read_chats |= chat_read_error(ui, "Couldn't load chats", error, !self.chats_in_flight);
                }
                self.chats_loading.draw(ui, self.chats_error.is_none() && !self.chats_loaded && self.chat_order.is_empty(), "Loading chats");
                open = self.places.draw_chats(ui, store, chat_rows, &self.chat_order).or(open.take());
            });
        }
        if let Some(row) = row { dirty |= self.snapshots.draw(ui, Some(row), self.busy); }
        dirty |= self.packages.draw_review(ui, ready && !self.busy, self.chat_rows.as_deref(), self.chats_error.as_ref(), &mut self.read_chats);
        if std::mem::take(&mut self.packages.to_settings) { open = Some(Open::GlobalPackages); }
        dirty |= open.is_some() || self.reload || self.read_chats;
        if open.is_some() { self.open = open; }
        dirty
    }

    /// The chat or folder pressed since last asked, and the machine it is on.
    pub(super) fn take_open(&mut self) -> Option<(Box<str>, places::Open)> { self.open.take().and_then(|open| Some((self.target.as_ref()?.machine.clone(), open))) }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store) -> bool {
        if self.connected {
            self.restore(store);
            return self.draw_connected(ui, store);
        }
        let mut dirty = false;
        let title = ui.label("Project", pxui::Label::TITLE);
        ui.a11y_name(&title, "Project page");
        let find = std::str::from_utf8(&self.find[..self.find_len]).unwrap_or("");
        let field = SearchField::DEFAULT
            .name("Install package")
            .placeholder("Search packages");
        let search = ui.search_field("project-install", find, &field);
        if let Some(value) = search.changed {
            let bytes = value.as_bytes();
            let len = bytes.len().min(self.find.len());
            self.find[..len].copy_from_slice(&bytes[..len]);
            self.find_len = len;
            dirty = true;
        }
        if self.install_focus {
            ui.label("Install", pxui::Label::BODY);
        }
        for (index, row) in self.rows.iter().enumerate() {
            ui.label(row.name, pxui::Label::BODY);
            let label = if row.installed { "Remove" } else { "Install" };
            if ui
                .button(int_key(index as i64, 11), label, &pxui::Button::DEFAULT)
                .clicked
            {
                dirty = true;
            }
        }
        let sign = if self.mcp_signed_in {
            "Signed in"
        } else {
            "Sign in"
        };
        if ui
            .button("mcp-sign-in", sign, &pxui::Button::DEFAULT)
            .clicked
        {
            self.mcp_signed_in = !self.mcp_signed_in;
            dirty = true;
        }
        let app = if self.app_running {
            "Stop app"
        } else {
            "Start app"
        };
        if ui
            .button("project-app", app, &pxui::Button::DEFAULT)
            .clicked
        {
            self.app_running = !self.app_running;
            dirty = true;
        }
        dirty
    }
}

fn chat_read_error(ui: &mut Ui, label: &str, error: &Error, enabled: bool) -> bool {
    let mut retry = false;
    ui.row(Node::row().gap(S[2]).align(Align::Center), |ui| {
        ui.label(label, META.color(kit::DANGER));
        if enabled { retry = kit::word(ui, "retry-chats", "Retry").clicked; }
        if let Some(trace) = &error.trace { ui.label(&text!("Trace {trace}"), META.grow().wrap()); }
    });
    retry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::Route;
    use pxui::ui::Role;
    use pxui::{doc, testing};

    #[test]
    fn desktop_section_headings_align_with_the_first_line() {
        use app_core::readers::sessions::Checkout;
        let mut page = ProjectPage::fixture();
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
        page.perf_fixture(Section::Packages);
        page.details.apps = Some(Apps::default());
        page.details.row.as_mut().unwrap().checkouts = Some(vec![
            Checkout { directory: "/checkout".into(), branch: Some("dev".into()), ..Default::default() },
            Checkout { directory: "/next".into(), kind: "worktree".into(), ..Default::default() },
        ]);
        let mut store = Store::default();
        store.sessions.push(SessionRow { id: "chat".into(), title: "A chat".into(), directory: "/checkout".into(), ..Default::default() });
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        crate::Theme::open(false).unwrap().apply(&mut ui).unwrap();
        ui.set_a11y(true);
        for _ in 0..3 {
            ui.frame(&pxui::FrameIn::new(1264., 1100.), &mut |ui| { kit::fit(ui); page.draw(ui, &store); }).unwrap();
        }
        let centre = |role, name: &str| {
            let rect = testing::find(&ui, role, name).unwrap_or_else(|| panic!("missing {name}"));
            rect.y + rect.h / 2.
        };
        let delta = [("Packages", "Checked just now"), ("Apps", "Add app"), ("Environment", "Add variable"), ("Folders", "/checkout"), ("Chats", "A chat")]
            .map(|(heading, first)| centre(Role::Heading, heading) - centre(Role::Label, first));
        assert!(delta.iter().all(|d| d.abs() <= 1.), "{delta:?}");
    }

    #[test]
    fn project_refresh_preserves_every_section() {
        let mut page = ProjectPage::fixture();
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
        page.perf_fixture(Section::Packages);
        use app_core::readers::global_packages::{Globals, Item, Place};
        let target = page.target.clone().unwrap();
        page.details.git = Some(Default::default());
        page.packages.globals.loaded(Ok(Globals {
            packages: vec![Item { id: "global".into(), name: "other".into(), kind: "plugin".into(), spec: "owner/other".into(), scopes: [("*".into(), true)].into(), ..Default::default() }],
            owners: Vec::new(), project: Some(Place { key: "here".into(), owner: None }),
        }));
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let mut draw = |page: &mut ProjectPage| {
            ui.frame(&pxui::FrameIn::new(1264., 1400.), &mut |ui| { page.draw(ui, &Store::default()); }).unwrap();
            ["Packages", "Global packages", "Apps", "Environment", "Git", "Chats"].map(|name| testing::find(&ui, Role::Group, name))
        };
        let before = draw(&mut page);
        assert!(before.iter().all(Option::is_some));
        assert!(before[0].unwrap().y < before[2].unwrap().y);
        for part in ProjectPart::ALL { page.begin_part(&target, part); }
        assert_eq!(before, draw(&mut page));
        page.finish_part(&target, ProjectPart::Apps, Err(ErrorKind::Unreachable.into()));
        assert_eq!(before, draw(&mut page));
        page.finish_part(&target, ProjectPart::Globals, Err(ErrorKind::Unreachable.into()));
        assert_eq!(before, draw(&mut page));
        page.connect();
        page.finish_part(&target, ProjectPart::Globals, Err(ErrorKind::Unreachable.into()));
        for part in [ProjectPart::Row, ProjectPart::Apps] { page.finish_part(&target, part, Err(ErrorKind::Unreachable.into())); }
        assert!(draw(&mut page)[1].is_some());
        for section in ["project", "Apps", "Global packages"] { assert!(testing::find(&ui, Role::Button, &format!("Retry {section}")).is_some()); }
        for label in ["Couldn’t load project", "Couldn’t load"] { assert!(testing::find(&ui, Role::Label, label).is_some()); }
    }

    #[test]
    fn phone_section_errors_fit_and_a_project_write_disables_new_chat() {
        let mut page = ProjectPage::fixture();
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
        page.perf_fixture(Section::Packages);
        let target = page.target.clone().unwrap();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let draw = |ui: &mut Ui, page: &mut ProjectPage| {
            ui.frame(&pxui::FrameIn::new(390., 1500.), &mut |ui| { kit::fit(ui); page.draw(ui, &Store::default()); }).unwrap();
            testing::find(ui, Role::Group, "Environment").unwrap()
        };
        let before = draw(&mut ui, &mut page);
        page.busy = true;
        page.package_busy = true;
        for part in [ProjectPart::Apps, ProjectPart::Vault] { page.finish_part(&target, part, Err(ErrorKind::Unreachable.into())); }
        assert_eq!(before, draw(&mut ui, &mut page));
        assert!(testing::find(&ui, Role::Label, "Saving change").is_none());
        assert!(ui.a11y_nodes().iter().any(|n| n.is_role(Role::Button) && ui.a11y_name_of(n) == "New chat here" && n.states & pxui::A11yStates::ENABLED.bits() == 0));
        for section in ["Apps", "Environment"] {
            let retry = testing::find(&ui, Role::Button, &format!("Retry {section}")).unwrap();
            assert!(retry.x + retry.w <= 390. && retry.w >= 44. && retry.h >= 44., "{retry:?}");
        }
        for n in ui.a11y_nodes().iter().filter(|n| ui.a11y_name_of(n) == "Couldn’t refresh") { assert!(n.rect.h <= 22.); }
    }

    #[test]
    fn project_chats_keeps_its_section_when_the_machine_read_fails() {
        let mut page = ProjectPage::fixture();
        page.connect();
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
        let target = page.take_chats_request().unwrap();
        let ui = doc::frames(2, &mut |ui| { page.draw(ui, &Store::default()); });
        assert!(testing::find(&ui, Role::Group, "Chats").is_some());
        let mut error = Error::from(ErrorKind::Status(503));
        error.trace = Some("fixture-trace".into());
        page.replace(&target, Reply::Chats(Err(error)));
        let mut draw = |ui: &mut Ui| { page.draw(ui, &Store::default()); };
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let frame = pxui::FrameIn::new(900.0, 900.0);
        ui.frame(&frame, &mut draw).unwrap();
        let retry = testing::find(&ui, Role::Button, "Retry").unwrap();
        assert!(testing::find(&ui, Role::Label, "Trace fixture-trace").is_some());
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            let events = [pxui::Event::pointer(kind, 0, (retry.x + retry.w / 2.0).into(), (retry.y + retry.h / 2.0).into())];
            ui.frame(&pxui::FrameIn::new(900.0, 900.0).events(&events), &mut draw).unwrap();
        }
        assert_eq!(page.take_chats_request().unwrap().machine, target.machine);
    }

    #[test]
    fn older_peer_project_keeps_package_and_environment_views_when_optional_routes_are_missing() {
        let mut page = ProjectPage::fixture();
        page.connect();
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
        let target = page.target.clone().unwrap();
        page.finish_part(&target, ProjectPart::Vault, Err(ErrorKind::NeedsUpdate.into()));
        page.finish_part(&target, ProjectPart::Apps, Ok(ProjectData::Apps(Apps::default())));
        let ui = doc::frames(1, &mut |ui| { page.draw(ui, &Store::default()); });
        assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
        assert!(testing::find(&ui, Role::Label, "No apps").is_some());
        assert!(testing::find(&ui, Role::Label, "Refreshing project").is_some());
    }

    #[test]
    fn saved_project_draws_on_the_first_frame_and_keeps_failed_sections() {
        use app_core::readers::project::apps::App;
        let route = crate::parse("/sessions/project/desk/%2Fcheckout").unwrap();
        let mut page = ProjectPage::fixture();
        page.connect();
        page.sync(&route);
        let target = page.target.clone().unwrap();
        let mut store = Store::default();
        for data in [
            ProjectData::Row(Some(Project { name: "Saved project".into(), available: true, ..Default::default() })),
            ProjectData::Apps(Apps { apps: vec![App { name: "saved-app".into(), ..Default::default() }], ..Default::default() }),
        ] { store.views.remember(View::Project(target.clone(), data)); }
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let frame = pxui::FrameIn::new(900.0, 900.0);
        ui.frame(&frame, &mut |ui| { page.draw(ui, &store); }).unwrap();
        assert!(testing::find(&ui, Role::Heading, "Saved project").is_some());
        assert!(testing::find(&ui, Role::Label, "saved-app").is_some());
        page.finish_part(&target, ProjectPart::Apps, Err(ErrorKind::Unreachable.into()));
        page.finish_part(&target, ProjectPart::Row, Ok(ProjectData::Row(Some(Project { name: "Live project".into(), available: true, ..Default::default() }))));
        ui.frame(&frame, &mut |ui| { page.draw(ui, &store); }).unwrap();
        assert!(testing::find(&ui, Role::Heading, "Live project").is_some());
        assert!(testing::find(&ui, Role::Label, "saved-app").is_some());
        assert!(testing::find(&ui, Role::Button, "Retry Apps").is_some());
        assert!(testing::find(&ui, Role::Label, "Couldn’t refresh").is_some());
        assert!(testing::find(&ui, Role::Label, "Refreshing Git identity").is_some());
    }

    #[test]
    fn project_package_deep_link_focuses_and_searches_once() {
        let mut page = ProjectPage::fixture();
        page.perf_fixture(Section::Packages);
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout?install=1&find=deploy").unwrap());
        let target = page.target.clone().unwrap();
        assert!(page.take_action().is_none());
        page.finish_part(&target, ProjectPart::Row, Ok(ProjectData::Row(Some(Project { name: "Fixture".into(), available: true, ..Default::default() }))));
        page.finish_part(&target, ProjectPart::Apps, Ok(ProjectData::Apps(Apps::default())));
        let ui = doc::frames(2, &mut |ui| { page.draw(ui, &Store::default()); });
        assert!(ui.a11y_nodes().iter().any(|node| {
            node.is_role(Role::TextField)
                && node.states & pxui::A11yStates::FOCUSED.bits() != 0
                && ui.a11y_value_of(node) == Some("deploy")
        }));
        use app_core::readers::global_packages::Action as Ask;
        assert!(matches!(page.take_beside(), Some((target, Action::Globals(Ask::Own))) if &*target.directory == "/checkout"));
        assert!(matches!(page.take_beside(), Some((_, Action::Globals(Ask::Catalog)))));
        assert!(matches!(page.take_beside(), Some((_, Action::Globals(Ask::Mesh)))));
        assert!(matches!(page.take_beside(), Some((_, Action::Package(PackageAction::Latest(false))))));
        page.begin_part(&target, ProjectPart::Row);
        assert!(page.take_beside().is_none(), "the catalogs and latest pins are read once");
    }

    #[test]
    fn install_focus_and_mcp_sign_in_states() {
        let mut page = ProjectPage::fixture();
        page.sync(&Route::Project {
            machine: Box::from("fixture-desk"),
            folder: Box::from("agentpack"),
            install: true,
            find: None,
        });
        let mut build = |ui: &mut pxui::Ui| {
            let _ = page.draw(ui, &Store::default());
        };
        let ui = doc::frames(1, &mut build);
        assert!(testing::find(&ui, Role::Label, "Project page").is_some());
        assert!(testing::find(&ui, Role::Label, "Install").is_some());
        assert!(testing::find(&ui, Role::Button, "Sign in").is_some());
    }
}
