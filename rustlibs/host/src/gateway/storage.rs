//! `ap gateway storage` and `ap gateway compact`.
use super::*;
use crate::state::{self, bootstrap, statement_rows};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::path::Path;

const KEPT: &str = "state.db.before-compact";
const COPY: &str = "state.db.compacting";

pub(crate) fn report() -> Result<(), String> {
    let home = lifecycle::home()?;
    let mut db = bootstrap::open(&home, &libraries::load_pinned("db")?)?;
    print!("{}", describe(&mut db, &home, state::now_ms()?)?);
    Ok(())
}

fn number(db: &mut Handle, sql: &str) -> Result<i64, String> {
    let mut value = None;
    statement_rows(db, DB_PREPARE, sql.as_bytes(), 1, |row| {
        value = Some(take_integer(row)?);
        Ok(())
    })?;
    value.ok_or_else(|| "missing database value".into())
}

/// Bytes the rows and indexes use, and bytes free inside the file.
fn pages(db: &mut Handle) -> Result<(u64, u64), String> {
    let size = number(db, "PRAGMA page_size")?;
    let free = number(db, "PRAGMA freelist_count")?;
    let used = number(db, "PRAGMA page_count")? - free;
    Ok(((used * size) as u64, (free * size) as u64))
}

fn size(bytes: u64) -> String {
    match bytes {
        0x4000_0000.. => format!("{:.1} GB", bytes as f64 / f64::from(1 << 30)),
        _ => format!("{:.1} MB", bytes as f64 / f64::from(1 << 20)),
    }
}

fn attachments(home: &Path) -> u64 {
    let Ok(sessions) = fs::read_dir(home.join("network/sessions")) else {
        return 0;
    };
    sessions
        .flatten()
        .filter_map(|session| fs::read_dir(session.path().join("blobs")).ok())
        .flat_map(|blobs| blobs.flatten())
        .filter_map(|blob| blob.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

fn describe(db: &mut Handle, home: &Path, now: i64) -> Result<String, String> {
    let mut out = String::new();
    for name in ["state.db", "state.db-wal", KEPT, "archive.db"] {
        if let Ok(metadata) = fs::metadata(home.join(name)) {
            let _ = writeln!(out, "{name:<26}{}", size(metadata.len()));
        }
    }
    let _ = writeln!(out, "{:<26}{}", "chat attachments", size(attachments(home)));
    let (used, free) = pages(db)?;
    let _ = writeln!(
        out,
        "{:<26}{} (`ap gateway compact` returns it)",
        "free inside state.db",
        size(free)
    );
    let mut tables = Vec::new();
    let listed = statement_rows(
        db,
        DB_PREPARE,
        b"SELECT coalesce(s.tbl_name,d.name),sum(d.pgsize) FROM dbstat d
          LEFT JOIN sqlite_schema s ON s.name=d.name GROUP BY 1 ORDER BY 2 DESC LIMIT 8",
        2,
        |row| {
            tables.push((db_string(row)?, take_integer(row)? as u64));
            Ok(())
        },
    );
    match listed {
        Ok(()) => {
            out.push_str("Largest tables, indexes included:\n");
            for (name, bytes) in tables {
                let _ = writeln!(out, "  {name:<24}{}", size(bytes));
            }
        }
        Err(_) => out.push_str("Table sizes need a newer database library.\n"),
    }
    let today = now / 86_400_000;
    let mut earlier = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT day,bytes FROM storage_samples WHERE day>=?1 AND day<?2 ORDER BY day LIMIT 1",
        &[&integer(today - 7), &integer(today)],
        2,
        |row| {
            earlier = Some((take_integer(row)?, take_integer(row)? as u64));
            Ok(())
        },
    )?;
    match earlier {
        Some((day, before)) => {
            let days = (today - day) as u64;
            let sign = if used < before { '-' } else { '+' };
            let _ = writeln!(
                out,
                "Growth: {sign}{} a day over {days} days",
                size(used.abs_diff(before) / days)
            );
        }
        None => out.push_str("Growth: no earlier sample yet; the gateway takes one a day.\n"),
    }
    Ok(out)
}

pub(crate) fn compact(confirm: bool) -> Result<(), String> {
    let home = lifecycle::home()?;
    let kept = home.join(KEPT);
    if confirm {
        fs::remove_file(&kept).map_err(|error| format!("delete {}: {error}", kept.display()))?;
        println!("Deleted {}", kept.display());
        return Ok(());
    }
    if std::env::var_os("AGENTPACK_SESSION").is_some_and(|value| !value.is_empty()) {
        return Err(
            "run this from a terminal outside a chat: the chat holds the database open".into(),
        );
    }
    if kept.try_exists().map_err(|error| error.to_string())? {
        return Err(format!(
            "{} is left from the last compaction; run `ap gateway compact --confirm` first",
            kept.display()
        ));
    }
    let library = libraries::load_pinned("db")?;
    let running = entrypoint::running_origin(&home, std::time::Duration::from_secs(1)).is_some();
    if running {
        stop_gateway()?;
    }
    let result = rewrite(&home, &library, free_space);
    if running {
        entrypoint::ensure_gateway(&home)
            .map_err(|error| format!("restart the gateway with `ap gateway start`: {error}"))?;
    }
    let (before, after) = result?;
    println!(
        "state.db went from {} to {}. The previous file is kept as {}; run `ap gateway compact --confirm` to delete it.",
        size(before),
        size(after),
        kept.display()
    );
    Ok(())
}

#[cfg(unix)]
fn free_space(home: &Path) -> Result<u64, String> {
    let disk = rustix::fs::statvfs(home).map_err(|error| format!("read free space: {error}"))?;
    Ok(disk.f_bavail.saturating_mul(disk.f_frsize))
}

#[cfg(not(unix))]
fn free_space(_: &Path) -> Result<u64, String> {
    Err("compacting needs macOS or Linux".into())
}

/// Swaps in a smaller, verified copy of state.db and keeps the original beside it.
/// Any failure leaves the original in place. Returns both sizes.
fn rewrite(
    home: &Path,
    library: &libraries::VerifiedLibrary,
    free: impl FnOnce(&Path) -> Result<u64, String>,
) -> Result<(u64, u64), String> {
    let (database, copy, kept) = (home.join("state.db"), home.join(COPY), home.join(KEPT));
    // Holding these, no gateway starts and no process opens the file being replaced.
    let gateway = lifecycle::open_lock(
        &lifecycle::private_network(home)?.join("gateway.lock"),
        true,
    )?;
    gateway
        .try_lock()
        .map_err(|_| "the gateway is still running")?;
    let swap = bootstrap::swap_lock(home)?;
    swap.lock()
        .map_err(|error| format!("lock the database: {error}"))?;
    let mut db = bootstrap::open_locked(home, library)?;
    let result = copy_database(&mut db, home, &copy, free);
    drop(db);
    let swapped = result.and_then(|()| {
        let size = |path: &Path| {
            fs::metadata(path)
                .map(|m| m.len())
                .map_err(|e| e.to_string())
        };
        let sizes = (size(&database)?, size(&copy)?);
        // Linked first, so state.db exists at every moment.
        fs::hard_link(&database, &kept).map_err(|error| format!("keep the original: {error}"))?;
        if let Err(error) = fs::rename(&copy, &database) {
            let _ = fs::remove_file(&kept);
            return Err(format!("swap in the copy: {error}"));
        }
        #[cfg(unix)]
        File::open(home)
            .and_then(|dir| dir.sync_all())
            .map_err(|error| error.to_string())?;
        Ok(sizes)
    });
    if swapped.is_err() {
        let _ = fs::remove_file(&copy);
    }
    swapped
}

fn copy_database(
    db: &mut Handle,
    home: &Path,
    copy: &Path,
    free: impl FnOnce(&Path) -> Result<u64, String>,
) -> Result<(), String> {
    const BUSY: &str = "another process still has the database open; stop chats and terminals \
        (`ap gateway stop-agents`) and try again";
    execute(db, DB_EXEC, &[b"PRAGMA busy_timeout(2000)"])?;
    // Leaving WAL works only for the sole connection, and folds the WAL into the file.
    let mut alone = false;
    statement_rows(db, DB_PREPARE, b"PRAGMA journal_mode=DELETE", 1, |row| {
        alone = db_string(row)? == "delete";
        Ok(())
    })
    .map_err(|_| BUSY)?;
    if !alone {
        return Err(BUSY.into());
    }
    execute(
        db,
        DB_EXEC,
        &[b"PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT"],
    )
    .map_err(|_| BUSY)?;
    let (used, _) = pages(db)?;
    // The copy, SQLite's sort files and room to keep running.
    let needed = used + used / 4 + (256 << 20);
    let available = free(home)?;
    if available < needed {
        return Err(format!(
            "not enough free space: {} needed, {} available",
            size(needed),
            size(available)
        ));
    }
    // A copy left by an interrupted run is ours to replace.
    match fs::remove_file(copy) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("remove {}: {error}", copy.display()))
        }
        _ => {}
    }
    let mut create = OpenOptions::new();
    create.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut create, 0o600);
    create
        .open(copy)
        .map_err(|error| format!("create {}: {error}", copy.display()))?;
    let path = text_param(copy.to_str().ok_or("the database path is not Unicode")?);
    execute(db, DB_EXEC, &[b"VACUUM INTO ?", &path])?;
    execute(db, DB_EXEC, &[b"ATTACH ? AS copy", &path])?;
    verify(db)?;
    execute(db, DB_EXEC, &[b"DETACH copy"])?;
    File::open(copy)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("flush {}: {error}", copy.display()))
}

/// The attached copy must be sound and hold the same schema and row counts.
fn verify(db: &mut Handle) -> Result<(), String> {
    let mut sound = false;
    statement_rows(
        db,
        DB_PREPARE,
        b"PRAGMA copy.integrity_check(1)",
        1,
        |row| {
            sound = db_string(row)? == "ok";
            Ok(())
        },
    )?;
    let schema = number(
        db,
        "SELECT count(*) FROM (SELECT type,name,sql FROM main.sqlite_schema
         EXCEPT SELECT type,name,sql FROM copy.sqlite_schema)",
    )?;
    let mut tables = Vec::new();
    statement_rows(
        db,
        DB_PREPARE,
        b"SELECT name FROM main.sqlite_schema WHERE type='table'",
        1,
        |row| {
            tables.push(db_string(row)?.replace('"', "\"\""));
            Ok(())
        },
    )?;
    for table in tables {
        let same = format!(
            r#"SELECT (SELECT count(*) FROM main."{table}")=(SELECT count(*) FROM copy."{table}")"#
        );
        sound &= number(db, &same)? == 1;
    }
    if !sound || schema != 0 {
        return Err("the copy does not match the original".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Option<(libraries::VerifiedLibrary, tempfile::TempDir)> {
        let path = std::env::var_os("AGENTPACK_RUST_DB")?;
        let library = libraries::open_test_lib(Path::new(&path), "libap_db").unwrap();
        let home = tempfile::tempdir().unwrap();
        let mut db = bootstrap::open(home.path(), &library).unwrap();
        for sql in [
            "INSERT INTO conversation_events(session_id,seq,body)
             SELECT 's',value,json_object('seq',value,'text',hex(zeroblob(100000))) FROM json_each('[1,2,3,4,5,6,7,8]')",
            "DELETE FROM conversation_events WHERE seq>1",
            "DELETE FROM sync_log",
        ] {
            execute(&mut db, DB_EXEC, &[sql.as_bytes()]).unwrap();
        }
        Some((library, home))
    }
    fn plenty(_: &Path) -> Result<u64, String> {
        Ok(u64::MAX)
    }
    fn events(home: &Path, library: &libraries::VerifiedLibrary) -> i64 {
        let mut db = bootstrap::open(home, library).unwrap();
        number(&mut db, "SELECT count(*) FROM conversation_events").unwrap()
    }

    #[test]
    fn compact_swaps_in_a_smaller_copy_and_keeps_the_original() {
        let Some((library, home)) = home() else {
            return;
        };
        let (before, after) = rewrite(home.path(), &library, plenty).unwrap();
        assert!(after < before, "{after} < {before}");
        assert_eq!(fs::metadata(home.path().join(KEPT)).unwrap().len(), before);
        assert!(!home.path().join(COPY).exists());
        assert_eq!(events(home.path(), &library), 1);

        let mut db = bootstrap::open(home.path(), &library).unwrap();
        let today = state::now_ms().unwrap() / 86_400_000;
        let sample = format!("INSERT INTO storage_samples VALUES ({},0)", today - 2);
        execute(&mut db, DB_EXEC, &[sample.as_bytes()]).unwrap();
        let report = describe(&mut db, home.path(), today * 86_400_000).unwrap();
        for line in [KEPT, "conversation_events", "Growth: +", "over 2 days"] {
            assert!(report.contains(line), "{line} in {report}");
        }
    }

    #[test]
    fn a_failed_compaction_leaves_the_original_in_use() {
        let Some((library, home)) = home() else {
            return;
        };
        let untouched = |step: &str| {
            assert!(!home.path().join(KEPT).exists(), "{step}");
            assert!(!home.path().join(COPY).is_file(), "{step}");
            assert_eq!(events(home.path(), &library), 1, "{step}");
        };
        let open = bootstrap::open(home.path(), &library).unwrap();
        let error = rewrite(home.path(), &library, plenty).unwrap_err();
        assert!(error.contains("still has the database open"), "{error}");
        drop(open);
        untouched("another connection");
        let error = rewrite(home.path(), &library, |_| Ok(0)).unwrap_err();
        assert!(error.contains("not enough free space"), "{error}");
        untouched("no space");
        fs::create_dir(home.path().join(COPY)).unwrap();
        rewrite(home.path(), &library, plenty).unwrap_err();
        untouched("copy cannot be written");
    }
}
