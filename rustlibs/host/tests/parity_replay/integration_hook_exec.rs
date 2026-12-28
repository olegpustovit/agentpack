#[test]
fn recorded_hook_exec() {
    use super::{fixture, fs, Deserialize, Duration, Replay, Stdio, Write};
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[derive(Deserialize)]
    struct File {
        text: String,
        mode: u32,
    }
    #[derive(Deserialize)]
    struct Command {
        args: Vec<String>,
        exit: i32,
        stdout: String,
        stderr: String,
        json: bool,
    }
    #[derive(Deserialize)]
    struct Fixture {
        input: String,
        files: std::collections::BTreeMap<std::path::PathBuf, File>,
        commands: Vec<Command>,
    }
    let name = "TestRustHookExecGoParity";
    let replay = Replay::new();
    let test: Fixture =
        serde_json::from_slice(&fs::read(fixture(name).join("hook.json")).unwrap()).unwrap();
    assert!(!test.commands.is_empty());
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let root = replay.root().to_str().unwrap();
    for (name, entry) in test.files {
        assert!(name
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let destination = replay.root().join(name);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(
            &destination,
            entry.text.replace("$ROOT", root).replace("$HOOK_URL", &url),
        )
        .unwrap();
        fs::set_permissions(destination, fs::Permissions::from_mode(entry.mode)).unwrap();
    }
    let bin = replay.root().join("bin");
    fs::create_dir(&bin).unwrap();
    symlink("/bin/cat", bin.join("cat")).unwrap();
    std::thread::scope(|scope| {
        let input = &test.input;
        let http = scope.spawn(move || {
            let mut request = server
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .expect("hook HTTP request");
            assert_eq!(request.method(), &tiny_http::Method::Post);
            for (name, value) in [("Content-Type", "application/json"), ("X-Test", "fixture")] {
                let header = tiny_http::HeaderField::from_bytes(name.as_bytes()).unwrap();
                assert!(request
                    .headers()
                    .iter()
                    .any(|h| h.field == header && h.value.as_str() == value));
            }
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body).unwrap();
            assert_eq!(body, *input);
            request
                .respond(
                    tiny_http::Response::from_string(
                        r#"{"permission":"ask","updatedInput":{"ok":true}}"#,
                    )
                    .with_status_code(400),
                )
                .unwrap();
        });
        for item in test
            .commands
            .into_iter()
            .filter(|item| item.args[1] != "code-mode")
        {
            let mut child = replay
                .command()
                .env("CODEX_PATH", replay.root().join("fake-codex"))
                .env("PATH", &bin)
                .args(item.args.iter().map(|arg| arg.replace("$ROOT", root)))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            let stderr = String::from_utf8(output.stderr)
                .unwrap()
                .replace(root, "$ROOT");
            assert_eq!(
                output.status.code(),
                Some(item.exit),
                "{:?}: {stderr}",
                item.args
            );
            assert_eq!(stderr, item.stderr, "{:?}", item.args);
            let stdout = String::from_utf8(output.stdout)
                .unwrap()
                .replace(root, "$ROOT");
            if item.json {
                let parse = |text| serde_json::from_str::<serde_json::Value>(text).unwrap();
                assert_eq!(parse(&stdout), parse(&item.stdout), "{:?}", item.args);
            } else {
                assert_eq!(stdout, item.stdout, "{:?}", item.args);
            }
        }
        http.join().unwrap();
    });
    replay.check_budget(name);
}
