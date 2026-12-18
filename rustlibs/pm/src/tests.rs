use super::*;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("ap_pm-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("{err}"),
            }
        }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Handle(*mut c_void);
impl Handle {
    fn new() -> Self {
        let mut h = ptr::null_mut();
        assert_eq!(unsafe { ap_pm_open(&mut h) }, ERR_OK);
        Self(h)
    }
    fn call(&self, op: u32, inputs: &[ApBuf]) -> i32 {
        unsafe {
            ap_pm_call(
                self.0,
                op,
                inputs.as_ptr(),
                inputs.len(),
                ptr::null_mut(),
                0,
            )
        }
    }
    fn digest(&self, path: &Path) -> Vec<u8> {
        self.output(OP_PM_DIGEST, path.as_os_str().as_encoded_bytes())
    }
    fn output(&self, op: u32, input: &[u8]) -> Vec<u8> {
        let input = buf(input);
        let mut output = buf(&[]);
        assert_eq!(
            unsafe { ap_pm_call(self.0, op, &input, 1, &mut output, 1) },
            ERR_OK
        );
        let digest = unsafe { bytes(&output).unwrap().to_vec() };
        unsafe {
            ap_pm_free(output);
        }
        digest
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            ap_pm_close(self.0);
        }
    }
}

fn buf(bytes: &[u8]) -> ApBuf {
    ApBuf {
        ptr: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
    }
}

#[test]
fn marketplace_preparation_requires_opt_in() {
    let root = Temp::new();
    fs::create_dir(root.0.join(".claude-plugin")).unwrap();
    fs::write(root.0.join(".claude-plugin/marketplace.json"), b"{}").unwrap();
    let handle = Handle::new();
    let path = root.0.as_os_str().as_encoded_bytes();
    let mode = b"materialize-marketplace";
    let prepare = [buf(path), buf(b""), buf(mode)];
    let normalize = [buf(path), buf(mode)];
    for (op, inputs) in [
        (OP_PM_PREPARE_PROJECT_TREE, prepare.as_slice()),
        (OP_PM_NORMALIZE_TREE, normalize.as_slice()),
    ] {
        for (count, expected) in [
            (inputs.len() - 1, ERR_UNSUPPORTED),
            (inputs.len(), ERR_NEEDS_MARKETPLACE),
        ] {
            let mut out = buf(b"");
            let status = unsafe { ap_pm_call(handle.0, op, inputs.as_ptr(), count, &mut out, 1) };
            assert_eq!(status, expected, "op {op}, {count} inputs");
            assert!(out.ptr.is_null());
        }
    }
}

#[cfg(unix)]
#[test]
fn digest_of_normalized_plugin_is_pinned() {
    use std::os::unix::fs::PermissionsExt;
    let root = Temp::new();
    let manifest = root.0.join(".claude-plugin/plugin.json");
    let source = br#"{"name":"demo","version":"1.2.3","description":"Demo"}"#;
    let mcp = br#"{"mcpServers":{}}"#;
    fs::create_dir(manifest.parent().unwrap()).unwrap();
    fs::write(manifest, source).unwrap();
    fs::write(root.0.join(".mcp.json"), mcp).unwrap();
    let hook = root.0.join("hooks/run.sh");
    fs::create_dir(hook.parent().unwrap()).unwrap();
    fs::write(&hook, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    let expected =
        *b"sha256-tree-v2:b08900c5d141080ed4d47afdf7577f9b1dbe62b672a99a3c292f4ddde18ab5f9";
    let prepared = prepare_tree(&root.0, &expected).unwrap();
    assert_eq!(prepared.kind, PreparedKind::Plugin);
    assert_eq!(prepared.digest, expected);
    assert_eq!(Handle::new().digest(&root.0), expected);
}

#[cfg(unix)]
#[test]
fn prepare_normalizes_contained_vendor_directories() {
    let root = Temp::new();
    let manifest = root.0.join(".claude-plugin/plugin.json");
    fs::create_dir(manifest.parent().unwrap()).unwrap();
    fs::write(manifest, b"{}").unwrap();
    fs::create_dir(root.0.join("vendor")).unwrap();
    std::os::unix::fs::symlink("vendor", root.0.join(".cursor-plugin")).unwrap();
    fs::write(root.0.join(".mcp.json"), b"{}").unwrap();
    std::os::unix::fs::symlink("vendor/mcp-copy.json", root.0.join("mcp.json")).unwrap();
    let prepared = prepare_tree(&root.0, b"").unwrap();
    assert_eq!(prepared.digest.as_slice(), Handle::new().digest(&root.0));
    assert!(root.0.join("vendor/plugin.json").is_file());
    assert_eq!(
        fs::read(root.0.join("vendor/mcp-copy.json")).unwrap(),
        b"{}"
    );
    assert!(root.0.join(".cursor-plugin").is_symlink());

    fs::remove_file(root.0.join(".claude-plugin/plugin.json")).unwrap();
    std::os::unix::fs::symlink(
        "../vendor/claude.json",
        root.0.join(".claude-plugin/plugin.json"),
    )
    .unwrap();
    prepare_tree(&root.0, b"").unwrap();
    assert!(root.0.join("vendor/claude.json").is_file());

    let outside = Temp::new();
    fs::remove_file(root.0.join(".cursor-plugin")).unwrap();
    std::os::unix::fs::symlink(&outside.0, root.0.join(".cursor-plugin")).unwrap();
    let before = Handle::new().digest(&root.0);
    assert!(matches!(
        prepare_tree(&root.0, b""),
        Err(PrepareTreeError::Unsupported)
    ));
    assert_eq!(Handle::new().digest(&root.0), before);
    assert!(!outside.0.join("plugin.json").exists());
}

#[cfg(unix)]
#[test]
fn marketplace_copies_in_order_and_defers_links_before_writing() {
    let catalogue = Temp::new();
    let output = Temp::new();
    for (name, body) in [("low", "lower"), ("high", "higher")] {
        let provider = catalogue.0.join(name);
        fs::create_dir(&provider).unwrap();
        fs::write(provider.join("a"), body).unwrap();
    }
    let providers = [Path::new("low"), Path::new("high")];
    let high = catalogue.0.join("high");
    std::os::unix::fs::symlink("a", high.join("z")).unwrap();
    for sources in [&providers[..], &[Path::new("../low")]] {
        assert!(matches!(
            materialize_marketplace(&catalogue.0, &output.0, sources),
            Err(MarketplaceError::Unsupported)
        ));
        assert_eq!(fs::read_dir(&output.0).unwrap().count(), 0);
    }
    fs::remove_file(high.join("z")).unwrap();
    materialize_marketplace(&catalogue.0, &output.0, &providers).unwrap();
    assert_eq!(fs::read(output.0.join("a")).unwrap(), b"higher");
    assert_eq!(fs::read(catalogue.0.join("low/a")).unwrap(), b"lower");
}

#[cfg(unix)]
#[test]
fn linked_marketplace_bounds_nested_aliases_and_keeps_source_links() {
    use std::os::unix::fs::symlink;

    let catalogue = Temp::new();
    let output = Temp::new();
    let provider = catalogue.0.join("demo");
    let assets = catalogue.0.join("assets");
    fs::create_dir(&provider).unwrap();
    fs::create_dir(&assets).unwrap();
    fs::write(assets.join("item"), b"kept").unwrap();
    symlink("../assets", provider.join("alias")).unwrap();
    symlink("../demo", assets.join("cycle")).unwrap();
    for i in 0..8 {
        let target = if i == 7 {
            "item".to_owned()
        } else {
            format!("hop{}", i + 1)
        };
        symlink(target, assets.join(format!("hop{i}"))).unwrap();
    }
    let sources = &[Path::new("demo")];
    assert!(matches!(
        materialize_linked_marketplace(&catalogue.0, &output.0, sources),
        Err(MarketplaceError::Unsupported)
    ));
    assert_eq!(fs::read_dir(&output.0).unwrap().count(), 0);
    fs::remove_file(assets.join("hop0")).unwrap();
    materialize_linked_marketplace(&catalogue.0, &output.0, sources).unwrap();
    assert_eq!(fs::read(output.0.join("alias/hop1")).unwrap(), b"kept");
    assert!(!output.0.join("alias/cycle").exists());
    assert!(fs::symlink_metadata(provider.join("alias"))
        .unwrap()
        .is_symlink());
}

#[test]
fn prepare_project_requests_metadata_and_reports_digest_mismatch() {
    let root = Temp::new();
    fs::write(root.0.join("agentpack.toml"), b"name = 'demo'\n").unwrap();
    fs::write(root.0.join(".mcp.json"), b"{}").unwrap();
    let handle = Handle::new();
    let before = handle.digest(&root.0);
    assert!(matches!(
        prepare_tree(&root.0, b""),
        Err(PrepareTreeError::Unsupported)
    ));
    assert!(matches!(
        prepare_tree_with_project(&root.0, b"", None),
        Err(PrepareTreeError::NeedsProjectManifest)
    ));
    assert_eq!(handle.digest(&root.0), before);
    let project = ProjectMetadata {
        name: "demo",
        version: "0.0.1",
        description: "",
    };
    let Err(PrepareTreeError::Mismatch(prepared)) =
        prepare_tree_with_project(&root.0, &before, Some(project))
    else {
        panic!("the lock digest must be checked after project materialization");
    };
    assert_eq!(prepared.kind, PreparedKind::Plugin);
    assert_eq!(handle.digest(&root.0), prepared.digest);
    assert_eq!(fs::read(root.0.join("mcp.json")).unwrap(), b"{}");
}

#[cfg(unix)]
#[test]
fn digest_sorts_raw_paths_across_threads() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, thread};

    let parent = Temp::new();
    // APFS requires valid UTF-8 filenames. Keep raw invalid-byte coverage elsewhere.
    let (root_name, leaf_name): (&[u8], &[u8]) = if cfg!(target_os = "macos") {
        ("界".as_bytes(), "雪".as_bytes())
    } else {
        (&[255], &[254])
    };
    let root = parent.0.join(OsStr::from_bytes(root_name));
    let nested = root.join("a");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join(OsStr::from_bytes(leaf_name)), b"nested").unwrap();
    fs::write(root.join("a.txt"), b"sibling").unwrap();
    let nested_path = [b"a/".as_slice(), leaf_name].concat();
    let expected = tree_files_digest(&[
        TreeFile {
            path: b"a.txt",
            data: b"sibling",
            executable: false,
        },
        TreeFile {
            path: &nested_path,
            data: b"nested",
            executable: false,
        },
    ]);
    let handle = Handle::new();
    let address = handle.0 as usize;
    thread::scope(|scope| {
        for _ in 0..4 {
            let root = &root;
            scope.spawn(move || {
                let root = buf(root.as_os_str().as_encoded_bytes());
                let mut out = buf(&[]);
                unsafe {
                    assert_eq!(
                        ap_pm_call(address as *mut c_void, OP_PM_DIGEST, &root, 1, &mut out, 1),
                        ERR_OK
                    );
                    assert_eq!(bytes(&out).unwrap(), expected);
                    ap_pm_free(out);
                }
            });
        }
    });
}

#[test]
fn digest_keeps_deep_tree_order_and_paths() {
    let root = Temp::new();
    let relative = format!("{}main", "d/".repeat(35));
    let file = root.0.join(&relative);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, b"deep").unwrap();
    fs::write(root.0.join("z-last"), b"last").unwrap();
    let expected = tree_files_digest(&[
        TreeFile {
            path: relative.as_bytes(),
            data: b"deep",
            executable: false,
        },
        TreeFile {
            path: b"z-last",
            data: b"last",
            executable: false,
        },
    ]);
    assert_eq!(Handle::new().digest(&root.0), expected);
}

const LOCK: &str = "lockfile_version = 3\n\
[[packages]]\n\
kind = 'plugin'\n\
url = 'https://github.com/acme/demo'\n\
owner = 'ACME'\n\
repo = 'Demo'\n\
path = 'plugins/demo'\n\
commit = ' ABCDEF ' # normalized when computing the key\n\
cache_key = 'eebc115e14241e315fb57e853be1c77e0488b1af9ef00889a3c71a9852761865'\n\
content_hash = 'sha256-tree-v2:b08900c5d141080ed4d47afdf7577f9b1dbe62b672a99a3c292f4ddde18ab5f9'\n";

#[test]
fn valid_lock() {
    let h = Handle::new();
    assert_eq!(h.call(OP_PM_LOCK_CHECK, &[buf(LOCK.as_bytes())]), ERR_OK);
}

#[test]
fn rejects_edited_commit() {
    let tampered = LOCK.replace("ABCDEF", "123456");
    assert_eq!(
        Handle::new().call(OP_PM_LOCK_CHECK, &[buf(tampered.as_bytes())]),
        ERR_FAILED
    );
}

#[test]
fn verifies_cache_bytes_on_every_call() {
    let root = Temp::new();
    let file = root.0.join("data");
    fs::write(&file, b"data").unwrap();
    let h = Handle::new();
    let digest = h.digest(&root.0);
    let input = [buf(root.0.as_os_str().as_encoded_bytes()), buf(&digest)];
    assert_eq!(h.call(OP_PM_CACHE_VERIFY, &input), ERR_OK);
    fs::write(&file, b"edit").unwrap();
    assert_eq!(h.call(OP_PM_CACHE_VERIFY, &input), ERR_CACHE_MISMATCH);
    fs::remove_dir_all(&root.0).unwrap();
    assert_eq!(h.call(OP_PM_CACHE_VERIFY, &input), ERR_FAILED);
}

#[cfg(unix)]
#[test]
fn hashes_link_target_text() {
    let root = Temp::new();
    fs::write(root.0.join("target"), b"data").unwrap();
    std::os::unix::fs::symlink("target", root.0.join("alias")).unwrap();
    assert_eq!(
        Handle::new().digest(&root.0),
        b"sha256-tree-v2:6c4283b7a670e9eaba31c7e9828143499ccdee636728670068f58354305dac98"
    );
}
