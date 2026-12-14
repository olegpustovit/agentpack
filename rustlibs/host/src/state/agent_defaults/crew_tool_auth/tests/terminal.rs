use super::*;

#[test]
#[ignore = "requires AGENTPACK_RUST_DB pointing to a locally built libap_db"]
fn finishes_only_the_marked_worker_attempt_with_atomic_reply() {
    const SESSION: &str = "session-tools-fixture";
    const TURN: &str = "route:fixture-item";
    let (fixture, mut db) = fixture();
    let home = fixture.path();
    sql(
        &mut db,
        r#"UPDATE crew_turns SET id='route:fixture-item',chain_root='route:fixture-item',chain_depth=1,
        execution='{"status":"queued","attempt":0,"receipt":null,"rev":1}'"#,
    );
    let (token_path, token) = publish_token(home, SESSION);
    let worker = Server::http("127.0.0.1:0").unwrap();
    let record = serde_json::json!({"id": SESSION, "address": worker.server_addr().to_string(), "secret": "c".repeat(64)});
    lifecycle::publish_private(
        &token_path.with_file_name("worker.json"),
        record.to_string().as_bytes(),
    )
    .unwrap();
    let binding = |number| Attempt {
        session: SESSION,
        account: "fixture-account",
        thread: "fixture-thread",
        agent: "fixture-agent",
        turn: TURN,
        attempt: number,
        revoked: AtomicBool::new(false),
    };
    let receipt =
        serde_json::json!({"turn_id": TURN, "agent_id": "fixture-agent", "harness": "codex"});
    let submit = |dispatch: &Dispatch<'_>| {
        std::thread::scope(|scope| {
            let send = scope.spawn(|| dispatch.submit("synthetic prompt"));
            worker
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap()
                .respond(Response::empty(200))
                .unwrap();
            assert_eq!(send.join().unwrap(), Ok(()));
        });
    };
    let event = |db: &mut Handle, seq, kind, payload: Value| {
        let body = serde_json::json!({"seq":seq,"ts":seq,"kind":kind,"payload":payload});
        exec(
            db,
            &[
                b"INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)",
                &text_param(SESSION),
                &integer(seq),
                &text_param(&body.to_string()),
            ],
        )
        .unwrap();
    };
    let first = Dispatch::admit(&mut db, home, binding(1), receipt.as_object().unwrap()).unwrap();
    let first_id = worker_conversation::crew_attempt_id(TURN, 1);
    let second_id = worker_conversation::crew_attempt_id(TURN, 2);
    let auth = format!("Bearer {token}");
    let proof =
        format!("{first_id}.ddaa75a6a57f8e0dba2ce5798053336d3a13785d67d70fc39ef0f6e0386c99f1");
    let headers = [
        ("Authorization", auth.as_str()),
        ("Agentpack-Crew-Delivery", proof.as_str()),
    ];
    submit(&first);
    assert_eq!(
        request(&headers, |r| first.read(&mut db, home, r, trigger)),
        Ok(7)
    );
    event(
        &mut db,
        1,
        "agent_message_chunk",
        serde_json::json!({"text":{"text":"older prompt"}}),
    );
    event(
        &mut db,
        2,
        "prompt",
        serde_json::json!({"queueId":first_id}),
    );
    event(
        &mut db,
        3,
        "agent_message_chunk",
        serde_json::json!({"text":{"text":"earlier response"}}),
    );
    event(&mut db, 4, "agent_thought_chunk", serde_json::json!({}));
    event(
        &mut db,
        5,
        "agent_message_chunk",
        serde_json::json!({"_subagent":"child","text":{"text":"child response"}}),
    );
    event(
        &mut db,
        6,
        "usage_update",
        serde_json::json!({"used":22,"size":100,"cost":{"currency":"USD","amount":0.0123457}}),
    );
    event(
        &mut db,
        7,
        "agent_message_chunk",
        serde_json::json!({"text":{"text":"final "}}),
    );
    event(
        &mut db,
        8,
        "agent_message_chunk",
        serde_json::json!({"text":{"text":"reply"}}),
    );
    event(
        &mut db,
        9,
        "turn_end",
        serde_json::json!({"stopReason":"end_turn","usage":{"inputTokens":21,"outputTokens":3,"thoughtTokens":2}}),
    );
    assert_eq!(first.finish(&mut db), Ok(false));
    event(
        &mut db,
        10,
        "crew_attempt_end",
        serde_json::json!({"queueId":second_id,"after":1,"failed":false}),
    );
    assert_eq!(first.finish(&mut db), Ok(false));
    event(
        &mut db,
        11,
        "crew_attempt_end",
        serde_json::json!({"queueId":first_id,"after":1,"failed":false}),
    );
    event(
        &mut db,
        12,
        "agent_message_chunk",
        serde_json::json!({"text":{"text":"successor text"}}),
    );

    let count = |db: &mut Handle| {
        integer_query(
            db,
            b"SELECT count(*) FROM crew_items WHERE op_id='final:route:fixture-item'",
            &[],
        )
        .unwrap()
    };
    sql(
        &mut db,
        r#"CREATE TEMP TRIGGER fail_crew_finish BEFORE UPDATE ON crew_turns
        WHEN json_extract(NEW.execution,'$.status')='completed' BEGIN SELECT RAISE(ABORT,'fixture'); END"#,
    );
    let sync_batch = |db: &mut Handle| {
        integer_query(db, b"SELECT coalesce(max(batch),0) FROM sync_log", &[]).unwrap()
    };
    let before = sync_batch(&mut db);
    assert_eq!(first.finish(&mut db), Err(UNAVAILABLE));
    assert_eq!(count(&mut db), Some(0));
    assert_eq!(sync_batch(&mut db), before);
    assert_eq!(
        request(&headers, |r| first.read(&mut db, home, r, trigger)),
        Err(NO_ATTEMPT)
    );
    sql(&mut db, "DROP TRIGGER fail_crew_finish");
    assert_eq!(first.finish(&mut db), Ok(true));
    assert_eq!(count(&mut db), Some(1));
    assert!(sync_batch(&mut db) > before);
    assert_eq!(first.finish(&mut db), Err(NO_ATTEMPT));
    assert_eq!(integer_query(&mut db, br#"SELECT count(*) FROM crew_turns t JOIN crew_items i ON i.op_id='final:'||t.id
        WHERE i.seq=8 AND i.reply_to=7 AND i.author_kind='agent' AND i.author_id=t.agent_id
        AND json_extract(i.body,'$.text')='final reply' AND json_extract(i.body,'$.turn_id')=t.id
        AND json_extract(t.execution,'$.status')='completed' AND json_extract(t.execution,'$.visible')=1
        AND json_extract(t.execution,'$.rev')=4 AND json_extract(t.execution,'$.session_id')='session-tools-fixture'
        AND json_extract(t.execution,'$.receipt.harness')='codex' AND json_extract(t.execution,'$.ended_at')>0
        AND json_extract(t.execution,'$.usage.input')=21 AND json_extract(t.execution,'$.usage.output')=5
        AND json_extract(t.execution,'$.usage.used')=22 AND json_extract(t.execution,'$.usage.size')=100
        AND json_extract(t.execution,'$.usage.cost')=0.012346"#, &[]).unwrap(), Some(1));

    sql(
        &mut db,
        "UPDATE crew_turns SET execution=json_set(execution,'$.status','queued','$.rev',5)",
    );
    sql(&mut db, "DELETE FROM conversation_events WHERE seq=10");
    let second = Dispatch::admit(&mut db, home, binding(2), receipt.as_object().unwrap()).unwrap();
    submit(&second);
    assert_eq!(first.finish(&mut db), Err(NO_ATTEMPT));
    event(
        &mut db,
        13,
        "dequeued_prompt",
        serde_json::json!({"queueId":second_id,"reason":"failed"}),
    );
    event(
        &mut db,
        14,
        "crew_attempt_end",
        serde_json::json!({"queueId":second_id,"after":12,"failed":true}),
    );
    assert_eq!(second.finish(&mut db), Ok(true));
    assert_eq!(count(&mut db), Some(1));
    assert_eq!(
        integer_query(
            &mut db,
            br#"SELECT count(*) FROM crew_turns WHERE json_extract(execution,'$.status')='failed'
        AND json_extract(execution,'$.attempt')=2 AND json_extract(execution,'$.rev')=8"#,
            &[]
        )
        .unwrap(),
        Some(1)
    );

    sql(
        &mut db,
        "UPDATE crew_turns SET execution=json_set(execution,'$.status','queued','$.rev',9)",
    );
    let third = Dispatch::admit(&mut db, home, binding(3), receipt.as_object().unwrap()).unwrap();
    submit(&third);
    sql(&mut db, "UPDATE sessions SET ended_at=1");
    assert_eq!(third.finish(&mut db), Ok(true));
    assert_eq!(count(&mut db), Some(1));
    assert_eq!(
        integer_query(
            &mut db,
            br#"SELECT count(*) FROM crew_turns WHERE json_extract(execution,'$.status')='failed'
        AND json_extract(execution,'$.attempt')=3"#,
            &[]
        )
        .unwrap(),
        Some(1)
    );
}
