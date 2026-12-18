use super::super::{fs, recording, Deserialize, Replay};
use super::pin_home;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct TreeFile {
    path: PathBuf,
    mode: u32,
    body: String,
    #[serde(default)]
    link: String,
}

fn unpack(root: &Path, files: &[TreeFile]) {
    for file in files {
        assert!(file
            .path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let path = root.join(&file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if file.link.is_empty() {
            fs::write(&path, file.body.replace("$ROOT", root.to_str().unwrap())).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(file.mode)).unwrap();
        } else {
            std::os::unix::fs::symlink(&file.link, path).unwrap();
        }
    }
}

fn find(root: &Path, file: &str) -> Option<PathBuf> {
    fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|entry| {
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                find(&entry.path(), file)
            } else if kind.is_file() && entry.file_name() == file {
                Some(entry.path())
            } else {
                None
            }
        })
}

#[test]
fn recorded_integration_mcp_staging() {
    let name = "TestRustMCPStagingGoParity";
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "harness_claude") else {
        return;
    };
    unpack(&root, &recording(name, "files.json"));
    let fake = root.join("claude");
    fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let stage = root.join("AGENTPACK_STAGING_ROOT");
    let output = replay
        .command()
        .env("CLAUDE_CODE_PATH", fake)
        .env("AGENTPACK_STAGING_ROOT", &stage)
        .args(["claude", "--workspace"])
        .arg(root.join("workspace"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let catalogue = find(&stage, "mcp-code-servers.json").unwrap();
    let mut actual: Value = serde_json::from_slice(&fs::read(catalogue).unwrap()).unwrap();
    // Go compares the decoded CodeServer fields. Rust also retains the owning module.
    for (name, server) in actual["claude"].as_object_mut().unwrap() {
        let module = server.as_object_mut().unwrap().remove("module");
        let plugin = matches!(name.as_str(), "inline" | "local" | "plugin");
        assert_eq!(
            module.as_ref().and_then(Value::as_str),
            plugin.then_some("local/plugin")
        );
    }
    assert_eq!(
        actual["claude"],
        recording::<Value>(name, "catalogue.json")[0]
    );
    replay.check_budget(name);
}
