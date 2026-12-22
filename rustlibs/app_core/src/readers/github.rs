//! GitHub repository discovery runs through the gateway's connected accounts.
use super::{decode, query_value as q};
use crate::client::{Client, Error, Timeout};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Repository {
    pub account: Box<str>,
    pub owner: Box<str>,
    pub name: Box<str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub branch: Box<str>,
}

#[derive(Deserialize)]
pub struct Account {
    pub id: Box<str>,
    pub login: Box<str>,
}

#[derive(Deserialize)]
pub struct Repo {
    pub owner: Box<str>,
    pub name: Box<str>,
    pub default_branch: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct RepoPage {
    pub repos: Vec<Repo>,
    pub next: Option<Box<str>>,
}

#[derive(Deserialize)]
pub struct Branches {
    pub branches: Vec<Box<str>>,
    pub default_branch: Box<str>,
}

#[derive(Deserialize)]
pub struct Checkout {
    pub path: Box<str>,
    pub reuse: bool,
}

impl Client {
    pub fn github_accounts(&mut self) -> Result<Vec<Account>, Error> {
        #[derive(Deserialize)]
        struct Accounts {
            accounts: Option<Vec<Account>>,
        }
        Ok(
            decode::<Accounts>(self.read("/api/github/accounts", None, Timeout::Minute)?)?
                .accounts
                .unwrap_or_default(),
        )
    }

    pub fn github_repos(
        &mut self,
        account: &str,
        query: &str,
        cursor: &str,
    ) -> Result<RepoPage, Error> {
        let path = format!(
            "/api/github/repos?account={}&q={}&cursor={}",
            q(account),
            q(query),
            q(cursor)
        );
        decode(self.read(&path, None, Timeout::Minute)?)
    }

    pub fn github_branches(&mut self, repo: &Repository) -> Result<Branches, Error> {
        let path = format!(
            "/api/github/branches?account={}&owner={}&name={}",
            q(&repo.account),
            q(&repo.owner),
            q(&repo.name)
        );
        decode(self.read(&path, None, Timeout::Minute)?)
    }

    pub fn github_checkout(&mut self, node: &str, repo: &Repository) -> Result<Checkout, Error> {
        let path = format!(
            "/api/github/checkout?owner={}&name={}",
            q(&repo.owner),
            q(&repo.name)
        );
        decode(self.read(&path, Some(node), Timeout::Minute)?)
    }
}

#[cfg(test)]
#[test]
fn launch_github_repository_serializes_account_and_branch() {
    let repo = Repository {
        account: "work".into(),
        owner: "Example".into(),
        name: "Project".into(),
        branch: "feature/new".into(),
    };
    assert_eq!(
        serde_json::to_value(repo).unwrap(),
        serde_json::json!({"account":"work","owner":"Example","name":"Project","branch":"feature/new"})
    );
}
