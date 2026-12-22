mod apps;
mod artifacts;
mod env;
mod packages;
mod snapshots;

use app_core::client::{Error, ErrorKind};
use app_core::readers::project::apps::{AppAction, AppReply};
use app_core::readers::project::artifacts::{ArtifactAction, ArtifactReply};
use app_core::readers::project::packages::{PackageAction, PackageReply};
use app_core::readers::project::snapshots::{SnapshotAction, SnapshotReply};
use app_core::readers::{
    project::{Apps, EnvChange, Target, Variable},
    sessions::Project,
    system_panes::Connection,
};
use crate::kit::{self, BODY, CTL, HERO, META, S};
use crate::system::ledger::{self, Line};
use pxui::geom::Edges;
use pxui::ui::{Align, Node, Size, int_key};
use pxui::Role;

/// The row under a section's lines that adds one.
fn adder(ui: &mut Ui, gap: f32, f: impl FnMut(&mut Ui)) {
    let node = Node::row().w(Size::Grow).min_h(*kit::ROW_LIST).gap(gap);
    ui.row(if ledger::wide(ui) { node.padding(Edges::ZERO.t(1.0)) } else { node.align(Align::Center) }, f);
}

/// A line's rarer word: seen while the pointer is on the line or the word holds the keyboard.
fn rare(ui: &mut Ui, key: &'static str, text: &str, name: &str, hot: bool) -> bool {
    let seen = hot || ui.box_of_key(key).is_some_and(|word| ui.focused(&word));
    let style = kit::SMALL.weight(500).color(kit::TEXT2);
    let w = ui.text_service().width(text, style, None).unwrap_or(0.0).ceil();
    kit::press(ui, key, name, kit::FIT.min_w(w).h_px(*CTL).align(Align::Center), &pxui::Pressable::DEFAULT.look(&kit::WASH), |ui, _| if seen { ui.label(text, style); }).clicked
}

/// A line of the page (web `project-row.tsx`): its state in the margin, the name over where it is from, then its controls. A narrow
/// page puts the state last.
fn line(ui: &mut Ui, name: &str, meta: &str, dim: bool, mut state: impl FnMut(&mut Ui), mut controls: impl FnMut(&mut Ui, bool)) {
    let wide = ledger::wide(ui);
    let node = Node::row().w(Size::Grow).gap(S[3]).flags(pxui::ui::Flags::CLICKABLE);
    // A wide line sets its words on the baseline of its 28 px controls.
    let node = if wide { node.pad_y(S[1] + S[2]) } else { node.min_h(*kit::ROW_LIST).pad_y(S[1]).align(Align::Center) };
    let row = ui.node("line", node);
    let hot = kit::phone() || ui.hovered(&row, true);
    ui.within(&row, &mut |ui| {
        if wide { ui.row(Node::row().w_px(96.0).min_h(*CTL).padding(Edges::ZERO.t(3.0)).align(Align::Start), |ui| state(ui)); }
        ui.column(if wide { Node::column().w_px(ledger::SUBJECT).shrink(1.0).padding(Edges::ZERO.t(3.85)) } else { Node::column().w(Size::Grow) }, |ui| {
            ui.label(name, if dim { BODY.color(kit::TEXT2) } else { *BODY }.grow().ellipsis());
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
    App(AppAction),
    OpenApp(Box<str>),
}

pub enum Reply {
    Details(Details, bool),
    Snapshot(SnapshotReply),
    Artifact(ArtifactReply),
    Package(PackageReply),
    App(AppReply),
}

pub struct Details {
    pub row: Option<Project>,
    pub apps: Result<Apps, Error>,
    pub vault: Vec<Connection>,
    pub vault_needs_update: bool,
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
    details: Option<Details>,
    read_failure: Option<ErrorKind>,
    env: env::Env,
    new_chat: bool,
    snapshots: snapshots::Snapshots,
    artifacts: artifacts::LocalItems,
    packages: packages::Packages,
    apps: apps::AppPane,
    busy: bool,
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
            details: None,
            read_failure: None,
            env: env::Env::default(),
            new_chat: false,
            snapshots: snapshots::Snapshots::default(),
            artifacts: artifacts::LocalItems::default(),
            packages: packages::Packages::default(),
            apps: apps::AppPane::default(),
            busy: false,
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
                self.details = None;
                self.read_failure = None;
                self.env = env::Env::default();
                self.new_chat = false;
                self.snapshots = snapshots::Snapshots::default();
                self.artifacts = artifacts::LocalItems::default();
                self.packages = packages::Packages::default();
                self.apps = apps::AppPane::default();
                self.busy = false;
                self.target = Some(Target {
                    machine: machine.clone(),
                    directory: folder.clone(),
                });
            }
            self.find_len = 0;
            self.install_focus = *install;
            if *install || find.is_some() {
                self.packages.seed(find.as_deref().unwrap_or(""), *install);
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
        self.artifacts = artifacts::LocalItems::default();
        self.snapshots = snapshots::Snapshots::default();
        self.details = None;
        self.read_failure = None;
        self.env = env::Env::default();
        self.busy = false;
    }

    pub fn replace(&mut self, target: &Target, reply: Reply) {
        if self.target.as_ref() == Some(target) {
            match reply {
                Reply::Details(details, saved) => {
                    self.read_failure = None;
                    self.details = Some(details);
                    if saved {
                        self.env.saved();
                    }
                }
                Reply::Snapshot(reply) => self.snapshots.replace(reply),
                Reply::Artifact(reply) => self.artifacts.replace(reply),
                Reply::Package(PackageReply::Catalog(catalog)) => self.packages.replace(catalog),
                Reply::Package(PackageReply::Project(row)) => {
                    if let Some(details) = &mut self.details {
                        details.row = row;
                    }
                }
                Reply::Package(PackageReply::ServerDefinition(spec)) => self.packages.install_definition(spec),
                Reply::Package(PackageReply::Draft(reply)) => {
                    if let Some(details) = &mut self.details {
                        self.packages.install_drafts(reply, &mut details.row);
                    }
                }
                Reply::Package(PackageReply::ServerEdited(row)) => {
                    self.packages.finish_edit();
                    if let Some(details) = &mut self.details { details.row = row; }
                }
                Reply::Package(PackageReply::Login(server, login)) => self.packages.begin_login(server, login),
                Reply::Package(PackageReply::LoginChecked(state)) => self.packages.finish_login(state),
                Reply::Package(PackageReply::LoginBound(row, vault)) => {
                    self.packages.finish_login(app_core::readers::system_panes::McpLoginState::Connected);
                    if let Some(details) = &mut self.details {
                        details.row = row;
                        details.vault = vault;
                        details.vault_needs_update = false;
                    }
                }
                Reply::App(reply) => {
                    if let Some(apps) = self.apps.reply(reply) {
                        if let Some(details) = &mut self.details {
                            details.apps = Ok(apps);
                        }
                    }
                }
            }
            self.busy = false;
        }
    }

    pub fn failed(&mut self, target: &Target, kind: ErrorKind) {
        if self.target.as_ref() == Some(target) {
            if self.details.is_none() { self.read_failure = Some(kind.clone()); }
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
        let details = self.details.as_ref()?;
        let target = self.target.as_ref()?;
        let ready = details.row.as_ref().filter(|row| row.available);
        let env = ready.zip(details.apps.as_ref().ok()).and_then(|(_, apps)| self.env.take(apps, &details.vault)).map(Action::Env);
        let action = env
            .or_else(|| self.packages.take(details.row.as_ref()?, &details.vault).map(Action::Package))
            .or_else(|| Some(match self.apps.take(details.apps.as_ref().ok()?, &target.directory)? {
                apps::AppCommand::Server(action) => Action::App(action),
                apps::AppCommand::Open(url) => Action::OpenApp(url),
            }))
            .or_else(|| self.artifacts.take().map(Action::Artifact))
            .or_else(|| self.snapshots.take().map(Action::Snapshot))?;
        self.busy = true;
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
            self.packages.replace(Catalog { items: vec![CatalogItem {
                name: "Fixture command server".into(), description: Some("MCP on another machine".into()), spec: None,
                server: Some(ServerSpec { name: "fixture-command".into(), command: Some("fixture-launcher".into()), ..Default::default() }),
            }], partial: false });
        }
        self.details = Some(Details {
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
            vault_needs_update: false,
            apps: Ok(Apps {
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
        });
        if section == Section::Apps {
            self.apps.perf_edit_first(self.details.as_ref().unwrap().apps.as_ref().unwrap());
        }
    }

    fn draw_connected(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        kit::page(ui, "project-page", |ui| dirty |= self.draw_page(ui));
        dirty
    }

    /// Everything a project loads, on one page (web `sessions/project-page.tsx`).
    fn draw_page(&mut self, ui: &mut Ui) -> bool {
        let Some(target) = &self.target else { return false; };
        let row = self.details.as_ref().and_then(|details| details.row.as_ref());
        let folder = target.directory.trim_end_matches(['/', '\\']);
        let name = row.map(|row| &*row.name).filter(|name| !name.is_empty()).unwrap_or_else(|| folder.rsplit(['/', '\\']).next().unwrap_or(folder));
        let ready = row.is_some_and(|row| row.available && row.error.is_empty());
        let (mut dirty, mut chat) = (false, false);
        ui.column(Node::column().w(Size::Grow).gap(S[2]).padding(Edges::ZERO.b(11.0)), |ui| {
            ui.label(name, HERO.role(Role::Heading));
            ui.label_fmt(format_args!("{} · {}", target.machine, target.directory), META.grow().wrap());
            if let Some(row) = row { self.snapshots.draw_pack(ui, row, self.busy); }
            if ready {
                ui.row(kit::FIT.padding(Edges::ZERO.t(S[2])), |ui| chat = kit::press(ui, "new-chat-here", "New chat here", kit::FIT.h_px(*CTL).pad_x(S[4]).align(Align::Center),
                    &pxui::Pressable::DEFAULT.look(&kit::PRIMARY), |ui, _| { ui.label("New chat here", BODY.weight(650).color(kit::BG)); }).clicked);
            }
        });
        if chat { self.new_chat = true; }
        let Some(details) = &self.details else {
            let label = self.read_failure.as_ref().map_or("Loading project", |kind| kind.unavailable_label().unwrap_or("Couldn't load project"));
            ui.label(label, BODY.grow().wrap());
            return chat;
        };
        let Some(row) = &details.row else {
            ui.label("Project folder unavailable.", *BODY);
            return chat;
        };
        if !row.available { ui.label("Offline", *META); }
        if self.busy && !self.artifacts.draw_activity(ui) { ui.label("Saving change", *META); }
        if details.vault_needs_update { ui.label("Vault · Needs update", *META); }
        let enabled = row.available && !self.busy;
        match &details.apps {
            Ok(apps) => {
                ledger::group(ui, "Apps", Line::Item, |ui| dirty |= self.apps.draw(ui, apps, enabled));
                ledger::group(ui, "Environment", Line::Item, |ui| dirty |= self.env.draw(ui, apps, &details.vault, enabled));
            }
            Err(error) => {
                let text = if error.kind == ErrorKind::NeedsUpdate { "Needs update" } else { "Couldn't load project configuration" };
                ledger::group(ui, "Apps", Line::Fact, |ui| { ui.label(text, *META); });
            }
        }
        ledger::group(ui, "Packages", Line::Item, |ui| {
            self.artifacts.draw_moving_package(ui);
            dirty |= self.packages.draw(ui, row, &details.vault, !self.busy);
        });
        if self.artifacts.shown() {
            let mut all = false;
            let items = std::cell::RefCell::new(&mut self.artifacts);
            ledger::group_with(ui, "In this repo", Line::Item, |ui| all = items.borrow_mut().draw_select(ui), |ui| dirty |= items.borrow_mut().draw(ui, row.available, self.busy));
            if all { self.artifacts.select_all(); dirty = true; }
        } else {
            dirty |= self.artifacts.draw(ui, row.available, self.busy);
        }
        dirty |= self.snapshots.draw(ui, Some(row), self.busy);
        dirty | chat
    }

    /// Whether "New chat here" was pressed since last asked.
    pub fn take_new_chat(&mut self) -> Option<Target> {
        std::mem::take(&mut self.new_chat).then(|| self.target.clone()).flatten()
    }

    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        if self.connected {
            return self.draw_connected(ui);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::Route;
    use pxui::ui::Role;
    use pxui::{doc, testing};

    #[test]
    fn older_peer_project_keeps_package_and_environment_views_when_optional_routes_are_missing() {
        let mut page = ProjectPage::fixture();
        page.connect();
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout").unwrap());
        let target = page.target.clone().unwrap();
        page.failed(&target, ErrorKind::NeedsUpdate);
        let ui = doc::frames(2, &mut |ui| { page.draw(ui); });
        assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
        page.replace(&target, Reply::Details(Details {
            row: Some(Project { name: "Fixture".into(), available: true, ..Default::default() }),
            vault: Vec::new(), vault_needs_update: true, apps: Ok(Apps::default()),
        }, false));
        let ui = doc::frames(2, &mut |ui| { page.draw(ui); });
        assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
        assert!(testing::find(&ui, Role::Button, "Retry").is_none());
        let ui = doc::frames(2, &mut |ui| { page.draw(ui); });
        assert!(testing::find(&ui, Role::Label, "No apps").is_some());
    }

    #[test]
    fn project_package_deep_link_focuses_and_searches_once() {
        let mut page = ProjectPage::fixture();
        page.perf_fixture(Section::Packages);
        page.sync(&crate::parse("/sessions/project/desk/%2Fcheckout?install=1&find=deploy").unwrap());
        let target = page.target.clone().unwrap();
        assert!(page.take_action().is_none());
        page.replace(&target, Reply::Details(Details {
            row: Some(Project { name: "Fixture".into(), available: true, ..Default::default() }),
            vault: Vec::new(), vault_needs_update: false, apps: Ok(Apps::default()),
        }, false));
        let ui = doc::frames(2, &mut |ui| { page.draw(ui); });
        assert!(ui.a11y_nodes().iter().any(|node| {
            node.is_role(Role::TextField)
                && node.states & pxui::A11yStates::FOCUSED.bits() != 0
                && ui.a11y_value_of(node) == Some("deploy")
        }));
        assert!(matches!(page.take_action(), Some((target, Action::Package(PackageAction::Search(query))))
            if target.directory.as_ref() == "/checkout" && query.as_ref() == "deploy"));
        page.replace(&target, Reply::Package(PackageReply::Catalog(Default::default())));
        assert!(page.take_action().is_none());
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
            let _ = page.draw(ui);
        };
        let ui = doc::frames(1, &mut build);
        assert!(testing::find(&ui, Role::Label, "Project page").is_some());
        assert!(testing::find(&ui, Role::Label, "Install").is_some());
        assert!(testing::find(&ui, Role::Button, "Sign in").is_some());
    }
}
