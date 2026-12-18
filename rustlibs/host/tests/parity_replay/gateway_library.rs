use super::super::{fs, libraries, recording, Duration, Replay};
use super::moves::{git, git_bin, git_env};
use super::replication::{browser, OriginRecording};
use super::{
    await_state, db_value, gateway_db, mesh, peer_http, pin_home, seed_mesh_owner, serve, sql,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;
use tiny_http::Response;

const LIBRARY: &str = "TestRustLibrarySavedPackageGoParity";
const PULL: &str = "/api/library/replication/sync";

fn library_db(replay: &Replay) -> Option<libraries::Handle> {
    let db = pin_home(&replay.home, "db")?;
    pin_home(&replay.home, "pm")?;
    let mut db = gateway_db(replay, &db);
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        "INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1)",
    );
    Some(db)
}

fn pull(address: SocketAddr) {
    browser("POST", PULL, r#"{"peer":"go-node"}"#, address, 200);
}

fn serve_origin(file: &str) -> (mesh::FakeServer, SocketAddr, i64) {
    let origin = recording::<OriginRecording>(LIBRARY, file).pop().unwrap();
    let schema = origin.index["schema"].as_i64().unwrap();
    let (fake, address) = mesh::FakeServer::tcp(move |request| origin.serve(request));
    (fake, address, schema)
}

fn cache(address: SocketAddr, key: &Value, hash: &Value) -> Vec<u8> {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("hash", hash.as_str().unwrap())
        .finish();
    let path = format!("/api/cache/{}?{query}", key.as_str().unwrap());
    let reply = peer_http("GET", &path, json!({}), "").request(address);
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    reply.body
}

fn files(bytes: &[u8]) -> Value {
    let mut archive = tar::Archive::new(bytes);
    let mut files = Vec::new();
    for entry in archive.entries().unwrap() {
        let mut file = entry.unwrap();
        if file.header().entry_type().is_dir() {
            continue;
        }
        assert!(file.header().entry_type().is_file());
        let path = file.path().unwrap().to_string_lossy().into_owned();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        let mut item = json!({"path":path,"data":STANDARD.encode(data)});
        if file.header().mode().unwrap() & 0o111 != 0 {
            item["executable"] = json!(true);
        }
        files.push(item);
    }
    files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    json!(files)
}

fn relayed(
    db: &mut libraries::Handle,
    address: SocketAddr,
    schema: i64,
    select: impl Fn(&Value) -> bool,
) {
    let origin = db_value(db, "SELECT json_quote(lower(hex(site))) FROM sync_meta");
    let path = format!(
        "/api/sync/log?schema={schema}&origin={}&after=0",
        origin.as_str().unwrap()
    );
    let page = peer_http("GET", &path, json!({}), "").request(address);
    assert_eq!(page.status, 200);
    let body: Value = serde_json::from_slice(&page.body).unwrap();
    assert!(body["changes"].as_array().unwrap().iter().any(select));
}

#[test]
fn recorded_gateway_saved_package() {
    let replay = Replay::new();
    let Some(mut db) = library_db(&replay) else {
        return;
    };
    let want = recording::<Value>(LIBRARY, "saved.json").pop().unwrap();
    let (peer, remote, schema) = serve_origin("origin.json");
    let mesh = mesh::Mesh::new(remote);
    let mut command = replay.command();
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    pull(address);
    let revision = want["revision"].as_str().unwrap();
    let id = want["id"].as_str().unwrap();
    await_state(
        &mut db,
        &format!("SELECT json(count(*)) FROM registry_objects WHERE digest='{revision}'"),
        &json!(1),
    );
    mesh.ready();
    let bytes = cache(mesh.inbound, &want["cache_key"], &want["content_hash"]);
    assert_eq!(files(&bytes), want["files"]);
    assert_eq!(want["executable"], true);
    for _ in 0..2 {
        let reply = browser(
            "DELETE",
            &format!("/api/library/packages/{id}"),
            "",
            address,
            200,
        );
        let value: Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(value["removed"], want["removed"]);
    }
    relayed(&mut db, mesh.inbound, schema, |c| {
        c["table"] == "registry_tombstones"
            && c["value"]["data"]
                .as_str()
                .is_some_and(|body| body.contains(id))
    });
    let listed = browser("GET", "/api/library/packages", "", address, 200);
    assert!(!String::from_utf8(listed).unwrap().contains(id));
    assert_eq!(want["pin_retained"], true);
    assert_eq!(
        files(&cache(
            mesh.inbound,
            &want["cache_key"],
            &want["content_hash"]
        )),
        want["files"]
    );
    drop((server, mesh, peer));
    replay.check_budget(LIBRARY);
}

#[test]
fn recorded_gateway_equivalent_library_merge() {
    replay_merge("Rust_merges_equivalent_Library_heads", false);
}

#[test]
fn recorded_gateway_linked_library_merge() {
    replay_merge("Rust_merges_independent_Library_edits", false);
}

#[test]
fn recorded_gateway_linked_library_reload() {
    replay_merge("Rust_merges_independent_Library_edits", true);
}

fn replay_merge(case: &str, with_reload: bool) {
    let mut replay = Replay::new();
    if with_reload {
        // The worker and the gateway must use the same path for the folded pack.
        replay.home = replay
            .root()
            .canonicalize()
            .unwrap()
            .join(replay.home.file_name().unwrap());
    }
    let Some(mut db) = library_db(&replay) else {
        return;
    };
    let want = recording::<Value>(LIBRARY, &format!("{case}/merge.json"))
        .pop()
        .unwrap();
    let id = want["id"].as_str().unwrap();
    let head = want["head"].as_str().unwrap();
    let linked = !want["starting_stamp"].as_str().unwrap().is_empty();
    let key = "github.com/fixture/linked-pack";
    let digest: String = Sha256::digest(key)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let folded = replay
        .home
        .join("environments")
        .join(format!("pack-github-com-fixture-linked-pack-{digest}"));
    let mut reload = None;
    if linked {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&folded)
            .unwrap();
        let manifest = b"name = 'base'\n";
        let lock = b"lockfile_version = 2\n";
        fs::write(folded.join("agentpack.toml"), manifest).unwrap();
        fs::write(folded.join("pack.lock"), lock).unwrap();
        let revision = want["starting_stamp"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        let hash = |bytes: &[u8]| {
            Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        // The Go stamp includes its checkout path. Recompute it for this replay's scratch root.
        let review = format!(
            "{}:{}:true:{}:true:{}",
            json!(folded),
            json!(revision),
            hash(manifest),
            hash(lock)
        );
        fs::write(
            folded.join(".project-pack"),
            format!("{revision} {}\n", hash(review.as_bytes())),
        )
        .unwrap();
        sql(
            &mut db,
            &format!(
                r#"INSERT INTO project_packs(key,location,agentpack_id,name) VALUES ('{key}','agentpack','{id}','Merge fixture')"#
            ),
        );
        let reload_file = format!("{case}/reload.json");
        if with_reload {
            for harness in [
                "agy", "claude", "codex", "cursor", "grok", "omp", "opencode",
            ] {
                let Some(_) = pin_home(&replay.home, &format!("harness_{harness}")) else {
                    return;
                };
            }
            reload = Some(reload_worker(
                &replay,
                &mut db,
                key,
                &folded,
                recording(LIBRARY, &reload_file),
            ));
        }
    }
    let origin_file = format!("{case}/origin.json");
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    if let Some((worker, requested)) = reload {
        // This case starts with the Go revisions already stored. The merge case exercises the pull.
        let origin = recording::<OriginRecording>(LIBRARY, &origin_file)
            .pop()
            .unwrap();
        for change in origin.page["changes"].as_array().unwrap() {
            if change["table"] != "registry_objects" {
                continue;
            }
            let body = change["value"]["data"].as_str().unwrap();
            if serde_json::from_str::<Value>(body).unwrap()["agentpack_id"] != id {
                continue;
            }
            let pk = STANDARD.decode(change["pk"].as_str().unwrap()).unwrap();
            let [digest]: [String; 1] = serde_json::from_slice(&pk).unwrap();
            sql(
                &mut db,
                &format!(
                    "INSERT INTO registry_objects(digest,body) VALUES ('{}','{}')",
                    digest.replace('\'', "''"),
                    body.replace('\'', "''")
                ),
            );
        }
        git_env(&mut command, &git_bin(&replay));
        let (peer, remote) = mesh::FakeServer::tcp(mesh::discovery);
        let mesh = mesh::Mesh::new(remote);
        mesh.configure(&mut command);
        let (server, _) = serve(command);
        if let Err(error) = requested.recv_timeout(Duration::from_millis(1500)) {
            let events = replay
                .command()
                .args(["logs", "query", "--json"])
                .output()
                .unwrap();
            panic!(
                "linked Library revision did not request an idle restart ({error}, {}): {}",
                fs::read_to_string(folded.join(".project-pack")).unwrap(),
                String::from_utf8_lossy(&events.stdout)
            );
        }
        drop((server, worker, mesh, peer));
        replay.check_budget("linked Library idle reload");
        return;
    }
    let (peer, remote, schema) = serve_origin(&origin_file);
    let mesh = mesh::Mesh::new(remote);
    mesh.configure(&mut command);
    let (server, address) = serve(command);
    pull(address);
    await_state(
        &mut db,
        &format!("SELECT json(count(*)) FROM registry_objects WHERE digest='{head}'"),
        &json!(1),
    );
    if linked {
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        let prefix = format!("{head} ");
        while !fs::read_to_string(folded.join(".project-pack"))
            .is_ok_and(|stamp| stamp.starts_with(&prefix))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "linked revision did not publish its new stamp"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            fs::read_to_string(folded.join("agentpack.toml")).unwrap(),
            want["manifest"].as_str().unwrap()
        );
    }
    let details = browser(
        "GET",
        &format!("/api/library/agentpacks/{id}"),
        "",
        address,
        200,
    );
    let details: Value = serde_json::from_slice(&details).unwrap();
    assert_eq!(details["agentpack"]["heads"], json!([head]));
    assert_eq!(
        json!(details["revisions"].as_array().unwrap().len()),
        want["revisions"]
    );
    mesh.ready();
    relayed(&mut db, mesh.inbound, schema, |c| {
        c["table"] == "registry_objects"
            && STANDARD.decode(c["pk"].as_str().unwrap()).unwrap()
                == json!([head]).to_string().as_bytes()
    });
    drop((server, mesh, peer));
    replay.check_budget(case);
}

fn reload_worker(
    replay: &Replay,
    db: &mut libraries::Handle,
    key: &str,
    folded: &Path,
    expected: Vec<String>,
) -> (mesh::FakeServer, std::sync::mpsc::Receiver<()>) {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let token = "a".repeat(64);
    let authorization = format!("Bearer {token}");
    let staging = replay.root().join("AGENTPACK_STAGING_ROOT");
    let (worker, address) = mesh::FakeServer::tcp(move |request| {
        let header = |name| {
            request
                .headers()
                .iter()
                .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
                .map(|h| h.value.as_str())
        };
        assert_eq!(header("Authorization"), Some(authorization.as_str()));
        if request.url() == "/state" {
            let _ = request.respond(Response::from_string(
                r#"{"running":true,"interactive":true}"#,
            ));
        } else {
            assert_eq!(request.method().as_str(), expected[0]);
            assert_eq!(request.url(), expected[1]);
            assert!(header("Idempotency-Key").is_some_and(|value| !value.is_empty()));
            assert!(contains_staged_manifest(&staging));
            send.try_send(()).unwrap();
            let _ = request.respond(Response::from_string(r#"{"deferred":true}"#));
        }
    });
    let id = "session-linked-pack-reload";
    let folder = fs::metadata(folded).unwrap().ino();
    sql(
        db,
        &format!(
            r#"INSERT INTO sessions(id,node_id,directory,definition_root,folder_id,project_key,harness,mode,transport,started_by)
        VALUES ('{id}','rust-node','{directory}','{directory}','{folder:x}','{key}','codex','default','acp','{{"kind":"browser","incarnation":"mesh-owner","user":"owner@example.com"}}')"#,
            directory = folded.display()
        ),
    );
    let dir = replay.home.join("network/sessions").join(id);
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)
        .unwrap();
    let path = dir.join("worker.json");
    fs::write(
        &path,
        json!({"id":id,"address":address.to_string(),"secret":token}).to_string(),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    (worker, receive)
}

fn contains_staged_manifest(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let path = entry.path();
            path.file_name().unwrap() == ".staged.json"
                || (entry.file_type().is_ok_and(|t| t.is_dir()) && contains_staged_manifest(&path))
        })
    })
}

#[test]
fn recorded_gateway_library_authored() {
    let replay = Replay::new();
    let Some(mut db) = library_db(&replay) else {
        return;
    };
    let want = recording::<Value>(LIBRARY, "Rust_authors_and_Go_reads/authored.json")
        .pop()
        .unwrap();
    let checkout = replay.root().join("checkout");
    fs::create_dir(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    let bin = git_bin(&replay);
    git(&replay, &bin, &checkout, &["init", "-q"]);
    let path = checkout.join(want["location"].as_str().unwrap());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let content = want["content"].as_str().unwrap();
    fs::write(&path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    let folder = fs::metadata(&checkout).unwrap().ino();
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO sessions(id,node_id,directory,folder_id,harness,mode,transport,ended_at)
        VALUES('library-author','rust-node','{}','{folder:x}','codex','default','acp',1)"#,
            checkout.display()
        ),
    );
    let reference = recording::<OriginRecording>(LIBRARY, "origin.json")
        .pop()
        .unwrap();
    let schema = reference.index["schema"].as_i64().unwrap();
    let mut identity = std::collections::VecDeque::from(recording::<mesh::Exchange>(
        LIBRARY,
        "Rust_authors_and_Go_reads/peer.json",
    ));
    let (peer, remote) = mesh::FakeServer::tcp(move |request| {
        if request.url() == "/api/identity" {
            identity.pop_front().unwrap().respond(request);
        } else {
            mesh::discovery(request);
        }
    });
    let mesh = mesh::Mesh::new(remote);
    let mut command = replay.command();
    git_env(&mut command, &bin);
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    let mut input = want["input"].clone();
    assert_eq!(input["directory"], "$CHECKOUT");
    input["directory"] = json!(checkout);
    let reply = browser(
        "POST",
        "/api/library/packages",
        &input.to_string(),
        address,
        want["status"].as_u64().unwrap() as u16,
    );
    let body: Value = serde_json::from_slice(&reply).unwrap();
    assert!(!body["id"].as_str().unwrap().is_empty());
    assert_eq!(body["content_hash"], want["content_hash"]);
    mesh.ready();
    relayed(&mut db, mesh.inbound, schema, |c| {
        c["table"] == "registry_objects"
            && c["value"]["data"]
                .as_str()
                .is_some_and(|text| text.contains(body["content_hash"].as_str().unwrap()))
    });
    let archive = files(&cache(
        mesh.inbound,
        &body["cache_key"],
        &body["content_hash"],
    ));
    let skill = archive
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["path"] == "skills/authored/SKILL.md")
        .unwrap();
    assert_eq!(skill["data"], STANDARD.encode(content));
    drop((server, mesh, peer));
    replay.check_budget("Rust_authors_and_Go_reads");
}
