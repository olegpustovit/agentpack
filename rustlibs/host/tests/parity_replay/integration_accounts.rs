use super::super::{fs, recording, Deserialize, Duration, Instant, Replay};
use super::integration_service::Process;
use super::{db_value, gateway_db, pin_home, sql};
use nix::poll::{poll, PollFd, PollFlags};
use nix::pty::openpty;
use nix::sys::termios::{tcgetattr, LocalFlags};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};

const ACCOUNTS: &str = "TestRustGatewayUsersGoParity";
const INITIAL: &str = "exact initial fixture password";
const REPLACEMENT: &str = "fixture updated password";
const EPOCH: i64 = 8_000_000_000_000;

#[derive(Deserialize)]
struct AccountCommand {
    args: Vec<String>,
    inputs: Vec<String>,
    stdout: String,
    exit_code: i32,
    message: String,
}

fn terminal(mut command: Command, passwords: &[&str]) -> Output {
    let pair = openpty(None, None).unwrap();
    let (mut master, slave) = (fs::File::from(pair.master), fs::File::from(pair.slave));
    let original = tcgetattr(&slave).unwrap();
    command
        .stdin(slave.try_clone().unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // setsid leaves the slave open after the child exits, so its terminal flags can be checked.
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid()
                .map(|_| ())
                .map_err(std::io::Error::from)
        });
    }
    let mut process = Process(Some(command.spawn().unwrap()));
    drop(command);
    let mut stderr = process.stderr();
    let mut prompts = Vec::new();
    for (password, prompt) in passwords.iter().zip(["Password: ", "Confirm password: "]) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while !prompts.ends_with(prompt.as_bytes()) {
            let mut ready = [PollFd::new(stderr.as_fd(), PollFlags::POLLIN)];
            if poll(&mut ready, 50u16).unwrap() == 0 {
                assert!(Instant::now() < deadline, "timed out waiting for {prompt}");
                continue;
            }
            let mut byte = [0];
            stderr.read_exact(&mut byte).unwrap();
            prompts.push(byte[0]);
            assert!(Instant::now() < deadline, "password prompt missing");
        }
        while tcgetattr(&slave)
            .unwrap()
            .local_flags
            .contains(LocalFlags::ECHO)
        {
            assert!(Instant::now() < deadline, "input mode did not change");
            std::thread::sleep(Duration::from_millis(1));
        }
        master.write_all(password.as_bytes()).unwrap();
        if *password != "\x03" {
            master.write_all(b"\n").unwrap();
        }
    }
    let mut output = process.finish();
    let restored = tcgetattr(&slave).unwrap();
    let mut flags = restored.local_flags;
    if cfg!(target_os = "macos") {
        flags.remove(LocalFlags::PENDIN);
    }
    assert_eq!(restored.input_flags, original.input_flags);
    assert_eq!(restored.output_flags, original.output_flags);
    assert_eq!(restored.control_flags, original.control_flags);
    assert_eq!(flags, original.local_flags);
    assert_eq!(restored.control_chars, original.control_chars);
    drop(slave);
    stderr.read_to_end(&mut prompts).unwrap();
    output.stderr = prompts;
    let mut echo = String::new();
    let _ = master.read_to_string(&mut echo);
    for password in passwords {
        assert!(!echo.contains(password));
        assert!(!String::from_utf8_lossy(&output.stdout).contains(password));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(password));
    }
    output
}

fn command(replay: &Replay, want: &AccountCommand) {
    let mut command = replay.command();
    command.args(&want.args);
    let passwords: Vec<_> = want
        .inputs
        .iter()
        .map(|value| match value.as_str() {
            "initial" => INITIAL,
            "replacement" => REPLACEMENT,
            "short" => "short",
            value => panic!("unexpected password fixture {value}"),
        })
        .collect();
    let output = if passwords.is_empty() {
        command.output().unwrap()
    } else {
        terminal(command, &passwords)
    };
    assert_eq!(output.status.code(), Some(want.exit_code));
    assert_eq!(output.stdout, want.stdout.as_bytes());
    let mut message = std::str::from_utf8(&output.stderr).unwrap();
    if !passwords.is_empty() {
        message = message
            .strip_prefix("Password: \nConfirm password: \n")
            .unwrap();
    }
    message = message.trim().trim_start_matches("ap-host: ");
    let message = message.to_lowercase();
    assert_eq!(
        message.trim_start_matches("add user: sqlite3: constraint failed: "),
        want.message
    );
}

fn prepare(replay: &Replay) -> Option<super::super::libraries::Handle> {
    let library = pin_home(&replay.home, "db")?;
    let mut db = gateway_db(replay, &library);
    sql(
        &mut db,
        &format!("INSERT INTO mesh_settings(key,value) VALUES ('account_epoch',{EPOCH})"),
    );
    Some(db)
}

fn seed_owner(db: &mut super::super::libraries::Handle) {
    sql(db, "INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','fixture-owner')");
}

#[test]
fn recorded_integration_gateway_users_setup_required() {
    let replay = Replay::new();
    let Some(_db) = prepare(&replay) else {
        return;
    };
    let commands = recording::<AccountCommand>(ACCOUNTS, "commands.json");
    for step in &commands[..3] {
        command(&replay, step);
    }
    replay.check_budget(ACCOUNTS);
}

#[test]
fn recorded_integration_gateway_users_add() {
    let replay = Replay::new();
    let Some(mut db) = prepare(&replay) else {
        return;
    };
    let commands = recording::<AccountCommand>(ACCOUNTS, "commands.json");
    seed_owner(&mut db);
    command(&replay, &commands[3]);
    account(&mut db, INITIAL, false, EPOCH, 0, &["insert"]);
    replay.check_budget(ACCOUNTS);
}

fn member_with_sessions(replay: &Replay) -> Option<super::super::libraries::Handle> {
    let mut db = prepare(replay)?;
    seed_owner(&mut db);
    let hash = bcrypt::hash(INITIAL, 4).unwrap();
    sql(&mut db,&format!("INSERT INTO users(email,password_hash,role,incarnation,sessions_valid_after) VALUES ('member@example.com','{hash}','member','0123456789abcdef0123456789abcdef',{EPOCH}); INSERT INTO auth_sessions(token_hash,email,created_at,expires_at,session_epoch) VALUES (x'01','member@example.com',{EPOCH}+777,{EPOCH}+7777,{EPOCH}), (x'02','owner@example.com',{EPOCH}+777,{EPOCH}+7777,{EPOCH});"));
    Some(db)
}

#[test]
fn recorded_integration_gateway_users_duplicate_and_list() {
    let replay = Replay::new();
    let Some(_db) = member_with_sessions(&replay) else {
        return;
    };
    let commands = recording::<AccountCommand>(ACCOUNTS, "commands.json");
    for step in &commands[4..6] {
        command(&replay, step);
    }
    replay.check_budget(ACCOUNTS);
}

#[test]
fn recorded_integration_gateway_users_password_refusals() {
    let replay = Replay::new();
    let Some(mut db) = member_with_sessions(&replay) else {
        return;
    };
    let commands = recording::<AccountCommand>(ACCOUNTS, "commands.json");
    for step in &commands[6..8] {
        command(&replay, step);
    }
    let mut cancel = replay.command();
    cancel.args(&commands[8].args);
    let interrupted = terminal(cancel, &["\x03"]);
    assert!(!interrupted.status.success());
    assert!(interrupted.stdout.is_empty());
    account(&mut db, INITIAL, false, EPOCH, 1, &["insert"]);
    replay.check_budget(ACCOUNTS);
}

#[test]
fn recorded_integration_gateway_users_password() {
    let replay = Replay::new();
    let Some(mut db) = member_with_sessions(&replay) else {
        return;
    };
    let commands = recording::<AccountCommand>(ACCOUNTS, "commands.json");
    command(&replay, &commands[8]);
    account(
        &mut db,
        REPLACEMENT,
        false,
        EPOCH + 778,
        0,
        &["insert", "update"],
    );
    assert_eq!(db_value(&mut db, "SELECT json(count(DISTINCT batch)) FROM sync_log WHERE [table]='users' AND [column] IN ('password_hash','sessions_valid_after') AND op='update' AND pk=CAST(json_array('member@example.com') AS BLOB)"), 1);
    replay.check_budget(ACCOUNTS);
}

#[test]
fn recorded_integration_gateway_users_disable() {
    let replay = Replay::new();
    let Some(mut db) = member_with_sessions(&replay) else {
        return;
    };
    let hash = bcrypt::hash(REPLACEMENT, 4).unwrap();
    sql(&mut db, &format!("UPDATE users SET password_hash='{hash}',sessions_valid_after={EPOCH}+778 WHERE email='member@example.com'; DELETE FROM auth_sessions WHERE email='member@example.com'"));
    sql(&mut db, &format!("INSERT INTO auth_sessions(token_hash,email,created_at,expires_at,session_epoch) VALUES (x'03','member@example.com',{EPOCH}+780,{EPOCH}+7777,{EPOCH}+778)"));
    let commands = recording::<AccountCommand>(ACCOUNTS, "commands.json");
    for step in &commands[9..] {
        command(&replay, step);
    }
    account(
        &mut db,
        REPLACEMENT,
        true,
        EPOCH + 781,
        0,
        &["insert", "update"],
    );
    assert_eq!(
        db_value(
            &mut db,
            "SELECT json(count(*)) FROM auth_sessions WHERE email='owner@example.com'"
        ),
        1
    );
    replay.check_budget(ACCOUNTS);
}

fn account(
    db: &mut super::super::libraries::Handle,
    password: &str,
    disabled: bool,
    epoch: i64,
    sessions: i64,
    operations: &[&str],
) {
    let result: Value = db_value(db, "SELECT json_array(role,length(incarnation),disabled,sessions_valid_after,(SELECT count(*) FROM auth_sessions WHERE email='member@example.com'),password_hash) FROM users WHERE email='member@example.com'");
    let fields = result.as_array().unwrap();
    assert_eq!(
        fields[..5],
        json!(["member", 32, i32::from(disabled), epoch, sessions])
            .as_array()
            .unwrap()[..]
    );
    assert!(bcrypt::verify(password, fields[5].as_str().unwrap()).unwrap());
    let actual = db_value(db, "SELECT json_group_array(op) FROM (SELECT op FROM sync_log WHERE [table]='users' AND [column]='password_hash' AND pk=CAST(json_array('member@example.com') AS BLOB) ORDER BY id)");
    assert_eq!(actual, json!(operations));
}

#[test]
fn native_app_bearer_uses_revocable_account_session() {
    use super::super::http::{serve, HttpObservation};

    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = super::super::db::init_db(&replay, &library);
    let hash = bcrypt::hash(INITIAL, 4).unwrap();
    sql(&mut db, &format!("INSERT INTO users(email,password_hash,role,incarnation) VALUES ('owner@example.com','{hash}','owner','0123456789abcdef0123456789abcdef')"));
    drop(db);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (_server, address) = serve(command);
    let request = |method: &str, path: &str, input: String, headers: &[(&str, &str)]| {
        HttpObservation {
            method: method.into(),
            path: path.into(),
            input,
            request: headers
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect(),
            ..Default::default()
        }
        .request(address)
    };
    let login = json!({"email":"owner@example.com","password":INITIAL});
    let browser = request(
        "POST",
        "/api/login",
        login.to_string(),
        &[("Origin", "$ORIGIN")],
    );
    assert_eq!(browser.status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&browser.body).unwrap(),
        json!({"authenticated":true,"email":"owner@example.com"})
    );
    assert!(browser
        .header("Set-Cookie")
        .starts_with("agentpack_session="));
    assert_eq!(
        request("POST", "/api/login", login.to_string(), &[]).status,
        403
    );

    let mut login = login;
    login["client"] = json!("app");
    let sign_in = || {
        let reply = request("POST", "/api/login", login.to_string(), &[]);
        assert_eq!(reply.status, 200);
        assert!(reply.header("Set-Cookie").is_empty());
        assert_eq!(reply.header("Cache-Control"), "no-store");
        let body: Value = serde_json::from_slice(&reply.body).unwrap();
        let token = body["token"].as_str().unwrap();
        assert!(token.starts_with("app-"));
        format!("Bearer {token}")
    };
    let bearer = sign_in();
    let get = |value: &str| {
        request(
            "GET",
            "/api/sessions",
            String::new(),
            &[("Authorization", value)],
        )
    };
    assert_eq!(get(&bearer).status, 200);
    let status = request(
        "GET",
        "/api/status",
        String::new(),
        &[("Authorization", &bearer)],
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&status.body).unwrap()["authenticated"],
        true
    );
    assert_eq!(
        request(
            "GET",
            "/api/sessions",
            String::new(),
            &[("Authorization", &bearer), ("Cookie", "other=1")]
        )
        .status,
        403
    );
    assert_eq!(
        request(
            "GET",
            "/api/sessions",
            String::new(),
            &[("Cookie", &format!("agentpack_session={}", &bearer[7..]))]
        )
        .status,
        401
    );
    let logout = request(
        "POST",
        "/api/logout",
        String::new(),
        &[("Authorization", &bearer)],
    );
    assert_eq!(logout.status, 204);
    assert!(logout.header("Set-Cookie").is_empty());
    assert_eq!(get(&bearer).status, 401);

    let bearer = sign_in();
    let mut passwd = replay.command();
    passwd.args(["gateway", "passwd", "owner@example.com"]);
    assert!(terminal(passwd, &[REPLACEMENT, REPLACEMENT])
        .status
        .success());
    assert_eq!(get(&bearer).status, 401);
}

#[test]
fn gateway_claim_succeeds_once() {
    let mut replay = Replay::new();
    if replay.pin("db").is_none() {
        return;
    }
    let claim = || {
        let mut command = replay.command();
        command.args(["gateway", "claim", "owner@example.com"]);
        command
    };
    let output = terminal(claim(), &[INITIAL, INITIAL]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"Claimed gateway for owner@example.com\n");
    let repeated = claim().output().unwrap();
    assert!(!repeated.status.success());
    assert!(String::from_utf8_lossy(&repeated.stderr).contains("gateway already claimed"));
    let listed = replay
        .command()
        .args(["gateway", "user", "list"])
        .output()
        .unwrap();
    assert!(listed.status.success());
    assert_eq!(listed.stdout, b"owner@example.com\towner\tdisabled=false\n");
    let help = replay
        .command()
        .args(["gateway", "--help"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("claim EMAIL"));
}
