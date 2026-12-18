use super::{libraries, Path, Replay};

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
    let init = replay.command().args(["state", "init"]).output().unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    open_db(library, &replay.home.join("state.db"))
}
