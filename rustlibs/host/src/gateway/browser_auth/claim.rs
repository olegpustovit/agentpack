use super::*;

const CONFLICT: Failure = (409, "gateway already claimed");
const SAVE_OWNER: Failure = (500, "could not claim gateway");
const CLEANUP: Failure = (500, "account created; legacy file cleanup failed");

pub(crate) fn command(email: &str) -> Result<(), String> {
    let email = accounts::normalize_email(email)?;
    let home = lifecycle::home()?;
    let library = crate::libraries::load_pinned("db")?;
    let mut db = crate::state::bootstrap::open(&home, &library)?;
    if claimed(&mut db).map_err(|(_, message)| message)? {
        return Err(CONFLICT.1.into());
    }
    let password = accounts::read_password()?;
    create_owner(&mut db, &home, &email, &password, &password).map_err(|(_, message)| message)?;
    println!("Claimed gateway for {email}");
    Ok(())
}

pub(in crate::gateway) fn handle(
    db: &mut Handle,
    request: &mut Request,
    home: &Path,
    limits: &mut LoginLimits,
) -> Result<Reply, Failure> {
    let input = credentials(request, true)?;
    let email = accounts::normalize_email(&input.email).map_err(|error| (400, error))?;
    let (address, local) = client_address(request);
    if let Some(reply) = limits.refuse(address, local, &email) {
        return Ok(reply);
    }
    let epoch = create_owner(
        db,
        home,
        &email,
        &input.password,
        input.current_password.as_deref().unwrap_or_default(),
    )
    .inspect_err(|(status, _)| {
        if *status == 401 {
            limits.failed(address, &email);
        }
    })?;
    issue_session(db, limits, &email, epoch, request.secure, false)
}

fn create_owner(
    db: &mut Handle,
    home: &Path,
    email: &str,
    password: &str,
    current_password: &str,
) -> Result<i64, Failure> {
    if claimed(db)? {
        return Err(CONFLICT);
    }
    let password_hash = if let Some(hash) = legacy_hash(home)? {
        let password = current_password.as_bytes();
        let matched = bcrypt::verify(&password[..password.len().min(72)], &hash).unwrap_or(false);
        if !matched || !(1..=72).contains(&password.len()) {
            return Err((401, "invalid current password"));
        }
        hash
    } else {
        if !(12..=72).contains(&password.len()) {
            return Err((400, accounts::PASSWORD_LENGTH_ERROR));
        }
        accounts::hash_password(password).map_err(|error| (500, error))?
    };
    let email_param = text_param(email);
    let password_param = text_param(&password_hash);
    let epoch = transaction(db, true, |db| {
        if claimed(db)? {
            return Err(CONFLICT);
        }
        // The existing replication triggers capture the new owner with the account epoch.
        exec(db, &[b"INSERT INTO users(email,password_hash,role,created_at,sessions_valid_after,incarnation)
            VALUES(?,?,'owner',?,coalesce((SELECT cast(value AS INTEGER) FROM mesh_settings WHERE key='account_epoch'),0),lower(hex(randomblob(16))))",
            &email_param, &password_param, &integer(now_ms()?)])
            .map_err(|_| SAVE_OWNER)?;
        integer_query(
            db,
            b"SELECT sessions_valid_after FROM users WHERE email=?",
            &[&email_param],
        )
        .map_err(|_| ACCOUNT_UNAVAILABLE)?
        .ok_or(ACCOUNT_UNAVAILABLE)
    })?;
    accounts::remove_legacy(home).map_err(|_| CLEANUP)?;
    Ok(epoch)
}
