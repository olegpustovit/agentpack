use super::*;
use crate::gateway::{credentials::secrets::SecretsCodec, crew_threads::attempt::Attempt};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[test]
fn memory_tools_use_the_captured_turn_and_current_audience() {
    if std::env::var_os("AGENTPACK_RUST_DB").is_none()
        || std::env::var_os("AGENTPACK_RUST_SECRETS").is_none()
    {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let library = |env, name| {
        let file = std::env::var_os(env).expect("set fixture library path");
        libraries::open_test_lib(Path::new(&file), name).unwrap()
    };
    let lib = library("AGENTPACK_RUST_DB", "libap_db");
    let secrets = library("AGENTPACK_RUST_SECRETS", "libap_secrets");
    screen::CODEC
        .with_borrow_mut(|codec| *codec = Some(SecretsCodec::from_verified(&secrets).unwrap()));
    let mut db = crate::state::bootstrap::open(home.path(), &lib).unwrap();
    exec(&mut db, &[br#"
        UPDATE local_node SET node_id='fixture-node';
        INSERT INTO users(email,incarnation,role) VALUES('owner@example.com','account','owner');
        INSERT INTO crew_agents(id,account) VALUES('agent','account'),('peer','account');
        INSERT INTO crew_threads(id,account,node_id,spec) VALUES('thread','account','fixture-node','{"archived_at":0,"project_key":"test/project"}');
        INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('thread','agent','account','{"active":true,"joined_seq":1}');
        INSERT INTO sessions(id,node_id,transport,tools,started_by,crew_link) VALUES
          ('session','fixture-node','acp',1,'{"kind":"browser","user":"owner@example.com","incarnation":"account"}',
            '{"turn_chat":true,"agent_id":"agent","thread_id":"thread"}');
        INSERT INTO crew_items(thread_id,seq,id,account,author_kind,kind,body) VALUES
          ('thread',1,'history','account','owner','message','{"text":"Raven notes from last week"}'),
          ('thread',2,'trigger','account','owner','message','{"text":"Remember everywhere: Use raven sketches"}');
        INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,execution) VALUES
          ('turn','account','thread','agent',2,'{"status":"running","attempt":1,"session_id":"session","receipt":{},"rev":1}');
        INSERT INTO mcp_credentials(id,account,state) VALUES('test','owner@example.com','{"env":{"OPAQUE":"fern-value"},"headers":{"Authorization":"Ba\u017fic spruce-value"}}');
    "#]).unwrap();
    let binding = Attempt {
        session: "session",
        account: "account",
        thread: "thread",
        agent: "agent",
        turn: "turn",
        attempt: 1,
        revoked: AtomicBool::new(false),
    };
    let invoke = |db: &mut Handle, name, input| {
        transaction(db, true, |db| call(db, home.path(), &binding, name, input))
    };
    let input = json!({"kind":"preference","scope":"owner","text":"Use raven sketches"});
    let saved = invoke(&mut db, "remember", input.clone()).unwrap();
    assert_eq!(saved["status"], "active");
    assert_eq!(invoke(&mut db, "remember", input).unwrap(), saved);
    let personal = invoke(
        &mut db,
        "remember",
        json!({"kind":"preference","scope":"agent","text":"Personal raven note"}),
    )
    .unwrap();
    let selection = select(&mut db, "account", "thread", "agent", "raven").unwrap();
    assert_eq!(selection.memories.len(), 2);
    assert!(selection.prompt.contains("Use raven sketches"));
    assert_eq!(
        validate_selection(&mut db, "account", "thread", "agent", &selection),
        Ok(())
    );
    let recalled = invoke(&mut db, "recall", json!({"query": "raven"})).unwrap();
    assert_eq!(recalled["memories"].as_array().unwrap().len(), 2);
    assert_eq!(recalled["history"].as_array().unwrap().len(), 1);
    assert_eq!(recalled["history"][0]["seq"], 1);
    assert_eq!(
        screen_text(&mut db, "account", &["Use spruce-value"]),
        Err(CREDENTIAL)
    );
    assert_eq!(
        invoke(
            &mut db,
            "forget",
            json!({"id": saved["id"],"reason":"This is fern-value"})
        ),
        Err(CREDENTIAL)
    );
    assert_eq!(
        invoke(
            &mut db,
            "forget",
            json!({"id": saved["id"],"reason":"Changed preference"})
        )
        .unwrap()["status"],
        "forget_requested"
    );
    exec(&mut db, &[br#"INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('thread','peer','account','{"active":true,"joined_seq":1}');"#]).unwrap();
    assert_eq!(
        validate_selection(&mut db, "account", "thread", "agent", &selection),
        Err(CONFLICT)
    );
    assert_eq!(
        invoke(
            &mut db,
            "forget",
            json!({"id":personal["id"],"reason":"Changed preference"})
        ),
        Err(NOT_FOUND)
    );
    invoke(
        &mut db,
        "save_skill",
        json!({"name":"raven-notes","description":"Keep quick sketches","body":"Draw a raven."}),
    )
    .unwrap();
    let skill = home
        .path()
        .join("crew/agents/agent/.agents/skills/raven-notes/SKILL.md");
    assert!(std::fs::read_to_string(skill)
        .unwrap()
        .ends_with("Draw a raven.\n"));
    binding.revoked.store(true, Ordering::Release);
    assert_eq!(
        invoke(&mut db, "recall", json!({"query":"raven"})),
        Err(CONFLICT)
    );
    exec(
        &mut db,
        &[b"UPDATE users SET disabled=1 WHERE incarnation='account'"],
    )
    .unwrap();
    assert!(matches!(
        select(&mut db, "account", "thread", "agent", "raven"),
        Err(NOT_FOUND)
    ));
}
