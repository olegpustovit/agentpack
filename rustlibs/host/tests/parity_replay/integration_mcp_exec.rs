use super::super::{fs, recording, Deserialize, Observation, Replay};
use super::mesh::FakeServer;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tiny_http::Response;

#[derive(Deserialize)]
struct Tree {
    spec: String,
    tarball: String,
    binary: String,
    marker: String,
    argv: Vec<String>,
    stdin: String,
    stdout: String,
}

#[test]
fn recorded_integration_mcp_exec() {
    let name = "TestRustMCPExecGoParity";
    let replay = Replay::new();
    let want = recording::<Tree>(name, "tree.json").pop().unwrap();
    let archive = STANDARD.decode(&want.tarball).unwrap();
    let downloads = Arc::new(AtomicUsize::new(0));
    let fetched = downloads.clone();
    let (registry, address) = FakeServer::tcp(move |request| {
        assert_eq!(request.url(), "/fixture.tgz");
        fetched.fetch_add(1, Ordering::SeqCst);
        request
            .respond(Response::from_data(archive.clone()))
            .unwrap();
    });
    let mut spec: Value =
        serde_json::from_str(&want.spec.replace("$REGISTRY", &format!("http://{address}")))
            .unwrap();
    let spec_path = replay.root().join("spec.json");
    fs::write(&spec_path, spec.to_string()).unwrap();
    let home = replay.root().join("recorded-go-tree");
    let key = spec["tree_digest"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256-npm-tree-v1:")
        .unwrap();
    let cache = |root: &std::path::Path| root.join("cache/npm-trees").join(key);
    let bin = |root: &std::path::Path| cache(root).join("node_modules/@scope/fixture/cli");
    let marker = |root: &std::path::Path| cache(root).join(".agentpack-tree-complete");
    fs::create_dir_all(bin(&home).parent().unwrap()).unwrap();
    fs::write(bin(&home), &want.binary).unwrap();
    fs::set_permissions(bin(&home), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(marker(&home), &want.marker).unwrap();

    let tools = replay.root().join("bin");
    fs::create_dir(&tools).unwrap();
    std::os::unix::fs::symlink("/bin/cat", tools.join("cat")).unwrap();
    // The local HTTP registry needs no roots. Avoid querying the machine trust store.
    let roots = replay.root().join("registry-roots.pem");
    fs::write(&roots, b"").unwrap();
    let command = |home: &std::path::Path| {
        let mut command = replay.command();
        command
            .env("AGENTPACK_HOME", home)
            .env("PATH", &tools)
            .env("SSL_CERT_FILE", &roots)
            .args(["mcp-exec", "--spec"])
            .arg(&spec_path)
            .args(&want.argv);
        command
    };
    let success = Observation {
        args: want.argv.clone(),
        exit_code: 0,
        stdout: want.stdout,
        stderr_contains: Vec::new(),
        state: String::new(),
        stdin: want.stdin,
        fold_whitespace: false,
    };
    for (home, count) in [(&home, 0), (&replay.home, 1), (&replay.home, 1)] {
        success.check(name, command(home));
        assert_eq!(downloads.load(Ordering::SeqCst), count);
    }
    assert_eq!(
        fs::read_to_string(marker(&replay.home)).unwrap(),
        want.marker
    );
    assert!(!cache(&replay.home).join("node_modules/optional").exists());
    fs::write(bin(&replay.home), "changed fixture\n").unwrap();
    success.check(name, command(&replay.home));
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    spec["tree"][0]["Version"] = json!("2.0.0");
    fs::write(&spec_path, spec.to_string()).unwrap();
    recording::<Observation>(name, "invalid.json")[0].check(name, command(&replay.home));
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    drop(registry);
    replay.check_budget(name);
}
