use super::{libraries, Path, PathBuf, Replay};

pub(super) fn restore_v75(home: &Path) -> PathBuf {
    use std::fs;
    let path = home.join("state.db");
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(home)
            .unwrap();
        options.mode(0o600);
    }
    #[cfg(windows)]
    crate::platform::private_directory(home).unwrap();
    let mut file = options.open(&path).unwrap();
    let schema = include_bytes!(
        "../../../../testdata/parity/TestRustMoveSourceGoParity/fresh-state-v75.db.gz"
    );
    std::io::copy(
        &mut flate2::read::GzDecoder::new(schema.as_slice()),
        &mut file,
    )
    .unwrap();
    #[cfg(windows)]
    {
        drop(file);
        crate::platform::private_file(&path, false).unwrap();
    }
    path
}

pub(super) fn open_db(library: &Path, path: &Path) -> libraries::Handle {
    let mut db = libraries::open_test_lib(library, "libap_db")
        .unwrap()
        .allocate()
        .unwrap();
    db_call(&mut db, 1, path.as_os_str().as_encoded_bytes());
    db
}

pub(super) fn sql(db: &mut libraries::Handle, text: &str) {
    db_call(db, 3, text.as_bytes());
}

fn db_call(db: &mut libraries::Handle, op: u32, input: &[u8]) {
    let (status, [_, error]) = db.invoke::<2>(op, &[input], 64 * 1024).unwrap();
    assert_eq!(
        status,
        ap_abi::ERR_OK,
        "{}",
        String::from_utf8_lossy(&error)
    );
}

pub(super) fn db_value(db: &mut libraries::Handle, query: &str) -> serde_json::Value {
    let (status, [metadata, error]) = db.invoke::<2>(4, &[query.as_bytes()], 65536).unwrap();
    assert_eq!(
        status,
        ap_abi::ERR_OK,
        "{}",
        String::from_utf8_lossy(&error)
    );
    assert_eq!(&metadata[4..12], &[0, 0, 0, 0, 1, 0, 0, 0]);
    let slot = &metadata[..4];
    let (status, [row, error]) = db.invoke::<2>(6, &[slot], 65536).unwrap();
    assert_eq!(
        status,
        ap_abi::ERR_OK,
        "{}",
        String::from_utf8_lossy(&error)
    );
    assert_eq!(&row[..2], &[1, 3]); // One row containing one SQLite text cell.
    let length = u32::from_le_bytes(row[2..6].try_into().unwrap()) as usize;
    assert_eq!(row.len(), length + 6);
    db_call(db, 8, slot);
    serde_json::from_slice(&row[6..]).unwrap()
}

pub(super) fn init_db(replay: &Replay, library: &Path) -> libraries::Handle {
    let path = replay.home.join("state.db");
    #[cfg(unix)]
    {
        use std::{
            fs,
            os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        };
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&replay.home)
            .unwrap();
        fs::OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
    }
    #[cfg(windows)]
    {
        crate::platform::private_directory(&replay.home).unwrap();
        crate::platform::private_file(&path, true).unwrap();
    }
    let mut db = open_db(library, &path);
    // Seeding this scratch database does not need fsync. The host opens its own connection.
    sql(&mut db, "PRAGMA synchronous=OFF");
    // DB_BOOTSTRAP supplies the canonical fresh schema for test setup.
    let (status, [error]) = db.invoke::<1>(39, &[b""], 64 * 1024).unwrap();
    assert_eq!(
        status,
        ap_abi::ERR_OK,
        "{}",
        String::from_utf8_lossy(&error)
    );
    sql(&mut db, "PRAGMA journal_mode=WAL");
    db
}
