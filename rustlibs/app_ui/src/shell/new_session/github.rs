use app_core::readers::github::{Account, Branches, Checkout, RepoPage, Repository};
use pxui::{PickRow, SearchField, Ui};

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
    /// Owner and name of a repository to clone once the accounts are known.
    clone: Option<(Box<str>, Box<str>)>,
    branches: Vec<Box<str>>,
    reveal_branches: bool,
    checkout: Option<Checkout>,
    pub loaded: bool,
    asked: bool,
    changed: bool,
}

struct RepoRow {
    owner: Box<str>,
    name: Box<str>,
    label: Box<str>,
    detail: Box<str>,
    default_branch: Box<str>,
}

impl Picker {
    /// Looks for repositories named like `query` for the project list, once per change of it.
    pub fn find(&mut self, query: &str) -> Option<Request> {
        if !std::mem::replace(&mut self.asked, true) && !self.loaded { return Some(Request::Accounts); }
        let account = self.accounts.get(self.account)?.id.clone();
        if *self.searched == *query { return None; }
        self.searched = query.into();
        self.next = None;
        Some(Request::Repositories { account, query: query.into(), cursor: "".into() })
    }

    /// The repositories found that are not `known` origins, five at most before a search: place, name, detail.
    pub fn listed<'a>(&'a self, known: impl Fn(&str) -> bool + Clone + 'a) -> impl Iterator<Item = (usize, &'a str, &'a str)> + Clone + 'a {
        let most = if self.searched.is_empty() { 5 } else { usize::MAX };
        self.repos.iter().enumerate().filter(move |(_, row)| !known(&row.label)).take(most).map(|(i, row)| (i, &*row.name, &*row.detail))
    }

    /// Chooses this repository, on its default branch.
    pub fn clone_of(&mut self, owner: &str, name: &str) -> Request {
        self.clone = Some((owner.into(), name.into()));
        self.asked = true;
        self.cloned().unwrap_or(Request::Accounts)
    }

    fn cloned(&mut self) -> Option<Request> {
        // The account the repository is under, else the first.
        let (owner, _) = self.clone.as_ref()?;
        let account = self.accounts.iter().find(|account| account.login.eq_ignore_ascii_case(owner)).or(self.accounts.first())?.id.clone();
        let (owner, name) = self.clone.take()?;
        Some(self.aim(Repository { account, owner, name, branch: "".into() }))
    }

    pub(super) fn chosen(&self) -> Option<super::Ident> {
        self.target.as_ref().map(|repo| super::Ident { name: repo.name.clone(), origin: Some(format!("github.com/{}/{}", repo.owner, repo.name).into()) })
    }

    pub fn choose(&mut self, index: usize) -> Option<Request> {
        let (row, account) = (self.repos.get(index)?, self.accounts.get(self.account)?);
        let repo = Repository {
            account: account.id.clone(),
            owner: row.owner.clone(),
            name: row.name.clone(),
            branch: row.default_branch.clone(),
        };
        Some(self.aim(repo))
    }

    fn aim(&mut self, repo: Repository) -> Request {
        self.target = Some(repo.clone());
        self.branches.clear();
        self.checkout = None;
        self.reveal_branches = false;
        Request::Checkout(repo)
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn apply(&mut self, reply: Data) -> Option<Request> {
        match reply {
            Data::Accounts(accounts) => {
                self.accounts = accounts;
                self.loaded = true;
                self.account = 0;
                return self.cloned().or_else(|| self.search(false));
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
                        detail: format!("GitHub · {}", repo.owner).into_boxed_str(),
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
                ui.label("Connect a GitHub account in Vault", *crate::kit::META);
            }
            return None;
        };
        if self.accounts.len() > 1
            && crate::kit::quiet(ui, "github-account",
                    &account.login)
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
        if crate::kit::quiet(ui, "search-repos", "Search GitHub")
            .clicked
        {
            return self.search(false);
        }
        if let Some(index) = choose(ui, "github-repos", "Repositories", &|_| false, |out| {
            for row in &self.repos {
                out.push(PickRow::new(&row.label));
            }
        }) {
            return self.choose(index);
        }
        if self.next.is_some()
            && crate::kit::quiet(ui, "more-repos", "More repositories")
                .clicked
        {
            return self.search(true);
        }
        if let Some(target) = &mut self.target {
            ui.label(&target.name, *crate::kit::BODY);
            if !target.branch.is_empty()
                && crate::kit::quiet(ui, "github-branch",
                        &target.branch)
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
            ui.label(&checkout.path, *crate::kit::META);
            ui.label(
                if checkout.reuse {
                    "Uses the existing checkout. A different branch opens a worktree."
                } else {
                    "Clones on the selected machine."
                },
                *crate::kit::META,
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
