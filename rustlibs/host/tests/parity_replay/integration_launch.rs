use super::super::{Deserialize, Replay, fixture, fs, recording};
use super::integration_staging::{TreeFile, unpack};
use super::pin_home;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NAME: &str = "TestRustLaunchGoParity";

#[test]
fn recorded_integration_launch_claude_worker_state() {
    let mut replay = Replay::new();
    if replay.pin("pm").is_none() || replay.pin("harness_claude").is_none() {
        return;
    }
    let project = replay.root().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("agentpack.toml"), "name = 'fixture'\n").unwrap();
    let fake = replay.root().join("claude");
    fs::write(&fake, b"#!/bin/sh\nprintf '%s\\0' \"$@\"\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let binary = replay.binary.canonicalize().unwrap();
    let settings = |worker| {
        let output = replay.command()
            .env("CLAUDE_CODE_PATH", &fake)
            .env("AGENTPACK_SESSION_WORKER", worker)
            .env("AGENTPACK_SESSION_ID", "session-fixture'quoted")
            .args(["claude", "--workspace"]).arg(&project)
            .output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut args = output.stdout.split(|byte| *byte == 0);
        assert_eq!(args.next(), Some(b"--settings".as_slice()));
        let data = std::str::from_utf8(args.next().unwrap()).unwrap()
            .replace(binary.to_str().unwrap(), "agentpack")
            .replace(replay.binary.to_str().unwrap(), "agentpack");
        serde_json::from_str::<Value>(&data).unwrap()
    };
    let want = recording::<Value>(NAME, "claude_worker_state/worker-settings.json");
    assert_eq!(settings("1"), want[0]);
    assert!(settings("")["hooks"].is_null());
    replay.check_budget(NAME);
}

#[derive(Deserialize)]
struct Launch {
    args: Vec<String>,
    argv: Vec<String>,
    fake: String,
    binary_key: String,
    target: String,
    mode: String,
    digest: String,
    inventory: Value,
    flags: BTreeMap<String, bool>,
}

#[derive(Deserialize)]
struct Projection {
    native: String,
    code: String,
    config: String,
}

struct Case {
    replay: Replay,
    kind: &'static str,
    want: Launch,
    root: PathBuf,
    project: PathBuf,
    workspace: PathBuf,
    fake: PathBuf,
    stage: PathBuf,
    bin: PathBuf,
}

struct Published {
    bundle: PathBuf,
    generation: PathBuf,
    native_stage: PathBuf,
}

impl Case {
    fn new(kind: &'static str) -> Option<Self> {
        let mut replay = Replay::new();
        let root = replay.root().canonicalize().unwrap();
        replay.home = root.join("home");
        let want = recording::<Launch>(NAME, &format!("{kind}/launch.json"))
            .pop()
            .unwrap();
        pin_home(&replay.home, "pm")?;
        pin_home(&replay.home, &format!("harness_{}", want.target))?;
        if want.target == "cursor" {
            pin_home(&replay.home, "harness_claude")?;
        }
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink("/bin/sh", bin.join("sh")).unwrap();
        let fake = root.join(&want.target);
        fs::write(&fake, &want.fake).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        unpack(&root, &recording(NAME, &format!("{kind}/files.json")));
        let project = root.join("project");
        let workspace = if want.flags.get("external") == Some(&true) {
            let workspace = root.join("workspace");
            fs::create_dir_all(&workspace).unwrap();
            let file = fixture(NAME).join(format!("{kind}/workspace.json"));
            if let Ok(bytes) = fs::read(file) {
                if let Some(files) =
                    serde_json::from_slice::<Option<Vec<TreeFile>>>(&bytes).unwrap()
                {
                    unpack(&root, &files);
                }
            }
            workspace
        } else {
            project.clone()
        };
        let native = fixture(NAME).join(format!("{kind}/native.json"));
        if let Ok(bytes) = fs::read(native) {
            unpack(
                &root,
                &serde_json::from_slice::<Vec<TreeFile>>(&bytes).unwrap(),
            );
        }
        if want.target == "codex" {
            let path = root.join("HOME/.codex/history.jsonl");
            let mut file = fs::File::create(path).unwrap();
            file.write_all(b"fixture").unwrap();
            file.set_len(32 << 20).unwrap();
        }
        if want.target == "omp" {
            let directory = replay.home.join("omp");
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("settings.yml"), "theme: fixture\n").unwrap();
        }
        fs::create_dir_all(root.join("omp-agent")).unwrap();
        let stage = root.join("staging");
        fs::create_dir(&stage).unwrap();
        Some(Self {
            replay,
            kind,
            want,
            root,
            project,
            workspace,
            fake,
            stage,
            bin,
        })
    }

    fn flag(&self, name: &str) -> bool {
        self.want.flags.get(name) == Some(&true)
    }

    fn command(&self) -> Command {
        let mut command = self.replay.command();
        command
            .env(&self.want.binary_key, &self.fake)
            .env("HOME", self.root.join("HOME"))
            .env("CODEX_HOME", self.root.join("HOME/.codex"))
            .env("CLAUDE_CONFIG_DIR", self.root.join("HOME/.claude"))
            .env("GROK_HOME", self.root.join("HOME/.grok"))
            .env("CURSOR_CONFIG_DIR", self.root.join("HOME/.cursor"))
            .env("PI_CODING_AGENT_DIR", self.root.join("omp-agent"))
            .env("AGENTPACK_STAGING_ROOT", &self.stage)
            .env("AGENTPACK_KEEP_ATTRIBUTION", "")
            .env("PATH", &self.bin);
        command
    }

    fn invoke(&self, env: &[(&str, &str)]) -> Output {
        let command = self
            .want
            .args
            .iter()
            .map(|arg| arg.replace("$ROOT", self.root.to_str().unwrap()));
        self.command()
            .args(command)
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    fn launch(&self, warm: bool, env: &[(&str, &str)]) -> Published {
        let output = self.invoke(env);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{}: {stderr}", self.kind);
        assert!(
            stderr.contains(&format!("fast-sync={warm}")),
            "{}: {stderr}",
            self.kind
        );
        let argv = std::str::from_utf8(&output.stdout)
            .unwrap()
            .split('\0')
            .collect::<Vec<_>>();
        let native_stage = PathBuf::from(argv[1]);
        let bundle = match self.want.target.as_str() {
            "claude" => PathBuf::from(argv[4]),
            "codex" | "opencode" => native_stage.clone(),
            "cursor" => native_stage
                .parent()
                .unwrap()
                .join("cursor/agentpack-bundle"),
            "grok" => fs::read_link(native_stage.join("plugins/agentpack-bundle")).unwrap(),
            "omp" => PathBuf::from(argv[2]),
            "agy" => PathBuf::from(
                fs::read_to_string(
                    self.project
                        .join(".agents/plugins/agentpack-bundle/.agentpack-overlay"),
                )
                .unwrap(),
            ),
            _ => panic!("unknown harness {}", self.want.target),
        };
        let generation = match self.want.target.as_str() {
            "codex" => selected_generation(&self.stage, &self.want.mode).unwrap(),
            "omp" | "opencode" => bundle.parent().unwrap().to_owned(),
            _ => bundle.parent().unwrap().parent().unwrap().to_owned(),
        };
        assert!(bundle.is_absolute(), "{}: no bundle", self.kind);
        let actual: Vec<_> = argv
            .into_iter()
            .map(|word| {
                let word = word.replace(bundle.to_str().unwrap(), "$BUNDLE");
                let word = if matches!(self.want.target.as_str(), "cursor" | "grok") {
                    word.replace(native_stage.to_str().unwrap(), "$NATIVE_STAGE")
                } else {
                    word
                };
                word.replace(self.root.to_str().unwrap(), "$ROOT")
            })
            .collect();
        assert_eq!(actual, self.want.argv, "{}", self.kind);
        if matches!(self.want.target.as_str(), "agy" | "cursor") {
            let pointer = generation
                .parent()
                .unwrap()
                .join(pointer_name(&self.want.mode));
            assert_eq!(
                fs::read_to_string(pointer).unwrap().trim(),
                generation.file_name().unwrap().to_str().unwrap()
            );
        }
        Published {
            bundle,
            generation,
            native_stage,
        }
    }

    fn read_record<T: serde::de::DeserializeOwned>(&self, file: &str) -> Vec<T> {
        recording(NAME, &format!("{}/{file}", self.kind))
    }

    fn inventory(&self, staged: &Published) {
        let mut actual: Value =
            serde_json::from_slice(&fs::read(staged.generation.join(".staged.json")).unwrap())
                .unwrap();
        for target in actual.as_object_mut().unwrap().values_mut() {
            for (name, raw) in target.as_object_mut().unwrap() {
                let fields = raw.as_object_mut().unwrap();
                fields.remove("mtime");
                if self.flag("hooks")
                    && (name.contains("/specs/")
                        || name == "hooks/hooks.json"
                            && matches!(self.want.target.as_str(), "claude" | "cursor")
                        || matches!(
                            name.as_str(),
                            "hooks/pre/agentpack.json" | "agentpack-hooks/config.json"
                        ))
                {
                    fields.remove("size");
                    fields.remove("digest");
                }
            }
        }
        let mut expected = self.want.inventory.clone();
        if self.want.target == "codex" {
            let source = self.workspace.join(".agents/AGENTS.md");
            if let Some(instructions) = expected["codex"]["AGENTS.md"].as_object_mut() {
                if instructions.get("project") == Some(&Value::Bool(true))
                    && fs::metadata(source).unwrap().dev()
                        != fs::metadata(&staged.bundle).unwrap().dev()
                {
                    instructions.remove("project");
                }
            }
        }
        assert_eq!(actual, expected, "{}", self.kind);
    }

    fn digest(&self, bundle: &Path) {
        let output = self
            .command()
            .args(["pm", "digest"])
            .arg(bundle)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap().trim(),
            self.want.digest
        );
    }

    fn projection(&self, staged: &Published) {
        if self.want.target == "claude" {
            let config = fs::read_to_string(staged.bundle.join(".mcp.json")).unwrap();
            let parsed: Value = serde_json::from_str(&config).unwrap();
            assert!(!config.contains("fixture-private"));
            let servers = &parsed["mcpServers"];
            assert_eq!(
                servers["pinned"]["args"],
                serde_json::json!([
                    "--silent",
                    "dlx",
                    "@fixture/server@1.2.3",
                    "@fixture/server@latest"
                ])
            );
            assert_eq!(
                servers["stale"]["args"],
                serde_json::json!(["--yes", "@fixture/server@latest"])
            );
            assert_eq!(servers["oauth"]["type"], "http");
            assert_eq!(servers["remote"]["type"], "sse");
            return;
        }
        let code = fs::read_to_string(
            staged
                .generation
                .join("plugins/agentpack-bundle/mcp-code-servers.json"),
        )
        .unwrap();
        if self.want.target == "codex" {
            assert_eq!(code, self.read_record::<String>("code.json")[0]);
            return;
        }
        let want = &self.read_record::<Projection>("projection.json")[0];
        assert_eq!(code, want.code);
        let path = match self.want.target.as_str() {
            "grok" => staged.native_stage.join("config.toml"),
            "cursor" => staged.native_stage.join(".cursor").join(&want.config),
            "agy" => self
                .project
                .join(".agents/plugins/agentpack-bundle")
                .join(&want.config),
            _ => staged.bundle.join(&want.config),
        };
        let actual = fs::read_to_string(path).unwrap();
        if self.want.target == "grok" {
            let parse = |text| toml_edit::de::from_str::<Value>(text).unwrap();
            assert_eq!(parse(&actual), parse(&want.native));
        } else {
            assert_eq!(actual, want.native);
        }
    }

    fn grok(&self, staged: &Published) {
        let native = self.root.join("HOME/.grok");
        let launch = &staged.native_stage;
        let source = fs::read(native.join("auth.json")).unwrap();
        assert_eq!(fs::read(launch.join("auth.json")).unwrap(), source);
        assert_eq!(
            fs::read(self.replay.home.join("shared/grok/auth.json")).unwrap(),
            source
        );
        same_inode(&launch.join("sessions"), &native.join("sessions"));
    }

    fn codex(&self, staged: &Published) {
        let native = self.root.join("HOME/.codex");
        let project_hash = hex(&Sha256::digest(self.project.as_os_str().as_encoded_bytes())[..8]);
        let project_state = self.replay.home.join("projects").join(project_hash);
        let normalize = |text: &str| {
            text.replace(staged.bundle.to_str().unwrap(), "$BUNDLE")
                .replace(self.project.to_str().unwrap(), "$ROOT/project")
                .replace(native.to_str().unwrap(), "$NATIVE")
                .replace(staged.generation.to_str().unwrap(), "$STAGE")
                .replace(project_state.to_str().unwrap(), "$PROJECT_STATE")
        };
        let files = ignore::WalkBuilder::new(&staged.bundle)
            .standard_filters(false)
            .build();
        let mut actual = BTreeMap::new();
        for entry in files {
            let entry = entry.unwrap();
            let info = entry.metadata().unwrap();
            if info.is_dir() {
                continue;
            }
            let path = entry.path();
            let name = path.strip_prefix(&staged.bundle).unwrap().to_str().unwrap();
            let cross_volume_history = name == "history.jsonl"
                && fs::metadata(&native).unwrap().dev()
                    != fs::metadata(&staged.bundle).unwrap().dev();
            let info = if cross_volume_history {
                assert!(info.is_symlink());
                assert_eq!(fs::read_link(path).unwrap(), native.join(name));
                fs::metadata(path).unwrap()
            } else {
                info
            };
            let fingerprint = if info.is_symlink() {
                format!(
                    "link:{}",
                    normalize(fs::read_link(path).unwrap().to_str().unwrap())
                )
            } else {
                let mut bytes = fs::read(path).unwrap();
                if name != "history.jsonl" {
                    bytes = normalize(std::str::from_utf8(&bytes).unwrap()).into_bytes();
                }
                let executable = info.permissions().mode() & 0o111 != 0;
                format!("{executable}:{}", hex(&Sha256::digest(bytes)))
            };
            actual.insert(name.to_owned(), fingerprint);
        }
        assert_eq!(
            actual,
            self.read_record::<BTreeMap<String, String>>("codex.json")[0]
        );
        for file in [
            "auth.json",
            "history.jsonl",
            "sessions",
            "archived_sessions",
            "thread-writer-locks",
        ] {
            same_inode(&staged.bundle.join(file), &native.join(file));
        }
    }

    fn hooks(&self, staged: &Published) {
        let mut actual: Value =
            serde_json::from_slice(&fs::read(staged.bundle.join("hooks/hooks.json")).unwrap())
                .unwrap();
        assert_eq!(actual["hooks"].as_object().unwrap().len(), 1);
        let mut groups = Vec::new();
        let paths = self.read_record::<PathBuf>("hook-specs.json");
        let mut specs = paths.iter();
        for group in actual["hooks"]["SessionStart"].as_array_mut().unwrap() {
            assert_eq!(group["hooks"].as_array().unwrap().len(), 1);
            let mut hook = group["hooks"][0].take();
            let Some(spec) = hook["command"].as_str().and_then(|cmd| {
                cmd.split_once("hook-exec command --target claude --spec ")
                    .map(|(_, spec)| spec.trim_matches(['\'', '"']))
            }) else {
                groups.push(serde_json::json!({"Matcher": group["matcher"], "Hooks": [hook]}));
                continue;
            };
            assert_eq!(Path::new(spec), staged.bundle.join(specs.next().unwrap()));
            let mut child = self
                .command()
                .args(["hook-exec", "command", "--target", "claude", "--spec", spec])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(b"{}").unwrap();
            assert!(child.wait().unwrap().success());
            hook["command"] = "wrapped command".into();
            groups.push(serde_json::json!({"Matcher": group["matcher"], "Hooks": [hook]}));
        }
        assert!(specs.next().is_none());
        assert_eq!(
            serde_json::json!({"Hooks": {"SessionStart": groups}}),
            self.read_record::<Value>("hooks.json")[0]
        );
    }
}

fn pointer_name(mode: &str) -> String {
    if mode == "default" {
        return "default.current".to_owned();
    }
    assert!(mode.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
    let digest = hex(&Sha256::digest(mode.as_bytes())[..4]);
    format!("{mode}-{digest}.current")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn selected_generation(directory: &Path, mode: &str) -> Option<PathBuf> {
    let pointer = pointer_name(mode);
    fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|entry| {
            if entry.file_name() == pointer.as_str() {
                let generation = fs::read_to_string(entry.path()).unwrap();
                Some(directory.join(generation.trim()))
            } else if entry.file_type().ok()?.is_dir() {
                selected_generation(&entry.path(), mode)
            } else {
                None
            }
        })
}

fn same_inode(a: &Path, b: &Path) {
    let (a, b) = (fs::metadata(a).unwrap(), fs::metadata(b).unwrap());
    assert_eq!((a.dev(), a.ino()), (b.dev(), b.ino()));
}

fn baseline(kind: &'static str) {
    let Some(test) = Case::new(kind) else { return };
    let staged = test.launch(false, &[]);
    assert_eq!(test.launch(true, &[]).bundle, staged.bundle);
    if test.flag("authored") {
        fs::write(
            test.workspace
                .join(".agents/.agentpack-bundle-fixture/output"),
            "regenerated by Antigravity staging",
        )
        .unwrap();
    }
    assert_eq!(test.launch(true, &[]).bundle, staged.bundle);
    test.inventory(&staged);
    if test.want.target == "codex" {
        test.codex(&staged);
    } else if !test.flag("hooks") {
        test.digest(&staged.bundle);
    }
    if test.flag("direct_mcp") {
        test.projection(&staged);
    }
    match test.want.target.as_str() {
        "agy" => {
            let overlay = test.project.join(".agents/plugins/agentpack-bundle");
            let info = fs::symlink_metadata(&overlay).unwrap();
            assert!(info.is_dir());
            assert_eq!(info.permissions().mode() & 0o777, 0o700);
            assert_eq!(
                fs::read(overlay.join("skills/fixture/SKILL.md")).unwrap(),
                fs::read(staged.bundle.join("skills/fixture/SKILL.md")).unwrap()
            );
        }
        "cursor" => {
            assert_eq!(
                fs::read_link(test.project.join(".cursor/agents")).unwrap(),
                staged.bundle.join("agents")
            );
            let fake = staged.generation.join("cursor-home/.cursor");
            assert_eq!(
                fs::read_link(fake.join("skills")).unwrap(),
                staged.bundle.join("skills")
            );
            assert_eq!(
                fs::read_link(fake.join("agent-cli-state.json")).unwrap(),
                test.root.join("HOME/.cursor/agent-cli-state.json")
            );
        }
        "grok" => test.grok(&staged),
        "claude" if test.flag("authored") => {
            same_inode(
                &test.workspace.join(".agents/skills/authored/SKILL.md"),
                &staged.bundle.join("skills/authored/SKILL.md"),
            );
            assert_eq!(
                test.want.inventory["claude"]["skills/authored/SKILL.md"]["project"] == true,
                !test.flag("external")
            );
        }
        _ => (),
    }
    test.replay.check_budget(NAME);
}

fn staged_hooks(kind: &'static str) {
    let Some(test) = Case::new(kind) else { return };
    let staged = test.launch(false, &[]);
    test.inventory(&staged);
    let target = &test.want.target;
    if target == "grok" {
        test.grok(&staged);
        let data = fs::read(staged.native_stage.join("lsp.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&data).unwrap(),
            test.read_record::<Value>("lsp.json")[0]
        );
    } else {
        let assets = if target == "opencode" {
            "agentpack-hooks/assets"
        } else {
            "hooks/_packages"
        };
        let mut command = test
            .command()
            .args([
                "hook-exec",
                "dispatch",
                "--target",
                target,
                "--event",
                "PreToolUse",
                "--specs-dir",
            ])
            .arg(staged.bundle.join(assets))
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
        let decision = if target == "cursor" {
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
    if target == "cursor" {
        let bundle = &staged.bundle;
        let canonical = bundle.canonicalize().unwrap();
        let mut hooks: Value = serde_json::from_slice(
            &fs::read(staged.native_stage.join(".cursor/hooks.json")).unwrap(),
        )
        .unwrap();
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
        assert_eq!(hooks, test.read_record::<Value>("cursor-hooks.json")[0]);
    }
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agy_unowned_overlay() {
    #[derive(Deserialize)]
    struct Observation {
        args: Vec<String>,
        argv: Vec<String>,
        content: String,
    }

    let Some(mut test) = Case::new("agy") else { return };
    test.launch(false, &[]);
    let want = test.read_record::<Observation>("user-overlay.json").pop().unwrap();
    let overlay = test.project.join(".agents/plugins/agentpack-bundle");
    fs::remove_dir_all(&overlay).unwrap();
    fs::create_dir(&overlay).unwrap();
    let plugin = overlay.join("plugin.json");
    fs::write(&plugin, &want.content).unwrap();
    test.want.args = want.args;
    let output = test.invoke(&[]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let output = String::from_utf8(output.stdout).unwrap();
    let argv = output.replace(test.root.to_str().unwrap(), "$ROOT");
    assert_eq!(argv.split('\0').collect::<Vec<_>>(), want.argv);
    assert_eq!(fs::read_to_string(plugin).unwrap(), want.content);
    assert!(!overlay.join(".agentpack-overlay").exists());
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_grok_disabled_bundle() {
    let Some(test) = Case::new("grok") else {
        return;
    };
    let staged = test.launch(false, &[]);
    fs::write(
        staged.native_stage.join("config.toml"),
        "[plugins]\nenabled = []\n",
    )
    .unwrap();
    assert_ne!(test.launch(false, &[]).bundle, staged.bundle);
    test.replay.check_budget(NAME);
}

fn preflight(kind: &'static str) {
    let Some(test) = Case::new(kind) else { return };
    test.launch(false, &[]);
    let codes = || {
        let output = test
            .command()
            .arg("--workspace")
            .arg(&test.project)
            .args([
                "--mode",
                &test.want.mode,
                "preflight",
                "--target",
                &test.want.target,
                "--json",
            ])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        report["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|finding| finding["code"].as_str())
            .filter(|code| code.starts_with("STAGING_"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert!(codes().is_empty());
    fs::write(
        test.project.join("AGENTS.md"),
        "updated project instructions\n",
    )
    .unwrap();
    assert_eq!(codes(), ["STAGING_INPUTS_STALE"]);
    test.replay.check_budget(NAME);
}

fn claude_rebuild(kind: &'static str) {
    let Some(test) = Case::new(kind) else { return };
    let stage = test.launch(false, &[]);
    assert_eq!(
        test.launch(true, &[("AGENTPACK_FULL_VERIFY", "1")]).bundle,
        stage.bundle
    );
    let manifest = test.project.join("agentpack.toml");
    let source = test.project.join("replacement");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        "---\nname: Replacement\ndescription: Tests a changed manifest\n---\nBody\n",
    )
    .unwrap();
    let definition = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        format!("{definition}replacement = {{ path = 'replacement' }}\n"),
    )
    .unwrap();
    let replacement = test.launch(false, &[]);
    assert_ne!(replacement.bundle, stage.bundle);
    assert!(
        replacement
            .bundle
            .join("skills/replacement/SKILL.md")
            .is_file()
    );
    assert_eq!(test.launch(true, &[]).bundle, replacement.bundle);
    test.replay.check_budget(NAME);
}

fn authored_switch(kind: &'static str) {
    let Some(test) = Case::new(kind) else { return };
    let staged = test.launch(false, &[]);
    let disabled = test.launch(false, &[("AGENTPACK_DOT_AGENTS", "0")]);
    assert_ne!(disabled.bundle, staged.bundle);
    assert!(!disabled.bundle.join("skills/authored/SKILL.md").exists());
    assert!(
        test.launch(false, &[])
            .bundle
            .join("skills/authored/SKILL.md")
            .is_file()
    );
    test.replay.check_budget(NAME);
}

fn omp_rebuild(kind: &'static str) {
    let Some(test) = Case::new(kind) else { return };
    let staged = test.launch(false, &[]);
    fs::write(test.root.join("omp-agent/config.yml"), "theme: changed\n").unwrap();
    assert_ne!(test.launch(false, &[]).bundle, staged.bundle);
    test.replay.check_budget(NAME);
}

fn cursor_switch(kind: &'static str) {
    let Some(test) = Case::new(kind) else { return };
    let staged = test.launch(false, &[]);
    let mut command = test.command();
    let output = command
        .env("CLAUDE_CODE_PATH", "/usr/bin/true")
        .arg("claude")
        .arg("--workspace")
        .arg(&test.project)
        .args(["--mode", &test.want.mode])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fs::symlink_metadata(test.project.join(".cursor/agents")).is_err());
    assert_ne!(test.launch(false, &[]).bundle, staged.bundle);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_claude_hooks_execute() {
    let Some(test) = Case::new("claude_hooks") else {
        return;
    };
    let staged = test.launch(false, &[]);
    test.hooks(&staged);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_cursor_failed_publication() {
    let Some(test) = Case::new("named_mode/cursor") else {
        return;
    };
    let staged = test.launch(false, &[]);
    let manifest = test.project.join("agentpack.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    let invalid = test.project.join(".cursor/settings.json");
    nix::unistd::mkfifo(
        &invalid,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    fs::write(&manifest, format!("{original}\n")).unwrap();
    let output = test.invoke(&[]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("cannot fingerprint workspace configuration")
    );
    fs::remove_file(invalid).unwrap();
    fs::write(&manifest, original).unwrap();
    assert_eq!(
        fs::read_link(test.project.join(".cursor/agents")).unwrap(),
        staged.bundle.join("agents")
    );
    assert_eq!(test.launch(true, &[]).bundle, staged.bundle);
    test.replay.check_budget(NAME);
}

macro_rules! launch_cases {
    ($check:ident; $($test:ident: $case:literal),+ $(,)?) => {
        $(#[test] fn $test() { $check($case); })+
    };
}

launch_cases!(baseline;
    recorded_integration_launch_claude: "claude",
    recorded_integration_launch_claude_named: "named_mode/claude",
    recorded_integration_launch_claude_direct_mcp: "claude_direct_mcp",
    recorded_integration_launch_claude_hooks: "claude_hooks",
    recorded_integration_launch_claude_authored: "claude_authored_skills",
    recorded_integration_launch_claude_external: "external_definition",
    recorded_integration_launch_claude_external_authored: "external_authored_skills",
    recorded_integration_launch_codex: "codex",
    recorded_integration_launch_codex_mcp: "codex_direct_mcp",
    recorded_integration_launch_codex_named: "named_mode/codex",
    recorded_integration_launch_codex_named_mcp: "named_mode/codex_direct_mcp",
    recorded_integration_launch_cursor: "cursor",
    recorded_integration_launch_cursor_named: "named_mode/cursor",
    recorded_integration_launch_cursor_mcp: "cursor_direct_mcp",
    recorded_integration_launch_opencode: "opencode",
    recorded_integration_launch_opencode_named: "named_mode/opencode",
    recorded_integration_launch_opencode_mcp: "opencode_direct_mcp",
    recorded_integration_launch_grok: "grok",
    recorded_integration_launch_grok_named: "named_mode/grok",
    recorded_integration_launch_grok_mcp: "grok_direct_mcp",
    recorded_integration_launch_omp: "omp",
    recorded_integration_launch_omp_named: "named_mode/omp",
    recorded_integration_launch_omp_mcp: "omp_direct_mcp",
    recorded_integration_launch_agy: "agy",
    recorded_integration_launch_agy_named: "named_mode/agy",
    recorded_integration_launch_agy_mcp: "agy_direct_mcp",
);

launch_cases!(preflight;
    recorded_integration_launch_preflight_claude: "named_mode/claude",
    recorded_integration_launch_preflight_claude_authored: "claude_authored_skills",
    recorded_integration_launch_preflight_codex: "named_mode/codex",
    recorded_integration_launch_preflight_codex_mcp: "named_mode/codex_direct_mcp",
    recorded_integration_launch_preflight_cursor: "named_mode/cursor",
    recorded_integration_launch_preflight_cursor_mcp: "cursor_direct_mcp",
    recorded_integration_launch_preflight_opencode: "named_mode/opencode",
    recorded_integration_launch_preflight_opencode_mcp: "opencode_direct_mcp",
    recorded_integration_launch_preflight_grok: "named_mode/grok",
    recorded_integration_launch_preflight_grok_mcp: "grok_direct_mcp",
    recorded_integration_launch_preflight_omp: "named_mode/omp",
    recorded_integration_launch_preflight_omp_mcp: "omp_direct_mcp",
    recorded_integration_launch_preflight_agy: "named_mode/agy",
    recorded_integration_launch_preflight_agy_mcp: "agy_direct_mcp",
);

launch_cases!(claude_rebuild;
    recorded_integration_launch_rebuild_claude: "claude",
    recorded_integration_launch_rebuild_claude_named: "named_mode/claude",
    recorded_integration_launch_rebuild_claude_mcp: "claude_direct_mcp",
    recorded_integration_launch_rebuild_claude_hooks: "claude_hooks",
    recorded_integration_launch_rebuild_claude_authored: "claude_authored_skills",
    recorded_integration_launch_rebuild_claude_external: "external_definition",
    recorded_integration_launch_rebuild_claude_external_authored: "external_authored_skills",
);

launch_cases!(authored_switch;
    recorded_integration_launch_authored_disable: "claude_authored_skills",
    recorded_integration_launch_external_authored_disable: "external_authored_skills",
);

launch_cases!(omp_rebuild;
    recorded_integration_launch_omp_config_change: "omp",
    recorded_integration_launch_omp_named_config_change: "named_mode/omp",
    recorded_integration_launch_omp_mcp_config_change: "omp_direct_mcp",
);

launch_cases!(cursor_switch;
    recorded_integration_launch_cursor_switch: "cursor",
    recorded_integration_launch_cursor_named_switch: "named_mode/cursor",
    recorded_integration_launch_cursor_mcp_switch: "cursor_direct_mcp",
);

launch_cases!(staged_hooks;
    recorded_integration_launch_agy_hooks: "agy_hooks",
    recorded_integration_launch_cursor_hooks: "cursor_hooks",
    recorded_integration_launch_grok_hooks: "grok_hooks",
    recorded_integration_launch_omp_hooks: "omp_hooks",
    recorded_integration_launch_opencode_hooks: "opencode_hooks",
);
