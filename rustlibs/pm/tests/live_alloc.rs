use ap_abi::{
    ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED, OP_PM_ARCHIVE_HEADER, OP_PM_CACHE_VERIFY,
    OP_PM_DECODE_PROJECT_LOCK, OP_PM_DECODE_PROJECT_MANIFEST, OP_PM_DIGEST, OP_PM_GITHUB_CACHE_KEY,
    OP_PM_GIT_REF, OP_PM_GIT_TAGS, OP_PM_NORMALIZE_TREE, OP_PM_PEER_ARCHIVE_ENTRY,
};
use ap_pm::{
    ap_pm_call, ap_pm_close, ap_pm_free, ap_pm_open, tree_files_digest, ERR_CACHE_MISMATCH,
};
use std::{fs, path::PathBuf, ptr};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn input(data: &[u8]) -> ApBuf {
    ApBuf {
        ptr: data.as_ptr().cast_mut(),
        len: data.len(),
    }
}

#[test]
fn warm_peer_archive_entry_allocates_nothing() {
    let mut handle = ptr::null_mut();
    let inputs = [input(b"2bin/run"), input(b"../scripts/run")];
    unsafe {
        assert_eq!(ap_pm_open(&mut handle), ERR_OK);
        for _ in 0..2 {
            let mut out = input(&[]);
            ap_mem::reset();
            let status = ap_pm_call(
                handle,
                OP_PM_PEER_ARCHIVE_ENTRY,
                inputs.as_ptr(),
                2,
                &mut out,
                1,
            );
            let allocated = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
            assert_eq!(status, ERR_OK);
            assert_eq!(allocated, (0, 0));
            assert_eq!(std::slice::from_raw_parts(out.ptr, out.len), &[3]);
            ap_pm_free(out);
        }
        ap_pm_close(handle);
    }
}

#[test]
fn warm_normalized_vendor_tree_allocates_nothing() {
    let root = std::env::temp_dir().join(format!("ap-pm-vendor-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let mut handle = ptr::null_mut();
    unsafe { assert_eq!(ap_pm_open(&mut handle), ERR_OK) };
    for (index, vendor) in [".cursor-plugin", ".codex-plugin"].into_iter().enumerate() {
        let package = fixture.0.join(index.to_string());
        let manifest_dir = package.join(vendor);
        fs::create_dir_all(&manifest_dir).unwrap();
        fs::write(manifest_dir.join("plugin.json"), br#"{"name":"demo"}"#).unwrap();
        fs::write(package.join(".mcp.json"), b"{}").unwrap();
        let inputs = [input(package.as_os_str().as_encoded_bytes()), input(b"")];
        let mut out = input(&[]);
        for round in 0..2 {
            ap_mem::reset();
            let status = unsafe {
                ap_pm_call(
                    handle,
                    OP_PM_NORMALIZE_TREE,
                    inputs.as_ptr(),
                    1,
                    &mut out,
                    1,
                )
            };
            let allocated = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
            assert_eq!(status, ERR_OK);
            assert!(out.ptr.is_null());
            if round == 1 {
                assert_eq!(allocated, (0, 0), "{vendor}");
            }
        }
        assert!(package.join(".claude-plugin/plugin.json").is_file());
        assert_eq!(fs::read(package.join("mcp.json")).unwrap(), b"{}");
        #[cfg(target_os = "linux")]
        for round in 0..2 {
            let mut out = input(&[]);
            ap_mem::reset();
            let status = unsafe {
                ap_pm_call(
                    handle,
                    ap_abi::OP_PM_PREPARE_TREE,
                    inputs.as_ptr(),
                    2,
                    &mut out,
                    1,
                )
            };
            let allocated = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
            assert_eq!(status, ERR_OK);
            assert_eq!(unsafe { *out.ptr }, 2);
            unsafe { ap_pm_free(out) };
            if round == 1 {
                assert_eq!(allocated, (0, 0), "{vendor}");
            }
        }
    }
    unsafe { ap_pm_close(handle) };
}

#[test]
fn warm_archive_header_allocates_nothing_with_output_space() {
    let inputs = [input(b"\x08repo/pkg/bin/run"), input(b"pkg"), input(b"")];
    let mut handle = ptr::null_mut();
    let mut first = input(&[]);
    let mut second = input(&[]);
    unsafe {
        assert_eq!(ap_pm_open(&mut handle), ERR_OK);
        assert_eq!(
            ap_pm_call(
                handle,
                OP_PM_ARCHIVE_HEADER,
                inputs.as_ptr(),
                3,
                &mut first,
                1
            ),
            ERR_OK
        );
        ap_mem::reset();
        let status = ap_pm_call(
            handle,
            OP_PM_ARCHIVE_HEADER,
            inputs.as_ptr(),
            3,
            &mut second,
            1,
        );
        let allocated = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
        ap_pm_close(handle);
        assert_eq!(status, ERR_OK);
        assert_eq!(allocated, (0, 0));
        assert_ne!(first.ptr, second.ptr);
        for result in [first, second] {
            assert_eq!(
                std::slice::from_raw_parts(result.ptr, result.len),
                &[6, 9, 0, 0, 0, 0, 0, 0, 0]
            );
            ap_pm_free(result);
        }
    }
}

#[test]
fn warm_live_digest_rewalks_and_bounds_allocations() {
    let root = std::env::temp_dir().join(format!("ap-pm-live-alloc-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let directory = fixture.0.join("long-directory-name-for-relative-paths");
    fs::create_dir(&directory).unwrap();
    for i in 0..128 {
        fs::write(directory.join(format!("entry-{i:03}.txt")), b"one").unwrap();
    }
    #[cfg(unix)]
    let link = {
        let link = directory.join("link");
        std::os::unix::fs::symlink("entry-000.txt", &link).unwrap();
        link
    };
    let root = input(fixture.0.as_os_str().as_encoded_bytes());
    let mut handle = ptr::null_mut();
    let mut first = ApBuf {
        ptr: ptr::null_mut(),
        len: 0,
    };
    let mut second = input(&[]);
    unsafe {
        assert_eq!(ap_pm_open(&mut handle), ERR_OK);
        assert_eq!(
            ap_pm_call(handle, OP_PM_DIGEST, &root, 1, &mut first, 1),
            ERR_OK
        );
        ap_pm_close(handle);
        assert_eq!(ap_pm_open(&mut handle), ERR_OK);
        ap_mem::reset();
        let status = ap_pm_call(handle, OP_PM_DIGEST, &root, 1, &mut second, 1);
        let allocations = ap_mem::alloc_count();
        let allocated_bytes = ap_mem::alloc_bytes();
        eprintln!("warm ABI digest: {allocations} allocations, {allocated_bytes} bytes");
        assert_eq!(status, ERR_OK);
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        assert_eq!((allocations, allocated_bytes), (0, 0));
        let expected = std::slice::from_raw_parts(first.ptr, first.len);
        assert_ne!(first.ptr, second.ptr);
        assert_eq!(expected, std::slice::from_raw_parts(second.ptr, second.len));
        ap_pm_free(second);

        let verify = [root, input(expected)];
        let mut verify_handle = ptr::null_mut();
        ap_mem::reset();
        let open_status = ap_pm_open(&mut verify_handle);
        let verify_status = ap_pm_call(
            verify_handle,
            OP_PM_CACHE_VERIFY,
            verify.as_ptr(),
            2,
            ptr::null_mut(),
            0,
        );
        ap_pm_close(verify_handle);
        let verification_allocations = ap_mem::alloc_count();
        let verification_bytes = ap_mem::alloc_bytes();
        eprintln!(
            "warm ABI verify: {verification_allocations} allocations, {verification_bytes} bytes"
        );
        assert_eq!(open_status, ERR_OK);
        assert_eq!(verify_status, ERR_OK);
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        assert_eq!((verification_allocations, verification_bytes), (0, 0));
        #[cfg(unix)]
        {
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink("entry-001.txt", &link).unwrap();
            assert_eq!(
                ap_pm_call(
                    handle,
                    OP_PM_CACHE_VERIFY,
                    verify.as_ptr(),
                    2,
                    ptr::null_mut(),
                    0
                ),
                ERR_CACHE_MISMATCH
            );
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink("entry-000.txt", &link).unwrap();
        }
        fs::write(directory.join("entry-000.txt"), b"two").unwrap();
        assert_eq!(
            ap_pm_call(
                handle,
                OP_PM_CACHE_VERIFY,
                verify.as_ptr(),
                2,
                ptr::null_mut(),
                0
            ),
            ERR_CACHE_MISMATCH
        );
        fs::remove_dir_all(&directory).unwrap();
        let empty_digest = tree_files_digest(&[]);
        let empty = [
            input(fixture.0.as_os_str().as_encoded_bytes()),
            input(&empty_digest),
        ];
        assert_eq!(
            ap_pm_call(
                handle,
                OP_PM_CACHE_VERIFY,
                empty.as_ptr(),
                2,
                ptr::null_mut(),
                0
            ),
            ERR_OK
        );
        assert_eq!(expected.len(), 79);
        assert!(expected.starts_with(b"sha256-tree-v2:"));
        let original: [u8; 79] = expected.try_into().unwrap();
        let transferred = first.ptr.expose_provenance();
        let len = first.len;
        let mut outstanding: [ApBuf; 8] = std::array::from_fn(|_| input(expected));
        for (index, output) in outstanding.iter_mut().enumerate().skip(1) {
            assert_eq!(
                ap_pm_call(handle, OP_PM_DIGEST, &empty[0], 1, output, 1),
                ERR_OK
            );
            assert_eq!(
                std::slice::from_raw_parts(output.ptr, output.len),
                empty_digest
            );
            assert_ne!(output.ptr, first.ptr, "overwrote result at index {index}");
        }
        for (i, output) in outstanding.iter().enumerate() {
            assert!(outstanding[..i].iter().all(|other| other.ptr != output.ptr));
        }
        let mut second = input(&[]);
        ap_mem::reset();
        let status = ap_pm_call(handle, OP_PM_DIGEST, &empty[0], 1, &mut second, 1);
        let _heap = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK);
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        assert_eq!(
            _heap,
            (1, (size_of::<ap_pm::Digest>() + size_of::<usize>()) as u64)
        );
        assert!(outstanding.iter().all(|output| output.ptr != second.ptr));
        assert_eq!(
            std::slice::from_raw_parts(second.ptr, second.len),
            empty_digest
        );
        assert_eq!(std::slice::from_raw_parts(first.ptr, first.len), original);
        ap_pm_free(second);

        std::thread::spawn(move || {
            ap_pm_free(ApBuf {
                ptr: ptr::with_exposed_provenance_mut(transferred),
                len,
            })
        })
        .join()
        .unwrap();
        let mut second = input(&[]);
        ap_mem::reset();
        let status = ap_pm_call(handle, OP_PM_DIGEST, &empty[0], 1, &mut second, 1);
        let _reuse = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK);
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        assert_eq!(_reuse, (0, 0));
        assert_eq!(second.ptr, first.ptr);
        ap_pm_free(second);
        ap_pm_close(handle);
        for output in outstanding.into_iter().skip(1) {
            ap_pm_free(output);
        }
    }

    let barrier = std::sync::Barrier::new(2);
    let path = &fixture.0;
    std::thread::scope(|scope| {
        let workers = [(); 2].map(|()| {
            scope.spawn(|| {
                let root = input(path.as_os_str().as_encoded_bytes());
                let mut handle = ptr::null_mut();
                let mut output = input(&[]);
                unsafe {
                    assert_eq!(ap_pm_open(&mut handle), ERR_OK);
                    let status = ap_pm_call(handle, OP_PM_DIGEST, &root, 1, &mut output, 1);
                    ap_pm_close(handle);
                    barrier.wait();
                    assert_eq!(status, ERR_OK);
                    let address = output.ptr.addr();
                    ap_pm_free(output);
                    address
                }
            })
        });
        let [first, second] = workers.map(|worker| worker.join().unwrap());
        assert_ne!(first, second);
    });
}

#[test]
fn raw_project_lock_abi_reports_refusal_and_fallback() {
    let mut handle = ptr::null_mut();
    unsafe { assert_eq!(ap_pm_open(&mut handle), ERR_OK) };
    let call = |data: &[u8]| {
        let mut out = ApBuf {
            ptr: ptr::null_mut(),
            len: 0,
        };
        let status = unsafe {
            ap_pm_call(
                handle,
                OP_PM_DECODE_PROJECT_LOCK,
                &input(data),
                1,
                &mut out,
                1,
            )
        };
        (status, out)
    };
    let valid = br#"lockfile_version = 3
[[packages]]
module = "de\u006do"
kind = 'plugin'
content_hash = 'sha256-tree-v1:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
"#;
    let (status, first) = call(valid);
    assert_eq!(status, ERR_OK);
    let (status, second) = call(valid);
    assert_eq!(status, ERR_OK);
    assert_ne!(first.ptr, second.ptr);
    unsafe { ap_pm_free(second) };
    ap_mem::reset();
    let (status, second) = call(valid);
    let allocated = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
    assert_eq!(status, ERR_OK);
    assert_eq!(allocated, (0, 0), "warm raw lock");
    assert_ne!(first.ptr, second.ptr);
    for out in [first, second] {
        let data = unsafe { std::slice::from_raw_parts(out.ptr, out.len) };
        assert_eq!(data, br#"{"lockfileVersion":3,"legacyContentHashes":1,"packages":[{"module":"demo","kind":"plugin"}]}"#);
        unsafe { ap_pm_free(out) };
    }

    let (status, refused) =
        call(b"lockfile_version = 3\n[[packages]]\nmodule = 'demo'\ncontent_hash = ''\n");
    assert_eq!(status, ERR_FAILED);
    let data = unsafe { std::slice::from_raw_parts(refused.ptr, refused.len) };
    assert_eq!(
        data,
        br#"{"error":"malformedHash","package":0,"module":"demo","value":""}"#
    );
    unsafe { ap_pm_free(refused) };
    let (status, decoded) = call(b"'lockfile_version' = 3\n");
    assert_eq!(status, ERR_OK);
    let data = unsafe { std::slice::from_raw_parts(decoded.ptr, decoded.len) };
    assert_eq!(data, br#"{"lockfileVersion":3,"legacyContentHashes":0}"#);
    unsafe { ap_pm_free(decoded) };
    unsafe { ap_pm_close(handle) };
}

#[test]
fn raw_project_manifest_abi_validates_writer_forms() {
    let mut handle = ptr::null_mut();
    unsafe { assert_eq!(ap_pm_open(&mut handle), ERR_OK) };
    let call = |data: &[u8]| {
        let inputs = [input(data), input(b"definition")];
        let mut out = ApBuf {
            ptr: ptr::null_mut(),
            len: 0,
        };
        let status = unsafe {
            ap_pm_call(
                handle,
                OP_PM_DECODE_PROJECT_MANIFEST,
                inputs.as_ptr(),
                2,
                &mut out,
                1,
            )
        };
        (status, out)
    };
    let valid = br#"[dependencies]
"demo\u002etool" = {path = "p\u006bg"}
[modes.default]
"#;
    for repeat in 0..2 {
        ap_mem::reset();
        let (status, out) = call(valid);
        let allocated = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK);
        let data = unsafe { std::slice::from_raw_parts(out.ptr, out.len) };
        assert_eq!(data, br#"{"dependencies":{"demo.tool":{"table":{"path":"pkg"}}},"description":"","modes":{"default":{"base":"all"}},"name":"definition","nameDeclared":false,"version":"0.0.1"}"#);
        if repeat == 1 {
            assert_eq!(allocated, (0, 0), "warm raw manifest");
        }
        unsafe { ap_pm_free(out) };
    }
    let (status, refused) = call(b"[modes.demo]\nbase = 'bad'\n");
    assert_eq!(status, ERR_FAILED);
    let data = unsafe { std::slice::from_raw_parts(refused.ptr, refused.len) };
    assert_eq!(
        data,
        br#"{"error":"invalidModeBase","mode":"demo","value":"bad"}"#
    );
    unsafe { ap_pm_free(refused) };
    let (status, deferred) = call(b"[env]\nAPP_SECRET = {secret = true}\n");
    assert_eq!(status, ERR_UNSUPPORTED);
    assert!(deferred.ptr.is_null());
    assert_eq!(deferred.len, 0);
    unsafe { ap_pm_close(handle) };
}

#[test]
fn github_decisions_are_allocation_free_after_warmup() {
    const LISTING: &[u8] = b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\trefs/tags/v2\nBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\trefs/tags/v2^{}\nCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC\trefs/tags/v1\n";
    let mut handle = ptr::null_mut();
    unsafe { assert_eq!(ap_pm_open(&mut handle), ERR_OK) };
    for (op, inputs, want) in [
        (OP_PM_GIT_REF, &[input(LISTING), input(b"v2")][..], &b"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"[..]),
        (OP_PM_GIT_TAGS, &[input(LISTING)][..], &b"v1\0cccccccccccccccccccccccccccccccccccccccc\0v2\0bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\0"[..]),
        (OP_PM_GITHUB_CACHE_KEY, &[input(b"OWNER"), input(b"repo"), input(b"p"), input(b" ABC ")][..], &b"82a6d0b1b40407ae688a45a47030b37fb79ce149e391362b0c83f7e02a2ceb95"[..]),
    ] {
        for repeat in 0..2 {
            let mut out = input(&[]);
            ap_mem::reset();
            let status = unsafe { ap_pm_call(handle, op, inputs.as_ptr(), inputs.len(), &mut out, 1) };
            let allocated = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
            assert_eq!(status, ERR_OK);
            assert_eq!(unsafe { std::slice::from_raw_parts(out.ptr, out.len) }, want);
            unsafe { ap_pm_free(out) };
            if repeat == 1 {
                assert_eq!(allocated, (0, 0), "warm GitHub operation {op}");
            }
        }
    }
    unsafe { ap_pm_close(handle) };
}
