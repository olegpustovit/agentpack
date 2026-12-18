use ap_abi::*;
use ap_pm::*;
use std::{fs, path::PathBuf, ptr};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn descriptor(bytes: &[u8]) -> ApBuf {
    ApBuf {
        ptr: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
    }
}

#[test]
fn warm_advertised_operations_do_not_allocate() {
    check_warm_operations(false);
    #[cfg(windows)]
    check_warm_operations(true);
}

fn check_warm_operations(raw_windows_names: bool) {
    let mut abi = ap_abi::info();
    let mut handle = ptr::null_mut();
    unsafe {
        assert_eq!(ap_pm_abi(&mut abi), ERR_OK);
        assert_eq!(ap_pm_open(&mut handle), ERR_OK);
    }
    let fixture_name = std::ffi::OsString::from(format!(
        "ap-pm-warm-caps-{}-{raw_windows_names}",
        std::process::id()
    ));
    let provider = std::ffi::OsString::from("demo");
    #[cfg(windows)]
    let (fixture_name, provider) = if raw_windows_names {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        let mut fixture_name = fixture_name;
        let mut provider = provider;
        fixture_name.push(OsString::from_wide(&[0xdcc0]));
        provider.push(OsString::from_wide(&[0xd800]));
        (fixture_name, provider)
    } else {
        (fixture_name, provider)
    };
    let fixture = Fixture(std::env::temp_dir().join(fixture_name));
    let root = fixture.0.join("source");
    let skill = root.join(&provider);
    let provider_path = provider.as_os_str();
    let provider = provider_path.as_encoded_bytes();
    let mut seeds = provider.to_vec();
    seeds.extend_from_slice(b"\0missing");
    let dest = fixture.0.join("destination");
    let project = fixture.0.join("project");
    fs::create_dir_all(&skill).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::create_dir(&project).unwrap();
    fs::write(project.join("agentpack.toml"), b"name = \"demo\"\n").unwrap();
    let content = b"---\nname: demo\n---\n";
    fs::write(skill.join("SKILL.md"), content).unwrap();
    let digest = tree_files_digest(&[TreeFile {
        executable: false,
        path: b"SKILL.md",
        data: content,
    }]);
    #[cfg(windows)]
    if raw_windows_names {
        assert!(root
            .as_os_str()
            .as_encoded_bytes()
            .windows(3)
            .any(|bytes| bytes == [0xed, 0xb3, 0x80]));
        assert!(provider.ends_with(b"\xed\xa0\x80"));
    }
    let root = root.as_os_str().as_encoded_bytes();
    let skill = skill.as_os_str().as_encoded_bytes();
    let destination = dest.as_os_str().as_encoded_bytes();
    let project_path = project.as_os_str().as_encoded_bytes();
    let lock = b"lockfile_version = 2\n[[packages]]\nmodule = 'demo'\nkind = 'plugin'\n";
    let mut staged_roots = b"codex\0".to_vec();
    staged_roots.extend_from_slice(root);
    staged_roots.push(0);
    fs::create_dir(fixture.0.join("source/skills")).unwrap();
    fs::write(project.join("staged.md"), b"content").unwrap();
    fs::hard_link(
        project.join("staged.md"),
        fixture.0.join("source/skills/staged.md"),
    )
    .unwrap();
    #[cfg(windows)]
    if raw_windows_names {
        fs::write(
            fixture.0.join("source/skills").join(provider_path),
            b"raw name",
        )
        .unwrap();
    }
    #[cfg(unix)]
    {
        fs::create_dir(fixture.0.join("source/linked")).unwrap();
        std::os::unix::fs::symlink("../demo/SKILL.md", fixture.0.join("source/linked/alias"))
            .unwrap();
        std::os::unix::fs::symlink("../demo", fixture.0.join("source/linked/dir")).unwrap();
        std::os::unix::fs::symlink("staged.md", fixture.0.join("source/skills/alias")).unwrap();
        for index in 0..50 {
            let target = if index == 49 {
                "staged.md".to_owned()
            } else {
                format!("chain-{}", index + 1)
            };
            std::os::unix::fs::symlink(
                target,
                fixture.0.join(format!("source/skills/chain-{index}")),
            )
            .unwrap();
        }
    }
    let candidate = [0; 33];
    let tied_candidates = [0; 66];
    let mut sized_pins = vec![2];
    for field in [
        b"0de\0mo".as_slice(),
        b"plugin",
        b"",
        b"",
        b"",
        b"\xff",
        b"",
        b"key",
        b"",
    ] {
        sized_pins.extend_from_slice(&(field.len() as u32).to_le_bytes());
        sized_pins.extend_from_slice(field);
    }
    let mut sized_overlay = vec![b'p'];
    for field in [b"de\0mo".as_slice(), b"o", b"r", b"c", b""] {
        sized_overlay.extend_from_slice(&(field.len() as u32).to_le_bytes());
        sized_overlay.extend_from_slice(field);
    }
    let fixtures: &[(u32, &[&[u8]], usize)] = &[
        (OP_PM_STAGE_OVERLAY, &[&sized_overlay, b"\x05\0\0\0de\0mo", b"sized"], 1),
        (OP_PM_LOCK_PINS, &[&sized_pins], 1),
        (OP_PM_MANIFEST_STUBS, &[b"{\"name\":\"A\xff\"}"], 1),
        (OP_PM_DIGEST, &[skill], 1),
        (OP_PM_LOCK_CHECK, &[lock], 0),
        (OP_PM_CACHE_VERIFY, &[skill, &digest], 0),
        (OP_PM_STAGE_FILES, &[skill], 1),
        (OP_PM_STAGE_FILES, &[root, b"plugin"], 1),
        (OP_PM_STAGE_FILES, &[root, b"follow", skill, b"skills/demo"], 1),
        #[cfg(unix)]
        (OP_PM_STAGE_FILES, &[root, b"bare"], 1),
        (OP_PM_ARCHIVE_LINK, &[b"demo/link", b"SKILL.md"], 0),
        (OP_PM_RESOLVE_WAVE, &[b"demo\0next\0demo\0"], 1),
        (OP_PM_RESOLVE_WAVE, &[b"\x02\0\0\0a\0\0\0\0\0\x02\0\0\0a\0", b"sized"], 1),
        (OP_PM_RESOLVE_EDGE, &[b"\x02new", b"old"], 1),
        (OP_PM_ARCHIVE_ENTRY, &[b"\x08demo", b""], 1),
        (
            OP_PM_STAGE_CLASSIFY,
            &[b"skills/a/SKILL.md\0README.md\0", b""],
            1,
        ),
        (OP_PM_STAGE_SNAPSHOT, &[skill], 1),
        (OP_PM_STAGE_SNAPSHOT, &[root, b"metadata"], 1),
        (OP_PM_RESOLVE_CANDIDATE, &[&candidate], 1),
        (OP_PM_RESOLVE_CANDIDATE, &[&tied_candidates, b"first-on-tie"], 1),
        (
            OP_PM_ARCHIVE_PACKAGE_ROOT,
            &[b"demo\0", b"demo/SKILL.md\0"],
            1,
        ),
        (
            OP_PM_ARCHIVE_HEADER,
            &[b"\x08repo/pkg/bin/run", b"pkg", b""],
            1,
        ),
        (
            OP_PM_MANIFEST_STUBS,
            &[br#"{"name":"demo","description":"An example"}"#],
            1,
        ),
        (
            OP_PM_PROJECT_MANIFEST_STUBS,
            &[b"demo", b"1.0.0", b"An example"],
            1,
        ),
        (
            OP_PM_STAGE_OVERLAY,
            &[b"pkey\0owner\0repo\0commit\0demo\0", b"key\0"],
            1,
        ),
        (
            OP_PM_LOCK_PINS,
            &[b"\x010demo\0plugin\0\0\0\0\0\0key\0\0"],
            1,
        ),
        (OP_PM_PREPARE_TREE, &[skill, b""], 1),
        (
            OP_PM_PREPARE_PROJECT_TREE,
            &[project_path, b"", b"demo", b"1.0.0", b"An example"],
            1,
        ),
        (
            OP_PM_PREPARE_PROJECT_TREE,
            &[project_path, b"", b"materialize-marketplace", b"demo\xff", b"1.0.0", b"An example"],
            1,
        ),
        (
            OP_PM_MATERIALIZE_MARKETPLACE,
            &[root, destination, provider],
            1,
        ),
        (
            OP_PM_MATERIALIZE_LINKED_MARKETPLACE,
            &[root, destination, b"linked"],
            1,
        ),
        (
            OP_PM_MATERIALIZE_WINDOWS_LINKS,
            &[root, destination, provider],
            1,
        ),
        (OP_PM_DECODE_PROJECT_LOCK, &[lock], 1),
        (OP_PM_DECODE_PROJECT_LOCK, &[lock, b"project-diagnostics"], 1),
        (
            OP_PM_DECODE_PROJECT_LOCK,
            &[b"lockfile_version = 3\n[[packages]]\ncontent_hash = 'sha256-tree-v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'\n", b"library-snapshot"],
            1,
        ),
        (
            OP_PM_DECODE_PROJECT_MANIFEST,
            &[b"name = ''\n", b"demo\xff", b"project-config"],
            1,
        ),
        (
            OP_PM_DECODE_PROJECT_MANIFEST,
            &[b"NAME = 'demo'\n[MODES.default]\nBASE = 'none'\nextension = true\n", b"demo", b"project-config-diagnostics"],
            1,
        ),
        (
            OP_PM_DECODE_PROJECT_MANIFEST,
            &[
                b"[dependencies]\n'demo.tool' = {path = 'pkg'}\n[modes.default]\n",
                b"definition",
            ],
            1,
        ),
        (
            OP_PM_DECODE_PROJECT_MANIFEST,
            &[
                b"[apps.dev]\nrun = 'echo hello'\n[env]\nAPP_SECRET = {secret = true}\n",
                b"definition",
                b"project-config",
            ],
            1,
        ),
        (OP_PM_NORMALIZE_TREE, &[skill], 1),
        (OP_PM_PEER_ARCHIVE_ENTRY, &[b"\x08demo", b""], 1),
        (
            OP_PM_GIT_REF,
            &[b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tHEAD\n", b"HEAD"],
            1,
        ),
        (
            OP_PM_GITHUB_CACHE_KEY,
            &[b"owner", b"repo", b"path", b"commit"],
            1,
        ),
        (
            OP_PM_GIT_TAGS,
            &[b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\trefs/tags/v1\n"],
            1,
        ),
        (
            OP_PM_GIT_TAGS,
            &[b"\xffA\xc2\x85refs/tags/v\xff\0\n", b"sized"],
            1,
        ),
        (
            OP_PM_GIT_REF,
            &[b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\x0brefs/heads/\xff\n", b"\xff"],
            1,
        ),
        (OP_PM_GITHUB_CACHE_KEY, &[b"\xe1\x80", b"repo", b"p\xff", b" \xffA "], 1),
        (OP_PM_STAGED_MANIFEST, &[project_path, &staged_roots], 1),
        (
            OP_PM_STAGED_MANIFEST,
            &[project_path, &staged_roots, b"metadata"],
            1,
        ),
        (OP_PM_STAGE_SEED, &[root, destination, &seeds], 1),
        #[cfg(unix)]
        (OP_PM_STAGE_SEED, &[root, destination, b"linked"], 1),
    ];
    // High Windows bits advertise platform variants of operations already covered by the table.
    // Bit 34 describes handle lifetime rather than a separate operation.
    let mut remaining = abi.caps & !(1 << 34);
    if cfg!(windows) {
        for (flag, op) in [(1 << 32, OP_PM_DIGEST), (1 << 33, OP_PM_STAGE_FILES)] {
            if abi.caps & flag != 0 {
                assert_ne!(abi.caps & (1 << (op - 1)), 0);
                remaining &= !flag;
            }
        }
    }
    let mut failures = Vec::new();
    for &(op, args, nout) in fixtures {
        let bit = 1 << (op - 1);
        if abi.caps & bit == 0 {
            continue;
        }
        remaining &= !bit;
        let args: Vec<_> = args.iter().map(|bytes| descriptor(bytes)).collect();
        let invoke = || unsafe {
            let mut out = descriptor(b"");
            let status = ap_pm_call(handle, op, args.as_ptr(), args.len(), &mut out, nout);
            ap_pm_free(out);
            status
        };
        let reset_output_tree = || {
            if op == OP_PM_PREPARE_PROJECT_TREE {
                for vendor in [".claude-plugin", ".cursor-plugin", ".codex-plugin"] {
                    fs::remove_dir_all(project.join(vendor)).unwrap();
                }
            }
            if matches!(
                op,
                OP_PM_MATERIALIZE_MARKETPLACE
                    | OP_PM_MATERIALIZE_LINKED_MARKETPLACE
                    | OP_PM_MATERIALIZE_WINDOWS_LINKS
                    | OP_PM_STAGE_SEED
            ) {
                fs::remove_dir_all(&dest).unwrap();
                fs::create_dir(&dest).unwrap();
            }
        };
        assert_eq!(invoke(), ERR_OK, "warm-up op {op}");
        reset_output_tree();
        let before = (ap_pm_alloc_count(), ap_mem::alloc_bytes());
        let status = invoke();
        let measured = (
            ap_pm_alloc_count() - before.0,
            ap_mem::alloc_bytes() - before.1,
        );
        assert_eq!(status, ERR_OK, "op {op}");
        reset_output_tree();
        if measured != (0, 0) {
            failures.push((op, measured));
        }
    }
    unsafe { ap_pm_close(handle) };
    assert_eq!(
        remaining, 0,
        "missing fixtures for capability bits {remaining:#x}"
    );
    assert!(
        failures.is_empty(),
        "warm (op, (allocations, bytes)): {failures:?}"
    );
}
