use super::Replay;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

#[derive(Deserialize)]
struct File {
    text: String,
    mode: u32,
}

#[derive(Deserialize)]
struct Inputs {
    input: String,
    files: BTreeMap<PathBuf, File>,
}

#[test]
fn recorded_hook_exec() {
    let replay = Replay::new();
    let Inputs { input, files } = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/inputs/hook-exec.json"
    )))
    .unwrap();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let root = replay.root().to_str().unwrap();
    for (name, entry) in files {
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

    let run = |args: &[&str]| {
        let mut child = replay
            .command()
            .env("CODEX_PATH", replay.root().join("fake-codex"))
            .env("AGENTPACK_CODE_MODE", "1")
            .env("PATH", &bin)
            .arg("hook-exec")
            .args(args.iter().map(|arg| arg.replace("$ROOT", root)))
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
        child.wait_with_output().unwrap()
    };
    let check_json = |args: &[&str], exit, expected: Value| {
        let output = run(args);
        assert_eq!(output.status.code(), Some(exit), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        let actual: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{args:?}: {error}: {output:?}"));
        assert_eq!(actual, expected, "{args:?}");
    };

    std::thread::scope(|scope| {
        let expected_body = &input;
        let http = scope.spawn(move || {
            let mut request = server
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .expect("hook HTTP request");
            assert_eq!(request.method(), &tiny_http::Method::Post);
            assert_eq!(request.url(), "/");
            for (name, value) in [("Content-Type", "application/json"), ("X-Test", "fixture")] {
                let header = tiny_http::HeaderField::from_bytes(name.as_bytes()).unwrap();
                assert!(request
                    .headers()
                    .iter()
                    .any(|h| h.field == header && h.value.as_str() == value));
            }
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body).unwrap();
            assert_eq!(body, *expected_body);
            request
                .respond(
                    tiny_http::Response::from_string(
                        r#"{"permission":"ask","updatedInput":{"ok":true}}"#,
                    )
                    .with_status_code(400),
                )
                .unwrap();
        });

        let command = run(&["command", "--target=claude", "--spec", "$ROOT/command.json"]);
        assert_eq!(command.status.code(), Some(7), "{command:?}");
        assert_eq!(command.stdout, format!("{input}{root}").as_bytes());
        assert_eq!(command.stderr, root.as_bytes());

        check_json(
            &["http", "--target=cursor", "--spec", "$ROOT/http.json"],
            0,
            json!({
                "permission": "ask",
                "updated_input": {"ok": true},
                "user_message": "hook HTTP request failed with status 400 Bad Request"
            }),
        );
        http.join().unwrap();
    });

    check_json(
        &["prompt", "--target=agy", "--spec", "$ROOT/prompt.json"],
        0,
        json!({"injectSteps": [{"systemMessage": {"systemMessage": "fixture"}}]}),
    );
    check_json(
        &["agent", "--target=opencode", "--spec", "$ROOT/agent.json"],
        0,
        json!({"decision": "ask", "additional_context": "fixture"}),
    );
    check_json(
        &[
            "inject-guidance",
            "--target=claude",
            "--event=session-start",
            "--file",
            "$ROOT/guidance.md",
        ],
        0,
        json!({"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": "Guide & fixtures\n"}}),
    );
    check_json(
        &["code-mode", "--target=cursor"],
        0,
        json!({
            "permission": "deny",
            "user_message": "Code mode: do this inside an agentpack execute script (sh, write, edit, apply_patch, MCP tools)."
        }),
    );
    check_json(
        &[
            "dispatch",
            "--target=claude",
            "--event=pre-tool-use",
            "--specs-dir",
            "$ROOT/dispatch",
        ],
        2,
        json!({
            "additional_context": "first",
            "decision": "deny",
            "message": "denied",
            "metadata": {},
            "updated_input": {"ok": true},
            "updated_tool_output": null
        }),
    );
    check_json(
        &[
            "dispatch",
            "--target=agy",
            "--event=preToolUse",
            "--specs-dir",
            "$ROOT/dispatch",
        ],
        0,
        json!({"decision": "deny", "overwrite": {"ok": true}, "reason": "denied"}),
    );
    check_json(
        &[
            "dispatch",
            "--target=agy",
            "--event=PreToolUse",
            "--specs-dir",
            "$ROOT/missing",
        ],
        0,
        json!({"decision": "allow"}),
    );
    check_json(
        &[
            "dispatch",
            "--target=codex",
            "--event=Stop",
            "--specs-dir",
            "$ROOT/dispatch",
        ],
        0,
        json!({}),
    );
    replay.check_budget("TestRustHookExecGoParity");
}
