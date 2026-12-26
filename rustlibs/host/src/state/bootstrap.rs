use super::{execute, Handle, CAP_OPEN_MODES, CAP_TYPED_READS, DB_EXEC, DB_OPEN};
use crate::libraries::{self, VerifiedLibrary};
#[cfg(unix)]
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

// libap_db 1.2 owns the canonical fresh schema and the bootstrap transaction.
const CAP_BOOTSTRAP: u64 = 1 << 12;
const DB_BOOTSTRAP: u32 = 39;

pub(crate) fn init() -> Result<(), String> {
    let home =
        libraries::agentpack_home().ok_or("cannot resolve Agentpack home; set AGENTPACK_HOME")?;
    let library = libraries::load_pinned("db")?;
    open(&home, &library)?;
    Ok(())
}

/// `ap gateway compact` holds this exclusively while it replaces state.db.
pub(crate) fn swap_lock(home: &Path) -> Result<std::fs::File, String> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("state.db.lock"))
        .map_err(|error| format!("open the database lock: {error}"))
}

pub(crate) fn open(home: &Path, library: &VerifiedLibrary) -> Result<Handle, String> {
    // A home without a database has nothing to replace, and may not exist yet.
    let swap = match home.join("state.db").is_file() {
        true => Some(swap_lock(home)?),
        false => None,
    };
    if let Some(lock) = &swap {
        lock.lock_shared()
            .map_err(|error| format!("wait for the database: {error}"))?;
    }
    open_locked(home, library)
}

/// `open` for the holder of `swap_lock`.
pub(crate) fn open_locked(home: &Path, library: &VerifiedLibrary) -> Result<Handle, String> {
    let required = CAP_OPEN_MODES | CAP_TYPED_READS;
    if library.info.caps & required != required {
        return Err("installed libap_db lacks writable typed state capabilities".into());
    }
    let path = std::path::absolute(home.join("state.db")).map_err(|error| error.to_string())?;
    #[cfg(windows)]
    if path.to_str().is_none() {
        return Err("state database requires a Unicode Windows path".into());
    }
    if !regular(&path)? {
        require_bootstrap(library)?;
        prepare_fresh_file(&path)?;
        if !regular(&path)? {
            return Err(format!("missing state database: {}", path.display()));
        }
    }
    #[cfg(windows)]
    {
        crate::platform::private_directory(path.parent().ok_or("missing state directory")?)?;
        crate::platform::private_file(&path, false)?;
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        let sidecar = Path::new(&sidecar);
        #[cfg(unix)]
        regular(sidecar)?;
        #[cfg(windows)]
        if regular(sidecar)? {
            match crate::platform::private_sqlite_sidecar(sidecar) {
                Err(error) if regular(sidecar)? => return Err(error),
                _ => {}
            }
        }
    }
    let mut db = library.allocate()?;
    execute(
        &mut db,
        DB_OPEN,
        &[path.as_os_str().as_encoded_bytes(), &[2]],
    )
    .map_err(|error| format!("open {}: {error}", path.display()))?;
    execute(
        &mut db,
        DB_EXEC,
        &[b"PRAGMA busy_timeout(30000); PRAGMA foreign_keys(1); PRAGMA synchronous(FULL)"],
    )?;
    if let Err(schema_error) = super::current_schema(&mut db) {
        let mut empty = false;
        super::statement_rows(
            &mut db,
            super::DB_PREPARE,
            b"SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)",
            1,
            |row| {
                empty = super::take_integer(row)? == 1;
                Ok(())
            },
        )?;
        if !empty {
            // A concurrent bootstrap can commit between the version and emptiness reads.
            if super::current_schema(&mut db).is_err() {
                crate::gateway::replication::migrations::upgrade(&mut db)?;
                super::current_schema(&mut db).map_err(|_| schema_error)?;
            }
        } else {
            require_bootstrap(library)?;
            #[cfg(unix)]
            {
                ensure_private_home(path.parent().ok_or("missing state directory")?)?;
                ensure_private_file(&path)?;
            }
            execute(&mut db, DB_BOOTSTRAP, &[b""])
                .map_err(|error| format!("initialize {}: {error}", path.display()))?;
            super::current_schema(&mut db)?;
        }
    }
    let mut wal = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let changed = super::statement_rows(
            &mut db,
            super::DB_PREPARE,
            b"PRAGMA journal_mode=WAL",
            1,
            |row| {
                wal = super::take_cell::<3>(row, 3)? == *b"wal";
                Ok(())
            },
        );
        match changed {
            Ok(()) => break,
            // SQLite skips the busy timeout when two connections change a new file's journal at once.
            Err(error)
                if error.to_string().contains("database is locked")
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(error) => return Err(format!("enable WAL on {}: {error}", path.display())),
        }
    }
    if !wal {
        return Err(format!("SQLite did not enable WAL on {}", path.display()));
    }
    Ok(db)
}

pub(crate) fn require_bootstrap(library: &VerifiedLibrary) -> Result<(), String> {
    if library.info.caps & CAP_BOOTSTRAP == 0 {
        return Err(
            "state initialization requires a pinned libap_db with the fresh bootstrap capability"
                .into(),
        );
    }
    Ok(())
}

fn regular(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(format!(
            "state database must be a regular file: {}",
            path.display()
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("inspect {}: {error}", path.display())),
    }
}

#[cfg(unix)]
fn prepare_fresh_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let home = path.parent().ok_or("missing state directory")?;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(home)
        .map_err(|error| format!("create {}: {error}", home.display()))?;
    ensure_private_home(home)?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(format!("create {}: {error}", path.display())),
    }
}

#[cfg(unix)]
pub(crate) fn ensure_private_home(home: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = home.symlink_metadata().map_err(|error| error.to_string())?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "fresh state requires a private directory: {}",
            home.display()
        ));
    }
    if metadata.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(home, fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("protect {}: {error}", home.display()))?;
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_private_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = path.symlink_metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "fresh state requires a private regular file: {}",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn prepare_fresh_file(path: &Path) -> Result<(), String> {
    crate::platform::private_directory(path.parent().ok_or("missing state directory")?)?;
    crate::platform::private_file(path, true)
}
