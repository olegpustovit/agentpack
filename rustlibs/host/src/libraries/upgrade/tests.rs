use super::*;

fn manifest(version: &str, digest: &str) -> Value {
    let target = release_target(std::env::consts::OS, std::env::consts::ARCH);
    json!({"abi_major":1, "libraries":[{
        "name":JCODE, "version":version, "sha256":{target:digest}
    }]})
}

#[test]
fn jcode_requires_a_probe_and_verified_bytes() {
    let args = ["upgrade", JCODE, "1.0.0"].map(OsString::from);
    assert!(run(&args).unwrap_err().contains("probe"));

    let home = tempfile::tempdir().unwrap();
    let release = manifest("1.0.0", &"a".repeat(64));
    let pin = upgrade_pin(&release, JCODE).unwrap();
    let error = install(
        home.path(),
        "bad",
        &pin,
        &release,
        b"bad",
        Some(|_: &VerifiedLibrary, _: &str| -> Result<(), String> { panic!("unverified probe") }),
    )
    .unwrap_err();
    assert!(error.contains("SHA-256 mismatch"));
    assert!(home.path().read_dir().unwrap().next().is_none());
}

#[test]
#[ignore = "requires AGENTPACK_RUST_JCODE from the independent Autocode engine build"]
fn jcode_probe_precedes_publication_and_holds_admission_until_activation() {
    let bytes = fs::read(std::env::var_os("AGENTPACK_RUST_JCODE").unwrap()).unwrap();
    let digest = crate::pack::sha256(&bytes);
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let filename = format!("libap_{JCODE}{}", std::env::consts::DLL_SUFFIX);
    let first = manifest("1.0.0", &digest);
    let next = manifest("1.1.0", &digest);
    let old = upgrade_pin(&first, JCODE).unwrap();
    let new = upgrade_pin(&next, JCODE).unwrap();
    let lock = home.join(LIBRARY_LOCK);
    let assets = home.join(LIBRARY_DIR).join(JCODE);
    let allow = |_: &VerifiedLibrary, _: &str| Ok(());
    install(home, &filename, &old, &first, &bytes, Some(allow)).unwrap();
    let before = fs::read(&lock).unwrap();

    let reject = |library: &VerifiedLibrary, hash: &str| {
        assert_eq!(hash, digest);
        library.allocate()?;
        Err::<(), _>("probe rejected".to_owned())
    };
    assert_eq!(
        install(home, &filename, &new, &next, &bytes, Some(reject)).unwrap_err(),
        "probe rejected"
    );
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert!(assets
        .join(&new.version)
        .read_dir()
        .unwrap()
        .next()
        .is_none());
    open_pin(home, &old, true).unwrap();

    struct Admission<'a> {
        lock: &'a Path,
        expected: &'a Value,
        _exclusive: fs::File,
    }
    impl Drop for Admission<'_> {
        fn drop(&mut self) {
            assert_eq!(
                read_manifest(self.lock).unwrap()["pins"][JCODE],
                *self.expected
            );
        }
    }
    let gate = home.join("admission");
    let turn = fs::File::create_new(&gate).unwrap();
    turn.lock_shared().unwrap();
    let drain = |_: &VerifiedLibrary, _: &str| {
        let exclusive = fs::File::open(&gate).unwrap();
        exclusive.try_lock().map_err(|_| "busy".to_owned())?;
        Ok(Admission {
            lock: &lock,
            expected: &next,
            _exclusive: exclusive,
        })
    };
    assert_eq!(
        install(home, &filename, &new, &next, &bytes, Some(drain)).unwrap_err(),
        "busy"
    );
    assert_eq!(fs::read(&lock).unwrap(), before);
    drop(turn);
    install(home, &filename, &new, &next, &bytes, Some(drain)).unwrap();
    fs::File::open(gate).unwrap().try_lock_shared().unwrap();
    install(home, &filename, &old, &first, &bytes, Some(allow)).unwrap();
    assert_eq!(fs::read(lock).unwrap(), before);
    open_pin(home, &new, true).unwrap();
}
