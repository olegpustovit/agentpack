use super::{files, SelectedEnvironment};
use std::{path::Path, time::UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Environment {
    binary: String,
    stamp: String,
    digest: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<String>,
}

/// Save the selected packages and return a reload notice when the same launcher selects a new set.
pub fn record_launch_environment(
    dir: &Path,
    stamp: &str,
    selected: &SelectedEnvironment,
) -> Result<Option<String>> {
    let binary = crate::program()?;
    let meta = binary.metadata()?;
    let environment = Environment {
        binary: format!(
            "{}:{}:{}",
            binary.display(),
            meta.len(),
            meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos()
        ),
        stamp: stamp.to_owned(),
        digest: selected.digest.clone(),
        items: selected.items.clone(),
    };
    let path = dir.join("environment");
    let previous: Environment = files::read_regular_up_to(&path, 4 << 20)?
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default();
    let changed = previous.binary == environment.binary
        && !previous.digest.is_empty()
        && previous.digest != environment.digest;
    files::write_private(&path, &serde_json::to_vec(&environment)?)?;
    Ok(changed.then(|| reload_notice(&previous.items, &environment.items)))
}

fn reload_notice(before: &[String], after: &[String]) -> String {
    let mut changes = Vec::new();
    for item in after.iter().filter(|item| !before.contains(item)) {
        changes.push(if item.ends_with(" connected") {
            item.to_owned()
        } else {
            format!("+{item}")
        });
    }
    for item in before.iter().filter(|item| !after.contains(item)) {
        changes.push(match item.strip_suffix(" connected") {
            Some(name) => format!("{name} disconnected"),
            None => format!("−{item}"),
        });
    }
    if changes.is_empty() {
        "Reloaded".into()
    } else {
        format!("Reloaded: {}", changes.join(", "))
    }
}

#[test]
fn report_selected_changes_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let record = |stamp: &str, digest: &str, items: &[&str]| {
        record_launch_environment(
            dir.path(),
            stamp,
            &SelectedEnvironment {
                digest: digest.repeat(64),
                items: items.iter().map(|s| s.to_string()).collect(),
            },
        )
    };
    let old = ["edit", "shared", "docs connected"];
    assert_eq!(record("first", "a", &old)?, None);
    assert_eq!(record("rechecked", "a", &old)?, None);
    assert_eq!(
        record("changed", "b", &["shared", "view", "files connected"])?.as_deref(),
        Some("Reloaded: +view, files connected, −edit, docs disconnected")
    );
    assert_eq!(
        record("changed-again", "c", &["shared", "view", "files connected"])?.as_deref(),
        Some("Reloaded")
    );
    Ok(())
}
