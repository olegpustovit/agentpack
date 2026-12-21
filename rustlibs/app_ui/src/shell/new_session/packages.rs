use app_core::readers::{
    launch::Start,
    start_packages::Item,
    system_panes::{Connection, McpLogin, McpLoginState},
};
use pxui::{ui::int_key, Button, Label, PickRow, SearchField, Ui};

use super::choose;

#[derive(Clone, Debug)]
pub enum Read {
    Catalog(Box<str>),
    Connect { name: Box<str>, url: Box<str> },
    Check(Box<str>),
}

pub enum Data {
    Catalog(Vec<Item>, Vec<Connection>),
    Login(McpLogin),
    Status(McpLoginState, Vec<Connection>),
}

#[derive(Default)]
pub(super) struct Packages {
    open: bool,
    loaded: bool,
    query: String,
    result: Vec<Item>,
    picked: Vec<Item>,
    connections: Vec<Connection>,
    pending: Option<McpLogin>,
    browser: Option<Box<str>>,
    read: Option<Read>,
    login_failed: bool,
}

impl Packages {
    pub fn apply(&mut self, result: Data) {
        match result {
            Data::Catalog(rows, connections) => {
                self.result = rows;
                self.connections = connections;
                self.loaded = true;
            }
            Data::Login(login) => {
                self.login_failed = false;
                self.browser = Some(login.authorize_url.clone());
                self.pending = Some(login);
            }
            Data::Status(McpLoginState::Connected, connections) => {
                self.connections = connections;
                self.pending = None;
            }
            Data::Status(McpLoginState::Failed, _) => {
                self.pending = None;
                self.login_failed = true;
            }
            Data::Status(McpLoginState::Pending, _) => {}
        }
    }

    pub fn attach(&self, start: &mut Start) {
        for item in &self.picked {
            if let Some(spec) = &item.spec {
                start.packages.push(spec.clone());
            } else if let Some(server) = &item.server {
                start.mcp_servers.push(server.clone());
            }
        }
    }

    pub fn take_read(&mut self) -> Option<Read> {
        self.read.take()
    }

    pub fn take_browser(&mut self) -> Option<Box<str>> {
        self.browser.take()
    }

    pub fn check(&mut self) -> bool {
        if let Some(login) = &self.pending {
            self.read = Some(Read::Check(login.login.clone()));
            true
        } else {
            false
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        let mut dirty = false;
        if ui.button("packages", "Packages", &Button::DEFAULT).clicked {
            self.open = !self.open;
            if self.open && !self.loaded {
                self.read = Some(Read::Catalog(self.query.trim().into()));
            }
            dirty = true;
        }
        if self.open {
            let response = ui.search_field(
                "catalog-search",
                &self.query,
                &SearchField::DEFAULT
                    .name("Search catalog")
                    .placeholder("Package or MCP server"),
            );
            if let Some(query) = response.changed {
                self.query.clear();
                self.query.push_str(query);
                dirty = true;
            }
            if ui
                .button("search-catalog", "Search catalog", &Button::DEFAULT)
                .clicked
            {
                self.read = Some(Read::Catalog(self.query.trim().into()));
                dirty = true;
            }
            let pick = choose(
                ui,
                "catalog-results",
                "Catalog results",
                &|_| false,
                |out| {
                    for item in &self.result {
                        let detail = if self.picked.iter().any(|row| row.same_package(item)) {
                            "Added"
                        } else {
                            item.publisher.as_deref().unwrap_or(&item.source)
                        };
                        out.push(PickRow::new(&item.name).detail(detail));
                    }
                },
            );
            if let Some(item) = pick.and_then(|index| self.result.get(index)) {
                if let Some(index) = self.picked.iter().position(|row| row.same_package(item)) {
                    self.picked.remove(index);
                } else {
                    self.picked.push(item.clone());
                }
                dirty = true;
            }
        }
        let mut remove = None;
        for (index, item) in self.picked.iter().enumerate() {
            ui.label(&item.name, Label::BODY);
            if ui
                .button(int_key(index as i64, 15), "Remove", &Button::DEFAULT)
                .clicked
            {
                remove = Some(index);
            }
            if let Some(url) = item.server.as_ref().and_then(|server| server.url.as_ref()) {
                let connected = self.connections.iter().any(|login| {
                    login.kind.as_ref() != "env"
                        && login.server.as_ref() == Some(url)
                        && login.status.as_ref() != "needs_login"
                });
                if !connected
                    && self.pending.is_none()
                    && ui
                        .button(int_key(index as i64, 16), "Sign in", &Button::DEFAULT)
                        .clicked
                {
                    self.read = Some(Read::Connect {
                        name: item.name.clone(),
                        url: url.clone(),
                    });
                    dirty = true;
                }
            }
        }
        if let Some(index) = remove {
            self.picked.remove(index);
            dirty = true;
        }
        if self.login_failed {
            ui.label("Sign-in did not complete", Label::CAPTION);
        }
        if let Some(login) = &self.pending {
            ui.label("Continue sign-in in your browser", Label::CAPTION);
            if ui
                .button("open-package-login", "Open sign-in link", &Button::DEFAULT)
                .clicked
            {
                self.browser = Some(login.authorize_url.clone());
                dirty = true;
            }
            if ui
                .button("check-package-login", "Check sign-in", &Button::DEFAULT)
                .clicked
            {
                dirty |= self.check();
            }
            if ui
                .button("cancel-package-login", "Cancel sign-in", &Button::DEFAULT)
                .clicked
            {
                self.pending = None;
                dirty = true;
            }
        }
        dirty
    }
}

#[cfg(any(test, feature = "fixtures"))]
pub(super) fn fixture() -> Packages {
    use app_core::readers::start_packages::Server;
    let mut packages = Packages {
        open: true,
        loaded: true,
        ..Default::default()
    };
    packages.picked = vec![
        Item {
            name: "Fixture package".into(),
            spec: Some("fixture/tools".into()),
            ..Item::default()
        },
        Item {
            name: "Fixture MCP".into(),
            server: Some(Server {
                name: "fixture".into(),
                url: Some("https://fixture.invalid/mcp".into()),
                ..Server::default()
            }),
            ..Item::default()
        },
    ];
    packages.result = packages.picked.clone();
    packages
}

#[cfg(test)]
#[test]
fn new_session_packages_reuse_a_connection_after_browser_sign_in() {
    let mut packages = fixture();
    packages.apply(Data::Login(McpLogin {
        login: "fixture-login".into(),
        authorize_url: "https://fixture.invalid/authorize".into(),
    }));
    assert!(packages.pending());
    assert_eq!(
        packages.take_browser().as_deref(),
        Some("https://fixture.invalid/authorize")
    );
    assert!(packages.check());
    assert!(
        matches!(packages.take_read(), Some(Read::Check(login)) if login.as_ref() == "fixture-login")
    );
    packages.apply(Data::Status(
        McpLoginState::Connected,
        vec![Connection {
            id: "fixture-connection".into(),
            label: "Fixture".into(),
            kind: "oauth".into(),
            server: Some("https://fixture.invalid/mcp".into()),
            status: "connected".into(),
            names: None,
            plugins: None,
        }],
    ));
    let ui = pxui::doc::frames(3, &mut |ui| {
        packages.draw(ui);
    });
    assert!(!packages.pending());
    assert!(pxui::testing::find(&ui, pxui::ui::Role::Button, "Sign in").is_none());
}
