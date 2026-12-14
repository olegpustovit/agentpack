use super::*;

pub(in crate::state::agent_defaults) fn handle(
    db: &mut Handle,
    request: &mut Request,
    home: &Path,
    limits: &mut LoginLimits,
) -> Result<Reply, Failure> {
    const CONFLICT: Failure = (409, "gateway already claimed");
    const SAVE_OWNER: Failure = (500, "could not claim gateway");
    const CLEANUP: Failure = (500, "account created; legacy file cleanup failed");
    // Initial setup is available only to a direct loopback browser.
    if [
        "Forwarded",
        "X-Forwarded-For",
        "X-Forwarded-Host",
        "X-Forwarded-Proto",
    ]
    .into_iter()
    .any(|name| !unique_header(request, name).is_ok_and(|value| value.is_none_or(str::is_empty)))
    {
        return Err((403, "unrecognized gateway host"));
    }
    let input = credentials(request, true)?;
    if !(1..=254).contains(&input.email.trim().len()) {
        return Err((400, "email must contain 1 to 254 bytes"));
    }
    let email = normalize_email(&input.email)
        .ok_or((400, "enter an email address without a display name"))?;
    let (address, local) = client_address(request);
    if let Some(reply) = limits.refuse(address, local, &email) {
        return Ok(reply);
    }
    if claimed(db)? {
        return Err(CONFLICT);
    }
    let password_hash = if let Some(hash) = legacy_hash(home)? {
        let password = input
            .current_password
            .as_deref()
            .unwrap_or_default()
            .as_bytes();
        let matched = bcrypt::verify(&password[..password.len().min(72)], &hash).unwrap_or(false);
        if !matched || !(1..=72).contains(&password.len()) {
            limits.failed(address, &email);
            return Err((401, "invalid current password"));
        }
        hash
    } else {
        if !(12..=72).contains(&input.password.len()) {
            return Err((400, "password must contain 12 to 72 bytes"));
        }
        bcrypt::hash_with_result(&input.password, bcrypt::DEFAULT_COST)
            .map_err(|_| (500, "hash password"))?
            .format_for_version(bcrypt::Version::TwoA)
    };
    let email_param = text_param(&email);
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
    for name in ["root-password", "setup-token"] {
        match std::fs::remove_file(home.join("network").join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(CLEANUP),
        }
    }
    issue_session(db, limits, &email, epoch)
}
