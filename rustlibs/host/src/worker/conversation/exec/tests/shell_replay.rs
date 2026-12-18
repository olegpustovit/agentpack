use super::*;

#[test]
fn recorded_integration_mcp_worker_bounds() {
    let started = Instant::now();
    let name = "TestRustMCPWorkerExecGoParity";
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/parity")
        .join(name)
        .join("go/worker.json");
    let recording: Value = serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    let bounded = recording[0]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["body"].get("stdout_bytes").is_some())
        .unwrap();
    let input: Value = serde_json::from_str(bounded["input"].as_str().unwrap()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let output = shell(input["cmd"].as_str().unwrap())
        .env_clear()
        .current_dir(directory.path())
        .output()
        .unwrap();
    let (mut stdout, mut combined) = (Tail::default(), Tail::default());
    for data in output.stdout.chunks(8192) {
        stdout.add(data);
        combined.add(data);
    }
    combined.add(&output.stderr);
    let stdout = stdout.text(&[]);
    assert_eq!(
        json!({"stdout_bytes":stdout.len(), "ends_in_y":stdout.ends_with('y'),
        "exit_code":output.status.code(), "truncated":combined.truncated}),
        bounded["body"]
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{name} output bound exceeded its replay budget"
    );
}
