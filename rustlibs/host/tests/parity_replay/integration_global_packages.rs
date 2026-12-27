use super::super::{fs, recording, Duration, Instant, Replay};
use super::integration_update::{header, provider, tunnel};
use super::{gateway_db, peer_http, pin_home, serve, sql};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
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
        assert!(lines
            .next()
            .unwrap()
            .unwrap()
            .starts_with("GET /demo-mcp/latest "));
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
    // One more repository than the recordings hold: a single skill, so a launch shows it.
    let skill = replay.root().join("skill-archive/archive");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: shared-skill\ndescription: d\n---\nbody\n").unwrap();
    let tarball = replay.root().join("skill.tar.gz");
    let status = std::process::Command::new("tar")
        .args(["-czf", tarball.to_str().unwrap(), "-C"])
        .arg(skill.parent().unwrap())
        .arg("archive")
        .status()
        .unwrap();
    assert!(status.success());
    let tarball = fs::read(tarball).unwrap();
    proxy.set_nonblocking(false).unwrap();
    let mut head = "a".repeat(40);
    std::thread::spawn(move || loop {
        let (socket, _) = proxy.accept().unwrap();
        let (host, _, mut stream) = tunnel(socket, &tls, &["codeload.github.com:443", "api.github.com:443"]);
        let (line, _) = header(&mut BufReader::new(&mut stream));
        let path = line.split_ascii_whitespace().nth(1).unwrap();
        if host == "api.github.com:443" {
            let body = if path == "/repos/acme/skill/commits/HEAD" {
                let result = json!({"sha": head});
                head = if head.starts_with('a') { "b" } else { "c" }.repeat(40);
                result
            } else {
                assert!(path.starts_with("/repos/acme/skill/compare/"));
                json!({"status":"behind"})
            };
            super::integration_update::response(stream, "200 OK", &body.to_string());
            continue;
        }
        let data = if path == format!("/acme/skill/tar.gz/{}", "c".repeat(40)) {
            // The new revision introduces a plugin server that needs its own npm pin.
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
            for (file, body) in [
                ("archive/.claude-plugin/plugin.json", r#"{"name":"fixture"}"#),
                ("archive/.mcp.json", r#"{"mcpServers":{"demo":{"command":"bunx","args":["demo-mcp@latest"]}}}"#),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o644);
                header.set_size(body.len() as u64);
                header.set_cksum();
                tar.append_data(&mut header, file, body.as_bytes()).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap()
        } else if path.starts_with("/acme/skill/") {
            tarball.clone()
        } else {
            STANDARD.decode(archives[path].as_str().unwrap()).unwrap()
        };
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len()).unwrap();
        stream.write_all(&data).unwrap();
        stream.conn.send_close_notify();
        stream.flush().unwrap();
    });
    gateway
        .env("PATH", "/usr/bin:/bin")
        .env("npm_config_registry", registry_url)
        .env("TS_SOCKET", replay.root().join("no-tailscale"))
        // The managed gateway publishes node.json, which the CLI needs.
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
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

fn git(folder: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .current_dir(folder)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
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
    git(&checkout, &["init", "-q"]);
    git(
        &checkout,
        &["remote", "add", "origin", "https://github.com/Acme/API.git"],
    );
    let listed = test.ok(
        "GET",
        &format!("{path}?directory={}", checkout.display()),
        Value::Null,
    );
    assert_eq!(
        listed["project"],
        json!({"key":"github.com/acme/api","owner":"github.com/acme"})
    );
    let acme = json!({"key":"github.com/acme","name":"acme","projects":1});
    assert_eq!(listed["owners"], json!([acme]));
    // Another account's private chat names an owner only for that account.
    sql(
        &mut test.db,
        r#"INSERT INTO sessions(id,node_id,directory,harness,transport,project_key,account_private,started_by) VALUES ('s2','elsewhere','/w','codex','acp','github.com/hidden/x',1,'{"incarnation":"member-fixture"}')"#,
    );
    assert_eq!(test.ok("GET", path, Value::Null)["owners"], json!([acme]));
    assert_eq!(
        test.call("member", "GET", path, Value::Null).1["owners"],
        json!([acme, {"key":"github.com/hidden","name":"hidden","projects":1}])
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

    // Nothing asks for it: the gateway's own loop, whose first round is at its start, still
    // fetches what is missing.
    drop(test._server);
    fs::remove_dir_all(&entry).unwrap();
    let mut gateway = test.replay.command();
    gateway
        .env("TS_SOCKET", test.replay.root().join("no-tailscale"))
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    (test._server, test.address) = serve(gateway);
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
    let item = format!("{path}/{}", pinned["id"].as_str().unwrap());
    let renamed = test.ok("PATCH", &item, json!({"name":"voice"}));
    assert_eq!((&renamed["name"], &renamed["lock"]["mcp_servers"][0]["name"]), (&json!("voice"), &json!("voice")));
    assert_eq!(test.call("owner", "PATCH", &item, json!({"name":"bad name"})).0, 400);
    // The fake registry is gone now: the server is saved without a record.
    let unpinned = test.ok(
        "POST",
        path,
        json!({"server":{"name":"later","command":"bunx","args":["later-mcp@latest"]}}),
    );
    assert_eq!(unpinned["lock"], Value::Null);
    assert_eq!(test.call("owner", "PATCH", &item, json!({"name":"Later"})).0, 409);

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
    assert!(packages[0]["content_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256-tree-v2:"));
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
fn launches_stage_what_the_gateway_wrote() {
    let Some(test) = start() else { return };
    let home = &test.replay.home;
    if pin_home(home, "harness_claude").is_none() {
        return;
    }
    let root = test.replay.root().canonicalize().unwrap();
    let folder = |name: &str, origin: Option<&str>| {
        let folder = root.join(name);
        fs::create_dir_all(&folder).unwrap();
        if let Some(origin) = origin {
            git(&folder, &["init", "-q"]);
            git(&folder, &["remote", "add", "origin", origin]);
        }
        folder
    };
    let repo = folder("repo", Some("https://github.com/Acme/API.git"));
    let plain = folder("plain", None);
    let other = folder("other", Some("https://github.com/someone/else"));
    let claude = root.join("claude-stub");
    fs::write(&claude, "#!/bin/sh\nprintf '%s\\0' \"$@\"\n").unwrap();
    fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let env = [
        ("CLAUDE_CODE_PATH", claude.to_str().unwrap().to_owned()),
        ("CLAUDE_CONFIG_DIR", root.join("claude-config").display().to_string()),
        ("HOME", root.join("user").display().to_string()),
        ("AGENTPACK_STAGING_ROOT", root.join("staging").display().to_string()),
    ];
    let env: Vec<_> = env.iter().map(|(key, value)| (*key, value.as_str())).collect();
    // The servers and the packaged skills of the bundle the agent was started with.
    let loaded = |folder: &Path| {
        let (code, text) = test.ap(folder, &env, &["claude"]);
        assert!(code == 0 && !text.contains("skipped global"), "{code} {text}");
        let mut args = text.split('\0');
        args.find(|arg| *arg == "--plugin-dir").unwrap();
        let bundle = PathBuf::from(args.next().unwrap());
        // Which of the two MCP files holds a server depends on the agent's code mode.
        let mut found: Vec<String> = [".mcp.json", "mcp-code-servers.json"]
            .iter()
            .filter_map(|file| fs::read(bundle.join(file)).ok())
            .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .flat_map(|mcp| {
                // `{"mcpServers":{..}}`, or per agent in code mode.
                let servers = mcp.get("mcpServers").unwrap_or(&mcp["claude"]);
                let names = servers.as_object().into_iter().flatten();
                names.map(|(name, _)| format!("mcp {name}")).collect::<Vec<_>>()
            })
            .collect();
        let mut directories = vec![bundle.clone()];
        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let file = path.strip_prefix(&bundle).unwrap().display().to_string();
                if path.is_dir() {
                    directories.push(path);
                } else if !file.ends_with(".json") || file.starts_with("skills") {
                    found.push(file);
                }
            }
        }
        found.sort();
        found.dedup();
        found
    };
    let none = loaded(&plain);
    assert!(none.is_empty(), "{none:?}");

    let path = "/api/packages/global";
    let server = test.ok(
        "POST",
        path,
        json!({"server":{"name":"artifacts","url":"https://artifacts.example/mcp"},"scopes":["github.com/acme"]}),
    );
    let spec = format!("acme/skill@{}", "c".repeat(40));
    let package = test.ok("POST", path, json!({"spec":spec}));
    let expect = |with_server: bool, with_package: bool| {
        let mut all = loaded(&repo);
        assert_eq!(all.iter().any(|item| item == "mcp artifacts"), with_server, "{all:?}");
        all.retain(|item| item != "mcp artifacts");
        assert_eq!(all != none, with_package, "{all:?} against {none:?}");
    };
    expect(true, true);
    let everywhere = loaded(&plain);
    assert!(everywhere != none && !everywhere.iter().any(|item| item == "mcp artifacts"));
    assert_eq!(loaded(&other), everywhere);
    for folder in [&repo, &plain, &other] {
        for name in ["pack.lock", "agentpack.toml", ".agents"] {
            assert!(!folder.join(name).exists(), "{name} was written");
        }
    }

    // Off for one project, then removed, then undone.
    let package = format!("{path}/{}", package["id"].as_str().unwrap());
    test.ok(
        "PUT",
        &format!("{package}/scopes"),
        json!({"set":{"github.com/acme/api":false}}),
    );
    expect(true, false);
    assert_eq!(loaded(&plain), everywhere);
    let server = format!("{path}/{}", server["id"].as_str().unwrap());
    test.ok("DELETE", &server, Value::Null);
    expect(false, false);
    test.ok("PATCH", &server, json!({"removed":false}));
    expect(true, false);
    test.ok("DELETE", &package, Value::Null);
    assert_eq!(loaded(&plain), none);
}

impl Globals {
    /// Runs `ap` in `folder` and returns its exit code with everything it printed.
    fn ap(&self, folder: &std::path::Path, env: &[(&str, &str)], args: &[&str]) -> (i32, String) {
        let output = self
            .replay
            .command()
            .env("PATH", "/usr/bin:/bin")
            .envs(env.iter().copied())
            .current_dir(folder)
            .args(args)
            .output()
            .unwrap();
        let mut text = String::from_utf8(output.stdout).unwrap();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        (output.status.code().unwrap(), text)
    }
}

#[test]
fn global_packages_cli_edits_the_gateway_and_lists_what_applies() {
    let Some(test) = start() else { return };
    let path = "/api/packages/global";
    let root = test.replay.root().canonicalize().unwrap();
    let [repo, plain] = ["repo", "plain"].map(|name| {
        let folder = root.join(name);
        fs::create_dir_all(&folder).unwrap();
        folder
    });
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://github.com/Acme/API.git"],
    );
    let ap = |args: &str| {
        let args: Vec<_> = args.split(' ').collect();
        let (code, text) = test.ap(&plain, &[], &args);
        assert_eq!(code, 0, "{args:?}: {text}");
        text
    };
    let refused = |args: &str, code: i32, want: &str| {
        let args: Vec<_> = args.split(' ').collect();
        let (got, text) = test.ap(&plain, &[], &args);
        assert!(got == code && text.contains(want), "{args:?}: {got} {text}");
        text
    };
    for (args, want) in [
        ("add x/y --owner acme", "The --owner flag requires --global"),
        (
            "add x/y --global --mode m",
            "The --mode flag does not apply",
        ),
        (
            "add x/y --global --plugin p",
            "The --plugin flag does not apply",
        ),
        (
            "add x/y --global --owner a/b",
            "The --owner flag takes a GitHub owner",
        ),
        ("add --global", "Add requires exactly one package spec"),
        ("remove --global", "requires one name"),
        ("update --global a b", "at most one name"),
        (
            "mcp add a --global --url https://a.example --allow-unpinned",
            "The --allow-unpinned flag does not apply",
        ),
        (
            "mcp add a --global --command run --env STAGING",
            "The --env flag does not apply",
        ),
    ] {
        refused(args, 2, want);
    }
    refused(
        "mcp add a --global",
        1,
        "Mcp add requires exactly one of --command or --url",
    );
    let secret = refused(
        "mcp add a --global --command run --env TOKEN=sk-literal",
        1,
        "Env TOKEN holds a secret",
    );
    assert!(!secret.contains("sk-literal"), "{secret}");

    let added = ap(
        "mcp add artifacts --global --url https://artifacts.example/mcp --header Authorization=${TOKEN} --owner Acme --owner github.com/other",
    );
    assert!(
        added.contains("Added global MCP server \"artifacts\" (Acme, other)."),
        "{added}"
    );
    ap("mcp add demo --global --command bunx -- demo-mcp@latest");
    let spec = format!("acme/market@{}", "a".repeat(40));
    let market = ap(&format!("add {spec} --global"));
    assert!(
        market.contains("plugin \"market\" (everywhere)"),
        "{market}"
    );
    refused(
        &format!("add {spec} --global --owner acme"),
        1,
        "already global",
    );

    let listed = test.ok("GET", path, Value::Null)["packages"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(names(&listed), ["artifacts", "demo", "market"]);
    assert_eq!(
        listed[0]["scopes"],
        json!({"github.com/acme":true,"github.com/other":true})
    );
    assert_eq!(
        listed[0]["server"],
        json!({"type":"http","url":"https://artifacts.example/mcp","headers":{"Authorization":"${TOKEN}"}})
    );
    assert_eq!(
        listed[1]["server"],
        json!({"command":"bunx","args":["demo-mcp@latest"]})
    );

    // A mode may name a global server or package, also one that does not load here.
    let module = listed[2]["lock"]["packages"][0]["module"].as_str().unwrap();
    fs::write(plain.join("agentpack.toml"), "name = 'p'\nversion = '1'\n").unwrap();
    ap("mode create pick");
    ap("mode enable pick mcp:artifacts");
    ap(&format!("mode enable pick package:{module}"));
    refused("mode enable pick mcp:nope", 1, "unknown MCP selector target");
    fs::remove_file(plain.join("agentpack.toml")).unwrap();

    // The registry is gone, so npm pins stay; the plugin is pinned to a commit.
    let updated = ap("update --global");
    assert_eq!(updated.matches("is unchanged").count(), 3, "{updated}");
    assert_eq!(ap("update --global market").matches("unchanged").count(), 1);
    refused("update --global nope", 1, "No global package named");

    // Outside its owners a server stays out; a folder without any definition still lists.
    let outside = ap("mcp list");
    assert!(!outside.contains("artifacts"), "{outside}");
    assert!(
        outside.contains("demo: bunx demo-mcp@latest [from global] (pinned demo-mcp@1.2.3)"),
        "{outside}"
    );
    let inside = test.ap(&repo, &[], &["mcp", "list"]).1;
    assert!(
        inside.contains("artifacts: https://artifacts.example/mcp [from global]"),
        "{inside}"
    );

    // A folder without a remote is targeted by this machine's node ID. Its own entry wins a
    // name, and its manifest still switches a global server off.
    fs::write(
        plain.join("agentpack.toml"),
        "name = 'p'\nversion = '1'\n[mcp.servers.demo]\ncommand = 'mine'\n[mcp.enabled]\nartifacts = false\n",
    )
    .unwrap();
    fs::write(
        plain.join("pack.lock"),
        "lockfile_version = 3\n\n[meta]\nname = 'p'\nversion = '1'\n",
    )
    .unwrap();
    let id = listed[0]["id"].as_str().unwrap();
    let project = format!("dir:global-node:{}", plain.display());
    test.ok(
        "PUT",
        &format!("{path}/{id}/scopes"),
        json!({"set":{project:true}}),
    );
    let local = ap("mcp list");
    assert!(local.contains("demo: mine [from manifest]"), "{local}");
    assert!(local.contains("[from global] (disabled)"), "{local}");

    refused(
        "mcp remove market --global",
        1,
        "No global MCP server named",
    );
    refused("remove artifacts --global", 1, "No global package named");
    ap("mcp remove Artifacts --global");
    let removed = ap("remove market --global");
    assert!(
        removed.contains("Removed global plugin \"market\"."),
        "{removed}"
    );
    assert_eq!(
        names(
            test.ok("GET", path, Value::Null)["packages"]
                .as_array()
                .unwrap()
        ),
        ["demo"]
    );

    fs::remove_file(test.replay.home.join("network/node.json")).unwrap();
    refused("remove demo --global", 1, "Gateway is stopped");
    assert!(test
        .ap(&repo, &[], &["mcp", "list"])
        .1
        .contains("[from global]"));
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

fn package_project() -> Option<(Globals, PathBuf)> {
    use std::os::unix::fs::MetadataExt;
    let mut test = start()?;
    let project = test.replay.root().join("project");
    fs::create_dir(&project).unwrap();
    git(&project, &["init", "-q"]);
    fs::write(project.join("agentpack.toml"), "name = 'fixture'\n").unwrap();
    sql(&mut test.db, &format!("INSERT INTO sessions(id,node_id,directory,harness,transport,folder_id) VALUES ('project','global-node','{}','codex','acp','{:x}')",project.display(),fs::metadata(&project).unwrap().ino()));
    Some((test, project))
}

const OFFLINE: &[(&str, &str)] = &[
    ("HTTPS_PROXY", "http://127.0.0.1:0"),
    ("SSL_CERT_FILE", "missing.pem"),
];

#[test]
fn offline_package_lock_and_sync_can_refresh_from_saved_metadata() {
    let Some((test, project)) = package_project() else { return };
    let Some(()) = super::integration_projects::all_harnesses(&test.replay.home) else { return };
    test.ok("POST", "/api/packages", json!({"directory":project,"spec":"acme/skill"}));
    let saved = fs::read(project.join("pack.lock")).unwrap();
    for args in [["lock", "--update"], ["sync", "--update-lock"]] {
        let (code, text) = test.ap(&project, OFFLINE, &args);
        assert_eq!(code, 0, "{args:?}: {text}");
        assert_eq!(fs::read(project.join("pack.lock")).unwrap(), saved);
    }
}

#[test]
fn offline_package_update_and_new_install_refuse_saved_heads() {
    let Some((test, project)) = package_project() else { return };
    test.ok("POST", "/api/packages", json!({"directory":project,"spec":"acme/skill"}));
    let fresh = test.replay.root().join("fresh");
    fs::create_dir(&fresh).unwrap();
    fs::write(fresh.join("agentpack.toml"), "name = 'fresh'\n").unwrap();
    for (root, args) in [(&project, &["update"][..]), (&fresh, &["add", "acme/skill"])] {
        let (code, text) = test.ap(root, OFFLINE, args);
        assert_ne!(code, 0, "{args:?}: {text}");
        assert!(text.contains("/repos/acme/skill/commits/HEAD"), "{args:?}: {text}");
    }
    assert!(!fresh.join("pack.lock").exists());
}

#[test]
fn new_add_ignores_another_projects_cached_branch_pin() {
    let Some((test, project)) = package_project() else { return };
    let module = "github.com/acme/skill";
    let first = test.ok("POST","/api/packages/global",json!({"spec":module}));
    assert_eq!(first["lock"]["packages"][0]["commit"], "a".repeat(40));
    test.ok("POST","/api/packages",json!({"directory":project,"spec":module}));
    let lock = || fs::read_to_string(project.join("pack.lock")).unwrap();
    assert!(lock().contains(&"b".repeat(40)));
    let saved = lock();
    let receipt = test.ok("DELETE","/api/packages",json!({"directory":project,"module":module}));
    test.ok("POST","/api/packages/undo",json!({"directory":project,"undo":receipt["undo"]}));
    assert_eq!(lock(),saved);
    let latest = test.ok("POST","/api/packages/latest",json!({"directory":project,"refresh":true}));
    let pin = "c".repeat(40);
    assert_eq!(latest,json!({"packages":[{"module":module,"state":"behind","pin":pin}]}));
    let updated = test.ok("PATCH","/api/packages",json!({"directory":project,"modules":[{"module":module,"pin":pin}]}));
    assert_eq!(updated,json!({"installed":true,"updated":[{"module":module,"commit":pin}]}));
    assert!(lock().contains(&pin));
    let saved = lock().parse::<toml_edit::DocumentMut>().unwrap();
    let server = saved["mcp_servers"].as_array_of_tables().unwrap().get(0).unwrap();
    assert_eq!(server["version"].as_str(), Some("1.2.3"));

    // Force bind_project to fail after the mirror has been written.
    let home = &test.replay.home;
    let mirror = fs::read_dir(home.join("environments")).unwrap().flatten()
        .map(|entry| entry.path()).find(|dir| dir.join(".project-pack").exists()).unwrap();
    let files = || [project.join("agentpack.toml"), project.join("pack.lock"), mirror.join("agentpack.toml"),
        mirror.join("pack.lock"), mirror.join(".project-pack")].map(|path| fs::read(path).unwrap());
    let before = files();
    let state = home.join("projects").join(super::integration_projects::project_hash(&project));
    fs::write(state.join("environment.toml"), "[").unwrap();
    let body = json!({"directory":project,"modules":[{"module":module,"pin":"b".repeat(40)}]});
    assert_eq!(test.call("owner", "PATCH", "/api/packages", body).0, 422);
    assert_eq!(files(), before);
}
