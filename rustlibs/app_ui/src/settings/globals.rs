//! What every new chat loads, whatever its project or machine.
use super::*;
use crate::catalog::{self, LoginPress, Logins, Pick, Search};
use crate::shell::project::{line, rare};
use app_core::readers::global_packages::{
    Action as Request, Change, GlobalsState, Item, Reply, EVERYWHERE,
};
use app_core::readers::project::packages::Server;
use pxui::ui::{key_of, Size};
use pxui::{A11yStates, Role};

#[derive(Default)]
pub struct Globals {
    pub state: GlobalsState,
    search: Search,
    /// A matching removal keeps Undo until this install answers.
    reinstall: Option<Box<str>>,
    logins: Logins,
    /// The item whose sign-in is under way.
    signing: Box<str>,
    /// The item whose list of scopes is open, and the word it hangs from.
    scopes: Option<(Box<str>, Rect)>,
    /// The server being renamed, and the name typed so far.
    rename: Option<(Box<str>, String)>,
    /// A request that is not a change: a read, or a sign-in.
    request: Option<Request>,
}

impl Globals {
    pub fn reply(&mut self, reply: Reply) {
        match reply {
            Reply::Read(result) => self.state.loaded(result),
            Reply::Changed(result) => {
                if let Some(id) = self.reinstall.take() {
                    if result.is_ok() && self.state.removed.as_ref().is_some_and(|item| item.id == id) {
                        self.state.removed = None;
                    }
                }
                self.state.finish(result);
            }
            Reply::Catalog(result) => self.search.merge(result),
            Reply::Search { id, result } => self.search.merge_live(id, result),
            Reply::Login(server, Ok(login)) => self.logins.begin(server, login),
            Reply::Login(server, Err(refused)) => self.logins.refuse(&server.name, &refused),
            Reply::LoginChecked(id, Ok(result)) => {
                self.logins.finish(result.status);
                if let Some(login) = result.credential_id.filter(|_| {
                    result.status == app_core::readers::system_panes::McpLoginState::Connected
                }) {
                    self.state.change(Change::Login { id, login });
                }
            }
            Reply::LoginChecked(_, Err(_)) => self.logins.fail(),
        }
    }

    /// The next request to send.
    pub fn take_request(&mut self) -> Option<Request> {
        if let Some(request) = self.request.take() { return Some(request); }
        if let Some(change) = self.state.take() {
            if let (Some(item), Change::Add { server, spec, .. }) = (&self.state.removed, &change) {
                if spec.as_deref().is_some_and(|spec| item.same_module(spec))
                    || server.as_ref().zip(item.server.as_ref()).is_some_and(|(a, b)| catalog::same_server(a, b))
                {
                    self.reinstall = Some(item.id.clone());
                }
            }
            return Some(Request::Change(change));
        }
        if let Some((_, login)) = self.logins.poll() {
            return Some(Request::CheckLogin {
                id: self.signing.clone(),
                login: login.into(),
            });
        }
        self.search.take()
    }

    pub(super) fn ready(&self) -> bool {
        self.state.shown().is_some() || self.state.load_error.is_some()
    }

    /// `vault` is none until the stored logins are read.
    pub(super) fn draw(&mut self, ui: &mut Ui, ledger: Ledger, vault: Option<&[Connection]>) {
        if self
            .state
            .load_error
            .as_ref()
            .is_some_and(|error| error.kind == ErrorKind::NeedsUpdate)
        {
            ledger.row(
                ui,
                "globals-update",
                "Needs update",
                Some(&"Update Agentpack on this machine to set global packages."),
                ledger::Slot::None,
                "",
            );
            return;
        }
        // A machine that does not answer keeps what was read, without its controls.
        let write = self.state.load_error.is_none();
        let Some(globals) = self.state.shown() else {
            match &self.state.load_error {
                Some(error) => {
                    if ledger::load_error(ui, "global packages", error) {
                        self.request = Some(Request::Read);
                    }
                }
                None => {
                    ui.label("Loading", *META);
                }
            }
            return;
        };
        ui.label("New chats load these on every machine.", META.grow());
        let pick = if write {
            let (found, again) = self.search.draw(ui, true, " everywhere", |item| catalog::global_status(globals, item, false));
            if again { ui.request_frame(); }
            found.and_then(|found| self.search.pick(found))
        } else { None };
        let (mut change, mut open, mut sign_in) = (None, None, None);
        for (i, item) in globals.packages.iter().enumerate() {
            let (name, paused, saved) = (&*item.name, item.nowhere(), write && !item.id.is_empty());
            ui.id(key_of(i as i64, name), |ui| {
                line(
                    ui,
                    name,
                    &item.meta(),
                    paused,
                    |ui| {
                        if let Some(at) = scope_word(ui, item, saved) {
                            self.scopes = Some((item.id.clone(), at));
                        }
                    },
                    |ui, hot| {
                        if !saved {
                            return;
                        }
                        let url = item
                            .server
                            .as_ref()
                            .and_then(|server| server.url.as_deref())
                            .filter(|_| !paused && !self.logins.busy());
                        if let Some((url, stored)) = url.zip(vault) {
                            let chosen = (!item.login.is_empty()).then_some(&*item.login);
                            // A login that was deleted from the Vault leaves only signing in.
                            let gone = chosen.is_some_and(|id| {
                                !stored.iter().any(|login| login.id.as_ref() == id)
                            });
                            let stored = if gone { &[] } else { stored };
                            if let Some(LoginPress::SignIn(_)) = self
                                .logins
                                .word(ui, i, name, url, chosen, stored, &mut open)
                            {
                                sign_in = Some(i);
                            }
                        }
                        if item.server.is_some() && rare(ui, "rename-global", "Rename", &text!("Rename {name}"), hot) {
                            self.rename = Some((item.id.clone(), name.into()));
                            ui.request_frame();
                        }
                        if rare(ui, "remove-global", "Remove", &text!("Remove {name}"), hot) {
                            change = Some(Change::Remove {
                                item: Box::new(item.clone()),
                            });
                        }
                    },
                )
            });
        }
        if let Some((id, text)) = self.rename.as_mut().filter(|_| write) {
            let (name, mut done) = (text.trim().to_owned(), globals.item(id).is_none());
            let taken = globals.packages.iter().any(|item| item.id != *id && item.same_server(&name));
            let refused = if !catalog::valid_name(&name) { Some(catalog::BAD_NAME) }
                else { taken.then_some("A server with this name exists. Choose another name.") };
            let field = kit::labelled_field(ui, "global-name", text, &kit::Field { name: "Server name", literal: true, ..Default::default() }, refused);
            let mut save = field.focused && ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE);
            done |= field.focused && ui.key_pressed(pxui::KeyCode::Escape, pxui::Mods::NONE);
            ui.row(Node::row().gap(S[3]), |ui| {
                save |= kit::word(ui, "save-global-name", "Save").clicked;
                done |= kit::word(ui, "cancel-global-name", "Cancel").clicked;
            });
            if save && refused.is_none() {
                change = Some(Change::Rename { id: id.clone(), name: name.into() });
                done = true;
            }
            if let Some(typed) = field.changed { *text = typed; ui.request_frame(); }
            if done { self.rename = None; ui.request_frame(); }
        }
        if let Some(item) = self.state.removed.as_ref().filter(|_| write) {
            ui.row(
                Node::row()
                    .w(Size::Grow)
                    .gap(S[3])
                    .align(Align::Center)
                    .wrap(),
                |ui| {
                    ui.label(
                        &text!("Removed {}. New chats no longer load it.", item.name),
                        META.grow().wrap(),
                    );
                    if kit::word(ui, "undo-global", "Undo").clicked {
                        change = Some(Change::Restore { item: item.clone() });
                    }
                },
            );
        }
        if let Some(at) = open {
            self.logins.open(at);
            ui.request_frame();
        }
        let account = |i: usize| {
            let item = globals.packages.get(i)?;
            Some((item.server.as_ref()?.url.as_deref()?, (!item.login.is_empty()).then_some(&*item.login)))
        };
        let vault = vault.unwrap_or_default();
        match self.logins.menu(ui, account, vault).0 {
            Some(LoginPress::SignIn(i)) => sign_in = Some(i),
            Some(LoginPress::Use(i, j)) => {
                if let Some((item, login)) = globals.packages.get(i).zip(vault.get(j)) {
                    change = Some(Change::Login {
                        id: item.id.clone(),
                        login: login.id.clone(),
                    });
                }
            }
            None => {}
        }
        if let Some(item) = sign_in.and_then(|i| globals.packages.get(i)) {
            let url = item.server.as_ref().and_then(|server| server.url.clone());
            self.signing = item.id.clone();
            self.request = Some(Request::Connect(Server {
                name: item.name.clone(),
                url,
                ..Default::default()
            }));
            ui.request_frame();
        }
        if let Some((id, anchor)) = &self.scopes {
            let Some(item) = globals.item(id).filter(|_| write) else {
                self.scopes = None;
                return ui.request_frame();
            };
            let items: Vec<_> =
                std::iter::once(MenuItem::new("Everywhere").selected(item.everywhere()))
                    .chain((!globals.owners.is_empty()).then(|| MenuItem::new("")))
                    .collect();
            let counts: Vec<_> = globals
                .owners
                .iter()
                .map(|owner| {
                    text!(
                        "{} project{}",
                        owner.projects,
                        if owner.projects == 1 { "" } else { "s" }
                    )
                })
                .collect();
            let mut items = items;
            items.extend(globals.owners.iter().zip(&counts).map(|(owner, count)| {
                MenuItem::new(catalog_owner(owner))
                    .shortcut(count)
                    .selected(!item.everywhere() && item.has(&owner.key))
            }));
            let menu = kit::menu_under(ui, "global-scopes", *anchor, false, "Loads in", &items);
            match menu.chosen {
                Some(0) => {
                    change = Some(item.set_everywhere());
                    self.scopes = None;
                }
                // Ticking owners is multiple choice, so the list stays.
                Some(row) => {
                    if let Some(owner) = row.checked_sub(2).and_then(|row| globals.owners.get(row))
                    {
                        change = Some(item.toggle_owner(&owner.key));
                        kit::menu_stays();
                    }
                }
                None if menu.dismissed => self.scopes = None,
                None => {}
            }
            if menu.chosen.is_some() || menu.dismissed {
                ui.request_frame();
            }
        }
        if let Some(change) = change {
            self.state.change(change);
            ui.request_frame();
        }
        if self.logins.status(ui) {
            ui.request_frame();
        }
        catalog::refused(ui, &mut self.state);
        if let Some(error) = &self.state.load_error {
            if ledger::load_error(ui, "global packages", error) {
                self.request = Some(Request::Read);
            }
        }
        if let Some(pick) = pick {
            self.add(pick);
            self.search.clear();
        }
    }

    fn add(&mut self, pick: Pick) {
        let (name, spec, server): (Box<str>, _, _) = match pick {
            Pick::Spec(spec) => {
                (catalog::spec_name(&spec).into(), Some(spec), None)
            }
            Pick::Server(mut server) => {
                // The gateway takes letters, digits, _ and -.
                server.name = server
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect::<String>()
                    .into();
                (server.name.clone(), None, Some(server))
            }
        };
        self.state.change(Change::Add {
            name,
            spec,
            server,
            directory: None,
            scope: EVERYWHERE.into(),
        });
    }
}

fn catalog_owner(owner: &app_core::readers::global_packages::Owner) -> &str {
    if owner.name.is_empty() {
        app_core::readers::global_packages::owner_name(&owner.key)
    } else {
        &owner.name
    }
}

/// Where it loads: a changeable word before the name, as every ledger choice.
fn scope_word(ui: &mut Ui, item: &Item, write: bool) -> Option<Rect> {
    let word = item.word();
    let style = SMALL.weight(700);
    // The state column holds about a dozen letters; the name is read whole.
    let shown = match word.char_indices().nth(11) {
        Some((at, _)) if word.chars().count() > 12 => text!("{}…", &word[..at]),
        _ => word.clone(),
    };
    if !write {
        ui.label(&shown, SMALL.color(TEXT2));
        return None;
    }
    let press = kit::value(ui, "scope", &shown, style, *CTL);
    ui.set_role(&press.handle, Role::ComboBox, A11yStates::NONE);
    ui.a11y_name(&press.handle, &text!("{} loads: {word}", item.name));
    press.clicked.then(|| ui.rect(&press.handle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::readers::project::packages::ServerSpec;
    use app_core::readers::global_packages::{Globals as Page, Owner, Refused};
    use pxui::testing::find;
    use pxui::{FrameIn, Role};

    fn item(id: &str, name: &str, url: Option<&str>, scopes: &[(&str, bool)]) -> Item {
        Item {
            id: id.into(),
            name: name.into(),
            kind: if url.is_some() { "mcp" } else { "plugin" }.into(),
            server: url.map(|url| ServerSpec {
                name: name.into(),
                url: Some(url.into()),
                ..Default::default()
            }),
            spec: if url.is_some() {
                "".into()
            } else {
                text!("github.com/owner/{name}@1a2b").into()
            },
            summary: if url.is_some() {
                text!("{name}.invalid").into()
            } else {
                text!("owner/{name}").into()
            },
            scopes: scopes
                .iter()
                .map(|(target, on)| ((*target).into(), *on))
                .collect(),
            ..Default::default()
        }
    }

    fn page(packages: Vec<Item>) -> Page {
        let owner = |name: &str, projects| Owner {
            key: text!("github.com/{name}").into(),
            name: name.into(),
            projects,
        };
        Page {
            packages,
            owners: vec![owner("acme", 3), owner("other", 1)],
            project: None,
        }
    }

    fn loaded(packages: Vec<Item>) -> Globals {
        let mut globals = Globals::default();
        globals.reply(Reply::Read(Ok(page(packages))));
        globals
    }

    fn set() -> Vec<Item> {
        vec![
            item(
                "g1",
                "artifacts",
                Some("https://artifacts.invalid/mcp"),
                &[("*", true), ("github.com/acme/recorder", false)],
            ),
            item("g2", "ponytail", None, &[]),
        ]
    }

    fn frames(globals: &mut Globals, vault: &[Connection]) -> Ui {
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        for _ in 0..2 {
            frame(&mut ui, globals, vault);
        }
        ui
    }

    fn frame(ui: &mut Ui, globals: &mut Globals, vault: &[Connection]) {
        ui.frame(&FrameIn::new(900.0, 700.0), &mut |ui| {
            globals.draw(ui, Ledger { wide: true }, Some(vault))
        })
        .unwrap();
    }

    /// `testing::click` draws a small frame; this keeps the page's size.
    fn click(ui: &mut Ui, x: f64, y: f64, draw: &mut dyn FnMut(&mut Ui)) {
        for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
            let events = [pxui::Event {
                kind,
                x,
                y,
                ..Default::default()
            }];
            ui.frame(&FrameIn::new(900.0, 700.0).events(&events), &mut *draw)
                .unwrap();
        }
    }

    fn press(ui: &mut Ui, globals: &mut Globals, role: Role, name: &str) {
        let at = find(ui, role, name).unwrap_or_else(|| panic!("no {name}"));
        click(
            ui,
            f64::from(at.x + 5.0),
            f64::from(at.y + at.h / 2.0),
            &mut |ui| globals.draw(ui, Ledger { wide: true }, Some(&[])),
        );
        frame(ui, globals, &[]);
    }

    #[test]
    fn global_packages_search_floats_over_installed_rows() {
        use app_core::readers::project::packages::{Catalog, CatalogItem};
        use pxui::Event;
        let mut globals = loaded(set());
        globals.search.seed("", true);
        let mut ui = frames(&mut globals, &[]);
        let at = |ui: &Ui| find(ui, Role::ComboBox, "artifacts loads: Everywhere").unwrap();
        let saved = at(&ui);
        let draw = |ui: &mut Ui, globals: &mut Globals, event| {
            ui.frame(&FrameIn::new(900.0, 700.0).events(&[event]), &mut |ui| {
                globals.draw(ui, Ledger { wide: true }, Some(&[]));
            }).unwrap();
            assert_eq!(at(ui), saved);
        };
        let item = |name: &str| CatalogItem { name: name.into(), spec: Some(format!("github.com/owner/{name}").into()), ..Default::default() };
        globals.search.merge(Ok(Catalog { items: vec![item("ponytail"), item("pony")], partial: false }));
        draw(&mut ui, &mut globals, Event { kind: Event::TEXT_INPUT, text: pxui::Str::from("pon"), ..Default::default() });
        assert!(find(&ui, Role::Label, "Installed").is_some());
        let first = find(&ui, Role::Button, "Install pony everywhere").unwrap();
        globals.search.merge(Ok(Catalog { items: vec![item("pony-two")], partial: false }));
        frame(&mut ui, &mut globals, &[]);
        assert_eq!(at(&ui), saved);
        assert_eq!(find(&ui, Role::Button, "Install pony everywhere"), Some(first));
        draw(&mut ui, &mut globals, Event::key(Event::KEY_PRESSED, input::Key::Escape.code()));
        assert!(find(&ui, Role::Button, "Install pony everywhere").is_none());
        assert!(!globals.search.is_empty());
    }

    #[test]
    fn global_packages_group_shows_empty_set_paused_and_unsigned_items() {
        let mut empty = loaded(Vec::new());
        let ui = frames(&mut empty, &[]);
        assert!(find(&ui, Role::Label, "New chats load these on every machine.").is_some());
        assert!(find(&ui, Role::TextField, "Add a package or MCP server").is_some());

        let mut globals = loaded(set());
        let ui = frames(&mut globals, &[]);
        assert!(find(&ui, Role::ComboBox, "artifacts loads: Everywhere").is_some());
        assert!(find(
            &ui,
            Role::Label,
            "MCP server · artifacts.invalid · off in recorder"
        )
        .is_some());
        assert!(find(&ui, Role::ComboBox, "ponytail loads: Nowhere").is_some());
        assert!(find(&ui, Role::Label, "Plugin · owner/ponytail").is_some());
        assert!(find(&ui, Role::Button, "Sign in to artifacts").is_some());
        assert!(find(&ui, Role::Button, "Remove ponytail").is_some());

        let login = Connection {
            id: "c1".into(),
            label: "Personal".into(),
            kind: ConnectionKind::Oauth,
            status: "connected".into(),
            server: None,
            address: Some("https://artifacts.invalid/mcp".into()),
            names: Vec::new(),
            approvals: Vec::new(),
            default: false,
        };
        let logins = [login];
        let ui = frames(&mut globals, &logins);
        assert!(find(&ui, Role::Button, "artifacts login: Personal").is_some());
        assert!(find(&ui, Role::Button, "Sign in to artifacts").is_none());
        // The item names a login the Vault no longer has.
        let mut rows = set();
        rows[0].login = "deleted".into();
        let ui = frames(&mut loaded(rows), &logins);
        assert!(find(&ui, Role::Button, "Sign in to artifacts").is_some());
        assert!(find(&ui, Role::Button, "artifacts login: Personal").is_none());
    }

    #[test]
    fn global_packages_remove_offers_undo_and_owners_are_multiple_choice() {
        let mut globals = loaded(set());
        let mut ui = frames(&mut globals, &[]);
        press(
            &mut ui,
            &mut globals,
            Role::ComboBox,
            "artifacts loads: Everywhere",
        );
        press(&mut ui, &mut globals, Role::MenuItem, "acme");
        assert!(
            find(&ui, Role::MenuItem, "other").is_some(),
            "the list stays for a second owner"
        );
        press(&mut ui, &mut globals, Role::MenuItem, "other");
        assert!(find(&ui, Role::ComboBox, "artifacts loads: 2 owners").is_some());
        assert!(
            matches!(globals.take_request(), Some(Request::Change(Change::Scopes { id, .. })) if id.as_ref() == "g1")
        );
        globals.scopes = None;
        frame(&mut ui, &mut globals, &[]);
        press(&mut ui, &mut globals, Role::Button, "Remove ponytail");
        assert!(find(
            &ui,
            Role::Label,
            "Removed ponytail. New chats no longer load it."
        )
        .is_some());
        assert!(find(&ui, Role::Button, "Remove ponytail").is_none());
        press(&mut ui, &mut globals, Role::Button, "Undo");
        assert!(find(&ui, Role::Button, "Remove ponytail").is_some());
    }

    #[test]
    fn global_packages_add_a_pasted_source_at_once_and_say_why_it_was_refused() {
        let mut globals = loaded(Vec::new());
        globals.search.seed("owner/repo", false);
        let mut ui = frames(&mut globals, &[]);
        press(
            &mut ui,
            &mut globals,
            Role::Button,
            "Install repo everywhere",
        );
        assert!(find(&ui, Role::Label, "Plugin · owner/repo").is_some());
        assert!(
            matches!(globals.take_request(), Some(Request::Change(Change::Add { name, spec: Some(spec), .. }))
            if name.as_ref() == "repo" && spec.as_ref() == "github.com/owner/repo")
        );
        globals.reply(Reply::Changed(Err(Refused {
            error: ErrorKind::Status(409).into(),
            message: "This package or server is already global.".into(),
        })));
        frame(&mut ui, &mut globals, &[]);
        assert!(find(&ui, Role::Label, "Plugin · owner/repo").is_none());
        assert!(find(
            &ui,
            Role::Label,
            "Couldn't change repo. This package or server is already global."
        )
        .is_some());
        assert!(find(&ui, Role::Button, "Retry").is_some());
    }

    #[test]
    fn a_pasted_server_takes_a_free_name_and_a_saved_one_can_be_renamed() {
        let mut globals = loaded(set());
        globals.search.seed("https://artifacts.other.invalid/mcp", false);
        let mut ui = frames(&mut globals, &[]);
        // The host's name is taken: nothing is installed over it.
        assert!(find(&ui, Role::TextField, "Server name").is_some());
        assert!(find(&ui, Role::Button, "Install artifacts everywhere").is_none());
        globals.search.rename_for_test("voice");
        frame(&mut ui, &mut globals, &[]);
        press(&mut ui, &mut globals, Role::Button, "Install voice everywhere");
        assert!(matches!(globals.take_request(), Some(Request::Change(Change::Add { server: Some(server), .. }))
            if &*server.name == "voice" && server.url.as_deref() == Some("https://artifacts.other.invalid/mcp")));

        let mut globals = loaded(set());
        let mut ui = frames(&mut globals, &[]);
        press(&mut ui, &mut globals, Role::Button, "Rename artifacts");
        globals.rename.as_mut().unwrap().1 = "bad name".into();
        press(&mut ui, &mut globals, Role::Button, "Save");
        assert!(globals.take_request().is_none());
        globals.rename.as_mut().unwrap().1 = "files".into();
        frame(&mut ui, &mut globals, &[]);
        press(&mut ui, &mut globals, Role::Button, "Save");
        assert!(find(&ui, Role::Label, "files").is_some());
        assert!(matches!(globals.take_request(), Some(Request::Change(Change::Rename { id, name })) if &*id == "g1" && &*name == "files"));
    }

    #[test]
    fn global_packages_compare_the_full_address_or_command_and_arguments() {
        let mut items = set();
        let saved = catalog::pasted_server("npx -y server --port 81").unwrap();
        items.push(Item { name: "renamed".into(), server: Some(saved), ..Default::default() });
        let mut globals = loaded(items);
        for query in ["https://artifacts.invalid/mcp", "npx -y server --port 81"] {
            globals.search.seed(query, false);
            let ui = frames(&mut globals, &[]);
            assert!(find(&ui, Role::Label, "Installed").is_some());
        }
        globals.search.seed("KEY=hidden npx -y server --port 82", true);
        let mut ui = frames(&mut globals, &[]);
        assert!(find(&ui, Role::Button, "Install server everywhere").is_some());
        ui.frame(&FrameIn::new(900.0, 700.0).events(&[pxui::Event::key(pxui::Event::KEY_PRESSED, input::Key::Enter.code())]), &mut |ui| {
            globals.draw(ui, Ledger { wide: true }, Some(&[]));
        }).unwrap();
        assert!(matches!(globals.take_request(), Some(Request::Change(Change::Add { server, .. }))
            if server == catalog::pasted_server("npx -y server --port 82")));
    }

    #[test]
    fn global_packages_keep_undo_until_the_reinstall_succeeds() {
        let mut globals = loaded(set());
        globals.state.change(Change::Remove { item: Box::new(set().pop().unwrap()) });
        assert!(matches!(globals.take_request(), Some(Request::Change(Change::Remove { .. }))));
        globals.reply(Reply::Changed(Ok(None)));
        for success in [false, true] {
            globals.add(Pick::Spec("owner/ponytail".into()));
            assert!(matches!(globals.take_request(), Some(Request::Change(Change::Add { .. }))));
            assert!(globals.state.removed.is_some());
            globals.reply(Reply::Changed(if success { Ok(None) } else { Err(Refused {
                error: ErrorKind::Unreachable.into(), message: "Offline".into(),
            }) }));
            assert_eq!(globals.state.removed.is_none(), success);
        }
    }

    #[test]
    fn global_packages_read_offline_and_from_an_older_gateway() {
        let mut globals = loaded(set());
        globals.reply(Reply::Read(Err(ErrorKind::Unreachable.into())));
        let ui = frames(&mut globals, &[]);
        assert!(find(&ui, Role::ComboBox, "artifacts loads: Everywhere").is_none());
        assert!(find(&ui, Role::Label, "artifacts").is_some());
        assert!(find(&ui, Role::Button, "Remove ponytail").is_none());
        assert!(find(&ui, Role::TextField, "Add a package or MCP server").is_none());
        assert!(find(&ui, Role::Button, "Retry").is_some());

        let mut old = Globals::default();
        old.reply(Reply::Read(Err(ErrorKind::NeedsUpdate.into())));
        let ui = frames(&mut old, &[]);
        assert!(find(&ui, Role::Label, "Needs update").is_some());
        assert!(find(&ui, Role::Button, "Retry").is_none());
    }
}
