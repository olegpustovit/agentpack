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

impl MigrationAuthorizer {
    unsafe fn install(db: *mut Db) -> Result<Self, Vec<u8>> {
        if sqlite3_set_authorizer(db, Some(migration_authorizer), null_mut()) != 0 {
            return Err(sqlite_error(db));
        }
        Ok(Self(db))
    }
}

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
    let _authorizer = MigrationAuthorizer::install(db)?;
    for (offset, pair) in scripts.chunks_exact(2).enumerate() {
        let name = buf_bytes(&pair[0])
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| b"invalid schema script name".to_vec())?;
        if let SchemaPhase::Numbered(current) = phase {
            let version = u64::from(current) + offset as u64 + 1;
            let number = name
                .strip_prefix("migrations/")
                .and_then(|path| path.split_once('_'));
            if !name.ends_with(".sql")
                || !number.is_some_and(|(digits, _)| {
                    digits.len() == 4.max(version.ilog10() as usize + 1)
                        && digits.bytes().all(|b| b.is_ascii_digit())
                        && digits.parse() == Ok(version)
                })
            {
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

const BOOTSTRAP_MIGRATIONS: &[(&str, &[u8])] =
    include!(concat!(env!("OUT_DIR"), "/bootstrap_migrations.rs"));
pub(super) const BOOTSTRAP_POLICY: &[u8] = include_bytes!("bootstrap.sql");

pub(super) unsafe fn bootstrap(db: *mut Db, policy: &[u8]) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) == 0 {
        return Err(b"fresh bootstrap owns its transaction".to_vec());
    }
    if super::sqlite3_db_readonly(db, c"main".as_ptr()) != 0 {
        return Err(b"fresh bootstrap requires a writable database".to_vec());
    }
    run(db, b"BEGIN IMMEDIATE", &[], None)?;
    let result = (|| {
        {
            let _authorizer = MigrationAuthorizer::install(db)?;
            initialize_fresh(db, policy)?;
        }
        run(db, b"COMMIT", &[], None)
    })();
    if let Err(mut error) = result {
        if sqlite3_get_autocommit(db) == 0 {
            if let Err(rollback) = run(db, b"ROLLBACK", &[], None) {
                error.extend_from_slice(b"; rollback: ");
                error.extend(rollback);
            }
        }
        return Err(error);
    }
    Ok(())
}

unsafe fn initialize_fresh(db: *mut Db, policy: &[u8]) -> Result<(), Vec<u8>> {
    use super::replication::query_integer;

    let latest = BOOTSTRAP_MIGRATIONS.len() as i64;
    if query_integer(
        db,
        b"SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='schema_meta')",
        &[],
    )? != 0
    {
        let current = query_integer(
            db,
            b"SELECT CASE WHEN count(*)=1 AND typeof(max(version))='integer' THEN max(version) END FROM schema_meta",
            &[],
        )?;
        return if current == latest {
            Ok(())
        } else {
            Err(
                format!("fresh bootstrap requires state schema {latest}, found {current}")
                    .into_bytes(),
            )
        };
    }
    if query_integer(db, b"SELECT EXISTS(SELECT 1 FROM sqlite_schema)", &[])? != 0 {
        return Err(b"fresh bootstrap requires an empty database".to_vec());
    }
    for (name, sql) in BOOTSTRAP_MIGRATIONS {
        run(db, sql, &[], None).map_err(|error| {
            format!(
                "state migration {name}: {}",
                String::from_utf8_lossy(&error)
            )
            .into_bytes()
        })?;
    }
    run(db, policy, &[], None)?;
    let mut version = [super::SQLITE_INTEGER; 9];
    version[1..].copy_from_slice(&latest.to_le_bytes());
    run(
        db,
        b"INSERT INTO schema_meta(version) VALUES (?)",
        &[ApBuf {
            ptr: version.as_mut_ptr(),
            len: version.len(),
        }],
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        allocations::SQLITE_TEST, ap_db_call, ap_db_close, ap_db_free, ap_db_open, owned_buf,
        replication::query_integer, tests::input, Handle, ERR_FAILED, ERR_OK,
    };

    #[test]
    fn fresh_bootstrap_rolls_back_and_retries() {
        let _sqlite = SQLITE_TEST.lock().unwrap();
        unsafe {
            let mut handle = null_mut();
            assert_eq!(ap_db_open(&mut handle), ERR_OK);
            assert_eq!(
                ap_db_call(handle, 1, &input(b":memory:"), 1, null_mut(), 0),
                ERR_OK
            );
            let db = (*handle.cast::<Handle>()).db;
            let exec = |sql: &[u8]| run(db, sql, &[], None).unwrap();
            let read = |sql: &[u8]| query_integer(db, sql, &[]).unwrap();
            let call = |payload: &[u8]| {
                let mut out = owned_buf(Vec::new());
                let status = ap_db_call(handle, 39, &input(payload), 1, &mut out, 1);
                let frame = buf_bytes(&out).unwrap().to_vec();
                ap_db_free(out);
                (status, frame)
            };

            exec(b"PRAGMA foreign_keys=ON");
            let mut broken = BOOTSTRAP_POLICY.to_vec();
            broken.extend_from_slice(b"\nCOMMIT;");
            assert_eq!(bootstrap(db, &broken), Err(b"not authorized".to_vec()));
            assert_ne!(sqlite3_get_autocommit(db), 0);
            assert_eq!(read(b"SELECT count(*) FROM sqlite_schema"), 0);

            broken.truncate(BOOTSTRAP_POLICY.len());
            broken.extend_from_slice(b"\nCREATE TABLE bootstrap_parent(id INTEGER PRIMARY KEY);\n\
                CREATE TABLE bootstrap_child(parent INTEGER REFERENCES bootstrap_parent(id) DEFERRABLE INITIALLY DEFERRED);\n\
                INSERT INTO bootstrap_child VALUES (1);");
            assert_eq!(
                bootstrap(db, &broken),
                Err(b"FOREIGN KEY constraint failed".to_vec())
            );
            assert_ne!(sqlite3_get_autocommit(db), 0);
            assert_eq!(read(b"SELECT count(*) FROM sqlite_schema"), 0);

            let (status, frame) = call(b"SELECT 1");
            assert_eq!(status, ERR_FAILED);
            assert_eq!(&frame[4..], b"invalid database call");
            exec(b"BEGIN; CREATE TABLE preserved (id INTEGER); INSERT INTO preserved VALUES (17)");
            let (status, frame) = call(b"");
            assert_eq!(status, ERR_FAILED);
            assert_eq!(&frame[4..], b"fresh bootstrap owns its transaction");
            exec(b"COMMIT");
            let (status, frame) = call(b"");
            assert_eq!(status, ERR_FAILED);
            assert_eq!(&frame[4..], b"fresh bootstrap requires an empty database");
            assert_eq!(read(b"SELECT id FROM preserved"), 17);
            exec(b"DROP TABLE preserved");

            assert_eq!(call(b""), (ERR_OK, Vec::new()));
            assert_eq!(
                read(b"SELECT version FROM schema_meta"),
                BOOTSTRAP_MIGRATIONS.len() as i64
            );
            assert_eq!(call(b""), (ERR_OK, Vec::new()));
            exec(b"UPDATE schema_meta SET version = version - 1");
            let (status, frame) = call(b"");
            assert_eq!(status, ERR_FAILED);
            assert!(frame[4..].starts_with(b"fresh bootstrap requires state schema "));
            assert_eq!(
                read(b"SELECT version FROM schema_meta"),
                BOOTSTRAP_MIGRATIONS.len() as i64 - 1
            );
            exec(b"UPDATE schema_meta SET version = (version + 1) || 'invalid'");
            assert_eq!(call(b"").0, ERR_FAILED);
            ap_db_close(handle);
        }
    }
}
