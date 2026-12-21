//! Keep the fallback GitHub compare link scoped to the account, checkout session and branch.
use super::session_git::{web_url, GitResult};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
struct WriteReview<'a> {
    key: [&'a str; 5],
    review: &'a GitResult,
}

#[derive(Deserialize)]
struct ReadReview {
    key: [Box<str>; 5],
    review: GitResult,
}

pub(super) fn write(root: &Path, key: [&str; 5], review: &GitResult) -> io::Result<()> {
    if web_url(&review.url) {
        crate::disk::replace(
            &path(root, &key),
            &serde_json::to_vec(&WriteReview { key, review })?,
        )?;
    }
    Ok(())
}

pub(super) fn read(root: &Path, key: [&str; 5]) -> Option<GitResult> {
    let mut buffer = Vec::new();
    File::open(path(root, &key))
        .ok()?
        .take(8193)
        .read_to_end(&mut buffer)
        .ok()?;
    if buffer.len() > 8192 {
        return None;
    }
    let saved: ReadReview = serde_json::from_slice(&buffer).ok()?;
    (saved.key.iter().map(AsRef::as_ref).eq(key) && web_url(&saved.review.url))
        .then_some(saved.review)
}

fn path(root: &Path, key: &[&str; 5]) -> PathBuf {
    let mut hash = DefaultHasher::new();
    key.hash(&mut hash);
    root.join(format!("{:016x}.json", hash.finish()))
}

#[cfg(test)]
#[test]
fn saved_git_review_link_is_scoped_to_the_gateway_account_session_and_branch() {
    let root = std::env::temp_dir().join(format!("ap-review-link-{}", std::process::id()));
    let key = ["gateway-a", "owner", "peer-a", "session-a", "main"];
    write(
        &root,
        key,
        &GitResult {
            created: false,
            url: "https://github.com/owner/project/compare/main".into(),
        },
    )
    .unwrap();
    assert!(read(&root, key).unwrap().url.ends_with("/main"));
    for (index, word) in [
        (0, "gateway-b"),
        (1, "guest"),
        (2, "peer-b"),
        (3, "session-b"),
        (4, "branch-b"),
    ] {
        let mut other = key;
        other[index] = word;
        assert!(read(&root, other).is_none());
    }
    std::fs::remove_dir_all(root).unwrap();
}
