use super::super::{Duration, Replay, fs, libraries, recording};
use super::replication::browser;
use super::{
    await_state, db_value, mesh, open_db, peer_http, pin_home, seed_mesh_owner, serve, sql,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;

pub(super) fn git_env(command: &mut Command, path: &Path) {
    command
        .env("PATH", path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_AUTHOR_DATE", "2025-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2025-01-01T00:00:00Z");
}

pub(super) fn git_bin(replay: &Replay) -> PathBuf {
    let bin = replay.root().join("git-bin");
    fs::create_dir(&bin).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let git = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|path| path.is_absolute() && path.is_file())
        .expect("Git is required for the local checkout fixture");
    std::os::unix::fs::symlink(git, bin.join("git")).unwrap();
    bin
}

pub(super) fn git(replay: &Replay, bin: &Path, dir: &Path, args: &[&str]) -> String {
    let mut isolated = replay.command();
    git_env(&mut isolated, bin);
    let mut git = Command::new(bin.join("git"));
    git.env_clear().envs(
        isolated
            .get_envs()
            .filter_map(|(name, value)| value.map(|v| (name, v))),
    );
    let output = git.current_dir(dir).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn verify_files(root: &Path, files: &Value) {
    for (name, value) in files.as_object().unwrap() {
        assert_eq!(
            fs::read_to_string(root.join(name)).unwrap(),
            value.as_str().unwrap()
        );
    }
}

fn move_db(replay: &Replay, library: &Path) -> libraries::Handle {
    // Regenerate with a pinned host's `state init` in an empty home, then gzip -n state.db.
    let schema = include_bytes!(
        "../../../../testdata/parity/TestRustMoveSourceGoParity/fresh-state-v75.db.gz"
    );
    let path = replay.home.join("state.db");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    std::io::copy(
        &mut flate2::read::GzDecoder::new(schema.as_slice()),
        &mut file,
    )
    .unwrap();
    let mut db = open_db(library, &path);
    sql(&mut db, "PRAGMA synchronous=OFF");
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        "INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1)",
    );
    db
}

#[test]
fn recorded_gateway_move_destination() {
    replay_destination("", false, false);
}

#[test]
fn recorded_gateway_move_destination_clones_before_thin_bundle() {
    replay_destination("clones_before_requesting_full_history/", true, false);
}

#[test]
fn recorded_gateway_move_destination_carries_lfs_objects() {
    replay_destination("carries_lfs_objects/", false, true);
}

fn replay_destination(lane: &str, clone: bool, lfs: bool) {
    let name = "TestRustMoveGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    drop(move_db(&replay, &library));
    let input = |file| format!("{lane}{file}");
    let bin = git_bin(&replay);
    let upstream = replay.root().join("upstream");
    let bare = upstream.join("owner/repo.git");
    fs::create_dir_all(&upstream).unwrap();
    if clone {
        fs::create_dir_all(&bare).unwrap();
        let repository = recording::<String>(name, &input("checkout.json"))
            .pop()
            .unwrap();
        let repository = STANDARD.decode(repository).unwrap();
        tar::Archive::new(repository.as_slice())
            .unpack(&bare)
            .unwrap();
    }
    let expected_lfs = if lfs {
        let Some(git_lfs) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join("git-lfs"))
            .find(|path| path.is_absolute() && path.is_file())
        else {
            assert!(
                std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none(),
                "Git LFS is required for the LFS move replay"
            );
            return;
        };
        std::os::unix::fs::symlink(git_lfs, bin.join("git-lfs")).unwrap();
        recording::<String>(name, &input("lfs.json"))
    } else {
        Vec::new()
    };
    let upstream = url::Url::from_directory_path(upstream).unwrap();
    let upstream = upstream.as_str().trim_end_matches('/');
    let offer = recording::<mesh::Exchange>(name, &input("to-rust.json"))
        .pop()
        .unwrap();
    let sequence = recording::<mesh::Exchange>(name, &input("to-go.json"));
    let mut pending = std::collections::VecDeque::from(sequence);
    let want = recording::<Value>(name, &input("state.json"))
        .pop()
        .unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    let root = replay.root().canonicalize().unwrap();
    let (peer, remote) = mesh::FakeServer::tcp(move |mut request| {
        if !request.url().starts_with("/api/mesh/moves/") {
            return mesh::discovery(request);
        }
        if request.url().ends_with("/failed") {
            let failure: Value = serde_json::from_reader(request.as_reader()).unwrap();
            panic!("destination rejected the recorded Move: {}", failure["reason"]);
        }
        let exchange = pending.pop_front().unwrap();
        assert_eq!(
            request.url(),
            exchange.path,
            "unexpected incoming move request"
        );
        if exchange.path.ends_with("/ready") {
            exchange.respond_with(request, |body| {
                let directory = Path::new(body["directory"].as_str().unwrap());
                let worktree = Path::new(body["worktree_of"].as_str().unwrap());
                assert!(
                    directory.canonicalize().unwrap().starts_with(&root)
                        && worktree.canonicalize().unwrap().starts_with(&root)
                );
                assert_eq!(
                    body["folder_id"],
                    format!("{:x}", fs::metadata(directory).unwrap().ino())
                );
                verify_files(directory, &want["files"]);
                if lfs {
                    assert_eq!(
                        fs::read_to_string(worktree.join("data.bin")).unwrap(),
                        expected_lfs[0]
                    );
                    assert_eq!(
                        fs::read_to_string(directory.join("data.bin")).unwrap(),
                        expected_lfs[1]
                    );
                    assert_eq!(expected_lfs[1], expected_lfs[2]);
                }
                assert_eq!(body["definition_root"], body["worktree_of"]);
                body["definition_root"] = json!("$WORKTREE");
                body["directory"] = json!("$DESTINATION");
                body["worktree_of"] = json!("$WORKTREE");
                body["folder_id"] = json!("$FOLDER");
            });
            assert!(pending.is_empty());
            send.send(()).unwrap();
        } else {
            exchange.respond(request);
        }
    });
    let mesh = mesh::Mesh::new(remote);
    let mut command = replay.command();
    mesh.configure(&mut command);
    git_env(&mut command, &bin);
    if lfs {
        let config = replay.root().join("gitconfig");
        let recorded = recording::<String>(name, &input("lfs-config.json"));
        fs::write(&config, recorded[0].replace("$UPSTREAM", upstream)).unwrap();
        // The recorded files are unlocked. Avoid starting the LFS lock hook after restore.
        command
            .env("GIT_CONFIG_GLOBAL", config)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.hooksPath")
            .env("GIT_CONFIG_VALUE_0", "/dev/null");
    }
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, _) = serve(command);
    mesh.ready();
    let startup = replay.started.elapsed();
    let offer_input = offer.input.replace("$UPSTREAM", upstream);
    let request = peer_http(
        &offer.method,
        &offer.path,
        json!(offer.request),
        &offer_input,
    );
    assert_eq!(request.request(mesh.inbound).status, offer.status);
    let accepted = replay.started.elapsed();
    receive
        .recv_timeout(Duration::from_secs(2).saturating_sub(replay.started.elapsed()))
        .unwrap_or_else(|error| panic!("Move did not finish: {error} (mesh ready at {startup:?}, offer accepted at {accepted:?})"));
    drop((server, mesh, peer));
    replay.check_budget(name);
}

#[test]
fn recorded_gateway_move_source() {
    replay_source("TestRustMoveSourceGoParity", false);
}

#[test]
fn recorded_gateway_move_failure() {
    replay_source("TestRustMoveFailureGoParity", true);
}

fn replay_source(name: &str, fail: bool) {
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = move_db(&replay, &library);
    let bin = git_bin(&replay);
    let checkout = replay.root().join("001");
    fs::create_dir(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    let fixture = recording::<String>("TestRustMoveSourceGoParity", "checkout.json")
        .pop()
        .unwrap();
    let repo = STANDARD.decode(fixture).unwrap();
    tar::Archive::new(repo.as_slice())
        .unpack(&checkout)
        .unwrap();
    let want = recording::<Value>(name, "state.json").pop().unwrap();
    for (file, value) in want["files"].as_object().unwrap() {
        fs::write(checkout.join(file), value.as_str().unwrap()).unwrap();
    }
    let id = "session-move2";
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO sessions(id,node_id,directory,harness,transport,agent_session_id,started_by,ended_at) VALUES
        ('{id}','rust-node','{}','claude','acp','native','{{"kind":"browser","incarnation":"mesh-owner","user":"owner@example.com"}}',1750000000000000000)"#,
            checkout.display()
        ),
    );
    let received = recording::<mesh::Exchange>(name, "to-go.json")
        .pop()
        .unwrap();
    let (offer_send, offer_seen) = mpsc::sync_channel(1);
    let (peer, remote) = mesh::FakeServer::tcp(move |request| {
        if request.url() == "/api/mesh/moves" {
            received.respond(request);
            offer_send.send(()).unwrap();
        } else {
            mesh::discovery(request);
        }
    });
    let mesh = mesh::Mesh::new(remote);
    let mut command = replay.command();
    mesh.configure(&mut command);
    git_env(&mut command, &bin);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    browser(
        "POST",
        &format!("/api/sessions/{id}/move"),
        r#"{"to":"go-node"}"#,
        address,
        200,
    );
    offer_seen.recv_timeout(Duration::from_secs(1)).unwrap();
    mesh.ready();
    let target = replay.root().join("destination");
    fs::create_dir(&target).unwrap();
    for exchange in recording::<mesh::Exchange>(name, "to-rust.json") {
        let input = exchange
            .input
            .replace("$CHECKOUT", checkout.to_str().unwrap())
            .replace("$DESTINATION", target.to_str().unwrap())
            .replace("$WORKTREE", target.to_str().unwrap());
        let reply = peer_http(
            &exchange.method,
            &exchange.path,
            json!(exchange.request),
            &input,
        )
        .request(mesh.inbound);
        assert_eq!(
            reply.status,
            exchange.status,
            "{}: {}",
            exchange.path,
            String::from_utf8_lossy(&reply.body)
        );
        if exchange.path.ends_with("?includes=1") {
            let archive = tar::Archive::new(reply.body.as_slice());
            let recorded = STANDARD.decode(&exchange.body_b64).unwrap();
            let want_contents = included(tar::Archive::new(recorded.as_slice()));
            assert_eq!(included(archive), want_contents);
            for (file, data) in want_contents {
                fs::write(target.join(file), data).unwrap();
            }
        } else if exchange.path.ends_with("/bundle") {
            let bundle = replay.root().join("received.bundle");
            fs::write(&bundle, &reply.body).unwrap();
            let reference = replay.root().join("recorded.bundle");
            fs::write(&reference, STANDARD.decode(&exchange.body_b64).unwrap()).unwrap();
            let reference = git(
                &replay, &bin, &checkout,
                &["bundle", "list-heads", reference.to_str().unwrap()],
            );
            let (oid, expected_ref) = reference.trim().split_once(' ').unwrap();
            assert_eq!(expected_ref, format!("refs/agentpack/moves/{id}"));
            git(
                &replay,
                &bin,
                &checkout,
                &[
                    "fetch",
                    "-q",
                    bundle.to_str().unwrap(),
                    &format!("refs/agentpack/moves/{id}"),
                ],
            );
            let fetched = git(
                &replay, &bin, &checkout,
                &["show", "--format=%H", "--no-patch", "FETCH_HEAD", "FETCH_HEAD:pending"],
            );
            let (fetched_oid, pending) = fetched.split_once('\n').unwrap();
            assert_eq!(fetched_oid, oid);
            fs::write(target.join("pending"), pending).unwrap();
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&reply.body).unwrap(),
                serde_json::from_str::<Value>(&exchange.body).unwrap()
            );
        }
    }
    assert_eq!(
        db_value(
            &mut db,
            &format!(
                "SELECT json_array(node_id,agent_session_id,worktree_of<>'',folder_id<>'') FROM sessions WHERE id='{id}'"
            )
        ),
        json!([
            want["node"],
            want["agent_session_id"],
            i64::from(!fail),
            i64::from(!fail)
        ])
    );
    if fail {
        let notices = format!(
            "SELECT json_group_array(code) FROM (SELECT json_extract(body,'$.payload.code') code FROM conversation_events WHERE session_id='{id}' AND kind='notice' ORDER BY seq)"
        );
        await_state(&mut db, &notices, &want["notices"]);
    }
    verify_files(if fail { &checkout } else { &target }, &want["files"]);
    drop((server, mesh, peer));
    replay.check_budget(name);
}

fn included<R: Read>(mut archive: tar::Archive<R>) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    archive
        .entries()
        .unwrap()
        .map(|entry| {
            let mut file = entry.unwrap();
            let path = file.path().unwrap().into_owned();
            assert_eq!(path, Path::new(".env"));
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            (path, data)
        })
        .collect()
}
