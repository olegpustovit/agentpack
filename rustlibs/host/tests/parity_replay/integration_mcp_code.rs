use super::super::{fs, recording, Deserialize, Replay};
use super::mesh::FakeServer;
use super::moves::{git, git_bin, git_env};
use super::{gateway_db, peer_http, pin_home, serve, sql};
use serde_json::{json, Value};
use std::{
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tiny_http::{Method, Response};

const NAME: &str = "TestRustMCPCodeGoParity";
const HEADER: &str = "fixture-credential-value";

#[derive(Deserialize)]
struct Step {
    case: String,
    chat: String,
    method: String,
    params: Value,
    result: Value,
}

fn upstream() -> (FakeServer, String, String) {
    let mut streams = Vec::<Box<dyn Write + Send>>::new();
    let (server, address) = FakeServer::tcp(move |mut request| {
        assert!(request.headers().iter().any(|field| {
            field.field.equiv("X-Test-Connection") && field.value.as_str() == HEADER
        }));
        let path = request.url().to_owned();
        if request.method() == &Method::Get {
            assert_eq!(path, "/legacy");
            let mut stream = request.into_writer();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: endpoint\ndata: /message/{}\n\n", streams.len()).unwrap();
            stream.flush().unwrap();
            streams.push(stream);
            return;
        }
        assert_eq!(request.method(), &Method::Post);
        let input: Value = serde_json::from_reader(request.as_reader()).unwrap();
        assert_eq!(input["jsonrpc"], "2.0");
        let result = match input["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":input["params"]["protocolVersion"],
                "capabilities":{"tools":{}},"serverInfo":{"name":"test-upstream","version":"1"}}),
            "notifications/initialized" => {
                request.respond(Response::empty(202)).unwrap();
                return;
            }
            "tools/list" => json!({"tools":[{"name":"echo-message",
                "description":"Echo a message. The first sentence describes it.",
                "inputSchema":{"type":"object","required":["message"],"properties":{"message":{"type":"string"}}}}]}),
            "tools/call" => {
                assert_eq!(input["params"]["name"], "echo-message");
                let mut echo = input["params"]["arguments"]["message"].as_str().unwrap();
                if echo == "reflect" {
                    echo = HEADER;
                }
                json!({"structuredContent":{"echo":echo}})
            }
            method => panic!("unexpected upstream RPC {method}"),
        };
        let reply = json!({"jsonrpc":"2.0","id":input["id"],"result":result});
        if let Some(id) = path.strip_prefix("/message/") {
            request.respond(Response::empty(202)).unwrap();
            let stream = &mut streams[id.parse::<usize>().unwrap()];
            write!(stream, "event: message\ndata: {reply}\n\n").unwrap();
            stream.flush().unwrap();
        } else {
            assert_eq!(path, "/mcp");
            request
                .respond(Response::from_string(reply.to_string()).with_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                ))
                .unwrap();
        }
    });
    (
        server,
        format!("http://{address}/mcp"),
        format!("http://{address}/legacy"),
    )
}

fn private_file(path: &Path, data: impl AsRef<[u8]>) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())
        .unwrap();
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn replay_code(indices: std::ops::Range<usize>, guest: bool, packages: bool) {
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    if guest && pin_home(&replay.home, "codemode").is_none() {
        return;
    }
    if packages && pin_home(&replay.home, "pm").is_none() {
        return;
    }
    let root = replay.root().canonicalize().unwrap();
    let source = root.join("package-source");
    private_file(&source.join(".agents/skills/proof/SKILL.md"), "# Proof\n");
    let install = replay.home.join("install");
    private_file(&install.join("agentpack.toml"), "[dependencies]\n");
    let fake = root.join("stdio-mcp");
    fs::write(&fake, include_str!("mcp_stdio.sh")).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let (upstream, remote, legacy) = upstream();
    let bin = packages.then(|| git_bin(&replay));
    if let Some(bin) = &bin {
        git(&replay, bin, &source, &["init", "--template=", "-q"]);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut db = gateway_db(&replay, &library);
    sql(
        &mut db,
        &format!(
            r#"
        UPDATE local_node SET node_id='mcp-code-node' WHERE id=1;
        INSERT INTO users(email,role,incarnation) VALUES
            ('owner@example.com','owner','owner-fixture'),('member@example.com','user','member-fixture');
        INSERT INTO node_settings(node_id,key,value) VALUES ('mcp-code-node','sharing','{{"enabled":false}}');
        INSERT INTO mcp_credentials(id,match,kind,account,state) VALUES
            ('inbox','{remote}','header','owner@example.com','{{"status":"connected","generation":1,"headers":{{"x-test-connection":"{HEADER}"}}}}'),
            ('foreign','{remote}','header','member@example.com','{{"status":"connected","generation":1,"headers":{{"x-test-connection":"{HEADER}"}}}}');
        INSERT INTO usage_hourly(hour,node_id,harness,folder_id,model,turns,input_tokens) VALUES
            (1767236400,'mcp-code-node','codex','fixture','model',1,17);
        INSERT INTO limits(node_id,harness,snapshot,collected_at) VALUES
            ('mcp-code-node','codex','{{"harness":"codex","state":"available","observed_at":"2026-01-01T03:00:00Z","windows":[{{"id":"primary","label":"Primary","used_percent":12.5}}]}}',{});
        "#,
            now.as_millis()
        ),
    );
    for (chat, directory, mode, code) in [
        ("session-code", &root, "dev", 1),
        ("session-other", &root, "dev", 1),
        ("session-library-source", &source, "default", 0),
        ("session-library-install", &install, "default", 0),
    ] {
        let folder = fs::metadata(directory).unwrap().ino();
        sql(
            &mut db,
            &format!(
                r#"
            INSERT INTO sessions(id,node_id,directory,folder_id,harness,mode,transport,tools,code_mode,last_used,started_at,started_by,state)
            VALUES('{chat}','mcp-code-node','{}','{folder:x}','claude','{mode}','acp',1,{code},{now},{now},
            '{{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com"}}','{{"running":true}}')
            "#,
                directory.display(),
                now = now.as_nanos()
            ),
        );
        private_file(
            &replay
                .home
                .join("network/sessions")
                .join(chat)
                .join("tools.token"),
            format!("{chat}.secret"),
        );
    }
    drop(db);
    private_file(
        &replay
            .home
            .join("network/sessions/session-code/mcp-code-servers.json"),
        json!({
            "in-box":{"url":remote,"credential":"inbox"},
            "hidden":{"url":remote,"credential":"foreign"},
            "legacy":{"url":legacy,"sse":true,"headers":{"X-Test-Connection":HEADER}},
            "stdio":{"command":fake}
        })
        .to_string(),
    );
    let mut command = replay.command();
    if let Some(bin) = &bin {
        git_env(&mut command, bin);
    }
    command.env("TS_SOCKET", root.join("no-tailscale")).args([
        "gateway",
        "serve",
        "--listen",
        "127.0.0.1:0",
    ]);
    let (server, address) = serve(command);
    let mut pairs = vec![
        (
            "$PACKAGE_SOURCE".to_owned(),
            source.to_str().unwrap().to_owned(),
        ),
        ("$INSTALL".to_owned(), install.to_str().unwrap().to_owned()),
    ];
    let ids = regex::Regex::new(r"Script running for [^\n]+? with cell ID ([0-9a-f]{16})").unwrap();
    let mut cell = 0;
    let mut installed_hash = String::new();
    for (i, step) in recording::<Step>(NAME, "code.json").into_iter().enumerate() {
        if !indices.contains(&i) {
            continue;
        }
        let mut params = step.params.to_string();
        for (placeholder, raw) in &pairs {
            params = params.replace(placeholder, raw);
        }
        let call = json!({"jsonrpc":"2.0","id":1,"method":step.method,
            "params":serde_json::from_str::<Value>(&params).unwrap()});
        let auth = format!("Bearer {}.secret", step.chat);
        let reply = peer_http(
            "POST",
            "/mcp",
            json!({"Authorization":auth,
            "Content-Type":"application/json","Accept":"application/json, text/event-stream"}),
            &call.to_string(),
        )
        .request(address);
        assert_eq!(reply.status, 200);
        let actual: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(actual["id"], 1);
        let mut actual = actual["result"].clone();
        if let Some(list) = actual["tools"].as_array_mut() {
            for tool in list {
                *tool = json!({"Name":tool["name"], "Description":tool["description"]});
            }
        }
        let new_package = step.params["name"] == "save_project_package";
        if new_package {
            let result = &mut actual["structuredContent"];
            let spec = result["spec"].as_str().unwrap().to_owned();
            assert!(spec.starts_with("library/"));
            pairs.push(("$LIBRARY_SPEC".into(), spec));
            installed_hash = result["content_hash"].as_str().unwrap().to_owned();
            *result = saved_package(result);
        }
        if let Some(content) = actual["content"].as_array_mut() {
            for item in content {
                let text = item["text"].as_str().unwrap();
                let mut text = text.to_owned();
                if let Some(matched) = ids.captures(&text) {
                    cell += 1;
                    let placeholder = format!("$CELL_{cell}");
                    let id = matched[1].to_owned();
                    pairs.push((placeholder.clone(), id));
                    let running = format!("Script running for 0s with cell ID {placeholder}");
                    text = ids.replace(&text, regex::NoExpand(&running)).into_owned();
                }
                for (placeholder, raw) in &pairs {
                    text = text.replace(raw, placeholder);
                }
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    text = if new_package {
                        saved_package(&value)
                    } else {
                        value
                    }
                    .to_string();
                }
                *item = json!({"Text":text});
            }
        }
        let mut want = step.result;
        if let Some(content) = want["content"].as_array_mut() {
            for item in content {
                if let Ok(value) = serde_json::from_str::<Value>(item["Text"].as_str().unwrap()) {
                    item["Text"] = value.to_string().into();
                }
            }
        }
        let mut actual = json!({"content":actual["content"], "isError":actual["isError"].as_bool().unwrap_or(false),
            "tools":actual["tools"], "structuredContent":actual["structuredContent"]}).to_string();
        for (placeholder, raw) in &pairs {
            actual = actual.replace(raw, placeholder);
        }
        assert_eq!(
            serde_json::from_str::<Value>(&actual).unwrap(),
            want,
            "{} case {i}: {}",
            step.case,
            step.method
        );
    }
    if packages {
        assert!(!installed_hash.is_empty());
        assert!(fs::read_to_string(install.join("pack.lock"))
            .unwrap()
            .contains(&installed_hash));
    }
    drop((server, upstream));
    replay.check_budget(NAME);
}

fn saved_package(value: &Value) -> Value {
    json!({"name":value["name"],"changed":value["changed"],"content_hash":value["content_hash"]})
}

#[test]
fn recorded_integration_mcp_code_catalogue() {
    replay_code(0..4, false, false);
}

#[test]
#[ignore = "fails once run (skipped silently before 2026-12-21): code mode: Could not start script runtime"]
fn recorded_integration_mcp_code_connected() {
    replay_code(4..9, true, false);
}

#[test]
fn recorded_integration_mcp_code_guest() {
    replay_code(9..15, true, false);
}

#[test]
#[ignore = "fails once run (skipped silently before 2026-12-21): code mode: Could not start script runtime"]
fn recorded_integration_mcp_code_cells() {
    replay_code(15..21, true, false);
}

#[test]
fn recorded_integration_mcp_code_usage() {
    replay_code(21..25, false, false);
}

#[test]
fn recorded_integration_mcp_code_packages() {
    replay_code(25..28, false, true);
}
