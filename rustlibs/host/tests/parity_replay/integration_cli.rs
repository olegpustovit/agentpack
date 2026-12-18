use super::super::{Deserialize, Replay, fs, recording};
use super::integration_staging::unpack;
use super::mesh::FakeServer;
use base64::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tiny_http::Response;

const CLI: &str = "cli-command-matrix";

#[derive(Deserialize)]
struct CliOutput {
    args: Option<Vec<String>>,
    exit_code: i32,
    stdout: String,
    stderr: String,
    #[serde(default)]
    manifest: String,
    #[serde(default)]
    lock: String,
}

fn frontend(range: std::ops::Range<usize>) {
    let mut replay = Replay::new();
    let Some(_) = replay.pin("pm") else { return };
    let root = replay.root().canonicalize().unwrap();
    let project = root.join("project");
    let fixture = project.join("fixture");
    fs::create_dir_all(&fixture).unwrap();
    fs::write(
        fixture.join("SKILL.md"),
        "---\nname: fixture\ndescription: Hello\n---\nhi\n",
    )
    .unwrap();
    let baseline = command(&replay, &project)
        .arg("--version")
        .output()
        .unwrap();
    assert!(baseline.status.success());
    let version = String::from_utf8(baseline.stdout).unwrap();
    assert!(version.starts_with("agentpack "));
    let steps = recording::<CliOutput>(CLI, "front-end.json");
    for step in &steps[range] {
        let args = step.args.as_deref().unwrap_or(&[]);
        let result = command(&replay, &project).args(args).output().unwrap();
        let normalize = |bytes: Vec<u8>| {
            String::from_utf8(bytes)
                .unwrap()
                .replace(root.to_str().unwrap(), "$ROOT")
        };
        assert_eq!(result.status.code(), Some(step.exit_code), "{args:?}");
        assert_eq!(
            normalize(result.stdout),
            step.stdout.replace("$VERSION", &version),
            "{args:?} stdout"
        );
        assert_eq!(normalize(result.stderr), step.stderr, "{args:?} stderr");
    }
    replay.check_budget(CLI);
}

fn command(replay: &Replay, cwd: &Path) -> std::process::Command {
    let mut command = replay.command();
    command
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("__FANG_TEST_WIDTH", "120");
    command
}

macro_rules! frontend_cases {
    ($($name:ident:$range:expr),+ $(,)?) => { $(#[test] fn $name() { frontend($range); })+ };
}
frontend_cases!(
    recorded_cli_frontend_01:0..13, recorded_cli_frontend_02:13..26, recorded_cli_frontend_03:26..39,
    recorded_cli_frontend_04:39..52, recorded_cli_frontend_05:52..65, recorded_cli_frontend_06:65..78,
    recorded_cli_frontend_07:78..91, recorded_cli_frontend_08:91..104, recorded_cli_frontend_09:104..117,
    recorded_cli_frontend_10:117..130, recorded_cli_frontend_11:130..143, recorded_cli_frontend_12:143..146,
);

struct Cli {
    replay: Replay,
    root: PathBuf,
    project: PathBuf,
    names: BTreeMap<String, String>,
}

impl Cli {
    fn new() -> Option<Self> {
        let mut replay = Replay::new();
        replay.pin("pm")?;
        replay.pin("db")?;
        let root = replay.root().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let names = BTreeMap::from([("$ROOT".into(), root.to_str().unwrap().to_owned())]);
        Some(Self {
            replay,
            root,
            project,
            names,
        })
    }

    fn command(&self) -> Command {
        command(&self.replay, &self.project)
    }

    fn expand(&self, text: &str) -> String {
        self.names
            .iter()
            .fold(text.to_owned(), |text, (symbol, value)| {
                text.replace(symbol, value)
            })
    }

    fn normalize(&self, text: &str) -> String {
        self.names
            .iter()
            .filter(|(symbol, _)| symbol.as_str() != "$ROOT")
            .fold(text.to_owned(), |text, (symbol, value)| {
                text.replace(value, symbol)
            })
            .replace(self.root.to_str().unwrap(), "$ROOT")
    }

    fn run(&self, step: &CliOutput, mut cmd: Command) -> Output {
        let args = step.args.as_deref().unwrap_or(&[]);
        let output = cmd
            .args(args.iter().map(|arg| self.expand(arg)))
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(step.exit_code),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            self.normalize(&String::from_utf8_lossy(&output.stdout)),
            step.stdout,
            "{args:?} stdout"
        );
        let stderr = self.normalize(&String::from_utf8_lossy(&output.stderr));
        if step.stderr.contains("$ROOT") || step.stderr.contains("$STAGED_FILE") {
            assert_eq!(
                stderr.split_whitespace().collect::<Vec<_>>(),
                step.stderr.split_whitespace().collect::<Vec<_>>(),
                "{args:?} stderr"
            );
        } else {
            assert_eq!(stderr, step.stderr, "{args:?} stderr");
        }
        if !step.manifest.is_empty() {
            assert_eq!(
                self.normalize(&fs::read_to_string(self.project.join("agentpack.toml")).unwrap()),
                step.manifest,
                "{args:?} manifest"
            );
            let lock = self.normalize(&fs::read_to_string(self.project.join("pack.lock")).unwrap());
            let expected = step.lock.parse::<toml_edit::DocumentMut>().unwrap();
            let mut relocated = step.lock.clone();
            for package in expected
                .get("packages")
                .and_then(|item| item.as_array_of_tables())
                .into_iter()
                .flatten()
            {
                let uri = package["url"].as_str().unwrap();
                if let Some(path) = uri.strip_prefix("file://$ROOT") {
                    let source = self.root.to_str().unwrap();
                    let commit = package["commit"].as_str().unwrap();
                    let identity = format!("path:{source}{path}\0{commit}");
                    let key = Sha256::digest(identity.as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>();
                    relocated = relocated.replace(package["cache_key"].as_str().unwrap(), &key);
                }
            }
            assert_eq!(lock, relocated, "{args:?} lock");
        }
        output
    }
}

fn write(root: &Path, path: &str, body: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, body).unwrap();
}

#[test]
fn recorded_integration_cli_definition_bytes() {
    let Some(mut test) = Cli::new() else { return };
    write(
        &test.project,
        "fixture/SKILL.md",
        "---\nname: fixture\ndescription: Hello\n---\nhi\n",
    );
    let (_registry, addr) = FakeServer::tcp(|request| {
        let reply = if request.url() == "/@agentpack%2Ffixture/latest" {
            Response::from_string(r#"{"version":"1.2.3","dist":{"integrity":"sha512-fixture"}}"#)
        } else {
            Response::from_string("").with_status_code(404)
        };
        request.respond(reply).unwrap();
    });
    let origin = format!("http://{addr}");
    test.names.insert("$NPM".into(), origin.clone());
    for step in recording::<CliOutput>(CLI, "definition_bytes/commands.json") {
        let mut cmd = test.command();
        cmd.env("npm_config_registry", &origin);
        test.run(&step, cmd);
    }
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_eject_remove() {
    let Some(test) = Cli::new() else { return };
    let dir = test.root.join("eject");
    for (name, bytes) in &recording::<BTreeMap<String, String>>(CLI, "eject_remove/files.json")[0] {
        write(&dir, name, bytes);
    }
    test.run(
        &recording::<CliOutput>(CLI, "eject_remove/commands.json")[0],
        test.command(),
    );
    for name in [".claude/skills/demo", ".mcp.json", ".agentpack/eject"] {
        assert!(!dir.join(name).exists(), "eject retained {name}");
    }
    for (name, data) in [
        ("agentpack.toml", "name = \"fixture\"\n"),
        ("pack.lock", "lockfile_version = 2\n"),
        ("AGENTS.md", "# Mine\n"),
    ] {
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), data);
    }
    let settings = fs::read_to_string(dir.join(".claude/settings.json")).unwrap();
    assert!(
        settings.contains("// personal")
            && settings.contains("\"personal\"")
            && !settings.contains("\"demo\"")
    );
    let contents = fs::read_to_string(dir.join(".codex/config.toml")).unwrap();
    assert!(contents.contains("# personal"));
    let config: toml_edit::DocumentMut = contents.parse().unwrap();
    assert_eq!(config.len(), 1);
    assert_eq!(config["model"].as_str(), Some("fixture"));
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_staged_drift() {
    let Some(mut test) = Cli::new() else { return };
    let project = test.root.join("staged-project");
    write(&project, "agentpack.toml", "name = \"drift\"\n");
    write(&project, "pack.lock", "lockfile_version = 2\n");
    let hash: String = Sha256::digest(project.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let stage_root = test.root.join("staging");
    let stages = stage_root.join("projects").join(&hash).join("modes");
    let inventory = &recording::<String>(CLI, "staged_drift/inventory.json")[0];
    write(&stages, "default.current.lock", "");
    write(
        &test.replay.home.join("projects").join(hash),
        "staged-default.json",
        inventory,
    );
    let file = "grok/agentpack-bundle/skills/fixture/SKILL.md";
    let steps = recording::<CliOutput>(CLI, "staged_drift/commands.json");
    for (i, generation) in ["default", "default-g-41"].iter().enumerate() {
        write(&stages.join(generation), file, "new");
        if i == 1 {
            fs::remove_dir_all(stages.join("default")).unwrap();
            write(&stages, "default.current", generation);
            write(&stages, &format!("{generation}.lease"), "");
            write(&stages.join(generation), ".staged.json", inventory);
        }
        let modified = stages.join(generation).join(file);
        test.names
            .insert("$STAGED_FILE".into(), modified.to_str().unwrap().into());
        let mut cmd = test.command();
        cmd.env("AGENTPACK_STAGING_ROOT", &stage_root);
        test.run(&steps[i], cmd);
    }
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_portable_environments() {
    let Some(mut test) = Cli::new() else { return };
    test.replay.home = test.root.join("portable-home");
    unpack(
        &test.root,
        &recording(CLI, "external_environments/files.json"),
    );
    for step in recording::<CliOutput>(CLI, "external_environments/commands.json") {
        test.run(&step, test.command());
    }
    let expected = recording::<String>(CLI, "external_environments/bundle.json");
    let bundle = test.root.join("portable.go.bundle");
    fs::write(&bundle, BASE64_STANDARD.decode(&expected[0]).unwrap()).unwrap();
    let restored = test.root.join("go-round-trip");
    let result = test
        .command()
        .args(["env", "import"])
        .arg(bundle)
        .arg("--dir")
        .arg(&restored)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (i, name) in ["agentpack.toml", "pack.lock"].iter().enumerate() {
        assert_eq!(
            fs::read(restored.join(name)).unwrap(),
            expected[i + 1].as_bytes()
        );
        assert_eq!(
            fs::read(test.replay.home.join("environments/imported").join(name)).unwrap(),
            expected[i + 1].as_bytes()
        );
        assert_eq!(
            fs::read(test.root.join("external-definition").join(name)).unwrap(),
            fs::read(test.project.join(name)).unwrap()
        );
    }
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_reconcile_skills() {
    let Some(test) = Cli::new() else { return };
    let skill = &recording::<String>(CLI, "reconcile_skills/skill.json")[0];
    write(&test.project, "agentpack.toml", "name = \"fixture\"\n");
    write(&test.project, "pack.lock", "lockfile_version = 2\n");
    write(&test.project, ".agents/skills/fixture/SKILL.md", skill);
    let target = test.project.join(".claude/skills/fixture/SKILL.md");
    for (i, step) in recording::<CliOutput>(CLI, "reconcile_skills/commands.json")
        .iter()
        .enumerate()
    {
        test.run(step, test.command());
        if i == 0 {
            assert!(!target.exists());
        } else {
            assert_eq!(fs::read_to_string(&target).unwrap(), *skill);
        }
    }
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_receipt_commands() {
    let Some(test) = Cli::new() else { return };
    let inputs = recording::<String>(CLI, "receipts/inputs.json");
    write(&test.root, "left.json", &inputs[0]);
    write(&test.root, "right.json", &inputs[1]);
    for step in recording::<CliOutput>(CLI, "receipts/commands.json") {
        test.run(&step, test.command());
    }
    let file = test.root.join("capsule.json");
    let result = test
        .command()
        .args(["support", "export"])
        .arg(test.root.join("left.json"))
        .arg("--output")
        .arg(&file)
        .arg("--json")
        .output()
        .unwrap();
    assert!(result.status.success());
    let bytes = fs::read(file).unwrap();
    let mut capsule = serde_json::from_slice::<Value>(&bytes).unwrap();
    assert_eq!(
        capsule,
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    );
    assert!(!String::from_utf8_lossy(&bytes).contains("/private/fixture"));
    capsule.as_object_mut().unwrap().remove("exported_at");
    assert_eq!(capsule, recording::<Value>(CLI, "receipts/capsule.json")[0]);
    test.replay.check_budget(CLI);
}
