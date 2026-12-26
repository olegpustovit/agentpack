use super::{Target, decode, encode};
use crate::client::{Client, Error, ErrorKind, Timeout};
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::http::Method;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Artifacts {
    pub items: Vec<Item>,
    pub extracted: Vec<Receipt>,
    pub extraction: Extraction,
    pub duplicate_check: Option<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Extraction {
    pub allowed: bool,
    pub reason: Option<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: Box<str>,
    pub kind: Box<str>,
    pub name: Box<str>,
    pub content_hash: Option<Box<str>>,
    pub blockers: Vec<Blocker>,
    pub duplicates: Vec<Duplicate>,
    pub saved: Vec<Saved>,
}

#[derive(Deserialize)]
pub struct Blocker {
    pub path: Box<str>,
    pub target: Option<Box<str>>,
}

#[derive(Deserialize)]
pub struct Duplicate {
    pub module: Box<str>,
    #[serde(rename = "match")]
    pub kind: Box<str>,
}

#[derive(Clone, Deserialize)]
pub struct Saved {
    pub id: Box<str>,
    pub name: Box<str>,
    pub revision: Box<str>,
    pub state: Box<str>,
}

#[derive(Deserialize)]
pub struct Receipt {
    pub id: Box<str>,
    pub name: Box<str>,
}

#[derive(Clone)]
pub struct Selection {
    pub items: Vec<(Box<str>, Box<str>)>,
    pub name: Box<str>,
    pub saved: Option<Saved>,
    pub operation: Option<Box<str>>,
}

#[derive(Clone)]
pub struct PutBackReview {
    receipt: Box<str>,
    operation: Box<str>,
    digest: Box<str>,
}

pub enum ArtifactAction {
    List,
    Save(Selection),
    ReviewMove(Selection),
    Move {
        selection: Selection,
        digest: Box<str>,
    },
    RetryMove { selection: Selection, digest: Box<str> },
    PutBack(Box<str>),
    ApplyPutBack(PutBackReview),
    RetryPutBack(PutBackReview),
}

pub enum ArtifactReply {
    List(Artifacts),
    RefreshFailed(Error),
    ReadFailed,
    Review {
        selection: Selection,
        digest: Box<str>,
        paths: Vec<Box<str>>,
    },
}

#[derive(Deserialize)]
struct Preview {
    preview_digest: Box<str>,
    paths: Vec<Box<str>>,
}

const PUT_BACK: &str = "/api/projects/artifacts/put-back";

impl Client {
    pub fn preview_put_back(&mut self, place: &Target, receipt: &str) -> Result<PutBackReview, Error> {
        let operation = crate::intents::new_id().map_err(|_| ErrorKind::Storage)?;
        let operation = crate::intents::id_hex(operation);
        let body = json!({"directory":place.directory,"receipt":receipt,"operation_id":operation});
        let preview: Preview = decode(self.project_request(place, Method::POST, PUT_BACK, body)?)?;
        if preview.preview_digest.is_empty() {
            return Err(ErrorKind::InvalidResponse.into());
        }
        Ok(PutBackReview { receipt: receipt.into(), operation: operation.into(), digest: preview.preview_digest })
    }

    fn put_back_committed(&mut self, place: &Target, review: &PutBackReview) -> Result<bool, Error> {
        #[derive(Deserialize)]
        struct Outcome { restored: bool }

        let path = place.path(&format!("{PUT_BACK}?receipt={}&operation_id={}&preview_digest={}",
            encode(&review.receipt), encode(&review.operation), encode(&review.digest)));
        let body = self.read(&path, Some(&place.machine), Timeout::Default)?;
        Ok(decode::<Outcome>(body)?.restored)
    }

    pub fn project_artifacts(
        &mut self,
        place: &Target,
        action: ArtifactAction,
    ) -> Result<ArtifactReply, Error> {
        let action = match action {
            ArtifactAction::PutBack(receipt) => ArtifactAction::ApplyPutBack(self.preview_put_back(place, &receipt)?),
            action => action,
        };
        let extract = "/api/projects/artifacts/extract";
        let wrote = !matches!(&action, ArtifactAction::List);
        let retrying_move = matches!(&action, ArtifactAction::RetryMove { .. });
        let retrying_put_back = matches!(&action, ArtifactAction::RetryPutBack(_));
        match action {
            ArtifactAction::List => {}
            ArtifactAction::Save(mut selection) => {
                let body = edit(place, &mut selection)?;
                self.project_write(place, Method::POST, "/api/library/packages", body)?;
            }
            ArtifactAction::ReviewMove(mut selection) => {
                let body = edit(place, &mut selection)?;
                let preview: Preview =
                    decode(self.project_request(place, Method::POST, extract, body)?)?;
                if preview.preview_digest.is_empty() {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                return Ok(ArtifactReply::Review {
                    selection,
                    digest: preview.preview_digest,
                    paths: preview.paths,
                });
            }
            ArtifactAction::Move { mut selection, digest } | ArtifactAction::RetryMove { mut selection, digest } => {
                let Some(operation) = selection.operation.clone().filter(|id| !id.is_empty() && !digest.is_empty()) else {
                    return Err(ErrorKind::InvalidResponse.into());
                };
                if retrying_move {
                    let rows = self.artifact_inventory(place)?;
                    if rows.extracted.iter().any(|receipt| receipt.id == operation) {
                        return Ok(ArtifactReply::List(rows));
                    }
                }
                let mut body = edit(place, &mut selection)?;
                body["preview_digest"] = json!(digest);
                if let Err(error) = self.project_write(place, Method::POST, extract, body) {
                    if matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(500..=599)) {
                        match self.artifact_inventory(place) {
                            Ok(rows) if rows.extracted.iter().any(|receipt| receipt.id == operation) => return Ok(ArtifactReply::List(rows)),
                            Err(read) if read.kind == ErrorKind::SignedOut => return Err(read),
                            _ => (),
                        }
                    }
                    return Err(error);
                }
            }
            ArtifactAction::PutBack(_) => unreachable!("Put back was prepared above"),
            ArtifactAction::ApplyPutBack(review) | ArtifactAction::RetryPutBack(review) => {
                if !retrying_put_back || !self.put_back_committed(place, &review)? {
                    let body = json!({"directory":place.directory,"receipt":review.receipt,
                        "operation_id":review.operation,"preview_digest":review.digest});
                    if let Err(error) = self.project_write(place, Method::POST, PUT_BACK, body) {
                        if !matches!(error.kind, ErrorKind::Unreachable | ErrorKind::InvalidResponse | ErrorKind::Status(500..=599)) {
                            return Err(error);
                        }
                        match self.put_back_committed(place, &review) {
                            Ok(true) => (),
                            Err(read) if read.kind == ErrorKind::SignedOut => return Err(read),
                            _ => return Err(error),
                        }
                    }
                }
            }
        }
        match self.artifact_inventory(place) {
            Ok(rows) => Ok(ArtifactReply::List(rows)),
            Err(error) if error.kind == ErrorKind::SignedOut => Err(error),
            Err(error) if wrote => Ok(ArtifactReply::RefreshFailed(error)),
            Err(_) => Ok(ArtifactReply::ReadFailed),
        }
    }

    fn artifact_inventory(&mut self, place: &Target) -> Result<Artifacts, Error> {
        let body = self.read(&place.path("/api/projects/artifacts"), Some(&place.machine), Timeout::Minute)?;
        decode(body)
    }
}

fn edit(place: &Target, selection: &mut Selection) -> Result<Value, Error> {
    if selection.items.is_empty()
        || selection
            .items
            .iter()
            .any(|(id, hash)| id.is_empty() || hash.is_empty())
    {
        return Err(ErrorKind::InvalidResponse.into());
    }
    if selection.operation.is_none() {
        let id = crate::intents::new_id().map_err(|_| ErrorKind::Storage)?;
        selection.operation = Some(crate::intents::id_hex(id).into());
    }
    let items = selection
        .items
        .iter()
        .map(|(id, hash)| json!({"id":id,"content_hash":hash}))
        .collect::<Vec<_>>();
    let mut body =
        json!({"directory":place.directory,"operation_id":selection.operation,"items":items});
    if let Some(saved) = &selection.saved {
        body["package_id"] = json!(saved.id);
        body["expected_revision"] = json!(saved.revision);
    } else {
        body["name"] = json!(selection.name);
    }
    Ok(body)
}

#[test]
fn local_item_move_reuses_revision_precondition_and_operation() {
    let target = Target {
        machine: "fixture".into(),
        directory: "/repos/fixture".into(),
    };
    let mut selection = Selection {
        items: vec![("skill:example".into(), "expected-hash".into())],
        name: "".into(),
        operation: None,
        saved: Some(Saved {
            id: "pkg".into(),
            name: "Example".into(),
            revision: "previous".into(),
            state: "changed".into(),
        }),
    };
    let first = edit(&target, &mut selection).unwrap();
    let second = edit(&target, &mut selection).unwrap();
    assert_eq!(first, second);
    assert_eq!(first["items"][0]["content_hash"], "expected-hash");
    assert_eq!(first["expected_revision"], "previous");
    assert_eq!(first["operation_id"].as_str().unwrap().len(), 32);
}
