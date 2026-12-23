use super::{Project, Target, decode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use crate::conversation::valid_id;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use ureq::http::Method;

const BASE: &str = "/api/library/drafts";

pub fn exact_package_pin(spec: &str) -> bool {
    spec.rsplit_once('@').is_some_and(|(module, commit)| {
        !module.is_empty() && matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

#[derive(Deserialize)]
pub struct Draft {
    pub id: Box<str>,
    pub item: Box<str>,
    pub node: Box<str>,
    pub directory: Box<str>,
    pub reason: Box<str>,
    pub revision: Option<Box<str>>,
    pub pack_id: Option<Box<str>>,
}

#[derive(Deserialize)]
pub struct Review {
    pub draft: Draft,
    pub ready: bool,
    pub folder_match: bool,
    pub reason: Box<str>,
    pub diff: Option<Diff>,
}

#[derive(Deserialize)]
pub struct Diff {
    pub add: Vec<Box<str>>,
    pub update: Vec<Box<str>>,
    pub remove: Vec<Box<str>>,
    pub preview_digest: Option<Box<str>>,
}

impl Review {
    pub fn digest(&self) -> Option<&str> {
        if !self.ready || !self.folder_match { return None; }
        self.diff.as_ref()?.preview_digest.as_deref().filter(|digest| !digest.is_empty())
    }
}

pub enum Action {
    List,
    Save(Box<str>),
    Review(Box<str>),
    Apply { review: Review, restart: bool },
    Discard(Box<str>),
}

pub enum Reply {
    List(Vec<Draft>),
    Review(Review),
    ReviewChanged(Review),
    Applied { id: Box<str>, cleanup: Option<Error>, project: Result<Option<Project>, Error> },
}

impl Client {
    pub fn project_drafts(&mut self, place: &Target, action: Action) -> Result<Reply, Error> {
        let directory = &place.directory;
        let local = Target { machine: "local".into(), directory: directory.clone() };
        let machine = if place.machine.as_ref() == "local" {
            "local"
        } else {
            match self.identity() {
                Ok(identity) if identity.node.id == place.machine => "local",
                Ok(_) => &place.machine,
                Err(error) if error.kind == ErrorKind::NeedsUpdate => &place.machine,
                Err(error) => return Err(error),
            }
        };
        let matches = |draft: &Draft| draft.directory == *directory && draft.node.as_ref() == machine;
        let listing = matches!(action, Action::List);
        match action {
            Action::List => {}
            Action::Save(spec) => {
                if !exact_package_pin(&spec) { return Err(ErrorKind::InvalidResponse.into()); }
                let row = self.project(place)?.filter(|row| row.available && row.error.is_empty() && !row.folder_id.is_empty()).ok_or(ErrorKind::InvalidResponse)?;
                let pins = row.packages.unwrap_or_default().into_iter().map(|pin| {
                    (pin.module, json!({"commit":pin.commit,"cache_key":pin.cache_key,"content_hash":pin.content_hash}))
                }).collect::<BTreeMap<_, Value>>();
                let body = json!({"item":spec,"node":machine,"directory":directory,"reason":"Saved for review","folder_identity":row.folder_id,"expected_pins":pins});
                self.project_write(&local, Method::POST, BASE, body)?;
            }
            Action::Review(id) => {
                return self.review_install_draft(&local, &id, matches).map(Reply::Review);
            }
            Action::Discard(id) => {
                if !valid_id(&id) { return Err(ErrorKind::InvalidResponse.into()); }
                let rows: Vec<Draft> = decode(self.read(BASE, None, Timeout::Default)?)?;
                if !rows.iter().any(|row| row.id == id && matches(row)) { return Err(ErrorKind::InvalidResponse.into()); }
                self.project_write(&local, Method::DELETE, &format!("{BASE}/{id}"), json!({}))?;
            }
            Action::Apply { review, restart } => {
                let digest = review.digest().ok_or(ErrorKind::InvalidResponse)?;
                if !matches(&review.draft) { return Err(ErrorKind::InvalidResponse.into()); }
                let fresh = self.review_install_draft(&local, &review.draft.id, matches)?;
                if fresh.digest() != Some(digest) { return Ok(Reply::ReviewChanged(fresh)); }
                let (path, body) = if let Some(pack) = fresh.draft.pack_id.as_ref() {
                    let revision = fresh.draft.revision.as_deref().filter(|rev| rev.len() == 64 && rev.bytes().all(|byte| byte.is_ascii_hexdigit())).ok_or(ErrorKind::InvalidResponse)?;
                    if !valid_id(pack) { return Err(ErrorKind::InvalidResponse.into()); }
                    (format!("/api/library/agentpacks/{pack}/revisions/{revision}/restore"), json!({"directory":directory,"restart":restart,"preview_digest":digest}))
                } else {
                    ("/api/packages".into(), json!({"directory":directory,"spec":fresh.draft.item,"restart":restart,"preview_digest":digest}))
                };
                match self.project_write(place, Method::POST, &path, body) {
                    Ok(()) => {}
                    Err(error) if error.kind == ErrorKind::Status(409) => {
                        let updated = self.review_install_draft(&local, &fresh.draft.id, matches)?;
                        if updated.digest() != Some(digest) { return Ok(Reply::ReviewChanged(updated)); }
                        return Err(error);
                    }
                    Err(error) => return Err(error),
                }
                let id = fresh.draft.id;
                let error = self.project_write(&local, Method::DELETE, &format!("{BASE}/{id}"), json!({})).err();
                return Ok(Reply::Applied { id, cleanup: error, project: self.project(place) });
            }
        }
        let rows = self.read(BASE, None, Timeout::Default);
        // A gateway without drafts has none.
        if listing && matches!(&rows, Err(error) if error.kind == ErrorKind::NeedsUpdate) { return Ok(Reply::List(Vec::new())); }
        let mut rows: Vec<Draft> = decode(rows?)?;
        rows.retain(matches);
        Ok(Reply::List(rows))
    }

    fn review_install_draft(&mut self, local: &Target, id: &str, matches: impl FnOnce(&Draft) -> bool) -> Result<Review, Error> {
        if !valid_id(id) { return Err(ErrorKind::InvalidResponse.into()); }
        let review: Review = decode(self.project_request(local, Method::POST, &format!("{BASE}/{id}/review"), json!({}))?)?;
        if review.draft.id.as_ref() != id || !matches(&review.draft) { return Err(ErrorKind::InvalidResponse.into()); }
        Ok(review)
    }
}

#[test]
fn draft_apply_requires_a_review_of_the_current_folder_with_a_digest() {
    assert!(!exact_package_pin("github.com/example/package@main"));
    assert!(exact_package_pin("github.com/example/package@0000000000000000000000000000000000000001"));
    let mut review: Review = serde_json::from_value(json!({
        "draft":{"id":"a","item":"fixture","node":"local","directory":"/project","reason":"saved"},
        "ready":true,"folder_match":true,"reason":"ready",
        "diff":{"add":["fixture"],"update":[],"remove":[],"preview_digest":"digest"},
    })).unwrap();
    assert_eq!(review.digest(), Some("digest"));
    review.folder_match = false;
    assert_eq!(review.digest(), None);
    review.folder_match = true;
    review.diff.as_mut().unwrap().preview_digest = None;
    assert_eq!(review.digest(), None);
}
