use super::super::{Deserialize, Duration, Instant, Replay, fs, libraries, recording};
use super::integration_service::node;
use super::integration_staging::unpack;
use super::mesh::FakeServer;
use super::moves::{git, git_bin, git_env};
use super::{db_value, gateway_db, peer_http, pin_home, serve, sql};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::SocketAddr,
    os::unix::fs::DirBuilderExt,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
};

const READS: &str = "TestRustProjectsGoParity";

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
    conditional: bool,
    #[serde(default)]
    etag: bool,
    #[serde(default)]
    binds: BTreeMap<String, String>,
}

pub(super) struct Projects {
    pub(super) replay: Replay,
    pub(super) root: PathBuf,
    pub(super) bin: PathBuf,
    checkout: PathBuf,
    clone: PathBuf,
    pub(super) db: libraries::Handle,
    pub(super) last_used: i64,
    names: BTreeMap<String, String>,
}

impl Projects {
    fn new() -> Option<Self> {
        Self::setup(true, gateway_db)
    }

    pub(super) fn setup(
        repository: bool,
        create_db: fn(&Replay, &Path) -> libraries::Handle,
    ) -> Option<Self> {
        let mut replay = Replay::new();
        let root = replay.root().canonicalize().unwrap();
        replay.home = root.join("projects");
        let db_path = pin_home(&replay.home, "db")?;
        pin_home(&replay.home, "pm")?;
        let mut db = create_db(&replay, &db_path);
        sql(
            &mut db,
            "UPDATE local_node SET node_id='projects-node',account_email='owner@example.com' WHERE id=1; INSERT INTO mesh_settings(key,value) VALUES ('main_node','projects-node');",
        );
        for account in ["owner", "member"] {
            let hash: String = Sha256::digest(account.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            sql(
                &mut db,
                &format!(
                    "INSERT INTO users(email,role,incarnation) VALUES ('{account}@example.com','{account}','{account}-fixture'); INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES (x'{hash}','{account}@example.com',1,9000000000000);"
                ),
            );
        }
        sql(
            &mut db,
            r#"INSERT INTO omp_settings(key,value) VALUES ('modelRoles.default','"fixture/initial"')"#,
        );
        let bin = git_bin(&replay);
        let checkout = root.join("checkout");
        fs::create_dir(&checkout).unwrap();
        if repository {
            let content = &recording::<String>(READS, "tracked-input.json")[0];
            for name in ["a.txt", "b & c.txt", "ignored.txt"] {
                fs::write(checkout.join(name), content).unwrap();
            }
            git(&replay, &bin, &checkout, &["init", "-q", "-b", "master"]);
            git(
                &replay,
                &bin,
                &checkout,
                &["add", "--", "a.txt", "b & c.txt"],
            );
            git(
                &replay,
                &bin,
                &checkout,
                &[
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/Test/Fixture.git",
                ],
            );
        }
        let raw_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let last_used = i64::try_from(raw_time).unwrap();
        let clone = root.join("clone");
        let mut fixture = Self {
            replay,
            root,
            bin,
            checkout: checkout.clone(),
            clone,
            db,
            last_used,
            names: BTreeMap::new(),
        };
        if repository {
            fixture.seed(&checkout, "session-project-fixture", "codex", last_used);
        }
        Some(fixture)
    }

    pub(super) fn seed(&mut self, directory: &Path, id: &str, harness: &str, last_used: i64) {
        let inode = self.identity(directory);
        sql(
            &mut self.db,
            &format!(
                "INSERT INTO sessions(id,directory,folder_id,harness,mode,transport,node_id,last_used,started_at) VALUES ('{id}','{}','{inode}','{harness}','default','acp','projects-node',{last_used},{last_used})",
                directory.display()
            ),
        );
    }

    pub(super) fn identity(&self, directory: &Path) -> String {
        format!("{:x}", fs::metadata(directory).unwrap().ino())
    }

    fn expand(&self, text: &str, form: bool) -> String {
        let substitute = |path: &Path| {
            let path = path.to_str().unwrap();
            if form {
                url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>()
            } else {
                path.to_owned()
            }
        };
        let mut value = text
            .replace("$PROJECT_INODE", &self.identity(&self.checkout))
            .replace("$ROOT/go", &substitute(&self.replay.home));
        if self.clone.exists() {
            value = value.replace("$CLONE_INODE", &self.identity(&self.clone));
        }
        for (symbol, actual) in &self.names {
            value = value.replace(
                symbol,
                &if form {
                    url::form_urlencoded::byte_serialize(actual.as_bytes()).collect::<String>()
                } else {
                    actual.clone()
                },
            );
        }
        value
            .replace("$PROJECT", &substitute(&self.checkout))
            .replace("$CLONE", &substitute(&self.clone))
            .replace("$ROOT", &substitute(&self.root))
    }

    fn command(&self) -> Command {
        let mut command = self.replay.command();
        git_env(&mut command, &self.bin);
        command.env("TS_SOCKET", self.root.join("no-tailscale"));
        let omp = self.root.join("omp-fixture");
        fs::write(&omp, &recording::<String>(READS, "omp-adapter.json")[0]).unwrap();
        fs::set_permissions(&omp, fs::Permissions::from_mode(0o700)).unwrap();
        command.env("OMP_PATH", &omp);
        command
    }

    fn check(&mut self, phase: &str) {
        let mut command = self.command();
        if phase == "OMP_overlay" {
            command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        } else {
            command.arg("serve-browser");
        }
        let (_server, address) = serve(command);
        self.check_at(phase, address, None);
    }

    fn check_at(
        &mut self,
        phase: &str,
        address: SocketAddr,
        restart: Option<(SocketAddr, mpsc::Receiver<()>)>,
    ) {
        let overlay = self.replay.home.join("omp/settings.yml");
        if phase == "OMP_overlay" {
            assert_eq!(
                {
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(750);
                    loop {
                        if let Ok(bytes) = fs::read(&overlay) {
                            break serde_json::from_slice::<Value>(&bytes).unwrap();
                        }
                        assert!(
                            std::time::Instant::now() < deadline,
                            "OMP overlay was not published"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                },
                recording::<Value>(READS, "OMP_overlay/overlay-initial.json")[0]
            );
        }
        let mut etag = String::new();
        let source = if matches!(phase, "checkout_refusals" | "checkout_force") {
            "checkout_removal"
        } else {
            phase
        };
        let observations = recording::<Step>(READS, &format!("{source}.json"));
        let selected = match phase {
            "checkout_refusals" => &observations[..2],
            "checkout_force" => &observations[2..],
            _ => &observations,
        };
        for (index, step) in selected.iter().enumerate() {
            if phase == "project_packages" && index == 2 {
                fs::write(
                    self.checkout.join("pack.lock"),
                    &recording::<String>(READS, "project_packages/lock.json")[0],
                )
                .unwrap();
            }
            if (phase == "checkout_refusals" && index == 1) || phase == "checkout_force" {
                let directory = PathBuf::from(&self.names["$DETACHED"]);
                self.seed(&directory, "session-open-checkout", "codex", self.last_used);
                sql(
                    &mut self.db,
                    "UPDATE sessions SET ended_at=1000000000 WHERE id='session-open-checkout'",
                );
            }
            if phase == "package_edits" && index == 2 {
                if let Some((worker, _)) = &restart {
                    let endpoint = self
                        .replay
                        .home
                        .join("network/sessions/session-package-edits-fixture/worker.json");
                    private_write(&endpoint,&json!({"id":"session-package-edits-fixture","address":worker,"secret":"a".repeat(64)}).to_string());
                }
            }
            if phase == "mcp_login_bindings" && index == 4 {
                let root = Path::new(&self.names["$PACKAGES"]);
                unpack(
                    root,
                    &recording(READS, "package_edits/go/mcp_login_bindings/plugin.json"),
                );
                let path = root.join("binding-plugin/.mcp.json");
                fs::write(
                    &path,
                    self.expand(&fs::read_to_string(&path).unwrap(), false),
                )
                .unwrap();
            }
            let mut headers =
                json!({"Cookie":format!("agentpack_session={}",step.account),"Origin":"$ORIGIN"});
            if step.conditional {
                headers["If-None-Match"] = etag.clone().into();
            }
            let input = self.expand(&step.input, false);
            let path = self.expand(&step.path, true);
            let response = peer_http(&step.method, &path, headers, &input).request(address);
            // The Go recordings predate the one-use Undo receipt on successful removals.
            let removed = step.status == 204 && (step.method == "DELETE" && path == "/api/packages"
                || path == "/api/projects/settings" && input.contains("remove_mcp"));
            assert_eq!(
                response.status, if removed { 200 } else { step.status },
                "{phase} {} {path}",
                step.method
            );
            if step.etag {
                etag = response.header("ETag").to_owned();
                assert!(!etag.is_empty(), "{path}");
            }
            let mut actual = serde_json::from_slice::<Value>(&response.body)
                .unwrap_or_else(|_| json!(String::from_utf8_lossy(&response.body)));
            for (field, symbol) in &step.binds {
                let value = field
                    .split('.')
                    .fold(
                        &actual,
                        |value, part| if part == "0" { &value[0] } else { &value[part] },
                    )
                    .as_str()
                    .unwrap();
                assert!(value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()));
                self.names.insert(symbol.clone(), value.to_owned());
            }
            let mut expected =
                serde_json::from_str::<Value>(&self.expand(&step.body.to_string(), false)).unwrap();
            if removed {
                let id = actual["undo"].as_str().unwrap();
                assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
                expected = json!({"undo":id});
            }
            normalize(&mut actual);
            normalize(&mut expected);
            assert_eq!(actual, expected, "{phase} {} {path}", step.method);
            if phase == "package_edits" {
                if let Some(expected) = match index {
                    1 => Some(&["first"][..]),
                    2 => Some(&["first", "second"][..]),
                    4 => Some(&["second"][..]),
                    _ => None,
                } {
                    self.pins(expected);
                }
                if index == 2 {
                    if let Some((_, receiver)) = &restart {
                        // The reload stages in the background after the answer, so a busy machine is late.
                        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
                    }
                    let _ = fs::remove_file(
                        self.replay
                            .home
                            .join("network/sessions/session-package-edits-fixture/worker.json"),
                    );
                }
            }
            if phase == "mcp_settings" && index >= 1 {
                let work = Path::new(&self.names["$PACKAGES"]);
                let doc = |path| {
                    fs::read_to_string(work.join(path))
                        .unwrap()
                        .parse::<toml_edit::DocumentMut>()
                        .unwrap()
                };
                let manifest = doc("agentpack.toml");
                let lock = doc("pack.lock");
                if index == 1 {
                    let config = &manifest["mcp"]["servers"]["reference"];
                    assert_eq!(config["command"].as_str(), Some("fixture-search"));
                    assert_eq!(
                        config["args"].as_array().unwrap().get(0).unwrap().as_str(),
                        Some("--stdio")
                    );
                    assert_eq!(config["cwd"].as_str(), Some("./config"));
                    assert!(manifest["mcp"]["servers"].get("docs").is_none());
                    assert_eq!(
                        manifest["mcp"]["enabled"]["reference"].as_bool(),
                        Some(false)
                    );
                    let servers = lock["mcp_servers"].as_array_of_tables().unwrap();
                    assert_eq!(servers.len(), 1);
                    let server = servers.iter().next().unwrap();
                    assert_eq!(server["name"].as_str(), Some("reference"));
                    assert_eq!(server["status"].as_str(), Some("unpinnable"));
                } else {
                    assert!(
                        manifest
                            .get("mcp")
                            .and_then(|item| item.get("servers"))
                            .and_then(|item| item.as_table_like())
                            .is_none_or(|table| table.is_empty())
                    );
                    assert!(lock.get("mcp_servers").is_none());
                }
            }
            if phase == "mcp_login_bindings" {
                let bindings = self.package_state();
                let direct = bindings.join("mcp-logins.json");
                if matches!(index, 3 | 5) {
                    assert_eq!(
                        serde_json::from_slice::<Value>(&fs::read(&direct).unwrap()).unwrap(),
                        json!({format!("{}/docs",self.names["$MCP_UPSTREAM"]):"fixture-owner-mcp"})
                    );
                }
                if index == 4 {
                    self.pins(&["binding-plugin", "second"]);
                }
                if index == 6 {
                    let want = recording::<Value>(
                        READS,
                        "package_edits/go/mcp_login_bindings/bindings.json",
                    );
                    assert_eq!(
                        serde_json::from_slice::<Value>(
                            &fs::read(bindings.join("mcp-plugin-logins.json")).unwrap()
                        )
                        .unwrap(),
                        serde_json::from_str::<Value>(&self.expand(&want[0].to_string(), false))
                            .unwrap()
                    );
                }
                if index == 7 {
                    assert!(!direct.exists());
                }
            }
            if phase == "pack_moves" && index == 1 {
                assert_eq!(
                    git(
                        &self.replay,
                        &self.bin,
                        &self.checkout,
                        &[
                            "diff",
                            "--cached",
                            "--name-status",
                            "--",
                            "agentpack.toml",
                            "pack.lock"
                        ]
                    ),
                    "D\tagentpack.toml\nD\tpack.lock\n"
                );
            }
            if phase == "OMP_overlay" && step.path == "/api/omp/settings" && index > 1 {
                assert_eq!(
                    serde_json::from_slice::<Value>(&fs::read(&overlay).unwrap()).unwrap(),
                    recording::<Value>(READS, "OMP_overlay/overlay-edited.json")[0]
                );
            }
        }
        if phase == "OMP_overlay" {
            assert!(!overlay.exists());
        }
    }
    fn packages(&mut self) -> PathBuf {
        unpack(
            &self.root,
            &recording(READS, "package_edits/go/project-files.json"),
        );
        let work = self.root.join("packages");
        self.seed(
            &work,
            "session-package-edits-fixture",
            "codex",
            self.last_used,
        );
        self.names
            .insert("$PACKAGES".into(), work.to_str().unwrap().into());
        work
    }

    fn package_state(&self) -> PathBuf {
        self.replay
            .home
            .join("projects")
            .join(project_hash(Path::new(&self.names["$PACKAGES"])))
    }

    fn pins(&self, expected: &[&str]) {
        let path = Path::new(&self.names["$PACKAGES"]).join("pack.lock");
        let doc = fs::read_to_string(path)
            .unwrap()
            .parse::<toml_edit::DocumentMut>()
            .unwrap();
        let mut actual = Vec::new();
        for package in doc["packages"].as_array_of_tables().unwrap() {
            assert_eq!(package["direct"].as_bool(), Some(true));
            assert!(
                package["content_hash"]
                    .as_str()
                    .unwrap()
                    .starts_with("sha256-tree-v2:")
            );
            actual.push(package["module"].as_str().unwrap());
        }
        assert_eq!(actual, expected);
    }
}

fn normalize(v: &mut Value) {
    match v {
        Value::Array(values) => values.iter_mut().for_each(normalize),
        Value::Object(object) => {
            object.remove("trace_id");
            for (key, value) in object.iter_mut() {
                if key == "preview_digest" {
                    let digest = value.as_str().unwrap();
                    assert!(
                        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                    );
                    *value = json!("DIGEST");
                } else if key == "last_used" {
                    chrono::DateTime::parse_from_rfc3339(value.as_str().unwrap()).unwrap();
                    *value = json!("TIME");
                } else {
                    normalize(value);
                }
            }
        }
        _ => {}
    }
}

fn ordinary(phase: &str) {
    let Some(mut test) = Projects::new() else {
        return;
    };
    test.check(phase);
    test.replay.check_budget(READS);
}

macro_rules! reads {
    ($($name:ident:$phase:literal),+ $(,)?) => { $(#[test] fn $name() { ordinary($phase); })+ };
}
reads!(
    recorded_integration_project_reads:"project_reads",recorded_integration_project_tracked_files:"tracked_files",
    recorded_integration_project_packages:"project_packages",recorded_integration_project_omp_overlay:"OMP_overlay",
    recorded_integration_project_app_configuration:"app_configuration",
);

#[test]
fn recorded_integration_project_repository_configuration() {
    let Some(mut test) = Projects::new() else {
        return;
    };
    let manifest = test.checkout.join("agentpack.toml");
    let want =
        &recording::<String>(READS, "repository_app_configuration/authored-manifest.json")[0];
    fs::write(&manifest, want).unwrap();
    test.check("repository_app_configuration");
    assert!(fs::read_to_string(manifest).unwrap().contains(want));
    test.replay.check_budget(READS);
}

#[test]
fn recorded_integration_project_checkout_groups() {
    let Some(mut test) = Projects::new() else {
        return;
    };
    let clone = test.clone.clone();
    fs::create_dir(&clone).unwrap();
    git(
        &test.replay,
        &test.bin,
        &clone,
        &["init", "-q", "-b", "master"],
    );
    git(
        &test.replay,
        &test.bin,
        &clone,
        &["remote", "add", "origin", "git@github.com:test/fixture.git"],
    );
    test.seed(
        &clone,
        "session-clone-fixture",
        "claude",
        test.last_used - 1_000_000_000,
    );
    let body = &recording::<String>(READS, "checkout_groups/manifest.json")[0];
    if !body.is_empty() {
        fs::write(test.checkout.join("agentpack.toml"), body).unwrap();
        test.check("checkout_groups");
    } else {
        let mut command = test.command();
        command.arg("serve-browser");
        let (_server, address) = serve(command);
        let input =
            json!({"directory":test.checkout,"entry":{"secret":true,"optional":true}}).to_string();
        let reply = app_call(address, "PUT", "/api/projects/app-env/OPTIONAL", &input);
        assert_eq!(reply.status, 200);
        test.check_at("checkout_groups", address, None);
    }
    test.replay.check_budget(READS);
}

#[test]
fn recorded_integration_project_checkout_refusals() {
    checkout_removal(false);
}

#[test]
fn recorded_integration_project_checkout_removal() {
    checkout_removal(true);
}

fn checkout_removal(force: bool) {
    let Some(mut test) = Projects::setup(false, gateway_db) else {
        return;
    };
    let main = test.root.join("removal-main");
    let linked = test.root.join("feature");
    let managed = test.replay.home.join("worktrees/fixture/keep");
    fs::create_dir(&main).unwrap();
    git(
        &test.replay,
        &test.bin,
        &main,
        &["init", "-q", "-b", "main"],
    );
    git(
        &test.replay,
        &test.bin,
        &main,
        &["commit", "--allow-empty", "-qm", "fixture"],
    );
    for (name, path, symbol) in [
        ("feature", &linked, "$DETACHED"),
        ("ap/keep", &managed, "$PARKED"),
    ] {
        if !force && name == "ap/keep" {
            continue;
        }
        git(
            &test.replay,
            &test.bin,
            &main,
            &["worktree", "add", "-qb", name, path.to_str().unwrap()],
        );
        fs::write(path.join("change.txt"), name).unwrap();
        test.names
            .insert(symbol.into(), path.to_str().unwrap().to_owned());
    }
    test.names
        .insert("$REMOVAL_REPO".into(), main.to_str().unwrap().to_owned());
    test.check(if force {
        "checkout_force"
    } else {
        "checkout_refusals"
    });
    if !force {
        assert!(linked.is_dir());
        test.replay.check_budget(READS);
        return;
    }
    assert!(!linked.exists() && !managed.exists());
    assert!(main.is_dir());
    assert_eq!(
        git(
            &test.replay,
            &test.bin,
            &main,
            &["show", "refs/agentpack/park/keep:change.txt"]
        ),
        "ap/keep"
    );
    assert_eq!(
        git(
            &test.replay,
            &test.bin,
            &main,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/ap/keep",
                "refs/heads/feature"
            ]
        ),
        "refs/heads/ap/keep\nrefs/heads/feature\n"
    );
    assert_eq!(
        db_value(
            &mut test.db,
            "SELECT json_group_array(substr(key,20)) FROM node_settings WHERE node_id='projects-node' AND key GLOB 'forgotten_checkout:*'"
        ),
        json!([main])
    );
    test.replay.check_budget(READS);
}

#[test]
fn recorded_integration_project_app_only_pack() {
    let Some(mut test) = Projects::setup(false, gateway_db) else {
        return;
    };
    let path = test.root.join("app-only");
    fs::create_dir(&path).unwrap();
    git(
        &test.replay,
        &test.bin,
        &path,
        &["init", "-q", "-b", "master"],
    );
    git(
        &test.replay,
        &test.bin,
        &path,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/Test/App-Only.git",
        ],
    );
    test.seed(&path, "session-app-only-fixture", "codex", test.last_used);
    test.names
        .insert("$APP_ONLY".into(), path.to_str().unwrap().to_owned());
    test.check("app_only_pack");
    let manifest = fs::read_to_string(path.join("agentpack.toml")).unwrap();
    let manifest: toml_edit::DocumentMut = manifest.parse().unwrap();
    assert_eq!(
        manifest["apps"]["serve"]["run"].as_str(),
        Some("printf app-only")
    );
    assert_eq!(
        git(
            &test.replay,
            &test.bin,
            &path,
            &["ls-files", "--", "agentpack.toml", "pack.lock"]
        ),
        "agentpack.toml\npack.lock\n"
    );
    test.replay.check_budget(READS);
}

fn pack_move_project() -> Option<Projects> {
    let test = Projects::new()?;
    fs::write(
        test.checkout.join("agentpack.toml"),
        "name = 'fixture'\nversion = '0.0.1'\n",
    )
    .unwrap();
    fs::write(
        test.checkout.join("pack.lock"),
        "lockfile_version = 2\n[meta]\nname = 'fixture'\nversion = '0.0.1'\n",
    )
    .unwrap();
    git(
        &test.replay,
        &test.bin,
        &test.checkout,
        &["add", "--", "agentpack.toml", "pack.lock"],
    );
    git(
        &test.replay,
        &test.bin,
        &test.checkout,
        &["commit", "-qm", "Author project pack"],
    );
    Some(test)
}

#[test]
fn recorded_integration_project_pack_moves() {
    let Some(mut test) = pack_move_project() else { return };
    test.check("pack_moves");
    assert!(test.checkout.join("agentpack.toml").is_file());
    assert!(test.checkout.join("pack.lock").is_file());
    test.replay.check_budget(READS);
}

#[test]
fn native_pack_move_receipt_confirms_the_exact_operation() {
    let Some(test) = pack_move_project() else { return };
    let step = &recording::<Step>(READS, "pack_moves.json")[1];
    let mut command = test.command();
    command.arg("serve-browser");
    let (_server, address) = serve(command);
    let headers = |id| json!({"Cookie":format!("agentpack_session={}", step.account), "Origin":"$ORIGIN", "Idempotency-Key":id});
    let id = "00000000000000000000000000000001";
    let completed = |id| {
        let reply = peer_http("GET", "/api/mutation-outcome?kind=pack", headers(id), "").request(address);
        assert_eq!(reply.status, 200);
        serde_json::from_slice::<Value>(&reply.body).unwrap()["completed"].as_bool().unwrap()
    };
    let fold = || peer_http("POST", &step.path, headers(id), &test.expand(&step.input, false)).request(address);
    assert!(!completed(id));
    let reply = fold();
    assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
    assert!(!test.checkout.join("agentpack.toml").exists());
    assert!(completed(id));
    assert!(!completed("00000000000000000000000000000002"));
    assert_eq!(fold().status, 409);
}

fn private_write(path: &Path, data: &str) {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path.parent().unwrap())
        .unwrap();
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

pub(super) fn project_hash(path: &Path) -> String {
    Sha256::digest(path.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn all_harnesses(home: &Path) -> Option<()> {
    for name in [
        "claude", "codex", "cursor", "opencode", "omp", "grok", "agy",
    ] {
        pin_home(home, &format!("harness_{name}"))?;
    }
    Some(())
}

#[test]
fn recorded_integration_project_package_edits() {
    use tiny_http::Response;
    let Some(mut test) = Projects::setup(false, gateway_db) else {
        return;
    };
    if all_harnesses(&test.replay.home).is_none() {
        return;
    }
    let work = test.packages();
    let staging = test.root.join("fixture-staging");
    fs::create_dir(&staging).unwrap();
    let stage = staging
        .join("projects")
        .join(project_hash(&work))
        .join("modes");
    let (notify, receive) = mpsc::channel();
    let (stuck, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let mut restarts = 0;
    let (worker, address) = FakeServer::tcp(move |request| {
        assert!(
            request
                .headers()
                .iter()
                .any(|header| header.field.equiv("Authorization")
                    && header.value.as_str() == format!("Bearer {}", "a".repeat(64)))
        );
        let body = match request.url() {
            "/state" => r#"{"running":true,"interactive":true}"#,
            "/restart?when=idle" => {
                restarts += 1;
                if restarts == 2 {
                    stuck.send(()).unwrap();
                    let _ = held.recv();
                }
                assert!(
                    request
                        .headers()
                        .iter()
                        .any(|header| header.field.equiv("Idempotency-Key")
                            && header.value.as_str().len() >= 16)
                );
                let generation = fs::read_to_string(stage.join("default.current")).unwrap();
                assert!(stage.join(generation.trim()).join(".staged.json").exists());
                let _ = notify.send(());
                r#"{"deferred":true}"#
            }
            path => panic!("unexpected worker route: {path}"),
        };
        request.respond(Response::from_string(body)).unwrap();
    });
    let mut command = test.command();
    command.env("AGENTPACK_STAGING_ROOT", &staging).args([
        "gateway",
        "serve",
        "--listen",
        "127.0.0.1:0",
    ]);
    let (_server, gateway) = serve(command);
    test.check_at("package_edits", gateway, Some((address, receive)));
    // A source without a package says so, instead of a bare failure.
    fs::create_dir(work.join("empty")).unwrap();
    let input = json!({"directory": work, "spec": "./empty", "restart": false}).to_string();
    let headers = json!({"Cookie": "agentpack_session=owner", "Origin": "$ORIGIN"});
    let refused = peer_http("POST", "/api/packages", headers, &input).request(gateway);
    let reason = String::from_utf8_lossy(&refused.body).into_owned();
    assert_eq!(refused.status, 400, "{reason}");
    assert!(reason.starts_with("There is no skill or plugin"), "{reason}");
    // A chat that does not come back holds up neither the answer nor the gateway.
    let endpoint = test.replay.home.join("network/sessions/session-package-edits-fixture/worker.json");
    private_write(&endpoint, &json!({"id": "session-package-edits-fixture", "address": address, "secret": "a".repeat(64)}).to_string());
    let input = json!({"directory": work, "servers": [{"name": "voices", "url": "https://fixture.invalid/mcp", "type": "http"}]}).to_string();
    let headers = json!({"Cookie": "agentpack_session=owner", "Origin": "$ORIGIN"});
    let installed = peer_http("PUT", "/api/projects/settings", headers, &input).request(gateway);
    assert_eq!(installed.status, 204, "{}", String::from_utf8_lossy(&installed.body));
    reached.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(peer_http("GET", "/healthz", json!({}), "").request(gateway).status, 200);
    drop(release);
    drop(worker);
    test.replay.check_budget(READS);
}

#[test]
fn project_removals_undo_in_either_order_and_restore_server_logins() {
    let Some(mut test) = Projects::setup(false, gateway_db) else { return };
    let work = test.packages();
    login_credentials(&mut test, "127.0.0.1:1".parse().unwrap());
    let mut command = test.command();
    command.arg("serve-browser");
    let (_server, address) = serve(command);
    let call = |method, path, mut input: Value, status| {
        input["directory"] = json!(work);
        let reply = app_call(address, method, path, &input.to_string());
        assert_eq!(reply.status, status, "{method} {path}: {}", String::from_utf8_lossy(&reply.body));
        serde_json::from_slice::<Value>(&reply.body).unwrap_or_default()
    };
    let files = || ["agentpack.toml", "pack.lock"].map(|name| fs::read(work.join(name)).unwrap());
    let remove = |name| call("DELETE", "/api/packages", json!({"module":name}), 200)["undo"].clone();
    let undo = |id: &Value, status| call("POST", "/api/packages/undo", json!({"undo":id}), status);
    call("PUT", "/api/projects/settings", json!({"add":["./first", "./second"]}), 204);
    assert_eq!(call("POST", "/api/packages/latest", json!({"refresh":false}), 200), json!({"packages":[]}));
    let path = work.join("agentpack.toml");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{text}\n[modes.review]\nbase = 'none' # keep this\nenable = ['package:first', 'package:second']\n")).unwrap();
    let original = files();
    call("PATCH", "/api/packages", json!({"modules":[{"module":"first","pin":"short"}]}), 400);
    undo(&json!("missing"),409);
    assert_eq!(files(), original);
    for reverse in [true, false] {
        let first = remove("FIRST");
        let second = remove("second");
        assert_ne!(first,second);
        let (a,b) = if reverse {(&second,&first)} else {(&first,&second)};
        assert_eq!(undo(a,200)["installed"],true);
        test.pins(&[if reverse {"second"} else {"first"}]);
        undo(b,200);
        test.pins(&["first","second"]);
        if reverse { assert_eq!(files(), original); }
        let now = files();
        assert_eq!(now[1], original[1]);
        let doc = fs::read_to_string(&path).unwrap().parse::<toml_edit::DocumentMut>().unwrap();
        assert_eq!(doc["modes"]["review"]["enable"].as_array().unwrap().len(),2);
        undo(a,409);
        assert_eq!(files(),now);
    }
    let id = remove("first");
    call("POST", "/api/packages", json!({"spec":"./first"}), 200);
    let now = files();
    undo(&id,409);
    assert_eq!(files(), now);

    let url = "http://127.0.0.1:1/docs";
    let binding = test.package_state().join("mcp-logins.json");
    call("PUT", "/api/projects/settings", json!({"servers":[{"name":"docs","url":url,"type":"http"},{"name":"other","url":url,"type":"http"},{"name":"cli","command":"fixture"}],"logins":{(url):"fixture-owner-mcp"}}),204);
    let manifest = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{manifest}\n[modes.tools]\ndisable = ['mcp:docs']\n")).unwrap();
    let bound = fs::read(&binding).unwrap();
    let drop_servers = |names: &[&str]| call("PUT", "/api/projects/settings", json!({"remove_mcp":names}),200)["undo"].clone();
    let shared = drop_servers(&["other"]);
    assert_eq!(fs::read(&binding).unwrap(),bound);
    let before = files();
    let both = drop_servers(&["docs","cli"]);
    assert!(!binding.exists());
    assert!(!fs::read_to_string(&path).unwrap().contains("mcp:docs"));
    undo(&both,200);
    assert_eq!(files(),before);
    assert_eq!(fs::read(&binding).unwrap(),bound);
    undo(&shared,200);
    let one = drop_servers(&["docs"]);
    let two = drop_servers(&["other"]);
    undo(&one,200);
    assert!(fs::read_to_string(&path).unwrap().contains("mcp:docs"));
    assert_eq!(fs::read(&binding).unwrap(),bound);
    undo(&two,200);
}

#[test]
fn recorded_integration_project_mcp_settings() {
    let Some(mut test) = Projects::setup(false, gateway_db) else {
        return;
    };
    let work = test.packages();
    let output = test
        .command()
        .args(["--quiet", "add", "./second"])
        .current_dir(work)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    test.check("mcp_settings");
    test.replay.check_budget(READS);
}

fn login_credentials(test: &mut Projects, upstream: SocketAddr) {
    test.names
        .insert("$MCP_UPSTREAM".into(), format!("http://{upstream}"));
    let seed = recording::<String>(
        READS,
        "package_edits/go/mcp_login_bindings/credentials-seed.json",
    );
    for row in seed {
        let row = test.expand(&row, false);
        sql(&mut test.db, &row);
    }
    let key = Sha256::digest(b"project parity fixture");
    let path = test.replay.home.join("vault-keys/mesh.key");
    private_write(&path, "");
    fs::write(&path, key).unwrap();
}

#[test]
fn recorded_integration_project_mcp_login_bindings() {
    let Some(mut test) = Projects::setup(false, gateway_db) else {
        return;
    };
    let work = test.packages();
    let upstream = "127.0.0.1:1".parse().unwrap();
    login_credentials(&mut test, upstream);
    let output = test
        .command()
        .args(["--quiet", "add", "./second"])
        .current_dir(work)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    test.check("mcp_login_bindings");
    test.replay.check_budget(READS);
}

#[test]
fn recorded_integration_project_staged_mcp_login_bridge() {
    use tiny_http::{Header, Response};
    let Some(mut test) = Projects::setup(false, gateway_db) else {
        return;
    };
    if all_harnesses(&test.replay.home).is_none()
        || pin_home(&test.replay.home, "secrets").is_none()
    {
        return;
    }
    let work = test.packages();
    let staging = test.root.join("fixture-staging");
    fs::create_dir(&staging).unwrap();
    let (_mcp, upstream) = FakeServer::tcp(move |request| {
        assert_eq!(request.url(), "/docs/");
        assert!(
            request
                .headers()
                .iter()
                .any(|header| header.field.equiv("X-Fixture-Login")
                    && header.value.as_str() == "fixture-docs-header")
        );
        let response=Response::from_string(r#"{"jsonrpc":"2.0","id":1,"result":{"capabilities":{},"protocolVersion":"2025-06-18","serverInfo":{"name":"docs-fixture","version":"1"}}}"#)
            .with_header(Header::from_bytes("Content-Type","application/json").unwrap());
        request.respond(response).unwrap();
    });
    login_credentials(&mut test, upstream);
    unpack(
        &work,
        &recording(READS, "package_edits/go/mcp_login_bindings/plugin.json"),
    );
    let config = work.join("binding-plugin/.mcp.json");
    fs::write(
        &config,
        test.expand(&fs::read_to_string(&config).unwrap(), false),
    )
    .unwrap();
    let output = test
        .command()
        .args(["--quiet", "add", "./binding-plugin"])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bindings = recording::<Value>(READS, "package_edits/go/mcp_login_bindings/bindings.json");
    private_write(
        &test.package_state().join("mcp-plugin-logins.json"),
        &test.expand(&bindings[0].to_string(), false),
    );
    let mut command = test.command();
    command.env("AGENTPACK_STAGING_ROOT", &staging).args([
        "gateway",
        "serve",
        "--listen",
        "127.0.0.1:0",
    ]);
    let (_server, _address) = serve(command);
    let output = test
        .command()
        .args(["--quiet", "sync"])
        .env("AGENTPACK_STAGING_ROOT", &staging)
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let modes = staging
        .join("projects")
        .join(project_hash(&work))
        .join("modes");
    let generation = fs::read_to_string(modes.join("default.current")).unwrap();
    let config = fs::read_to_string(
        modes
            .join(generation.trim())
            .join("plugins/agentpack-bundle/.mcp.json"),
    )
    .unwrap();
    assert!(!config.contains("fixture-docs-header"));
    let config = serde_json::from_str::<Value>(&config).unwrap();
    let args = [
        "mcp-bridge",
        "fixture-owner-mcp",
        "--url",
        &format!("http://{upstream}/docs/"),
    ];
    assert_eq!(config["mcpServers"]["docs"]["args"], json!(args));
    let mut bridge = test
        .command()
        .args(args)
        .current_dir(&work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(bridge.stdin.take().unwrap(), "{}", r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}"#).unwrap();
    let output = bridge.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["result"]["serverInfo"]["name"], "docs-fixture");
    test.replay.check_budget(READS);
}
use super::super::http::HttpReply;

pub(super) struct AppStop {
    pub(super) address: SocketAddr,
    pub(super) stop: String,
    pub(super) input: String,
    pub(super) armed: bool,
}

impl Drop for AppStop {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::panic::catch_unwind(|| app_call(self.address, "POST", &self.stop, &self.input));
        }
    }
}

fn owner_headers() -> Value {
    json!({"Cookie":"agentpack_session=owner","Origin":"$ORIGIN","Content-Type":"application/json"})
}

fn app_call(address: SocketAddr, method: &str, path: &str, input: &str) -> HttpReply {
    peer_http(method, path, owner_headers(), input).request(address)
}

fn log_path(app: &str, directory: &Path) -> String {
    let encoded = url::form_urlencoded::byte_serialize(directory.as_os_str().as_encoded_bytes())
        .collect::<String>();
    format!("/api/projects/apps/{app}/logs?directory={encoded}")
}

fn project_manifest(test: &Projects, file: &str) {
    fs::write(
        test.checkout.join("agentpack.toml"),
        &recording::<String>(READS, file)[0],
    )
    .unwrap();
}

#[test]
fn recorded_integration_project_app_worker_logs() {
    let Some(test) = Projects::new() else { return };
    project_manifest(&test, "repository_app_configuration/authored-manifest.json");
    std::os::unix::fs::symlink("/bin/sleep", test.bin.join("sleep")).unwrap();
    let mut command = test.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_server, address) = serve(command);
    let mut stop = AppStop {
        address,
        armed: true,
        stop: "/api/projects/apps/run/stop".into(),
        input: json!({"directory":test.checkout}).to_string(),
    };
    let mut started = None;
    for step in recording::<Step>(READS, "app_worker_logs/worker.json") {
        if step.path == stop.stop {
            let client = ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .proxy(None)
                    .timeout_global(Some(Duration::from_millis(750)))
                    .build(),
            );
            let path = log_path("run", &test.checkout);
            let response = client
                .get(format!("http://{address}{path}&follow=1"))
                .header("Cookie", "agentpack_session=owner")
                .call()
                .unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["Content-Type"], "text/event-stream");
            let mut first = String::new();
            BufReader::new(response.into_body().into_reader())
                .read_line(&mut first)
                .unwrap();
            assert_eq!(
                first,
                recording::<String>(READS, "app_worker_logs/event.json")[0]
            );
        }
        let path = test.expand(&step.path, true);
        let response = app_call(
            address,
            &step.method,
            &path,
            &test.expand(&step.input, false),
        );
        assert_eq!(response.status, step.status, "{} {path}", step.method);
        if !step.body.is_null() {
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            if step.body["same_run"] == true {
                let id = body["run_id"].as_str().unwrap();
                assert!(!id.is_empty());
                assert_eq!(started.get_or_insert(id.to_owned()), id);
            } else if let Some(expected) = step.body["contains"].as_str() {
                assert!(body["text"].as_str().unwrap().contains(expected));
            } else {
                assert_eq!(body["state"], step.body["state"]);
                stop.armed = false;
            }
        }
    }
    drop(stop);
    test.replay.check_budget(READS);
}

#[derive(Deserialize)]
struct Delivery {
    worker_key: String,
    query: String,
    status: u16,
    #[serde(default)]
    binding: String,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[test]
fn recorded_integration_project_sealed_app_delivery() {
    let Some(mut test) = Projects::new() else {
        return;
    };
    if pin_home(&test.replay.home, "secrets").is_none() {
        return;
    }
    project_manifest(&test, "sealed_app_delivery/manifest.json");
    for step in recording::<String>(READS, "sealed_app_delivery/seed.json") {
        let seed = test.expand(&step, false);
        sql(&mut test.db, &seed);
    }
    let run = "session-appparity-vault";
    const KEY: &str = "aabbccddaabbccddaabbccddaabbccddaabbccddaabbccddaabbccddaabbccdd";
    let (_worker, worker_address) = FakeServer::tcp(|request| {
        let authorized = request.url() == "/state"
            && request.headers().iter().any(|header| {
                header.field.equiv("Authorization")
                    && header.value.as_str().strip_prefix("Bearer ") == Some(KEY)
            });
        let status = if authorized { 204 } else { 404 };
        request.respond(tiny_http::Response::empty(status)).unwrap();
    });
    let mesh_key = test.replay.home.join("vault-keys/mesh.key");
    private_write(&mesh_key, "");
    fs::write(mesh_key, Sha256::digest(b"project parity fixture")).unwrap();
    private_write(
        &test
            .replay
            .home
            .join("network/apps")
            .join(run)
            .join("worker.json"),
        &json!({"id":run,"secret":KEY,"address":worker_address}).to_string(),
    );
    std::os::unix::fs::symlink("/bin/sleep", test.bin.join("sleep")).unwrap();
    let mut command = test.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_server, address) = serve(command);
    let local = node(&test.replay.home);
    for step in recording::<Delivery>(READS, "sealed_app_delivery/delivery.json") {
        if !step.binding.is_empty() {
            let reply = app_call(
                address,
                "PUT",
                "/api/projects/app-env/APP_PARITY_VALUE/binding",
                &json!({"directory":test.checkout,"credential_id":step.binding}).to_string(),
            );
            assert_eq!(reply.status, step.status);
            continue;
        }
        let headers = json!({"Authorization":format!("Bearer {}",local.secret),"Idempotency-Key":step.worker_key});
        let reply = peer_http(
            "GET",
            &format!(
                "/api/local/app-runs/{run}/env?git_identity=fixture-git{}",
                step.query
            ),
            headers,
            "",
        )
        .request(address);
        assert_eq!(reply.status, step.status);
        if step.status == 200 {
            assert_eq!(reply.header("Cache-Control"), "no-store");
            let env = serde_json::from_slice::<Value>(&reply.body).unwrap();
            for (field, expected) in &step.env {
                if field == "GIT_SSH_COMMAND" {
                    continue;
                }
                assert_eq!(
                    env[field].as_str(),
                    Some(expected.as_str()),
                    "fixture variable {field}"
                );
            }
            let key = Sha256::digest(b"fixture-ssh-key")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let key = test
                .replay
                .home
                .join("git-identities/fixture-git")
                .join(key)
                .join("id_ed25519");
            assert_eq!(fs::read_to_string(&key).unwrap(), "fixture-ssh-key");
            assert_eq!(
                fs::metadata(&key).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert!(
                env["GIT_SSH_COMMAND"]
                    .as_str()
                    .unwrap()
                    .contains(key.to_str().unwrap())
            );
        }
    }
    let input = json!({"directory":test.checkout}).to_string();
    let stop = AppStop {
        address,
        armed: true,
        stop: "/api/projects/apps/sealed-worker/stop".into(),
        input: input.clone(),
    };
    let response = app_call(
        address,
        "POST",
        "/api/projects/apps/sealed-worker/start",
        &input,
    );
    assert!(matches!(response.status, 200 | 202));
    let path = log_path("sealed-worker", &test.checkout);
    let expected = &recording::<String>(READS, "sealed_app_delivery/worker-output.json")[0];
    let deadline = Instant::now() + Duration::from_millis(750);
    loop {
        let reply = app_call(address, "GET", &path, "");
        if reply.status == 200 && String::from_utf8_lossy(&reply.body).contains(expected) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "sealed worker did not report successful credential delivery"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(stop);
    test.replay.check_budget(READS);
}
