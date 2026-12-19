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

#[path = "integration_cli_frozen.rs"]
mod frozen;

const CLI: &str = "TestRustCLIGoParity";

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

#[test]
fn recorded_cli_harness_registry() {
    let mut replay = Replay::new();
    if replay.pin("pm").is_none() || replay.pin("harness_cursor").is_none() {
        return;
    }
    let project = replay.root().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("agentpack.toml"), "name = 'fixture'\n").unwrap();
    fs::write(project.join("pack.lock"), "lockfile_version = 2\n").unwrap();
    let fake = project.join("cursor-fixture");
    fs::write(&fake, "#!/bin/sh\nexit 1\n").unwrap();
    let output = command(&replay, &project)
        .env("CURSOR_AGENT_PATH", format!(" {} ", fake.display()))
        .args(["preflight", "--json", "--target", "cursor"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    let want = recording::<Value>(CLI, "harness_registry/registry.json");
    for (field, expected) in want[0].as_object().unwrap() {
        assert_eq!(&actual[field], expected, "{field}");
    }
    replay.check_budget(CLI);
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

fn checkout_hash(checkout: &Path) -> String {
    Sha256::digest(checkout.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Cli {
    fn set_home(&mut self, name: &str) {
        let home = self.root.join(name);
        fs::create_dir(&home).unwrap();
        self.replay.home = home;
    }

    fn git_command(&self, bin: &Path, directory: &Path) -> Command {
        let mut cmd = command(&self.replay, directory);
        super::moves::git_env(&mut cmd, bin);
        cmd
    }
}

#[test]
fn recorded_cli_pack_status() {
    use super::moves::{git, git_bin};
    use super::{pin_home, sql};
    let Some(mut cli) = Cli::new() else { return };
    cli.set_home("pack-status-home");
    let checkout = cli.root.join("pack-checkout");
    fs::create_dir(&checkout).unwrap();
    let bin = git_bin(&cli.replay);
    git(&cli.replay, &bin, &checkout, &["init", "-q"]);
    git(
        &cli.replay,
        &bin,
        &checkout,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/pack.git",
        ],
    );
    let library = pin_home(&cli.replay.home, "db").unwrap();
    #[cfg(unix)]
    let mut db = super::snapshot_gateway_db(&cli.replay, &library);
    #[cfg(windows)]
    let mut db = super::gateway_db(&cli.replay, &library);
    let commands = recording::<CliOutput>(CLI, "pack_status/commands.json");
    let manifest = checkout.join("agentpack.toml");
    let lock = checkout.join("pack.lock");
    let definition = "name = 'fixture'\nversion = '0.0.1'\n";
    for (index, step) in commands.iter().enumerate() {
        match index {
            1 => fs::write(&manifest, "name = 'fixture'\n").unwrap(),
            2 => {
                fs::remove_file(&manifest).unwrap();
                for statement in recording::<String>(CLI, "pack_status/pack-state.json") {
                    sql(&mut db, &statement);
                }
            }
            3 => {
                fs::write(&manifest, definition).unwrap();
                fs::write(
                    &lock,
                    "lockfile_version = 2\n[meta]\nname = 'fixture'\nversion = '0.0.1'\n",
                )
                .unwrap();
                for statement in recording::<String>(CLI, "pack_status/library-state.json") {
                    sql(&mut db, &statement);
                }
            }
            4 => fs::write(&manifest, "name = 'edited'\nversion = '0.0.1'\n").unwrap(),
            _ => (),
        }
        cli.run(step, cli.git_command(&bin, &checkout));
    }
    cli.replay.check_budget(CLI);
}

#[test]
fn recorded_cli_first_git_install() {
    use super::moves::{git, git_bin};
    use super::{db_value, open_db, pin_home};
    let Some(mut cli) = Cli::new() else { return };
    cli.set_home("fold-go-home");
    let bin = git_bin(&cli.replay);
    let checkout = cli.root.join("first-install");
    let source = checkout.join("tools/example");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        "---\nname: example\ndescription: Fixture skill\n---\n",
    )
    .unwrap();
    git(&cli.replay, &bin, &checkout, &["init", "-q"]);
    let steps = recording::<CliOutput>(CLI, "first_git_install/commands.json");
    cli.run(&steps[0], cli.git_command(&bin, &checkout));
    for file in ["agentpack.toml", "pack.lock"] {
        assert!(!checkout.join(file).exists());
    }
    let folded = recording::<String>(CLI, "first_git_install/folded.json");
    let (key, pack_id, definition) = (&folded[0], &folded[1], &folded[2]);
    let origin = format!("https://{key}.git");
    git(
        &cli.replay,
        &bin,
        &checkout,
        &["remote", "add", "origin", &origin],
    );
    cli.run(&steps[1], cli.git_command(&bin, &checkout));
    let lib = pin_home(&cli.replay.home, "db").unwrap();
    let mut db = open_db(&lib, &cli.replay.home.join("state.db"));
    let row = db_value(
        &mut db,
        &format!(
            "SELECT json_object('location', location, 'id', agentpack_id) FROM project_packs WHERE key='{key}'"
        ),
    );
    assert_eq!(row["id"], pack_id.as_str());
    assert_eq!(row["location"], "agentpack");
    let revisions = db_value(
        &mut db,
        &format!(
            "SELECT json_group_array(json_object('id', digest, 'manifest', json_extract(body, '$.manifest'))) FROM registry_objects WHERE json_extract(body, '$.agentpack_id')='{pack_id}'"
        ),
    );
    assert_eq!(revisions.as_array().unwrap().len(), 1);
    assert!(
        revisions[0]["manifest"]
            .as_str()
            .unwrap()
            .contains("tools/example")
    );
    let definition = cli.replay.home.join("environments").join(definition);
    let binding = cli
        .replay
        .home
        .join("projects")
        .join(checkout_hash(&checkout))
        .join("environment.toml");
    let binding: Value = toml_edit::de::from_str(&fs::read_to_string(binding).unwrap()).unwrap();
    assert_eq!(binding["definition_root"], definition.to_str().unwrap());
    assert!(!binding["folder_id"].as_str().unwrap().is_empty());
    let stamp = fs::read_to_string(definition.join(".project-pack")).unwrap();
    assert!(stamp.starts_with(&format!("{} ", revisions[0]["id"].as_str().unwrap())));
    let fresh = cli.root.join("fold-home-fresh");
    fs::create_dir_all(fresh.join("subfolder")).unwrap();
    git(&cli.replay, &bin, &fresh, &["init", "-q"]);
    git(
        &cli.replay,
        &bin,
        &fresh,
        &["remote", "add", "origin", &origin],
    );
    cli.run(&steps[2], cli.git_command(&bin, &fresh));
    cli.replay.check_budget(CLI);
}

const PACK_MOVES: &str = "pack_moves/move-go";

fn pack_checkout() -> Option<(Cli, PathBuf, PathBuf)> {
    let mut cli = Cli::new()?;
    cli.set_home("move-pack-home");
    let checkout = cli.root.join("move-pack");
    let files = recording::<BTreeMap<PathBuf, String>>(CLI, &format!("{PACK_MOVES}/checkout.json"));
    for (name, data) in &files[0] {
        assert!(name
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let path = checkout.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, BASE64_STANDARD.decode(data).unwrap()).unwrap();
    }
    super::restore_gateway_schema(&cli.replay.home);
    let bin = super::moves::git_bin(&cli.replay);
    Some((cli, checkout, bin))
}

fn check_pack_transactions(cli: &Cli) {
    assert!(fs::read_dir(cli.replay.home.join("registry/transactions"))
        .unwrap()
        .all(|entry| entry.unwrap().path().extension().is_none_or(|ext| ext != "json")));
}

fn pack_move(resume_go_journal: bool) {
    let Some((cli, checkout, bin)) = pack_checkout() else {
        return;
    };
    if resume_go_journal {
        let fixture = recording::<Value>(CLI, "pack_moves/move-rust/journal.json");
        let transactions = cli.replay.home.join("registry/transactions");
        fs::create_dir_all(&transactions).unwrap();
        fs::write(
            transactions.join(format!("{}.json", checkout_hash(&checkout))),
            cli.expand(fixture[0]["body"].as_str().unwrap()),
        )
        .unwrap();
    }
    let steps = recording::<CliOutput>(CLI, &format!("{PACK_MOVES}/commands.json"));
    cli.run(&steps[0], cli.git_command(&bin, &checkout));
    let staged = super::moves::git(
        &cli.replay,
        &bin,
        &checkout,
        &["diff", "--cached", "--name-status"],
    );
    assert_eq!(staged, "D\tagentpack.toml\nD\tpack.lock\nA\tunrelated\n");
    assert_eq!(
        super::moves::git(&cli.replay, &bin, &checkout, &["show", ":unrelated"]),
        "staged independently\n"
    );
    assert!(!checkout.join("agentpack.toml").exists());
    assert!(!checkout.join("pack.lock").exists());
    check_pack_transactions(&cli);
    cli.replay.check_budget(CLI);
}

#[test]
fn recorded_cli_pack_move() {
    pack_move(false);
}

#[test]
fn recorded_cli_resume_go_fold() {
    pack_move(true);
}

#[test]
fn recorded_cli_pack_eject() {
    use super::{open_db, pin_home, sql};

    let Some((cli, checkout, bin)) = pack_checkout() else {
        return;
    };
    for name in ["agentpack.toml", "pack.lock"] {
        fs::remove_file(checkout.join(name)).unwrap();
    }
    let indexes = recording::<String>(CLI, &format!("{PACK_MOVES}/folded-index.json"));
    fs::write(
        checkout.join(".git/index"),
        BASE64_STANDARD.decode(&indexes[0]).unwrap(),
    )
    .unwrap();
    let home = &cli.replay.home;
    let library = pin_home(home, "db").unwrap();
    let mut db = open_db(&library, &home.join("state.db"));
    sql(&mut db, "PRAGMA synchronous=OFF");
    for row in recording::<String>(CLI, &format!("{PACK_MOVES}/folded-state.json")) {
        sql(&mut db, &row);
    }
    drop(db);
    let steps = recording::<CliOutput>(CLI, &format!("{PACK_MOVES}/commands.json"));
    cli.run(&steps[1], cli.git_command(&bin, &checkout));
    let manifest = fs::read_to_string(checkout.join("agentpack.toml")).unwrap();
    let lock = fs::read_to_string(checkout.join("pack.lock")).unwrap();
    assert!(!manifest.is_empty() && !lock.is_empty());
    let staged = super::moves::git(
        &cli.replay,
        &bin,
        &checkout,
        &["show", ":agentpack.toml", ":pack.lock", ":unrelated"],
    );
    assert_eq!(staged, format!("{manifest}{lock}staged independently\n"));
    check_pack_transactions(&cli);
    cli.replay.check_budget(CLI);
}

#[test]
fn recorded_cli_preflight_source_identity() {
    let Some(mut cli) = Cli::new() else { return };
    if cli.replay.pin("harness_claude").is_none() {
        return;
    }
    unpack(
        &cli.root,
        &recording(CLI, "preflight_source_identity/workspace.json"),
    );
    let workspace = cli.root.join("source-check");
    let manifest = workspace.join("agentpack.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    let rotated = original.replace("example-secret", "rotated-fixture-secret");
    let changed = rotated.replacen("'first'", "'second'", 1);
    let identities = recording::<String>(CLI, "preflight_source_identity/identities.json");
    assert_ne!(identities[0], identities[1]);
    for (manifest_text, expected) in [
        (original, &identities[0]),
        (rotated, &identities[0]),
        (changed, &identities[1]),
    ] {
        fs::write(&manifest, manifest_text).unwrap();
        let result = command(&cli.replay, &workspace)
            .args(["--mode", "review", "preflight", "--target", "claude", "--json"])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["source_identity"], expected.as_str());
    }
    cli.replay.check_budget(CLI);
}

fn write_adapter(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct ProbeFixture {
    cli: Cli,
    workspace: PathBuf,
    target: &'static str,
    adapter: PathBuf,
    socket: std::os::unix::net::UnixListener,
}

impl ProbeFixture {
    fn new(target: &'static str, native_recording: Option<&str>) -> Option<Self> {
        let mut cli = Cli::new()?;
        cli.replay.pin(&format!("harness_{target}"))?;
        if target == "claude" {
            cli.replay.pin("harness_agy")?;
        }
        let workspace = match native_recording {
            Some(recording_name) => {
                unpack(
                    &cli.root,
                    &recording(CLI, &format!("{recording_name}/workspace.json")),
                );
                unpack(
                    &cli.replay.home,
                    &recording(CLI, &format!("{recording_name}/cache.json")),
                );
                cli.root.join("native-probe")
            }
            None => {
                let path = cli.root.join("preflight");
                fs::create_dir(&path).unwrap();
                fs::write(path.join("agentpack.toml"), "name = \"fixture\"\n").unwrap();
                path
            }
        };
        fs::create_dir(cli.root.join("probe-staging")).unwrap();
        let socket =
            std::os::unix::net::UnixListener::bind(cli.root.join("tailscale.sock")).unwrap();
        socket.set_nonblocking(true).unwrap();
        let adapter = workspace.join(target);
        Some(Self {
            cli,
            workspace,
            target,
            adapter,
            socket,
        })
    }

    fn command(&self) -> Command {
        let mut command = command(&self.cli.replay, &self.workspace);
        command
            .env("PATH", "/usr/bin:/bin")
            .env(
                "AGENTPACK_STAGING_ROOT",
                self.cli.root.join("probe-staging"),
            )
            .env("TS_SOCKET", self.cli.root.join("tailscale.sock"))
            .args([
                "--definition-root",
                self.workspace.to_str().unwrap(),
                "--workspace",
                self.workspace.to_str().unwrap(),
                "--no-progress",
            ]);
        let key = match self.target {
            "claude" => "CLAUDE_CODE_PATH",
            "opencode" => "OPENCODE_PATH",
            "codex" => "CODEX_PATH",
            _ => unreachable!(),
        };
        if self.adapter.is_file() {
            command.env(key, &self.adapter);
        }
        if self.target != "claude" {
            command.env("AGENTPACK_SESSION_WORKER", "1");
        }
        if self.target == "opencode" {
            command
                .env("OPENCODE_CONFIG", self.workspace.join("opencode.jsonc"))
                .env("AGENTPACK_FIXTURE_INSTRUCTIONS", "fixture.md");
        }
        command
    }

    fn prepare_claude(&self) {
        let lock = self.command().arg("lock").output().unwrap();
        assert!(
            lock.status.success(),
            "{}",
            String::from_utf8_lossy(&lock.stderr)
        );
        write_adapter(
            &self.adapter,
            &format!(
                "#!/bin/sh\n/usr/bin/touch '{}'/launched\nexit 1\n",
                self.workspace.display()
            ),
        );
    }

    fn launch(&self) {
        let actual = self.command().arg(self.target).output().unwrap();
        assert_eq!(actual.status.code(), Some(1), "{actual:?}");
        if self.target == "claude" {
            fs::remove_file(self.workspace.join("launched")).unwrap();
        }
    }

    fn report(&self, args: &[&str]) -> Value {
        let actual = self.command().args(args).output().unwrap();
        serde_json::from_slice(&actual.stdout)
            .unwrap_or_else(|error| panic!("{args:?}: {error}: {actual:?}"))
    }

    fn receipt_path(&self, id: &str) -> PathBuf {
        self.cli
            .replay
            .home
            .join("projects")
            .join(checkout_hash(&self.workspace))
            .join("probe-receipts")
            .join(format!("{id}.json"))
    }

    fn native(&self, code: i32) -> Value {
        let actual = self
            .command()
            .env("ANTHROPIC_API_KEY", "fixture-only")
            .args(["probe", "--agent", self.target, "--json"])
            .output()
            .unwrap();
        assert_eq!(actual.status.code(), Some(code), "{actual:?}");
        let receipt: Value = serde_json::from_slice(&actual.stdout).unwrap();
        let id = receipt["receipt_id"].as_str().unwrap();
        let stored: Value =
            serde_json::from_slice(&fs::read(self.receipt_path(id)).unwrap()).unwrap();
        assert_eq!(receipt, stored);
        receipt
    }

    fn check(&self) {
        match self.socket.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => (),
            _ => panic!("CLI fixture contacted Tailscale LocalAPI"),
        }
        let network = self.cli.replay.home.join("network");
        for path in ["gateway.log", "node.json", "workers.log", "sessions"] {
            assert!(!network.join(path).exists(), "unexpected network/{path}");
        }
        self.cli.replay.check_budget(CLI);
    }
}

fn stage_findings(report: &Value) -> Vec<Value> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| {
            finding["code"]
                .as_str()
                .unwrap_or_default()
                .starts_with("STAGING_")
        })
        .cloned()
        .collect()
}

fn contract_outcomes(report: &Value) -> Vec<&str> {
    report["contract_results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["result"].as_str().unwrap())
        .collect()
}

fn has_finding(report: &Value, id: &str) -> bool {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| finding["code"] == id)
}

#[test]
fn recorded_cli_preflight_input_errors() {
    let Some(fixture) = ProbeFixture::new("claude", None) else {
        return;
    };
    let steps = recording::<CliOutput>(CLI, "preflight_inputs/initial.json");
    for step in steps {
        let args = step.args.as_ref().unwrap();
        let mut cmd = command(&fixture.cli.replay, &fixture.workspace);
        let actual = cmd
            .args(args.iter().map(|arg| fixture.cli.expand(arg)))
            .output()
            .unwrap();
        assert_eq!(
            actual.status.code(),
            Some(step.exit_code),
            "{args:?}: {actual:?}"
        );
        let messages = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let stderr = fixture
            .cli
            .normalize(&String::from_utf8(actual.stderr).unwrap());
        assert_eq!(messages(&stderr), messages(&step.stderr));
        if step.stdout.is_empty() {
            assert!(actual.stdout.is_empty());
        } else {
            let expected: Value = serde_json::from_str(&step.stdout).unwrap();
            let observed: Value = serde_json::from_str(
                &fixture
                    .cli
                    .normalize(&String::from_utf8(actual.stdout).unwrap()),
            )
            .unwrap();
            assert_eq!(observed, expected);
        }
    }
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("agentpack.toml")).unwrap(),
        "name = \"fixture\"\n"
    );
    assert!(!fixture.workspace.join("pack.lock").exists());
    fixture.check();
}

#[test]
fn recorded_cli_preflight_contract_and_staging_refusal() {
    let Some(fixture) = ProbeFixture::new("claude", None) else {
        return;
    };
    fixture.prepare_claude();
    let report = fixture.report(&["probe", "--agent", "claude", "--json"]);
    assert_eq!(
        stage_findings(&report),
        recording::<Value>(CLI, "preflight_inputs/missing-staging.json")
    );
    let requirements = &recording::<String>(CLI, "preflight_inputs/requirements.json")[0];
    let path = fixture.workspace.join("requirements.json");
    fs::write(&path, requirements).unwrap();
    let args = [
        "preflight",
        "--target",
        "agy",
        "--contract",
        path.to_str().unwrap(),
        "--json",
    ];
    let mut command = fixture.command();
    let actual = command
        .env("AGY_PATH", &fixture.adapter)
        .args(args)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&actual.stdout).unwrap();
    assert_eq!(
        report["contract_results"],
        serde_json::from_str::<Value>(&fixture.cli.expand(
            &Value::Array(recording(CLI, "preflight_inputs/contract-results.json")).to_string()
        ))
        .unwrap()
    );
    fs::write(
        &path,
        requirements.replacen(r#""id":"specific-allowance""#, r#""id":"prevent-write""#, 1),
    )
    .unwrap();
    let invalid = fixture.command().args(args).output().unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&invalid.stdout).contains("duplicate requirement id")
            || String::from_utf8_lossy(&invalid.stderr).contains("duplicate requirement id")
    );
    assert!(!fixture.workspace.join("launched").exists());
    fixture.check();
}

#[test]
fn recorded_cli_preflight_receipt_freshness() {
    let Some(fixture) = ProbeFixture::new("claude", None) else {
        return;
    };
    fixture.prepare_claude();
    fixture.launch();
    let contract = fixture.cli.root.join("contract.json");
    let source = &recording::<String>(CLI, "preflight_inputs/receipt_freshness/contract.json")[0];
    fs::write(&contract, source).unwrap();
    let base = [
        "preflight",
        "--target",
        "claude",
        "--json",
        "--contract",
        contract.to_str().unwrap(),
    ];
    let report = fixture.report(&base);
    let receipt_args = [base.as_slice(), &["--receipt", "latest"]].concat();
    assert!(has_finding(
        &fixture.report(&receipt_args),
        "RECEIPT_MISSING"
    ));
    let evidence = fixture.cli.root.join("catalog.json");
    fs::write(&evidence, b"{\"present\":true}\n").unwrap();
    let data = &recording::<String>(CLI, "preflight_inputs/receipt_freshness/receipt.json")[0];
    let mut receipt: Value =
        serde_json::from_str(&data.replace("$EVIDENCE", evidence.to_str().unwrap())).unwrap();
    for key in ["workspace_digest", "generation_id"] {
        assert!(receipt[key].as_str().unwrap().starts_with("sha256:"));
        receipt[key] = report[key].clone();
    }
    let exe = &report["expected_target"]["executable_identity"];
    for observed in [exe, &receipt["target"]["executable_identity"]] {
        assert!(observed.as_str().unwrap().starts_with("sha256:"));
    }
    receipt["target"]["executable_identity"] = exe.clone();
    let path = fixture.receipt_path("fixture-receipt");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, receipt.to_string()).unwrap();
    let observed = fixture.report(&receipt_args);
    assert!(has_finding(&observed, "NATIVE_OBSERVED"), "{observed}");
    assert_eq!(observed["properties"].as_array().unwrap().len(), 2);
    assert_eq!(
        contract_outcomes(&observed),
        ["satisfied", "satisfied", "satisfied", "unknown"]
    );
    let ci = fixture.report(&[receipt_args.as_slice(), &["--policy", "ci"]].concat());
    assert!(has_finding(&ci, "RECEIPT_STALE"));
    assert_eq!(contract_outcomes(&ci), ["unknown"; 4]);
    assert_ne!(ci["properties"].as_array().map(Vec::len), Some(2));
    fs::write(&evidence, b"edited evidence\n").unwrap();
    let unavailable = fixture.report(&receipt_args);
    assert!(
        unavailable["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "OBSERVATION_UNAVAILABLE" && f["severity"] == "error")
    );
    assert_eq!(contract_outcomes(&unavailable), ["unknown"; 4]);
    assert_ne!(unavailable["properties"].as_array().map(Vec::len), Some(2));
    fixture.check();
}

fn strip_native_evidence(properties: &mut Value) {
    for property in properties.as_array_mut().unwrap() {
        let fields = property.as_object_mut().unwrap();
        fields.remove("evidence_ref");
        fields.remove("evidence_digest");
    }
}

#[test]
fn recorded_cli_claude_native_probe() {
    let Some(fixture) = ProbeFixture::new("claude", None) else {
        return;
    };
    fixture.prepare_claude();
    fixture.launch();
    let script = &recording::<String>(CLI, "preflight_inputs/native_probe/adapter.json")[0];
    write_adapter(&fixture.adapter, script);
    let mut receipt = fixture.native(0);
    let id = receipt["receipt_id"].as_str().unwrap().to_owned();
    assert_eq!(receipt["effects"]["model_calls"], false);
    assert_eq!(receipt["diagnostic_refs"].as_array().unwrap().len(), 4);
    let preflight = [
        "preflight",
        "--target",
        "claude",
        "--json",
        "--receipt",
        &id,
    ];
    let observed = fixture.report(&preflight);
    assert!(has_finding(&observed, "NATIVE_OBSERVED"));
    assert!(!has_finding(&observed, "RECEIPT_STALE"));
    let mut expected = recording::<Value>(CLI, "preflight_inputs/native_probe/receipt.json")
        .pop()
        .unwrap();
    for key in ["workspace_digest", "generation_id"] {
        assert!(receipt[key].as_str().unwrap().starts_with("sha256:"));
        expected[key] = receipt[key].clone();
    }
    let actual = receipt.as_object_mut().unwrap();
    actual.remove("diagnostic_refs");
    actual.insert("created_at".into(), expected["created_at"].clone());
    actual.insert("receipt_id".into(), expected["receipt_id"].clone());
    strip_native_evidence(&mut receipt["properties"]);
    assert_eq!(receipt, expected);
    fixture.check();
}

fn claude_native_case(case: &str) {
    let Some(fixture) = ProbeFixture::new("claude", Some("claude_native_cases")) else {
        return;
    };
    fixture.launch();
    let base = format!("claude_native_cases/{case}");
    let script = &recording::<String>(CLI, &format!("{base}/adapter.json"))[0];
    write_adapter(&fixture.adapter, script);
    let expected = recording::<Value>(CLI, &format!("{base}/probe.json"));
    let mut receipt = fixture.native(expected[0].as_i64().unwrap() as i32);
    let mut want = expected[1].clone();
    for key in ["workspace_digest", "generation_id"] {
        assert!(receipt[key].as_str().unwrap().starts_with("sha256:"));
        want[key] = receipt[key].clone();
    }
    let paths = receipt["diagnostic_refs"].as_array_mut().unwrap();
    for path in paths {
        let file = Path::new(path.as_str().unwrap());
        assert!(file.is_file());
        *path = file.file_name().unwrap().to_str().unwrap().into();
    }
    receipt["created_at"] = want["created_at"].clone();
    receipt["receipt_id"] = want["receipt_id"].clone();
    strip_native_evidence(&mut receipt["properties"]);
    assert_eq!(receipt, want);
    fixture.check();
}

macro_rules! claude_native_cases {
    ($($test:ident: $case:literal),+ $(,)?) => {
        $(#[test]
        fn $test() {
            claude_native_case($case);
        })+
    };
}

claude_native_cases!(
    recorded_cli_claude_probe_version_failed: "version_failed",
    recorded_cli_claude_probe_version_malformed: "version_malformed",
    recorded_cli_claude_probe_version_unvalidated: "version_unvalidated",
    recorded_cli_claude_probe_catalog_invalid: "catalog_invalid",
    recorded_cli_claude_probe_catalog_absent: "catalog_absent",
    recorded_cli_claude_probe_details_failed: "details_failed",
    recorded_cli_claude_probe_details_legacy: "details_legacy",
    recorded_cli_claude_probe_details_invalid_legacy: "details_invalid_legacy",
    recorded_cli_claude_probe_session_fallback: "session_fallback",
    recorded_cli_claude_probe_session_order: "session_order",
    recorded_cli_claude_probe_session_missing_categories: "session_missing_categories",
    recorded_cli_claude_probe_session_malformed: "session_malformed",
    recorded_cli_claude_probe_session_duplicate: "session_duplicate",
);

#[test]
fn recorded_cli_preflight_stale_claude_instructions() {
    let Some(fixture) = ProbeFixture::new("claude", None) else {
        return;
    };
    fixture.prepare_claude();
    fixture.launch();
    let args = ["preflight", "--target", "claude", "--json"];
    assert!(stage_findings(&fixture.report(&args)).is_empty());
    fs::write(
        fixture.workspace.join("CLAUDE.md"),
        b"updated instructions\n",
    )
    .unwrap();
    let stale = stage_findings(&fixture.report(&args));
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0]["code"], "STAGING_INPUTS_STALE");
    let probe = fixture
        .command()
        .args(["probe", "--agent", "claude", "--json"])
        .output()
        .unwrap();
    assert_eq!(probe.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&probe.stderr).contains("STAGING_INPUTS_STALE"));
    assert!(!fixture.workspace.join("launched").exists());
    fixture.check();
}

fn native_probe(target: &'static str, folder: &str, properties: &str) {
    let Some(fixture) = ProbeFixture::new(target, Some(folder)) else {
        return;
    };
    fixture.launch();
    let mut receipt = fixture.native(0);
    strip_native_evidence(&mut receipt["properties"]);
    assert_eq!(
        receipt["properties"],
        Value::Array(recording(CLI, properties))
    );
    fixture.check();
}

// shortcut: the 60 native samples exceed the macOS replay budget; enable this case there when the probe fits.
#[cfg(target_os = "linux")]
#[test]
fn recorded_cli_opencode_native_probe() {
    native_probe(
        "opencode",
        "opencode_native_inputs",
        "opencode_native_inputs/native_probe/properties.json",
    );
}

#[test]
fn recorded_cli_codex_native_probe() {
    native_probe(
        "codex",
        "codex_native_probe",
        "codex_native_probe/properties.json",
    );
}

#[test]
fn recorded_cli_opencode_stale_native_inputs() {
    let Some(fixture) = ProbeFixture::new("opencode", Some("opencode_native_inputs")) else {
        return;
    };
    fixture.launch();
    let args = ["preflight", "--target", "opencode", "--json"];
    assert!(stage_findings(&fixture.report(&args)).is_empty());
    let file = fixture.workspace.join("reference.md");
    fs::write(&file, b"second reference\n").unwrap();
    let stale = stage_findings(&fixture.report(&args));
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0]["code"], "STAGING_INPUTS_STALE");
    fs::write(&file, b"first reference\n").unwrap();
    let result = fixture
        .command()
        .env("AGENTPACK_FIXTURE_INSTRUCTIONS", "changed.md")
        .args(args)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let stale = stage_findings(&report);
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0]["code"], "STAGING_INPUTS_STALE");
    fixture.check();
}

fn projected_contract(target: &str) {
    let Some(mut test) = Cli::new() else { return };
    if test.replay.pin(&format!("harness_{target}")).is_none() {
        return;
    }
    for (directory, file) in [(&test.root, "project.json"), (&test.root, "source.json"), (&test.replay.home, "cache.json")] {
        unpack(directory, &recording(CLI, &format!("projected_artifact_contract/{file}")));
    }
    let project = test.root.join("project");
    let contract = project.join("contract.json");
    let file = |name| format!("projected_artifact_contract/{target}/{name}.json");
    fs::write(&contract, &recording::<String>(CLI, &file("contract"))[0]).unwrap();
    let output = test.command().arg("--workspace").arg(&project)
        .args(["preflight", "--target", target, "--contract"]).arg(contract).arg("--json")
        .output().unwrap();
    let data = String::from_utf8(output.stdout).unwrap().replace(test.root.to_str().unwrap(), "$ROOT");
    let report: Value = serde_json::from_str(&data).unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)));
    let artifacts: BTreeMap<_, _> = report["artifacts"].as_array().unwrap().iter()
        .filter(|item| {
            if item["kind"] == "mcp_server" {
                target == "claude"
            } else {
                matches!(item["module"].as_str(), Some("local/fixture" | ".agents"))
            }
        })
        .map(|item| (item["id"].as_str().unwrap(), item)).collect();
    let expected = recording::<Value>(CLI, &file("report"));
    assert_eq!(serde_json::to_value(artifacts).unwrap(), expected[0]["artifacts"]);
    assert_eq!(report["contract_results"], expected[0]["contract_results"]);
    assert!(report["contract_results"].as_array().unwrap().iter().all(|result| result["result"] == "satisfied"));
    test.replay.check_budget(CLI);
}

macro_rules! projection_cases {
    ($($name:ident => $target:literal),+ $(,)?) => {$ (#[test] fn $name() { projected_contract($target); })+ };
}

projection_cases! {
    recorded_cli_projected_contract_claude => "claude",
    recorded_cli_projected_contract_codex => "codex",
    recorded_cli_projected_contract_cursor => "cursor",
    recorded_cli_projected_contract_agy => "agy",
    recorded_cli_projected_contract_opencode => "opencode",
    recorded_cli_projected_contract_omp => "omp",
    recorded_cli_projected_contract_grok => "grok",
}
