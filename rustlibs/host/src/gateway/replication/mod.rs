//! The host transports Go-compatible log pages. ap_db owns the write transaction,
//! clocks, conflict decisions, trigger capture and replay visibility.
mod apply;
mod log;
pub(crate) mod migrations;
use super::*;
use crate::state::{self, scan_bound_rows, take_cell};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

const SCHEMA: i64 = 1355446320;
const FRAME: usize = 128 << 20;
const NULL: &[u8] = &[5];
fn blob(x: &[u8]) -> Vec<u8> {
    [&[4][..], x].concat()
}
fn hex(x: &[u8]) -> String {
    x.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(s: &str) -> Result<Vec<u8>, String> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Err("invalid hex".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "invalid hex".into()))
        .collect()
}
fn decode(s: &str) -> Result<Vec<u8>, String> {
    B64.decode(s).map_err(|_| "invalid base64".into())
}
fn site(db: &mut Handle) -> Result<String, String> {
    let mut id = None;
    state::statement_rows(db, 11, b"", 1, |row| {
        id = Some(B64.encode(take_cell::<16>(row, 4)?));
        Ok(())
    })?;
    id.ok_or("missing site".into())
}
fn scalar(db: &mut Handle, sql: &str, params: &[&[u8]]) -> Result<i64, String> {
    let mut value = None;
    bound_rows(db, DB_PREPARE, sql.as_bytes(), params, 1, |row| {
        value = Some(take_integer(row)?);
        Ok(())
    })?;
    value.ok_or("missing counter".into())
}
fn strings(
    db: &mut Handle,
    sql: &str,
    params: &[&[u8]],
    n: u32,
) -> Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    scan_bound_rows(db, DB_PREPARE, sql.as_bytes(), params, n, FRAME, |row| {
        rows.push((0..n).map(|_| db_string(row)).collect::<Result<_, _>>()?);
        Ok(true)
    })?;
    Ok(rows)
}
fn atomic<T>(
    db: &mut Handle,
    body: impl FnOnce(&mut Handle) -> Result<T, String>,
) -> Result<T, String> {
    execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    let result = body(db).and_then(|v| {
        execute(db, DB_EXEC, &[b"COMMIT"])?;
        Ok(v)
    });
    if result.is_err() {
        execute(db, DB_EXEC, &[b"ROLLBACK"])?;
    }
    result
}
#[derive(Serialize, Deserialize)]
struct Cell {
    #[serde(rename = "type")]
    kind: String,
    data: Value,
}
impl Cell {
    fn read(row: &mut &[u8]) -> Result<Self, String> {
        let [tag] = take::<1>(row)?;
        let n = u32::from_le_bytes(take(row)?) as usize;
        let (bytes, rest) = row.split_at_checked(n).ok_or("short SQLite value")?;
        *row = rest;
        let (kind, data) = match tag {
            1 => (
                "integer",
                json!(i64::from_le_bytes(
                    bytes.try_into().map_err(|_| "invalid integer")?
                )),
            ),
            2 => (
                "real",
                json!(f64::from_le_bytes(
                    bytes.try_into().map_err(|_| "invalid real")?
                )),
            ),
            3 => ("text", json!(String::from_utf8_lossy(bytes))),
            4 => ("blob", json!(B64.encode(bytes))),
            5 if n == 0 => ("null", Value::Null),
            _ => return Err("invalid SQLite type".into()),
        };
        Ok(Self {
            kind: kind.into(),
            data,
        })
    }
    fn param(&self) -> Option<Vec<u8>> {
        Some(match self.kind.as_str() {
            "integer" => integer(self.data.as_i64()?).to_vec(),
            "real" => [&[2][..], &self.data.as_f64()?.to_le_bytes()].concat(),
            "text" => text_param(self.data.as_str()?),
            "blob" => blob(&decode(self.data.as_str()?).ok()?),
            "null" if self.data.is_null() => NULL.to_vec(),
            _ => return None,
        })
    }
}
#[derive(Serialize, Deserialize)]
struct Change {
    table: String,
    pk: String,
    column: String,
    value: Cell,
    hlc: i64,
    batch: i64,
    origin: String,
    origin_seq: i64,
    node: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    owner_hlc: i64,
    op: String,
}
impl Change {
    fn read(row: &mut &[u8]) -> Result<Self, String> {
        let table = db_string(row)?;
        let pk = Cell::read(row)?
            .data
            .as_str()
            .ok_or("invalid primary key")?
            .to_owned();
        Ok(Self {
            table,
            pk,
            column: db_string(row)?,
            value: Cell::read(row)?,
            hlc: take_integer(row)?,
            batch: take_integer(row)?,
            origin: B64.encode(take_cell::<16>(row, 4)?),
            origin_seq: take_integer(row)?,
            node: db_string(row)?,
            owner: db_string(row)?,
            owner_hlc: take_integer(row)?,
            op: db_string(row)?,
        })
    }
}

#[derive(Default)]
pub(super) struct Replication {
    snapshots: log::Snapshots,
}

mod archive;
pub(crate) mod main;
