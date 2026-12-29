use super::fake_server::FakeServer;
use super::integration_staging::{TreeFile, unpack};
use crate::{Replay, fs};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tiny_http::Response;

#[path = "integration_cli_frozen.rs"]
mod frozen;

const CLI: &str = "CLI contract";

const PACKAGE_COLUMNS: &str = "MODULE\tKIND\tSCOPE\tSELECTOR\tCOMMIT\n";

fn input(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/inputs")
        .join(name)
}

fn input_text(name: &str) -> String {
    fs::read_to_string(input(name)).unwrap()
}

fn unpack_input(root: &Path, name: &str) {
    let files: Vec<TreeFile> = serde_json::from_slice(&fs::read(input(name)).unwrap()).unwrap();
    unpack(root, &files);
}

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn run(mut command: Command, args: &[&str], code: i32) -> Output {
    let output = command.args(args).output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    output
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

fn success(command: Command, args: &[&str], expected: &str) {
    let output = run(command, args, 0);
    assert_eq!(stdout(&output), expected, "{args:?}");
    assert_eq!(stderr(&output), "", "{args:?}");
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
    assert_eq!(actual["target"], "cursor");
    assert_eq!(
        actual["expected_target"],
        json!({
            "adapter": "cursor",
            "executable_identity": "sha256:275239824e00e61b0a220e61a41791c7e9b4bd726f8b0c27077a338f8131c9dc",
        })
    );
    assert_eq!(
        actual["capabilities"],
        json!({
            "agy": "workspace-write: writes .agents/plugins/agentpack-bundle",
            "claude": "external: uses --plugin-dir and --settings; no workspace overlay",
            "codex": "external-home: uses CODEX_HOME; native project instructions may still apply",
            "cursor": "workspace-write: writes .cursor/agents when agent artifacts exist",
            "grok": "external-home: uses GROK_HOME; also reads real ~/.claude and ~/.grok",
            "omp": "external: uses --plugin-dir; native profile, settings and credentials remain in place",
            "opencode": "external: uses OPENCODE_CONFIG_DIR; no workspace overlay",
        })
    );
    assert_eq!(
        actual["inheritance"],
        json!([
            "credentials, remote MCP services, npm/npx installs, and model answers stay outside the portable closure",
            "Cursor fake HOME bridges user cli-config/mcp, seeds ~/.cursor/skills, and may write .cursor/agents in the workspace",
        ])
    );
    replay.check_budget(CLI);
}

#[test]
fn recorded_cli_frontend_01() {
    let replay = Replay::new();
    let cmd = || command(&replay, replay.root());
    for (args, expected) in [
        (
            &["--proxy", "init"][..],
            "ERROR --Proxy is only supported with `agentpack claude`.",
        ),
        (
            &["fffffffff"],
            "ERROR Unknown command \"fffffffff\" for \"agentpack\". Try --help for usage.",
        ),
        (
            &["init", "--version"],
            "ERROR Flag needs an argument: --version. Try --help for usage.",
        ),
    ] {
        let output = run(cmd(), args, 2);
        assert_eq!(stdout(&output), "");
        assert_eq!(words(stderr(&output)), expected);
    }
    for (args, expected) in [
        (
            &["__complete", "mcp", "add", "--u"][..],
            "--url\tremote server URL (instead of --command) (URL)\n:4\n",
        ),
        (
            &["__complete", "mo"],
            "mode\tManage project-local staging modes\n:4\n",
        ),
        (
            &["__completeNoDesc", "co"],
            "codex\ncompletion\nconfig\n:4\n",
        ),
    ] {
        let output = run(cmd(), args, 0);
        assert_eq!(stdout(&output), expected);
        assert_eq!(
            stderr(&output),
            "Completion ended with directive: ShellCompDirectiveNoFileComp\n"
        );
    }
    let help = run(cmd(), &["mcp", "add", "--help"], 0);
    success(cmd(), &["help", "mcp", "add"], stdout(&help));
    assert!(stdout(&help).contains("Add or replace an MCP server"));
    assert!(!replay.home.join("state.db").exists());
    assert!(!replay.root().join("agentpack.toml").exists());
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

struct Cli {
    replay: Replay,
    root: PathBuf,
    project: PathBuf,
}

impl Cli {
    fn new() -> Option<Self> {
        let mut replay = Replay::new();
        replay.pin("pm")?;
        replay.pin("db")?;
        let root = replay.root().canonicalize().unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        Some(Self {
            replay,
            root,
            project,
        })
    }

    fn set_home(&mut self, name: &str) {
        let home = self.root.join(name);
        fs::create_dir(&home).unwrap();
        self.replay.home = home;
    }

    fn command(&self) -> Command {
        command(&self.replay, &self.project)
    }

    fn expand(&self, text: &str) -> String {
        text.replace("$ROOT", self.root.to_str().unwrap())
    }

    fn normalize(&self, text: &str) -> String {
        text.replace(self.root.to_str().unwrap(), "$ROOT")
    }

    fn exact(&self, command: Command, args: &[&str], code: i32, out: &str, err: &str) {
        let relocated: Vec<_> = args.iter().map(|arg| self.expand(arg)).collect();
        let args: Vec<_> = relocated.iter().map(String::as_str).collect();
        let output = run(command, &args, code);
        assert_eq!(self.normalize(stdout(&output)), out, "{args:?} stdout");
        let observed = self.normalize(stderr(&output));
        if code != 0 {
            assert_eq!(words(&observed), words(err), "{args:?} stderr");
        } else {
            assert_eq!(observed, err, "{args:?} stderr");
        }
    }

    fn read_definition(&self, name: &str) -> String {
        fs::read_to_string(self.project.join(name)).unwrap()
    }
}

fn write(root: &Path, path: &str, body: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, body).unwrap();
}

#[test]
fn recorded_integration_cli_definition_bytes() {
    let Some(test) = Cli::new() else { return };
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
    let check = |args: &[&str], code, out: &str, err: &str| {
        let mut cmd = test.command();
        cmd.env("npm_config_registry", &origin).arg("--no-progress");
        test.exact(cmd, args, code, out, &err.replace("$NPM", &origin));
    };
    let read = |file| test.read_definition(file);
    let initial = concat!(
        "# Agentpack project manifest — direct dependencies only. Run `agentpack lock` to refresh pack.lock.\n\n",
        "name = \"fixture\"\nversion = \"1.2.3\"\n\n[dependencies]\n# \"github.com/owner/repo/path\" = {}\n",
    );
    let meta = "\n[meta]\nname = 'fixture'\nversion = '1.2.3'\n";
    let initial_lock = format!("lockfile_version = 2\n{meta}");
    let check_files = |manifest: &str, lock: &str| {
        assert_eq!(read("agentpack.toml"), manifest);
        assert_eq!(read("pack.lock"), lock);
    };
    check(
        &["init", "--name", "fixture", "--version", "1.2.3"],
        0,
        "Initializing agentpack…\nCreated $ROOT/project/agentpack.toml and $ROOT/project/pack.lock\n",
        "",
    );
    check_files(initial, &initial_lock);
    check(
        &["init", "--name", "exists"],
        1,
        "Initializing agentpack…\n",
        "ERROR Create manifest $ROOT/project/agentpack.toml: open $ROOT/project/agentpack.toml: file exists.",
    );
    check_files(initial, &initial_lock);
    check(
        &["add", "invalid", "--plugin", "fixture"],
        1,
        "Adding: plugin fixture of marketplace invalid\n",
        "ERROR --Plugin needs a marketplace repository as owner/repo[@ref], got \"invalid\".",
    );
    check_files(initial, &initial_lock);

    check(
        &["add", "./fixture"],
        0,
        "Adding: ./fixture\nRecorded fixture in agentpack.toml and refreshed pack.lock.\n",
        "",
    );
    let with_package = initial.replace(
        "[dependencies]\n",
        "[dependencies]\nfixture = { path = \"fixture\" }\n",
    );
    let base_lock = format!("lockfile_version = 3\n{meta}");
    let package_lock = base_lock.clone()
        + &fixture_package(
            &test.project.join("fixture"),
            "f84b88c92872a6059d82902bc2c795a450f7415b",
            "f414074eb5175b2e90c45be55d2ebdf75fecf56c9f4fc86065d1951e28dd7ad9",
        );
    check_files(&with_package, &package_lock);
    let listed = format!("{PACKAGE_COLUMNS}fixture\tskill\tdirect\tpath:fixture\tf84b88c92872\n");
    let wrote_lock = "Wrote $ROOT/project/pack.lock (1 package(s)).\n";
    for (args, out) in [
        (
            &["lock", "--update", "--allow-unpinned-mcp"][..],
            wrote_lock,
        ),
        (&["list"], &listed),
        (&["list", "--quiet"], ""),
        (
            &[
                "--project-root",
                "$ROOT/project",
                "list",
                "--workspace",
                "$ROOT/project",
                "--definition-root",
                "$ROOT/project",
            ],
            &listed,
        ),
        (
            &["update", "fixture"],
            "Updated fixture and refreshed $ROOT/project/pack.lock.\n",
        ),
        (
            &["update"],
            "Updated floating dependencies and refreshed $ROOT/project/pack.lock (1 package(s)).\n",
        ),
        (
            &["mode", "list"],
            "default: base=all, enable=0, disable=0\n",
        ),
    ] {
        check(args, 0, out, "");
        check_files(&with_package, &package_lock);
    }

    let updated = "Updated mode \"release\".\n";
    let disable = "disable = [\"package:fixture\"]\n";
    let enable = "enable = [\"package-path:fixture:SKILL.md\"]\n";
    for (args, mode) in [
        (
            &["mode", "create", "release"][..],
            "base = \"all\"\n".to_owned(),
        ),
        (
            &["mode", "disable", "release", "package:fixture"],
            format!("base = \"all\"\n{disable}"),
        ),
        (
            &["mode", "enable", "release", "package-path:fixture:SKILL.md"],
            format!("base = \"all\"\n{enable}{disable}"),
        ),
        (
            &["mode", "base", "release", "none"],
            format!("base = \"none\"\n{enable}{disable}"),
        ),
    ] {
        check(args, 0, updated, "");
        check_files(
            &format!("{with_package}\n[modes.release]\n{mode}"),
            &package_lock,
        );
    }
    let with_mode = format!("{with_package}\n[modes.release]\nbase = \"none\"\n{enable}{disable}");
    check(
        &["mode", "show", "release"],
        0,
        "mode: release\nbase: none\nenable: [\"package-path:fixture:SKILL.md\"]\ndisable: [\"package:fixture\"]\n",
        "",
    );
    check_files(&with_mode, &package_lock);
    check(
        &["sync", "--dry-run", "--mode", "release"],
        0,
        &dry_run(1, 0),
        "",
    );
    check_files(&with_mode, &package_lock);

    let local = (
        "local",
        r#"{ command = "cat", args = ["--help"], env = { A = "B" } }"#,
    );
    let remote = (
        "remote",
        r#"{ type = "http", url = "https://example.test/mcp", headers = { X-Test = "fixture" } }"#,
    );
    let npm = (
        "npm",
        r#"{ command = "bunx", args = ["@agentpack/fixture@latest"] }"#,
    );
    let unpinned = (
        "unpinned",
        r#"{ command = "bunx", args = ["other@latest"] }"#,
    );
    let missing = (
        "missing",
        r#"{ command = "bunx", args = ["missing@latest"] }"#,
    );
    let definitions = |manifest: &str, lock: &str, servers: &[(&str, &str)], pins: &[&str]| {
        let mut manifest = format!("{manifest}\n[mcp.servers]\n");
        for (name, body) in servers {
            manifest.push_str(&format!("{name} = {body}\n"));
        }
        let mut lock = lock.to_owned();
        for name in pins {
            lock.push_str(&mcp_pin(name, &origin));
        }
        check_files(&manifest, &lock);
    };
    let warning = |server, package| {
        format!(
            "warning: MCP server \"{server}\" recorded as unpinned (registry $NPM has no {package}@latest)\nwarning: MCP server(s) {server} are recorded as unpinned in pack.lock: what they run can change between launches\n"
        )
    };
    let mut servers = Vec::new();
    let mut pins = Vec::new();
    for (server, args, err) in [
        (
            local,
            &["--command", "cat", "--env", "A=B", "--", "--help"][..],
            String::new(),
        ),
        (
            remote,
            &[
                "--url",
                "https://example.test/mcp",
                "--header",
                "X-Test=fixture",
                "--type=http",
                "--allow-unpinned",
            ],
            String::new(),
        ),
        (
            npm,
            &["--command", "bunx", "--", "@agentpack/fixture@latest"],
            String::new(),
        ),
        (
            unpinned,
            &[
                "--command",
                "bunx",
                "--allow-unpinned",
                "--",
                "other@latest",
            ],
            warning("unpinned", "other"),
        ),
    ] {
        let name = server.0;
        check(
            &[&["mcp", "add", name], args].concat(),
            0,
            &format!("Added MCP server \"{name}\" to agentpack.toml\n"),
            &err,
        );
        servers.push(server);
        pins.push(name);
        pins.sort_unstable();
        definitions(&with_mode, &package_lock, &servers, &pins);
    }
    check(&["mcp", "remove", "unpinned"], 0, "", "");
    servers.pop();
    pins.pop();
    definitions(&with_mode, &package_lock, &servers, &pins);
    check(
        &[
            "mcp",
            "add",
            "missing",
            "--command",
            "bunx",
            "--",
            "missing@latest",
        ],
        1,
        "Added MCP server \"missing\" to agentpack.toml\n",
        "ERROR Cannot pin MCP server \"missing\" (npm package missing@latest): registry $NPM has no missing@latest; nothing was written to pack.lock; retry when the registry is reachable, or run `agentpack lock --allow-unpinned-mcp` to record this server as unpinned.",
    );
    servers.push(missing);
    definitions(&with_mode, &package_lock, &servers, &pins);
    check(
        &["lock", "--allow-unpinned-mcp"],
        0,
        wrote_lock,
        &warning("missing", "missing"),
    );
    pins.insert(1, "missing");
    definitions(&with_mode, &package_lock, &servers, &pins);
    check(
        &["mcp", "list"],
        0,
        concat!(
            "  local: cat --help [from manifest] (unpinnable)\n",
            "  missing: bunx missing@latest [from manifest] (unpinned)\n",
            "  npm: bunx @agentpack/fixture@latest [from manifest] (pinned @agentpack/fixture@1.2.3)\n",
            "  remote: https://example.test/mcp [from manifest] (unpinnable)\n",
        ),
        "",
    );
    definitions(&with_mode, &package_lock, &servers, &pins);
    for name in ["local", "missing", "npm"] {
        check(&["mcp", "remove", name], 0, "", "");
        servers.retain(|(server, _)| *server != name);
        pins.retain(|server| *server != name);
        definitions(&with_mode, &package_lock, &servers, &pins);
    }
    check(
        &["remove", "fixture"],
        0,
        "Removed fixture from $ROOT/project/agentpack.toml and refreshed $ROOT/project/pack.lock.\n",
        "",
    );
    check_files(
        &format!(
            "{initial}\n[mcp.servers]\n{} = {}\n\n[modes.release]\nbase = \"none\"\n",
            remote.0, remote.1
        ),
        &format!("{base_lock}{}", mcp_pin("remote", &origin)),
    );
    check(&["mode", "delete", "release"], 0, updated, "");
    definitions(initial, &base_lock, &servers, &pins);
    check(&["sync", "--dry-run"], 0, &dry_run(0, 0), "");
    definitions(initial, &base_lock, &servers, &pins);
    check(
        &["sync", "--verify-only"],
        1,
        "",
        "ERROR Cannot verify staging: no sync by this version of agentpack has recorded what it staged for mode \"default\"; run `agentpack sync` once.",
    );
    definitions(initial, &base_lock, &servers, &pins);
    test.replay.check_budget(CLI);
}

fn dry_run(skills: usize, plugins: usize) -> String {
    format!(
        "Dry-run: would sync {skills} skill(s), {plugins} plugin(s); 0 skill(s) shadowed by plugins (omitted from staging); no changes made.\n"
    )
}

fn fixture_package(source: &Path, commit: &str, digest: &str) -> String {
    let path = source.display();
    let key = sha256(format!("path:{path}\0{commit}"));
    format!(
        "\n[[packages]]\nmodule = 'fixture'\ndirect = true\nkind = 'skill'\nurl = 'file://{path}'\nowner = 'path'\nrepo = 'fixture'\ncommit = '{commit}'\ncache_key = '{key}'\ncontent_hash = 'sha256-tree-v2:{digest}'\n"
    )
}

fn mcp_pin(name: &str, origin: &str) -> String {
    let (launcher, status, digest, fields) = match name {
        "local" => (
            "command",
            "unpinnable",
            "bb6d274bb59bb878415288227ab25df87938c329a21630daa0a1722fbea492dd",
            "command = 'cat'\nreason = 'local command: agentpack does not manage what it runs'\n"
                .to_owned(),
        ),
        "remote" => (
            "remote",
            "unpinnable",
            "40b8ddade6b29c9fa6abc794a4702d1b30961ff85b294948ce22dc3c9211ffc3",
            "host = 'example.test'\nreason = 'remote server: the host decides what runs'\n"
                .to_owned(),
        ),
        "npm" => (
            "npm",
            "pinned",
            "6a6b883bc90df475e8bff3ed25480b11c709be6fa64e6492c18c9566c508ab1e",
            format!(
                "requested = '@agentpack/fixture@latest'\npackage = '@agentpack/fixture'\nversion = '1.2.3'\nintegrity = 'sha512-fixture'\nregistry = '{origin}'\n"
            ),
        ),
        "unpinned" | "missing" => {
            let (package, digest) = if name == "unpinned" {
                (
                    "other",
                    "0af9373f66caa3e62abc26672e7a6ea7540d1f1e40e3414ef7a62d4e971379d8",
                )
            } else {
                (
                    "missing",
                    "295bd4b18c6d2c59a51302ef6722b9283d270da0cc23d50653080c6784e213ef",
                )
            };
            (
                "npm",
                "unpinned",
                digest,
                format!(
                    "requested = '{package}@latest'\npackage = '{package}'\nregistry = '{origin}'\nallow_unpinned = true\nreason = 'the registry could not be asked at lock time'\n"
                ),
            )
        }
        _ => panic!("unexpected MCP server {name}"),
    };
    format!(
        "\n[[mcp_servers]]\nname = '{name}'\nsource = 'manifest'\nlauncher = '{launcher}'\nstatus = '{status}'\ndefinition = 'sha256:{digest}'\n{fields}"
    )
}

#[test]
fn recorded_integration_cli_eject_remove() {
    let Some(test) = Cli::new() else { return };
    let dir = test.root.join("eject");
    for name in [
        ".agentpack/eject/manifest.json",
        ".agentpack/eject/stage/fixture",
        ".claude/settings.json",
        ".claude/skills/demo/SKILL.md",
        ".codex/config.toml",
        ".mcp.json",
        "AGENTS.md",
        "agentpack.toml",
        "pack.lock",
    ] {
        fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        fs::copy(input(&format!("eject-removal/{name}")), dir.join(name)).unwrap();
    }
    test.exact(
        test.command(),
        &["--workspace", "$ROOT/eject", "eject", "--remove"],
        0,
        "Removed the eject: 2 file(s) and every setting it added.\n",
        "",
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
    let Some(test) = Cli::new() else { return };
    let project = test.root.join("staged-project");
    write(&project, "agentpack.toml", "name = \"drift\"\n");
    write(&project, "pack.lock", "lockfile_version = 2\n");
    let hash: String = Sha256::digest(project.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let stage_root = test.root.join("staging");
    let stages = stage_root.join("projects").join(&hash).join("modes");
    let inventory = &input_text("staging-drift/inventory.json");
    write(&stages, "default.current.lock", "");
    write(
        &test.replay.home.join("projects").join(hash),
        "staged-default.json",
        inventory,
    );
    let file = "grok/agentpack-bundle/skills/fixture/SKILL.md";
    for (i, generation) in ["default", "default-g-41"].iter().enumerate() {
        write(&stages.join(generation), file, "new");
        if i == 1 {
            fs::remove_dir_all(stages.join("default")).unwrap();
            write(&stages, "default.current", generation);
            write(&stages, &format!("{generation}.lease"), "");
            write(&stages.join(generation), ".staged.json", inventory);
        }
        let modified = stages.join(generation).join(file);
        let mut cmd = test.command();
        cmd.env("AGENTPACK_STAGING_ROOT", &stage_root);
        let output = run(
            cmd,
            &[
                "--workspace",
                project.to_str().unwrap(),
                "sync",
                "--verify-only",
            ],
            1,
        );
        assert!(output.stdout.is_empty());
        assert_eq!(
            words(stderr(&output)),
            format!(
                "staged tree does not match the last sync modified {} fix agentpack sync (rebuilds staging from the verified cache and reports what it replaced) ERROR Staged tree does not match the last sync: 1 file(s) differ.",
                modified.display(),
            )
        );
        assert_eq!(fs::read(modified).unwrap(), b"new");
    }
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_portable_environments() {
    let Some(mut test) = Cli::new() else { return };
    test.replay.home = test.root.join("portable-home");
    unpack_input(&test.root, "portable-environment/files.json");
    let cmd = |args: &[&str], out: &str| test.exact(test.command(), args, 0, out, "");
    let env = "$ROOT/portable-home/environments";
    let workspace = "workspace\t$ROOT/project\nagentpack_home\t$ROOT/portable-home\n";
    let portable = format!("{env}/portable-fixture");
    let imported = format!("{env}/imported");
    let bound = format!("Bound workspace $ROOT/project -> {portable}\n");
    let cleared = "Cleared environment binding for $ROOT/project\n";
    cmd(&["env", "list"], &format!("No environments under {env}\n"));
    cmd(&["env", "status"], &format!("{workspace}binding\t(none)\n"));
    cmd(
        &["env", "init", "--name", "Portable fixture"],
        &format!("Created external environment at {portable}\n"),
    );
    cmd(
        &[
            "env",
            "init",
            "--dir",
            "$ROOT/external-definition",
            "--from",
            "$ROOT/project",
        ],
        "Created external environment at $ROOT/external-definition\n",
    );
    cmd(
        &[
            "env",
            "use",
            "Portable fixture",
            "--project",
            "$ROOT/project",
        ],
        &bound,
    );
    cmd(
        &["env", "status"],
        &format!("{workspace}environment\tportable-fixture\ndefinition_root\t{portable}\n"),
    );
    cmd(&["list"], PACKAGE_COLUMNS);
    cmd(&["env", "unuse"], cleared);
    cmd(
        &[
            "env",
            "bind",
            "portable-fixture",
            "--project",
            "$ROOT/project",
        ],
        &bound,
    );
    cmd(&["list", "--env", "portable-fixture"], PACKAGE_COLUMNS);
    cmd(
        &[
            "env",
            "export",
            "$ROOT/portable.bundle",
            "--from",
            "portable-fixture",
        ],
        &format!(
            "Exported {portable} -> $ROOT/portable.bundle\nIncludes manifest, unchanged lock, optional contract and checksums; excludes cache, bindings, receipts, auth and history. Review definitions before sharing.\n"
        ),
    );
    cmd(
        &[
            "env",
            "import",
            "$ROOT/portable.bundle",
            "--name",
            "imported",
        ],
        &format!("Imported bundle into {imported}\n"),
    );
    cmd(
        &["env", "list"],
        &format!("NAME\tPATH\nimported\t{imported}\nportable-fixture\t{portable}\n"),
    );
    cmd(&["env", "unuse"], cleared);

    let bundle = input("portable-environment/portable.go.bundle");
    let restored = test.root.join("go-round-trip");
    run(
        test.command(),
        &[
            "env",
            "import",
            bundle.to_str().unwrap(),
            "--dir",
            restored.to_str().unwrap(),
        ],
        0,
    );
    use std::io::Read;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        fs::File::open(bundle).unwrap(),
    ));
    let mut checked = 0;
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().into_owned();
        if [Path::new("agentpack.toml"), Path::new("pack.lock")].contains(&name.as_path()) {
            let mut expected = Vec::new();
            entry.read_to_end(&mut expected).unwrap();
            for path in [&restored, &test.replay.home.join("environments/imported")] {
                assert_eq!(fs::read(path.join(&name)).unwrap(), expected);
            }
            assert_eq!(
                fs::read(test.root.join("external-definition").join(&name)).unwrap(),
                fs::read(test.project.join(&name)).unwrap()
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 2);
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_reconcile_skills() {
    let Some(test) = Cli::new() else { return };
    let skill = input_text("reconcile-skills/SKILL.md");
    write(&test.project, "agentpack.toml", "name = \"fixture\"\n");
    write(&test.project, "pack.lock", "lockfile_version = 2\n");
    write(&test.project, ".agents/skills/fixture/SKILL.md", &skill);
    let target = test.project.join(".claude/skills/fixture/SKILL.md");
    success(
        test.command(),
        &["extra", "sync-claude", "--dry-run"],
        "Would copy fixture: .agents/skills -> .claude/skills\nReconciled 1 skill(s); 0 already matched.\n",
    );
    assert!(!target.exists());
    success(
        test.command(),
        &["extra", "sync-claude"],
        "Copied fixture: .agents/skills -> .claude/skills\nReconciled 1 skill(s); 0 already matched.\n",
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), skill);
    success(
        test.command(),
        &["extra", "sync-claude"],
        ".claude/skills and .agents/skills already match (1 skill(s)).\n",
    );
    assert_eq!(fs::read_to_string(target).unwrap(), skill);
    test.replay.check_budget(CLI);
}

#[test]
fn recorded_integration_cli_receipt_commands() {
    let Some(test) = Cli::new() else { return };
    for name in ["left.json", "right.json"] {
        fs::copy(
            input(&format!("receipt-comparison/{name}")),
            test.root.join(name),
        )
        .unwrap();
    }
    let compare = ["config", "compare", "$ROOT/left.json", "$ROOT/right.json"];
    let delta = "skills|native_catalog|/private/fixture|present: true vs false";
    test.exact(
        test.command(),
        &compare,
        0,
        &format!("compare compatible=true left=fixture-0 right=fixture-1\ndelta\t{delta}\n"),
        "",
    );
    test.exact(test.command(), &[compare.as_slice(), &["--json"]].concat(), 0,
        &format!("{}\n", format_args!(r#"{{"compatible":true,"left_id":"fixture-0","right_id":"fixture-1","deltas":["{delta}"]}}"#)), "");
    test.exact(
        test.command(),
        &["config", "compare", "latest", "$ROOT/right.json"],
        5,
        "",
        "ERROR No successful current-format probe receipt; run probe.",
    );
    test.exact(
        test.command(),
        &["support", "export", "$ROOT/left.json"],
        2,
        "",
        "ERROR Support export requires --output PATH.",
    );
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
    assert_eq!(capsule["adapter"], "codex");
    assert_eq!(capsule["native_version"], "1.2.3");
    assert_eq!(capsule["overall_status"], "ready");
    assert_eq!(capsule["schema_version"], 1);
    assert_eq!(
        capsule["scope"],
        "local-diagnostic; no credentials; paths pseudonymized"
    );
    assert_eq!(capsule["mode"], "<mode>");
    assert_eq!(capsule["receipt_id"], "<receipt>");
    assert_eq!(
        capsule["notes"],
        json!([
            "Private names and absolute paths are redacted.",
            "This is not a signed attestation.",
            "Do not upload automatically; review before sharing.",
        ])
    );
    assert_eq!(
        capsule["properties"],
        json!([{
            "artifact_id": "<private>", "category": "skills", "evidence": "observed",
            "method": "<method>", "property": "present", "scope": "native_catalog", "value": true,
        }])
    );
    assert_eq!(capsule.as_object().unwrap().len(), 9);
    test.replay.check_budget(CLI);
}

fn checkout_hash(checkout: &Path) -> String {
    Sha256::digest(checkout.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn successful_pack_command(cli: &Cli, bin: &Path, checkout: &Path, args: &[&str]) -> String {
    let mut command = command(&cli.replay, checkout);
    super::git::git_env(&mut command, bin);
    let output = command.args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn recorded_cli_first_git_install() {
    use super::git::{git, git_bin};

    let Some(cli) = Cli::new() else { return };
    let bin = git_bin(&cli.replay);
    let checkout = &cli.project;
    git(&cli.replay, &bin, checkout, &["init", "-q"]);
    let origin = "https://github.com/fixture/fold.git";
    git(
        &cli.replay,
        &bin,
        checkout,
        &["remote", "add", "origin", origin],
    );
    write(
        checkout,
        "tools/example/SKILL.md",
        "---\nname: example\ndescription: Fixture skill\n---\n",
    );
    assert_eq!(
        successful_pack_command(&cli, &bin, checkout, &["--quiet", "add", "./tools/example"]),
        ""
    );
    for file in ["agentpack.toml", "pack.lock"] {
        assert!(!checkout.join(file).exists());
    }
    let definition = cli
        .replay
        .home
        .join("environments/pack-github-com-fixture-fold-f6ee46c4d6bbb94f");
    assert_eq!(
        successful_pack_command(&cli, &bin, checkout, &["pack"]),
        format!(
            "Key: github.com/fixture/fold\nLocation: agentpack (folded)\nDefinition root: {}\nCheckouts:\n  {}\n",
            definition.display(),
            checkout.display()
        )
    );
    let packages = successful_pack_command(&cli, &bin, checkout, &["list"]);
    assert!(
        packages.starts_with(PACKAGE_COLUMNS) && packages.contains("example"),
        "{packages}"
    );
    let manifest = fs::read_to_string(definition.join("agentpack.toml")).unwrap();
    assert!(manifest.contains("tools/example"));
    assert!(definition.join("pack.lock").is_file());
    assert!(definition.join(".project-pack").is_file());
    let binding = cli
        .replay
        .home
        .join("projects")
        .join(checkout_hash(checkout))
        .join("environment.toml");
    let config: Value = toml_edit::de::from_str(&fs::read_to_string(binding).unwrap()).unwrap();
    assert_eq!(config["definition_root"], definition.to_str().unwrap());
    assert!(!config["folder_id"].as_str().unwrap().is_empty());
    let fresh = cli.root.join("fold-home-fresh");
    fs::create_dir_all(fresh.join("subfolder")).unwrap();
    git(&cli.replay, &bin, &fresh, &["init", "-q"]);
    git(
        &cli.replay,
        &bin,
        &fresh,
        &["remote", "add", "origin", origin],
    );
    assert_eq!(
        successful_pack_command(&cli, &bin, &fresh.join("subfolder"), &["--quiet", "list"]),
        ""
    );
    assert_eq!(
        successful_pack_command(&cli, &bin, &fresh.join("subfolder"), &["list"]),
        packages
    );
    assert!(!cli.replay.home.join("state.db").exists());
    cli.replay.check_budget(CLI);
}

#[test]
fn recorded_cli_pack_fold_and_eject() {
    use super::git::{git, git_bin};

    let Some(cli) = Cli::new() else { return };
    let bin = git_bin(&cli.replay);
    let checkout = &cli.project;
    git(&cli.replay, &bin, checkout, &["init", "-q"]);
    git(
        &cli.replay,
        &bin,
        checkout,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/pack.git",
        ],
    );
    let pack_status = |location, definition| {
        format!(
            "Key: github.com/fixture/pack\nLocation: {location}\nDefinition root: {definition}\nCheckouts:\n  {}\n",
            checkout.display()
        )
    };
    assert_eq!(
        successful_pack_command(&cli, &bin, checkout, &["pack"]),
        pack_status("none (none)", "")
    );
    let manifest = "name = 'fixture'
version = '0.0.1'
";
    let lock = "lockfile_version = 2
[meta]
name = 'fixture'
version = '0.0.1'
";
    write(checkout, "agentpack.toml", manifest);
    write(checkout, "pack.lock", lock);
    assert_eq!(
        successful_pack_command(&cli, &bin, checkout, &["pack"]),
        pack_status("repo (ejected)", checkout.to_str().unwrap())
    );
    git(
        &cli.replay,
        &bin,
        checkout,
        &["add", "agentpack.toml", "pack.lock"],
    );
    git(
        &cli.replay,
        &bin,
        checkout,
        &["-c", "commit.gpgsign=false", "commit", "-qm", "Baseline"],
    );
    write(
        checkout,
        "unrelated",
        "staged independently
",
    );
    git(&cli.replay, &bin, checkout, &["add", "unrelated"]);
    write(
        checkout,
        "unrelated",
        "working tree edit
",
    );

    let mirror = cli
        .replay
        .home
        .join("environments/pack-github-com-fixture-pack-dac12e0ef4dff2db");
    for (action, staged) in [
        (
            "fold",
            "D	agentpack.toml
D	pack.lock
A	unrelated
",
        ),
        (
            "eject",
            "A	unrelated
",
        ),
    ] {
        let status = successful_pack_command(&cli, &bin, checkout, &["pack", action]);
        let (location, definition) = if action == "fold" {
            ("agentpack (folded)", mirror.as_path())
        } else {
            ("repo (ejected)", checkout.as_path())
        };
        assert_eq!(status, pack_status(location, definition.to_str().unwrap()));
        assert_eq!(
            successful_pack_command(&cli, &bin, checkout, &["pack"]),
            status
        );
        assert_eq!(
            fs::read_to_string(mirror.join("agentpack.toml")).unwrap(),
            manifest
        );
        assert_eq!(fs::read_to_string(mirror.join("pack.lock")).unwrap(), lock);
        let transactions = cli.replay.home.join("registry/transactions");
        assert!(fs::read_dir(transactions).unwrap().all(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .is_none_or(|ext| ext != "json")
        }));
        assert_eq!(
            git(
                &cli.replay,
                &bin,
                checkout,
                &["diff", "--cached", "--name-status"]
            ),
            staged
        );
        assert_eq!(
            git(&cli.replay, &bin, checkout, &["show", ":unrelated"]),
            "staged independently
"
        );
        assert_eq!(
            fs::read_to_string(checkout.join("unrelated")).unwrap(),
            "working tree edit
"
        );
        for path in ["agentpack.toml", "pack.lock"] {
            assert_eq!(checkout.join(path).exists(), action == "eject");
        }
    }
    assert_eq!(
        fs::read_to_string(checkout.join("agentpack.toml")).unwrap(),
        manifest
    );
    assert_eq!(
        fs::read_to_string(checkout.join("pack.lock")).unwrap(),
        lock
    );
    cli.replay.check_budget(CLI);
}

#[test]
fn recorded_cli_preflight_source_identity() {
    let Some(mut cli) = Cli::new() else { return };
    if cli.replay.pin("harness_claude").is_none() {
        return;
    }
    unpack_input(&cli.root, "source-identity/workspace.json");
    let workspace = cli.root.join("source-check");
    let manifest = workspace.join("agentpack.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    let rotated = original.replace("example-secret", "rotated-fixture-secret");
    let changed = rotated.replacen("'first'", "'second'", 1);
    let first = "sha256-source-v1:8b2ad2df5f676257d3a8ece081bdae3796d39dda96bef905185f080cf95343fb";
    let second =
        "sha256-source-v1:9dbfcac17548c2b88819827a2dfebd3ddca930c9cfe298d3aedb26e15d43fd61";
    for (manifest_text, expected) in [(original, first), (rotated, first), (changed, second)] {
        fs::write(&manifest, manifest_text).unwrap();
        let result = command(&cli.replay, &workspace)
            .args([
                "--mode",
                "review",
                "preflight",
                "--target",
                "claude",
                "--json",
            ])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["source_identity"], expected);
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
    fn new(target: &'static str, input_group: Option<&str>) -> Option<Self> {
        let mut cli = Cli::new()?;
        cli.replay.pin(&format!("harness_{target}"))?;
        if target == "claude" {
            cli.replay.pin("harness_agy")?;
        }
        let workspace = match input_group {
            Some(group) => {
                unpack_input(&cli.root, &format!("{group}/workspace.json"));
                unpack_input(&cli.replay.home, &format!("{group}/cache.json"));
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
    let missing_lock = "read lockfile $ROOT/preflight/pack.lock: open $ROOT/preflight/pack.lock: no such file or directory";
    for (args, code, message, diagnostic) in [
        (
            &["preflight", "--policy", "bogus", "--json"][..],
            2,
            "unknown preflight policy \"bogus\" (want local or ci)",
            "Unknown preflight policy \"bogus\" (want local or ci)",
        ),
        (
            &["preflight", "--target", "bogus", "--json"],
            2,
            "unknown harness target \"bogus\"",
            "Unknown harness target \"bogus\"",
        ),
        (
            &["preflight", "extra", "--json"],
            2,
            "unexpected arguments: extra",
            "Unexpected arguments: extra",
        ),
        (
            &["preflight", "--json"],
            5,
            missing_lock,
            "Read lockfile $ROOT/preflight/pack.lock: open $ROOT/preflight/pack.lock: no such file or directory",
        ),
        (
            &["probe"],
            2,
            "",
            "Probe requires --agent claude|codex|opencode",
        ),
        (
            &["probe", "--target", "cursor"],
            2,
            "",
            "Probe currently supports claude, codex and opencode only (got cursor)",
        ),
        (
            &["probe", "--agent", "claude", "extra"],
            2,
            "",
            "Unexpected arguments: extra",
        ),
        (
            &["probe", "--policy", "bogus", "--agent", "claude"],
            2,
            "",
            "Unknown preflight policy \"bogus\" (want local or ci)",
        ),
        (
            &["probe", "--agent", "claude", "--json"],
            5,
            "",
            "Read lockfile $ROOT/preflight/pack.lock: open $ROOT/preflight/pack.lock: no such file or directory",
        ),
    ] {
        let root = fixture.workspace.to_str().unwrap();
        let mut cmd = command(&fixture.cli.replay, &fixture.workspace);
        cmd.args(["--definition-root", root, "--workspace", root]);
        let actual = run(cmd, args, code);
        assert_eq!(
            words(&fixture.cli.normalize(stderr(&actual))),
            format!("ERROR {diagnostic}.")
        );
        if message.is_empty() {
            assert!(actual.stdout.is_empty());
        } else {
            let report: Value = serde_json::from_slice(&actual.stdout).unwrap();
            assert_eq!(report["schema_version"], 1);
            assert_eq!(report["phase"], "preflight");
            assert_eq!(report["definition_root"], root);
            assert_eq!(report["workspace_root"], root);
            assert_eq!(report["overall_status"], "error");
            assert_eq!(report["ok"], false);
            assert_eq!(report["mode"], "");
            assert_eq!(report["policy"], "");
            assert_eq!(report["strict_external"], false);
            assert_eq!(report["expected_target"], json!({"adapter": ""}));
            for key in ["skills", "plugins", "shadowed"] {
                assert_eq!(report[key], 0);
            }
            assert_eq!(
                report["findings"],
                json!([{
                    "code": "PREFLIGHT_ERROR", "severity": "error", "evidence": "unknown",
                    "message": fixture.cli.expand(message),
                }])
            );
            assert_eq!(report.as_object().unwrap().len(), 14);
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
    let remedy = "run `agentpack sync` to materialize current inputs before probing";
    assert_eq!(
        stage_findings(&report),
        [
            json!({"code": "STAGING_INPUTS_UNKNOWN", "evidence": "unknown", "severity": "warning",
            "message": "no materialization input identity is recorded", "remedy": remedy}),
            json!({"code": "STAGING_NOT_RECORDED", "severity": "warning",
            "message": "no staged record for mode \"default\"", "remedy": remedy}),
        ]
    );
    let requirements = input_text("preflight-receipt/requirements.json");
    let path = fixture.workspace.join("requirements.json");
    fs::write(&path, &requirements).unwrap();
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
    let writes = format!(
        "planned workspace writes: {}",
        fixture
            .workspace
            .join(".agents/plugins/agentpack-bundle")
            .display()
    );
    assert_eq!(
        report["contract_results"],
        json!([
            {"requirement_id": "prevent-write", "result": "violated", "finding_code": "WORKSPACE_WRITE_REQUIRED", "message": writes},
            {"requirement_id": "specific-allowance", "result": "satisfied", "finding_code": "ALLOWED", "message": format!("scoped allowance accepted: {writes}")},
            {"requirement_id": "claude-only", "result": "not_applicable", "message": "target out of scope"},
            {"requirement_id": "skill-observed", "result": "unknown", "finding_code": "OBSERVATION_UNAVAILABLE", "message": "required property evidence is unavailable or incomplete"},
            {"requirement_id": "skill-absent", "result": "satisfied"},
            {"requirement_id": "skill-present", "result": "violated", "finding_code": "CONTRACT_MISMATCH", "message": "requirement \"skill-present\": property does not match present"},
        ])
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
    fs::copy(
        input("preflight-receipt/receipt_freshness/contract.json"),
        &contract,
    )
    .unwrap();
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
    let data = input_text("preflight-receipt/receipt_freshness/receipt.json");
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

const CONTROLLED: &str = "controlled_projection";
const SESSION: &str = "workspace_session";
const CATALOG: &str = "native_catalog";
const SESSION_INIT: &str = "session_init";
const BUNDLE: &str = "agentpack-bundle";
const ISOLATED_SKILLS: &str = "names observed in isolated plugin inventory; ambient user plugins and skills excluded; source bytes/digests not attributed by Claude";
const WORKSPACE_CATALOG: &str = "session started in the checkout with the staged bundle and an empty user home; user-level configuration excluded";

type Property<'a> = (&'a str, &'a str, &'a str, &'a str, Value, &'a str);

fn assert_properties(receipt: &Value, want: &[Property<'_>]) {
    let actual = receipt["properties"].as_array().unwrap();
    assert_eq!(actual.len(), want.len(), "{actual:?}");
    for (property, (scope, category, artifact, name, value, method)) in actual.iter().zip(want) {
        assert_eq!(&property["scope"], scope);
        assert_eq!(&property["category"], category);
        assert_eq!(property["artifact_id"].as_str().unwrap_or(""), *artifact);
        assert_eq!(&property["property"], name);
        assert_eq!(&property["value"], value, "{property}");
        let id_field = usize::from(!artifact.is_empty());
        if method.is_empty() {
            assert_eq!(property["evidence"], "unknown");
            assert_eq!(
                property["reason"],
                "Native interface does not attribute source bytes."
            );
            assert_eq!(property.as_object().unwrap().len(), 6 + id_field);
        } else {
            assert_eq!(&property["method"], method);
            assert_eq!(property["evidence"], "observed");
            let reference = &property["evidence_ref"];
            assert!(
                receipt["diagnostic_refs"]
                    .as_array()
                    .unwrap()
                    .contains(reference)
            );
            let bytes = fs::read(reference.as_str().unwrap()).unwrap();
            assert_eq!(
                property["evidence_digest"],
                format!("sha256:{}", sha256(bytes))
            );
            assert_eq!(property.as_object().unwrap().len(), 8 + id_field);
        }
    }
}

fn assert_coverage(receipt: &Value, want: &[(&str, &str, &str, &str)]) {
    let observed = receipt["coverage"].as_array().unwrap();
    assert_eq!(observed.len(), want.len(), "{observed:?}");
    for (entry, (scope, category, completeness, reason)) in observed.iter().zip(want) {
        assert_eq!(&entry["scope"], scope);
        assert_eq!(&entry["category"], category);
        assert_eq!(&entry["completeness"], completeness);
        assert_eq!(entry["reason"].as_str().unwrap_or(""), *reason);
    }
}

fn assert_diagnostics(receipt: &Value, expected: &[&str]) {
    use std::os::unix::fs::PermissionsExt;
    let refs = receipt["diagnostic_refs"].as_array().unwrap();
    assert_eq!(refs.len(), expected.len());
    for (item, filename) in refs.iter().zip(expected) {
        let path = Path::new(item.as_str().unwrap());
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), *filename);
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

fn assert_claude_receipt(
    receipt: &Value,
    script: &str,
    version: Option<&str>,
    source: &str,
    lock: &str,
    model_calls: bool,
) {
    assert_eq!(receipt.as_object().unwrap().len(), 18);
    assert!(!receipt["created_at"].as_str().unwrap().is_empty());
    assert!(!receipt["receipt_id"].as_str().unwrap().is_empty());
    assert_eq!(receipt["schema_version"], 1);
    assert_eq!(receipt["phase"], "probe");
    assert_eq!(receipt["mode"], "default");
    assert_eq!(receipt["source_id"], format!("sha256-source-v1:{source}"));
    assert_eq!(receipt["lock_digest"], format!("sha256:{lock}"));
    assert_eq!(
        receipt["policy_digest"],
        "sha256:81efc713020619d6783b7e73c179f38cbfadb4eb43a664f773d177caa7523ded"
    );
    for key in ["workspace_digest", "generation_id"] {
        assert!(receipt[key].as_str().unwrap().starts_with("sha256:"));
    }
    assert_eq!(receipt["target"]["adapter"], "claude");
    assert_eq!(
        receipt["target"]["adapter_revision"],
        "claude-observe-2026-10"
    );
    assert_eq!(receipt["target"]["capability_revision"], "claude-probe-v4");
    assert_eq!(
        receipt["target"]["executable_identity"],
        format!("sha256:{}", sha256(script))
    );
    assert_eq!(receipt["target"]["native_version"].as_str(), version);
    assert_eq!(
        receipt["effects"],
        json!({
            "model_calls": model_calls, "network": "not_measured",
            "write_scope": "managed_diagnostic_home; native_other_effects_unmeasured",
        })
    );
}

fn claude_catalog(present: bool) -> [Property<'static>; 2] {
    [
        (
            CONTROLLED,
            "plugin",
            "",
            "catalog_complete",
            true.into(),
            CATALOG,
        ),
        (
            CONTROLLED,
            "plugin",
            BUNDLE,
            "presence",
            present.into(),
            CATALOG,
        ),
    ]
}

fn assert_claude_finding(
    receipt: &Value,
    code: &str,
    severity: &str,
    message: &str,
    remedy: &str,
    evidence: &str,
) {
    let findings = receipt["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    let finding = &findings[0];
    assert_eq!(finding["code"], code);
    assert_eq!(finding["severity"], severity);
    assert_eq!(finding["target"], "claude");
    assert_eq!(finding["message"], message);
    assert_eq!(finding["evidence"], evidence);
    assert_eq!(finding["remedy"].as_str().unwrap_or(""), remedy);
    if !remedy.is_empty() {
        assert_eq!(finding["remediation"], json!({"message": remedy}));
    }
    if code == "OBSERVATION_UNAVAILABLE" {
        assert_eq!(
            finding["consequence"],
            "The required native evidence is unavailable or changed."
        );
        assert_eq!(finding["property"], "evidence");
    }
}

#[test]
fn recorded_cli_claude_native_probe() {
    let Some(fixture) = ProbeFixture::new("claude", None) else {
        return;
    };
    fixture.prepare_claude();
    fixture.launch();
    let script = input_text("claude-probe/success.sh");
    write_adapter(&fixture.adapter, &script);
    let receipt = fixture.native(0);
    assert_claude_receipt(
        &receipt,
        &script,
        Some("2.1.296 (Claude Code)"),
        "24729e52d6026204eee08f35f242cea38455048876b6b556e5c54a8b48859897",
        "4916bd07791170f4132ec5a81cbf403c590257ca3a0af8fd2f67f9c13b2ed51d",
        false,
    );
    assert_diagnostics(
        &receipt,
        &[
            "version.json",
            "plugin-list.json",
            "plugin-details.json",
            "session-init.json",
        ],
    );
    assert_coverage(
        &receipt,
        &[
            (CONTROLLED, "plugin", "complete", ""),
            (CONTROLLED, "skill", "partial", ISOLATED_SKILLS),
            (SESSION, "skill", "partial", WORKSPACE_CATALOG),
        ],
    );
    let skill = "agentpack-bundle/skills/fixture";
    let mut properties = claude_catalog(true).to_vec();
    properties.extend([
        (CONTROLLED, "skill", skill, "presence", true.into(), CATALOG),
        (CONTROLLED, "skill", skill, "source_digest", Value::Null, ""),
        (
            SESSION,
            "skill",
            skill,
            "presence",
            true.into(),
            SESSION_INIT,
        ),
        (
            SESSION,
            "skill",
            skill,
            "winner",
            "package".into(),
            SESSION_INIT,
        ),
    ]);
    assert_properties(&receipt, &properties);
    assert_eq!(receipt["findings"], json!([]));
    assert_eq!(receipt["overall_status"], "ready_with_warnings");
    assert_eq!(
        receipt["termination"],
        json!({"status": "completed", "native_exit_code": 0})
    );
    let observed = fixture.report(&[
        "preflight",
        "--target",
        "claude",
        "--json",
        "--receipt",
        receipt["receipt_id"].as_str().unwrap(),
    ]);
    assert!(has_finding(&observed, "NATIVE_OBSERVED"));
    assert!(!has_finding(&observed, "RECEIPT_STALE"));
    fixture.check();
}

fn claude_native_case(case: &str) {
    let Some(fixture) = ProbeFixture::new("claude", Some("claude-probe")) else {
        return;
    };
    fixture.launch();
    let script = input_text(&format!("claude-probe/{case}.sh"));
    write_adapter(&fixture.adapter, &script);
    let (exit, native_exit, termination, status, version) = match case {
        "version_failed" => (5, 9, "failed", "error", None),
        "version_malformed" => (5, 0, "failed", "error", None),
        "version_unvalidated" => (4, 0, "completed", "unknown", Some("2.2.0 (Claude Code)")),
        "catalog_invalid" => (4, 0, "completed", "unknown", Some("2.1.296")),
        "details_failed" => (4, 17, "failed", "unknown", Some("2.1.296")),
        "details_invalid_legacy" => (4, 0, "completed", "unknown", Some("2.1.295")),
        "details_legacy" => (0, 0, "completed", "ready_with_warnings", Some("2.1.295")),
        _ => (0, 0, "completed", "ready_with_warnings", Some("2.1.296")),
    };
    let receipt = fixture.native(exit);
    assert_claude_receipt(
        &receipt,
        &script,
        version,
        "3cdac4bb742a5d3d2c410ff22c59a8046d4d58b2d06a8ca7ef9d6f2053982b71",
        "2bdd60f5fa533252556c0026ebc957475e8d7531a58d2cf97e03ad93cfca0ba8",
        case == "session_fallback",
    );
    assert_eq!(
        receipt["termination"],
        json!({"status": termination, "native_exit_code": native_exit})
    );
    assert_eq!(receipt["overall_status"], status);
    let diagnostics: &[&str] = match case {
        "version_failed" | "version_malformed" | "version_unvalidated" => &["version.json"],
        "catalog_invalid" => &["version.json", "plugin-list.json"],
        "catalog_absent" => &["version.json", "plugin-list.json", "session-init.json"],
        "details_failed" | "details_legacy" | "details_invalid_legacy" => {
            &["version.json", "plugin-list.json", "plugin-details.json"]
        }
        _ => &[
            "version.json",
            "plugin-list.json",
            "plugin-details.json",
            "session-init.json",
        ],
    };
    assert_diagnostics(&receipt, diagnostics);

    let zeta = "agentpack-bundle/skills/zeta";
    let alpha = "agentpack-bundle/skills/alpha";
    let unknown = "unknown";
    let version_fix =
        "install claude or set CLAUDE_CODE_PATH; re-run agentpack probe --agent claude";
    let invalid_count = "native skill inventory count does not match names";
    let inventory_unreadable =
        "native skill inventory lists \"zeta\" twice (a command and a skill of the same name)";
    let finding = |code: &str, severity: &str, message: &str, remedy: &str, evidence: &str| {
        assert_claude_finding(&receipt, code, severity, message, remedy, evidence)
    };
    let mut coverage = Vec::new();
    let mut properties = Vec::new();
    match case {
        "version_failed" => finding(
            "PROBE_FAILED",
            "error",
            "Claude version probe failed: native probe exited with status 9",
            version_fix,
            unknown,
        ),
        "version_malformed" => finding(
            "PROBE_FAILED",
            "error",
            "Claude version probe returned an unexpected version format",
            version_fix,
            unknown,
        ),
        "version_unvalidated" => {
            coverage.push((
                CONTROLLED,
                "plugin",
                "none",
                "native version is outside validated parser coverage",
            ));
            finding(
                "OBSERVATION_UNAVAILABLE",
                "warning",
                "Claude native version is not validated: 2.2.0 (Claude Code)",
                "use the documented validated native version or validate and update parser fixtures",
                unknown,
            );
        }
        "catalog_invalid" => {
            coverage.push((
                CONTROLLED,
                "plugin",
                "partial",
                "plugin list JSON could not be parsed",
            ));
            finding(
                "OBSERVATION_PARTIAL",
                "error",
                "native plugin inventory schema is invalid or incomplete",
                "",
                unknown,
            );
        }
        "details_failed" => {
            properties.extend(claude_catalog(true));
            coverage.push((
                CONTROLLED,
                "skill",
                "partial",
                "plugin details failed; skill inventory incomplete",
            ));
            finding(
                "OBSERVATION_PARTIAL",
                "warning",
                "plugin present but skill inventory unavailable",
                "",
                unknown,
            );
        }
        "details_invalid_legacy" => {
            properties.extend(claude_catalog(true));
            coverage.push((CONTROLLED, "skill", "partial", invalid_count));
            finding("OBSERVATION_PARTIAL", "error", invalid_count, "", unknown);
        }
        "details_legacy" => {
            properties.extend(claude_catalog(true));
            coverage.extend([
                (CONTROLLED, "plugin", "complete", ""),
                (CONTROLLED, "skill", "partial", ISOLATED_SKILLS),
                (
                    SESSION,
                    "skill",
                    "none",
                    "session catalog parser is validated for 2.1.296 and later 2.1 releases",
                ),
            ]);
            assert_eq!(receipt["findings"], json!([]));
        }
        "catalog_absent"
        | "session_fallback"
        | "session_order"
        | "session_missing_categories"
        | "session_malformed"
        | "session_duplicate" => {
            properties.extend(claude_catalog(case != "catalog_absent"));
            match case {
                "catalog_absent" => {
                    coverage.extend([
                        (
                            CONTROLLED,
                            "plugin",
                            "complete",
                            "plugin list returned successfully; agentpack-bundle not present",
                        ),
                        (
                            CONTROLLED,
                            "skill",
                            "none",
                            "skill inventory requires a discovered plugin id",
                        ),
                    ]);
                    finding(
                        "OBSERVATION_UNAVAILABLE",
                        "warning",
                        "agentpack-bundle was not listed by the native plugin catalog",
                        "run agentpack sync then probe again with the staged Claude bundle",
                        "observed",
                    );
                }
                "session_fallback" => {
                    coverage.push((CONTROLLED, "skill", "partial", inventory_unreadable));
                    finding(
                        "OBSERVATION_PARTIAL",
                        "warning",
                        &format!(
                            "plugin inventory unreadable ({inventory_unreadable}); using the session catalog only"
                        ),
                        "",
                        unknown,
                    );
                }
                _ => {
                    coverage.extend([
                        (CONTROLLED, "plugin", "complete", ""),
                        (CONTROLLED, "skill", "partial", ISOLATED_SKILLS),
                    ]);
                    properties.extend([
                        (CONTROLLED, "skill", zeta, "presence", true.into(), CATALOG),
                        (CONTROLLED, "skill", zeta, "source_digest", Value::Null, ""),
                    ]);
                }
            }
            if let Some(reason) = match case {
                "session_malformed" => Some("native session init event is missing or malformed"),
                "session_duplicate" => {
                    Some("native session listing has an empty or duplicate name")
                }
                _ => None,
            } {
                coverage.push((SESSION, "skill", "none", reason));
                finding(
                    "OBSERVATION_PARTIAL",
                    "warning",
                    &format!("session catalog unavailable: {reason}"),
                    "",
                    unknown,
                );
            } else {
                coverage.push((SESSION, "skill", "partial", WORKSPACE_CATALOG));
                let session_skill = |id, present: bool| {
                    (
                        SESSION,
                        "skill",
                        id,
                        "presence",
                        present.into(),
                        SESSION_INIT,
                    )
                };
                if case == "session_missing_categories" {
                    properties.extend([session_skill(zeta, false), session_skill(alpha, false)]);
                    coverage.extend([
                        (
                            SESSION,
                            "command",
                            "none",
                            "the session init event carries no command listing",
                        ),
                        (
                            SESSION,
                            "agent",
                            "none",
                            "the session init event carries no agent listing",
                        ),
                    ]);
                } else {
                    let zeta_present = session_skill(zeta, true);
                    let winner = (
                        SESSION,
                        "skill",
                        zeta,
                        "winner",
                        "ambient".into(),
                        SESSION_INIT,
                    );
                    let alpha_absent = session_skill(alpha, false);
                    if case == "session_order" {
                        properties.extend([zeta_present, winner, alpha_absent]);
                    } else {
                        properties.extend([alpha_absent, zeta_present, winner]);
                    }
                    for (category, id) in [
                        ("command", "agentpack-bundle/commands/ship"),
                        ("agent", "agentpack-bundle/agents/helper"),
                    ] {
                        coverage.push((SESSION, category, "partial", WORKSPACE_CATALOG));
                        properties.extend([
                            (SESSION, category, id, "presence", true.into(), SESSION_INIT),
                            (
                                SESSION,
                                category,
                                id,
                                "winner",
                                "package".into(),
                                SESSION_INIT,
                            ),
                        ]);
                    }
                }
                if matches!(case, "session_order" | "session_missing_categories") {
                    assert_eq!(receipt["findings"], json!([]));
                }
            }
        }
        _ => panic!("unknown case {case}"),
    }
    assert_coverage(&receipt, &coverage);
    assert_properties(&receipt, &properties);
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

// shortcut: the 60 native samples exceed the macOS replay budget; enable this case there when the probe fits.
#[cfg(target_os = "linux")]
#[test]
fn recorded_cli_opencode_native_probe() {
    let Some(fixture) = ProbeFixture::new("opencode", Some("opencode-probe")) else {
        return;
    };
    fixture.launch();
    let receipt = fixture.native(0);
    assert_properties(
        &receipt,
        &[
            (
                SESSION,
                "runtime",
                "",
                "native_version",
                "1.17.11".into(),
                "opencode --version",
            ),
            (
                SESSION,
                "skill",
                "skills/fixture",
                "presence",
                true.into(),
                CATALOG,
            ),
            (
                SESSION,
                "skill",
                "skills/fixture",
                "winner",
                "package".into(),
                CATALOG,
            ),
        ],
    );
    fixture.check();
}

#[test]
fn recorded_cli_codex_native_probe() {
    let Some(fixture) = ProbeFixture::new("codex", Some("codex-probe")) else {
        return;
    };
    fixture.launch();
    let receipt = fixture.native(0);
    assert_properties(
        &receipt,
        &[
            (
                CONTROLLED,
                "runtime",
                "",
                "native_version",
                "codex-cli 0.159.2".into(),
                "codex --version",
            ),
            (
                CONTROLLED,
                "skill",
                "skills/fixture",
                "presence",
                true.into(),
                CATALOG,
            ),
            (
                SESSION,
                "skill",
                "skills/fixture",
                "presence",
                true.into(),
                CATALOG,
            ),
            (
                SESSION,
                "skill",
                "skills/fixture",
                "winner",
                "package".into(),
                CATALOG,
            ),
        ],
    );
    fixture.check();
}

#[test]
fn recorded_cli_opencode_stale_native_inputs() {
    let Some(fixture) = ProbeFixture::new("opencode", Some("opencode-probe")) else {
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

fn assert_artifact(
    artifact: &Value,
    id: &str,
    kind: &str,
    name: &str,
    module: &str,
    winner: &str,
    evidence: &str,
) {
    assert_eq!(
        artifact.as_object().unwrap().len(),
        6 + usize::from(!module.is_empty()) + usize::from(artifact.get("output_path").is_some())
    );
    assert_eq!(artifact["id"], id);
    assert_eq!(artifact["kind"], kind, "{id}");
    assert_eq!(artifact["name"], name, "{id}");
    assert_eq!(artifact["module"].as_str().unwrap_or(""), module, "{id}");
    assert_eq!(artifact["winner"], winner, "{id}");
    assert_eq!(artifact["evidence"], evidence, "{id}");
}

fn assert_projection(
    artifact: &Value,
    source: &Path,
    from: &str,
    path: &str,
    digest: Option<&str>,
    extras: Value,
) {
    let source_digest = sha256(fs::read(source).unwrap());
    let mut expected = extras.as_object().unwrap().clone();
    expected.insert("source_kind".into(), from.into());
    expected.insert(
        "source_digest".into(),
        format!("sha256:{source_digest}").into(),
    );
    if !path.is_empty() {
        expected.insert("output_path".into(), path.into());
        expected.insert(
            "rendered_digest".into(),
            format!("sha256:{}", digest.unwrap_or(&source_digest)).into(),
        );
    }
    assert_eq!(
        artifact["output_path"].as_str().unwrap_or(""),
        path,
        "{artifact}"
    );
    assert_eq!(
        artifact["properties"],
        Value::Object(expected),
        "{artifact}"
    );
}

fn projected_contract(target: &str) {
    let Some(mut test) = Cli::new() else { return };
    if test.replay.pin(&format!("harness_{target}")).is_none() {
        return;
    }
    for (directory, file) in [
        (&test.root, "project"),
        (&test.root, "source"),
        (&test.replay.home, "cache"),
    ] {
        unpack_input(directory, &format!("artifact-projection/{file}.json"));
    }
    let project = &test.project;
    let contract = project.join("contract.json");
    fs::copy(
        input(&format!("artifact-projection/{target}.json")),
        &contract,
    )
    .unwrap();
    let mut command = test.command();
    command.arg("--workspace").arg(project);
    let output = run(
        command,
        &[
            "preflight",
            "--target",
            target,
            "--contract",
            contract.to_str().unwrap(),
            "--json",
        ],
        5,
    );
    let report: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    assert_eq!(
        words(stderr(&output)),
        "ERROR Preflight operational failure."
    );
    assert!(has_finding(&report, "BINARY_MISSING"));
    let artifacts: BTreeMap<_, _> = report["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| {
            if item["kind"] == "mcp_server" {
                target == "claude"
            } else {
                matches!(item["module"].as_str(), Some("local/fixture" | ".agents"))
            }
        })
        .map(|item| (item["id"].as_str().unwrap(), item))
        .collect();
    assert_eq!(
        artifacts.len(),
        match target {
            "claude" => 12,
            "codex" => 9,
            _ => 6,
        }
    );
    let plugin = artifacts["local/fixture"];
    assert_artifact(
        plugin,
        "local/fixture",
        "plugin",
        "fixture",
        "local/fixture",
        "package",
        "declared",
    );
    assert_eq!(
        plugin["properties"],
        json!({
            "source_digest": "sha256-tree-v2:4f3b450e4f390f26aac2920aac0fce98f14cf34dc6477ab8c937702989d971b0",
        })
    );
    let generated = |source, name, from, kind, path, digest, extras| {
        let id = format!("local/fixture:{source}");
        let artifact = artifacts[id.as_str()];
        assert_artifact(
            artifact,
            &id,
            kind,
            name,
            "local/fixture",
            "package",
            "generated",
        );
        assert_projection(
            artifact,
            &test.root.join("source").join(source),
            from,
            path,
            digest,
            extras,
        );
    };
    let (native_digest, dropped) = if target == "agy" {
        (
            "cd1dd2e66975e51b7ad3ad9189e937854d0bdc4ed01896105152622c92324bb2",
            json!(["fixture-only", "license"]),
        )
    } else {
        (
            "8c3a55a037b88a3000f87b9570680f137c34f119aa0d3f16816507230adf1f00",
            json!(["fixture-only"]),
        )
    };
    generated(
        ".claude/skills/native-skill/SKILL.md",
        "native-skill",
        "skill",
        "skill",
        "skills/native-skill/SKILL.md",
        Some(native_digest),
        json!({"dropped_fields": dropped}),
    );
    let (kind, path, digest) = match target {
        "agy" => (
            "rule",
            "rules/review.md",
            "f2ce75e5cec775543686a014b48f80a80707579a8224e6c23738b4ee7c7e7edd",
        ),
        "cursor" | "omp" => (
            "rule",
            "rules/review.mdc",
            "2d858ee860d7cd4eed23bbde773af13f26c0366e81c29f4b65fc06447f9b7d8f",
        ),
        _ => (
            "skill",
            "skills/review/SKILL.md",
            "e87a020de5e3a7541c9942fa97dcb20d40b5a839145e9e1705bd27ed0e0b84dc",
        ),
    };
    generated(
        ".cursor/rules/review.mdc",
        "review",
        "rule",
        kind,
        path,
        Some(digest),
        json!({}),
    );
    let (kind, path, digest, extras) = match target {
        "codex" => (
            "skill",
            "skills/review-agent/SKILL.md",
            "176dc1fd86db4b5d670ebb29dc5e10af56b94e932c6ef5620fe3cbd2762d813e",
            json!({"additional_outputs": ["agents/review.toml"]}),
        ),
        "opencode" => (
            "agent",
            "agents/team/review.md",
            "dde90c8352c771ae240339c28499f73d747f89e5f8cd530f541e487c200e5461",
            json!({}),
        ),
        _ => (
            "agent",
            "agents/review.md",
            "dde90c8352c771ae240339c28499f73d747f89e5f8cd530f541e487c200e5461",
            json!({}),
        ),
    };
    generated(
        ".opencode/agents/team/review.md",
        "review",
        "agent",
        kind,
        path,
        Some(digest),
        extras,
    );
    let (kind, path, digest, extras) = match target {
        "claude" | "grok" => (
            "command",
            "commands/inspect.md",
            "fc98e273364ad0f0c398fecc7e0ef6b69b36235f3a02168011052ffa7a4e2056",
            json!({}),
        ),
        "cursor" => (
            "command",
            "commands/inspect.md",
            "40a2699c8384a280acca37663e4d8195c44dbcc1cc70277d3fff98bb5c83ddf9",
            json!({"dropped_fields": ["argument-hint", "arguments"]}),
        ),
        "codex" => (
            "skill",
            "skills/inspect/SKILL.md",
            "ca6e68023e770d919edd2ec3000f1be1a5f8865e9f6d5e3d8400e2310d89008c",
            json!({"dropped_fields": ["argument-hint", "arguments"]}),
        ),
        "agy" => (
            "skill",
            "skills/inspect/SKILL.md",
            "cd4c3d4d44e62e6977eb80c2b502cd25fb09a62dd44f7c6b3c90a5b44daa2f99",
            json!({"dropped_fields": ["allowed-tools", "argument-hint", "arguments"]}),
        ),
        _ => (
            "command",
            "commands/inspect.md",
            "5cd1525c8d0799bcb14e867d26bb6a64073a81e95c9310447c1f133c805ced8f",
            json!({"dropped_fields": ["argument-hint", "arguments"]}),
        ),
    };
    generated(
        "command-variants/inspect.md",
        "inspect",
        "command",
        kind,
        path,
        Some(digest),
        extras,
    );
    let (kind, path, digest, extras) = match target {
        "agy" => (
            "rule",
            "rules/scoped.md",
            "38be9808fec2b8cf3a9a2eaed6f2a9352692d1246cf01aae20adb0a43d6a42d3",
            json!({"dropped_fields": ["fixture-only", "license"]}),
        ),
        "cursor" | "omp" => (
            "rule",
            "rules/scoped.mdc",
            "a8cb1298e87c79a70583a0b27abbe69837b7e5c79542b9cc453a99d6f01f1641",
            json!({"dropped_fields": ["fixture-only", "license"]}),
        ),
        _ => (
            "skill",
            "skills/scoped/SKILL.md",
            "ae28d6cdb44d0d67370483487b624743b7adbc3b80b4678c288691dbb0f1136a",
            json!({"dropped_fields": ["fixture-only"], "scope_preserved": false}),
        ),
    };
    generated(
        "rules/scoped.mdc",
        "scoped",
        "rule",
        kind,
        path,
        Some(digest),
        extras,
    );
    let authored = |source, name, from, kind, path: &str, digest| {
        let id = format!(".agents:{source}:{target}");
        let artifact = artifacts[id.as_str()];
        let evidence = if path.is_empty() {
            "declared"
        } else {
            "generated"
        };
        let extras = if path.is_empty() {
            json!({"target": target, "native_source_path": format!(".agents/{source}")})
        } else {
            json!({"target": target})
        };
        assert_artifact(artifact, &id, kind, name, ".agents", "project", evidence);
        assert_projection(
            artifact,
            &project.join(".agents").join(source),
            from,
            path,
            digest,
            extras,
        );
    };
    if target == "claude" {
        for (source, name, kind, path) in [
            (
                "agents/team/project-review.md",
                "project-review",
                "agent",
                "agents/team/project-review.md",
            ),
            (
                "commands/project-check.md",
                "project-check",
                "command",
                "commands/project-check.md",
            ),
            (
                "rules/team/workspace.mdc",
                "workspace",
                "rule",
                "rules/dot-agents--team--workspace.mdc",
            ),
            (
                "skills/authored/SKILL.md",
                "authored",
                "skill",
                "skills/authored/SKILL.md",
            ),
        ] {
            authored(source, name, kind, kind, path, None);
        }
        let authored_mcp = artifacts["mcp:authored:claude"];
        assert_artifact(
            authored_mcp,
            "mcp:authored:claude",
            "mcp_server",
            "authored",
            "",
            ".agents",
            "generated",
        );
        assert_eq!(
            authored_mcp["properties"],
            json!({"source": ".agents", "target": "claude"})
        );
        let service = artifacts["mcp:service:claude"];
        assert_artifact(
            service,
            "mcp:service:claude",
            "mcp_server",
            "service",
            "local/fixture",
            "plugin",
            "generated",
        );
        assert_eq!(
            service["properties"],
            json!({"source": "plugin", "target": "claude",
                "dropped_fields": ["a working directory (cwd)"],
                "warnings": ["MCP server service: Claude Code has no setting for a working directory (cwd); the server is staged for it without it"],
            })
        );
    } else if target == "codex" {
        authored(
            "agents/team/project-review.md",
            "project-review",
            "agent",
            "skill",
            "skills/project-review/SKILL.md",
            Some("d26bdae84e9cefe83cd6314326ac26e439a9ab47a9c478a8440d11a8f6173799"),
        );
        authored(
            "commands/project-check.md",
            "project-check",
            "command",
            "skill",
            "skills/project-check/SKILL.md",
            Some("6ab79d3f150249c3598389348a93877d81ca2fbe5c0f4a426eef38a4fed6d7e6"),
        );
        authored(
            "skills/authored/SKILL.md",
            "authored",
            "skill",
            "skill",
            "",
            None,
        );
    }
    let requirements: Value = serde_json::from_slice(&fs::read(contract).unwrap()).unwrap();
    let expected: Vec<_> = requirements["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!({"requirement_id": r["id"], "result": "satisfied"}))
        .collect();
    assert_eq!(report["contract_results"], Value::Array(expected));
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
