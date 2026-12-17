use ap_abi::{ApBuf, ERR_OK, ERR_UNSUPPORTED};
use ap_secrets::*;
use std::{ffi::c_void, ptr, slice};

fn descriptor(bytes: &[u8]) -> ApBuf {
    ApBuf {
        ptr: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
    }
}

fn call(handle: *mut c_void, op: u32, inputs: &[&[u8]]) -> ApBuf {
    let mut args = std::array::from_fn::<_, 4, _>(|_| descriptor(b""));
    for (arg, input) in args.iter_mut().zip(inputs) {
        *arg = descriptor(input);
    }
    let mut result = descriptor(b"");
    assert_eq!(
        unsafe { libap_secrets_call(handle, op, args.as_ptr(), inputs.len(), &mut result, 1) },
        ERR_OK,
        "op {op}"
    );
    result
}

#[test]
fn warm_advertised_operations_do_not_allocate() {
    let mut abi = ap_abi::info();
    let mut handle = ptr::null_mut();
    unsafe {
        assert_eq!(libap_secrets_abi(&mut abi), ERR_OK);
        assert_eq!(libap_secrets_open(&mut handle), ERR_OK);
    }
    let key = [73; 32];
    let aad = b"fixture-owned record";
    let generation = 7_i64.to_le_bytes();
    let git = br#"{"ssh_private":"synthetic\nprivate","gh_token":"fake-token","gh_ssh_aliases":["fixture-\u2603"],"generation":7}"#;
    let oauth = br#"{"state":{"generation":7,"token":{"access_token":"fake-\u0026","token_type":"bEaReR"}}}"#;
    let seal = |op, payload: &[u8], nonce| {
        let nonce = [nonce; 24];
        let args = [payload, &key, &nonce, aad];
        let result = call(handle, op, &args[..if op == 1 { 3 } else { 4 }]);
        let saved = unsafe { slice::from_raw_parts(result.ptr, result.len) }.to_vec();
        unsafe { libap_secrets_free(result) };
        saved
    };
    let plain = seal(1, b"sample", 1);
    let record = seal(3, b"record", 2);
    let git = seal(3, git, 3);
    let oauth = seal(3, oauth, 4);
    let static_mcp = br#"{"client":{},"state":{"generation":7,"status":"connected","headers":{"X-A":"1"},"env":{"K":"V"}}}"#;
    let static_mcp = seal(3, static_mcp, 9);
    let mut covered = 0;
    let case_ops: &[(u32, u32, &[&[u8]])] = &[
        (0, 1, &[b"sample".as_slice(), &key, &[5; 24]]),
        (0, 2, &[&plain, &key]),
        (0, 3, &[b"record", &key, &[7; 24], aad]),
        (0, 4, &[&record, &key, aad]),
        (1, 5, &[br#""mdat"<timedate>=0x00  "20261208010814Z""#]),
        (2, 6, &[b"bEaReR", b"fake-token"]),
        (3, 7, &[b"error: fake-token", b"fake-token"]),
        (4, 8, &[b"TOKEN", b"fake-token"]),
        (5, 9, &[b"X-First", b"value", b"X-Second", b"other"]),
        (6, 10, &[b"error: fake-token", b"fake-token"]),
        (7, 11, &[b"Zm9v"]),
        (8, 12, &[&git, &key, aad, &generation]),
        (9, 13, &[&oauth, &key, aad, &generation]),
        (10, 14, &[&static_mcp, &key, aad, &generation]),
        (
            11,
            15,
            &[b"notes for the next release
636c65616e206465636f6465642074657874"],
        ),
    ];
    for &(bit, op, args) in case_ops {
        let first = call(handle, op, args);
        assert_ne!(first.len, 0, "op {op} returned no output");
        unsafe { libap_secrets_free(first) };
        let nonce = [if op == 1 { 6 } else { 8 }; 24];
        let mut next = [b"".as_slice(); 4];
        next[..args.len()].copy_from_slice(args);
        if matches!(op, 1 | 3) {
            next[2] = &nonce;
        }
        let before = (libap_secrets_alloc_count(), ap_mem::alloc_bytes());
        let second = call(handle, op, &next[..args.len()]);
        unsafe { libap_secrets_free(second) };
        assert_eq!(
            (libap_secrets_alloc_count(), ap_mem::alloc_bytes()),
            before,
            "op {op} allocated"
        );
        covered |= 1 << bit;
    }
    let token = [b"ghp_".as_slice(), b"aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7"].concat();
    let encoded = token
        .iter()
        .map(|b| format!("%{b:02X}"))
        .collect::<String>();
    let cases: &[(&[u8], bool)] = &[
        (b"", false),
        (&token, true),
        (encoded.as_bytes(), true),
        (b"curl --user \"xxx:yyy\"", false),
        (b"key: 'AbCdE54321zYXw7654'", true),
    ];
    for (input, expected) in cases {
        let before = (libap_secrets_alloc_count(), ap_mem::alloc_bytes());
        let result = call(handle, 15, &[input]);
        let actual = unsafe { *result.ptr } != 0;
        unsafe { libap_secrets_free(result) };
        assert_eq!(actual, *expected);
        assert_eq!(
            (libap_secrets_alloc_count(), ap_mem::alloc_bytes()),
            before,
            "warm screening allocated on a new input"
        );
    }
    assert_eq!(abi.caps, covered, "missing fixtures for capability bits");
    for op in 1..=u8::MAX as u32 {
        let known =
            unsafe { libap_secrets_call(ptr::null_mut(), op, ptr::null(), 0, ptr::null_mut(), 0) }
                != ERR_UNSUPPORTED;
        assert_eq!(
            known,
            case_ops.iter().any(|case| case.1 == op),
            "missing or obsolete fixture for op {op}"
        );
    }
    libap_secrets_close(handle);
}

#[test]
fn thread_local_handle_outlives_the_buffer_pool() {
    struct LocalHandle(*mut c_void);
    impl Drop for LocalHandle {
        fn drop(&mut self) {
            libap_secrets_close(self.0);
        }
    }
    thread_local! {
        static HANDLE: LocalHandle = {
            let mut handle = ptr::null_mut();
            assert_eq!(unsafe { libap_secrets_open(&mut handle) }, ERR_OK);
            LocalHandle(handle)
        };
    }
    std::thread::spawn(|| {
        HANDLE.with(|handle| {
            let output = call(handle.0, 15, &[b"notes for the release"]);
            unsafe { libap_secrets_free(output) };
        })
    })
    .join()
    .unwrap();
}
