use super::super::{Deserialize, Replay, fs, recording};
use super::{integration_staging::unpack, pin_home};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

#[derive(Deserialize)]
struct Launch {
    target: String,
    mode: String,
    argv: Vec<String>,
    inventory: Value,
    hooks: bool,
    config: Option<String>,
    catalogue: Option<String>,
    grok_config: Option<Value>,
    lsp: Option<Value>,
    cursor_hooks: Option<Value>,
}

fn staged(case: &str) {
    let name = format!("{}/{}", "TestRustLaunchGoParity", case);
    let want = recording::<Launch>(&name, "launch.json").pop().unwrap();
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, &format!("harness_{}", want.target)) else {
        return;
    };
    unpack(&root, &recording(&name, "files.json"));
    for directory in ["user/.grok", "opencode", "omp-agent", "xdg", "commands"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    let shell_path = root.join("commands");
    std::os::unix::fs::symlink("/bin/sh", shell_path.join("sh")).unwrap();
    let (launcher, executable) = match want.target.as_str() {
        "cursor" => ("cursor-agent", "CURSOR_AGENT_PATH"),
        "grok" => ("grok", "GROK_PATH"),
        "omp" => ("omp", "OMP_PATH"),
        "opencode" => ("opencode", "OPENCODE_PATH"),
        other => panic!("unsupported target {other}"),
    };
    let project = root.join("project");
    let launch = |warm| {
        let output = replay
            .command()
            .env("HOME", root.join("user"))
            .env("USERPROFILE", root.join("user"))
            .env("GROK_HOME", root.join("user/.grok"))
            .env("XDG_CONFIG_HOME", root.join("xdg"))
            .env("OPENCODE_CONFIG_DIR", root.join("opencode"))
            .env("PI_CONFIG_DIR", root.join("omp-config"))
            .env("PI_CODING_AGENT_DIR", root.join("omp-agent"))
            .env(executable, root.join("stub"))
            .args(["--debug", launcher, "--workspace"])
            .arg(&project)
            .args([
                "--mode",
                &want.mode,
                "--yolo",
                "fixture",
                "--",
                "--mode=child",
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains(&format!("fast-sync={warm}")),
            "{name}: {stderr}"
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .split('\0')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let argv = launch(false);
    if case == want.target {
        assert_eq!(launch(true), argv);
    }
    let native = Path::new(&argv[if want.target == "omp" { 2 } else { 1 }]);
    let bundle = match want.target.as_str() {
        "cursor" => native.parent().unwrap().join("cursor/agentpack-bundle"),
        "grok" => fs::read_link(native.join("plugins/agentpack-bundle")).unwrap(),
        _ => native.to_path_buf(),
    };
    let actual: Vec<_> = argv
        .iter()
        .map(|arg| {
            arg.replace(native.to_str().unwrap(), "$NATIVE")
                .replace(bundle.to_str().unwrap(), "$BUNDLE")
                .replace(root.to_str().unwrap(), "$ROOT")
        })
        .collect();
    assert_eq!(actual, want.argv, "{name} launch arguments");
    let mut stage = bundle.parent().unwrap();
    if matches!(want.target.as_str(), "cursor" | "grok") {
        stage = stage.parent().unwrap();
    }
    let mut inventory: Value =
        serde_json::from_slice(&fs::read(stage.join(".staged.json")).unwrap()).unwrap();
    for files in inventory.as_object_mut().unwrap().values_mut() {
        for (path, fields) in files.as_object_mut().unwrap() {
            let fields = fields.as_object_mut().unwrap();
            fields.remove("mtime");
            if want.hooks
                && (path.contains("/specs/")
                    || matches!(
                        path.as_str(),
                        "hooks/pre/agentpack.json" | "agentpack-hooks/config.json"
                    )
                    || want.target == "cursor" && path == "hooks/hooks.json")
            {
                fields.remove("size");
                fields.remove("digest");
            }
        }
    }
    assert_eq!(inventory, want.inventory, "{name} staged inventory");
    if let Some(expected) = want.catalogue {
        let path = stage.join("plugins/agentpack-bundle/mcp-code-servers.json");
        assert_eq!(fs::read_to_string(path).unwrap(), expected);
    }
    if let Some(expected) = want.config {
        let path = match want.target.as_str() {
            "cursor" => native.join(".cursor/mcp.json"),
            "opencode" => bundle.join("opencode.json"),
            "omp" => bundle.join(".mcp.json"),
            _ => unreachable!(),
        };
        assert_eq!(fs::read_to_string(path).unwrap(), expected);
    }
    if let Some(expected) = want.grok_config {
        let raw = fs::read_to_string(native.join("config.toml")).unwrap();
        assert_eq!(toml_edit::de::from_str::<Value>(&raw).unwrap(), expected);
    }
    if let Some(expected) = want.lsp {
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(native.join("lsp.json")).unwrap()).unwrap(),
            expected
        );
    }
    if want.target == "grok" {
        let source = fs::read(root.join("user/.grok/auth.json")).unwrap();
        assert_eq!(fs::read(native.join("auth.json")).unwrap(), source);
        assert_eq!(
            fs::read(replay.home.join("shared/grok/auth.json")).unwrap(),
            source
        );
        assert_eq!(
            fs::read_link(native.join("sessions")).unwrap(),
            root.join("user/.grok/sessions")
        );
    }
    if let Some(expected) = want.cursor_hooks {
        let canonical = bundle.canonicalize().unwrap();
        let mut hooks: Value =
            serde_json::from_slice(&fs::read(native.join(".cursor/hooks.json")).unwrap()).unwrap();
        for entries in hooks["hooks"].as_object_mut().unwrap().values_mut() {
            for hook in entries.as_array_mut().unwrap() {
                if let Some((_, args)) = hook["command"]
                    .as_str()
                    .and_then(|command| command.split_once(" hook-exec "))
                {
                    hook["command"] = format!(
                        "agentpack hook-exec {}",
                        args.replace(canonical.to_str().unwrap(), "$BUNDLE")
                            .replace(bundle.to_str().unwrap(), "$BUNDLE")
                    )
                    .into();
                }
            }
        }
        assert_eq!(hooks, expected);
    }
    if want.target == "cursor" {
        assert_eq!(
            fs::read_link(project.join(".cursor/agents")).unwrap(),
            bundle.join("agents")
        );
        assert_eq!(
            fs::read_link(native.join(".cursor/skills")).unwrap(),
            bundle.join("skills")
        );
        assert_eq!(
            fs::read_link(native.join(".cursor/agent-cli-state.json")).unwrap(),
            root.join("user/.cursor/agent-cli-state.json")
        );
    }
    if want.hooks && want.target != "grok" {
        let assets = if want.target == "opencode" {
            "agentpack-hooks/assets"
        } else {
            "hooks/_packages"
        };
        let mut command = replay
            .command()
            .env("PATH", shell_path)
            .args([
                "hook-exec",
                "dispatch",
                "--target",
                &want.target,
                "--event",
                "PreToolUse",
                "--specs-dir",
            ])
            .arg(bundle.join(assets))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        command
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"tool_name":"Bash"}"#)
            .unwrap();
        let output = command.wait_with_output().unwrap();
        let decision = if want.target == "cursor" {
            "permission"
        } else {
            "decision"
        };
        let out: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        assert!(matches!(output.status.code(), Some(0 | 2)));
        assert_eq!(out[decision], "deny");
        assert!(out.to_string().contains("fixture rule"));
    }
    if case == "grok" {
        fs::write(native.join("config.toml"), "[plugins]\nenabled = []\n").unwrap();
        assert_ne!(launch(false)[1], argv[1]);
    }
    if case == "omp" {
        fs::write(root.join("omp-agent/config.yml"), "theme: changed\n").unwrap();
        assert_ne!(launch(false)[2], argv[2]);
    }
    replay.check_budget(&name);
}

#[test]
fn recorded_launch_grok() {
    staged("grok");
}
#[test]
fn recorded_launch_grok_mode() {
    staged("named_mode/grok");
}
#[test]
fn recorded_launch_grok_mcp() {
    staged("grok_direct_mcp");
}
#[test]
fn recorded_launch_grok_hooks() {
    staged("grok_hooks");
}

#[test]
fn recorded_launch_cursor() {
    staged("cursor");
}

#[test]
fn recorded_launch_cursor_mode() {
    staged("named_mode/cursor");
}

#[test]
fn recorded_launch_cursor_mcp() {
    staged("cursor_direct_mcp");
}

#[test]
fn recorded_launch_cursor_hooks() {
    staged("cursor_hooks");
}

#[test]
fn recorded_launch_omp() {
    staged("omp");
}

#[test]
fn recorded_launch_omp_mode() {
    staged("named_mode/omp");
}

#[test]
fn recorded_launch_omp_mcp() {
    staged("omp_direct_mcp");
}

#[test]
fn recorded_launch_omp_hooks() {
    staged("omp_hooks");
}

#[test]
fn recorded_launch_opencode() {
    staged("opencode");
}

#[test]
fn recorded_launch_opencode_mode() {
    staged("named_mode/opencode");
}

#[test]
fn recorded_launch_opencode_mcp() {
    staged("opencode_direct_mcp");
}

#[test]
fn recorded_launch_opencode_hooks() {
    staged("opencode_hooks");
}
