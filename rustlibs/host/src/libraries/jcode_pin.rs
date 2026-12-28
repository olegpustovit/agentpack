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
}

/// Selected jcode digest for idle host refresh. Hold shared turn admission across
/// this lookup and load_pinned, which still verifies the actual library bytes.
pub fn jcode_pin_sha256() -> Result<String, String> {
    static LAST: Mutex<Option<Selection>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    digest(&mut last, agentpack_home(), crate::install_roots)
}

fn digest(
    last: &mut Option<Selection>,
    home: Option<PathBuf>,
    roots: impl FnOnce() -> io::Result<Vec<PathBuf>>,
) -> Result<String, String> {
    if let Some(cached) = last {
        if cached.home == home
            && cached
                .manifests
                .iter()
                .all(|(path, old)| stamp(path).is_ok_and(|current| current == *old))
        {
            return Ok(cached.sha256.clone());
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
    *last = stable.then(|| Selection {
        home,
        manifests,
        sha256: pin.sha256.clone(),
    });
    Ok(pin.sha256)
}

#[test]
fn refreshes_the_selected_digest_on_upgrade_and_rollback() {
    use super::{release_target, LIBRARY_LOCK, PRODUCT_MANIFEST};
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let target = release_target(std::env::consts::OS, std::env::consts::ARCH);
    let manifest = |hash: &str| {
        json!({"abi_major":1, "libraries":[{
            "name":JCODE, "version":"1.0.0", "sha256":{&target:hash.repeat(64)}
        }]})
    };
    let lock = home.join(LIBRARY_LOCK);
    let publish = |hash: &str| {
        let pending = tempfile::NamedTempFile::new_in(home).unwrap();
        serde_json::to_writer(&pending, &json!({"pins":{JCODE:manifest(hash)}})).unwrap();
        pending.persist(&lock).unwrap();
    };
    let mut last = None;
    let mut lookup = || {
        digest(&mut last, Some(home.to_owned()), || {
            Ok(vec![home.to_owned()])
        })
    };
    fs::write(home.join(PRODUCT_MANIFEST), manifest("a").to_string()).unwrap();
    assert_eq!(lookup().unwrap(), "a".repeat(64));
    publish("b");
    assert_eq!(lookup().unwrap(), "b".repeat(64));
    publish("c");
    assert_eq!(lookup().unwrap(), "c".repeat(64));
    fs::write(&lock, "{").unwrap();
    assert!(lookup().is_err());
    fs::remove_file(lock).unwrap();
    assert_eq!(lookup().unwrap(), "a".repeat(64));
    assert_eq!(
        digest(&mut last, Some(home.to_owned()), || panic!("cache miss")).unwrap(),
        "a".repeat(64)
    );
}
