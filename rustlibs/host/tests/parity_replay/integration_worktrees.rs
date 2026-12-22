use super::super::{fs, recording, Deserialize, Duration, Instant, Replay};
use super::mesh::FakeServer;
use super::moves::{git_bin, git_env};
use super::replication::browser;
use super::{gateway_db, open_db, pin_home, seed_mesh_owner, serve, sql};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use tiny_http::Response;

const NAME: &str = "TestRustWorktreesGoParity";

#[derive(Deserialize)]
struct WorktreeStep {
    method: String,
    path: String,
    #[serde(default)]
    input: String,
    status: u16,
    body: Vec<String>,
}

struct Worktrees {
    replay: Replay,
    db_library: PathBuf,
    root: PathBuf,
    bin: PathBuf,
    repo: PathBuf,
    parent: PathBuf,
    remote: PathBuf,
}

impl Worktrees {
    fn new(branches: &[&str]) -> Option<Self> {
        let replay = Replay::new();
        let library = pin_home(&replay.home, "db")?;
        let root = replay.root().canonicalize().unwrap();
        let bin = git_bin(&replay);
        let fake = bin.join("gh");
        fs::write(&fake, &recording::<String>(NAME, "gh.json")[0]).unwrap();
        fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        let hash: String = Sha256::digest(repo.as_os_str().as_encoded_bytes())[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let parent = root.join("ws/worktrees").join(hash);
        fs::create_dir_all(&parent).unwrap();
        let remote = root.join("remote.git");
        let test = Self {
            replay,
            db_library: library,
            root,
            bin,
            repo,
            parent,
            remote,
        };
        test.git(&test.repo, &["init", "--template=", "-q", "-b", "main"]);
        fs::write(test.repo.join("README"), "fixture\n").unwrap();
        test.git(&test.repo, &["add", "README"]);
        test.git(&test.repo, &["commit", "-q", "-m", "first"]);
        for &branch in branches {
            let path = test.parent.join(branch);
            match branch {
                "orphan" => fs::create_dir(path).unwrap(),
                "detached" => {
                    test.git(
                        &test.repo,
                        &["worktree", "add", "--detach", path.to_str().unwrap()],
                    );
                }
                _ => {
                    test.git(
                        &test.repo,
                        &[
                            "worktree",
                            "add",
                            "-b",
                            &format!("ap/{branch}"),
                            path.to_str().unwrap(),
                        ],
                    );
                }
            }
        }
        if branches.contains(&"dirty") {
            fs::write(test.parent.join("dirty/README"), "changed\n").unwrap();
            fs::write(test.parent.join("dirty/new.txt"), "new\n").unwrap();
        }
        let mut db = gateway_db(&test.replay, &test.db_library);
        seed_mesh_owner(&mut db);
        sql(
            &mut db,
            r#"UPDATE local_node SET node_id='fixture-worktree-node' WHERE id=1;
            INSERT INTO node_settings(node_id,key,value) VALUES ('fixture-worktree-node','sharing','{"enabled":false}'),('fixture-worktree-node','worktree_clean_after','never')"#,
        );
        let folder = fs::metadata(&test.repo).unwrap().ino();
        for (index, name) in ["main", "busy", "dirty", "go", "rust", "gone"]
            .into_iter()
            .enumerate()
        {
            let worktree = name != "main";
            let directory = if worktree {
                test.parent.join(name)
            } else {
                test.repo.clone()
            };
            let base = if worktree {
                test.repo.to_str().unwrap()
            } else {
                ""
            };
            let used = 1_700_000_000 + index;
            let ended = if name == "dirty" { 5 } else { 0 };
            sql(
                &mut db,
                &format!(
                    r#"INSERT INTO sessions(id,node_id,directory,folder_id,harness,mode,transport,started_by,worktree_of,last_used,ended_at)
                VALUES ('session-worktree-{name}','fixture-worktree-node','{}','{folder:x}','codex','default','acp',
                '{{"kind":"browser","user":"owner@example.com","incarnation":"mesh-owner"}}','{base}',{used}000000000,{ended})"#,
                    directory.display()
                ),
            );
        }
        Some(test)
    }

    fn environment(&self, command: &mut Command) {
        git_env(command, &self.bin);
        command
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.com")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.com")
            .env("GIT_AUTHOR_DATE", "2023-11-14T22:13:20Z")
            .env("GIT_COMMITTER_DATE", "2023-11-14T22:13:20Z");
    }

    fn remote(&self) {
        self.git(
            &self.root,
            &[
                "init",
                "--template=",
                "-q",
                "--bare",
                self.remote.to_str().unwrap(),
            ],
        );
        self.git(
            &self.repo,
            &["remote", "add", "origin", self.remote.to_str().unwrap()],
        );
    }

    fn git(&self, directory: &Path, args: &[&str]) -> String {
        let mut environment = self.replay.command();
        self.environment(&mut environment);
        let output = Command::new(self.bin.join("git"))
            .env_clear()
            .envs(
                environment
                    .get_envs()
                    .filter_map(|(key, value)| value.map(|value| (key, value))),
            )
            .current_dir(directory)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn serve(&self) -> (super::super::http::Server, std::net::SocketAddr) {
        let mut command = self.replay.command();
        self.environment(&mut command);
        command
            .env("TS_SOCKET", self.root.join("no-tailscale"))
            .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        serve(command)
    }

    fn expand(&self, text: &str) -> String {
        text.replace("$ROOT", self.root.to_str().unwrap())
            .replace("$WORKTREES", self.parent.to_str().unwrap())
    }

    fn response(&self, address: std::net::SocketAddr, step: &WorktreeStep) {
        let path = self.expand(&step.path);
        let input = self.expand(&step.input);
        let bytes = browser(&step.method, &path, &input, address, step.status);
        let want = self.expand(&step.body[0]);
        let actual = String::from_utf8(bytes).unwrap();
        if step.method == "GET" && step.path.starts_with("/api/worktrees") && step.status == 200 {
            let mut list: Value = serde_json::from_str(&actual).unwrap();
            for tree in list["worktrees"].as_array_mut().unwrap() {
                let fields = tree.as_object_mut().unwrap();
                if fields["orphaned"] == false {
                    let size =
                        fields["size"].as_u64().unwrap() - self.root.as_os_str().len() as u64;
                    fields.insert("size".into(), size.into());
                }
                if fields["sessions"].as_array().unwrap().is_empty() {
                    assert!(fields
                        .remove("last_used")
                        .unwrap()
                        .as_str()
                        .is_some_and(|date| !date.is_empty()));
                }
            }
            assert_eq!(
                list,
                serde_json::from_str::<Value>(&want).unwrap(),
                "{path}"
            );
        } else {
            assert_eq!(actual, want, "{} {path}", step.method);
        }
    }
}

#[test]
fn recorded_integration_worktrees_list() {
    list(&[1]);
}

#[test]
fn recorded_integration_worktrees_project_list() {
    list(&[2, 3, 4]);
}

fn list(indices: &[usize]) {
    let Some(test) = Worktrees::new(&[
        "busy",
        "dirty",
        "go-clean",
        "rust-clean",
        "go",
        "rust",
        "detached",
        "orphan",
    ]) else {
        return;
    };
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    std::thread::scope(|scope| {
        for &index in indices {
            let test = &test;
            let step = &steps[index];
            scope.spawn(move || test.response(address, step));
        }
    });
    drop(gateway);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_worktrees_remove() {
    let Some(test) = Worktrees::new(&["busy", "dirty", "go-clean"]) else {
        return;
    };
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    for step in &steps[5..8] {
        test.response(address, step);
    }
    let path = test.parent.join("go-clean");
    let outcome = format!("/api/worktrees/remove?path={}", url::form_urlencoded::byte_serialize(path.as_os_str().as_encoded_bytes()).collect::<String>());
    assert_eq!(browser("GET", &outcome, "", address, 200), b"{\"removed\":false}\n");
    let present_at_stop = path.clone();
    let secret = "a".repeat(64);
    let authorization = format!("Bearer {secret}");
    let (done, stopped) = mpsc::channel();
    let (app, endpoint) = FakeServer::tcp(move |request| {
        assert!(request
            .headers()
            .iter()
            .any(|header| header.field.equiv("Authorization")
                && header.value.as_str() == authorization));
        if request.url() != "/state" {
            assert!(
                present_at_stop.is_dir(),
                "app stopped after the directory was removed"
            );
            done.send(format!("{} {}", request.method(), request.url()))
                .unwrap();
        }
        request.respond(Response::empty(204)).unwrap();
    });
    let id = "session-0123456789abcdef0123456789abcdef";
    let record = test
        .replay
        .home
        .join("network/apps")
        .join(id)
        .join("worker.json");
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    for directory in record.ancestors().skip(1).take(3) {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        &record,
        serde_json::json!({"id":id,"address":endpoint,"secret":secret}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
    let mut db = open_db(&test.db_library, &test.replay.home.join("state.db"));
    sql(&mut db, &format!("INSERT INTO app_instances(node_id,directory,name,project_key,run_id,account_id,state,port,url_path,started_at,updated_at) VALUES ('fixture-worktree-node','{}','fixture','','{id}','','running',0,'',1,1)", path.display()));
    drop(db);
    test.response(address, &steps[8]);
    assert_eq!(
        stopped.try_recv().unwrap(),
        recording::<String>(NAME, "app-stop.json")[0]
    );
    assert!(stopped.try_recv().is_err(), "app received a duplicate stop");
    assert!(!path.exists());
    assert_eq!(browser("GET", &outcome, "", address, 200), b"{\"removed\":true}\n");
    assert!(test.parent.join("busy").is_dir() && test.parent.join("dirty").is_dir());
    drop(gateway);
    drop(app);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_worktrees_push() {
    let Some(test) = Worktrees::new(&["detached", "orphan", "go"]) else {
        return;
    };
    test.remote();
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    for step in &steps[9..13] {
        test.response(address, step);
    }
    assert_eq!(
        test.git(&test.remote, &["rev-parse", "--verify", "refs/heads/ap/go"]),
        test.git(&test.parent.join("go"), &["rev-parse", "HEAD"])
    );
    drop(gateway);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_worktrees_inspect() {
    let Some(test) = Worktrees::new(&["busy", "dirty"]) else {
        return;
    };
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    std::thread::scope(|scope| {
        for step in &steps[13..22] {
            let test = &test;
            scope.spawn(move || test.response(address, step));
        }
    });
    drop(gateway);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_worktrees_git_refusals_and_pr() {
    let Some(test) = Worktrees::new(&["busy"]) else {
        return;
    };
    test.remote();
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    for step in &steps[22..27] {
        test.response(address, step);
    }
    drop(gateway);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_worktrees_commit() {
    let Some(test) = Worktrees::new(&["go"]) else {
        return;
    };
    test.remote();
    let worktree = test.parent.join("go");
    test.git(&worktree, &["push", "-u", "origin", "ap/go"]);
    fs::write(worktree.join("go.txt"), "work\n").unwrap();
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    for step in &steps[27..29] {
        test.response(address, step);
    }
    drop(gateway);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_worktrees_merge() {
    let Some(test) = Worktrees::new(&["go"]) else {
        return;
    };
    let worktree = test.parent.join("go");
    fs::write(worktree.join("go.txt"), "work\n").unwrap();
    test.git(&worktree, &["add", "go.txt"]);
    test.git(&worktree, &["commit", "-q", "-m", "Add work"]);
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    test.response(address, &steps[29]);
    assert_eq!(
        fs::read_to_string(test.repo.join("go.txt")).unwrap(),
        "work\n"
    );
    drop(gateway);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_worktrees_close() {
    let Some(test) = Worktrees::new(&["go"]) else {
        return;
    };
    let worktree = test.parent.join("go");
    let (stopped, observed) = mpsc::channel();
    let (worker, endpoint) = FakeServer::tcp(move |request| match request.url() {
        "/state" => {
            request
                .respond(Response::from_string(r#"{"running":true}"#))
                .unwrap();
        }
        "/stop" => {
            assert_eq!(request.method(), &tiny_http::Method::Post);
            request.respond(Response::empty(200)).unwrap();
            stopped.send(()).unwrap();
        }
        path => panic!("unexpected worker request {path}"),
    });
    let record = test
        .replay
        .home
        .join("network/sessions/session-worktree-go/worker.json");
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    for directory in record.ancestors().skip(1).take(3) {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        &record,
        serde_json::json!({"id":"session-worktree-go","address":endpoint,"secret":"a".repeat(64)})
            .to_string(),
    )
    .unwrap();
    fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
    let (gateway, address) = test.serve();
    let steps = recording::<WorktreeStep>(NAME, "worktrees.json");
    test.response(address, &steps[0]);
    test.response(address, &steps[30]);
    let deadline = test.replay.started + Duration::from_millis(1850);
    observed
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap();
    while worktree.exists() {
        assert!(
            Instant::now() < deadline,
            "closed session kept its worktree"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(gateway);
    drop(worker);
    test.replay.check_budget(NAME);
}
