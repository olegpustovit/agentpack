use super::{serve, HttpObservation, HttpReply};
use crate::{
    db::{db_value, init_db, sql},
    fixture, fs, Deserialize, Duration, Replay,
};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
struct Claim {
    steps: Vec<HttpObservation>,
    success: Option<Success>,
    legacy: bool,
    joining: bool,
    legacy_password: String,
    epoch_increase_ms: u64,
}

#[derive(Deserialize)]
struct Success {
    winner: HttpObservation,
    loser: HttpObservation,
    defaults: HttpObservation,
    login: HttpObservation,
    owner: Value,
}

fn check(want: &HttpObservation, reply: &HttpReply) {
    assert_eq!(reply.status, want.status, "{} {}", want.method, want.path);
    assert_eq!(
        [
            reply.header("Cache-Control"),
            if reply.header("Retry-After").is_empty() {
                "false"
            } else {
                "true"
            }
        ]
        .as_slice(),
        want.headers,
        "{} {}",
        want.method,
        want.path
    );
    assert_eq!(
        std::str::from_utf8(&reply.body).unwrap(),
        want.body.as_ref().unwrap()[0]
    );
}

fn check_cookie(reply: &HttpReply) -> &str {
    let mut fields = reply.header("Set-Cookie").split(';').map(str::trim);
    let token = fields
        .next()
        .unwrap()
        .strip_prefix("agentpack_session=")
        .unwrap();
    assert!(!token.is_empty());
    let flags: Vec<_> = fields.collect();
    assert!(flags.contains(&"Path=/"));
    assert!(flags
        .iter()
        .any(|flag| flag.eq_ignore_ascii_case("HttpOnly")));
    assert!(flags
        .iter()
        .any(|flag| flag.eq_ignore_ascii_case("SameSite=Strict")));
    assert!(!flags.iter().any(|flag| flag.eq_ignore_ascii_case("Secure")));
    let expires = flags
        .iter()
        .find_map(|part| part.strip_prefix("Expires="))
        .unwrap();
    assert!(
        httpdate::parse_http_date(expires)
            .unwrap()
            .duration_since(SystemTime::now())
            .unwrap()
            >= Duration::from_secs(29 * 24 * 3600)
    );
    token
}

fn replay_claim(scenario: &str) {
    let name = "TestRustBrowserClaimGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let case: Claim =
        serde_json::from_slice(&fs::read(fixture(name).join(scenario).join("claim.json")).unwrap())
            .unwrap();
    assert!(!case.steps.is_empty());
    let mut db = init_db(&replay, &library);
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + case.epoch_increase_ms;
    sql(&mut db, &format!("UPDATE local_node SET node_id='parity-node' WHERE id=1; INSERT INTO mesh_settings(key,value) VALUES('account_epoch','{epoch}')"));
    if case.joining {
        sql(
            &mut db,
            "UPDATE local_node SET join_peer='fixture-peer' WHERE id=1",
        );
    }
    let network = replay.home.join("network");
    let legacy_hash = if case.legacy {
        fs::create_dir(&network).unwrap();
        let hash = bcrypt::hash(&case.legacy_password, 4).unwrap();
        fs::write(network.join("root-password"), &hash).unwrap();
        fs::write(network.join("setup-token"), "obsolete fixture token").unwrap();
        Some(hash)
    } else {
        None
    };
    let browser = || {
        let mut command = replay.command();
        command.arg("serve-browser");
        serve(command)
    };
    let (server, address) = browser();
    for step in &case.steps {
        let reply = step.request(address);
        check(step, &reply);
        assert!(reply.header("Set-Cookie").is_empty());
    }
    if let Some(mut success) = case.success {
        let (second, other_address) = browser();
        let mut race = std::thread::scope(|scope| {
            let first = scope.spawn(|| success.winner.request(address));
            let second = success.winner.request(other_address);
            [first.join().unwrap(), second]
        });
        race.sort_by_key(|reply| reply.status);
        let [winner, loser] = &race;
        check(&success.winner, winner);
        check(&success.loser, loser);
        assert!(loser.header("Set-Cookie").is_empty());
        let token = check_cookie(winner);
        success
            .defaults
            .request
            .insert("Cookie".into(), format!("agentpack_session={token}"));
        check(&success.defaults, &success.defaults.request(address));
        let owner = db_value(&mut db, "SELECT json_array(role,length(incarnation),sessions_valid_after,password_hash,(SELECT count(*) FROM sync_log WHERE \"table\"='users' AND \"column\"='password_hash' AND op='insert' AND value=users.password_hash)) FROM users WHERE email='owner@example.com'");
        assert_eq!(
            json!({"role":owner[0], "incarnation_length":owner[1], "captures":owner[4]}),
            success.owner
        );
        assert_eq!(owner[2], epoch);
        let hash = owner[3].as_str().unwrap();
        let login: Value = serde_json::from_str(&success.login.input).unwrap();
        assert!(bcrypt::verify(login["password"].as_str().unwrap(), hash).unwrap());
        if let Some(legacy) = legacy_hash {
            assert!(hash == legacy, "claim changed the legacy password hash");
        }
        for file in ["root-password", "setup-token"] {
            assert!(!network.join(file).exists());
        }
        let logged_in = success.login.request(address);
        check(&success.login, &logged_in);
        check_cookie(&logged_in);
        drop(second);
    }
    drop(server);
    replay.check_budget(scenario);
}

#[test]
fn recorded_browser_claim_fresh() {
    replay_claim("fresh");
}

#[test]
fn recorded_browser_claim_legacy() {
    replay_claim("legacy");
}

#[test]
fn recorded_browser_claim_joining() {
    replay_claim("joining");
}

#[test]
fn recorded_browser_claim_rate_limit() {
    replay_claim("limited");
}
