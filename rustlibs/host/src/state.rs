#[path = "obs/mod.rs"]
pub(crate) mod obs;
pub(crate) mod accounts;
pub(crate) mod bootstrap;
pub(crate) mod selfcheck;
use crate::libraries::{self, Handle};
use ap_abi::{ERR_OK, ERR_UNSUPPORTED};
use serde_json::{json, Value};
use std::ops::RangeInclusive;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// libap_db typed statement protocol. These reads have no caller-supplied SQL.
const CAP_OPEN_MODES: u64 = 1;
const CAP_TYPED_READS: u64 = 2;
const DB_OPEN: u32 = 1;
pub(crate) const DB_EXEC: u32 = 3;
pub(crate) const DB_PREPARE: u32 = 4;
const DB_STEP: u32 = 6;
const DB_FINALIZE: u32 = 8;
const READ_SCHEMA: u32 = 10;
const READ_SITE: u32 = 11;
const READ_INGESTION: u32 = 12;
const READ_POSITIONS: u32 = 13;
const READ_ONLY: u8 = 1;
const MAX_FRAME: usize = 64 * 1024;
// The candidate qualifies against the Go shipping schema in the parity test.
const SUPPORTED_SCHEMA: i64 = 78;

pub(crate) fn inspect(home: Option<&Path>) -> Result<(), String> {
    let home = home
        .map(Path::to_owned)
        .or_else(libraries::agentpack_home)
        .ok_or("cannot resolve Agentpack home; supply a directory or set AGENTPACK_HOME")?;
    let path = std::path::absolute(home.join("state.db")).map_err(|error| error.to_string())?;
    let metadata = path
        .symlink_metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?;
    let mut db = open_read_only(&path, metadata, CAP_TYPED_READS)?;
    let snapshot =
        snapshot(&mut db).map_err(|error| format!("inspect {}: {error}", path.display()))?;
    println!("{snapshot}");
    Ok(())
}

pub(crate) fn cutover_status() -> Result<(), String> {
    let home =
        libraries::agentpack_home().ok_or("cannot resolve Agentpack home; set AGENTPACK_HOME")?;
    let path = std::path::absolute(home.join("state.db")).map_err(|error| error.to_string())?;
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            println!("current");
            return Ok(());
        }
        Err(error) => return Err(format!("inspect {}: {error}", path.display())),
    };
    let mut db = open_read_only(&path, metadata, 0)?;
    let mut legacy = None;
    statement_rows(
        &mut db,
        DB_PREPARE,
        b"SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='crsql_site_id')",
        1,
        |row| {
            legacy = Some(take_integer(row)? != 0);
            Ok(())
        },
    )
    .map_err(|error| format!("inspect {}: {error}", path.display()))?;
    println!(
        "{}",
        if legacy.ok_or("missing state cutover result")? {
            "legacy"
        } else {
            "current"
        }
    );
    Ok(())
}

fn open_read_only(
    path: &Path,
    metadata: std::fs::Metadata,
    capabilities: u64,
) -> Result<Handle, String> {
    if !metadata.is_file() {
        return Err(format!(
            "state database must be a regular file: {}",
            path.display()
        ));
    }
    #[cfg(windows)]
    if path.to_str().is_none() {
        return Err("state inspection requires a Unicode Windows path".into());
    }
    let library = libraries::load_pinned("db")?;
    if library.info.caps & CAP_OPEN_MODES == 0 {
        return Err("installed libap_db lacks read-only open mode".into());
    }
    if library.info.caps & capabilities != capabilities {
        return Err("installed libap_db lacks the typed state reads capability".into());
    }
    open_plain_read_only(&library, path)
}

pub(crate) fn open_plain_read_only(
    library: &libraries::VerifiedLibrary,
    path: &Path,
) -> Result<Handle, String> {
    let mut db = library.allocate()?;
    execute(
        &mut db,
        DB_OPEN,
        &[path.as_os_str().as_encoded_bytes(), &[READ_ONLY]],
    )
    .map_err(|error| format!("open {} read-only: {error}", path.display()))?;
    execute(
        &mut db,
        DB_EXEC,
        &[b"PRAGMA busy_timeout(5000); PRAGMA query_only(1)"],
    )?;
    Ok(db)
}

pub(crate) fn current_schema(db: &mut Handle) -> Result<(), String> {
    let mut schema = None;
    rows(db, READ_SCHEMA, 1, |row| {
        schema = Some(take_integer(row)?);
        Ok(())
    })?;
    if schema != Some(SUPPORTED_SCHEMA) {
        return Err(format!(
            "this host requires state schema {SUPPORTED_SCHEMA}"
        ));
    }
    Ok(())
}

fn snapshot(db: &mut Handle) -> Result<Value, String> {
    execute(db, DB_EXEC, &[b"BEGIN"])?;
    let mut schema = None;
    rows(db, READ_SCHEMA, 1, |row| {
        schema = Some(take_integer(row)?);
        Ok(())
    })
    .map_err(|error| format!("unsupported state schema: {error}"))?;
    let schema = schema.ok_or("unsupported state schema: no version")?;
    if schema != SUPPORTED_SCHEMA {
        return Err(format!(
            "unsupported state schema {schema}; this host supports {SUPPORTED_SCHEMA}"
        ));
    }
    let mut site = None;
    rows(db, READ_SITE, 1, |row| {
        site = Some(take_id(row)?);
        Ok(())
    })?;
    let mut ingestion_version = None;
    rows(db, READ_INGESTION, 1, |row| {
        ingestion_version = Some(take_integer(row)?);
        Ok(())
    })?;
    let mut origin_positions = Vec::new();
    rows(db, READ_POSITIONS, 2, |row| {
        let origin = take_id(row)?;
        let seq = take_integer(row)?;
        origin_positions.push(json!({"origin":origin,"seq":seq}));
        Ok(())
    })?;
    execute(db, DB_EXEC, &[b"ROLLBACK"])?;
    Ok(json!({
        "schema_version": schema,
        "site_id": site.ok_or("state has no site ID")?,
        "ingestion_version": ingestion_version.ok_or("state has no ingestion version")?,
        "origin_positions": origin_positions,
    }))
}

pub(crate) fn execute(db: &mut Handle, op: u32, input: &[&[u8]]) -> Result<(), String> {
    let (status, [error]) = db.invoke(op, input, MAX_FRAME)?;
    check_status(op, status, &error)
}

fn check_status(op: u32, status: i32, error: &[u8]) -> Result<(), String> {
    if status == ERR_OK {
        return Ok(());
    }
    if status == ERR_UNSUPPORTED {
        return Err(format!("libap_db does not support operation {op}"));
    }
    let message = if op >= DB_EXEC && error.len() >= 4 {
        &error[4..]
    } else {
        error
    };
    Err(format!(
        "libap_db operation {op}: status {status} {}",
        String::from_utf8_lossy(message)
    ))
}

fn rows(
    db: &mut Handle,
    op: u32,
    columns: u32,
    row: impl FnMut(&mut &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    statement_rows(db, op, b"", columns, row)
}

pub(crate) fn statement_rows(
    db: &mut Handle,
    op: u32,
    input: &[u8],
    columns: u32,
    row: impl FnMut(&mut &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    bound_rows(db, op, input, &[], columns, row)
}

pub(crate) fn bound_rows(
    db: &mut Handle,
    op: u32,
    input: &[u8],
    parameters: &[&[u8]],
    columns: u32,
    mut row: impl FnMut(&mut &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    scan_bound_rows(db, op, input, parameters, columns, MAX_FRAME, |cells| {
        row(cells)?;
        Ok(true)
    })
}

pub(crate) fn scan_bound_rows(
    db: &mut Handle,
    op: u32,
    input: &[u8],
    parameters: &[&[u8]],
    columns: u32,
    frame_limit: usize,
    mut row: impl FnMut(&mut &[u8]) -> Result<bool, String>,
) -> Result<(), String> {
    let (status, [metadata, error]) = db.invoke(op, &[input], MAX_FRAME)?;
    check_status(op, status, &error)?;
    let mut metadata = metadata.as_slice();
    let slot = take::<4>(&mut metadata)?;
    let result = (|| {
        if u32::from_le_bytes(take::<4>(&mut metadata)?) as usize != parameters.len()
            || u32::from_le_bytes(take::<4>(&mut metadata)?) != columns
        {
            return Err(format!("unexpected typed result shape for operation {op}"));
        }
        if !parameters.is_empty() {
            let mut input: Vec<&[u8]> = vec![&slot];
            input.extend_from_slice(parameters);
            execute(db, 5, &input)?;
        }
        loop {
            let (status, [frame, error]) = db.invoke(DB_STEP, &[&slot], frame_limit)?;
            check_status(DB_STEP, status, &error)?;
            let Some((marker, mut cells)) = frame.split_first() else {
                return Ok(());
            };
            if *marker != 1 {
                return Err("invalid typed database row".into());
            }
            if !row(&mut cells)? {
                return Ok(());
            }
            if !cells.is_empty() {
                return Err("extra typed database row data".into());
            }
        }
    })();
    let closed = execute(db, DB_FINALIZE, &[&slot]);
    result.and(closed)
}

pub(crate) fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N], String> {
    let (value, rest) = data
        .split_first_chunk::<N>()
        .ok_or("truncated typed database response")?;
    *data = rest;
    Ok(*value)
}

pub(crate) fn take_cell<const N: usize>(row: &mut &[u8], kind: u8) -> Result<[u8; N], String> {
    if take::<1>(row)? != [kind] || u32::from_le_bytes(take::<4>(row)?) as usize != N {
        return Err("unexpected typed state value".into());
    }
    take(row)
}

pub(crate) fn take_integer(row: &mut &[u8]) -> Result<i64, String> {
    let number = i64::from_le_bytes(take_cell(row, 1)?);
    if number < 0 {
        return Err("negative typed state counter".into());
    }
    Ok(number)
}

fn take_id(row: &mut &[u8]) -> Result<String, String> {
    Ok(take_cell::<16>(row, 4)?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub(crate) fn db_string(row: &mut &[u8]) -> Result<String, String> {
    let [kind] = take::<1>(row)?;
    let length = u32::from_le_bytes(take(row)?) as usize;
    let (value, rest) = row
        .split_at_checked(length)
        .ok_or("invalid SQLite string")?;
    *row = rest;
    if !matches!(kind, 3 | 4) {
        return Err("invalid SQLite string".into());
    }
    String::from_utf8(value.to_vec()).map_err(|_| "non-UTF-8 SQLite string".into())
}

pub(crate) fn text_param(value: &str) -> Vec<u8> {
    let mut parameter = vec![3];
    parameter.extend_from_slice(value.as_bytes());
    parameter
}

/// Between two write transactions of a background pass: `held` is what the last one took and
/// `size` its chunk, which halves after a slow one and doubles back after a quick one.
pub(crate) fn give_way(
    db: &mut Handle,
    held: Duration,
    size: &mut usize,
    range: RangeInclusive<usize>,
) -> Result<(), String> {
    let next = if held > Duration::from_millis(25) { *size / 2 } else { *size * 2 };
    *size = next.clamp(*range.start(), *range.end());
    loop {
        // The pass checkpoints what it wrote, so no request or chat inherits it.
        let mut behind = 0;
        scan_bound_rows(db, DB_PREPARE, b"PRAGMA wal_checkpoint(PASSIVE)", &[], 3, 64, |row| {
            take_cell::<8>(row, 1)?;
            behind = i64::from_le_bytes(take_cell(row, 1)?) - i64::from_le_bytes(take_cell(row, 1)?);
            Ok(true)
        })?;
        // A waiting writer sleeps between its tries, so a very short gap passes it by.
        std::thread::sleep(held.max(Duration::from_millis(20)));
        // A long read keeps the log from emptying: writing on would pile up one huge checkpoint.
        if behind < 4096 {
            return Ok(());
        }
    }
}

pub(crate) fn now_ms() -> Result<i64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?;
    i64::try_from(elapsed.as_millis()).map_err(|error| error.to_string())
}

pub(crate) fn integer(value: i64) -> [u8; 9] {
    let mut parameter = [1; 9];
    parameter[1..].copy_from_slice(&value.to_le_bytes());
    parameter
}
