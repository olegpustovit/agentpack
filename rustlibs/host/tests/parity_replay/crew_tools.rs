use super::{
    db_value, fixture, fs, gateway_state, serve, sql, Deserialize, Duration, HttpObservation,
    Replay,
};
use crate::{http::announce, worker::StopWorkers};
use base64::prelude::*;
use serde_json::{json, Value};
use std::{collections::BTreeMap, net::SocketAddr, os::unix::fs::PermissionsExt, path::Path};

#[derive(Deserialize)]
struct Tools {
    sql: Vec<String>,
    adapter: String,
    files: BTreeMap<String, String>,
    http: BTreeMap<String, Vec<HttpObservation>>,
    proofs: Value,
}

#[derive(Clone, Copy)]
enum Case {
    Progress,
    Memory,
    Charter,
    BuildApproval,
    Staging,
    Reload,
    Ask,
    AskReply,
    Handoff,
    Stop,
    Question,
}

fn post(step: &HttpObservation, address: SocketAddr) {
    let reply = step.request(address);
    assert_eq!(reply.status, step.status, "{}", step.path);
    assert_eq!(reply.header("Content-Type"), step.headers[0]);
    let expected = &step.body.as_ref().unwrap()[0];
    if expected.is_empty() {
        assert!(reply.body.is_empty());
        return;
    }
    let mut actual: Value = serde_json::from_slice(&reply.body).unwrap();
    let mut expected: Value = serde_json::from_str(expected).unwrap();
    for value in [&mut actual, &mut expected] {
        let seq = value["item"]["seq"].as_i64().unwrap();
        assert!(seq > 0);
        if let Some(turn) = value.get_mut("turn") {
            assert_eq!(turn["trigger_seq"], seq);
            turn["trigger_seq"] = json!(1);
            turn.as_object_mut().unwrap().remove("id");
        }
        let item = value["item"].as_object_mut().unwrap();
        item.remove("id");
        item.remove("at");
        item.insert("seq".into(), json!(1));
    }
    assert_eq!(actual, expected, "{}", step.path);
}

fn current_turns(db: &mut crate::libraries::Handle, thread: &str) -> Value {
    db_value(db, &format!("SELECT json_group_array(json_object('id',id,'agent_id',agent_id,'chain_root',chain_root,'depth',chain_depth,'status',json_extract(execution,'$.status'),'attempt',json_extract(execution,'$.attempt'),'session_id',json_extract(execution,'$.session_id'))) FROM (SELECT * FROM crew_turns WHERE thread_id='{thread}' ORDER BY trigger_seq,id)"))
}

fn replay_tools(case: Case) {
    let name = "TestRustCrewToolsGoParity";
    let mut replay = Replay::new();
    replay.home = replay.root().canonicalize().unwrap().join("crew-gateway");
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    for dependency in ["pm", "secrets", "codemode", "harness_claude"] {
        if replay.pin(dependency).is_none() {
            return;
        }
    }
    let test: Tools =
        serde_json::from_slice(&fs::read(fixture(name).join("tools.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-tools-node");
    for query in &test.sql {
        sql(&mut db, query);
    }
    let warm_peer = matches!(
        case,
        Case::Ask | Case::AskReply | Case::Handoff | Case::Stop
    );
    let mut chats = Vec::new();
    if warm_peer {
        let peer = replay.home.join("crew/agents/peer");
        fs::create_dir_all(&peer).unwrap();
        use std::os::unix::fs::MetadataExt;
        let identity = format!("{:x}", fs::metadata(&peer).unwrap().ino());
        for query in test.proofs["live-stop-input"]["sql"].as_array().unwrap() {
            let query = query.as_str().unwrap();
            if matches!(case, Case::AskReply)
                && query.starts_with("INSERT INTO conversation_events")
            {
                continue;
            }
            sql(
                &mut db,
                &query
                    .replace("$HOME", replay.home.to_str().unwrap())
                    .replace("$FOLDER_ID", &identity),
            );
        }
        let chat = test.proofs["live-stop-input"]["chat"].as_str().unwrap();
        sql(
            &mut db,
            &format!("UPDATE sessions SET ended_at=0,conversation_state='idle' WHERE id='{chat}'"),
        );
        if !matches!(case, Case::Ask) {
            chats.push(chat.to_owned());
        }
    }
    if matches!(case, Case::AskReply) {
        let proof = &test.proofs["ask-peer-input"];
        for query in proof["sql"].as_array().unwrap() {
            sql(&mut db, query.as_str().unwrap());
        }
        let next = proof["next"].as_str().unwrap();
        sql(
            &mut db,
            &format!(
                r#"UPDATE crew_turns SET execution='{{"status":"queued","attempt":0,"session_id":"","started_at":0,"ended_at":0,"receipt":null,"rev":1}}' WHERE id='{next}'"#
            ),
        );
        sql(
            &mut db,
            "UPDATE sessions SET last_seq=0 WHERE transport='acp'",
        );
    }
    if !matches!(case, Case::Stop | Case::AskReply) {
        let (thread, agent) = if matches!(
            case,
            Case::Progress | Case::Memory | Case::Charter | Case::Staging | Case::Reload
        ) {
            ("tools", "lead")
        } else {
            ("routing", "router")
        };
        let workspace = replay.home.join("crew/agents").join(agent);
        fs::create_dir_all(&workspace).unwrap();
        use std::os::unix::fs::MetadataExt;
        let identity = format!("{:x}", fs::metadata(&workspace).unwrap().ino());
        let chat = format!("session-tools-{agent}");
        let actor = json!({"kind":"browser","account":true,"incarnation":"owner-fixture","user":"owner@example.com","node":"fixture-host"});
        let link = format!(r#"{{"turn_chat":true,"thread_id":"{thread}","agent_id":"{agent}"}}"#);
        // Handoff replays Code Mode. Ask uses the same Crew dispatcher through direct MCP.
        let code_mode = i32::from(!matches!(case, Case::Ask));
        sql(&mut db, &format!("INSERT INTO sessions(id,node_id,directory,folder_id,harness,transport,agent_session_id,conversation_state,state,started_by,crew_link,tools,code_mode,replace_shell) VALUES ('{chat}','fixture-tools-node','{}','{identity}','claude','acp','fixture-{agent}','idle','{{}}','{actor}','{link}',1,{code_mode},{code_mode})", workspace.display()));
        chats.push(chat);
    }
    // The test starts these chats before posting, alongside the gateway's initial reap.
    sql(
        &mut db,
        "UPDATE sessions SET last_event_at=unixepoch('now')*1000000000 WHERE ended_at=0",
    );
    let adapt = replay.home.join("adapters");
    for (name, data) in &test.files {
        let relative = Path::new(name);
        assert!(relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let path = adapt.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, BASE64_STANDARD.decode(data).unwrap()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("python3"))
        .find(|path| path.is_file())
        .expect("python3 is required for the Crew tool fixture");
    let bin = replay.root().join("bin");
    fs::create_dir(&bin).unwrap();
    let node = bin.join("node");
    let mode = match case {
        Case::Progress => "steer",
        Case::Memory => "memory",
        Case::Charter => "charter",
        Case::Ask => "ask",
        Case::BuildApproval => "build",
        _ => "",
    };
    let adapter = test
        .adapter
        .replace("fixture_case = ''", &format!("fixture_case = '{mode}'"));
    fs::write(&node, format!("#!{} -S\n{}", python.display(), adapter)).unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("PATH", &bin)
        .env("TS_SOCKET", replay.root().join("offline.sock"))
        .env("CLAUDE_CODE_PATH", &node)
        .env("AGENTPACK_TEST_CREW_POLL", "30ms");
    let route_proof = &test.proofs[if matches!(case, Case::Handoff) {
        "Handoff fixture"
    } else {
        "Ask peer fixture"
    }];
    let peer_events = replay.root().join("peer-reply.jsonl");
    if matches!(case, Case::AskReply | Case::Handoff) {
        let text = &route_proof["text"];
        fs::write(&peer_events, format!("{}\n", json!({"seq":1,"ts":27,"kind":"agent_message_chunk","payload":{"text":{"text":text}}}))).unwrap();
    }
    let workers = StopWorkers(&replay.home);
    let (gateway, address, agents) = std::thread::scope(|scope| {
        let server = scope.spawn(|| serve(command));
        let prepared: Vec<_> = chats.iter().map(|chat| {
            let row = db_value(&mut db, &format!("SELECT json_object('id',id,'directory',directory,'folder_id',folder_id,'harness',harness,'transport',transport,'agent_session_id',agent_session_id,'conversation_state','starting','started_by',json(started_by),'crew_link',json(crew_link),'tools',json('true'),'code_mode',json(CASE code_mode WHEN 1 THEN 'true' ELSE 'false' END),'replace_shell',json(CASE replace_shell WHEN 1 THEN 'true' ELSE 'false' END)) FROM sessions WHERE id='{chat}'"));
            let launch = json!({"transport":"acp","stage_in_worker":true,"program":replay.binary,"directory":row["directory"],"session":row});
            let mut worker = replay.command();
            worker.arg("session-worker").env("PATH", &bin).env("CLAUDE_CODE_PATH", &node);
            if peer_events.is_file() && Some(chat.as_str()) == test.proofs["live-stop-input"]["chat"].as_str() {
                worker.env("AGENTPACK_TEST_ACP", "2").env("AGENTPACK_TEST_ACP_FIXTURE", &peer_events);
            }
            scope.spawn(move || {
                let (agent, id) = announce(worker, Some(launch.to_string().as_bytes()));
                assert_eq!(id.trim(), chat);
                agent
            })
        }).collect();
        let (gateway, address) = server.join().unwrap();
        let agents = prepared
            .into_iter()
            .map(|child| child.join().unwrap())
            .collect::<Vec<_>>();
        (gateway, address, agents)
    });
    let step = match case {
        Case::Ask | Case::BuildApproval => Some(&test.http["routing/go"][0]),
        Case::Handoff => Some(&test.http["routing/go"][1]),
        Case::Stop => Some(&test.http["routing/go/live-stop"][0]),
        Case::Question => Some(&test.http["routing/go/owner-question"][0]),
        Case::Progress | Case::Memory | Case::Charter => {
            Some(&test.http["progress-and-staging/go"][0])
        }
        Case::Staging => Some(&test.http["progress-and-staging/go"][1]),
        Case::Reload | Case::AskReply => None,
    };
    if let Some(step) = step {
        post(step, address);
    }
    let pause = |reason: &str| {
        if replay.started.elapsed() >= Duration::from_millis(1925) {
            let mut reader = crate::db::open_db(&library, &replay.home.join("state.db"));
            let state = db_value(&mut reader, "SELECT json_object('sessions',(SELECT json_group_array(json_object('id',id,'state',conversation_state,'ended',ended_at<>0)) FROM sessions WHERE crew_link<>''),'diagnostics',(SELECT json_group_array(title) FROM issues),'turns',(SELECT json_group_array(json_extract(execution,'$.status')) FROM crew_turns))");
            panic!("{reason}: {state}");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let wait = |db: &mut crate::libraries::Handle, thread: &str, count: usize, status: &str| loop {
        let turns = current_turns(db, thread);
        let rows = turns.as_array().unwrap();
        if rows.len() == count && rows.last().unwrap()["status"] == status {
            break turns;
        }
        assert!(rows.iter().all(|row| row["status"] != "failed"), "{turns}");
        pause(&format!(
            "expected {count} {thread} turns through {status}, got {turns}"
        ));
    };
    let file = |path| {
        let path = replay.home.join(path);
        while !path.is_file() {
            pause(&format!("waiting for {}", path.display()));
        }
        path
    };
    match case {
        Case::Progress | Case::Memory | Case::Charter | Case::Staging => {
            let steps = &test.http["progress-and-staging/go"];
            let proof = &test.proofs["progress"];
            let progress = HttpObservation {
                method: "GET".into(),
                path: "/api/crew/threads/tools/progress".into(),
                request: BTreeMap::from([("Cookie".into(), "agentpack_session=owner".into())]),
                ..HttpObservation::default()
            };
            if matches!(case, Case::Staging) {
                file("crew/agents/lead/crew-tools-succeeded");
                let skill = fs::read_to_string(
                    replay
                        .home
                        .join("crew/agents/lead/.agents/skills/sketch-fixture/SKILL.md"),
                )
                .unwrap();
                assert_eq!(skill, proof["skill"]);
                let skill_memory = db_value(&mut db, "SELECT json_quote(count(*)) FROM crew_items WHERE thread_id='tools' AND kind='memory' AND json_extract(body,'$.action')='skill_saved'");
                assert_eq!(skill_memory, proof["skill_memory"]);
                loop {
                    let reply = db_value(&mut db, "SELECT json_quote(count(*)) FROM conversation_events WHERE session_id='session-tools-lead' AND kind='agent_message_chunk' AND body LIKE '%The skill was saved.%'");
                    if reply == 1 {
                        break;
                    }
                    pause("waiting for ACP to report the saved skill");
                }
            } else {
                if matches!(case, Case::Progress) {
                    loop {
                        let reply = progress.request(address);
                        if reply.status == 200 {
                            let body: Value = serde_json::from_slice(&reply.body).unwrap();
                            assert!(!body["turn_id"].as_str().unwrap().is_empty());
                            assert_eq!(
                                json!({"status":reply.status,"text":body["text"],"cache":reply.header("Cache-Control")}),
                                proof["working"]
                            );
                            break;
                        }
                        assert_eq!(reply.status, 204);
                        pause("waiting for Crew progress");
                    }
                    post(&steps[1], address);
                    let followups = db_value(&mut db, "SELECT json_quote(count(*)) FROM crew_items WHERE thread_id='tools' AND op_id LIKE 'queued-follow-up:%' AND body LIKE '%Follow-up received.%'");
                    assert_eq!(followups, proof["counts"][4]);
                    fs::write(replay.home.join("crew/agents/lead/finish-fixture"), b"").unwrap();
                } else {
                    // The adapter publishes its success marker only after validating the Code Mode reply.
                    file("crew/agents/lead/crew-tools-succeeded");
                    let counts = db_value(&mut db, "SELECT json_array(sum(op_id LIKE 'update:%' AND body LIKE '%The sketch is ready.%'),sum(kind='memory' AND coalesce(json_extract(body,'$.action'),'')<>'skill_saved'),sum(op_id LIKE 'charter:%' AND body LIKE '%updated its job%')) FROM crew_items WHERE thread_id='tools'");
                    let original = &proof["counts"];
                    let expected = if matches!(case, Case::Memory) {
                        json!([0, original[1], 0])
                    } else {
                        json!([original[0], 0, original[2]])
                    };
                    assert_eq!(counts, expected);
                }
            }
            if !matches!(case, Case::Progress) {
                let idle = progress.request(address);
                assert_eq!(json!(idle.status), proof["idle"]);
                assert_eq!(String::from_utf8(idle.body).unwrap(), proof["idle_body"]);
            }
        }
        Case::Reload => {
            let workspace = replay.home.join("crew/agents/lead");
            assert!(!workspace.join("skill-staged").exists());
            let skill = workspace.join(".agents/skills/sketch-fixture");
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                test.proofs["progress"]["skill"].as_str().unwrap(),
            )
            .unwrap();
            let record: Value = serde_json::from_slice(
                &fs::read(
                    replay
                        .home
                        .join("network/sessions/session-tools-lead/worker.json"),
                )
                .unwrap(),
            )
            .unwrap();
            let worker: SocketAddr = record["address"].as_str().unwrap().parse().unwrap();
            assert!(worker.ip().is_loopback());
            let restart = HttpObservation {
                method: "POST".into(),
                path: "/restart?when=idle".into(),
                request: [
                    (
                        "Authorization".into(),
                        format!("Bearer {}", record["secret"].as_str().unwrap()),
                    ),
                    ("Idempotency-Key".into(), "crew-skill-replay".into()),
                ]
                .into(),
                ..Default::default()
            };
            assert_eq!(restart.request(worker).status, 200);
            file("crew/agents/lead/skill-staged");
        }
        Case::Ask => {
            let turns = loop {
                let turns = current_turns(&mut db, "routing");
                if turns.as_array().unwrap().len() == 2 {
                    break turns;
                }
                pause("waiting for Ask to enqueue the peer turn");
            };
            assert_eq!(turns[0]["agent_id"], route_proof["root"]);
            assert_eq!(turns[1]["agent_id"], route_proof["next"]);
            assert_eq!(turns[1]["depth"], route_proof["depth"]);
            assert_eq!(turns[1]["chain_root"], turns[0]["id"]);
            let transfer = db_value(&mut db, "SELECT json_remove(body,'$.turn_id') FROM crew_items WHERE thread_id='routing' AND kind='handoff'");
            assert_eq!(transfer, test.proofs["ask-peer-input"]["handoff"]);
        }
        Case::AskReply | Case::Handoff => {
            let turns = wait(&mut db, "routing", 2, "completed");
            let root = &turns[0];
            let next = &turns[1];
            assert_eq!(next["chain_root"], root["id"]);
            let reply = db_value(&mut db, &format!("SELECT json_object('text',json_extract(body,'$.text'),'to',json(targets)) FROM crew_items WHERE op_id='final:{}'", next["id"].as_str().unwrap()));
            assert_eq!(
                json!({"root":root["agent_id"],"next":next["agent_id"],"status":[root["status"],next["status"]],"depth":next["depth"],"text":reply["text"],"to":reply["to"]}),
                *route_proof
            );
        }
        Case::Stop => {
            let steps = &test.http["routing/go/live-stop"];
            file("crew/agents/peer/stop-started");
            post(&steps[1], address);
            file("crew/agents/peer/stop-ack");
            let turns = wait(&mut db, "routing", 1, "canceled");
            assert_eq!(
                turns[0]["session_id"],
                test.proofs["live-stop-input"]["chat"]
            );
            let last_op = db_value(&mut db, "SELECT json_quote(op_id) FROM crew_items WHERE thread_id='routing' ORDER BY seq DESC LIMIT 1");
            assert_eq!(
                json!({"status":turns[0]["status"],"attempt":turns[0]["attempt"],"last_op":last_op}),
                test.proofs["live-stop"]
            );
        }
        Case::BuildApproval => {
            file("crew/agents/router/crew-tools-succeeded");
            let builds = db_value(&mut db, "SELECT json_group_array(json_object('state',json_extract(body,'$.state'),'objective',json_extract(body,'$.objective'),'done_when',json_extract(body,'$.done_when'))) FROM crew_items WHERE thread_id='routing' AND kind='build_request'");
            assert_eq!(builds, test.proofs["build-approval"]);
        }
        Case::Question => {
            let turns = wait(&mut db, "routing", 1, "needs_you");
            let body = db_value(&mut db, "SELECT json_remove(body,'$.turn_id') FROM crew_items WHERE thread_id='routing' AND kind='question' ORDER BY seq DESC LIMIT 1");
            assert_eq!(
                json!({"status":turns[0]["status"],"body":body}),
                test.proofs["owner-question"]
            );
        }
    }
    drop(gateway);
    drop(workers);
    drop(agents);
    replay.check_budget(name);
}

#[test]
fn recorded_crew_tools_progress_and_steer() {
    replay_tools(Case::Progress);
}

#[test]
fn recorded_crew_tools_save_skill() {
    replay_tools(Case::Staging);
}

#[test]
fn recorded_crew_tools_reload_saved_skill() {
    replay_tools(Case::Reload);
}

#[test]
fn recorded_crew_tools_ask() {
    replay_tools(Case::Ask);
}

#[test]
fn recorded_crew_tools_ask_reply() {
    replay_tools(Case::AskReply);
}

#[test]
fn recorded_crew_tools_handoff() {
    replay_tools(Case::Handoff);
}

#[test]
fn recorded_crew_tools_stop() {
    replay_tools(Case::Stop);
}

#[test]
fn recorded_crew_tools_question() {
    replay_tools(Case::Question);
}

#[test]
fn recorded_crew_tools_memory() {
    replay_tools(Case::Memory);
}

#[test]
fn recorded_crew_tools_update_charter_and_never_build() {
    replay_tools(Case::Charter);
}

#[test]
fn recorded_crew_tools_build_approval() {
    replay_tools(Case::BuildApproval);
}
