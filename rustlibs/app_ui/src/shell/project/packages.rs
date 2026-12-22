use app_core::readers::{
    project::drafts::{self, Draft, Review},
    project::packages::{Catalog, CatalogItem, PackageAction, Server, ServerSpec},
    sessions::Project,
    system_panes::{Connection, McpLogin, McpLoginState},
};
use pxui::{Button, Dialog, DialogButton, Label, Overlay, SearchField, Segmented, TextField, Ui, ui::{Node, Segment}};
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
    editor: Option<ServerEditor>,
    drafts: Option<Vec<Draft>>,
    draft_review: Option<Review>,
    draft_changed: bool,
    draft_notice: &'static str,
    package_detail: Option<Box<str>>,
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
    Revisions(usize),
    AddServer,
    Enable(usize),
    SignIn(usize),
    UseLogin(usize, usize),
    Remove(Removal),
    EditServer(usize),
    ReadServer,
    SaveServer,
    ListDrafts,
    SaveDraft(usize),
    ReviewDraft(usize),
    ApplyDraft,
    DiscardDraft(usize),
}

struct ServerEditor {
    previous: Box<str>,
    name: String,
    url: Option<String>,
    sse: bool,
    command: String,
    args: String,
    cwd: String,
    loaded: bool,
    failed: bool,
    invalid_args: bool,
}

impl ServerEditor {
    fn new(server: &Server) -> Self {
        Self {
            previous: server.name.clone(), name: server.name.to_string(),
            url: server.url.as_deref().map(str::to_owned), sse: server.transport.as_deref() == Some("sse"),
            command: String::new(), args: String::new(), cwd: String::new(),
            loaded: server.url.is_some(), failed: false, invalid_args: false,
        }
    }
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
        if let Some(editor) = &mut self.editor { editor.failed = true; }
    }

    pub fn install_definition(&mut self, spec: ServerSpec) {
        if let Some(editor) = self.editor.as_mut().filter(|editor| editor.previous == spec.name && editor.url.is_none()) {
            editor.args = spec.args_json();
            editor.command = spec.command.unwrap_or_default().into_string();
            editor.cwd = spec.cwd.unwrap_or_default().into_string();
            editor.loaded = true;
            editor.failed = false;
        }
    }

    pub fn finish_edit(&mut self) { self.editor = None; }

    pub fn install_drafts(&mut self, reply: drafts::Reply, project: &mut Option<Project>) {
        match reply {
            drafts::Reply::List(rows) => { self.drafts = Some(rows); self.draft_notice = ""; }
            drafts::Reply::Review(review) => {
                self.draft_review = Some(review);
                self.draft_changed = false;
            }
            drafts::Reply::ReviewChanged(review) => {
                self.draft_review = Some(review);
                self.draft_changed = true;
            }
            drafts::Reply::Applied { id, cleanup, project: refreshed } => {
                if cleanup.is_none() {
                    if let Some(rows) = &mut self.drafts { rows.retain(|row| row.id != id); }
                    self.draft_notice = "Installed";
                } else {
                    self.draft_notice = "Installed. Discard the reviewed draft to remove it from this list.";
                }
                if let Ok(refreshed) = refreshed { *project = refreshed; }
            }
        }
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
        let write = enabled && row.available && row.error.is_empty();
        let mut redraw = false;
        ui.label("Packages", Label::TITLE);
        if !row.error.is_empty() {
            ui.label(&row.error, Label::CAPTION);
        }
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
        let valid_source = source_path(&self.find).is_some();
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
                    &Button::DEFAULT.disabled(!write || !valid_source),
                )
                .clicked
            {
                self.intent = Some(Intent::Source);
            }
        });
        if let Some(catalog) = &self.catalog {
            if catalog.partial { ui.label("Some catalog sources are unavailable", Label::CAPTION); }
            if catalog.items.is_empty() {
                ui.label("No matching packages", Label::BODY);
            }
            for (i, item) in catalog.items.iter().take(7).enumerate() {
                let installed = already_installed(row, item);
                ui.id(i as u64, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(&item.name, Label::BODY);
                        if let Some(description) = &item.description {
                            ui.label(description, Label::CAPTION);
                        }
                        if ui
                            .button(
                                "install-catalog",
                                if installed { "Already installed" } else { "Install" },
                                &Button::DEFAULT.disabled(
                                    !write || installed || item.spec.is_none() && item.server.is_none(),
                                ),
                            )
                            .clicked
                        {
                            self.intent = Some(Intent::Catalog(i));
                        }
                        if item.spec.as_deref().is_some_and(drafts::exact_package_pin)
                            && ui.button("save-install-draft", "Save draft", &Button::DEFAULT.disabled(!write || installed)).clicked {
                            self.intent = Some(Intent::SaveDraft(i));
                        }
                    });
                });
            }
        }
        if ui.button("open-install-drafts", "Pending installs", &Button::DEFAULT.disabled(!enabled)).clicked {
            self.intent = Some(Intent::ListDrafts);
        }
        if !self.draft_notice.is_empty() { ui.label(self.draft_notice, Label::CAPTION); }
        if let Some(rows) = &self.drafts {
            if rows.is_empty() { ui.label("No pending installs", Label::CAPTION); }
            for (index, row) in rows.iter().enumerate() {
                ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(&row.item, Label::BODY);
                        ui.label(&row.reason, Label::CAPTION);
                        if ui.button("review-draft", "Review", &Button::DEFAULT.disabled(!enabled)).clicked {
                            self.intent = Some(Intent::ReviewDraft(index));
                        }
                        if ui.button("discard-draft", "Discard", &Button::DEFAULT.disabled(!enabled)).clicked {
                            self.intent = Some(Intent::DiscardDraft(index));
                        }
                    });
                });
            }
        }
        if let Some(review) = &self.draft_review {
            let mut cancel = false;
            let overlay = ui.modal("review-install-draft", &Overlay::DEFAULT.name("Review pending install"), |ui| {
                ui.label(&review.draft.item, Label::TITLE);
                if self.draft_changed {
                    ui.label("Changed since you reviewed. Check the updated changes below and confirm again.", Label::CAPTION);
                }
                ui.label(&review.reason, Label::BODY);
                if let Some(diff) = &review.diff {
                    for (label, pins) in [("Add", &diff.add), ("Update", &diff.update), ("Remove", &diff.remove)] {
                        if !pins.is_empty() { ui.label(label, Label::TITLE); }
                        for pin in pins { ui.label(pin, Label::CAPTION); }
                    }
                }
                ui.row(Node::row().gap(8.0), |ui| {
                    cancel = ui.button("cancel-draft-review", "Cancel", &Button::DEFAULT).clicked;
                    if ui.button("apply-install-draft", "Apply", &Button::DEFAULT.disabled(!write || review.digest().is_none())).clicked {
                        self.intent = Some(Intent::ApplyDraft);
                    }
                });
            });
            if cancel || !overlay.open { self.draft_review = None; redraw = true; }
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
                    if ui.button("package-source", "Source", &Button::DEFAULT).clicked {
                        self.package_detail = Some(pack.module.clone());
                        redraw = true;
                    }
                    if ui.button("package-revisions", "Browse revisions", &Button::DEFAULT.disabled(!enabled)).clicked {
                        self.intent = Some(Intent::Revisions(i));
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
        if let Some(module) = &self.package_detail {
            let package = row.packages.as_deref().unwrap_or_default().iter().find(|pack| pack.module == *module);
            let mut close = false;
            let overlay = ui.modal("package-source", &Overlay::DEFAULT.name("Package source"), |ui| {
                ui.label(module, Label::TITLE);
                if let Some(pack) = package {
                    if !pack.url.is_empty() { ui.label(&pack.url, Label::BODY); }
                    if !pack.commit.is_empty() { ui.label(&pack.commit, Label::MONO); }
                    ui.label(if pack.direct { "Direct package" } else { "Dependency" }, Label::CAPTION);
                }
                close = ui.button("close-source", "Close", &Button::DEFAULT).clicked;
            });
            if close || !overlay.open { self.package_detail = None; redraw = true; }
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
                        if server.source.as_ref() == "manifest" && ui.button("edit-mcp", "Edit server…", &Button::DEFAULT).clicked {
                            self.intent = Some(Intent::EditServer(i));
                        }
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
        if let Some(editor) = &mut self.editor {
            let mut cancel = false;
            let result = ui.modal("edit-mcp-server", &Overlay::DEFAULT.name("Edit MCP server"), |ui| {
                ui.label("Edit MCP server", Label::TITLE);
                field(ui, "edit-name", "Server name", &mut editor.name);
                if let Some(url) = &mut editor.url {
                    field(ui, "edit-url", "Server URL", url);
                    let options = [Segment::new("Streamable HTTP"), Segment::new("Server-Sent Events")];
                    let transport = ui.segmented("edit-transport", &options, Some(usize::from(editor.sse)), &Segmented::DEFAULT.name("Transport"));
                    if let Some(choice) = transport.chosen { editor.sse = choice == 1; }
                } else if editor.loaded {
                    field(ui, "edit-command", "Command", &mut editor.command);
                    field(ui, "edit-args", "Arguments as JSON", &mut editor.args);
                    field(ui, "edit-cwd", "Working directory", &mut editor.cwd);
                } else if !editor.failed {
                    ui.label("Loading command…", Label::CAPTION);
                }
                if editor.failed {
                    ui.label(if editor.loaded { "Couldn't save this server" } else { "Couldn't load the command" }, Label::CAPTION);
                    if !editor.loaded && ui.button("load-mcp-command", "Retry", &Button::DEFAULT.disabled(!write)).clicked {
                        self.intent = Some(Intent::ReadServer);
                    }
                }
                if editor.invalid_args { ui.label("Enter arguments as a JSON array of strings", Label::CAPTION); }
                let name = editor.name.trim();
                let name_valid = !name.is_empty() && (name == editor.previous.as_ref() || name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
                let source_valid = editor.url.as_deref().map_or_else(|| !editor.command.trim().is_empty(), |url| {
                    let url = url.trim();
                    url.starts_with("https://") || url.starts_with("http://")
                });
                ui.row(Node::row().gap(8.0), |ui| {
                    cancel = ui.button("cancel-edit-mcp", "Cancel", &Button::DEFAULT).clicked;
                    if ui.button("save-edit-mcp", "Save", &Button::DEFAULT.disabled(!write || !editor.loaded || !name_valid || !source_valid)).clicked {
                        self.intent = Some(Intent::SaveServer);
                    }
                });
            });
            if cancel || !result.open { self.editor = None; redraw = true; }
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
        match intent {
            Intent::Revisions(index) => {
                let module = &row.packages.as_ref()?.get(index)?.module;
                self.find.clear();
                self.find.push_str(module);
                return Some(PackageAction::Search(module.clone()));
            }
            Intent::ListDrafts => return Some(PackageAction::Draft(drafts::Action::List)),
            Intent::ReviewDraft(index) => return Some(PackageAction::Draft(drafts::Action::Review(self.drafts.as_ref()?.get(index)?.id.clone()))),
            Intent::DiscardDraft(index) => return Some(PackageAction::Draft(drafts::Action::Discard(self.drafts.as_ref()?.get(index)?.id.clone()))),
            _ => {}
        }
        if !row.available || !row.error.is_empty() {
            return None;
        }
        let server = |i| row.mcp.as_ref()?.get(i);
        Some(match intent {
            Intent::Search => unreachable!(),
            Intent::Source => PackageAction::Install(format!("github.com/{}", source_path(&self.find)?).into()),
            Intent::Catalog(i) => {
                let item = self.catalog.as_ref()?.items.get(i)?;
                if already_installed(row, item) { return None; }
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
            Intent::EditServer(i) => {
                let row = server(i)?;
                self.editor = Some(ServerEditor::new(row));
                if row.url.is_some() { return None; }
                PackageAction::ReadServer(row.name.clone())
            }
            Intent::ReadServer => {
                let editor = self.editor.as_mut()?;
                editor.failed = false;
                PackageAction::ReadServer(editor.previous.clone())
            }
            Intent::SaveServer => {
                let editor = self.editor.as_mut()?;
                editor.failed = false;
                editor.invalid_args = false;
                let mut spec = ServerSpec { name: editor.name.trim().into(), ..Default::default() };
                if let Some(url) = &editor.url {
                    spec.url = Some(url.trim().into());
                    spec.transport = Some(if editor.sse { "sse" } else { "http" }.into());
                } else {
                    let Some(args) = ServerSpec::parse_args(&editor.args) else {
                        editor.invalid_args = true;
                        return None;
                    };
                    spec.command = Some(editor.command.trim().into());
                    spec.args = Some(args);
                    spec.cwd = Some(editor.cwd.trim().into());
                }
                PackageAction::EditServer { previous: editor.previous.clone(), spec }
            }
            Intent::SaveDraft(index) => {
                let item = self.catalog.as_ref()?.items.get(index)?;
                if already_installed(row, item) { return None; }
                PackageAction::Draft(drafts::Action::Save(item.spec.clone()?))
            }
            Intent::ApplyDraft => PackageAction::Draft(drafts::Action::Apply(self.draft_review.take()?)),
            Intent::Revisions(_) | Intent::ListDrafts | Intent::ReviewDraft(_) | Intent::DiscardDraft(_) => unreachable!(),
        })
    }
}

fn already_installed(row: &Project, item: &CatalogItem) -> bool {
    if let Some(server) = &item.server {
        return row.mcp.iter().flatten().any(|current| current.name.eq_ignore_ascii_case(&server.name));
    }
    let Some((module, commit)) = item.spec.as_deref().and_then(|spec| spec.rsplit_once('@')) else { return false; };
    row.packages.iter().flatten().any(|pin| pin.module.eq_ignore_ascii_case(module) && pin.commit.as_ref() == commit)
}

fn source_path(input: &str) -> Option<&str> {
    let input = input.trim().trim_end_matches('/');
    let path = if let Some((scheme, rest)) = input.split_once("://") {
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") { return None; }
        let (host, path) = rest.split_once('/')?;
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") { return None; }
        path
    } else {
        input.strip_prefix("github.com/").unwrap_or(input)
    };
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (module, revision) = path.split_once('@').map_or((path, None), |(module, revision)| (module, Some(revision)));
    let (owner, repository) = module.split_once('/')?;
    let word = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let part = |value: &str| !value.is_empty() && value.bytes().all(|byte| word(byte) || matches!(byte, b'.' | b'/'));
    (!owner.is_empty() && owner.bytes().all(word) && !repository.starts_with('/') && part(repository)
        && revision.is_none_or(part)).then_some(path)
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
fn project_packages_accepts_github_sources_and_prevents_reinstalling_the_same_pin() {
    use app_core::readers::project::packages::Package;
    use pxui::{Role, doc, testing};
    assert_eq!(source_path(" https://www.github.com/owner/example.git/ "), Some("owner/example"));
    assert_eq!(source_path("github.com/owner/repo/skills/fixture@refs/heads/main"), Some("owner/repo/skills/fixture@refs/heads/main"));
    for input in ["fixture", "https://example.invalid/owner/repo", "owner/repo@", "file:///private/project"] {
        assert_eq!(source_path(input), None);
    }
    let mut surface = Packages::default();
    let mut row = Project { available: true, packages: Some(vec![Package {
        module: "github.com/owner/example".into(), commit: "fixture-pin".into(), ..Default::default()
    }]), ..Default::default() };
    surface.seed("https://github.com/owner/example.git", false);
    surface.replace(Catalog { items: vec![CatalogItem {
        name: "Fixture package".into(), spec: Some("github.com/owner/example@fixture-pin".into()), ..Default::default()
    }], partial: false });
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Button, "Already installed").is_some());
    surface.intent = Some(Intent::Catalog(0));
    assert!(surface.take(&row, &[]).is_none());
    surface.intent = Some(Intent::Source);
    assert!(matches!(surface.take(&row, &[]), Some(PackageAction::Install(spec)) if spec.as_ref() == "github.com/owner/example"));
    row.error = "Could not check pins".into();
    surface.intent = Some(Intent::Source);
    assert!(surface.take(&row, &[]).is_none());
}

#[test]
fn project_packages_review_an_exact_pin_and_preserve_mcp_arguments() {
    use pxui::{Role, doc, testing};
    let server = Server { name: "launcher".into(), source: "manifest".into(), ..Default::default() };
    let row = Project { available: true, mcp: Some(vec![server]), ..Default::default() };
    let mut packages = Packages::default();
    packages.intent = Some(Intent::EditServer(0));
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::ReadServer(name)) if name.as_ref() == "launcher"));
    packages.install_definition(ServerSpec {
        name: "launcher".into(), command: Some("fixture".into()), args: Some(vec!["one argument".into()]),
        ..Default::default()
    });
    let ui = doc::frames(2, &mut |ui| { packages.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Button, "Save").is_some());
    packages.intent = Some(Intent::SaveServer);
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::EditServer { previous, spec })
        if previous.as_ref() == "launcher" && spec.args.as_deref().unwrap()[0].as_ref() == "one argument"));
    packages.finish_edit();
    packages.draft_review = Some(Review {
        draft: Draft { id: "fixture-draft".into(), item: "github.com/example/package@exact".into(), node: "local".into(),
            directory: "/project".into(), reason: "Saved for review".into(), revision: None, pack_id: None },
        ready: true, folder_match: true, reason: "Ready".into(),
        diff: Some(drafts::Diff { add: vec!["github.com/example/package".into()], update: Vec::new(), remove: Vec::new(),
            preview_digest: Some("accepted".into()) }),
    });
    let ui = doc::frames(2, &mut |ui| { packages.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Label, "github.com/example/package").is_some());
    packages.intent = Some(Intent::ApplyDraft);
    assert!(matches!(packages.take(&row, &[]), Some(PackageAction::Draft(drafts::Action::Apply(review)))
        if review.digest() == Some("accepted")));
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
            url: "https://fixture.invalid/packages/x".into(),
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
    surface.package_detail = Some("fixture/x".into());
    let ui = doc::frames(2, &mut |ui| { surface.draw(ui, &row, &[], true); });
    assert!(testing::find(&ui, Role::Label, "https://fixture.invalid/packages/x").is_some());
    surface.package_detail = None;
    row.available = false;
    let ui = doc::frames(2, &mut |ui| {
        surface.draw(ui, &row, &[], true);
    });
    assert!(testing::find(&ui, Role::Label, "Fixture").is_some());
    assert!(testing::find(&ui, Role::Button, "Remove").is_none());
}
