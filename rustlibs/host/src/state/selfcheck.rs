use super::{
    execute, rows, statement_rows, take, take_cell, take_integer, Handle, DB_EXEC, DB_OPEN,
    READ_POSITIONS, READ_SITE,
};
use crate::libraries::{self, VerifiedLibrary};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const REPLICATION_SCHEMA: &[u8] =
    include_bytes!("../../../../internal/state/migrations/0059_origin_log.sql");
const PREPARE: u32 = 4;
const INSTALL_CAPTURE: u32 = 33;
const REQUIRED_CAPABILITIES: u64 = super::CAP_OPEN_MODES | super::CAP_TYPED_READS | (1 << 4);

// Capture, export and apply only the one insert exercised by this smoke.
const CAPTURE: &[u8] = br#"
CREATE TRIGGER smoke_mesh_insert AFTER INSERT ON mesh_settings
WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
    INSERT INTO sync_batches(origin,seq,token)
        SELECT site,1,replica_batch() FROM sync_meta WHERE id=1;
    INSERT INTO peer_positions SELECT site,1 FROM sync_meta WHERE id=1;
    INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
        SELECT id,'mesh_settings',CAST(json_array(NEW.key) AS BLOB),'-row',NULL,1,'smoke','insert'
        FROM sync_batches WHERE token=replica_batch();
    INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
        SELECT id,'mesh_settings',CAST(json_array(NEW.key) AS BLOB),'value',NEW.value,1,'smoke','insert'
        FROM sync_batches WHERE token=replica_batch();
END;
"#;

const PAGE: &[u8] = br#"
SELECT json_group_array(json_object('origin',hex(b.origin),'seq',b.seq,'table',l."table",
    'pk',CAST(l.pk AS TEXT),'column',l."column",'value',l.value,'op',l.op) ORDER BY l.id)
FROM sync_batches b JOIN sync_log l ON l.batch=b.id
WHERE b.origin=(SELECT site FROM sync_meta WHERE id=1) AND b.seq>0
"#;

const APPLY: &[u8] = br#"
INSERT INTO sync_batches(origin,seq) VALUES(?,?);
"#;

pub(crate) fn run() -> Result<(), String> {
    let library = libraries::load_pinned("db")?;
    if library.info.caps & REQUIRED_CAPABILITIES != REQUIRED_CAPABILITIES {
        return Err("installed libap_db lacks state-selfcheck capabilities".into());
    }
    let scratch =
        Scratch::create().map_err(|error| format!("create state-selfcheck scratch: {error}"))?;
    let result = exchange(&library, &scratch.0);
    let cleanup = fs::remove_dir_all(&scratch.0)
        .map_err(|error| format!("clean up state-selfcheck scratch: {error}"));
    result.and(cleanup)?;
    println!("ok");
    Ok(())
}

fn open(library: &VerifiedLibrary, path: &Path, read_only: bool) -> Result<Handle, String> {
    #[cfg(windows)]
    if path.to_str().is_none() {
        return Err("state-selfcheck requires a Unicode Windows path".into());
    }
    let mut db = library.allocate()?;
    let path = path.as_os_str().as_encoded_bytes();
    if read_only {
        execute(&mut db, DB_OPEN, &[path, &[super::READ_ONLY]])?;
    } else {
        execute(&mut db, DB_OPEN, &[path])?;
    }
    Ok(db)
}

fn init(library: &VerifiedLibrary, path: &Path) -> Result<Handle, String> {
    let mut db = open(library, path, false)?;
    execute(&mut db, DB_EXEC, &[b"PRAGMA journal_mode=WAL; BEGIN"])?;
    execute(&mut db, DB_EXEC, &[REPLICATION_SCHEMA])?;
    execute(&mut db, DB_EXEC, &[b"CREATE TABLE mesh_settings(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL DEFAULT ''); INSERT INTO sync_meta(id,site) VALUES(1,randomblob(16))"])?;
    execute(&mut db, INSTALL_CAPTURE, &[b"", b"mesh_settings", CAPTURE])?;
    execute(&mut db, DB_EXEC, &[b"COMMIT"])?;
    Ok(db)
}

fn exchange(library: &VerifiedLibrary, root: &Path) -> Result<(), String> {
    let source_path = root.join("source.db");
    let peer_path = root.join("peer.db");
    let mut source = init(library, &source_path)?;
    let mut peer = init(library, &peer_path)?;
    execute(
        &mut source,
        DB_EXEC,
        &[b"INSERT INTO mesh_settings VALUES('selfcheck','ok')"],
    )?;
    let mut reader = open(library, &source_path, true)?;
    if text(&mut reader, b"PRAGMA journal_mode")? != b"wal" {
        return Err("state-selfcheck expected SQLite WAL mode".into());
    }
    let mut origin = None;
    rows(&mut reader, READ_SITE, 1, |row| {
        origin = Some(take_cell::<16>(row, 4)?);
        Ok(())
    })?;
    let origin = origin.ok_or("source has no site ID")?;
    let page = text(&mut reader, PAGE)?;
    let changes: Vec<serde_json::Value> =
        serde_json::from_slice(&page).map_err(|error| error.to_string())?;
    let site_hex: String = origin.iter().map(|byte| format!("{byte:02X}")).collect();
    if changes.len() != 2
        || changes.iter().any(|change| {
            change["origin"] != site_hex
                || change["seq"] != 1
                || change["table"] != "mesh_settings"
                || change["pk"] != r#"["selfcheck"]"#
                || change["op"] != "insert"
        })
        || changes[0]["column"] != "-row"
        || !changes[0]["value"].is_null()
        || changes[1]["column"] != "value"
        || !changes[1]["value"].is_string()
    {
        return Err("state-selfcheck expected one captured mesh insert".into());
    }
    let origin_parameter = param(4, &origin);
    let mut seq = [1; 9];
    seq[1..].copy_from_slice(&1i64.to_le_bytes());
    execute(
        &mut peer,
        DB_EXEC,
        &[b"BEGIN; UPDATE sync_meta SET applying=1 WHERE id=1"],
    )?;
    execute(&mut peer, DB_EXEC, &[APPLY, &origin_parameter, &seq])?;
    execute(
        &mut peer,
        DB_EXEC,
        &[
            br#"
        INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
        SELECT (SELECT id FROM sync_batches),value->>'table',CAST(value->>'pk' AS BLOB),
            value->>'column',value->>'value',1,'smoke',value->>'op' FROM json_each(?)
    "#,
            &param(3, &page),
        ],
    )?;
    execute(
        &mut peer,
        DB_EXEC,
        &[br#"
        INSERT INTO mesh_settings(key,value)
        SELECT json_extract(CAST(pk AS TEXT),'$[0]'),value FROM sync_log
        WHERE "table"='mesh_settings' AND "column"='value' AND op='insert'
    "#],
    )?;
    execute(
        &mut peer,
        DB_EXEC,
        &[
            b"INSERT INTO peer_positions VALUES(?,?)",
            &origin_parameter,
            &seq,
        ],
    )?;
    execute(
        &mut peer,
        DB_EXEC,
        &[b"UPDATE sync_meta SET applying=0 WHERE id=1; COMMIT"],
    )?;
    drop(peer);
    let mut peer = open(library, &peer_path, true)?;
    if text(
        &mut peer,
        b"SELECT value FROM mesh_settings WHERE key='selfcheck'",
    )? != b"ok"
    {
        return Err("state-selfcheck failed to replicate a field".into());
    }
    let mut positions = 0;
    rows(&mut peer, READ_POSITIONS, 2, |row| {
        positions += 1;
        if take_cell::<16>(row, 4)? != origin || take_integer(row)? != 1 {
            return Err("state-selfcheck stored the wrong peer cursor".into());
        }
        Ok(())
    })?;
    if positions != 1 {
        return Err("state-selfcheck did not store exactly one peer cursor".into());
    }
    Ok(())
}

fn text(db: &mut Handle, sql: &[u8]) -> Result<Vec<u8>, String> {
    let mut value = None;
    statement_rows(db, PREPARE, sql, 1, |row| {
        let kind = take::<1>(row)?;
        let length = u32::from_le_bytes(take(row)?) as usize;
        if value.is_some() || kind != [3] || row.len() != length {
            return Err("state-selfcheck received an unexpected SQLite text result".into());
        }
        value = Some(row.to_vec());
        *row = &[];
        Ok(())
    })?;
    value.ok_or_else(|| {
        format!(
            "state-selfcheck found no rows for {}",
            String::from_utf8_lossy(sql)
        )
    })
}

fn param(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut value = vec![kind];
    value.extend_from_slice(data);
    value
}

struct Scratch(PathBuf);

impl Scratch {
    fn create() -> std::io::Result<Self> {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ap-host-state-selfcheck-{}-{suffix}",
            std::process::id()
        ));
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
