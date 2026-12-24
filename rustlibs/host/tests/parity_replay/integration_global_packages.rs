use super::super::{Duration, Instant, Replay, fs, recording};
use super::integration_update::{header, provider, tunnel};
use super::{gateway_db, peer_http, pin_home, serve, sql};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
};

struct Globals {
    replay: Replay,
    db: super::super::libraries::Handle,
    _server: super::super::http::Server,
    address: SocketAddr,
}

impl Globals {
    fn call(&self, user: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let reply = peer_http(
            method,
            path,
            json!({"Origin":"$ORIGIN", "Cookie":format!("agentpack_session={user}"), "Content-Type":"application/json"}),
            &body,
        )
        .request(self.address);
        // A refusal is a sentence, not JSON.
        (
            reply.status,
            serde_json::from_slice(&reply.body)
                .unwrap_or_else(|_| String::from_utf8_lossy(&reply.body).into()),
        )
    }

    fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, reply) = self.call("owner", method, path, body.clone());
        assert!(status < 300, "{method} {path} {body}: {status} {reply}");
        reply
    }

    fn file(&self) -> Vec<Value> {
        let path = self.replay.home.join("global-packages.json");
        let file: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        file["packages"].as_array().unwrap().clone()
    }
}

/// A gateway whose GitHub downloads and npm registry are local fakes.
fn start() -> Option<Globals> {
    let replay = Replay::new();
    let library = pin_home(&replay.home, "db")?;
    pin_home(&replay.home, "pm")?;
    let mut db = gateway_db(&replay, &library);
    sql(
        &mut db,
        "UPDATE local_node SET node_id='global-node',account_email='owner@example.com' WHERE id=1; INSERT INTO mesh_settings(key,value) VALUES ('main_node','global-node')",
    );
    for role in ["owner", "member"] {
        let hash: String = Sha256::digest(role)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        sql(
            &mut db,
            &format!(
                "INSERT INTO users(email,role,incarnation) VALUES ('{role}@example.com','{role}','{role}-fixture'); INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES (x'{hash}','{role}@example.com',1,9000000000000)"
            ),
        );
    }
    sql(
        &mut db,
        "INSERT INTO sessions(id,node_id,directory,harness,transport,project_key) VALUES ('s1','elsewhere','/w','codex','acp','github.com/acme/web')",
    );

    // One npm registry answer, then the registry is unreachable.
    let registry = TcpListener::bind("127.0.0.1:0").unwrap();
    let registry_url = format!("http://{}", registry.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut socket, _) = registry.accept().unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
        assert!(
            lines
                .next()
                .unwrap()
                .unwrap()
                .starts_with("GET /demo-mcp/latest ")
        );
        while !lines.next().unwrap().unwrap().is_empty() {}
        let body = json!({"version":"1.2.3","dist":{"integrity":"sha512-demo"}}).to_string();
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });

    let archives = recording::<Value>("TestRustCLIGoParity", "marketplace_add_all/archives.json")
        .pop()
        .unwrap();
    let (tls, proxy, mut gateway) = provider(&replay);
    proxy.set_nonblocking(false).unwrap();
    std::thread::spawn(move || {
        loop {
            let (socket, _) = proxy.accept().unwrap();
            let (_, _, mut stream) = tunnel(socket, &tls, &["codeload.github.com:443"]);
            let (line, _) = header(&mut BufReader::new(&mut stream));
            let data = STANDARD
                .decode(
                    archives[line.split_ascii_whitespace().nth(1).unwrap()]
                        .as_str()
                        .unwrap(),
                )
                .unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len()).unwrap();
            stream.write_all(&data).unwrap();
            stream.conn.send_close_notify();
            stream.flush().unwrap();
        }
    });
    gateway
        .env("PATH", "/usr/bin:/bin")
        .env("npm_config_registry", registry_url)
        .arg("serve-browser");
    let (server, address) = serve(gateway);
    Some(Globals {
        replay,
        db,
        _server: server,
        address,
    })
}

fn until_exists(entry: &Path) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while !entry.exists() {
        assert!(
            Instant::now() < deadline,
            "prefetch did not restore the cache entry"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn names(items: &[Value]) -> Vec<&str> {
    items
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect()
}

#[test]
fn global_packages_scopes_undo_secrets_and_local_file() {
    let Some(mut test) = start() else { return };
    let path = "/api/packages/global";
    assert!(!test.replay.home.join("global-packages.json").exists());

    for server in [
        json!({"name":"a","command":"run","env":{"TOKEN":"sk-literal"}}),
        json!({"name":"a","url":"https://example.com/mcp","headers":{"Authorization":"Bearer sk-literal"}}),
        json!({"name":"a","url":"https://user:pass@example.com/mcp"}),
        json!({"name":"a","url":"https://example.com/mcp","oauth":{"client_secret":"sk-literal"}}),
    ] {
        let (status, _) = test.call("owner", "POST", path, json!({"server":server}));
        assert_eq!(status, 400, "{server}");
    }
    for body in [
        json!({"spec":"/tmp/folder"}),
        json!({"spec":"../x/y"}),
        json!({"spec":"x/y/../.."}),
        json!({}),
    ] {
        assert_eq!(test.call("owner", "POST", path, body).0, 400);
    }

    let added = test.ok("POST", path, json!({"server":{"name":"artifacts","url":"https://artifacts.example/mcp","headers":{"Authorization":"Bearer ${TOKEN}"}}}));
    assert_eq!(added["summary"], "artifacts.example");
    assert_eq!(added["kind"], "mcp");
    assert_eq!(added["scopes"], json!({"*":true}));
    assert_eq!(added["lock"], Value::Null);
    let id = added["id"].as_str().unwrap();
    let (status, _) = test.call(
        "owner",
        "POST",
        path,
        json!({"server":{"name":"Artifacts","url":"https://other.example/mcp"}}),
    );
    assert_eq!(status, 409);

    let item = format!("{path}/{id}");
    test.ok(
        "PUT",
        &format!("{item}/scopes"),
        json!({"set":{"github.com/Acme":true,"github.com/Acme/API":false}}),
    );
    let scoped = test.ok("PUT", &format!("{item}/scopes"), json!({"set":{"*":null}}));
    assert_eq!(
        scoped["scopes"],
        json!({"github.com/acme":true,"github.com/acme/api":false})
    );
    let file = test.file();
    assert_eq!(file[0]["scopes"], scoped["scopes"]);
    assert_eq!(file[0]["server"], added["server"]);
    assert!(file[0].get("removed_at").is_none() && file[0].get("summary").is_none());

    let checkout = test.replay.root().join("api");
    fs::create_dir_all(&checkout).unwrap();
    for args in [
        &["init", "-q"][..],
        &["remote", "add", "origin", "https://github.com/Acme/API.git"],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&checkout)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let listed = test.ok(
        "GET",
        &format!("{path}?directory={}", checkout.display()),
        Value::Null,
    );
    assert_eq!(
        listed["project"],
        json!({"key":"github.com/acme/api","owner":"github.com/acme"})
    );
    assert_eq!(
        listed["owners"],
        json!([{"key":"github.com/acme","name":"acme","projects":1}])
    );
    assert_eq!(names(listed["packages"].as_array().unwrap()), ["artifacts"]);
    assert_eq!(test.ok("GET", path, Value::Null)["project"], Value::Null);
    assert_eq!(
        test.call("member", "GET", path, Value::Null).1["packages"],
        json!([])
    );
    assert_eq!(test.call("member", "DELETE", &item, Value::Null).0, 404);

    test.ok("DELETE", &item, Value::Null);
    assert!(test.file().is_empty());
    assert_eq!(test.ok("GET", path, Value::Null)["packages"], json!([]));
    assert_eq!(
        test.call(
            "owner",
            "PUT",
            &format!("{item}/scopes"),
            json!({"set":{"*":true}})
        )
        .0,
        404
    );
    let restored = test.ok("PATCH", &item, json!({"removed":false}));
    assert_eq!(restored["scopes"], scoped["scopes"]);
    assert_eq!(names(&test.file()), ["artifacts"]);

    // A saved login for the server's URL needs no choice: the file leaves `login` empty and the
    // credential index names the same URL, which is how a launch matches them.
    test.ok("POST", "/api/mcp/credentials", json!({"kind":"header","url":"https://artifacts.example/mcp","values":{"Authorization":"x"}}));
    let index = fs::read(test.replay.home.join("mcp-credentials.json")).unwrap();
    let index: Value = serde_json::from_slice(&index).unwrap();
    assert_eq!(
        index["credentials"][0]["match"],
        test.file()[0]["server"]["url"]
    );
    assert_eq!(test.file()[0]["login"], "");

    // A Vault login is checked when chosen, and losing it later keeps the list working.
    assert_eq!(
        test.call("owner", "PATCH", &item, json!({"login":"mcpc-none"}))
            .0,
        404
    );
    let login = test.ok("POST", "/api/mcp/credentials", json!({"kind":"header","url":"https://artifacts.example/mcp","values":{"Authorization":"x"}}));
    let login = login["id"].as_str().unwrap();
    assert_eq!(
        test.ok("PATCH", &item, json!({"login":login}))["login"],
        login
    );
    test.ok(
        "DELETE",
        &format!("/api/mcp/credentials/{login}"),
        Value::Null,
    );
    assert_eq!(
        test.ok("GET", path, Value::Null)["packages"][0]["login"],
        login
    );

    // Rows as a peer's replication leaves them reach the file with the next index write.
    sql(
        &mut test.db,
        r#"INSERT INTO mesh_settings(key,value) VALUES ('global_package/owner@example.com/gp-peer','{"id":"gp-peer","kind":"mcp","name":"peer","server":{"url":"https://peer.example/mcp"},"created_at":1}'),('global_scope/owner@example.com/gp-peer/*','1')"#,
    );
    test.ok(
        "POST",
        "/api/mcp/credentials",
        json!({"kind":"env","label":"e","values":{"E":"x"}}),
    );
    assert_eq!(names(&test.file()), ["peer", "artifacts"]);

    // An item removed more than a day ago goes with its scopes on a later write.
    sql(
        &mut test.db,
        r#"INSERT INTO mesh_settings(key,value) VALUES ('global_package/owner@example.com/gp-old','{"id":"gp-old","kind":"mcp","name":"old","removed_at":5}'),('global_scope/owner@example.com/gp-old/*','1')"#,
    );
    test.ok("DELETE", &format!("{path}/gp-peer"), Value::Null);
    let count = super::db_value(
        &mut test.db,
        "SELECT json(count(*)) FROM mesh_settings WHERE key GLOB '*/gp-old*'",
    );
    assert_eq!(count, json!(0));
}

#[test]
fn a_blocked_global_file_leaves_the_credential_index_working() {
    let Some(test) = start() else { return };
    fs::create_dir_all(test.replay.home.join("global-packages.json")).unwrap();
    test.ok(
        "POST",
        "/api/packages/global",
        json!({"server":{"name":"a","url":"https://a.example/mcp"}}),
    );
    test.ok(
        "POST",
        "/api/mcp/credentials",
        json!({"kind":"env","label":"e","values":{"E":"x"}}),
    );
    let index = fs::read_to_string(test.replay.home.join("mcp-credentials.json")).unwrap();
    assert!(index.contains("\"env\""), "{index}");
}

#[test]
fn global_library_packages_follow_the_registry() {
    let Some(mut test) = start() else { return };
    let path = "/api/packages/global";
    for statement in recording::<String>(
        "TestRustLibraryGoParity",
        "save_project_artifacts/saved-seed.json",
    ) {
        sql(&mut test.db, &statement);
    }
    let saved = super::db_value(
        &mut test.db,
        "SELECT json_quote(json_extract(body,'$.agentpack_id')) FROM registry_objects WHERE json_type(body,'$.saved_package')='object'",
    );
    let spec = format!("library/{}", saved.as_str().unwrap());
    assert_eq!(
        test.call("member", "POST", path, json!({"spec":spec})).0,
        404
    );
    let unknown = json!({"spec":"library/0123456789abcdef0123456789abcdef"});
    assert_eq!(test.call("owner", "POST", path, unknown).0, 503);

    let added = test.ok("POST", path, json!({"spec":spec}));
    assert_eq!(
        (added["kind"].as_str(), added["summary"].as_str()),
        (Some("plugin"), Some("Library"))
    );
    let package = &added["lock"]["packages"][0];
    assert_eq!(
        (package["module"].as_str(), package["owner"].as_str()),
        (Some(spec.as_str()), Some("library"))
    );
    assert!(
        package["content_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256-tree-v2:")
    );
    assert_eq!(
        test.call("owner", "POST", path, json!({"spec":spec})).0,
        409
    );

    // Another machine holds the replicated rows and registry, but no cache entry.
    let entry = test
        .replay
        .home
        .join("cache")
        .join(package["cache_key"].as_str().unwrap());
    fs::remove_dir_all(&entry).unwrap();
    fs::remove_file(test.replay.home.join("global-packages.json")).unwrap();
    test.ok(
        "POST",
        "/api/mcp/credentials",
        json!({"kind":"env","label":"e","values":{"E":"x"}}),
    );
    until_exists(&entry);

    // An update follows the current saved revision, past whatever the item named before.
    let id = added["id"].as_str().unwrap();
    let old = "0".repeat(64);
    sql(
        &mut test.db,
        &format!(
            "UPDATE mesh_settings SET value=json_set(value,'$.spec','{spec}@{old}','$.lock.packages[0].commit','{old}') WHERE key='global_package/owner@example.com/{id}'"
        ),
    );
    let updated = test.ok("PATCH", &format!("{path}/{id}"), json!({"update":true}));
    assert_eq!(
        (&updated["spec"], &updated["lock"]),
        (&added["spec"], &added["lock"])
    );
}

#[test]
fn global_packages_pin_specs_and_npm_servers() {
    let Some(test) = start() else { return };
    let path = "/api/packages/global";

    let pinned = test.ok(
        "POST",
        path,
        json!({"server":{"name":"demo","command":"bunx","args":["demo-mcp@latest"]}}),
    );
    assert_eq!(pinned["summary"], "bunx");
    assert_eq!(pinned["lock"]["mcp_servers"][0]["version"], "1.2.3");
    assert_eq!(pinned["lock"]["packages"], json!([]));
    // The fake registry is gone now: the server is saved without a record.
    let unpinned = test.ok(
        "POST",
        path,
        json!({"server":{"name":"later","command":"bunx","args":["later-mcp@latest"]}}),
    );
    assert_eq!(unpinned["lock"], Value::Null);

    let spec = format!("acme/market@{}", "a".repeat(40));
    let added = test.ok(
        "POST",
        path,
        json!({"spec":spec,"scopes":["github.com/acme"]}),
    );
    assert_eq!(
        (added["name"].as_str(), added["kind"].as_str()),
        (Some("market"), Some("plugin"))
    );
    assert_eq!(added["spec"], spec);
    let packages = added["lock"]["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 2);
    assert!(
        packages[0]["content_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256-tree-v2:")
    );
    assert_eq!(added["summary"], "acme/market/one");
    assert_eq!(
        test.call("owner", "POST", path, json!({"spec":spec})).0,
        409
    );
    assert_eq!(test.file()[2]["lock"], added["lock"]);

    // A changed file fetches what this machine lacks.
    let entry: PathBuf = test
        .replay
        .home
        .join("cache")
        .join(packages[0]["cache_key"].as_str().unwrap());
    fs::remove_dir_all(&entry).unwrap();
    test.ok(
        "PUT",
        &format!("{path}/{}/scopes", added["id"].as_str().unwrap()),
        json!({"set":{"*":true}}),
    );
    until_exists(&entry);

    let updated = test.ok(
        "PATCH",
        &format!("{path}/{}", added["id"].as_str().unwrap()),
        json!({"update":true}),
    );
    assert_eq!(updated["lock"], added["lock"]);
}

#[test]
fn a_projects_own_server_is_shared_with_its_references_and_login() {
    use std::os::unix::fs::MetadataExt;
    let Some(mut test) = start() else { return };
    let path = "/api/packages/global";
    let project = test.replay.root().join("own");
    fs::create_dir_all(project.join(".agents")).unwrap();
    let project = fs::canonicalize(project).unwrap();
    fs::write(
        project.join("agentpack.toml"),
        r#"
[mcp.servers.tools]
command = "run-tools"
args = ["--stdio"]
env = { TOKEN = "${TOOLS_TOKEN}" }
credential = "Tools login"

[mcp.servers.leaky]
command = "run"
env = { API_KEY = "sk-literal" }
"#,
    )
    .unwrap();
    fs::write(
        project.join(".agents/mcp.json"),
        r#"{"mcpServers":{
            "remote":{"type":"http","url":"https://remote.example/mcp","headers":{"X-Team":"${TEAM}"}},
            "keyed":{"url":"https://keyed.example/mcp","headers":{"X-Key":"sk-literal"}}}}"#,
    )
    .unwrap();
    // The login the project page chose for that address.
    let digest: String = Sha256::digest(project.to_string_lossy().as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let state = test.replay.home.join("projects").join(digest);
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("mcp-logins.json"),
        r#"{"https://remote.example/mcp":"remote-id"}"#,
    )
    .unwrap();
    sql(
        &mut test.db,
        &format!(
            "INSERT INTO mcp_credentials(id,label,account) VALUES ('other-id','Tools login','member@example.com'),('tools-id','Tools login','owner@example.com'),('remote-id','Remote','owner@example.com'); INSERT INTO sessions(id,node_id,directory,harness,transport,folder_id) VALUES ('own','global-node','{}','codex','acp','{:x}')",
            project.display(),
            fs::metadata(&project).unwrap().ino()
        ),
    );
    let share = |name: &str| json!({"directory":project.to_str().unwrap(),"name":name});

    let tools = test.ok("POST", path, share("tools"));
    assert_eq!(
        tools["server"],
        json!({"command":"run-tools","args":["--stdio"],"env":{"TOKEN":"${TOOLS_TOKEN}"}})
    );
    assert_eq!(tools["login"], "tools-id");
    assert_eq!(tools["scopes"], json!({"*":true}));
    let remote = test.ok("POST", path, share("remote"));
    assert_eq!(
        remote["server"],
        json!({"type":"http","url":"https://remote.example/mcp","headers":{"X-Team":"${TEAM}"}})
    );
    assert_eq!(remote["login"], "remote-id");

    for (name, place) in [("leaky", "Env API_KEY"), ("keyed", "Header X-Key")] {
        let (status, message) = test.call("owner", "POST", path, share(name));
        assert_eq!(status, 400);
        let message = message.as_str().unwrap();
        assert!(
            message.starts_with(place) && message.contains("Vault") && !message.contains("sk-"),
            "{message}"
        );
    }
    assert_eq!(test.call("owner", "POST", path, share("missing")).0, 404);
    let unknown = json!({"directory":test.replay.root().to_str().unwrap(),"name":"tools"});
    assert_eq!(test.call("owner", "POST", path, unknown).0, 400);
    assert_eq!(test.file().len(), 2);
}
