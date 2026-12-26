use super::super::{Deserialize, Replay, fs, libraries, recording};
use super::integration_projects::{Projects, all_harnesses};
use super::integration_staging::unpack;
use super::moves::git_env;
use super::{PEER_REQUEST_BUDGET, db_value, peer_http, serve, sql};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
};

const LIBRARY: &str = "TestRustLibraryGoParity";
const PACK: &str = "d3333333333333333333333333333333";
const CONFLICT: &str = "ccc33333333333333333333333333333";

#[derive(Deserialize)]
struct Step {
    method: String,
    path: String,
    #[serde(default)]
    input: String,
    account: String,
    status: u16,
    body: Value,
    #[serde(default)]
    binds: BTreeMap<String, String>,
    #[serde(default)]
    etag_value: String,
}

struct Library {
    test: Projects,
    workspace: PathBuf,
    names: BTreeMap<String, String>,
}

impl Library {
    fn new() -> Option<Self> {
        Self::with_db(super::gateway_db)
    }

    fn with_db(create_db: fn(&Replay, &Path) -> libraries::Handle) -> Option<Self> {
        let mut test = Projects::setup(false, create_db)?;
        let workspace = test.root.join("restore\u{a0}preview");
        fs::create_dir(&workspace).unwrap();
        test.seed(
            &workspace,
            "session-project-fixture",
            "codex",
            test.last_used,
        );
        for statement in recording::<String>(LIBRARY, "seed.json") {
            sql(&mut test.db, &statement);
        }
        let names = BTreeMap::from([
            ("$ROOT".into(), test.root.to_str().unwrap().into()),
            ("$WORKSPACE".into(), workspace.to_str().unwrap().into()),
            ("$WORKSPACE_INODE".into(), test.identity(&workspace)),
        ]);
        Some(Self {
            test,
            workspace,
            names,
        })
    }

    fn expand(&self, text: &str, encoded: bool) -> String {
        self.names
            .iter()
            .rfold(text.to_owned(), |text, (symbol, value)| {
                let value = if encoded && value.starts_with('/') {
                    url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
                } else {
                    value.clone()
                };
                text.replace(symbol, &value)
            })
    }

    fn server(&self) -> (super::super::http::Server, SocketAddr) {
        let mut command = self.test.replay.command();
        git_env(&mut command, &self.test.bin);
        command
            .env("TS_SOCKET", self.test.root.join("no-tailscale"))
            .arg("serve-browser");
        serve(command)
    }

    fn artifact_apply(&mut self, address: SocketAddr, expected: &Step) -> Value {
        let started = std::time::Instant::now();
        let body = self.step(address, expected);
        let elapsed = started.elapsed();
        eprintln!("Library artifact apply {} took {elapsed:?}", expected.path);
        assert!(
            elapsed < PEER_REQUEST_BUDGET,
            "artifact apply took {elapsed:?}"
        );
        body
    }

    fn step(&mut self, address: SocketAddr, expected: &Step) -> Value {
        self.step_with_receipt(address, expected, None)
    }

    fn step_with_receipt(&mut self, address: SocketAddr, expected: &Step, receipt: Option<&str>) -> Value {
        let input = self.expand(&expected.input, false);
        let path = self.expand(&expected.path, true);
        let mut headers = json!({"Cookie":format!("agentpack_session={}",expected.account),"Origin":"$ORIGIN","Content-Type":"application/json"});
        if let Some(receipt) = receipt { headers["Idempotency-Key"] = json!(receipt); }
        let reply = peer_http(&expected.method, &path, headers, &input).request(address);
        assert_eq!(
            reply.status,
            expected.status,
            "{} {path}: {}",
            expected.method,
            String::from_utf8_lossy(&reply.body)
        );
        if !expected.etag_value.is_empty() {
            assert_eq!(reply.header("ETag"), expected.etag_value, "{path}");
        }
        let actual = serde_json::from_slice::<Value>(&reply.body)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&reply.body)));
        for (field, symbol) in &expected.binds {
            let raw = field
                .split('.')
                .fold(&actual, |value, part| &value[part])
                .as_str()
                .unwrap_or_else(|| panic!("{} {path} missing {field}: {actual}", expected.method));
            assert!(
                !raw.is_empty() && !self.names.values().any(|old| old == raw),
                "{path} reused {field}"
            );
            self.names.insert(symbol.clone(), raw.to_owned());
        }
        let mut observed = actual.clone();
        let mut wanted: Value =
            serde_json::from_str(&self.expand(&expected.body.to_string(), false)).unwrap();
        if expected.path == "/api/library/catalog?q=offline" {
            for body in [&mut observed, &mut wanted] {
                let error = &mut body["sources"][1]["error"];
                assert!(error.as_str().is_some_and(|text| !text.is_empty()));
                *error = json!("MCP Registry unavailable");
            }
        }
        for field in ["/source_node", "/revision/source_node"] {
            if let Some(value) = wanted.pointer_mut(field).filter(|v| **v == "$SOURCE_NODE") {
                *value = json!(hostname::get().unwrap().into_string().unwrap());
            }
        }
        normalize(&mut wanted);
        normalize(&mut observed);
        assert_eq!(observed, wanted, "{} {path}", expected.method);
        actual
    }

    fn phase(&mut self, address: SocketAddr, phase: &str) -> Vec<Value> {
        recording::<Step>(LIBRARY, &format!("{phase}.json"))
            .iter()
            .map(|step| self.step(address, step))
            .collect()
    }

    fn check_budget(&self) {
        self.test.replay.check_budget(LIBRARY);
    }
}

fn normalize(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(normalize),
        Value::Object(object) => {
            object.remove("trace_id");
            for (key, value) in object.iter_mut() {
                if matches!(key.as_str(), "created_at" | "updated_at") && value.as_str().is_some() {
                    chrono::DateTime::parse_from_rfc3339(value.as_str().unwrap()).unwrap();
                    *value = json!("TIME");
                } else if key == "preview_digest"
                    && value.as_str().is_some_and(|text| {
                        text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                {
                    *value = json!("DIGEST");
                } else if key == "manifest" {
                    if let Some(text) = value.as_str() {
                        if let Ok(doc) = toml_edit::de::from_str::<Value>(text) {
                            *value = doc;
                        }
                    }
                } else {
                    normalize(value);
                }
            }
        }
        _ => {}
    }
}

#[test]
fn recorded_integration_library_static_reads() {
    let Some(mut library) = Library::new() else {
        return;
    };
    let (_server, address) = library.server();
    for phase in ["package_list", "agentpack_revisions"] {
        library.phase(address, phase);
    }
    library.check_budget();
}

#[test]
fn recorded_integration_library_rename_and_delete() {
    let Some(mut library) = Library::new() else {
        return;
    };
    let (_server, address) = library.server();
    library.phase(address, "rename");
    let names = db_value(
        &mut library.test.db,
        &format!(
            "SELECT json(count(*)) FROM registry_names WHERE json_extract(body,'$.agentpack_id')='{PACK}'"
        ),
    );
    assert_eq!(names, 2);
    let pack = db_value(
        &mut library.test.db,
        &format!("SELECT body FROM registry_heads WHERE agentpack_id='{PACK}'"),
    );
    assert_eq!(pack["name"], "Renamed & folded");
    assert_eq!(pack["revisions"].as_array().unwrap().len(), 1);
    library.phase(address, "revision_deletion");
    let deletes = db_value(
        &mut library.test.db,
        &format!(
            "SELECT json(count(*)) FROM registry_tombstones WHERE json_extract(body,'$.agentpack_id')='{PACK}'"
        ),
    );
    assert_eq!(deletes, 1);
    library.check_budget();
}

#[test]
fn recorded_integration_library_restore() {
    let Some(mut library) = Library::new() else {
        return;
    };
    if all_harnesses(&library.test.replay.home).is_none() {
        return;
    }
    let files = recording::<String>(LIBRARY, "restore_preview/workspace.json");
    let manifest = library.workspace.join("agentpack.toml");
    let lock = library.workspace.join("pack.lock");
    fs::write(&manifest, &files[0]).unwrap();
    fs::write(&lock, &files[1]).unwrap();
    let (_server, address) = library.server();
    for (index, step) in recording::<Step>(LIBRARY, "restore_preview.json")
        .iter()
        .enumerate()
    {
        if index == 1 {
            fs::write(&lock, format!("{}# edit after review\n", files[1])).unwrap();
        }
        library.step(address, step);
    }
    let edited = &recording::<String>(LIBRARY, "restore_revision/manifest.json")[0];
    fs::write(&manifest, edited).unwrap();
    for (index, step) in recording::<Step>(LIBRARY, "restore_revision.json")
        .iter()
        .enumerate()
    {
        library.step(address, step);
        if index == 1 {
            assert_eq!(fs::read_to_string(&manifest).unwrap(), *edited);
        }
    }
    assert!(fs::read_to_string(&manifest).unwrap().contains("fixture"));
    library.check_budget();
}

#[test]
fn recorded_integration_library_capture_redaction() {
    let Some(mut library) = Library::new() else {
        return;
    };
    let manifest = &recording::<String>(LIBRARY, "capture_redacts_local_values/manifest.json")[0];
    fs::write(library.workspace.join("agentpack.toml"), manifest).unwrap();
    fs::write(
        library.workspace.join("pack.lock"),
        "lockfile_version = 2\n",
    )
    .unwrap();
    let (_server, address) = library.server();
    let values = library.phase(address, "capture_redacts_local_values");
    let revision = values[0]["revision"]["id"].as_str().unwrap();
    assert_eq!(values[1]["revision"]["id"], revision);
    let row = db_value(
        &mut library.test.db,
        &format!("SELECT body FROM registry_objects WHERE digest='{revision}'"),
    );
    assert_eq!(row["needs_local_configuration"], true);
    assert!(!row["manifest"].as_str().unwrap().contains("synthetic-"));
    let bindings = db_value(
        &mut library.test.db,
        &format!("SELECT body FROM registry_bindings WHERE revision_id='{revision}'"),
    )
    .to_string();
    assert!(bindings.contains("synthetic-env") && bindings.contains("synthetic-argument"));
    library.check_budget();
}

#[test]
fn recorded_integration_library_drafts() {
    let Some(mut library) = Library::new() else {
        return;
    };
    fs::write(
        library.workspace.join("pack.lock"),
        "lockfile_version = 2\n",
    )
    .unwrap();
    let (_server, address) = library.server();
    for phase in [
        "draft_crud",
        "draft_review_ready",
        "draft_review_changed_folder",
        "draft_review_changed_pins",
        "draft_review_missing_cached_package",
        "draft_review_offline_destination",
    ] {
        library.phase(address, phase);
    }
    library.check_budget();
}

#[test]
fn recorded_integration_library_conflict() {
    let Some(mut library) = Library::new() else {
        return;
    };
    for statement in recording::<String>(LIBRARY, "resolve_conflict/seed.json") {
        sql(&mut library.test.db, &statement);
    }
    let (_server, address) = library.server();
    let id = "00000000000000000000000000000001";
    let steps = recording::<Step>(LIBRARY, "resolve_conflict.json");
    library.step(address, &steps[0]);
    library.step_with_receipt(address, &steps[1], Some(id));
    for (account, key, completed) in [("owner", id, true), ("member", id, false), ("owner", "00000000000000000000000000000002", false)] {
        let headers = json!({"Cookie":format!("agentpack_session={account}"), "Origin":"$ORIGIN", "Idempotency-Key":key});
        let reply = peer_http("GET", "/api/mutation-outcome?kind=resolve", headers, "").request(address);
        assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
        assert_eq!(serde_json::from_slice::<Value>(&reply.body).unwrap(), json!({"completed":completed}));
    }
    let result = db_value(
        &mut library.test.db,
        &format!("SELECT body FROM registry_heads WHERE agentpack_id='{CONFLICT}'"),
    );
    assert_eq!(result["heads"].as_array().unwrap().len(), 1);
    assert_eq!(result["revisions"].as_array().unwrap().len(), 4);
    let head = result["heads"][0].as_str().unwrap();
    let revision = db_value(
        &mut library.test.db,
        &format!("SELECT body FROM registry_objects WHERE digest='{head}'"),
    );
    assert_eq!(revision["label"], "Resolved conflict");
    assert!(revision["manifest"].as_str().unwrap().contains("second"));
    library.check_budget();
}

impl Library {
    fn git(&self, directory: &std::path::Path, args: &[&str]) -> String {
        super::moves::git(&self.test.replay, &self.test.bin, directory, args)
    }

    fn artifact_checkout(&mut self, history: &str) -> PathBuf {
        let checkout = self.test.root.join(history);
        self.git(&checkout, &["init", "-q"]);
        self.test
            .seed(&checkout, "library-artifacts", "codex", self.test.last_used);
        checkout
    }
}

#[test]
fn recorded_integration_library_saved_package() {
    let Some(mut library) = Library::new() else {
        return;
    };
    unpack(
        &library.test.root,
        &recording(LIBRARY, "save_project_artifacts/artifact-files.json"),
    );
    let checkout = library.artifact_checkout("artifact-checkout");
    let steps = recording::<Step>(LIBRARY, "save_project_artifacts.json");
    let (_server, address) = library.server();
    library.step(address, &steps[0]);
    fs::write(
        checkout.join("agentpack.toml"),
        "name = 'artifact-fixture'\n[modes.review]\nbase = 'all'\n",
    )
    .unwrap();
    library.git(
        &checkout,
        &["add", "--", ".claude/skills/build", "agentpack.toml"],
    );
    library.git(&checkout, &["commit", "-qm", "Track artifact fixture"]);
    for step in &steps[1..4] {
        library.step(address, step);
    }
    let offer = library.step(address, &steps[4]);
    assert_eq!(library.step(address, &steps[5]), offer);
    let revision = offer["revision"].as_str().unwrap();
    let row = db_value(
        &mut library.test.db,
        &format!("SELECT body FROM registry_objects WHERE digest='{revision}'"),
    );
    assert_eq!(row["agentpack_id"], offer["id"]);
    assert_eq!(row["saved_package"]["items"][0]["id"], "skill:build");
    let input = json!({"spec":offer["spec"],"directory":library.workspace,"restart":false});
    let result = peer_http("POST", "/api/packages", json!({"Origin":"$ORIGIN", "Cookie":"agentpack_session=owner","Content-Type":"application/json"}), &input.to_string()).request(address);
    assert_eq!(
        result.status,
        200,
        "{}",
        String::from_utf8_lossy(&result.body)
    );
    let lock: Value =
        toml_edit::de::from_str(&fs::read_to_string(library.workspace.join("pack.lock")).unwrap())
            .unwrap();
    let packages = lock["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0]["commit"], offer["commit"]);
    assert_eq!(packages[0]["content_hash"], offer["content_hash"]);
    library.check_budget();
}

#[test]
fn recorded_integration_library_go_receipt() {
    use sha2::{Digest, Sha256};
    let Some(mut library) = Library::new() else {
        return;
    };
    unpack(
        &library.test.root,
        &recording(LIBRARY, "save_project_artifacts/artifact-files.json"),
    );
    let checkout = library.artifact_checkout("artifact-checkout");
    let fixture = recording::<String>(
        LIBRARY,
        "save_project_artifacts/go_receipt_put_back_preview/receipt.json",
    );
    let mut receipt: Value = serde_json::from_str(&fixture[0]).unwrap();
    let operation = receipt["Operation"].as_str().unwrap().to_owned();
    let path = checkout.to_str().unwrap();
    let identity = library.test.identity(&checkout);
    let digest = |text: &str| {
        Sha256::digest(text)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let key = digest(path);
    let journal = library
        .test
        .replay
        .home
        .join("registry/transactions/artifacts")
        .join(key);
    receipt["Directory"]["Root"] = json!(path);
    receipt["Directory"]["Checkout"] = json!(path);
    receipt["Directory"]["Identity"] = json!(digest(&format!("{path}\0{identity}")));
    library.git(&checkout, &["add", "--", ".claude/skills/build"]);
    assert_eq!(
        library.git(&checkout, &["ls-files", "--stage", "-z"]),
        receipt["IndexBefore"].as_str().unwrap()
    );
    library.git(&checkout, &["commit", "-qm", "Track artifact fixture"]);
    library.git(&checkout, &["rm", "-r", "--", ".claude/skills/build"]);
    fs::write(checkout.join("agentpack.toml"), &fixture[1]).unwrap();
    fs::write(checkout.join("pack.lock"), &fixture[2]).unwrap();
    fs::create_dir_all(&journal).unwrap();
    fs::write(
        journal.join(format!("{operation}.json")),
        receipt.to_string(),
    )
    .unwrap();
    let (_server, address) = library.server();
    let steps = recording::<Step>(LIBRARY, "save_project_artifacts.json");
    library.step(address, steps.last().unwrap());
    library.check_budget();
}

#[test]
fn native_put_back_outcome_requires_the_exact_receipt_and_digest() {
    use sha2::{Digest, Sha256};
    let Some(mut library) = Library::new() else { return };
    fs::create_dir(library.test.root.join("return-checkout")).unwrap();
    let checkout = library.artifact_checkout("return-checkout");
    let path = checkout.to_str().unwrap();
    let directory = url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>();
    let digest = |text: &str| Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let fixture = recording::<String>(LIBRARY, "save_project_artifacts/go_receipt_put_back_preview/receipt.json");
    let mut record: Value = serde_json::from_str(&fixture[0]).unwrap();
    let receipt = record["Receipt"].as_str().unwrap().to_owned();
    let operation = "0000000000000000000000000000001e";
    let review = digest("fixture Put back review");
    record["Directory"]["Root"] = json!(path);
    record["Directory"]["Checkout"] = json!(path);
    record["Directory"]["Identity"] = json!(digest(&format!("{path}\0{}", library.test.identity(&checkout))));
    record["Directory"]["Folded"] = json!(false);
    record["Operation"] = json!(operation);
    record["ClosingReceipt"] = json!(receipt);
    record["Returning"] = json!(true);
    record["Request"] = json!(digest("fixture Put back request"));
    record["Head"] = json!("");
    record["Modes"] = json!([]);
    record["IndexAfter"] = json!("");
    record["Before"] = json!([{"bytes":null,"mode":0},{"bytes":null,"mode":0}]);
    record["Review"] = json!(review);
    let journal = library.test.replay.home.join("registry/transactions/artifacts").join(digest(path));
    let receipt_path = journal.join(format!("{operation}.json"));
    let (_server, address) = library.server();
    let request = |receipt: &str, review: &str| {
        let url = format!("/api/projects/artifacts/put-back?directory={directory}&receipt={receipt}&operation_id={operation}&preview_digest={review}");
        peer_http("GET", &url, json!({"Cookie":"agentpack_session=owner","Origin":"$ORIGIN"}), "").request(address)
    };
    let restored = || {
        let reply = request(&receipt, &review);
        assert_eq!(reply.status, 200);
        serde_json::from_slice::<Value>(&reply.body).unwrap()["restored"].as_bool().unwrap()
    };
    assert!(!restored());
    fs::create_dir_all(&journal).unwrap();
    record["Phase"] = json!("prepared");
    fs::write(&receipt_path, record.to_string()).unwrap();
    assert!(!restored());
    record["Phase"] = json!("done");
    fs::write(&receipt_path, record.to_string()).unwrap();
    assert!(restored());
    assert_eq!(request(&receipt, &digest("another preview")).status, 409);
    assert_eq!(request("ffffffffffffffffffffffffffffffff", &review).status, 409);
}

#[test]
fn local_items_follow_a_chat_from_its_worktree_to_the_main_checkout_only() {
    let Some(mut library) = Library::new() else { return };
    let root = library.test.root.clone();
    let [main, stranger] = ["main-checkout", "stranger-checkout"].map(|name| {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        library.git(&path, &["init", "-q"]);
        library.git(&path, &["commit", "-qm", "First", "--allow-empty"]);
        path
    });
    let worktree = root.join("chat-worktree");
    library.git(&main, &["worktree", "add", "-q", "--detach", worktree.to_str().unwrap()]);
    fs::create_dir(main.join("folder")).unwrap();
    library.test.seed(&worktree, "worktree-chat", "codex", library.test.last_used);
    let (_server, address) = library.server();
    let headers = || json!({"Cookie":"agentpack_session=owner","Origin":"$ORIGIN","Content-Type":"application/json"});
    let status = |directory: &std::path::Path| {
        let query = url::form_urlencoded::byte_serialize(directory.to_str().unwrap().as_bytes()).collect::<String>();
        let read = peer_http("GET", &format!("/api/projects/artifacts?directory={query}"), headers(), "").request(address).status;
        let input = json!({"directory":directory,"receipt":"0".repeat(32),"operation_id":"1".repeat(32),"preview_digest":""});
        let write = peer_http("POST", "/api/projects/artifacts/put-back", headers(), &input.to_string()).request(address).status;
        (read, write)
    };
    let (read, write) = status(&main);
    assert_eq!(read, 200);
    assert_ne!(write, 404, "the known checkout gets past the folder check");
    assert_eq!(status(&stranger), (404, 404));
    assert_eq!(status(&main.join("folder")), (404, 404), "only a checkout's own root");
}

const MOVE_SKILL: &str = ".agents/skills/build/SKILL.md";
const MOVE_AGENT: &str = ".agents/agents/team/check-fixture.md";
const MOVE_COMMAND: &str = ".agents/commands/team/review-fixture.md";
const MOVE_SCRIPT: &str = ".agents/skills/build/bin/run.sh";

struct ArtifactMove {
    library: Library,
    workspace: PathBuf,
    before: String,
    competing: String,
    legacy: String,
    index: String,
    steps: Vec<Step>,
}

impl ArtifactMove {
    fn new() -> Option<Self> {
        let mut library = Library::with_db(super::snapshot_gateway_db)?;
        all_harnesses(&library.test.replay.home)?;
        // Keep the Codex socket path short enough to stage on the checkout's filesystem.
        library.test.replay.env.iter_mut()
            .find(|(name, _)| *name == "AGENTPACK_STAGING_ROOT").unwrap().1 = library.test.root.clone();
        unpack(
            &library.test.root,
            &recording(LIBRARY, "artifact_move_apply/go/files.json"),
        );
        unpack(
            &library.test.replay.home,
            &recording(LIBRARY, "artifact_move_apply/cache.json"),
        );
        let workspace = library.artifact_checkout("move-go");
        sql(
            &mut library.test.db,
            "UPDATE sessions SET ended_at=1000000000 WHERE id='library-artifacts'",
        );
        for (dir, symbol) in [("provider", "$PROVIDER"), ("declared", "$DECLARED")] {
            unpack(&library.test.root, &recording(LIBRARY, &format!("artifact_move_apply/{dir}.json")));
            let path = library.test.root.join(dir);
            library.names.insert(symbol.to_owned(), path.to_str().unwrap().into());
        }
        library
            .names
            .insert("$CHECKOUT".into(), workspace.to_str().unwrap().into());
        let locks = recording::<String>(LIBRARY, "artifact_move_apply/go/locks.json");
        let before = library.expand(&locks[0], false);
        let competing = library.expand(&locks[1], false);
        let legacy = library.expand(&locks[2], false);
        fs::write(workspace.join("pack.lock"), &before).unwrap();
        library.git(&workspace, &["add", "."]);
        library.git(&workspace, &["commit", "-qm", "Track skill"]);
        fs::write(workspace.join("unrelated"), "staged").unwrap();
        library.git(&workspace, &["add", "unrelated"]);
        let index = library.git(&workspace, &["ls-files", "--stage", "-z"]);
        let steps = recording(LIBRARY, "artifact_move_apply.json");
        Some(Self {
            library,
            workspace,
            before,
            competing,
            legacy,
            index,
            steps,
        })
    }

    fn stage_go_extraction(&mut self) {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use sha2::{Digest, Sha256};
        let extracted = recording::<String>(LIBRARY, "artifact_move_apply/go/extracted.json");
        let directory = &self.workspace;
        let lib = &mut self.library;
        lib.git(
            directory,
            &[
                "rm",
                "-r",
                "--",
                ".agents/skills/build",
                MOVE_AGENT,
                MOVE_COMMAND,
            ],
        );
        fs::write(
            directory.join("agentpack.toml"),
            lib.expand(&extracted[0], false),
        )
        .unwrap();
        fs::write(
            directory.join("pack.lock"),
            lib.expand(&extracted[1], false),
        )
        .unwrap();
        let mut journal: Value = serde_json::from_str(&lib.expand(&extracted[2], false)).unwrap();
        let checkout = directory.to_str().unwrap();
        let hash = |data: &str| {
            Sha256::digest(data)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let identity = lib.test.identity(directory);
        journal["Directory"]["Identity"] = json!(hash(&format!("{checkout}\0{identity}")));
        for phase in ["Before", "After"] {
            for file in journal[phase].as_array_mut().unwrap() {
                if let Some(bytes) = file["bytes"].as_str() {
                    let original = String::from_utf8(STANDARD.decode(bytes).unwrap()).unwrap();
                    let old_url = original
                        .lines()
                        .find(|line| line.starts_with("url = 'file://"))
                        .and_then(|line| line.strip_prefix("url = '"))
                        .and_then(|line| line.strip_suffix('\''));
                    if let Some(old_url) = old_url {
                        let url = format!("file://{}", lib.names["$PROVIDER"]);
                        file["bytes"] = json!(STANDARD.encode(original.replace(old_url, &url)));
                    }
                }
            }
        }
        let path = lib
            .test
            .replay
            .home
            .join("registry/transactions/artifacts")
            .join(hash(checkout));
        fs::create_dir_all(&path).unwrap();
        let op = journal["Operation"].as_str().unwrap();
        fs::write(path.join(format!("{op}.json")), journal.to_string()).unwrap();
        for row in recording::<String>(LIBRARY, "artifact_move_apply/go/extracted-seed.json") {
            sql(&mut lib.test.db, &row);
        }
    }
}

#[test]
fn recorded_integration_library_competing_artifact_provider() {
    let Some(mut fixture) = ArtifactMove::new() else {
        return;
    };
    let (_server, address) = fixture.library.server();
    fixture.library.step(address, &fixture.steps[0]);
    fs::write(fixture.workspace.join("pack.lock"), &fixture.competing).unwrap();
    fixture.library.step(address, &fixture.steps[1]);
    fixture.library.step(address, &fixture.steps[2]);
    fs::write(fixture.workspace.join("pack.lock"), &fixture.legacy).unwrap();
    fixture.library.step(address, &fixture.steps[3]);
    fixture.library.step(address, &fixture.steps[4]);
    assert!(fixture.workspace.join(MOVE_SKILL).is_file());
    fixture.library.check_budget();
}

#[test]
fn recorded_integration_library_extract_artifact() {
    let Some(mut fixture) = ArtifactMove::new() else {
        return;
    };
    let (_server, address) = fixture.library.server();
    let library = &mut fixture.library;
    library.step(address, &fixture.steps[5]);
    let extracted = library.artifact_apply(address, &fixture.steps[6]);
    assert_eq!(library.step(address, &fixture.steps[7]), extracted);
    for path in [MOVE_AGENT, MOVE_COMMAND, MOVE_SKILL, MOVE_SCRIPT] {
        assert!(
            !fixture.workspace.join(path).exists(),
            "extraction retained {path}"
        );
    }
    assert_eq!(
        library.git(&fixture.workspace, &["diff", "--cached", "--name-status"]),
        format!(
            "D\t{MOVE_AGENT}\nD\t{MOVE_COMMAND}\nD\t{MOVE_SKILL}\nD\t{MOVE_SCRIPT}\nM\tunrelated\n"
        )
    );
    verify_artifact_stage(library, &fixture.workspace, "extracted");
    library.check_budget();
}

#[test]
fn recorded_integration_library_put_back_refuses_unverified_provider() {
    let Some(mut fixture) = ArtifactMove::new() else { return };
    fixture.stage_go_extraction();
    let unverified = recording::<String>(LIBRARY, "artifact_move_apply/go/unverified-installed.json");
    fs::write(fixture.workspace.join("pack.lock"), fixture.library.expand(&unverified[0], false)).unwrap();
    let (_server, address) = fixture.library.server();
    fixture.library.step(address, &fixture.steps[8]);
    assert!(!fixture.workspace.join(MOVE_SKILL).exists());
    fixture.library.check_budget();
}

#[test]
fn recorded_integration_library_put_back_go_artifact() {
    use std::os::unix::fs::PermissionsExt;
    let Some(mut fixture) = ArtifactMove::new() else {
        return;
    };
    let checkout = fixture.workspace.clone();
    let contents = [
        MOVE_SKILL,
        MOVE_AGENT,
        MOVE_COMMAND,
        ".agents/codex/config.toml",
        ".agents/claude/settings.json",
    ]
    .map(|path| (path, fs::read(checkout.join(path)).unwrap()));
    fixture.stage_go_extraction();
    let (_server, address) = fixture.library.server();
    let library = &mut fixture.library;
    library.step(address, &fixture.steps[9]);
    let restored = library.artifact_apply(address, &fixture.steps[10]);
    assert_eq!(library.step(address, &fixture.steps[11]), restored);
    assert_eq!(
        library.git(&checkout, &["ls-files", "--stage", "-z"]),
        fixture.index
    );
    let packages = |text: &str| toml_edit::de::from_str::<Value>(text).unwrap()["packages"].clone();
    assert_eq!(
        packages(&fs::read_to_string(checkout.join("pack.lock")).unwrap()),
        packages(&fixture.before)
    );
    for (path, data) in contents {
        assert_eq!(fs::read(checkout.join(path)).unwrap(), data);
    }
    assert_eq!(
        fs::metadata(checkout.join(MOVE_SCRIPT))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    verify_artifact_stage(library, &checkout, "restored");
    library.check_budget();
}

fn verify_artifact_stage(library: &Library, checkout: &std::path::Path, state: &str) {
    use sha2::{Digest, Sha256};
    let key = Sha256::digest(checkout.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let modes = library
        .test
        .replay
        .root()
        .join("projects")
        .join(&key)
        .join("modes");
    let codex = library
        .test
        .replay
        .home
        .join("projects")
        .join(&key)
        .join("codex-generations");
    #[derive(Deserialize)]
    struct Entry {
        digest: String,
        #[serde(default)]
        project: bool,
    }
    let mut files = BTreeMap::new();
    for mode in ["default", "review", "minimal"] {
        let pointer = if mode == "default" {
            "default.current".to_owned()
        } else {
            let hash = Sha256::digest(mode.as_bytes());
            format!(
                "{mode}-{:02x}{:02x}{:02x}{:02x}.current",
                hash[0], hash[1], hash[2], hash[3]
            )
        };
        let generation = modes.join(fs::read_to_string(modes.join(&pointer)).unwrap().trim());
        let bundle = generation.join("plugins/agentpack-bundle");
        let codex_home =
            std::path::PathBuf::from(fs::read_to_string(codex.join(&pointer)).unwrap().trim());
        let native_config = fs::read_to_string(codex_home.join("config.toml")).unwrap();
        assert_eq!(
            native_config.contains("fixture-native-codex"),
            mode != "minimal",
            "{mode}"
        );
        assert_eq!(
            native_config.contains("/fixture/bin/checks"),
            mode != "review",
            "{mode}"
        );
        let authored = |path| fs::read_to_string(checkout.join(path)).unwrap();
        let hook = authored(".agents/hooks/hooks.json");
        let style = authored(".agents/claude/output-styles/concise.md");
        let settings = authored(".agents/claude/settings.json");
        for (path, content) in [
            (
                bundle.join("hooks/_packages/dot-agents-dot-agents/package/hooks/hooks.json"),
                hook.as_str(),
            ),
            (bundle.join("output-styles/concise.md"), style.as_str()),
            (bundle.join("settings.json"), settings.as_str()),
            (
                bundle.join("rules/dot-agents--team--style.mdc"),
                "---\ndescription: Fixture rule\nalwaysApply: false\n---\nUse the fixture.\n",
            ),
            (bundle.join("CLAUDE.md"), "# Claude fixture\n"),
            (codex_home.join("AGENTS.md"), "# Codex fixture\n"),
        ] {
            let data = fs::read_to_string(&path).unwrap_or_else(|error| {
                assert_eq!(
                    error.kind(),
                    std::io::ErrorKind::NotFound,
                    "{}",
                    path.display()
                );
                String::new()
            });
            assert_eq!(
                data == content,
                mode != "minimal",
                "{} {mode}",
                path.display()
            );
        }
        let mcp = fs::read_to_string(bundle.join(".mcp.json")).unwrap_or_default();
        for command in ["/fixture/bin/checks", "/fixture/bin/local-checks"] {
            assert_eq!(mcp.contains(command), mode != "review", "{mode} {command}");
        }
        let inventory: BTreeMap<String, BTreeMap<String, Entry>> =
            serde_json::from_slice(&fs::read(generation.join(".staged.json")).unwrap()).unwrap();
        assert_eq!(
            inventory["claude"].contains_key("skills/keep/SKILL.md"),
            mode != "review"
        );
        assert_eq!(
            inventory["claude"].contains_key("skills/companion/SKILL.md"),
            mode == "default"
        );
        for (target, entries) in inventory {
            for (file, info) in entries {
                if !["agents/", "commands/", "skills/"]
                    .iter()
                    .any(|prefix| file.starts_with(prefix))
                {
                    continue;
                }
                if file.contains("review-fixture")
                    || file.contains("check-fixture")
                    || file == "skills/build/SKILL.md"
                {
                    files.insert(
                        format!("{mode}/{target}/{file}"),
                        format!("{}/{}", info.digest, info.project),
                    );
                }
            }
        }
    }
    let expected = recording::<BTreeMap<String, String>>(
        LIBRARY,
        &format!("artifact_move_apply/go/stage-{state}.json"),
    );
    assert_eq!(files, expected[0]);
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CatalogExchange {
    host: String,
    path: String,
    status: u16,
    #[serde(default = "catalog_json")]
    content_type: String,
    body: String,
}

fn catalog_json() -> String {
    "application/json".into()
}

#[test]
fn recorded_integration_library_catalog() {
    use super::integration_update::{accept, header, provider, tunnel};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::{
        io::{BufReader, Write},
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    let Some(mut library) = Library::new() else {
        return;
    };
    let fixture = recording::<String>(
        LIBRARY,
        "save_project_artifacts/go_receipt_put_back_preview/receipt.json",
    );
    let receipt: Value = serde_json::from_str(&fixture[0]).unwrap();
    let offer = &receipt["Package"];
    for (symbol, key) in [("$PACK_008", "id"), ("$PACK_009", "revision")] {
        library
            .names
            .insert(symbol.to_owned(), offer[key].as_str().unwrap().to_owned());
    }
    let id = offer["id"].as_str().unwrap();
    let commit = offer["commit"].as_str().unwrap();
    for statement in recording::<String>(LIBRARY, "save_project_artifacts/saved-seed.json") {
        if statement.contains(id) || statement.contains(commit) {
            sql(&mut library.test.db, &statement);
        }
    }
    let home = &library.test.replay.home;
    fs::create_dir_all(home.join("cache")).unwrap();
    let db_path = home.join("cache/index.db");
    fs::File::create(&db_path).unwrap();
    let db_library = super::pin_home(home, "db").unwrap();
    let mut index = super::open_db(&db_library, &db_path);
    let catalog = &recording::<String>(LIBRARY, "catalog-input.json")[0];
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = json!({"content":STANDARD.encode(catalog),"checked_at_unix":now});
    sql(
        &mut index,
        &format!(
            "CREATE TABLE github_metadata(bucket BLOB NOT NULL,key BLOB NOT NULL,body BLOB NOT NULL,PRIMARY KEY(bucket,key)); INSERT INTO github_metadata VALUES (CAST('github_file_cache' AS BLOB),CAST('anthropics'||char(0)||'claude-plugins-official'||char(0)||'.claude-plugin/marketplace.json' AS BLOB),CAST('{body}' AS BLOB));"
        ),
    );
    let exchanges = recording::<CatalogExchange>(LIBRARY, "catalog-upstream.json");
    let (tls, proxy, mut gateway) = provider(&library.test.replay);
    git_env(&mut gateway, &library.test.bin);
    gateway.arg("serve-browser");
    let (_server, address) = serve(gateway);
    let fixture_server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut observed = Vec::new();
        for _ in 0..6 {
            let socket = accept(&proxy, deadline);
            let (authority, _, mut stream) = tunnel(
                socket,
                &tls,
                &[
                    "registry.modelcontextprotocol.io:443",
                    "api.github.com:443",
                    "github.com:443",
                ],
            );
            let (line, fields) = header(&mut BufReader::new(&mut stream));
            assert!(line.starts_with("GET "));
            assert!(!fields.to_ascii_lowercase().contains("authorization:"));
            let path = line.split_ascii_whitespace().nth(1).unwrap();
            let exchange = exchanges
                .iter()
                .find(|exchange| {
                    exchange.path == path
                        && authority.strip_suffix(":443") == Some(exchange.host.as_str())
                })
                .unwrap_or_else(|| panic!("unexpected catalog request {authority}{path}"));
            observed.push(path.to_owned());
            let status = match exchange.status {
                200 => "200 OK",
                404 => "404 Not Found",
                503 => "503 Service Unavailable",
                other => panic!("unexpected recorded HTTP status {other}"),
            };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", exchange.content_type, exchange.body.len(), exchange.body).unwrap();
            stream.conn.send_close_notify();
            stream.flush().unwrap();
        }
        observed
    });
    library.phase(address, "catalog");
    let observed = fixture_server.join().unwrap();
    assert!(
        observed
            .iter()
            .any(|path| path.starts_with("/fixtures/fallback.git/info/refs?"))
    );
    assert_eq!(
        observed
            .iter()
            .filter(|path| path.contains("search=fixture"))
            .count(),
        1
    );
    assert_eq!(
        observed
            .iter()
            .filter(|path| path.contains("search=offline"))
            .count(),
        1
    );
    library.check_budget();
}
