use app_core::readers::github::{Account, Branches, Checkout, RepoPage, Repository};
use pxui::{Button, Label, PickRow, SearchField, Ui};

use super::choose;

#[derive(Clone, Debug)]
pub enum Request {
    Accounts,
    Repositories {
        account: Box<str>,
        query: Box<str>,
        cursor: Box<str>,
    },
    Checkout(Repository),
}

pub enum Data {
    Accounts(Vec<Account>),
    Repositories(RepoPage, bool),
    Checkout(Branches, Checkout),
}

#[derive(Default)]
pub(super) struct Picker {
    accounts: Vec<Account>,
    account: usize,
    reveal_accounts: bool,
    query: String,
    searched: Box<str>,
    repos: Vec<RepoRow>,
    next: Option<Box<str>>,
    target: Option<Repository>,
    branches: Vec<Box<str>>,
    reveal_branches: bool,
    checkout: Option<Checkout>,
    pub loaded: bool,
    changed: bool,
}

struct RepoRow {
    owner: Box<str>,
    name: Box<str>,
    label: Box<str>,
    default_branch: Box<str>,
}

impl Picker {
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn apply(&mut self, reply: Data) -> Option<Request> {
        match reply {
            Data::Accounts(accounts) => {
                self.accounts = accounts;
                self.loaded = true;
                self.account = 0;
                return self.search(false);
            }
            Data::Repositories(page, append) => {
                if !append {
                    self.repos.clear();
                }
                for repo in page.repos {
                    if self.repos.iter().any(|row| {
                        row.owner.eq_ignore_ascii_case(&repo.owner)
                            && row.name.eq_ignore_ascii_case(&repo.name)
                    }) {
                        continue;
                    }
                    self.repos.push(RepoRow {
                        label: format!("{}/{}", repo.owner, repo.name).into_boxed_str(),
                        owner: repo.owner,
                        name: repo.name,
                        default_branch: repo.default_branch,
                    });
                }
                self.next = page.next.filter(|cursor| !cursor.is_empty());
            }
            Data::Checkout(branches, checkout) => {
                self.branches = branches.branches;
                if let Some(target) = &mut self.target {
                    if !self.branches.contains(&target.branch) {
                        target.branch = branches.default_branch;
                    }
                }
                self.checkout = Some(checkout);
            }
        }
        None
    }

    pub fn start(&self) -> Option<(&Repository, &Checkout)> {
        self.target.as_ref().zip(self.checkout.as_ref())
    }

    fn search(&mut self, more: bool) -> Option<Request> {
        let account = self.accounts.get(self.account)?.id.clone();
        if !more {
            self.searched = self.query.trim().into();
            self.next = None;
            self.target = None;
            self.checkout = None;
        }
        Some(Request::Repositories {
            account,
            query: self.searched.clone(),
            cursor: self.next.clone().unwrap_or_default(),
        })
    }

    pub fn draw(&mut self, ui: &mut Ui) -> Option<Request> {
        let Some(account) = self.accounts.get(self.account) else {
            if self.loaded {
                ui.label("Connect a GitHub account in Vault", Label::CAPTION);
            }
            return None;
        };
        if self.accounts.len() > 1
            && ui
                .button(
                    "github-account",
                    &account.login,
                    &Button::DEFAULT.name("GitHub account"),
                )
                .clicked
        {
            self.reveal_accounts = !self.reveal_accounts;
            self.changed = true;
        }
        if self.reveal_accounts {
            if let Some(index) =
                choose(ui, "github-accounts", "GitHub account", &|_| false, |out| {
                    for row in &self.accounts {
                        out.push(PickRow::new(&row.login));
                    }
                })
            {
                self.account = index;
                self.reveal_accounts = false;
                return self.search(false);
            }
        }
        let query = ui.search_field(
            "github-search",
            &self.query,
            &SearchField::DEFAULT
                .name("Repository search")
                .placeholder("Repository"),
        );
        if let Some(query) = query.changed {
            self.query.clear();
            self.query.push_str(query);
            self.changed = true;
        }
        if ui
            .button("search-repos", "Search GitHub", &Button::DEFAULT)
            .clicked
        {
            return self.search(false);
        }
        if let Some(index) = choose(ui, "github-repos", "Repositories", &|_| false, |out| {
            for row in &self.repos {
                out.push(PickRow::new(&row.label));
            }
        }) {
            let row = &self.repos[index];
            let repo = Repository {
                account: account.id.clone(),
                owner: row.owner.clone(),
                name: row.name.clone(),
                branch: row.default_branch.clone(),
            };
            self.target = Some(repo.clone());
            self.branches.clear();
            self.checkout = None;
            self.reveal_branches = false;
            return Some(Request::Checkout(repo));
        }
        if self.next.is_some()
            && ui
                .button("more-repos", "More repositories", &Button::DEFAULT)
                .clicked
        {
            return self.search(true);
        }
        if let Some(target) = &mut self.target {
            ui.label(&target.name, Label::BODY);
            if !target.branch.is_empty()
                && ui
                    .button(
                        "github-branch",
                        &target.branch,
                        &Button::DEFAULT.name("Branch"),
                    )
                    .clicked
            {
                self.reveal_branches = !self.reveal_branches;
                self.changed = true;
            }
            if self.reveal_branches {
                if let Some(index) = choose(ui, "github-branches", "Branch", &|_| false, |out| {
                    for row in &self.branches {
                        out.push(PickRow::new(row));
                    }
                }) {
                    target.branch = self.branches[index].clone();
                    self.changed = true;
                    self.reveal_branches = false;
                }
            }
        }
        if let Some(checkout) = &self.checkout {
            ui.label(&checkout.path, Label::CAPTION);
            ui.label(
                if checkout.reuse {
                    "Uses the existing checkout. A different branch opens a worktree."
                } else {
                    "Clones on the selected machine."
                },
                Label::CAPTION,
            );
        }
        None
    }
}

#[cfg(any(test, feature = "fixtures"))]
pub(super) fn fixture() -> Picker {
    let mut picker = Picker::default();
    picker.apply(Data::Accounts(vec![Account {
        id: "fixture-identity".into(),
        login: "fixture".into(),
    }]));
    picker.target = Some(Repository {
        account: "fixture-identity".into(),
        owner: "fixture".into(),
        name: "Project".into(),
        branch: "feature/native".into(),
    });
    picker.apply(Data::Checkout(
        Branches {
            branches: vec!["main".into(), "feature/native".into()],
            default_branch: "main".into(),
        },
        Checkout {
            path: "/work/fixture-project".into(),
            reuse: false,
        },
    ));
    picker
}
