use app_core::readers::{
    project::packages::{Catalog, PackageAction, Server, ServerSpec},
    sessions::Project,
    system_panes::{Connection, McpLogin, McpLoginState},
};
use pxui::{Button, Dialog, DialogButton, Label, SearchField, TextField, Ui, ui::Node};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Packages {
    find: String,
    focus_search: bool,
    server_name: String,
    server_url: String,
    catalog: Option<Catalog>,
    intent: Option<Intent>,
    remove: Option<Removal>,
    login: Option<(Server, McpLogin, Instant)>,
    login_failed: bool,
}

#[derive(Clone, Copy)]
enum Removal {
    Package(usize),
    Server(usize),
}

#[derive(Clone, Copy)]
enum Intent {
    Search,
    Source,
    Catalog(usize),
    AddServer,
    Enable(usize),
    SignIn(usize),
    UseLogin(usize, usize),
    Remove(Removal),
}

impl Packages {
    pub fn begin_login(&mut self, server: Server, login: McpLogin) {
        self.login_failed = false;
        self.login = Some((server, login, Instant::now() + Duration::from_secs(1)));
    }

    pub fn finish_login(&mut self, status: McpLoginState) {
        if status != McpLoginState::Pending { self.login = None; }
        self.login_failed = status == McpLoginState::Failed;
    }

    pub fn failed(&mut self) {
        if self.login.take().is_some() { self.login_failed = true; }
    }

    pub fn seed(&mut self, text: &str, focus: bool) {
        self.find.clear();
        self.find.push_str(text);
        self.focus_search = focus;
        self.catalog = None;
        self.intent = (!text.trim().is_empty()).then_some(Intent::Search);
    }

    pub fn replace(&mut self, catalog: Catalog) {
        self.catalog = Some(catalog);
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        row: &Project,
        vault: &[Connection],
        enabled: bool,
    ) -> bool {
        let write = enabled && row.available;
        let mut redraw = false;
        ui.label("Packages", Label::TITLE);
        let search = ui.search_field(
            "catalog-search",
            &self.find,
            &SearchField::DEFAULT.name("Search packages"),
        );
        let handle = search.response.handle;
        if let Some(value) = search.changed {
            self.find.clear();
            self.find.push_str(value);
        }
        if std::mem::take(&mut self.focus_search) {
            ui.focus_box(&handle);
        }
        ui.row(Node::row().gap(8.0), |ui| {
            if ui
                .button(
                    "find-packages",
                    "Search",
                    &Button::DEFAULT.disabled(!enabled),
                )
                .clicked
            {
                self.intent = Some(Intent::Search);
            }
            if ui
                .button(
                    "install-source",
                    "Install source",
                    &Button::DEFAULT.disabled(!write || self.find.trim().is_empty()),
                )
                .clicked
            {
                self.intent = Some(Intent::Source);
            }
        });
        if let Some(catalog) = &self.catalog {
            if catalog.items.is_empty() {
                ui.label("No matching packages", Label::BODY);
            }
            for (i, item) in catalog.items.iter().take(7).enumerate() {
                ui.id(i as u64, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(&item.name, Label::BODY);
                        if let Some(description) = &item.description {
                            ui.label(description, Label::CAPTION);
                        }
                        if ui
                            .button(
                                "install-catalog",
                                "Install",
                                &Button::DEFAULT.disabled(
                                    !write || item.spec.is_none() && item.server.is_none(),
                                ),
                            )
                            .clicked
                        {
                            self.intent = Some(Intent::Catalog(i));
                        }
                    });
                });
            }
        }
        for (i, pack) in row
            .packages
            .as_deref()
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            ui.id(i as u64, |ui| {
                ui.row(Node::row().gap(8.0), |ui| {
                    ui.label(
                        if pack.name.is_empty() {
                            &pack.module
                        } else {
                            &pack.name
                        },
                        Label::BODY,
                    );
                    ui.label(&pack.module, Label::CAPTION);
                    if !pack.commit.is_empty() {
                        ui.label(pack.commit.get(..7).unwrap_or(&pack.commit), Label::MONO);
                    }
                    if pack.direct
                        && write
                        && ui
                            .button("remove-package", "Remove", &Button::DEFAULT)
                            .clicked
                    {
                        self.remove = Some(Removal::Package(i));
                        redraw = true;
                    }
                });
            });
        }
        ui.label("MCP servers", Label::TITLE);
        if let Some((server, _, next)) = &self.login {
            let delay = next.saturating_duration_since(Instant::now());
            if !delay.is_zero() { ui.repaint_after(delay.as_secs_f64()); }
            ui.label_fmt(format_args!("Finish signing in to {} in your browser", server.name), Label::BODY);
            if ui.button("cancel-project-login", "Cancel sign-in", &Button::DEFAULT.disabled(!enabled)).clicked {
                self.login = None;
                redraw = true;
            }
        }
        if self.login_failed { ui.label("Sign-in didn’t complete. Try again.", Label::BODY); }
        for (i, server) in row.mcp.as_deref().unwrap_or_default().iter().enumerate() {
            ui.id(i as u64, |ui| {
                ui.row(Node::row().gap(8.0), |ui| {
                    ui.label(&server.name, Label::BODY);
                    if !server.status.is_empty() {
                        ui.label(&server.status, Label::CAPTION);
                    }
                    if write {
                        if ui
                            .button(
                                "switch-mcp",
                                if server.disabled { "Enable" } else { "Disable" },
                                &Button::DEFAULT,
                            )
                            .clicked
                        {
                            self.intent = Some(Intent::Enable(i));
                        }
                        if server.source.as_ref() != "plugin"
                            && ui
                                .button("remove-mcp", "Remove server", &Button::DEFAULT)
                                .clicked
                        {
                            self.remove = Some(Removal::Server(i));
                            redraw = true;
                        }
                    }
                });
                if let Some(url) = &server.url {
                    let login = vault.iter().find(|row| {
                        row.server.as_ref() == Some(url) && server.login.as_ref() == Some(&row.id)
                    });
                    if let Some(login) = login {
                        ui.label(&login.label, Label::CAPTION);
                    }
                    if write && self.login.is_none()
                        && ui
                            .button("connect-mcp", "Sign in", &Button::DEFAULT)
                            .clicked
                    {
                        self.intent = Some(Intent::SignIn(i));
                    }
                    if write {
                        for (j, login) in vault
                            .iter()
                            .enumerate()
                            .filter(|(_, row)| row.server.as_ref() == Some(url))
                        {
                            ui.id(j as u64, |ui| {
                                if ui
                                    .button("use-mcp-login", &login.label, &Button::DEFAULT)
                                    .clicked
                                {
                                    self.intent = Some(Intent::UseLogin(i, j));
                                }
                            });
                        }
                    }
                }
            });
        }
        if write {
            field(ui, "mcp-name", "Server name", &mut self.server_name);
            field(ui, "mcp-url", "Server URL", &mut self.server_url);
            if ui
                .button(
                    "add-mcp",
                    "Add server",
                    &Button::DEFAULT.disabled(
                        self.server_name.trim().is_empty() || self.server_url.trim().is_empty(),
                    ),
                )
                .clicked
            {
                self.intent = Some(Intent::AddServer);
            }
        }
        if let Some(remove) = self.remove {
            let buttons = [
                DialogButton::new("Cancel").cancel(),
                DialogButton::new("Remove").danger(),
            ];
            let result = ui.dialog(
                "remove-project-package",
                "Remove from this project?",
                &buttons,
                &Dialog::DEFAULT,
                &mut |_: &mut Ui| {},
            );
            if let Some(chosen) = result.chosen {
                self.remove = None;
                if chosen == 1 && write {
                    self.intent = Some(Intent::Remove(remove));
                }
                redraw = true;
            }
        }
        redraw || self.intent.is_some()
    }

    pub fn take(&mut self, row: &Project, vault: &[Connection]) -> Option<PackageAction> {
        let Some(intent) = self.intent.take() else {
            let (server, login, next) = self.login.as_mut().filter(|_| row.available)?;
            let now = Instant::now();
            if *next > now { return None; }
            *next = now + Duration::from_secs(1);
            return Some(PackageAction::CheckLogin(server.clone(), login.login.clone()));
        };
        if matches!(intent, Intent::Search) {
            return Some(PackageAction::Search(self.find.trim().into()));
        }
        if !row.available {
            return None;
        }
        let server = |i| row.mcp.as_ref()?.get(i);
        Some(match intent {
            Intent::Search => unreachable!(),
            Intent::Source => PackageAction::Install(self.find.trim().into()),
            Intent::Catalog(i) => {
                let item = self.catalog.as_ref()?.items.get(i)?;
                if let Some(server) = &item.server {
                    PackageAction::InstallServer(server.clone())
                } else {
                    PackageAction::Install(item.spec.clone()?)
                }
            }
            Intent::AddServer => {
                let url = self.server_url.trim();
                let transport = if url.trim_end_matches('/').ends_with("/sse") {
                    "sse"
                } else {
                    "http"
                };
                PackageAction::InstallServer(ServerSpec {
                    name: self.server_name.trim().into(),
                    url: Some(url.into()),
                    transport: Some(transport.into()),
                    ..Default::default()
                })
            }
            Intent::Enable(i) => {
                let server = server(i)?;
                PackageAction::EnableServer(server.name.clone(), server.disabled)
            }
            Intent::SignIn(i) => PackageAction::Connect(server(i)?.clone()),
            Intent::UseLogin(i, j) => {
                PackageAction::Bind(server(i)?.clone(), vault.get(j)?.id.clone())
            }
            Intent::Remove(Removal::Package(i)) => {
                PackageAction::Remove(row.packages.as_ref()?.get(i)?.module.clone())
            }
            Intent::Remove(Removal::Server(i)) => {
                PackageAction::RemoveServer(server(i)?.name.clone())
            }
        })
    }
}

fn field(ui: &mut Ui, id: &'static str, label: &'static str, text: &mut String) {
    if let Some(value) = ui
        .text_field(id, text, &TextField::DEFAULT.name(label))
        .changed
    {
        text.clear();
        text.push_str(value);
    }
}

#[test]
fn project_packages_tracks_browser_sign_in_for_the_selected_server() {
    use pxui::{Role, doc, testing};
    let server = Server { name: "Fixture MCP".into(), url: Some("https://fixture.invalid/mcp".into()), ..Default::default() };
    let row = Project { available: true, mcp: Some(vec![server.clone()]), ..Default::default() };
    let mut packages = Packages::default();
    packages.begin_login(server, McpLogin { login: "login-1".into(), authorize_url: "https://fixture.invalid/authorize".into() });
    let ui = doc::frames(2, &mut |ui| { packages.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Button, "Cancel sign-in").is_some());
    packages.login.as_mut().unwrap().2 = Instant::now();
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::CheckLogin(server, id)) if server.name.as_ref() == "Fixture MCP" && id.as_ref() == "login-1"));
    packages.finish_login(McpLoginState::Connected);
    assert!(packages.take(&row, &[]).is_none());
}

#[test]
fn project_packages_frame_gates_removal_and_mcp_when_offline() {
    use app_core::readers::project::packages::{Package, Server};
    use pxui::{Role, doc, testing};
    let mut surface = Packages::default();
    let mut row = Project {
        available: true,
        packages: Some(vec![Package {
            name: "Fixture".into(),
            module: "fixture/x".into(),
            direct: true,
            ..Default::default()
        }]),
        mcp: Some(vec![Server {
            name: "MCP".into(),
            disabled: true,
            ..Default::default()
        }]),
        ..Default::default()
    };
    let ui = doc::frames(2, &mut |ui| {
        surface.draw(ui, &row, &[], true);
    });
    assert!(testing::find(&ui, Role::Button, "Remove").is_some());
    assert!(testing::find(&ui, Role::Button, "Enable").is_some());
    row.available = false;
    let ui = doc::frames(2, &mut |ui| {
        surface.draw(ui, &row, &[], true);
    });
    assert!(testing::find(&ui, Role::Label, "Fixture").is_some());
    assert!(testing::find(&ui, Role::Button, "Remove").is_none());
}
