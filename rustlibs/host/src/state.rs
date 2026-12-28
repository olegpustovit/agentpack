#[path = "obs/mod.rs"]
pub(crate) mod obs;

use crate::libraries::{Handle, VerifiedLibrary};
use ap_abi::{ERR_OK, ERR_UNSUPPORTED};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

// Generic libap_db statements used by the package index.
const DB_OPEN: u32 = 1;
pub(crate) const DB_EXEC: u32 = 3;
pub(crate) const DB_PREPARE: u32 = 4;
const DB_BIND: u32 = 5;
const DB_STEP: u32 = 6;
const DB_FINALIZE: u32 = 8;
const READ_ONLY: u8 = 1;
const MAX_FRAME: usize = 64 * 1024;

pub(crate) fn open_plain_read_only(
    library: &VerifiedLibrary,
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
            execute(db, DB_BIND, &input)?;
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

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N], String> {
    let (value, rest) = data
        .split_first_chunk::<N>()
        .ok_or("truncated typed database response")?;
    *data = rest;
    Ok(*value)
}

pub(crate) fn take_integer(row: &mut &[u8]) -> Result<i64, String> {
    if take::<1>(row)? != [1] || u32::from_le_bytes(take(row)?) != 8 {
        return Err("unexpected typed database value".into());
    }
    let number = i64::from_le_bytes(take(row)?);
    if number < 0 {
        return Err("negative typed database counter".into());
    }
    Ok(number)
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

pub(crate) fn now_ms() -> Result<i64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?;
    i64::try_from(elapsed.as_millis()).map_err(|error| error.to_string())
}
