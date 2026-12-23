//! The messages sent before in each project, which ↑ in an empty composer goes back to in any of its chats.
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::path::Path;

/// Of one project; and how many projects.
const KEPT: usize = 50;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct Project {
    pub account: Box<str>,
    pub node: Box<str>,
    pub directory: Box<str>,
}

/// When it was sent, in Unix milliseconds, and its text.
pub type Sent = (i64, Box<str>);

fn load(path: &Path) -> Vec<(Project, Vec<Sent>)> {
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// What was sent in `project`, newest first.
pub fn sent(path: &Path, project: &Project) -> Vec<Sent> {
    load(path).into_iter().find(|(known, _)| known == project).map(|(_, sent)| sent).unwrap_or_default()
}

/// Puts `text` first of what was sent in `project`.
pub fn remember(path: &Path, project: Project, at: i64, text: Box<str>) -> std::io::Result<()> {
    // Every copy of the app adds to this file, so one reads and replaces it at a time.
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = OpenOptions::new().write(true).create(true).truncate(false).open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut all = load(path);
    let mut kept = all.iter().position(|(known, _)| *known == project).map(|index| all.remove(index).1).unwrap_or_default();
    kept.retain(|(_, known)| *known != text);
    kept.insert(0, (at, text));
    kept.truncate(KEPT);
    all.insert(0, (project, kept));
    all.truncate(KEPT);
    crate::disk::replace(path, &serde_json::to_vec(&all)?)
}

#[cfg(test)]
#[test]
fn a_copy_waits_for_another_that_is_writing_and_keeps_its_message() {
    let path = std::env::temp_dir().join(format!("ap-recall-copies-{}/sent.json", std::process::id()));
    let project = Project { account: "owner".into(), node: "desk".into(), directory: "/a".into() };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // Another copy is between reading the file and replacing it.
    let other = std::fs::File::create(path.with_extension("lock")).unwrap();
    other.lock().unwrap();
    let writer = std::thread::spawn({
        let (path, project) = (path.clone(), project.clone());
        move || remember(&path, project, 2, "two".into())
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    let theirs: Vec<(Project, Vec<Sent>)> = vec![(project.clone(), vec![(1, "one".into())])];
    crate::disk::replace(&path, &serde_json::to_vec(&theirs).unwrap()).unwrap();
    drop(other);
    writer.join().unwrap().unwrap();
    assert_eq!(sent(&path, &project), [(2, "two".into()), (1, "one".into())]);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[cfg(test)]
#[test]
fn a_project_keeps_each_message_once_newest_first() {
    let path = std::env::temp_dir().join(format!("ap-recall-{}/sent.json", std::process::id()));
    let project = |directory: &str| Project { account: "owner".into(), node: "desk".into(), directory: directory.into() };
    for (at, text) in [(1, "one"), (2, "two"), (3, "one")] { remember(&path, project("/a"), at, text.into()).unwrap(); }
    assert_eq!(sent(&path, &project("/a")), [(3, "one".into()), (2, "two".into())]);
    assert!(sent(&path, &project("/b")).is_empty());
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
