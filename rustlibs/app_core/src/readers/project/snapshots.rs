use super::{Target, decode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use crate::conversation::valid_id;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use ureq::http::Method;

#[derive(Deserialize)]
pub struct Snapshot {
    pub id: Box<str>,
    pub name: Box<str>,
    #[serde(default)]
    pub heads: Vec<Box<str>>,
}

#[derive(Deserialize)]
pub struct History {
    pub agentpack: Snapshot,
    #[serde(default)]
    pub revisions: Vec<Revision>,
}

#[derive(Deserialize)]
pub struct Revision {
    pub id: Box<str>,
    #[serde(default)]
    pub label: Box<str>,
    pub created_at: Box<str>,
    #[serde(deserialize_with = "lines")]
    pub manifest: Vec<Box<str>>,
    #[serde(deserialize_with = "lines")]
    pub lock: Vec<Box<str>>,
}

fn lines<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Box<str>>, D::Error> {
    Ok(Box::<str>::deserialize(de)?
        .lines()
        .map(Box::from)
        .collect())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Diff {
    pub add: Vec<Box<str>>,
    pub update: Vec<Box<str>>,
    pub remove: Vec<Box<str>>,
    pub preview_digest: Box<str>,
    pub checkout_matches: bool,
}

#[derive(Deserialize)]
pub struct Conflict {
    pub heads: Vec<Box<str>>,
    pub fields: Vec<ConflictField>,
}

#[derive(Deserialize)]
pub struct ConflictField {
    pub path: Box<str>,
    pub name: Box<str>,
    pub values: BTreeMap<Box<str>, Box<str>>,
}

#[derive(Clone)]
pub enum SnapshotAction {
    List,
    History(Box<str>),
    Save {
        name: Box<str>,
        existing: Option<Box<str>>,
    },
    Preview {
        pack: Box<str>,
        revision: Box<str>,
    },
    CheckRestore { pack: Box<str>, revision: Box<str> },
    Restore {
        pack: Box<str>,
        revision: Box<str>,
        digest: Box<str>,
    },
    Conflict(Box<str>),
    Resolve { pack: Box<str>, heads: Vec<Box<str>>, choices: BTreeMap<Box<str>, Box<str>> },
    MovePack { action: PackAction, key: Box<str>, digest: Box<str> },
}

#[derive(Clone, Copy)]
pub enum PackAction {
    Fold,
    Eject,
    UseRepository,
    FoldAgain,
}

pub enum SnapshotReply {
    List(Vec<Snapshot>),
    History(History),
    Preview {
        pack: Box<str>,
        revision: Box<str>,
        diff: Diff,
    },
    Restored,
    Conflict(Conflict),
}

impl Client {
    pub fn project_snapshots(
        &mut self,
        place: &Target,
        action: SnapshotAction,
    ) -> Result<SnapshotReply, Error> {
        self.project_snapshots_with_receipt(place, action, None)
    }

    pub fn project_snapshots_with_receipt(
        &mut self,
        place: &Target,
        action: SnapshotAction,
        id: Option<&str>,
    ) -> Result<SnapshotReply, Error> {
        let node = Some(place.machine.as_ref());
        let root = "/api/library/agentpacks";
        let history = |client: &mut Client, pack: &str| {
            let pack = component(pack)?;
            let mut rows: History =
                decode(client.read(&format!("{root}/{pack}"), node, Timeout::Default)?)?;
            if rows.agentpack.id.as_ref() != pack {
                return Err(ErrorKind::InvalidResponse.into());
            }
            rows.revisions
                .sort_by(|a, b| b.created_at.cmp(&a.created_at));
            Ok(SnapshotReply::History(rows))
        };
        let checking_restore = matches!(&action, SnapshotAction::CheckRestore { .. });
        Ok(match action {
            SnapshotAction::List => {
                SnapshotReply::List(decode(self.read(root, node, Timeout::Default)?)?)
            }
            SnapshotAction::History(pack) => return history(self, &pack),
            SnapshotAction::MovePack { action, key, digest } => {
                if key.is_empty() || digest.is_empty() {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                let action = match action {
                    PackAction::Fold => "fold",
                    PackAction::Eject => "eject",
                    PackAction::UseRepository => "use_repo",
                    PackAction::FoldAgain => "fold_again",
                };
                self.project_request_with_receipt(place, Method::POST, "/api/projects/pack", json!({
                    "directory": place.directory, "key": key, "preview_digest": digest, "action": action,
                }), id)?;
                SnapshotReply::Restored
            }
            SnapshotAction::Conflict(pack) => {
                let path = format!("{root}/{}/conflict", component(&pack)?);
                SnapshotReply::Conflict(decode(self.read(&path, node, Timeout::Default)?)?)
            }
            SnapshotAction::Resolve { pack, heads, choices } => {
                if heads.len() < 2 || choices.is_empty() || choices.values().any(|head| !heads.contains(head)) {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                let path = format!("{root}/{}/resolve", component(&pack)?);
                self.project_request_with_receipt(place, Method::POST, &path, json!({"heads":heads,"choices":choices}), id)?;
                return history(self, &pack);
            }
            SnapshotAction::Save { name, existing } => {
                #[derive(Deserialize)]
                struct Saved {
                    agentpack: Snapshot,
                }
                let body = json!({"directory":place.directory,"name":name,"agentpack_id":existing.as_deref().unwrap_or_default()});
                let saved: Saved =
                    decode(self.project_request(place, Method::POST, root, body)?)?;
                return history(self, &saved.agentpack.id);
            }
            SnapshotAction::Preview { pack, revision } | SnapshotAction::CheckRestore { pack, revision } => {
                let path = format!(
                    "{root}/{}/revisions/{}/restore-preview",
                    component(&pack)?,
                    component(&revision)?
                );
                let diff: Diff = decode(self.read(&place.path(&path), node, Timeout::Default)?)?;
                if diff.preview_digest.is_empty() {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                if checking_restore && diff.checkout_matches {
                    SnapshotReply::Restored
                } else {
                    SnapshotReply::Preview { pack, revision, diff }
                }
            }
            SnapshotAction::Restore {
                pack,
                revision,
                digest,
            } => {
                if digest.is_empty() {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                let path = format!(
                    "{root}/{}/revisions/{}/restore",
                    component(&pack)?,
                    component(&revision)?
                );
                self.project_write(
                    place,
                    Method::POST,
                    &path,
                    json!({"directory":place.directory,"restart":true,"preview_digest":digest}),
                )?;
                SnapshotReply::Restored
            }
        })
    }
}

fn component(value: &str) -> Result<&str, ErrorKind> {
    if valid_id(value) {
        Ok(value)
    } else {
        Err(ErrorKind::InvalidResponse)
    }
}

#[test]
fn snapshot_history_prepares_manifest_lines_and_tolerates_omitted_heads() {
    let rows: History = serde_json::from_str(r#"{"agentpack":{"id":"a","name":"Pack"},"revisions":[{"id":"rev","created_at":"2026-01-01","manifest":"first\nsecond\n","lock":"pins"}]}"#).unwrap();
    assert!(rows.agentpack.heads.is_empty());
    assert_eq!(
        rows.revisions[0]
            .manifest
            .iter()
            .map(|line| line.as_ref())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert!(component("../other").is_err());
}
