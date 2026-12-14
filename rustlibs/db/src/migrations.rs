use super::{buf_bytes, run, sqlite3_get_autocommit, sqlite_error, ApBuf, Db};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;

type Authorizer = unsafe extern "C" fn(
    *mut c_void,
    c_int,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
) -> c_int;

extern "C" {
    fn sqlite3_set_authorizer(
        db: *mut Db,
        callback: Option<Authorizer>,
        data: *mut c_void,
    ) -> c_int;
}

unsafe extern "C" fn migration_authorizer(
    _: *mut c_void,
    action: c_int,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
) -> c_int {
    const SQLITE_TRANSACTION: c_int = 22;
    const SQLITE_DENY: c_int = 1;
    if action == SQLITE_TRANSACTION {
        return SQLITE_DENY;
    }
    0
}

struct MigrationAuthorizer(*mut Db);

impl Drop for MigrationAuthorizer {
    fn drop(&mut self) {
        unsafe { sqlite3_set_authorizer(self.0, None, null_mut()) };
    }
}

// The host supplies the same ordered SQL files used by the rollback driver.
// Legacy cutover and capture still run around this call in the same transaction.
pub(crate) unsafe fn apply(db: *mut Db, version: &[u8], files: &[ApBuf]) -> Result<(), Vec<u8>> {
    let current = u32::from_le_bytes(
        version
            .try_into()
            .map_err(|_| b"invalid migration version".to_vec())?,
    );
    execute(db, SchemaPhase::Numbered(current), files)
}

pub(crate) unsafe fn capture(db: *mut Db, statements: &[ApBuf]) -> Result<(), Vec<u8>> {
    execute(db, SchemaPhase::Capture, statements)
}

pub(crate) unsafe fn policy(db: *mut Db, statements: &[ApBuf]) -> Result<(), Vec<u8>> {
    execute(db, SchemaPhase::Policy, statements)
}

#[derive(Clone, Copy)]
enum SchemaPhase {
    Numbered(u32),
    Capture,
    Policy,
}

unsafe fn execute(db: *mut Db, phase: SchemaPhase, scripts: &[ApBuf]) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"schema scripts require a transaction".to_vec());
    }
    if !scripts.len().is_multiple_of(2) {
        return Err(b"incomplete schema script list".to_vec());
    }
    if sqlite3_set_authorizer(db, Some(migration_authorizer), null_mut()) != 0 {
        return Err(sqlite_error(db));
    }
    let _authorizer = MigrationAuthorizer(db);
    for (offset, pair) in scripts.chunks_exact(2).enumerate() {
        let name = buf_bytes(&pair[0])
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| b"invalid schema script name".to_vec())?;
        if let SchemaPhase::Numbered(current) = phase {
            let version = u64::from(current) + offset as u64 + 1;
            if !name.starts_with(&format!("migrations/{version:04}_")) || !name.ends_with(".sql") {
                return Err(format!("state migrations must be contiguous: {name}").into_bytes());
            }
        }
        let sql = buf_bytes(&pair[1])
            .filter(|sql| !sql.contains(&0))
            .ok_or_else(|| b"invalid schema SQL input".to_vec())?;
        if let Err(message) = run(db, sql, &[], None) {
            let text = String::from_utf8_lossy(&message);
            return match phase {
                SchemaPhase::Numbered(_) => {
                    Err(format!("state migration {name}: {text}").into_bytes())
                }
                _ if name.is_empty() => Err(message),
                SchemaPhase::Capture => {
                    Err(format!("install capture on {name}: {text}").into_bytes())
                }
                SchemaPhase::Policy => Err(format!("{name}: {text}").into_bytes()),
            };
        }
    }
    Ok(())
}
