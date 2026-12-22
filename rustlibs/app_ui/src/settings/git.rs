//! Git identities in the Vault and their sheets: the web's `features/git-identities/vault.tsx`.
use super::*;
use app_core::readers::system_panes::{GitHubIdentityDraft, GitImport, GitImportCandidate, GitKey, GitKeyChoice, BASE_GITHUB_SCOPES};
use pxui::ui::{Align, Size};

pub struct GitIdentity {
    pub id: Box<str>,
    pub label: Box<str>,
    pub name: Box<str>,
    pub email: Box<str>,
    pub default: bool,
    pub github: Option<GitHub>,
    pub key: Option<GitKey>,
    pub github_ssh_aliases: Vec<Box<str>>,
    /// How many projects name it.
    pub uses: u64,
}

pub struct GitHub {
    pub login: Box<str>,
    pub connected: bool,
    pub verified_emails: Vec<Box<str>>,
    pub noreply: Box<str>,
    pub scopes: Vec<Box<str>>,
}

const SCOPES: [(&str, &str); 4] = [
    ("read:packages", "Install private packages from GitHub Packages, such as npm and containers."),
    ("write:packages", "Publish packages to GitHub Packages."),
    ("workflow", "Push changes to GitHub Actions workflow files."),
    ("project", "Read and edit GitHub Projects."),
];

/// The GitHub permissions a sign-in asks for.
struct Scopes { picked: [bool; 4], other: String }

impl Scopes {
    // The identity's own scopes beyond the base set, or `read:packages` for a new one.
    fn new(granted: &[Box<str>]) -> Self {
        if granted.is_empty() { return Self { picked: [true, false, false, false], other: String::new() }; }
        let known = |scope: &str| BASE_GITHUB_SCOPES.contains(&scope) || SCOPES.iter().any(|(name, _)| *name == scope);
        Self {
            picked: SCOPES.map(|(name, _)| granted.iter().any(|scope| scope.as_ref() == name)),
            other: granted.iter().map(AsRef::as_ref).filter(|scope| !known(scope)).collect::<Vec<_>>().join(", "),
        }
    }

    fn chosen(&self) -> String {
        SCOPES.iter().zip(self.picked).filter(|(_, on)| *on).map(|((name, _), _)| *name).chain([self.other.as_str()]).collect::<Vec<_>>().join(" ")
    }

    fn draw(&mut self, ui: &mut Ui) {
        ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
            ledger::form_title(ui, "Permissions");
            ui.column(Node::column().w(Size::Grow), |ui| {
                for ((name, sentence), on) in SCOPES.iter().zip(&mut self.picked) {
                    ledger::form_row(ui, None, name, Some(sentence), |ui| if kit::switch(ui, *name, name, *on).clicked { *on = !*on; });
                }
                ledger::form_field(ui, "other-scopes", &mut self.other, &Field { name: "Other scopes", placeholder: "admin:org, read:user", ..Field::default() });
            });
            ledger::note(ui, format_args!("Always included: {}.", BASE_GITHUB_SCOPES.join(", ")));
        });
    }
}

pub(super) struct PermissionsForm { identity: Box<str>, scopes: Scopes }

/// A new identity: signed in to GitHub, or typed for another host.
pub(super) struct IdentityForm {
    other: bool,
    scopes: Scopes,
    /// The signed-in GitHub account's addresses: verified ones, then its private one.
    emails: Vec<Box<str>>,
    noreply: Box<str>,
    account: Option<Box<str>>,
    label: String,
    name: String,
    email: String,
    create_key: bool,
    upload: bool,
    key: usize,
    private_key: String,
    public_key: Option<Box<str>>,
}

const KEYS: [&str; 3] = ["Create new", "Paste private key", "No key"];

impl IdentityForm {
    pub(super) fn new() -> Self {
        Self {
            other: false, scopes: Scopes::new(&[]), emails: Vec::new(), noreply: Box::default(), account: None, label: String::new(), name: String::new(), email: String::new(),
            create_key: true, upload: true, key: 0, private_key: String::new(), public_key: None,
        }
    }

    /// GitHub answered: the account fills the form.
    pub(super) fn confirm(&mut self, profile: &GitHubProfile) {
        if self.account.as_ref() == Some(&profile.login) { return; }
        self.account = Some(profile.login.clone());
        self.name = if profile.name.is_empty() { &profile.login } else { &profile.name }.to_string();
        self.emails = profile.emails.iter().filter(|email| **email != profile.noreply).cloned().collect();
        self.noreply = profile.noreply.clone();
        self.email = if profile.private && !profile.noreply.is_empty() { &profile.noreply } else { self.emails.first().unwrap_or(&profile.noreply) }.to_string();
    }

    fn draft(&self, login: Option<&str>) -> Option<GitHubIdentityDraft> {
        let (name, email) = (self.name.trim(), self.email.trim());
        let typed = email.split_once('@').is_some_and(|(user, host)| !user.is_empty() && !host.is_empty());
        let pasted = login.is_none() && self.key == 1;
        if name.is_empty() || !typed || pasted && !self.private_key.contains("PRIVATE KEY") { return None; }
        let key = match login {
            Some(_) if self.create_key => GitKeyChoice::Create,
            None if self.key == 0 => GitKeyChoice::Create,
            None if pasted => GitKeyChoice::Paste(self.private_key.clone()),
            _ => GitKeyChoice::None,
        };
        Some(GitHubIdentityDraft { login: login.map(Into::into), name: name.into(), email: email.into(), label: self.label.trim().into(), key, upload: self.create_key && self.upload })
    }
}

pub(super) struct ImportForm {
    found: Option<Result<GitImport, Error>>,
    picked: Vec<bool>,
    default: usize,
}

impl GitIdentity {
    fn verified(&self) -> bool { self.github.as_ref().is_none_or(|github| github.noreply == self.email || github.verified_emails.contains(&self.email)) }
    fn connected(&self) -> bool { self.github.as_ref().is_some_and(|github| github.connected) }
    fn on_github(&self) -> bool { self.key.as_ref().is_some_and(|key| key.on_github) }
}

/// The line under an identity's name.
struct Facts<'a>(&'a GitIdentity);

impl fmt::Display for Facts<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let row = self.0;
        write!(f, "commits as {}", row.email)?;
        if row.default { f.write_str(" · default")?; }
        if let Some(github) = &row.github { write!(f, " · @{} · {}", github.login, if github.connected { "shared with enrolled machines" } else { "GitHub disconnected" })?; }
        if !row.verified() { f.write_str(" · not verified")?; }
        if row.key.is_none() { f.write_str(" · no key")?; }
        if row.key.is_some() && row.github.is_some() && !row.on_github() { f.write_str(" · key not on GitHub")?; }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item { Copy, Default, SignIn, Aliases, Disconnect, Upload, CreateKey, Separator, Delete }

impl Settings {
    /// The Vault's Git rows. Whether anything is shown.
    pub(super) fn draw_git(&mut self, ui: &mut Ui, ledger: Ledger) {
        let rows = match &self.panes.git {
            None => return,
            Some(Err(error)) if error.kind == ErrorKind::NeedsUpdate => { ledger.row(ui, "git-update", "Git identities need an update of this machine.", None, Slot::None, ""); return; }
            Some(Err(error)) if error.kind == ErrorKind::Status(403) => { ledger.row(ui, "git-owner", "Only the gateway owner can manage git identities.", None, Slot::None, ""); return; }
            Some(Err(error)) => {
                if ledger::load_error(ui, "git identities", error) { self.action = Some(Action::Read); }
                return;
            }
            Some(Ok(rows)) => rows,
        };
        for row in rows {
            ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                let copied = row.key.is_some() && self.open.just_copied(ui, &row.id);
                let slot = if row.key.is_some() { Slot::Hover(if copied { "Copied" } else { "Copy public key" }) } else { Slot::Empty };
                let hit = ledger.row(ui, "row", &row.label, Some(&Facts(row)), slot, "actions");
                if hit.word { if let Some(key) = &row.key { self.open.copy(ui, &row.id, &key.public_key); } }
                if let Some(at) = hit.more { self.open.menu = Some((Menu::Git(row.id.clone()), at)); }
                if let Some(github) = &row.github {
                    if !github.scopes.is_empty() { ledger.detail(ui, format_args!("Scopes · {}", Joined(&github.scopes, ""))); }
                    if !row.github_ssh_aliases.is_empty() { ledger.detail(ui, format_args!("SSH aliases · {}", Joined(&row.github_ssh_aliases, ""))); }
                    if !row.verified() && !github.noreply.is_empty() && kit::word(ui, "noreply", "Use noreply to show Verified").clicked {
                        self.action = Some(Action::Pane(PaneAction::GitEmail(row.id.clone(), github.noreply.clone())));
                    }
                }
            });
        }
    }

    pub(super) fn git_menu(&mut self, ui: &mut Ui, id: &str, at: Rect) -> bool {
        let Some(row) = self.panes.identity(id) else { return false };
        let (connected, copied) = (row.connected(), self.open.just_copied(ui, id));
        let mut items = Vec::new();
        if row.key.is_some() { items.push((Item::Copy, if copied { "Copied" } else { "Copy public key" })); }
        items.push((Item::Default, if row.default { "Clear default" } else { "Use by default" }));
        items.push((Item::SignIn, if connected { "Update GitHub permissions…" } else { "Sign in to GitHub…" }));
        if row.github.is_some() { items.push((Item::Aliases, "Edit GitHub SSH aliases…")); }
        if connected { items.push((Item::Disconnect, "Disconnect GitHub…")); }
        if row.key.is_some() && connected && !row.on_github() { items.push((Item::Upload, "Add key to GitHub")); }
        if row.key.is_none() { items.push((Item::CreateKey, "Create key")); }
        items.extend([(Item::Separator, ""), (Item::Delete, "Delete…")]);
        let shown: Vec<_> = items.iter().map(|(item, text)| if *item == Item::Delete { MenuItem::new(text).danger() } else { MenuItem::new(text) }).collect();
        let result = kit::menu_grouped(ui, "git-menu", at, true, &format!("{} actions", row.label), &shown, S[1]);
        let Some(chosen) = result.chosen else { return !result.dismissed };
        ui.request_frame();
        let id: Box<str> = id.into();
        self.action = match items[chosen].0 {
            Item::Copy => { if let Some(key) = &row.key { self.open.copy(ui, &id, &key.public_key); } None }
            Item::Default => Some(PaneAction::DefaultGit(if row.default { Box::default() } else { id })),
            Item::SignIn => {
                let scopes = Scopes::new(row.github.as_ref().map_or(&[], |github| &github.scopes));
                self.open.sheet(Sheet::Permissions(PermissionsForm { identity: id, scopes }));
                None
            }
            Item::Aliases => { self.open.sheet(Sheet::Aliases { identity: id, text: row.github_ssh_aliases.join(", ") }); None }
            Item::Disconnect => {
                self.open.ask = Some(Ask {
                    title: "Disconnect GitHub?".into(),
                    body: "Fresh chats stop receiving this GitHub token after the change syncs. Running chats keep it until they restart. You can revoke it on GitHub immediately.".into(),
                    action: "Disconnect", danger: true, remove_key: None, then: Action::Pane(PaneAction::DisconnectGitHub(id)),
                });
                None
            }
            Item::Upload => Some(PaneAction::UploadGitKey(id)),
            Item::CreateKey => Some(PaneAction::CreateGitKey { id, upload: connected }),
            Item::Delete => {
                let uses = match row.uses { 0 => String::new(), 1 => "This also removes 1 binding. ".into(), n => format!("This also removes {n} bindings. ") };
                self.open.ask = Some(Ask {
                    title: format!("Delete “{}”?", row.label), body: format!("{uses}Running chats keep it until they restart."),
                    action: "Delete", danger: true, remove_key: (connected && row.on_github()).then_some(true), then: Action::Pane(PaneAction::DeleteGit { id, remove_key: false }),
                });
                None
            }
            Item::Separator => None,
        }.map(Action::Pane);
        false
    }

    fn github_start(&mut self, ui: &mut Ui, target: GitHubLoginPurpose, scopes: &mut Scopes) -> bool {
        if self.login.is_some() { return self.draw_login(ui, None); }
        let mut cancel = false;
        ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
            scopes.draw(ui);
            ui.row(Node::row().w(Size::Grow).gap(S[1]).justify(pxui::ui::Justify::End), |ui| {
                cancel = ledger::small(ui, "cancel", "Cancel", Level::Edge, false).clicked;
                if ledger::pending(ui, self.open.busy, *ledger::SMALL_CTL, |ui| ledger::small(ui, "github", "Sign in with GitHub", Level::Primary, false).clicked) {
                    (self.open.busy, self.open.error) = (true, None);
                    self.action = Some(Action::Pane(PaneAction::GitHubStart { target: target.clone(), scopes: scopes.chosen() }));
                }
            });
        });
        if let Some(error) = &self.open.error { ledger::refusal(ui, "Couldn't sign GitHub in.", error); }
        cancel
    }

    pub(super) fn permissions_sheet(&mut self, ui: &mut Ui, form: &mut PermissionsForm) -> bool {
        let Some(row) = self.panes.identity(&form.identity) else { return true };
        let title = if row.connected() { "Update GitHub permissions" } else { "Sign in to GitHub" };
        ledger::sheet_head(ui, &format!("{title} for {}", row.label),
            &format!("Sign in again with the permissions below. {} keeps its key and bindings, and every machine gets the new token.", row.label));
        let login = self.login.as_ref().filter(|login| login.state == LoginState::Done).map(|login| login.id.clone());
        let close = self.github_start(ui, GitHubLoginPurpose::Existing(form.identity.clone()), &mut form.scopes);
        if let (Some(login), Some(error)) = (login, &self.open.error) {
            ledger::refusal(ui, "Couldn't attach the GitHub account.", error);
            let (cancel, retry) = ledger::sheet_foot(ui, &self.open, "Cancel", "", true, false);
            if retry { self.send(PaneAction::GitHubAttach { identity: form.identity.clone(), login }); }
            return close || cancel;
        }
        close
    }

    /// Sends the open sheet's request; the sheet waits for its answer.
    pub(super) fn send(&mut self, action: PaneAction) {
        (self.open.busy, self.open.error) = (true, None);
        self.action = Some(Action::Pane(action));
    }

    pub(super) fn aliases_sheet(&mut self, ui: &mut Ui, identity: &str, text: &mut String) -> bool {
        ledger::sheet_head(ui, "GitHub SSH aliases", "Save host aliases once so agents can use them on every enrolled machine.");
        let enter = ledger::form_field(ui, "aliases", text, &Field { name: "Host names separated by commas", placeholder: "github-cx2", grab: self.open.fresh, ..Field::default() });
        if let Some(error) = &self.open.error { ledger::refusal(ui, "Couldn't save SSH aliases.", error); }
        let (cancel, save) = ledger::sheet_foot(ui, &self.open, "Cancel", "Save aliases", true, false);
        if save || enter { self.send(PaneAction::GitAliases(identity.into(), text.split([',', ' ', '\n', '\t']).filter(|name| !name.is_empty()).map(Into::into).collect())); }
        cancel
    }

    pub(super) fn identity_sheet(&mut self, ui: &mut Ui, form: &mut IdentityForm) -> bool {
        ledger::sheet_head(ui, "Add git identity", "CLIs on every machine commit, push and sign as this identity wherever it applies.");
        if let Some(host) = kit::words(ui, "host", "Host", &["GitHub", "Other host"], Some(usize::from(form.other)), *BODY) {
            if form.other != (host == 1) {
                self.drop_login();
                form.other = host == 1;
                (form.account, form.name, form.email) = (None, String::new(), String::new());
            }
        }
        if let Some(key) = &form.public_key {
            ui.label("Add this key to GitLab, or your host, for push and signing.", META.color(TEXT).grow().wrap());
            ui.column(Node::column().w(Size::Grow).pad(S[3]).look(pxui::theme::Look::NONE.fill(ink(SURFACE))), |ui| { ui.label(key, pxui::Label::MONO.size(12.0).line_height(17.4).grow().wrap()); });
            let copied = self.open.just_copied(ui, "new-key");
            let (done, copy) = ledger::sheet_foot(ui, &self.open, "Done", if copied { "Copied" } else { "Copy public key" }, true, false);
            if copy { self.open.copy(ui, "new-key", key); }
            return done;
        }
        if !form.other && form.account.is_none() { return self.github_start(ui, GitHubLoginPurpose::Create, &mut form.scopes); }
        let mut enter = false;
        let login = self.login.as_ref().map(|login| login.id.clone()).filter(|_| !form.other);
        if let Some(account) = &form.account { ledger::done(ui, format_args!("Signed in as @{account}")); }
        let account = form.account.as_ref().map_or_else(|| "GitLab".into(), |account| format!("@{account}"));
        ui.column(Node::column().w(Size::Grow).gap(if phone() { S[5] } else { S[4] }), |ui| {
            enter |= ledger::form_field(ui, "label", &mut form.label, &Field { name: "Label", placeholder: &account, ..Field::default() });
            enter |= ledger::form_field(ui, "name", &mut form.name, &Field { name: "Author name", ..Field::default() });
            if form.other {
                enter |= ledger::form_field(ui, "email", &mut form.email, &Field { name: "Email", email: true, ..Field::default() });
                ledger::labelled(ui, "Key", |ui| if let Some(at) = ledger::popup(ui, "key", "Key", KEYS[form.key], Size::Fit, TEXT) { self.open.menu = Some((Menu::Choice("key".into()), at)); });
            } else {
                ledger::labelled(ui, "Email", |ui| if let Some(at) = ledger::popup(ui, "email", "Email", &form.email, Size::Fit, TEXT) { self.open.menu = Some((Menu::Choice("email".into()), at)); });
                if form.email.is_empty() { ledger::problem(ui, "Add a verified email on GitHub, then sign in again."); }
            }
        });
        if form.other && form.key == 1 {
            ledger::labelled(ui, "Private key", |ui| ledger::area(ui, "private-key", &mut form.private_key, "Private key", "-----BEGIN OPENSSH PRIVATE KEY-----", 4.0, false));
            ledger::note(ui, format_args!("Keys with a passphrase can't be used: agents can't type it."));
        }
        if !form.other {
            ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
                ui.column(Node::column().w(Size::Grow), |ui| {
                    ledger::form_row(ui, None, "Create a key for pushing and signing", Some(&"An ed25519 key that only agents using this identity get."), |ui| {
                        if kit::switch(ui, "create-key", "Create a key for pushing and signing", form.create_key).clicked { form.create_key = !form.create_key; }
                    });
                    ledger::form_row(ui, None, "Add it to GitHub", Some(&"For push and for the Verified badge on commits."), |ui| {
                        ui.disabled(!form.create_key, |ui| if kit::switch(ui, "upload-key", "Add it to GitHub", form.create_key && form.upload).clicked { form.upload = !form.upload; });
                    });
                });
                let machine = self.machine.as_ref().map_or("this machine", |machine| &machine.name);
                ledger::note(ui, format_args!("The GitHub login is stored in the Vault and shared with every machine, like agent sign-ins. It ran on {machine}."));
            });
        }
        if let Some(error) = &self.open.error { ledger::refusal(ui, "Couldn't create the identity.", error); }
        let draft = form.draft(login.as_deref());
        let (cancel, create) = ledger::sheet_foot(ui, &self.open, "Cancel", "Create identity", draft.is_some(), false);
        if let Some(draft) = draft.filter(|_| (create || enter) && !self.open.busy) { self.send(PaneAction::CreateGit(draft)); }
        cancel
    }

    /// A new identity's own key, shown for the person's other host.
    pub fn git_created(&mut self, public_key: Option<Box<str>>) {
        if let (Some(Sheet::Identity(form)), Some(key)) = (&mut self.open.sheet, public_key.filter(|key| !key.is_empty())) {
            if form.other {
                form.public_key = Some(key);
                self.open.busy = false;
                return;
            }
        }
        self.login = None;
        self.finish_sheet(Ok(()));
    }

    pub(super) fn start_import(&mut self) {
        self.open.sheet(Sheet::Import(ImportForm { found: None, picked: Vec::new(), default: 0 }));
        self.action = Some(Action::Pane(PaneAction::ScanGit));
    }

    pub fn git_import_choices(&mut self, found: Result<GitImport, Error>) {
        if let Some(Sheet::Import(form)) = &mut self.open.sheet {
            form.picked = found.as_ref().map_or(Vec::new(), |found| found.rows.iter().map(|row| row.plausible).collect());
            form.found = Some(found);
        }
    }

    pub(super) fn import_sheet(&mut self, ui: &mut Ui, form: &mut ImportForm) -> bool {
        ledger::sheet_head(ui, "Import from machines", "What each machine commits as today, grouped by email. Machines keep their own git settings for your shells and other tools.");
        let mut rescan = false;
        match &mut form.found {
            None => { ui.row(FIT.h_px(*ROW_LIST), |_| {}); }
            Some(Err(error)) => rescan = ledger::load_error(ui, "the machines' git settings", error),
            Some(Ok(found)) => {
                if found.rows.is_empty() {
                    ui.column(Node::column().w(Size::Grow).pad_x(*MARGIN).pad_y(S[7]).gap(S[3]), |ui| {
                        ui.label("Nothing to import", TITLE.weight(600));
                        ui.label("No git name and email were found on the machines that answered.", BODY.color(TEXT2).grow().wrap());
                    });
                } else {
                    ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
                        ledger::form_title(ui, &format!("Found on {} machine{}", found.machines, if found.machines == 1 { "" } else { "s" }));
                        ui.column(Node::column().w(Size::Grow), |ui| {
                            for (row, on) in found.rows.iter().zip(&mut form.picked) {
                                ui.id(pxui::ui::key_of(0, &row.email), |ui| if let Some(at) = candidate(ui, row, on) { self.open.menu = Some((Menu::Choice(row.email.clone()), at)); });
                            }
                        });
                    });
                }
                for (words, names) in [("Offline ·", &found.offline), ("Needs update ·", &found.outdated)] {
                    if !names.is_empty() { kit::banner(ui, words, if words.starts_with('O') { Tone::Info } else { Tone::Warn }, &format!("{words} {}", names.join(", ")), ""); }
                }
                if !found.failed.is_empty() { rescan = kit::banner(ui, "failed", Tone::Warn, &format!("Couldn't scan {}.", found.failed.join(", ")), "Retry"); }
            }
        }
        if rescan {
            form.found = None;
            self.action = Some(Action::Pane(PaneAction::ScanGit));
        }
        let found = form.found.as_ref().and_then(|found| found.as_ref().ok());
        let chosen: Vec<&GitImportCandidate> = found.map_or(Vec::new(), |found| found.rows.iter().zip(&form.picked).filter(|(_, on)| **on).map(|(row, _)| row).collect());
        let first = matches!(&self.panes.git, Some(Ok(rows)) if rows.is_empty());
        form.default = form.default.min(chosen.len().saturating_sub(1));
        if first && chosen.len() > 1 {
            ledger::form_row(ui, None, "Default for agents", Some(&"Used wherever no project picks another."), |ui| {
                if let Some(at) = ledger::popup(ui, "default", "Default for agents", &chosen[form.default].name, Size::Fit, TEXT2) { self.open.menu = Some((Menu::Choice("default".into()), at)); }
            });
        }
        if let Some(error) = &self.open.error { ledger::refusal(ui, "Couldn't import the identities.", error); }
        let text = format!("Import {} {}", chosen.len(), if chosen.len() == 1 { "identity" } else { "identities" });
        let (cancel, import) = ledger::sheet_foot(ui, &self.open, "Cancel", &text, !chosen.is_empty(), false);
        if import {
            let default = first.then(|| chosen[form.default].email.clone());
            let rows = chosen.into_iter().cloned().collect();
            self.send(PaneAction::ImportGit { rows, default });
        }
        cancel
    }

    // The choices of an open sheet's value.
    pub(super) fn choice_menu(&mut self, ui: &mut Ui, key: &str, at: Rect) -> bool {
        let pick = |ui: &mut Ui, items: &[MenuItem<'_>]| kit::menu_grouped(ui, "choice-menu", at, false, "Choices", items, S[1]);
        let result = match &mut self.open.sheet {
            Some(Sheet::Identity(form)) if key == "key" => {
                let items: Vec<_> = KEYS.iter().enumerate().map(|(index, name)| {
                    let item = MenuItem::new(name).selected(index == form.key);
                    if index == 2 { item.shortcut("machine's keys") } else { item }
                }).collect();
                let result = pick(ui, &items);
                form.key = result.chosen.unwrap_or(form.key);
                result
            }
            Some(Sheet::Identity(form)) => {
                let mut items: Vec<_> = form.emails.iter().map(|email| MenuItem::new(email).shortcut("Verified").selected(**email == *form.email)).collect();
                if !form.noreply.is_empty() { items.push(MenuItem::new(&form.noreply).shortcut("Keep my email private").selected(*form.noreply == *form.email)); }
                let result = pick(ui, &items);
                if let Some(index) = result.chosen { form.email = form.emails.get(index).unwrap_or(&form.noreply).to_string(); }
                result
            }
            Some(Sheet::Import(form)) => {
                let Some(Ok(found)) = &mut form.found else { return false };
                if key == "default" {
                    let chosen: Vec<_> = found.rows.iter().zip(&form.picked).filter(|(_, on)| **on).map(|(row, _)| row).collect();
                    let items: Vec<_> = chosen.iter().enumerate().map(|(index, row)| MenuItem::new(&row.name).shortcut(&row.email).selected(index == form.default)).collect();
                    let result = pick(ui, &items);
                    form.default = result.chosen.unwrap_or(form.default);
                    result
                } else {
                    let Some(row) = found.rows.iter_mut().find(|row| row.email.as_ref() == key) else { return false };
                    let items: Vec<_> = row.keys.iter().enumerate().map(|(index, item)| {
                        let shown = MenuItem::new(&item.label).selected(row.key == Some(index));
                        if item.on_github { shown.shortcut("on GitHub") } else { shown }
                    }).collect();
                    let result = pick(ui, &items);
                    row.key = result.chosen.or(row.key);
                    result
                }
            }
            _ => return self.panes.omp_menu(ui, key, at, &mut self.action),
        };
        if result.chosen.is_some() { ui.request_frame(); }
        result.chosen.is_none() && !result.dismissed
    }
}

// One found identity: its switch, name and address, what is known, and its key.
fn candidate(ui: &mut Ui, row: &GitImportCandidate, on: &mut bool) -> Option<Rect> {
    let mut at = None;
    ui.row(Node::row().w(Size::Grow).min_h(*ROW_LIST).pad_y(S[2]).gap(S[4]).align(Align::Center), |ui| {
        ui.column(Node::column().w(Size::Grow), |ui| {
            ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Center), |ui| {
                ui.disabled(row.known, |ui| if kit::switch(ui, "import", &format!("Import {}", row.email), *on).clicked { *on = !*on; });
                let name = pxui::TextSpan::new(0, row.name.len() as u32).weight(500).color(ui.tokens().foreground);
                let who = format!("{} {}", row.name, row.email);
                let node = ui.label(&who, BODY.color(TEXT2).grow().wrap());
                let _ = ui.text_line_box(&node, &who, BODY.color(TEXT2).grow().wrap(), &[name]);
            });
            let mut facts = if row.known { "Already added · ".to_owned() } else { String::new() } + &row.machines.join(", ");
            if let Some(login) = &row.github { facts.push_str(&format!(" · @{login}")); }
            if row.key.is_none() { facts.push_str(if row.locked { " · No importable key" } else { " · No key" }); }
            ui.row(Node::row().w(Size::Grow).padding(Edges::ZERO.l(32.0 + S[2])), |ui| { ui.label(&facts, META.grow().wrap()); });
        });
        if let Some(key) = row.key.and_then(|key| row.keys.get(key)) {
            if row.keys.len() > 1 { at = ledger::popup(ui, "key", &format!("Key for {}", row.email), &key.label, Size::Fit, TEXT2); } else { ui.label(&key.label, *META); }
        }
    });
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_git_facts_accept_the_noreply_address() {
        let mut row = super::super::panes_fixture().git.unwrap().unwrap().remove(0);
        row.email = "other@example.test".into();
        assert!(Facts(&row).to_string().contains("not verified"));
        row.email = "fixture@noreply.example.test".into();
        assert!(!Facts(&row).to_string().contains("not verified"));
        row.key = None;
        assert!(Facts(&row).to_string().ends_with("no key"));
    }

    #[test]
    fn settings_git_scopes_keep_unknown_grants_and_leave_out_the_base_set() {
        let scopes = Scopes::new(&["repo".into(), "workflow".into(), "admin:org".into()]);
        assert_eq!(scopes.chosen(), "workflow admin:org");
        assert_eq!(Scopes::new(&[]).chosen().trim(), "read:packages");
    }

    #[test]
    fn settings_git_creates_the_identity_of_the_confirmed_account() {
        let mut form = IdentityForm::new();
        form.confirm(&GitHubProfile { login: "fixture".into(), emails: vec!["work@example.test".into()], noreply: "f@noreply.example.test".into(), private: true, ..Default::default() });
        let draft = form.draft(Some("login")).unwrap();
        assert_eq!((draft.name.as_ref(), draft.email.as_ref()), ("fixture", "f@noreply.example.test"));
        assert!(matches!(draft.key, GitKeyChoice::Create) && draft.upload);
        form.create_key = false;
        assert!(matches!(form.draft(Some("login")).unwrap(), GitHubIdentityDraft { key: GitKeyChoice::None, upload: false, .. }));
    }
}
