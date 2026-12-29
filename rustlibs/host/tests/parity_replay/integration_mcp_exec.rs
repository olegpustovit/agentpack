use super::{fake_server::FakeServer, Replay};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tiny_http::{Method, Response};

#[test]
fn recorded_integration_mcp_exec() {
    let replay = Replay::new();
    let archive: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/inputs/mcp-exec-fixture.tgz"
    ));
    let spec_text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/inputs/mcp-exec-spec.json"
    ));
    let downloads = Arc::new(AtomicUsize::new(0));
    let fetched = downloads.clone();
    let (registry, address) = FakeServer::tcp(move |request| {
        assert_eq!(request.method(), &Method::Get);
        assert_eq!(request.url(), "/fixture.tgz");
        fetched.fetch_add(1, Ordering::SeqCst);
        request.respond(Response::from_data(archive)).unwrap();
    });
    let mut spec: Value =
        serde_json::from_str(&spec_text.replace("$REGISTRY", &format!("http://{address}")))
            .unwrap();
    let spec_path = replay.root().join("spec.json");
    fs::write(&spec_path, spec.to_string()).unwrap();

    let seeded = replay.root().join("seeded-cache");
    let tree_digest = spec["tree_digest"].as_str().unwrap();
    let key = tree_digest.strip_prefix("sha256-npm-tree-v1:").unwrap();
    let cache = |root: &Path| root.join("cache/npm-trees").join(key);
    let bin = |root: &Path| cache(root).join("node_modules/@scope/fixture/cli");
    let marker = |root: &Path| cache(root).join(".agentpack-tree-complete");
    let binary = "#!/bin/sh\nprintf '%s\\n' \"$@\"; cat\n";
    let marker_text = format!(
        "{tree_digest}\nfiles-sha256:5240b543867bd25e58b1e921464de43833a11a0b478b3f40c7a0847a20b3a9ac\n"
    );
    fs::create_dir_all(bin(&seeded).parent().unwrap()).unwrap();
    fs::write(bin(&seeded), binary).unwrap();
    fs::set_permissions(bin(&seeded), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(marker(&seeded), &marker_text).unwrap();

    let tools = replay.root().join("bin");
    fs::create_dir(&tools).unwrap();
    symlink("/bin/cat", tools.join("cat")).unwrap();
    let run = |home: &Path, input: &[u8]| {
        let mut child = replay
            .command()
            .env("AGENTPACK_HOME", home)
            .env("PATH", &tools)
            .args(["mcp-exec", "--spec"])
            .arg(&spec_path)
            .args(["--", "--arg", "space value"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_empty() {
            child.stdin.take().unwrap().write_all(input).unwrap();
        }
        child.wait_with_output().unwrap()
    };
    let check_execution = |home, count, scenario| {
        let output = run(home, b"stdin-fixture\n");
        assert_eq!(output.status.code(), Some(0), "{scenario}: {output:?}");
        assert_eq!(
            output.stdout, b"--arg\nspace value\nstdin-fixture\n",
            "{scenario}"
        );
        assert!(output.stderr.is_empty(), "{scenario}: {output:?}");
        assert_eq!(downloads.load(Ordering::SeqCst), count, "{scenario}");
    };
    check_execution(&seeded, 0, "preseeded tree");
    check_execution(&replay.home, 1, "cold install");
    check_execution(&replay.home, 1, "warm cache");
    assert_eq!(
        fs::read_to_string(marker(&replay.home)).unwrap(),
        marker_text
    );
    assert!(!cache(&replay.home).join("node_modules/optional").exists());
    fs::write(bin(&replay.home), "changed fixture\n").unwrap();
    check_execution(&replay.home, 2, "repair modified binary");
    assert_eq!(fs::read_to_string(bin(&replay.home)).unwrap(), binary);

    spec["tree"][0]["Version"] = json!("2.0.0");
    fs::write(&spec_path, spec.to_string()).unwrap();
    let invalid = run(&replay.home, b"");
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert!(invalid.stdout.is_empty(), "{invalid:?}");
    let diagnostic = String::from_utf8(invalid.stderr).unwrap();
    for fragment in ["locked tree has digest", "nothing was run"] {
        assert!(diagnostic.contains(fragment), "{diagnostic}");
    }
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    drop(registry);
    replay.check_budget("TestRustMCPExecGoParity");
}
