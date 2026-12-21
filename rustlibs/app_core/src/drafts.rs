//! Composer drafts saved to the app's local data directory on backgrounding.

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub enum Target {
    Session {
        node: Box<str>,
        session: Box<str>,
    },
    Crew {
        thread: Option<Box<str>>,
        agent: Option<Box<str>>,
    },
}

#[derive(Deserialize, Serialize)]
struct Draft {
    gateway: Box<str>,
    account: Box<str>,
    target: Target,
    text: Box<str>,
}

pub struct Drafts {
    path: PathBuf,
    gateway: Box<str>,
    drafts: Vec<Draft>,
    dirty: bool,
}

impl Drafts {
    pub fn open(directory: &Path, gateway: &str) -> io::Result<Self> {
        let path = directory.join("composer-drafts.json");
        let drafts = match File::open(&path) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            gateway: gateway.into(),
            drafts,
            dirty: false,
        })
    }

    pub fn get(&self, account: &str, target: &Target) -> Option<&str> {
        self.drafts
            .iter()
            .find(|draft| {
                draft.gateway == self.gateway
                    && &*draft.account == account
                    && &draft.target == target
            })
            .map(|draft| &*draft.text)
    }

    pub fn update(&mut self, account: &str, target: Target, text: &str) {
        if self.get(account, &target).unwrap_or_default() == text {
            return;
        }
        self.drafts.retain(|draft| {
            draft.gateway != self.gateway || &*draft.account != account || draft.target != target
        });
        if !text.is_empty() {
            self.drafts.push(Draft {
                gateway: self.gateway.clone(),
                account: account.into(),
                target,
                text: text.into(),
            });
        }
        self.dirty = true;
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&self.drafts)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        crate::disk::replace(&self.path, &bytes)?;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn drafts_are_retained_and_scoped_to_the_gateway_account_and_chat() {
    let directory = std::env::temp_dir().join(format!("ap-composer-drafts-{}", std::process::id()));
    let target = Target::Session {
        node: "desk".into(),
        session: "chat".into(),
    };
    let mut drafts = Drafts::open(&directory, "https://first.example").unwrap();
    let another = Target::Crew {
        thread: Some("thread".into()),
        agent: None,
    };
    drafts.update("owner", target.clone(), "draft");
    drafts.update("owner", another.clone(), "another draft");
    assert_eq!(
        Drafts::open(&directory, "https://first.example")
            .unwrap()
            .get("owner", &target),
        None
    );
    drafts.flush().unwrap();
    let other = Drafts::open(&directory, "https://other.example").unwrap();
    assert_eq!(other.get("owner", &target), None);
    let mut restored = Drafts::open(&directory, "https://first.example").unwrap();
    assert_eq!(restored.get("guest", &target), None);
    assert_eq!(restored.get("owner", &target), Some("draft"));
    assert_eq!(restored.get("owner", &another), Some("another draft"));
    restored.update("owner", target.clone(), "");
    restored.flush().unwrap();
    assert_eq!(
        Drafts::open(&directory, "https://first.example")
            .unwrap()
            .get("owner", &target),
        None
    );
    std::fs::remove_dir_all(directory).unwrap();
}
