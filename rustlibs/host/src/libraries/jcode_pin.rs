use super::{agentpack_home, read_manifest, root_missing, selected_pin, JCODE};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(PartialEq)]
struct Stamp {
    id: (u64, u64),
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

fn stamp(path: &Path) -> io::Result<Option<Stamp>> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound && root_missing(path) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(Stamp {
        #[cfg(unix)]
        id: (meta.dev(), meta.ino()),
        #[cfg(windows)]
        id: crate::platform::staging::identity(&fs::File::open(path)?)?,
        len: meta.len(),
        modified: meta.modified()?,
        #[cfg(unix)]
        changed: (meta.ctime(), meta.ctime_nsec()),
    }))
}

struct Selection {
    home: Option<PathBuf>,
    // Absent higher-priority manifests count too: the first upgrade overrides the bundle.
    manifests: Vec<(PathBuf, Option<Stamp>)>,
    sha256: String,
    version: String,
}

/// Selected jcode digest for idle host refresh. Hold shared turn admission across
/// this lookup and load_pinned, which still verifies the actual library bytes.
pub fn jcode_pin_sha256() -> Result<String, String> {
    lookup(|selection| &selection.sha256)
}

pub fn jcode_pin_version() -> Result<String, String> {
    lookup(|selection| &selection.version)
}

fn lookup(field: impl FnOnce(&Selection) -> &String) -> Result<String, String> {
    static LAST: Mutex<Option<Selection>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    selected(&mut last, agentpack_home(), crate::install_roots, field)
}

fn selected(
    last: &mut Option<Selection>,
    home: Option<PathBuf>,
    roots: impl FnOnce() -> io::Result<Vec<PathBuf>>,
    field: impl FnOnce(&Selection) -> &String,
) -> Result<String, String> {
    if let Some(cached) = last {
        if cached.home == home
            && cached
                .manifests
                .iter()
                .all(|(path, old)| stamp(path).is_ok_and(|current| current == *old))
        {
            return Ok(field(cached).clone());
        }
    }
    let mut manifests = Vec::new();
    let mut stable = true;
    let (_, pin, _) = selected_pin(JCODE, home.clone(), roots, |path| {
        let before = stamp(path)?;
        let result = read_manifest(path);
        // An unrelated upgrade can replace the lock while we read it.
        stable &= stamp(path).is_ok_and(|after| after == before);
        manifests.push((path.to_owned(), before));
        result
    })?;
    let selection = Selection {
        home,
        manifests,
        sha256: pin.sha256,
        version: pin.version,
    };
    let result = field(&selection).clone();
    *last = stable.then_some(selection);
    Ok(result)
}

#[test]
fn refreshes_the_selected_digest_on_upgrade_and_rollback() {
    use super::{release_target, LIBRARY_LOCK, PRODUCT_MANIFEST};
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let target = release_target(std::env::consts::OS, std::env::consts::ARCH);
    let manifest = |hash: &str, version: &str| {
        json!({"abi_major":1, "libraries":[{
            "name":JCODE, "version":version, "sha256":{&target:hash.repeat(64)}
        }]})
    };
    let lock = home.join(LIBRARY_LOCK);
    let publish = |hash: &str, version: &str| {
        let pending = tempfile::NamedTempFile::new_in(home).unwrap();
        serde_json::to_writer(&pending, &json!({"pins":{JCODE:manifest(hash, version)}})).unwrap();
        pending.persist(&lock).unwrap();
    };
    let mut last = None;
    let mut lookup = || {
        let digest = selected(
            &mut last,
            Some(home.to_owned()),
            || Ok(vec![home.to_owned()]),
            |s| &s.sha256,
        );
        let version = selected(
            &mut last,
            Some(home.to_owned()),
            || panic!("cache miss"),
            |s| &s.version,
        );
        (digest, version)
    };
    fs::write(
        home.join(PRODUCT_MANIFEST),
        manifest("a", "0.1.1").to_string(),
    )
    .unwrap();
    let (digest, version) = lookup();
    assert_eq!(digest.unwrap(), "a".repeat(64));
    assert_eq!(version.unwrap(), "0.1.1");
    publish("b", "0.1.2");
    let (digest, version) = lookup();
    assert_eq!(digest.unwrap(), "b".repeat(64));
    assert_eq!(version.unwrap(), "0.1.2");
    publish("c", "0.1.3");
    let (digest, version) = lookup();
    assert_eq!(digest.unwrap(), "c".repeat(64));
    assert_eq!(version.unwrap(), "0.1.3");
    fs::write(&lock, "{").unwrap();
    drop(lookup);
    assert!(selected(
        &mut last,
        Some(home.to_owned()),
        || Ok(vec![home.to_owned()]),
        |s| &s.sha256
    )
    .is_err());
    fs::remove_file(lock).unwrap();
    let digest = selected(
        &mut last,
        Some(home.to_owned()),
        || Ok(vec![home.to_owned()]),
        |s| &s.sha256,
    );
    let version = selected(
        &mut last,
        Some(home.to_owned()),
        || panic!("cache miss"),
        |s| &s.version,
    );
    assert_eq!(digest.unwrap(), "a".repeat(64));
    assert_eq!(version.unwrap(), "0.1.1");
}
