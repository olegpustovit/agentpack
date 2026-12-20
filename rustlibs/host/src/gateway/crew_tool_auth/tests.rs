use super::dispatch::Dispatch;
use super::*;
use std::fs;
use std::io::Write;
use std::net::TcpStream;
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::time::Duration;

fn sql(db: &mut Handle, sql: &str) {
    execute(db, DB_EXEC, &[sql.as_bytes()]).unwrap();
}

fn request<T>(headers: &[(&str, &str)], handle: impl FnOnce(&Request) -> T) -> T {
    let server = Server::http("127.0.0.1:0").unwrap();
    let address = server.server_addr().to_ip().unwrap();
    let mut client = TcpStream::connect(address).unwrap();
    write!(
        client,
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Length: 0\r\n"
    )
    .unwrap();
    for (name, value) in headers {
        write!(client, "{name}: {value}\r\n").unwrap();
    }
    client.write_all(b"\r\n").unwrap();
    let request = server
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();
    let request = Request::start(request, "/mcp", None);
    let out = handle(&request);
    request.respond(Response::empty(204)).unwrap();
    out
}

fn read_attempt<T>(
    attempt: &Attempt<'_>,
    db: &mut Handle,
    home: &Path,
    request: &Request,
    read: impl FnOnce(&mut Handle, &Attempt<'_>, i64) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let (session, _) = authenticate(home, request)?;
    attempt.read(db, session, read)
}

fn trigger(db: &mut Handle, attempt: &Attempt<'_>, seq: i64) -> Result<i64, Failure> {
    integer_query(
        db,
        b"SELECT seq FROM crew_items WHERE account=? AND thread_id=? AND seq=?",
        &[
            &text_param(attempt.account),
            &text_param(attempt.thread),
            &integer(seq),
        ],
    )
    .map_err(|_| UNAVAILABLE)?
    .ok_or(NO_ATTEMPT)
}

fn publish_token(home: &Path, session: &str) -> (std::path::PathBuf, String) {
    let directory = home.join("network/sessions").join(session);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let token_path = directory.join("tools.token");
    let token = format!("{}.{}", session, "a".repeat(64));
    lifecycle::publish_private(&token_path, token.as_bytes()).unwrap();
    (token_path, token)
}

fn fixture() -> (tempfile::TempDir, Handle) {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path();
    fs::set_permissions(home, fs::Permissions::from_mode(0o700)).unwrap();
    let library_path = std::env::var_os("AGENTPACK_RUST_DB").expect("set AGENTPACK_RUST_DB");
    let library = libraries::open_test_lib(Path::new(&library_path), "libap_db").unwrap();
    let mut db = crate::state::bootstrap::open(home, &library).unwrap();
    sql(
        &mut db,
        r#"
        UPDATE local_node SET node_id='fixture-node';
        INSERT INTO users(email,incarnation,role) VALUES('owner@example.com','fixture-account','owner');
        INSERT INTO crew_agents(id,account) VALUES('fixture-agent','fixture-account');
        INSERT INTO crew_threads(id,account,node_id) VALUES('fixture-thread','fixture-account','fixture-node');
        INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('fixture-thread','fixture-agent','fixture-account','{"active":true,"joined_seq":1}');
        INSERT INTO sessions(id,node_id,transport,tools,started_by,crew_link) VALUES
          ('session-tools-fixture','fixture-node','acp',1,'{"kind":"browser","user":"owner@example.com","incarnation":"fixture-account"}',
            '{"turn_chat":true,"agent_id":"fixture-agent","thread_id":"fixture-thread"}');
        INSERT INTO crew_items(thread_id,seq,id,account,author_kind,kind,body) VALUES
          ('fixture-thread',7,'fixture-item','fixture-account','owner','message','{"text":"fixture"}');
        INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,execution) VALUES
          ('fixture-turn','fixture-account','fixture-thread','fixture-agent',7,
            '{"status":"running","attempt":1,"session_id":"session-tools-fixture","receipt":{"harness":"codex"},"rev":3}');
    "#,
    );
    (fixture, db)
}

#[test]
fn reconciles_an_idle_crew_chat_without_a_worker_marker() {
    if std::env::var_os("AGENTPACK_RUST_DB").is_none() {
        return;
    }
    let (_fixture, mut db) = fixture();
    let chat = "session-tools-fixture";
    let turn = "fixture-turn";
    let op = worker_conversation::crew_attempt_id(turn, 1);
    let attempt = |number| {
        Attempt::new(
            chat,
            "fixture-account",
            "fixture-thread",
            "fixture-agent",
            turn,
            number,
        )
    };
    sql(
        &mut db,
        &format!(
            r#"
        UPDATE sessions SET conversation_state='working';
        INSERT INTO conversation_events(session_id,seq,body) VALUES
          ('{chat}',1,'{{"kind":"prompt","payload":{{"queueId":"{op}"}}}}'),
          ('{chat}',2,'{{"kind":"turn_end","payload":{{"_subagent":"helper","stopReason":"end_turn"}}}}'),
          ('{chat}',3,'{{"kind":"agent_message_chunk","payload":{{"text":{{"text":"Crew reply"}}}}}}');
    "#
        ),
    );
    Dispatch::reconcile(&mut db, &attempt(1)).unwrap();
    assert_eq!(
        integer_query(
            &mut db,
            b"SELECT json_extract(execution,'$.status')='running' FROM crew_turns",
            &[]
        )
        .unwrap(),
        Some(1)
    );
    sql(
        &mut db,
        &format!(
            r#"
        UPDATE sessions SET conversation_state='idle';
        INSERT INTO conversation_events(session_id,seq,body) VALUES
          ('{chat}',4,'{{"kind":"turn_end","payload":{{"stopReason":"end_turn"}}}}'),
          ('{chat}',5,'{{"kind":"prompt","payload":{{"queueId":"other"}}}}'),
          ('{chat}',6,'{{"kind":"agent_message_chunk","payload":{{"text":{{"text":"Other reply"}}}}}}'),
          ('{chat}',7,'{{"kind":"turn_end","payload":{{"stopReason":"end_turn"}}}}');
    "#
        ),
    );
    Dispatch::reconcile(&mut db, &attempt(1)).unwrap();
    assert_eq!(Dispatch::reconcile(&mut db, &attempt(1)), Err(NO_ATTEMPT));
    assert_eq!(integer_query(&mut db, b"SELECT count(*) FROM crew_turns t JOIN crew_items i ON i.op_id='final:'||t.id
        WHERE json_extract(t.execution,'$.status')='completed' AND json_extract(i.body,'$.text')='Crew reply' AND i.reply_to=7", &[]).unwrap(), Some(1));

    sql(
        &mut db,
        "UPDATE crew_turns SET execution=json_set(execution,'$.status','running','$.attempt',2)",
    );
    Dispatch::reconcile(&mut db, &attempt(2)).unwrap();
    assert_eq!(
        integer_query(
            &mut db,
            b"SELECT count(*) FROM crew_turns t JOIN crew_items i ON i.op_id='failed:'||t.id
        WHERE json_extract(t.execution,'$.status')='failed' AND i.kind='notice' AND i.reply_to=7",
            &[]
        )
        .unwrap(),
        Some(1)
    );
}

#[test]
fn crew_execute_without_origin_metadata_binds_to_the_active_prompt() {
    if std::env::var_os("AGENTPACK_RUST_DB").is_none() {
        return;
    }
    let (fixture, mut db) = fixture();
    let chat = "session-tools-fixture";
    let home = fixture.path();
    let (token, bearer) = publish_token(home, chat);
    let worker_path = token.with_file_name("worker.json");
    let mut worker =
        serde_json::json!({"id": chat, "address": "127.0.0.1:1234", "secret": "c".repeat(64)});
    lifecycle::publish_private(&worker_path, worker.to_string().as_bytes()).unwrap();
    let first = worker_conversation::crew_attempt_id("fixture-turn", 1);
    let next = worker_conversation::crew_attempt_id("fixture-turn", 2);
    let capture = |db: &mut Handle| Delivery::capture(db, chat, &bearer, None).unwrap();
    assert!(!capture(&mut db).valid_for(&mut db, home, chat, &first));
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO conversation_events(session_id,seq,body) VALUES
        ('{chat}',1,'{{"kind":"prompt","payload":{{"queueId":"{first}"}}}}'),
        ('{chat}',2,'{{"kind":"turn_end","payload":{{"_subagent":"helper"}}}}')"#
        ),
    );
    let delivery = capture(&mut db);
    assert!(delivery.valid_for(&mut db, home, chat, &first));
    let invalid =
        Delivery::capture(&mut db, chat, &bearer, Some(&format!("{first}.invalid"))).unwrap();
    assert!(!invalid.valid_for(&mut db, home, chat, &first));
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO conversation_events(session_id,seq,body) VALUES
        ('{chat}',3,'{{"kind":"turn_end"}}'),
        ('{chat}',4,'{{"kind":"prompt","payload":{{"queueId":"{next}"}}}}')"#
        ),
    );
    assert!(!delivery.valid_for(&mut db, home, chat, &first));
    assert!(!delivery.valid_for(&mut db, home, chat, &next));
    assert!(capture(&mut db).valid_for(&mut db, home, chat, &next));
    worker["crew_delivery"] = true.into();
    lifecycle::publish_private(&worker_path, worker.to_string().as_bytes()).unwrap();
    assert!(!capture(&mut db).valid_for(&mut db, home, chat, &next));
}

#[test]
#[ignore = "requires AGENTPACK_RUST_DB pointing to a locally built libap_db"]
fn local_read_is_bound_to_the_exact_crew_attempt() {
    let (fixture, mut db) = fixture();
    let home = fixture.path();
    let mut active = Attempt {
        session: "session-tools-fixture",
        account: "fixture-account",
        thread: "fixture-thread",
        agent: "fixture-agent",
        turn: "fixture-turn",
        attempt: 1,
        revoked: AtomicBool::new(false),
    };
    let (token_path, token) = publish_token(home, active.session);
    let bearer = format!("Bearer {token}");
    let good = [("Authorization", bearer.as_str())];
    let read = |db: &mut Handle, binding: &Attempt<'_>| {
        request(&good, |request| {
            read_attempt(binding, db, home, request, trigger)
        })
    };
    let version = |db: &mut Handle| {
        integer_query(db, b"SELECT coalesce(max(batch),0) FROM sync_log", &[]).unwrap()
    };
    let before = version(&mut db);
    assert_eq!(read(&mut db, &active), Ok(7));
    let other_session = Attempt {
        session: "session-other",
        revoked: AtomicBool::new(false),
        ..active
    };
    assert_eq!(read(&mut db, &other_session), Err(NO_ATTEMPT));
    assert_eq!(
        request(&good, |r| read_attempt(
            &active,
            &mut db,
            home,
            r,
            |db, attempt, seq| {
                active.revoked.store(true, Ordering::Release);
                trigger(db, attempt, seq)
            }
        )),
        Err(NO_ATTEMPT)
    );
    assert_eq!(read(&mut db, &active), Err(NO_ATTEMPT));
    active.revoked.store(false, Ordering::Release);
    let wrong = format!("Bearer {}.{}", active.session, "b".repeat(64));
    for headers in [
        vec![],
        vec![("Authorization", wrong.as_str())],
        vec![
            ("Authorization", bearer.as_str()),
            ("Authorization", bearer.as_str()),
        ],
        vec![
            ("Authorization", bearer.as_str()),
            ("Origin", "http://127.0.0.1"),
        ],
        vec![
            ("Authorization", bearer.as_str()),
            ("X-Forwarded-For", "127.0.0.1"),
        ],
        vec![
            ("Authorization", bearer.as_str()),
            ("Forwarded", "for=127.0.0.1"),
        ],
    ] {
        assert_eq!(
            request(&headers, |r| read_attempt(
                &active, &mut db, home, r, trigger
            )),
            Err(INVALID_TOKEN)
        );
    }
    assert_eq!(version(&mut db), before);

    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(read(&mut db, &active), Err(INVALID_TOKEN));
    fs::remove_file(&token_path).unwrap();
    let outside = home.join("other-token");
    lifecycle::publish_private(&outside, token.as_bytes()).unwrap();
    symlink(outside, &token_path).unwrap();
    assert_eq!(read(&mut db, &active), Err(INVALID_TOKEN));
    fs::remove_file(&token_path).unwrap();
    lifecycle::publish_private(&token_path, token.as_bytes()).unwrap();

    for (bad, restore) in [
        ("UPDATE users SET disabled=1", "UPDATE users SET disabled=0"),
        ("UPDATE users SET role='member'", "UPDATE users SET role='owner'"),
        ("UPDATE sessions SET started_by=json_set(started_by,'$.incarnation','replacement-account')", "UPDATE sessions SET started_by=json_set(started_by,'$.incarnation','fixture-account')"),
        ("UPDATE sessions SET tools=0", "UPDATE sessions SET tools=1"),
        ("UPDATE sessions SET node_id='another-node'", "UPDATE sessions SET node_id='fixture-node'"),
        ("UPDATE sessions SET closed_at=1", "UPDATE sessions SET closed_at=0"),
        ("UPDATE sessions SET archived_at=1", "UPDATE sessions SET archived_at=0"),
        ("UPDATE sessions SET ended_at=1", "UPDATE sessions SET ended_at=0"),
        ("UPDATE sessions SET crew_link=json_set(crew_link,'$.agent_id','another-agent')", "UPDATE sessions SET crew_link=json_set(crew_link,'$.agent_id','fixture-agent')"),
        ("UPDATE crew_threads SET node_id='another-node'", "UPDATE crew_threads SET node_id='fixture-node'"),
        ("UPDATE crew_threads SET spec=json_set(spec,'$.archived_at',1)", "UPDATE crew_threads SET spec='{}'"),
        ("UPDATE crew_members SET spec=json_set(spec,'$.active',json('false'))", "UPDATE crew_members SET spec=json_set(spec,'$.active',json('true'))"),
        ("UPDATE crew_agents SET spec=json_set(spec,'$.retired_at',1)", "UPDATE crew_agents SET spec='{}'"),
        ("UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled')", "UPDATE crew_turns SET execution=json_set(execution,'$.status','running')"),
        ("UPDATE crew_turns SET execution=json_remove(execution,'$.receipt')", "UPDATE crew_turns SET execution=json_set(execution,'$.receipt',json('{\"harness\":\"codex\"}'))"),
    ] {
        sql(&mut db, bad);
        assert_eq!(read(&mut db, &active), Err(NO_ATTEMPT), "{bad}");
        sql(&mut db, restore);
    }
    sql(
        &mut db,
        "UPDATE crew_turns SET execution=json_set(execution,'$.attempt',2,'$.rev',4)",
    );
    let before = version(&mut db);
    assert_eq!(
        request(&good, |r| read_attempt::<i64>(
            &active,
            &mut db,
            home,
            r,
            |_, _, _| { panic!("a stale attempt reached the read tool") }
        )),
        Err(NO_ATTEMPT)
    );
    active.attempt = 2;
    assert_eq!(read(&mut db, &active), Ok(7));
    assert_eq!(version(&mut db), before);
    assert_eq!(
        integer_query(
            &mut db,
            b"SELECT json_extract(execution,'$.rev') FROM crew_turns",
            &[]
        )
        .unwrap(),
        Some(4)
    );
}

#[test]
#[ignore = "requires AGENTPACK_RUST_DB pointing to a locally built libap_db"]
fn dispatch_binds_and_revokes_the_receipted_worker_prompt() {
    const SESSION: &str = "session-tools-fixture";
    // These are the Go network.CrewAttemptID values for the same turn and attempts.
    const FIRST: &str = "crew-09aad01cfa50330b4097985a1d5b43a8008318fc33366423f44abe477339635a";
    const SECOND: &str = "crew-b52e6980875342396d276b27ed3887e7ceb7f4397bc989e8accaac31f7748819";
    const THIRD: &str = "crew-1ae4aa4d5393b52d5588cd25cdd4d0de8d911e7775e4148d7ab6d466922da1b7";
    let (fixture, mut db) = fixture();
    let home = fixture.path();
    sql(
        &mut db,
        r#"UPDATE crew_turns SET id='route:fixture-item',chain_root='route:fixture-item',chain_depth=1,
        execution='{"status":"queued","attempt":0,"receipt":null,"rev":1}'"#,
    );
    let (token_path, token) = publish_token(home, SESSION);
    let bearer = format!("Bearer {token}");
    let signed = |operation, tag| format!("{operation}.{tag}");
    // Shared wire vector checked by Go's TestCrewDeliveryRelay.
    let first_proof = signed(
        FIRST,
        "ddaa75a6a57f8e0dba2ce5798053336d3a13785d67d70fc39ef0f6e0386c99f1",
    );
    let second_proof = signed(
        SECOND,
        "d7ac5a84ab8650809920879eda9f7a0dcfda6680b1aa70de291455cb529e94fc",
    );
    let third_proof = signed(
        THIRD,
        "dc071f37a50aa44aa261e3df95718cdd49ec69accfb0cf6867c0a213d91cf705",
    );
    let headers = |proof| {
        [
            ("Authorization", bearer.as_str()),
            ("Agentpack-Crew-Delivery", proof),
        ]
    };
    let first_headers = headers(&first_proof);
    let worker = Server::http("127.0.0.1:0").unwrap();
    let secret = "c".repeat(64);
    let worker_body = serde_json::json!({"id": SESSION, "address": worker.server_addr().to_string(), "secret": secret});
    lifecycle::publish_private(
        &token_path.with_file_name("worker.json"),
        worker_body.to_string().as_bytes(),
    )
    .unwrap();
    let attempt = |number| Attempt {
        session: SESSION,
        account: "fixture-account",
        thread: "fixture-thread",
        agent: "fixture-agent",
        turn: "route:fixture-item",
        attempt: number,
        revoked: AtomicBool::new(false),
    };
    let mut receipt = serde_json::Map::new();
    receipt.insert("harness".into(), "codex".into());
    receipt.insert("turn_id".into(), "route:fixture-item".into());
    receipt.insert("agent_id".into(), "fixture-agent".into());
    let state = |db: &mut Handle| {
        integer_query(db, br#"SELECT json_extract(execution,'$.rev') FROM crew_turns
            WHERE json_extract(execution,'$.status')='running' AND json_extract(execution,'$.session_id')='session-tools-fixture'
            AND json_extract(execution,'$.receipt.harness')='codex'"#, &[]).unwrap()
    };
    let read = |db: &mut Handle, dispatch: &Dispatch, headers: &[(&str, &str)]| {
        request(headers, |r| dispatch.read(db, home, r, trigger))
    };
    sql(&mut db, "UPDATE sessions SET node_id='remote'");
    assert!(matches!(
        Dispatch::admit(&mut db, home, attempt(1), &receipt, None),
        Err(NO_ATTEMPT)
    ));
    assert_eq!(state(&mut db), None);
    sql(&mut db, "UPDATE sessions SET node_id='fixture-node'");
    assert!(matches!(
        Dispatch::admit(&mut db, home, attempt(2), &receipt, None),
        Err(NO_ATTEMPT)
    ));
    let mut wrong_receipt = receipt.clone();
    wrong_receipt.insert("agent_id".into(), "remote-agent".into());
    assert!(matches!(
        Dispatch::admit(&mut db, home, attempt(1), &wrong_receipt, None),
        Err(NO_ATTEMPT)
    ));
    let first = Dispatch::admit(&mut db, home, attempt(1), &receipt, None).unwrap();
    assert_eq!(read(&mut db, &first, &first_headers), Err(NO_ATTEMPT));
    assert!(matches!(
        Dispatch::admit(&mut db, home, attempt(1), &receipt, None),
        Err(NO_ATTEMPT)
    ));
    assert_eq!(state(&mut db), Some(3));
    assert_eq!(
        read(&mut db, &first, &headers(&second_proof)),
        Err(NO_ATTEMPT)
    );

    let worker_request = |method: Method, operation: &str, status: u16| {
        let mut r = worker
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        let bearer = format!("Bearer {secret}");
        assert_eq!(
            unique_header(&r, "Authorization"),
            Ok(Some(bearer.as_str()))
        );
        assert_eq!(r.method(), &method);
        if method == Method::Post {
            assert_eq!(r.url(), "/conversation/prompt");
            assert_eq!(unique_header(&r, "Idempotency-Key"), Ok(Some(operation)));
            let payload: Value = serde_json::from_reader(r.as_reader()).unwrap();
            assert_eq!(payload["text"], "fixture prompt");
        } else {
            assert_eq!(r.url(), format!("/conversation/crew-attempts/{operation}"));
        }
        r.respond(Response::empty(status)).unwrap();
    };
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| first.submit("fixture prompt", &[]));
        worker_request(Method::Post, FIRST, 200);
        assert_eq!(sent.join().unwrap(), Ok(()));
    });
    assert_eq!(read(&mut db, &first, &first_headers), Ok(7));
    assert_eq!(read(&mut db, &first, &first_headers[..1]), Err(NO_ATTEMPT));
    let forged = signed(FIRST, &"0".repeat(64));
    assert_eq!(read(&mut db, &first, &headers(&forged)), Err(NO_ATTEMPT));
    let mut duplicates = first_headers.to_vec();
    duplicates.push(first_headers[1]);
    assert_eq!(read(&mut db, &first, &duplicates), Err(NO_ATTEMPT));

    let rotated_token = format!("{SESSION}.{}", "d".repeat(64));
    lifecycle::publish_private(&token_path, rotated_token.as_bytes()).unwrap();
    let rotated_bearer = format!("Bearer {rotated_token}");
    assert_eq!(
        read(
            &mut db,
            &first,
            &[("Authorization", &rotated_bearer), first_headers[1]]
        ),
        Err(NO_ATTEMPT)
    );
    lifecycle::publish_private(&token_path, token.as_bytes()).unwrap();
    let worker_path = token_path.with_file_name("worker.json");
    let mut replacement = worker_body.clone();
    replacement["secret"] = "d".repeat(64).into();
    lifecycle::publish_private(&worker_path, replacement.to_string().as_bytes()).unwrap();
    assert_eq!(read(&mut db, &first, &first_headers), Err(NO_ATTEMPT));
    lifecycle::publish_private(&worker_path, worker_body.to_string().as_bytes()).unwrap();
    assert_eq!(first.submit("fixture prompt", &[]), Err(NO_ATTEMPT));
    std::thread::scope(|scope| {
        let drain = scope.spawn(|| {
            worker_request(Method::Delete, FIRST, 202);
            worker_request(Method::Delete, FIRST, 204);
        });
        assert_eq!(
            request(&first_headers, |r| first.read(
                &mut db,
                home,
                r,
                |db, attempt, seq| {
                    first.stop()?;
                    trigger(db, attempt, seq)
                }
            )),
            Err(NO_ATTEMPT)
        );
        drain.join().unwrap();
    });
    assert_eq!(state(&mut db), Some(3));
    assert_eq!(first.finish(&mut db), Err(NO_ATTEMPT));
    assert_eq!(first.submit("fixture prompt", &[]), Err(NO_ATTEMPT));
    assert_eq!(read(&mut db, &first, &first_headers), Err(NO_ATTEMPT));

    sql(
        &mut db,
        "UPDATE crew_turns SET execution=json_set(execution,'$.status','queued','$.rev',4)",
    );
    let second = Dispatch::admit(&mut db, home, attempt(2), &receipt, None).unwrap();
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| second.submit("fixture prompt", &[]));
        worker_request(Method::Post, SECOND, 200);
        assert_eq!(sent.join().unwrap(), Ok(()));
    });
    std::thread::scope(|scope| {
        let late_stop = scope.spawn(|| first.stop());
        worker_request(Method::Delete, FIRST, 204);
        assert_eq!(late_stop.join().unwrap(), Ok(()));
    });
    assert_eq!(read(&mut db, &first, &first_headers), Err(NO_ATTEMPT));
    drop(first);
    assert_eq!(read(&mut db, &second, &first_headers), Err(NO_ATTEMPT));
    assert_eq!(read(&mut db, &second, &headers(&second_proof)), Ok(7));
    drop(second);
    assert_eq!(state(&mut db), Some(6));

    sql(
        &mut db,
        "UPDATE crew_turns SET execution=json_set(execution,'$.status','queued','$.rev',7)",
    );
    let third = Dispatch::admit(&mut db, home, attempt(3), &receipt, None).unwrap();
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| third.submit("fixture prompt", &[]));
        worker_request(Method::Post, THIRD, 503);
        worker_request(Method::Delete, THIRD, 204);
        assert_eq!(sent.join().unwrap().unwrap_err().0, 502);
    });
    assert_eq!(
        read(&mut db, &third, &headers(&third_proof)),
        Err(NO_ATTEMPT)
    );
    assert_eq!(state(&mut db), Some(9));
}

mod terminal;
mod wake;
