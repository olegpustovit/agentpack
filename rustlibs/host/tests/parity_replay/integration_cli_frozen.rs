use super::super::super::{fs, recording};
use super::{CLI, Cli, CliOutput, command, unpack};
use base64::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

const FROZEN: &str = "full_frozen_staging";

fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> Vec<T> {
    recording(CLI, &format!("{FROZEN}/{name}.json"))
}

struct Frozen {
    cli: Cli,
    workspace: PathBuf,
    staging: PathBuf,
}

impl Frozen {
    fn new() -> Option<Self> {
        let mut cli = Cli::new()?;
        cli.set_home("go-stage-home");
        super::super::integration_projects::all_harnesses(&cli.replay.home)?;
        for tree in ["workspace", "source", "plugin-source", "rule-source"] {
            unpack(&cli.root, &fixture(tree));
        }
        for cache in ["cache-0", "cache-1"] {
            unpack(&cli.replay.home, &fixture(cache));
        }
        let workspace = cli.root.join("full-staging");
        let staging = cli.root.join("stage-root");
        fs::create_dir(&staging).unwrap();
        Some(Self {
            cli,
            workspace,
            staging,
        })
    }

    fn command(&self, mode: &str) -> Command {
        let mut cmd = command(&self.cli.replay, &self.workspace);
        cmd.env("PATH", "/usr/bin:/bin")
            .env("AGENTPACK_STAGING_ROOT", &self.staging)
            .env("OPENCODE_PATH", self.workspace.join("no-opencode"))
            .env("AGENTPACK_SESSION_WORKER", "1")
            .args(["--mode", mode, "--no-progress"]);
        cmd
    }

    fn success(&self, mode: &str, args: &[&str]) -> String {
        let actual = self.command(mode).args(args).output().unwrap();
        assert!(actual.status.success(), "{mode} {args:?}: {actual:?}");
        String::from_utf8(actual.stdout).unwrap()
    }

    fn lock(&self) -> String {
        fs::read_to_string(self.workspace.join("pack.lock")).unwrap()
    }

    fn stage(&self, mode: &str) -> PathBuf {
        let modes = self
            .staging
            .join("projects")
            .join(super::checkout_hash(&self.workspace))
            .join("modes");
        let suffix = super::checkout_hash(Path::new(mode));
        let component = if mode == "default" {
            mode.to_owned()
        } else {
            format!("{mode}-{}", &suffix[..8])
        };
        let name = fs::read_to_string(modes.join(format!("{component}.current"))).unwrap();
        modes.join(name.trim())
    }

    fn use_inputs(&self, phase: &str) {
        let fixture = fixture::<String>(phase);
        for (file, data) in ["agentpack.toml", "pack.lock"].into_iter().zip(fixture) {
            fs::write(self.workspace.join(file), self.cli.expand(&data)).unwrap();
        }
    }

    fn inventory(&self, mode: &str) -> Value {
        let path = self.stage(mode).join(".staged.json");
        let mut value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        for files in value.as_object_mut().unwrap().values_mut() {
            for metadata in files.as_object_mut().unwrap().values_mut() {
                metadata.as_object_mut().unwrap().remove("mtime");
            }
        }
        value
    }

    fn report(&self, extra: &[&str]) -> Value {
        let actual = self
            .command("review")
            .args(["preflight", "--json"])
            .args(extra)
            .output()
            .unwrap();
        serde_json::from_slice(&actual.stdout).unwrap_or_else(|error| panic!("{error}: {actual:?}"))
    }

    fn check(&self) {
        self.cli.replay.check_budget(CLI);
    }
}

#[test]
fn recorded_cli_frozen_sync_inventory() {
    let Some(mut frozen) = Frozen::new() else { return };
    let lock = frozen.lock();
    let commands = fixture::<CliOutput>("commands");
    for step in &commands[..2] {
        frozen.cli.run(step, frozen.command("review"));
        assert_eq!(frozen.lock(), lock);
    }
    let cache = cache_path(&frozen, &lock);
    fs::remove_dir_all(cache.parent().unwrap()).unwrap();
    frozen.cli.run(&commands[2], frozen.command("review"));
    assert_eq!(frozen.lock(), lock);

    let skill = frozen.stage("review").join("plugins/agentpack-bundle/skills/fixture/SKILL.md");
    let replacement = skill.with_extension("replacement");
    fs::write(&replacement, b"changed staged skill\n").unwrap();
    fs::rename(replacement, &skill).unwrap();
    frozen.cli.names.insert("$STAGED_FILE".into(), skill.to_str().unwrap().into());
    let updated = frozen.command("review").args(["sync", "--update-lock"]).output().unwrap();
    let want = &commands[3];
    assert_eq!(updated.status.code(), Some(want.exit_code));
    assert_eq!(String::from_utf8_lossy(&updated.stdout), want.stdout);
    let stderr = frozen.cli.normalize(&String::from_utf8_lossy(&updated.stderr));
    // The drift and rename diagnostics prove independent parts of the rebuild.
    let lines = |text: &str| {
        let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
        lines.sort_unstable();
        lines
    };
    assert_eq!(lines(&stderr), lines(&want.stderr));
    assert_eq!(frozen.lock(), lock);
    let want = fixture::<Value>("inventory").pop().unwrap();
    assert_eq!(frozen.inventory("review"), want);
    assert_eq!(want.as_object().unwrap().len(), 7);
    assert_eq!(want["claude"]["skills/authored/SKILL.md"]["project"], true);
    frozen.check();
}

fn cache_path(frozen: &Frozen, lock: &str) -> PathBuf {
    let lock: Value = toml_edit::de::from_str(lock).unwrap();
    let pin = &lock["packages"][0];
    frozen
        .cli
        .replay
        .home
        .join("cache")
        .join(pin["cache_key"].as_str().unwrap())
        .join("SKILL.md")
}

const CORRUPT_CACHE: &[u8] = b"modified cache";

#[test]
fn recorded_cli_frozen_cache_refusal() {
    let Some(frozen) = Frozen::new() else { return };
    let lock = frozen.lock();
    let cache = cache_path(&frozen, &lock);
    fs::write(&cache, CORRUPT_CACHE).unwrap();
    let commands = fixture::<CliOutput>("commands");
    let refused = frozen.command("review").arg("sync").output().unwrap();
    assert_eq!(refused.status.code(), Some(commands[4].exit_code));
    let error = String::from_utf8_lossy(&refused.stderr);
    let digests = commands[4]
        .stderr
        .split_whitespace()
        .filter(|word| word.starts_with("sha256-tree-v2:"));
    for digest in digests {
        assert!(error.contains(digest), "{error}");
    }
    assert_eq!(fs::read(cache).unwrap(), CORRUPT_CACHE);
    assert_eq!(frozen.lock(), lock);
    frozen.check();
}

#[test]
fn recorded_cli_frozen_cache_repair() {
    let Some(frozen) = Frozen::new() else { return };
    let lock = frozen.lock();
    let cache = cache_path(&frozen, &lock);
    let content = fs::read(&cache).unwrap();
    fs::write(&cache, CORRUPT_CACHE).unwrap();
    let index = BASE64_STANDARD.decode(&fixture::<String>("cache-index")[0]).unwrap();
    std::io::copy(
        &mut flate2::read::GzDecoder::new(index.as_slice()),
        &mut fs::File::create(frozen.cli.replay.home.join("cache/index.db")).unwrap(),
    )
    .unwrap();
    let commands = fixture::<CliOutput>("commands");
    let repaired = frozen
        .command("review")
        .args(["sync", "--repair"])
        .output()
        .unwrap();
    assert_eq!(repaired.status.code(), Some(commands[5].exit_code));
    assert_eq!(
        String::from_utf8_lossy(&repaired.stdout),
        commands[5].stdout
    );
    let stderr = frozen
        .cli
        .normalize(&String::from_utf8_lossy(&repaired.stderr));
    assert_eq!(
        stderr.trim_start_matches("warning: "),
        commands[5].stderr.trim_start_matches("warning: ")
    );
    assert_eq!(fs::read(&cache).unwrap(), content);
    assert_eq!(frozen.lock(), lock);
    frozen.check();
}

#[test]
fn recorded_cli_frozen_cache_restore() {
    let Some(frozen) = Frozen::new() else { return };
    let lock = frozen.lock();
    let cache = cache_path(&frozen, &lock);
    let want = fs::read(&cache).unwrap();
    fs::remove_dir_all(cache.parent().unwrap()).unwrap();
    frozen.cli.run(
        &fixture::<CliOutput>("commands")[6],
        frozen.command("review"),
    );
    assert_eq!(fs::read(&cache).unwrap(), want);
    assert_eq!(frozen.lock(), lock);
    frozen.check();
}

#[test]
fn recorded_cli_frozen_artifact_plan() {
    let Some(frozen) = Frozen::new() else { return };
    let contract = frozen.cli.root.join("contract.json");
    fs::write(&contract,r#"{"schema_version":1,"requirements":[{"id":"pack-skill","selector":{"category":"skill","name":"fixture"},"predicate":"present"}]}"#).unwrap();
    let report = frozen.report(&[
        "--target",
        "claude",
        "--contract",
        contract.to_str().unwrap(),
    ]);
    assert_eq!(super::contract_outcomes(&report), ["satisfied"]);
    let artifacts = report["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| matches!(item["kind"].as_str(), Some("skill" | "plugin")))
        .map(|item| (item["id"].as_str().unwrap().to_owned(), item.clone()))
        .collect::<serde_json::Map<_, _>>();
    assert_eq!(Value::Object(artifacts), fixture::<Value>("artifacts")[0]);
    frozen.check();
}

#[test]
fn recorded_cli_frozen_drift_and_hardlinks() {
    let Some(frozen) = Frozen::new() else { return };
    frozen.success("review", &["sync"]);
    assert!(super::stage_findings(&frozen.report(&[])).is_empty());
    let config = frozen.workspace.join("opencode.json");
    fs::write(&config, b"{\"instructions\": []}\n").unwrap();
    let findings = super::stage_findings(&frozen.report(&[]));
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["code"], "STAGING_INPUTS_STALE");
    fs::remove_file(config).unwrap();
    let source = frozen.workspace.join(".agents/skills/authored/SKILL.md");
    let mut contents = fs::read(&source).unwrap();
    contents.extend_from_slice(b"Edited through the source hard link.\n");
    fs::write(source, contents).unwrap();
    assert_eq!(
        frozen.success("review", &["sync", "--verify-only"]),
        "Staging checks passed\n"
    );
    frozen.check();
}

fn skill_mode(mode: &str, present: &str, absent: &str) {
    let Some(frozen) = Frozen::new() else { return };
    frozen.success(mode, &["sync"]);
    let inventory = frozen.inventory(mode);
    let suite = inventory.as_object().unwrap();
    assert_eq!(suite.len(), 7);
    for files in suite.values() {
        assert!(!files[&format!("skills/{present}/SKILL.md")].is_null());
        assert!(files[&format!("skills/{absent}/SKILL.md")].is_null());
    }
    frozen.check();
}

#[test]
fn recorded_cli_frozen_include_skill() {
    skill_mode("include-skill", "fixture", "fixture-plugin");
}

#[test]
fn recorded_cli_frozen_exclude_skill() {
    skill_mode("exclude-skill", "fixture-plugin", "fixture");
}

#[test]
fn recorded_cli_frozen_select_authored() {
    use std::os::unix::fs::MetadataExt;
    let Some(frozen) = Frozen::new() else { return };
    let skill = "skills/authored/SKILL.md";
    for mode in ["include-authored", "exclude-authored"] {
        frozen.success(mode, &["sync"]);
        let staged = frozen
            .stage(mode)
            .join("plugins/agentpack-bundle")
            .join(skill);
        if mode == "include-authored" {
            let file = fs::metadata(staged).unwrap();
            let authored = fs::metadata(frozen.workspace.join(".agents").join(skill)).unwrap();
            assert_eq!((file.dev(), file.ino()), (authored.dev(), authored.ino()));
        } else {
            assert!(!staged.exists());
        }
    }
    frozen.check();
}

#[test]
fn recorded_cli_frozen_mcp_projection() {
    let Some(frozen) = Frozen::new() else { return };
    frozen.use_inputs("mcp-inputs");
    for args in [
        ["sync"].as_slice(),
        &["sync", "--verify-only"],
        &["env", "restore"],
    ] {
        frozen.success("mcp-review", args);
    }
    let stage = frozen.stage("mcp-review");
    assert_eq!(
        frozen.inventory("mcp-review"),
        fixture::<Value>("mcp-inventory")[0]
    );
    let servers =
        fs::read_to_string(stage.join("plugins/agentpack-bundle/mcp-code-servers.json")).unwrap();
    assert_eq!(servers, fixture::<String>("mcp-code")[0]);
    frozen.check();
}

fn frozen_eject_projection(already_ejected: bool) {
    let Some(frozen) = Frozen::new() else { return };
    frozen.use_inputs("eject-inputs");
    unpack(&frozen.cli.replay.home, &fixture("cache-2"));
    if already_ejected {
        unpack(&frozen.cli.root, &fixture("go-eject-tree"));
    }
    let text = frozen.success("mcp-review", &["eject"]);
    assert!(text.contains("Ejected mode mcp-review for [claude cursor codex agy]"));
    let expected = fixture::<Value>("eject-projection").pop().unwrap();
    for (name, want) in expected.as_object().unwrap() {
        let file = frozen.workspace.join(name);
        let bytes = fs::read_to_string(&file).unwrap();
        let actual: Value = match file.extension().and_then(|ext| ext.to_str()) {
            Some("json") => serde_json::from_str(&bytes).unwrap(),
            Some("toml") => toml_edit::de::from_str(&bytes).unwrap(),
            _ => Value::String(bytes),
        };
        assert_eq!(&actual, want, "{name}");
    }
    assert!(!frozen.workspace.join(".claude/rules/optional.md").exists());
    frozen.check();
}

#[test]
fn recorded_cli_frozen_eject_projection() {
    frozen_eject_projection(false);
}

#[test]
fn recorded_cli_frozen_repeat_go_eject() {
    frozen_eject_projection(true);
}

#[test]
fn recorded_cli_remove_go_frozen_eject() {
    let Some(frozen) = Frozen::new() else { return };
    unpack(&frozen.cli.root, &fixture("go-eject-tree"));
    let paths = fixture::<Value>("eject-projection").pop().unwrap();
    for name in paths.as_object().unwrap().keys() {
        assert!(frozen.workspace.join(name).is_file());
    }
    frozen.success("mcp-review", &["eject", "--remove"]);
    for name in paths.as_object().unwrap().keys() {
        assert!(
            !frozen.workspace.join(name).exists(),
            "Go eject removal left {name}"
        );
    }
    frozen.check();
}

const PATH_DEPENDENCY: &str = "name = 'repair'\n[dependencies]\nfixture = { path = 'path-skill' }\n";

fn path_dependency() -> Option<Frozen> {
    let frozen = Frozen::new()?;
    let path = frozen.workspace.join("path-skill");
    fs::create_dir(&path).unwrap();
    let skill = frozen.cli.root.join("source/SKILL.md");
    fs::copy(skill, path.join("SKILL.md")).unwrap();
    fs::write(frozen.workspace.join("agentpack.toml"), PATH_DEPENDENCY).unwrap();
    fs::remove_file(frozen.workspace.join("pack.lock")).unwrap();
    frozen.success("default", &["sync"]);
    Some(frozen)
}

#[test]
fn recorded_cli_frozen_manifest_repair() {
    let Some(frozen) = path_dependency() else { return };
    let lock = frozen.lock();
    let reference = frozen
        .cli
        .expand(&fixture::<String>("go_manifest_repair/repair-lock")[0]);
    let parsed: Value = toml_edit::de::from_str(&reference).unwrap();
    let pin = &parsed["packages"][0];
    let key = pin["cache_key"].as_str().unwrap();
    let commit = pin["commit"].as_str().unwrap();
    let path = frozen.workspace.join("path-skill");
    let destination: String = Sha256::digest(format!("path:{}\0{commit}", path.display()))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(lock, reference.replace(key, &destination));
    let cache = cache_path(&frozen, &lock);
    let want = fs::read(&cache).unwrap();
    fs::write(&cache, b"modified cache").unwrap();
    let refused = frozen.command("default").arg("sync").output().unwrap();
    assert!(!refused.status.success());
    frozen.success("default", &["sync", "--repair"]);
    assert_eq!(fs::read(cache).unwrap(), want);
    assert_eq!(frozen.lock(), lock);
    frozen.check();
}

#[test]
fn recorded_cli_frozen_verify_refresh() {
    let Some(frozen) = path_dependency() else { return };
    let lock = frozen.lock();
    let stage = frozen.stage("default");
    let steps = fixture::<CliOutput>("go_manifest_repair/verify_new_dependency/commands");

    fs::remove_file(frozen.workspace.join("pack.lock")).unwrap();
    frozen.cli.run(&steps[0], frozen.command("default"));
    assert_eq!(frozen.lock(), lock);
    assert_eq!(frozen.stage("default"), stage);

    let extra = frozen.workspace.join("extra-skill");
    fs::create_dir(&extra).unwrap();
    fs::write(
        extra.join("SKILL.md"),
        "---\nname: extra\ndescription: New manifest dependency\n---\n",
    )
    .unwrap();
    fs::write(
        frozen.workspace.join("agentpack.toml"),
        format!("{PATH_DEPENDENCY}extra = {{ path = 'extra-skill' }}\n"),
    )
    .unwrap();
    let refusal = &steps[1];
    let actual = frozen
        .command("default")
        .args(refusal.args.as_ref().unwrap())
        .output()
        .unwrap();
    assert_eq!(actual.status.code(), Some(refusal.exit_code));
    assert_eq!(String::from_utf8_lossy(&actual.stdout), refusal.stdout);
    let error = String::from_utf8_lossy(&actual.stderr);
    let diagnostic = "Claude staging missing skill SKILL.md";
    let (prefix, wrapped_path) = error.split_once(diagnostic).expect(&error);
    let missing = stage.join("plugins/agentpack-bundle/skills/extra/SKILL.md");
    let compact = |text: &str| text.split_whitespace().collect::<String>();
    assert_eq!(
        compact(wrapped_path),
        compact(&format!("{}.", missing.display()))
    );
    let normalized = format!(
        "{} {diagnostic} $STAGED_FILE.",
        prefix.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    assert_eq!(normalized, refusal.stderr);
    assert_eq!(frozen.stage("default"), stage);
    frozen.check();
}

#[test]
fn recorded_cli_marketplace_add_all() {
    use super::super::integration_update::{header, provider, tunnel};
    use base64::Engine;
    use std::{
        io::{BufReader, Write},
        net::TcpStream,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    let Some(cli) = Cli::new() else { return };
    let original = "name = \"fixture\"\nversion = \"1.0.0\"\n\n[dependencies]\n";
    let manifest = cli.project.join("agentpack.toml");
    let lock = cli.project.join("pack.lock");
    fs::write(&manifest, original).unwrap();
    let archives = recording::<Value>(CLI, "marketplace_add_all/archives.json")
        .pop()
        .unwrap();
    let (tls, proxy, template) = provider(&cli.replay);
    proxy.set_nonblocking(false).unwrap();
    let address = proxy.local_addr().unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let closing = done.clone();
    let server = std::thread::spawn(move || {
        let mut fetched = std::collections::BTreeSet::new();
        loop {
            let (socket, _) = proxy.accept().unwrap();
            if closing.load(Ordering::Acquire) {
                break;
            }
            let (_, _, mut stream) = tunnel(socket, &tls, &["codeload.github.com:443"]);
            let (line, fields) = header(&mut BufReader::new(&mut stream));
            assert!(line.starts_with("GET "));
            assert!(!fields.to_ascii_lowercase().contains("authorization:"));
            let path = line.split_ascii_whitespace().nth(1).unwrap();
            let data = base64::engine::general_purpose::STANDARD
                .decode(archives[path].as_str().unwrap())
                .unwrap();
            fetched.insert(path.to_owned());
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",data.len()).unwrap();
            stream.write_all(&data).unwrap();
            stream.conn.send_close_notify();
            stream.flush().unwrap();
        }
        fetched
    });
    let run = |pin: &str| {
        let spec = format!("acme/market@{pin}");
        command(&cli.replay, &cli.project)
            .envs(
                template
                    .get_envs()
                    .filter_map(|(key, value)| value.map(|value| (key, value))),
            )
            .args([
                "--definition-root",
                cli.project.to_str().unwrap(),
                "--no-progress",
                "add",
                &spec,
            ])
            .output()
            .unwrap()
    };
    let bad = "b".repeat(40);
    let good = "a".repeat(40);
    let failed = run(&bad);
    let untouched = fs::read_to_string(&manifest).unwrap();
    let no_lock = !lock.exists();
    let success = run(&good);
    done.store(true, Ordering::Release);
    TcpStream::connect(address).unwrap();
    let fetched = server.join().unwrap();
    assert_eq!(
        fetched,
        std::collections::BTreeSet::from([
            format!("/acme/market/tar.gz/{bad}"),
            format!("/acme/market/tar.gz/{good}")
        ])
    );
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("npm"));
    assert_eq!(untouched, original);
    assert!(no_lock);
    assert!(success.status.success(), "{success:?}");
    assert!(success.stderr.is_empty());
    assert_eq!(
        String::from_utf8(success.stdout).unwrap(),
        format!(
            "Adding: acme/market@{good}\nThe marketplace lists 2 plugins; added each one.\nRecorded github.com/acme/market/one in agentpack.toml and refreshed pack.lock.\nRecorded github.com/acme/market/two in agentpack.toml and refreshed pack.lock.\n"
        )
    );
    let wanted = recording::<Value>(CLI, "marketplace_add_all/definitions.json")
        .pop()
        .unwrap();
    for path in [&manifest, &lock] {
        let name = Path::new(path).file_name().unwrap().to_str().unwrap();
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            wanted[name].as_str().unwrap()
        );
    }
    cli.replay.check_budget(CLI);
}
