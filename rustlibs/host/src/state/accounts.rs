use super::{
    DB_EXEC, DB_PREPARE, Handle, bound_rows, db_string, execute, integer, now_ms, take_integer,
    text_param,
};
use crate::libraries;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

pub(crate) const USER_HELP: &str = "Manage gateway accounts offline

USAGE
  ap gateway user [command] [--flags]

COMMANDS
  add EMAIL          Gateway user add EMAIL
  disable EMAIL      Gateway user disable EMAIL
  list               Gateway user list

FLAGS
  --debug            Print launch diagnostics
  --definition-root  External directory holding agentpack.toml and pack.lock
  --env              External environment name or path (fails if missing; no fallthrough)
  -h --help          Help for user
  --mode             Project-Local mode to stage
  --no-progress      Disable progress output
  --project-root     Legacy single root (definition+workspace when no split flags)
  --proxy            Route Claude through the agentpack proxy
  -q --quiet         Suppress status output
  --strict-external  Refuse workspace overlay writes (Cursor/Agy)
  -v --version       Print the agentpack version
  --workspace        Checkout / agent cwd for .agents and overlays
  --yolo             Enable unattended harness execution
";

pub(crate) enum Command<'a> {
    List,
    Add(&'a str),
    Disable(&'a str),
    Password(&'a str),
    Bind(&'a str),
    ResetOwner,
}

pub(crate) fn run(command: Command<'_>) -> Result<(), String> {
    let home =
        libraries::agentpack_home().ok_or("cannot resolve Agentpack home; set AGENTPACK_HOME")?;
    if matches!(command, Command::List) {
        return list(&home);
    }
    let library = libraries::load_pinned("db")?;
    let mut db = super::bootstrap::open(&home, &library)?;
    match command {
        Command::List => unreachable!(),
        Command::ResetOwner => reset_owner(&mut db, &home),
        Command::Bind(input) => {
            let email = text_param(&normalize_email(input)?);
            write_transaction(&mut db, |db| {
                if !changed(
                    db,
                    b"UPDATE local_node SET account_email=? WHERE id=1
                    AND EXISTS(SELECT 1 FROM users WHERE email=? AND disabled=0) RETURNING 1",
                    &[&email, &email],
                )? {
                    return Err("choose an enabled gateway account".into());
                }
                Ok(())
            })?;
            writeln!(io::stdout().lock(), "Local gateway actions now use {input}")
                .map_err(|error| error.to_string())
        }
        Command::Add(input) | Command::Password(input) => {
            let password = read_password()?;
            let email = text_param(&normalize_email(input)?);
            if !(12..=72).contains(&password.len()) {
                return Err(PASSWORD_LENGTH_ERROR.into());
            }
            let hash = text_param(&hash_password(&password)?);
            drop(password);
            write_transaction(&mut db, |db| {
                if matches!(command, Command::Add(_)) {
                    add(db, &email, &hash)
                } else {
                    if !revoke_sessions(db, &email, now_ms()?)? {
                        return Err("user not found".into());
                    }
                    execute(
                        db,
                        DB_EXEC,
                        &[
                            b"UPDATE users SET password_hash=? WHERE email=?",
                            &hash,
                            &email,
                        ],
                    )
                }
            })?;
            writeln!(io::stdout().lock(), "Saved account {input}")
                .map_err(|error| error.to_string())
        }
        Command::Disable(input) => {
            let email = text_param(&normalize_email(input)?);
            write_transaction(&mut db, |db| {
                if !revoke_sessions(db, &email, now_ms()?)? {
                    return Err("user not found".into());
                }
                execute(
                    db,
                    DB_EXEC,
                    &[b"UPDATE users SET disabled=1 WHERE email=?", &email],
                )
            })?;
            writeln!(io::stdout().lock(), "Disabled {input}").map_err(|error| error.to_string())
        }
    }
}

fn reset_owner(db: &mut Handle, home: &Path) -> Result<(), String> {
    write!(
        io::stderr().lock(),
        "Type reset to remove every gateway account and revoke all logins: "
    )
    .map_err(|error| error.to_string())?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|error| error.to_string())?;
    if !answer.ends_with('\n') {
        return Err("EOF".into());
    }
    if answer.trim() != "reset" {
        return Err("owner reset cancelled".into());
    }
    write_transaction(db, |db| {
        // A recreated email must not revive tokens issued before the replicated reset.
        execute(db, DB_EXEC, &[b"INSERT INTO mesh_settings(key,value)
            SELECT 'account_epoch',cast(max(?,coalesce((SELECT max(sessions_valid_after) FROM users),0)+1,
            coalesce((SELECT max(session_epoch) FROM auth_sessions),0)+1,
            coalesce((SELECT cast(value AS INTEGER) FROM mesh_settings WHERE key='account_epoch'),0)+1) AS TEXT)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value", &integer(now_ms()?)])?;
        execute(db, DB_EXEC, &[b"UPDATE local_node SET join_peer='',account_email='' WHERE id=1;
            DELETE FROM auth_sessions;
            DELETE FROM oauth_tokens;
            DELETE FROM mcp_credential_approvals;
            DELETE FROM mcp_credentials;
            DELETE FROM users"])
    }).map_err(|error| format!("reset gateway owner: {error}"))?;
    remove_legacy(home).map_err(|error| format!("remove legacy account file: {error}"))?;
    writeln!(
        io::stdout().lock(),
        "Owner reset. Open the gateway to claim it again."
    )
    .map_err(|error| error.to_string())
}

pub(crate) fn remove_legacy(home: &Path) -> io::Result<()> {
    let directory = home.join("network");
    match directory.symlink_metadata() {
        Ok(info) if info.is_dir() => (),
        Ok(_) => return Err(io::Error::other("invalid network directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    for name in ["root-password", "setup-token"] {
        match std::fs::remove_file(directory.join(name)) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn list(home: &Path) -> Result<(), String> {
    let path = std::path::absolute(home.join("state.db")).map_err(|error| error.to_string())?;
    let metadata = path
        .symlink_metadata()
        .map_err(|error| format!("inspect {}: {error}", path.display()))?;
    let mut db = super::open_read_only(&path, metadata, super::CAP_TYPED_READS)?;
    super::current_schema(&mut db)?;
    let mut stdout = io::stdout().lock();
    super::statement_rows(
        &mut db,
        DB_PREPARE,
        b"SELECT email,role,disabled FROM users ORDER BY email",
        3,
        |row| {
            let email = db_string(row)?;
            let role = db_string(row)?;
            let disabled = take_integer(row)? != 0;
            writeln!(stdout, "{email}\t{role}\tdisabled={disabled}")
                .map_err(|error| error.to_string())
        },
    )
}

fn add(db: &mut Handle, email: &[u8], hash: &[u8]) -> Result<(), String> {
    let mut claimed = false;
    super::statement_rows(
        db,
        DB_PREPARE,
        b"SELECT EXISTS(SELECT 1 FROM users)",
        1,
        |row| {
            claimed = take_integer(row)? == 1;
            Ok(())
        },
    )?;
    if !claimed {
        return Err("claim the gateway before adding users".into());
    }
    if !changed(db, b"INSERT INTO users(email,password_hash,role,created_at,sessions_valid_after,incarnation)
        VALUES(?,?,'member',?,coalesce((SELECT cast(value AS INTEGER) FROM mesh_settings WHERE key='account_epoch'),0),lower(hex(randomblob(16))))
        ON CONFLICT(email) DO NOTHING RETURNING 1", &[email, hash, &integer(now_ms()?)])? {
        return Err("UNIQUE constraint failed: users.email".into());
    }
    Ok(())
}

pub(crate) fn revoke_sessions(db: &mut Handle, email: &[u8], now: i64) -> Result<bool, String> {
    // Give the new epoch precedence over every token, even in the same clock tick.
    let revoked = changed(db, b"UPDATE users SET sessions_valid_after=max(?,sessions_valid_after+1,
        COALESCE((SELECT max(created_at)+1 FROM auth_sessions WHERE email=?),0)) WHERE email=? RETURNING 1",
        &[&integer(now), email, email])?;
    if revoked {
        execute(
            db,
            DB_EXEC,
            &[b"DELETE FROM auth_sessions WHERE email=?", email],
        )?;
    }
    Ok(revoked)
}

fn changed(db: &mut Handle, sql: &[u8], parameters: &[&[u8]]) -> Result<bool, String> {
    let mut changed = false;
    bound_rows(db, DB_PREPARE, sql, parameters, 1, |row| {
        changed = take_integer(row)? == 1;
        Ok(())
    })?;
    Ok(changed)
}

fn write_transaction(
    db: &mut Handle,
    action: impl FnOnce(&mut Handle) -> Result<(), String>,
) -> Result<(), String> {
    execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    let result = super::current_schema(db)
        .and_then(|_| action(db))
        .and_then(|_| execute(db, DB_EXEC, &[b"COMMIT"]));
    if result.is_err() {
        let _ = execute(db, DB_EXEC, &[b"ROLLBACK"]);
    }
    result
}

pub(crate) fn normalize_email(email: &str) -> Result<String, &'static str> {
    let email = email.trim();
    if !(1..=254).contains(&email.len()) {
        return Err("email must contain 1 to 254 bytes");
    }
    let address = email
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(email);
    let parsed = email_address::EmailAddress::parse_with_options(
        address,
        email_address::Options::default().without_display_text(),
    )
    .map_err(|_| "enter an email address without a display name")?;
    Ok(parsed.email().to_lowercase())
}

pub(crate) fn hash_password(password: &str) -> Result<String, &'static str> {
    bcrypt::hash_with_result(password, bcrypt::DEFAULT_COST)
        .map(|hash| hash.format_for_version(bcrypt::Version::TwoA))
        .map_err(|_| "hash password")
}

pub(crate) const PASSWORD_LENGTH_ERROR: &str = "password must contain 12 to 72 bytes";

pub(crate) fn read_password() -> Result<zeroize::Zeroizing<String>, String> {
    if !io::stdin().is_terminal() {
        return Err("password entry requires an interactive terminal".into());
    }
    let prompt = |label| -> Result<zeroize::Zeroizing<String>, String> {
        let mut stderr = io::stderr().lock();
        write!(stderr, "{label}")
            .and_then(|_| stderr.flush())
            .map_err(|error| error.to_string())?;
        let config = rpassword::ConfigBuilder::new().output_discard();
        #[cfg(unix)]
        let config = config.input_file_path("/dev/stdin");
        let input =
            rpassword::read_password_with_config(config.build()).map(zeroize::Zeroizing::new);
        writeln!(stderr).map_err(|error| error.to_string())?;
        input.map_err(|error| error.to_string())
    };
    let password = prompt("Password: ")?;
    let confirmation = prompt("Confirm password: ")?;
    if *password != *confirmation {
        return Err("passwords do not match".into());
    }
    Ok(password)
}
