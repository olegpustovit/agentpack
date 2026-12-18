use super::super::{Deserialize, Duration, fs, recording};
use super::integration_projects::{AppStop, Projects, all_harnesses};
use super::moves::{git, git_env};
use super::{db_value, gateway_db, open_db, peer_http, pin_home, serve, snapshot_gateway_db, sql};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader},
    net::SocketAddr,
    path::{Path, PathBuf},
};

const BINDING: &str = "TestRustEnvironmentBindingGoParity";
const BOOTSTRAP: &str = "TestRustLibraryBootstrapGoParity";
const RESTORE: &str = "TestRustLibraryRestoreGoParity";
const APPS: &str = "TestRustProjectAppWorkersGoParity";
const CONTENTS: &str = "TestRustProjectContentsGoParity";

#[derive(Deserialize)]
struct Step {
    method: String,
    path: String,
    #[serde(default)]
    input: String,
    status: u16,
    body: Value,
    #[serde(default)]
    fields: Vec<String>,
    #[serde(default)]
    binds: BTreeMap<String, String>,
}

struct Cutover {
    project: Projects,
    checkout: PathBuf,
    name: &'static str,
    symbols: BTreeMap<String, String>,
    steps: Vec<Step>,
}

impl Cutover {
    fn new(name: &'static str, directory: &str) -> Option<Self> {
        let project = Projects::setup(
            false,
            if name == BINDING { snapshot_gateway_db } else { gateway_db },
        )?;
        let checkout = project.root.join(directory);
        fs::create_dir(&checkout).unwrap();
        let symbols = BTreeMap::from([("$ROOT".into(), project.root.to_str().unwrap().into())]);
        Some(Self {
            project,
            checkout,
            name,
            symbols,
            steps: recording(name, "http.json"),
        })
    }

    fn seed_session(&mut self) {
        self.project.seed(
            &self.checkout,
            "session-project-fixture",
            "codex",
            self.project.last_used,
        );
    }

    fn index(&self, schema: &str) {
        let home = &self.project.replay.home;
        fs::create_dir_all(home.join("cache")).unwrap();
        let path = home.join("cache/index.db");
        fs::File::create(&path).unwrap();
        let library = pin_home(home, "db").unwrap();
        let mut index = open_db(&library, &path);
        sql(&mut index, schema);
        for statement in recording::<String>(self.name, "index.json") {
            sql(&mut index, &statement);
        }
    }

    fn server(&self) -> (super::super::http::Server, SocketAddr) {
        let mut command = self.project.replay.command();
        git_env(&mut command, &self.project.bin);
        command
            .env("TS_SOCKET", self.project.root.join("offline.sock"))
            .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        serve(command)
    }

    fn path(&self, text: &str) -> String {
        text.replace(
            "$ROOT",
            &url::form_urlencoded::byte_serialize(self.symbols["$ROOT"].as_bytes())
                .collect::<String>(),
        )
    }

    fn substitute(&self, text: &str) -> String {
        self.symbols
            .iter()
            .fold(text.to_owned(), |text, (symbol, value)| {
                text.replace(symbol, value)
            })
    }

    fn call(&mut self, address: SocketAddr, i: usize) -> Value {
        let step = &self.steps[i];
        let path = self.substitute(&self.path(&step.path));
        let input = self.substitute(&step.input);
        let reply = peer_http(&step.method, &path, json!({"Cookie": "agentpack_session=owner", "Origin": "$ORIGIN", "Content-Type": "application/json"}), &input).request(address);
        assert_eq!(
            reply.status,
            step.status,
            "{} {path}: {}",
            step.method,
            String::from_utf8_lossy(&reply.body)
        );
        let body: Value = if reply.header("Content-Type").contains("application/json") {
            serde_json::from_slice(&reply.body)
                .unwrap_or_else(|error| panic!("{} {path}: {error}", step.method))
        } else {
            Value::Null
        };
        if self.name == APPS {
            assert!(body.is_object(), "{} {path}: {body}", step.method);
        }
        for (field, symbol) in &step.binds {
            let value = select(&body, field)
                .as_str()
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| panic!("{path}: missing binding {field} in {body}"));
            if symbol == "$HOSTNAME" {
                assert_eq!(value, hostname::get().unwrap().to_str().unwrap());
            }
            assert_eq!(
                self.symbols
                    .entry(symbol.clone())
                    .or_insert_with(|| value.to_owned()),
                value
            );
        }
        if !step.fields.is_empty() {
            let actual: BTreeMap<_, _> = step
                .fields
                .iter()
                .map(|field| (field, select(&body, field)))
                .collect();
            let expected: Value =
                serde_json::from_str(&self.substitute(&step.body.to_string())).unwrap();
            assert_eq!(json!(actual), expected, "{} {path}", step.method);
        }
        body
    }

    fn check_budget(&self) {
        self.project.replay.check_budget(self.name);
    }
}

fn select<'a>(body: &'a Value, field: &str) -> &'a Value {
    if field.is_empty() {
        return body;
    }
    field
        .split('.')
        .fold(body, |value, key| match key.parse::<usize>() {
            Ok(i) => &value[i],
            Err(_) => &value[key],
        })
}

fn files(name: &str, file: &str) -> BTreeMap<String, String> {
    recording(name, file).pop().unwrap()
}

fn write_files(directory: &Path, entries: BTreeMap<String, String>) {
    for (name, data) in entries {
        fs::write(directory.join(name), data).unwrap();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn recorded_integration_environment_binding() {
    let Some(mut fixture) = Cutover::new(BINDING, "bound-checkout") else {
        return;
    };
    let definition = fixture
        .project
        .replay
        .root()
        .join("HOME/Library/Mobile Documents/definition");
    fs::create_dir_all(&definition).unwrap();
    let state = fixture
        .project
        .replay
        .home
        .join("projects")
        .join(super::integration_projects::project_hash(&fixture.checkout));
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("environment.toml"),
        format!(
            "environment = 'protected'\ndefinition_root = '{}'\nworkspace_root = '{}'\n",
            definition.display(),
            fixture.checkout.display(),
        ),
    )
    .unwrap();
    fixture.seed_session();
    let mut command = fixture.project.replay.command();
    git_env(&mut command, &fixture.project.bin);
    command.arg("serve-browser");
    let (server, address) = serve(command);
    let body = fixture.call(address, 0);
    assert_eq!(body.as_array().unwrap().len(), 1);
    drop(server);
    fixture.check_budget();
}

#[test]
fn recorded_integration_library_bootstrap() {
    let Some(mut fixture) = Cutover::new(BOOTSTRAP, "recent-library-project") else {
        return;
    };
    write_files(&fixture.checkout, files(BOOTSTRAP, "files.json"));
    fixture.seed_session();
    fixture.index("CREATE TABLE cache_entries(cache_key TEXT PRIMARY KEY,body BLOB NOT NULL)");
    let intact = fixture.project.replay.home.join("cache/intact-skill");
    fs::create_dir(&intact).unwrap();
    fs::write(
        intact.join("SKILL.md"),
        &recording::<String>(BOOTSTRAP, "skill.json")[0],
    )
    .unwrap();
    let (_server, address) = fixture.server();
    for i in 0..fixture.steps.len() {
        let actual = fixture.call(address, i);
        assert_eq!(actual.as_array().unwrap().len(), 1);
        if actual[0]["revisions"].is_array() {
            assert_eq!(actual[0]["revisions"].as_array().unwrap().len(), 1);
        }
        assert_eq!(fixture.call(address, i).as_array().unwrap().len(), 1);
    }
    fixture.check_budget();
}

#[test]
fn recorded_integration_library_restore_with_settings_capture() {
    let Some(mut fixture) = Cutover::new(RESTORE, "restore-library") else {
        return;
    };
    if all_harnesses(&fixture.project.replay.home).is_none() {
        return;
    }
    let inputs = files(RESTORE, "inputs.json");
    let manifest = fixture.checkout.join("agentpack.toml");
    fs::write(&manifest, &inputs["manifest"]).unwrap();
    fs::write(fixture.checkout.join("pack.lock"), &inputs["lock"]).unwrap();
    let rules = fixture.checkout.join(".agents/rules");
    fs::create_dir_all(&rules).unwrap();
    fs::write(rules.join("fixture.mdc"), &inputs["rule"]).unwrap();
    fixture.seed_session();
    let (_server, address) = fixture.server();
    fixture.call(address, 0);
    fs::write(&manifest, &inputs["edited"]).unwrap();
    fixture.call(address, 1);
    fixture.call(address, 2);
    assert_eq!(fs::read_to_string(&manifest).unwrap(), inputs["edited"]);
    fixture.call(address, 3);
    let digest = Sha256::digest(fixture.checkout.as_os_str().as_encoded_bytes());
    let key = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let modes = fixture
        .project
        .replay
        .root()
        .join("AGENTPACK_STAGING_ROOT/projects")
        .join(key)
        .join("modes");
    let generation = modes.join(
        fs::read_to_string(modes.join(&inputs["pointer"]))
            .unwrap()
            .trim(),
    );
    assert!(generation.join(".staged.json").is_file());
    let guidance =
        fs::read_to_string(generation.join("plugins/agentpack-bundle/_agentpack/guidance.md"))
            .unwrap();
    assert!(guidance.contains(&inputs["guidance"]), "{guidance}");
    assert!(fs::read_to_string(manifest).unwrap().contains("restored"));
    fixture.call(address, 4);
    let captured = fixture.call(address, 5);
    assert!(
        captured["revisions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|revision| revision["manifest"].as_str().unwrap().contains("demo"))
    );
    fixture.check_budget();
}

#[test]
fn recorded_integration_project_contents_and_cached_origin() {
    let Some(mut fixture) = Cutover::new(CONTENTS, "contents") else {
        return;
    };
    write_files(&fixture.checkout, files(CONTENTS, "files.json"));
    fixture.seed_session();
    sql(
        &mut fixture.project.db,
        "UPDATE sessions SET project_key='github.com/prior-owner/prior-repo',project_origin='github.com/prior-owner/prior-repo' WHERE id='session-project-fixture'",
    );
    fixture.index(
        "CREATE TABLE github_metadata(bucket BLOB,key BLOB,body BLOB,PRIMARY KEY(bucket,key))",
    );
    let (_server, address) = fixture.server();
    let body = fixture.call(address, 0);
    assert_eq!(
        db_value(
            &mut fixture.project.db,
            "SELECT json_array(project_key,project_origin) FROM sessions WHERE id='session-project-fixture'"
        ),
        json!(recording::<String>(CONTENTS, "reconciled.json"))
    );
    assert_eq!(body[0]["modes"].as_array().unwrap().len(), 2);
    assert_eq!(body[0]["mcp"].as_array().unwrap().len(), 3);
    let encoded = body.to_string();
    for secret in ["hidden-fixture", "tool-fixture"] {
        assert!(!encoded.contains(secret), "project summary leaked {secret}");
    }
    fixture.check_budget();
}

#[test]
fn recorded_integration_project_contents_linked_worktree() {
    let Some(mut fixture) = Cutover::new(CONTENTS, "contents") else {
        return;
    };
    write_files(&fixture.checkout, files(CONTENTS, "files.json"));
    let git = |args: &[&str]| {
        git(
            &fixture.project.replay,
            &fixture.project.bin,
            &fixture.checkout,
            args,
        )
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/prior-owner/prior-repo.git",
    ]);
    git(&["add", "--", "agentpack.toml", "pack.lock"]);
    git(&["commit", "-qm", "fixture"]);
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "fixture-branch",
        fixture
            .project
            .root
            .join("linked-contents")
            .to_str()
            .unwrap(),
    ]);
    fixture.seed_session();
    let (_server, address) = fixture.server();
    for i in 1..fixture.steps.len() {
        fixture.call(address, i);
    }
    fixture.check_budget();
}

#[test]
fn recorded_integration_project_app_offline_and_lost_workers() {
    let Some(mut fixture) = Cutover::new(APPS, "apps-checkout") else {
        return;
    };
    let inputs = files(APPS, "go/files.json");
    fs::write(fixture.checkout.join("agentpack.toml"), &inputs["manifest"]).unwrap();
    let run = fixture
        .project
        .replay
        .home
        .join("network/apps")
        .join(&inputs["local_run"]);
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("tail.json"), &inputs["tail"]).unwrap();
    fs::write(run.join("ports.json"), &inputs["ports"]).unwrap();
    sql(
        &mut fixture.project.db,
        "INSERT INTO registry_peers(node_id,mesh) VALUES('offline-app-fixture',1)",
    );
    for statement in recording::<String>(APPS, "go/app-seed.json") {
        let statement = fixture.substitute(&statement);
        sql(&mut fixture.project.db, &statement);
    }
    let (_server, address) = fixture.server();
    for i in 0..3 {
        fixture.call(address, i);
    }
    fixture.check_budget();
}

#[test]
fn recorded_integration_project_app_start_stream_stop() {
    let Some(mut fixture) = Cutover::new(APPS, "apps-checkout") else {
        return;
    };
    let inputs = files(APPS, "go/files.json");
    fs::write(fixture.checkout.join("agentpack.toml"), &inputs["manifest"]).unwrap();
    std::os::unix::fs::symlink("/bin/cat", fixture.project.bin.join("cat")).unwrap();
    let (_server, address) = fixture.server();
    let mut cleanup = AppStop {
        address,
        stop: "/api/projects/apps/demo/stop".into(),
        input: json!({"directory": fixture.checkout}).to_string(),
        armed: true,
    };
    for i in 3..9 {
        fixture.call(address, i);
    }
    let stream = files(APPS, "go/stream.json");
    let client = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(1)))
            .build(),
    );
    let path =
        fixture.path("/api/projects/apps/demo/logs?directory=$ROOT%2Fapps-checkout&follow=1");
    let response = client
        .get(format!("http://{address}{path}"))
        .header("Cookie", "agentpack_session=owner")
        .call()
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["Content-Type"], stream["content_type"]);
    assert_eq!(response.headers()["Cache-Control"], stream["cache_control"]);
    let mut lines = BufReader::new(response.into_body().into_reader()).lines();
    assert!(lines.any(|line| line.unwrap().contains(&stream["line_contains"])));
    drop(lines);
    fixture.call(address, 9);
    cleanup.armed = false;
    fixture.call(address, 10);
    fixture.check_budget();
}
