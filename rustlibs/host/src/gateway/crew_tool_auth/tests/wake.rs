use super::*;
use serde::Deserialize;
use serde_json::json;

const SESSION: &str = "session-tools-fixture";
const SLOT: &str = "due:11000";
const WAKE: &str = "fixture-wake";
const FAIL_WAKE_WRITE: &str = "CREATE TEMP TRIGGER fail_wake_finish BEFORE UPDATE OF runtime ON crew_wakes BEGIN SELECT RAISE(ABORT,'fixture'); END";

#[derive(Default, Deserialize)]
#[serde(default)]
struct Case {
    name: String,
    outcome: String,
    reply: bool,
    once: bool,
    expires: bool,
    replaced: bool,
    failures: i64,
    silent: i64,
    want: String,
    want_enabled: bool,
    want_failures: i64,
    want_silent: i64,
}

fn replay_wake_outcome(name: &str) {
    let started = std::time::Instant::now();
    // Recorded by "TestRustCrewWakeOutcomesGoParity".
    let cases: Vec<Case> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/parity/TestRustCrewWakeOutcomesGoParity/outcomes.json"
    )))
    .unwrap();
    let case = cases.into_iter().find(|case| case.name == name).unwrap();
    wake_fixture(case);
    assert!(started.elapsed() < Duration::from_secs(2), "{name}");
}

macro_rules! wake_replays {
    ($($test:ident: $name:literal),+ $(,)?) => {$ (
        #[test]
        #[ignore = "requires AGENTPACK_RUST_DB pointing to a locally built libap_db"]
        fn $test() {
            replay_wake_outcome($name);
        }
    )+};
}

wake_replays! {
    recorded_crew_wake_visible: "visible",
    recorded_crew_wake_silent_limit: "silent_limit",
    recorded_crew_wake_failure_limit: "failure_limit",
    recorded_crew_wake_interrupted: "interrupted",
    recorded_crew_wake_once: "once",
    recorded_crew_wake_expired: "expired",
    recorded_crew_wake_replaced: "replaced",
}

fn wake_fixture(case: Case) {
    let (fixture, mut db) = fixture();
    let home = fixture.path();
    let digest: String = Sha256::digest(SLOT)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let turn = format!("wake:{WAKE}:{digest}");
    let next_due = if case.once { 0 } else { 22_000 };
    let runtime = json!({"schedule_key":"fixture-schedule", "enabled":true,
        "next_due":next_due, "last_slot":SLOT, "last_status":"queued", "last_run_at":11_000,
        "failures":case.failures, "silent_runs":case.silent, "active_turn":turn,
        "source_since":9000, "ci_state":"success"});
    let spec = json!({"schedule_key":"fixture-schedule","rev":1,"enabled":true,
        "kind":if case.once { "once" } else { "daily" },"expires_at":if case.expires { 12_000 } else { 0 },"next_due":11_000});
    exec(
        &mut db,
        &[
            br#"INSERT INTO crew_wakes(id,account,thread_id,agent_id,spec,runtime)
            VALUES(?,'fixture-account','fixture-thread','fixture-agent',?,?)"#,
            &text_param(WAKE),
            &text_param(&spec.to_string()),
            &text_param(&runtime.to_string()),
        ],
    )
    .unwrap();
    exec(
        &mut db,
        &[
            b"UPDATE crew_items SET kind='wake',author_kind='system',op_id=?,body=?",
            &text_param(&turn),
            &text_param(&json!({"slot":SLOT,"wake_id":WAKE,"status":"queued"}).to_string()),
        ],
    )
    .unwrap();
    exec(
        &mut db,
        &[
            br#"UPDATE crew_turns SET id=?1,chain_root=?1,chain_depth=1,
        execution='{"status":"queued","attempt":0,"receipt":null,"rev":1}'"#,
            &text_param(&turn),
        ],
    )
    .unwrap();
    let attempt = || Attempt {
        session: SESSION,
        account: "fixture-account",
        thread: "fixture-thread",
        agent: "fixture-agent",
        turn: &turn,
        attempt: 1,
        revoked: AtomicBool::new(false),
    };
    let receipt = json!({"turn_id":turn,"agent_id":"fixture-agent","harness":"codex"});
    let admit =
        |db: &mut Handle| Dispatch::admit(db, home, attempt(), receipt.as_object().unwrap(), None);
    let batch = |db: &mut Handle| count(db, b"SELECT coalesce(max(batch),0) FROM sync_log");

    let before = batch(&mut db);
    assert_eq!(admit(&mut db).err(), Some(NO_ATTEMPT));
    assert_eq!(batch(&mut db), before);
    exec(
        &mut db,
        &[
            b"INSERT INTO crew_wake_runs(account,wake_id,slot) VALUES('fixture-account',?,?)",
            &text_param(WAKE),
            &text_param(SLOT),
        ],
    )
    .unwrap();
    let (token, _) = publish_token(home, SESSION);
    let worker = Server::http("127.0.0.1:0").unwrap();
    let secret = "c".repeat(64);
    let record = json!({"id":SESSION,"address":worker.server_addr().to_string(),"secret":secret});
    lifecycle::publish_private(
        &token.with_file_name("worker.json"),
        record.to_string().as_bytes(),
    )
    .unwrap();
    let operation = worker_conversation::crew_attempt_id(&turn, 1);
    let on_worker = |method: Method, status| {
        let req = worker
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(req.method(), &method);
        assert_eq!(
            unique_header(&req, "Authorization"),
            Ok(Some(format!("Bearer {secret}").as_str()))
        );
        if method == Method::Delete {
            assert_eq!(
                req.url(),
                format!("/conversation/crew-attempts/{operation}")
            );
        } else {
            assert_eq!(
                unique_header(&req, "Idempotency-Key"),
                Ok(Some(operation.as_str()))
            );
        }
        req.respond(Response::empty(status)).unwrap();
    };
    if case.expires {
        sql(&mut db, "UPDATE crew_threads SET node_id='remote-node'");
        let before = batch(&mut db);
        assert_eq!(admit(&mut db).err(), Some(NO_ATTEMPT));
        assert_eq!(batch(&mut db), before);
        sql(&mut db, "UPDATE crew_threads SET node_id='fixture-node'");
    }
    let mut before = batch(&mut db);
    if case.outcome == "canceled" {
        assert_eq!(admit(&mut db).err(), Some(NO_ATTEMPT));
    } else {
        let dispatch = admit(&mut db).unwrap();
        assert_eq!(admit(&mut db).err(), Some(NO_ATTEMPT));
        std::thread::scope(|scope| {
            let submit = scope.spawn(|| dispatch.submit("synthetic wake", &[]));
            on_worker(Method::Post, 200);
            assert_eq!(submit.join().unwrap(), Ok(()));
        });
        assert_eq!(dispatch.finish(&mut db), Ok(false));
        if case.replaced {
            sql(&mut db, "UPDATE crew_wakes SET spec=json_set(spec,'$.schedule_key','replacement','$.rev',2)");
        }
        event(&mut db, 1, "prompt", json!({"queueId":operation}));
        event(&mut db, 2, "usage_update", json!({"used":23,"size":100}));
        if case.reply {
            event(
                &mut db,
                3,
                "agent_message_chunk",
                json!({"text":{"text":"synthetic reply"}}),
            );
        }
        event(
            &mut db,
            4,
            "turn_end",
            json!({"stopReason":if case.outcome == "completed" { "end_turn" } else { "error" }}),
        );
        event(
            &mut db,
            5,
            "crew_attempt_end",
            json!({"queueId":operation,"after":0,"failed":case.outcome != "completed"}),
        );
        before = batch(&mut db);
        if case.outcome == "interrupted" {
            for (status, fail_db) in [(503, false), (204, true), (204, false)] {
                if fail_db {
                    sql(&mut db, FAIL_WAKE_WRITE);
                }
                std::thread::scope(|scope| {
                    scope.spawn(|| on_worker(Method::Delete, status));
                    let result = dispatch.interrupt(&mut db);
                    if status == 204 && !fail_db {
                        assert_eq!(result, Ok(()));
                    } else {
                        if fail_db {
                            assert_eq!(result, Err(UNAVAILABLE));
                        } else {
                            assert_eq!(result.unwrap_err().0, 502);
                        }
                        assert_eq!(batch(&mut db), before);
                        assert_eq!(dispatch.finish(&mut db), Err(NO_ATTEMPT));
                    }
                });
                if fail_db {
                    sql(&mut db, "DROP TRIGGER fail_wake_finish");
                }
            }
            assert_eq!(dispatch.interrupt(&mut db), Err(NO_ATTEMPT));
            assert_eq!(
                count(
                    &mut db,
                    b"SELECT json_extract(execution,'$.usage.used') FROM crew_turns"
                ),
                23
            );
        } else {
            if case.reply {
                sql(&mut db, FAIL_WAKE_WRITE);
                assert_eq!(dispatch.finish(&mut db), Err(UNAVAILABLE));
                assert_eq!(batch(&mut db), before);
                assert_eq!(
                    count(
                        &mut db,
                        b"SELECT count(*) FROM crew_items WHERE author_kind='agent'"
                    ),
                    0
                );
                sql(&mut db, "DROP TRIGGER fail_wake_finish");
            }
            assert_eq!(dispatch.finish(&mut db), Ok(true));
            assert_eq!(dispatch.finish(&mut db), Err(NO_ATTEMPT));
        }
    }
    let after = batch(&mut db);
    assert_eq!(admit(&mut db).err(), Some(NO_ATTEMPT));
    assert_eq!(batch(&mut db), after);
    assert_eq!(count(&mut db, b"SELECT count(*) FROM crew_wake_runs"), 1);
    assert_eq!(
        count(
            &mut db,
            b"SELECT count(*) FROM crew_items WHERE author_kind='agent'"
        ),
        i64::from(case.reply)
    );
    assert_eq!(
        integer_query(
            &mut db,
            br#"SELECT count(*) FROM crew_turns t JOIN crew_items i ON i.op_id=t.id
        WHERE json_extract(t.execution,'$.status')=? AND json_extract(t.execution,'$.ended_at')>0
            AND json_extract(i.body,'$.slot')=?
            AND CASE WHEN json_extract(t.execution,'$.status')='canceled' THEN
                json_extract(t.execution,'$.attempt')=0 AND json_extract(t.execution,'$.rev')=2
            ELSE json_extract(t.execution,'$.attempt')=1 AND json_extract(t.execution,'$.rev')=4
                AND json_extract(t.execution,'$.receipt.turn_id')=t.id END"#,
            &[&text_param(&case.outcome), &text_param(SLOT)]
        )
        .unwrap(),
        Some(1)
    );
    let mut row = None;
    bound_rows(
        &mut db,
        DB_PREPARE,
        b"SELECT runtime FROM crew_wakes",
        &[],
        1,
        |r| {
            row = Some(serde_json::from_str::<Value>(&db_string(r)?).unwrap());
            Ok(())
        },
    )
    .unwrap();
    let persisted = row.unwrap();
    if case.replaced {
        assert_eq!(persisted, runtime);
    } else {
        assert_eq!(
            persisted,
            json!({"schedule_key":"fixture-schedule","enabled":case.want_enabled,
            "next_due":next_due,"last_slot":SLOT,"last_status":case.want,"last_run_at":11_000,
            "failures":case.want_failures,"silent_runs":case.want_silent,"active_turn":"",
            "source_since":9000,"ci_state":"success"})
        );
    }
    assert_eq!(integer_query(&mut db, br#"SELECT count(DISTINCT batch)=1 AND count(*)=?2
        FROM sync_log WHERE batch>?1 AND (("table"='crew_wakes' AND "column"='runtime')
            OR ("table"='crew_turns' AND "column"='execution') OR ("table"='crew_items' AND "column"='body'))"#,
        &[&integer(before), &integer(1 + i64::from(!case.replaced) + i64::from(case.reply))]).unwrap(), Some(1));
}

fn count(db: &mut Handle, sql: &[u8]) -> i64 {
    integer_query(db, sql, &[]).unwrap().unwrap()
}

fn event(db: &mut Handle, seq: i64, kind: &str, payload: Value) {
    exec(
        db,
        &[
            b"INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)",
            &text_param(SESSION),
            &integer(seq),
            &text_param(&json!({"seq":seq,"ts":seq,"kind":kind,"payload":payload}).to_string()),
        ],
    )
    .unwrap();
}
