use ap_abi::{ApBuf, ERR_OK, OP_PM_CACHE_VERIFY, OP_PM_DIGEST};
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
        assert_eq!((allocations, allocated_bytes), (1, 79));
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
        ap_pm_close(handle);
        assert_eq!(expected.len(), 79);
        assert!(expected.starts_with(b"sha256-tree-v2:"));
        ap_pm_free(first);
    }
}
