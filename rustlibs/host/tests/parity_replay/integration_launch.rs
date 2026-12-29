use super::Replay;
use super::integration_staging::unpack;
use super::pin::pin_home;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NAME: &str = "launch contract";
const CHILD_ARGS: &[&str] = &["fixture", "--", "--mode=child"];

struct Case {
    replay: Replay,
    kind: &'static str,
    target: &'static str,
    binary_key: &'static str,
    mode: &'static str,
    external: bool,
    direct_mcp: bool,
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
        let external = kind.starts_with("external-");
        let direct_mcp = kind.contains("-direct-mcp");
        let target = if external {
            "claude"
        } else {
            kind.split('-').next().unwrap()
        };
        let mode = if kind.ends_with("-named") {
            "keep-fixture"
        } else if external || kind == "claude-authored-skills" {
            "review"
        } else if direct_mcp && !matches!(target, "claude" | "codex") {
            "mcp-fixture"
        } else {
            "default"
        };
        let (binary_key, print_args) = match target {
            "agy" => ("AGY_PATH", ""),
            "claude" => ("CLAUDE_CODE_PATH", ""),
            "codex" => ("CODEX_PATH", " \"$CODEX_HOME\""),
            "cursor" => ("CURSOR_AGENT_PATH", " \"$HOME\""),
            "grok" => ("GROK_PATH", " \"$GROK_HOME\""),
            "omp" => ("OMP_PATH", ""),
            "opencode" => (
                "OPENCODE_PATH",
                " \"$OPENCODE_CONFIG_DIR\" \"$OPENCODE_CONFIG_CONTENT\"",
            ),
            _ => panic!("unknown harness {target}"),
        };
        pin_home(&replay.home, "pm")?;
        pin_home(&replay.home, &format!("harness_{target}"))?;
        if target == "cursor" {
            pin_home(&replay.home, "harness_claude")?;
        }
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink("/bin/sh", bin.join("sh")).unwrap();
        let fake = root.join(target);
        let version_probe = if target == "opencode" {
            "if [ \"$1\" = --version ]; then exit 1; fi\n"
        } else {
            ""
        };
        fs::write(
            &fake,
            format!("#!/bin/sh\n{version_probe}printf '%s\\0' \"$PWD\"{print_args} \"$@\"\n"),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        let inputs = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/inputs")
            .join(format!("launch-{kind}"));
        let files = fs::read(inputs.join("files.json")).unwrap();
        unpack(&root, &serde_json::from_slice::<Vec<_>>(&files).unwrap());
        let project = root.join("project");
        let workspace = if external {
            let workspace = root.join("workspace");
            fs::create_dir_all(&workspace).unwrap();
            let files = fs::read(inputs.join("workspace.json")).unwrap();
            let files = serde_json::from_slice::<Option<Vec<_>>>(&files).unwrap();
            unpack(&root, &files.unwrap_or_default());
            workspace
        } else {
            project.clone()
        };
        if matches!(target, "codex" | "grok")
            || matches!(
                kind,
                "cursor-direct-mcp" | "cursor-hooks" | "opencode-direct-mcp"
            )
        {
            let native = fs::read(inputs.join("native.json")).unwrap();
            unpack(&root, &serde_json::from_slice::<Vec<_>>(&native).unwrap());
        }
        if target == "codex" {
            let path = root.join("HOME/.codex/history.jsonl");
            let mut file = fs::File::create(path).unwrap();
            file.write_all(b"fixture").unwrap();
            file.set_len(32 << 20).unwrap();
        }
        if target == "omp" {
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
            target,
            binary_key,
            mode,
            external,
            direct_mcp,
            root,
            project,
            workspace,
            fake,
            stage,
            bin,
        })
    }

    fn command(&self) -> Command {
        let mut command = self.replay.command();
        command
            .env(self.binary_key, &self.fake)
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

    fn invoke_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = self.command();
        command.arg("--debug");
        if self.external {
            command
                .arg("--env")
                .arg(&self.project)
                .arg("--strict-external");
        }
        let launcher = match self.kind {
            "cursor-named" => "agent",
            _ if self.target == "cursor" => "cursor-agent",
            _ => self.target,
        };
        command
            .args([launcher, "--workspace"])
            .arg(&self.workspace)
            .args(["--mode", self.mode, "--yolo"])
            .args(args)
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    fn invoke(&self, env: &[(&str, &str)]) -> Output {
        let args = match self.kind {
            "cursor-named" => &["fixture", "--", "--mode=child", "", "prompt 雪"][..],
            _ if self.target == "codex" => &["exec", "--", "--mode=child"][..],
            _ => CHILD_ARGS,
        };
        self.invoke_with(args, env)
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
            .strip_suffix('\0')
            .unwrap()
            .split('\0')
            .collect::<Vec<_>>();
        let native_stage = PathBuf::from(argv[1]);
        let bundle = match self.target {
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
            _ => unreachable!(),
        };
        let generation = match self.target {
            "codex" => selected_generation(&self.stage, self.mode).unwrap(),
            "omp" | "opencode" => bundle.parent().unwrap().to_owned(),
            _ => bundle.parent().unwrap().parent().unwrap().to_owned(),
        };
        assert!(bundle.is_absolute(), "{}: no bundle", self.kind);
        assert_eq!(argv[0], self.workspace.to_str().unwrap());
        let settings = serde_json::to_string_pretty(&json!({
            "attribution": {"commit": "", "pr": ""},
            "enabledMcpjsonServers": if self.direct_mcp {
                &(["fixture", "oauth", "pinned", "remote", "stale"])[..]
            } else {
                &[]
            },
            "includeCoAuthoredBy": false,
        }))
        .unwrap();
        let bundle_path = bundle.to_str().unwrap();
        let native_path = native_stage.to_str().unwrap();
        let project_path = self.project.to_str().unwrap();
        let omp_settings = self.replay.home.join("omp/settings.yml");
        let prefix: &[&str] = match self.target {
            "agy" => &["--dangerously-skip-permissions", "--add-dir", project_path],
            "claude" => &[
                "--settings",
                &settings,
                "--plugin-dir",
                bundle_path,
                "--dangerously-skip-permissions",
            ],
            "codex" => &[
                bundle_path,
                "exec",
                "--dangerously-bypass-approvals-and-sandbox",
            ],
            "cursor" => &[native_path, "--force", "--workspace", project_path],
            "grok" => &[native_path, "--always-approve", "--cwd", project_path],
            "omp" => &[
                "--plugin-dir",
                bundle_path,
                "--config",
                omp_settings.to_str().unwrap(),
                "--yolo",
            ],
            "opencode" => &[bundle_path, r#"{"permission":"allow"}"#],
            _ => unreachable!(),
        };
        assert_eq!(&argv[1..1 + prefix.len()], prefix, "{}", self.kind);
        let tail = match self.kind {
            "cursor-named" => &["fixture", "--", "--mode=child", "", "prompt 雪"][..],
            _ if self.target == "codex" => &["--", "--mode=child"][..],
            _ => CHILD_ARGS,
        };
        assert_eq!(&argv[1 + prefix.len()..], tail, "{}", self.kind);
        if matches!(self.target, "agy" | "cursor") {
            let pointer = generation.parent().unwrap().join(pointer_name(self.mode));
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

    fn authored(&self) -> bool {
        self.kind.ends_with("-authored-skills")
    }

    fn inventory(&self, staged: &Published) {
        let actual: Value = read_json(&staged.generation.join(".staged.json"));
        assert_eq!(actual.as_object().unwrap().len(), 1, "{}", self.kind);
        let recorded = actual[self.target].as_object().unwrap();
        let mut paths = BTreeSet::from(["skills/fixture/SKILL.md".to_owned()]);
        let base: &[&str] = match self.target {
            "agy" => &[
                "agents/agentpack-code-mode.md",
                "rules/agentpack-no-attribution.md",
            ],
            "claude" => &[".claude-plugin/plugin.json"],
            "codex" => CODEX_STAGED,
            "cursor" => &["agents/fixture.md"],
            "grok" => &[],
            "omp" => &[
                ".claude-plugin/plugin.json",
                ".omp-plugin/plugin.json",
                "rules/agentpack-guidance.md",
            ],
            "opencode" => &["agentpack-no-attribution.md", "opencode.json"],
            _ => unreachable!(),
        };
        paths.extend(base.iter().map(|name| (*name).to_owned()));
        if self.direct_mcp {
            let configs: &[&str] = match self.target {
                "agy" => &["mcp_config.json"],
                "claude" => &[".mcp.json", "mcp-code-servers.json"],
                "cursor" => &["mcp.json"],
                "omp" => &[".mcp.json"],
                _ => &[],
            };
            paths.extend(configs.iter().map(|name| (*name).to_owned()));
        }
        if self.authored() {
            paths.insert("skills/authored/SKILL.md".to_owned());
        }
        if self.kind.ends_with("-hooks") {
            self.hook_files(&staged.bundle, &mut paths);
        }
        assert_eq!(
            recorded.keys().collect::<BTreeSet<_>>(),
            paths.iter().collect(),
            "{} inventory",
            self.kind
        );
        for name in paths {
            let path = staged.bundle.join(&name);
            let metadata = fs::symlink_metadata(&path).unwrap();
            assert!(metadata.is_file(), "{}", path.display());
            let executable = name.ends_with("/check.sh");
            assert_eq!(
                metadata.permissions().mode() & 0o111 != 0,
                executable,
                "{name}"
            );
            let mut fields = recorded[&name].as_object().unwrap().clone();
            fields.remove("mtime");
            assert_eq!(
                fields.remove("kind").unwrap(),
                if executable { "x" } else { "f" },
                "{name}"
            );
            let project_link = match name.as_str() {
                "AGENTS.md" => {
                    fs::metadata(self.workspace.join(".agents/AGENTS.md"))
                        .unwrap()
                        .dev()
                        == metadata.dev()
                }
                "skills/authored/SKILL.md" => !self.external,
                _ => false,
            };
            assert_eq!(
                fields.remove("project"),
                project_link.then_some(Value::Bool(true)),
                "{name}"
            );
            let size = fields.remove("size");
            let digest = fields.remove("digest");
            let dynamic = name.contains("/specs/")
                || name == "hooks/hooks.json" && matches!(self.target, "claude" | "cursor")
                || matches!(
                    name.as_str(),
                    "hooks/pre/agentpack.json" | "agentpack-hooks/config.json"
                );
            if !dynamic {
                assert_eq!(size.unwrap(), metadata.len(), "{name} size");
                assert_eq!(
                    digest.unwrap(),
                    sha256(fs::read(&path).unwrap()),
                    "{name} digest"
                );
            }
            assert!(fields.is_empty(), "{name}: {fields:?}");
        }
    }

    fn hook_files(&self, bundle: &Path, paths: &mut BTreeSet<String>) {
        let shared_assets = [
            ".claude-plugin/plugin.json",
            ".codex-plugin/plugin.json",
            ".cursor-plugin/plugin.json",
            "hooks/check.sh",
            "hooks/hooks.json",
            "skills/fixture/SKILL.md",
        ];
        let hook_root = if self.target == "opencode" {
            "agentpack-hooks/assets"
        } else {
            "hooks/_packages"
        };
        let mut package = |key: &str, assets: &[&str], specs: &[&str]| {
            let prefix = format!("{hook_root}/{key}");
            for asset in assets {
                let name = format!("{prefix}/package/{asset}");
                let source = self.replay.home.join("cache").join(key).join(asset);
                assert_eq!(
                    fs::read(bundle.join(&name)).unwrap(),
                    fs::read(source).unwrap(),
                    "{name}"
                );
                paths.insert(name);
            }
            paths.extend(
                specs
                    .iter()
                    .map(|spec| format!("{prefix}/specs/{spec}-000-000.json")),
            );
        };
        let copied: &[(&str, &str, &str)] = match self.target {
            "agy" => {
                package(
                    AGY_HOOK_PACKAGE,
                    &shared_assets,
                    &["000", "001", "003", "004", "005", "006"],
                );
                &[]
            }
            "claude" => {
                let mut assets = shared_assets.to_vec();
                assets.extend([
                    "hooks.json",
                    "hooks/flat.json",
                    "hooks/malformed.json",
                    "hooks/other.json",
                ]);
                package(CLAUDE_HOOK_PACKAGE, &assets, &["000", "004", "005"]);
                package(
                    BARE_HOOK_PACKAGE,
                    &["SKILL.md", "hooks/check.sh", "hooks/hooks.json"],
                    &["000"],
                );
                &[
                    (CLAUDE_HOOK_PACKAGE, "hooks/check.sh", "hooks/check.sh"),
                    (CLAUDE_HOOK_PACKAGE, "hooks/flat.json", "hooks/flat.json"),
                    (
                        CLAUDE_HOOK_PACKAGE,
                        "hooks/malformed.json",
                        "hooks/malformed.json",
                    ),
                    (CLAUDE_HOOK_PACKAGE, "hooks/other.json", "hooks/other.json"),
                    (
                        BARE_HOOK_PACKAGE,
                        "hooks/check.sh",
                        "skills/bare/hooks/check.sh",
                    ),
                    (
                        BARE_HOOK_PACKAGE,
                        "hooks/hooks.json",
                        "skills/bare/hooks/hooks.json",
                    ),
                ]
            }
            "cursor" => {
                let mut assets = shared_assets.to_vec();
                assets.extend([
                    "agents/fixture-review.md",
                    "agents/fixture.md",
                    "commands/fixture-check.md",
                ]);
                package(CURSOR_HOOK_PACKAGE, &assets, &["000", "001"]);
                &[(CURSOR_HOOK_PACKAGE, "hooks/check.sh", "hooks/check.sh")]
            }
            "grok" => &[
                (GROK_HOOK_PACKAGE, "hooks/check.sh", "hooks/check.sh"),
                (GROK_HOOK_PACKAGE, "hooks/hooks.json", "hooks/hooks.json"),
            ],
            "omp" | "opencode" => {
                let mut assets = shared_assets.to_vec();
                assets.extend([
                    ".lsp.json",
                    "agents/fixture-review.md",
                    "commands/fixture-check.md",
                ]);
                let key = if self.target == "omp" {
                    OMP_HOOK_PACKAGE
                } else {
                    OPENCODE_HOOK_PACKAGE
                };
                package(key, &assets, &["000", "001"]);
                if self.target == "omp" {
                    &[
                        (OMP_HOOK_PACKAGE, "hooks/check.sh", "hooks/check.sh"),
                        (OMP_HOOK_PACKAGE, "hooks/hooks.json", "hooks/hooks.json"),
                    ]
                } else {
                    &[]
                }
            }
            _ => unreachable!(),
        };
        for (key, asset, name) in copied {
            let source = self.replay.home.join("cache").join(key).join(asset);
            assert_eq!(
                fs::read(bundle.join(name)).unwrap(),
                fs::read(source).unwrap(),
                "{name}"
            );
            paths.insert((*name).to_owned());
        }
        let generated: &[(&str, &str)] = match self.target {
            "agy" => &[
                (
                    "agents/agentpack-code-mode.md",
                    "d6fdf9da1bec3441d83d65e5ba485242fea555bbee034af104260e4e4094e2fe",
                ),
                (
                    "rules/agentpack-no-attribution.md",
                    "b9feaa65a63710003d28eff01f95a4bc6897b6ab58920b98e263ed4dd5345fbd",
                ),
            ],
            "claude" => &[
                (
                    ".claude-plugin/plugin.json",
                    "0818c4642defea346713f56dfea4819acaec428e7a543d1347902a30d84da0c2",
                ),
                (
                    "skills/bare/SKILL.md",
                    "a8f055bff20b55c9095c82ac5e124c96bc5121179c63187aac044409e2e42806",
                ),
            ],
            "cursor" => &[
                (
                    "agents/fixture-review.md",
                    "dc27f5cfc8970278420d9f29c112d9483344232f1f6611d15a297b40e34571ad",
                ),
                (
                    "agents/fixture.md",
                    "093860744f3ef90c2dbf67ea9a7c7a46886e53a726055d9f567cd4b915e4f675",
                ),
                (
                    "commands/fixture-check.md",
                    "c6b0629ebfc53794767372bf78d352af8f619d08135e62e775ce3ff47c6f9489",
                ),
            ],
            "grok" => &[],
            "omp" => &[
                (
                    ".claude-plugin/plugin.json",
                    "d059984d2687b8a0b752be747830709affbb4486aac775dc90315adeec3de10a",
                ),
                (
                    ".omp-plugin/plugin.json",
                    "d059984d2687b8a0b752be747830709affbb4486aac775dc90315adeec3de10a",
                ),
                (
                    ".lsp.json",
                    "f991860c43ad8edad6c99e22d5dee11290fba609aa58e1012a91ec23db18da6c",
                ),
                (
                    "agents/fixture-review.md",
                    "42121e8ed9d6e8b07a04cc9cede549f4195e9ef822430f8509fb35bed948f74e",
                ),
                (
                    "commands/fixture-check.md",
                    "b91aea9194bc554fbf3897aa02b553ae19f303217626aa9a7aabb15af0739c13",
                ),
                (
                    "hooks/pre/agentpack.js",
                    "2534e817c895225b689aa73c13ac164bc766447eb01c837ca92823e79e7d7805",
                ),
                (
                    "rules/agentpack-guidance.md",
                    "eb969a17d78cf8b78cb36d419f0cc7418410bc5a5b1a40546f864596aa0bcc78",
                ),
            ],
            "opencode" => &[
                (
                    "agentpack-hooks/index.js",
                    "9a6b744325df6bd5ec3539b29a6f0e039b2c7fa4cd8e333c3bc9b985bef9aaad",
                ),
                (
                    "agentpack-no-attribution.md",
                    "96b029dd56fd5032347123ca3aaf5b95905a3ebd1c55b9de3aff658d99cc403a",
                ),
                (
                    "agents/fixture-review.md",
                    "fca29faebb2c612eb863d1413f3a41757b99936ca33f3952bc9eba21a7d98f9d",
                ),
                (
                    "commands/fixture-check.md",
                    "b91aea9194bc554fbf3897aa02b553ae19f303217626aa9a7aabb15af0739c13",
                ),
                (
                    "opencode.json",
                    "ab5b179c6207400b31dbf9fd16cbd36ec1441c59ca8beaa97a15e78e37c6886b",
                ),
            ],
            _ => unreachable!(),
        };
        for (name, digest) in generated {
            assert_hash(&bundle.join(name), digest);
            paths.insert((*name).to_owned());
        }
        let dynamic: &[&str] = match self.target {
            "claude" | "cursor" => &["hooks/hooks.json"],
            "omp" => &["hooks/pre/agentpack.json"],
            "opencode" => &["agentpack-hooks/config.json"],
            _ => &[],
        };
        paths.extend(dynamic.iter().map(|name| (*name).to_owned()));
        assert_hash(
            &bundle.join("skills/fixture/SKILL.md"),
            FIXTURE_SKILL_SHA256,
        );
    }

    fn digest(&self, bundle: &Path) {
        let expected = match self.kind {
            "agy" | "agy-named" => {
                "49bc7faf600e38fb4af6484e1fc5e648f67138db3b0477705cb4f3658d461b54"
            }
            "agy-direct-mcp" => "175e50a0158d407cdf05a047abf95a9cf13bd5285e125d75f663a5cdcfd1a189",
            "claude" | "claude-named" | "external-definition" => {
                "d5d6685d54320518862b30dd4c9c7f3f1736bddd1fa95de241be951eafce06fc"
            }
            "claude-authored-skills" | "external-authored-skills" => {
                "8f88e8aec49d9d9da3a31b9de0832f72e447b288eaadc4f209d670cb664ae13d"
            }
            "claude-direct-mcp" => {
                "0749ab3460386bcb5223437c2a746ab82fd1562b95c5e3cb28e758796e3ae62b"
            }
            "cursor" | "cursor-named" => {
                "8df9dc384a01327a9ce0bbb025deb7e04283165dc1ed54c828776c9bdeff3b03"
            }
            "cursor-direct-mcp" => {
                "fe5373dcf94e9a2c7c649c1d4a78edb8e10733b48dc0141482d962306697c464"
            }
            "grok" | "grok-named" | "grok-direct-mcp" => {
                "f7332c72712d3129eb84499796934bce1d283fa100aaf2e47f17e7c3193c49aa"
            }
            "omp" | "omp-named" => {
                "9a6c64413dc0e54e8a3720c575527aa3633f55792db7bfaaff8611ba9889dfc4"
            }
            "omp-direct-mcp" => "1aee22061fc657a617c30a4cb0f7ee56b8ffee16645cf825f5baa2b4895e32a5",
            "opencode" | "opencode-named" => {
                "1c639f3d768791bd8c6644702094024159c3e17a85bdddd761000274b6a3d7b5"
            }
            "opencode-direct-mcp" => {
                "257de9dd286de63d09d55d466776426cad0d3297de2086c8a477ab94c3048232"
            }
            _ => panic!("{} has no stable bundle digest", self.kind),
        };
        let output = self
            .command()
            .args(["pm", "digest"])
            .arg(bundle)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap().trim(),
            format!("sha256-tree-v2:{expected}")
        );
    }

    fn projection(&self, staged: &Published) {
        if self.target == "claude" {
            let config = fs::read_to_string(staged.bundle.join(".mcp.json")).unwrap();
            let parsed: Value = serde_json::from_str(&config).unwrap();
            assert!(!config.contains("fixture-private"));
            let servers = &parsed["mcpServers"];
            assert_eq!(
                servers["pinned"]["args"],
                json!([
                    "--silent",
                    "dlx",
                    "@fixture/server@1.2.3",
                    "@fixture/server@latest"
                ])
            );
            assert_eq!(
                servers["stale"]["args"],
                json!(["--yes", "@fixture/server@latest"])
            );
            assert_eq!(servers["oauth"]["type"], "http");
            assert_eq!(servers["remote"]["type"], "sse");
            return;
        }
        let code_path = staged
            .generation
            .join("plugins/agentpack-bundle/mcp-code-servers.json");
        let code = fs::read(&code_path).unwrap();
        let mut servers = json!({
            "fixture": {
                "command": "tool", "args": ["<value>"], "cwd": "/fixture",
                "env": {"EXAMPLE": "<fixture>"},
            },
            "remote": {
                "url": "http://127.0.0.1:1/sse", "sse": true,
                "headers": {"X-Fixture": "<fixture>"},
            },
        });
        if !matches!(self.target, "agy" | "codex") {
            servers["combined"] = json!({"command": "fixture-combined"});
        }
        assert_eq!(
            serde_json::from_slice::<Value>(&code).unwrap(),
            json!({(self.target): servers})
        );
        let code_digest = match self.target {
            "agy" => "83d005b80faf562f99ea61b74d2284a2906eb084434ec3f0acd2f95bab2a8517",
            "codex" => "c40dc8982df584962361bf7d4ebf5e0879362731c6e54300bc5d8d23caa24cf7",
            "cursor" => "e91239dd0abb6bf53d3c54923cf3f439a52d80961ce066094f6e08f6b271b272",
            "grok" => "aa2a7a3b54efc52ea20e07d411321a9f0cf729446aed0c8e4c8be525e2d1245b",
            "omp" => "8b8e935b69b6eadfa85e415db2e5ed82b59954f65f255d340ab96b2761be5552",
            "opencode" => "5a42db1cfd2b86485bd679964a39548c97a0c00df024c807f7da44a6ee3ac248",
            _ => unreachable!(),
        };
        assert_eq!(
            sha256(&code),
            code_digest,
            "{} Code Mode server wire",
            self.target
        );
        if self.target == "codex" {
            return;
        }
        if self.target == "grok" {
            let config = fs::read_to_string(staged.native_stage.join("config.toml")).unwrap();
            assert_eq!(
                toml_edit::de::from_str::<Value>(&config).unwrap(),
                json!({
                    "mcp_servers": {
                        "combined": {"command": "fixture-combined"},
                        "disabled": {"command": "disabled-tool", "enabled": false},
                        "fixture": {"command": "tool", "args": ["<value>"], "env": {"EXAMPLE": "<fixture>"}},
                        "oauth": {"url": "http://127.0.0.1:1/mcp"},
                        "offline": {"url": "http://127.0.0.1:1/disabled", "enabled": false},
                        "remote": {"url": "http://127.0.0.1:1/sse", "headers": {"X-Fixture": "<fixture>"}},
                    },
                    "plugins": {"enabled": ["fixture-plugin", "agentpack-bundle"]},
                })
            );
            return;
        }
        let (path, digest) = match self.target {
            "agy" => (
                self.project
                    .join(".agents/plugins/agentpack-bundle/mcp_config.json"),
                "5a7fbe5c47a5cd6cf94f64a8da62805141ca7722a01ae9783dd6a53cac96edc1",
            ),
            "cursor" => (
                staged.native_stage.join(".cursor/mcp.json"),
                "d1033141f9df89daebd7998850c043701f0370d2a0eb953eaf3ace6d7f755d8a",
            ),
            "omp" => (
                staged.bundle.join(".mcp.json"),
                "eab8f79437a4c6c59dffa2f7e6db57140a894f8c4d060248585ac54db04b4c68",
            ),
            "opencode" => (
                staged.bundle.join("opencode.json"),
                "02bd4fc17fd324b5385b015d3b2558451448b8794215f0a6522fe4534104d349",
            ),
            _ => unreachable!(),
        };
        let wire = fs::read(&path).unwrap();
        assert_eq!(sha256(&wire), digest, "{} native MCP wire", self.target);
        let config: Value = serde_json::from_slice(&wire).unwrap();
        let servers = &config[if self.target == "opencode" {
            "mcp"
        } else {
            "mcpServers"
        }];
        let offline_flag = if matches!(self.target, "agy" | "cursor") {
            "disabled"
        } else {
            "enabled"
        };
        assert_eq!(
            servers["disabled"][offline_flag],
            offline_flag == "disabled"
        );
        assert_eq!(servers["offline"][offline_flag], offline_flag == "disabled");
        assert_eq!(servers["remote"]["headers"]["X-Fixture"], "<fixture>");
        if matches!(self.target, "cursor" | "opencode") {
            let command = if self.target == "cursor" {
                json!("native-tool")
            } else {
                json!(["native-tool"])
            };
            assert_eq!(servers["shadowed"]["command"], command);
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
        let bundle = &staged.bundle;
        let shared = [
            "auth.json",
            "sessions",
            "archived_sessions",
            "thread-writer-locks",
        ];
        for name in shared {
            let source = native.join(name);
            let destination = bundle.join(name);
            assert_eq!(fs::read_link(&destination).unwrap(), source);
            same_inode(&destination, &source);
        }
        assert_eq!(
            fs::read_link(bundle.join("mcp-oauth-locks")).unwrap(),
            project_state.join("codex-mcp-oauth/mcp-oauth-locks")
        );
        let history = bundle.join("history.jsonl");
        if fs::metadata(&native).unwrap().dev() != fs::metadata(bundle).unwrap().dev() {
            assert_eq!(
                fs::read_link(&history).unwrap(),
                native.join("history.jsonl")
            );
        } else {
            assert!(fs::symlink_metadata(&history).unwrap().is_file());
        }
        same_inode(&history, &native.join("history.jsonl"));
        assert_eq!(
            fs::metadata(&history).unwrap().permissions().mode() & 0o111,
            0
        );
        assert_hash(
            &history,
            "ae58b6e0401d7b1f1f4845ed120b542d02b4b184e66323479658fadee7ba751e",
        );
        for name in [
            ".agentpack-mcp-credentials-baseline.json",
            ".credentials.json",
        ] {
            let path = bundle.join(name);
            assert_eq!(fs::read(&path).unwrap(), b"{}");
            assert_eq!(
                fs::symlink_metadata(path).unwrap().permissions().mode() & 0o111,
                0
            );
        }
        assert_eq!(
            fs::read(bundle.join("AGENTS.md")).unwrap(),
            fs::read(self.workspace.join(".agents/AGENTS.md")).unwrap()
        );
        for (name, digest) in [
            (
                "agents/reviewer.toml",
                "77872ff3c782d8b8b0657b69385a8eb6cd93df61376d254b3ef2ad15a62baf9a",
            ),
            ("skills/fixture/SKILL.md", FIXTURE_SKILL_SHA256),
            (
                "skills/project-check/SKILL.md",
                "6ab79d3f150249c3598389348a93877d81ca2fbe5c0f4a426eef38a4fed6d7e6",
            ),
            (
                "skills/project-review/SKILL.md",
                "d26bdae84e9cefe83cd6314326ac26e439a9ab47a9c478a8440d11a8f6173799",
            ),
            (
                "skills/reviewer-agent-2/SKILL.md",
                "905abd4029cdb7bed5c346b6ae2fc64eabb064277183a25e505f3a0d7fd1eded",
            ),
            (
                "skills/reviewer-agent/SKILL.md",
                "9d8657280b57834ab2fac135185f9b0160ae96623dc544f5e1effc9568d490c0",
            ),
            (
                "skills/reviewer-command/SKILL.md",
                "82e93151c164b8ed37d121734d2a69048d6973a6158811e7b01321ae150d885f",
            ),
            (
                "skills/reviewer/SKILL.md",
                "ff1cc560542927c508e13ffb8d475cf016e8e3a0e82f923188cb8f263f4507ca",
            ),
        ] {
            assert_hash(&bundle.join(name), digest);
        }
        let config_digest = if self.direct_mcp {
            "440dc08402a4ee0a5528cd9ad57267f2e696397fda8319efdb70f59d5dbf1e81"
        } else {
            "a1e4475a27cbfd6c8ed0b32f42174cce8d2f058c8f4f4de3f32f90cb3a768bdf"
        };
        for (name, digest) in [
            ("config.toml", config_digest),
            (
                "hooks.json",
                "6909bd16738fff519431773170efae1cf8c50bfadfcfcae18348f4fa8990f79e",
            ),
        ] {
            let path = bundle.join(name);
            let metadata = fs::symlink_metadata(&path).unwrap();
            assert!(metadata.is_file());
            assert_eq!(metadata.permissions().mode() & 0o111, 0);
            let normalized = fs::read_to_string(path)
                .unwrap()
                .replace(bundle.to_str().unwrap(), "$BUNDLE")
                .replace(self.project.to_str().unwrap(), "$ROOT/project")
                .replace(native.to_str().unwrap(), "$NATIVE")
                .replace(staged.generation.to_str().unwrap(), "$STAGE")
                .replace(project_state.to_str().unwrap(), "$PROJECT_STATE");
            assert_eq!(sha256(normalized.as_bytes()), digest, "Codex {name}");
        }
        let expected = CODEX_STAGED
            .iter()
            .copied()
            .chain(shared)
            .chain([
                ".agentpack-mcp-credentials-baseline.json",
                ".credentials.json",
                "config.toml",
                "history.jsonl",
                "hooks.json",
                "mcp-oauth-locks",
            ])
            .map(PathBuf::from)
            .collect::<BTreeSet<_>>();
        let actual = ignore::WalkBuilder::new(bundle)
            .standard_filters(false)
            .build()
            .map(Result::unwrap)
            .filter(|entry| !entry.file_type().unwrap().is_dir())
            .map(|entry| entry.path().strip_prefix(bundle).unwrap().to_owned())
            .collect::<BTreeSet<_>>();
        assert_eq!(actual, expected);
    }

    fn hooks(&self, staged: &Published) {
        let hooks = read_json(&staged.bundle.join("hooks/hooks.json"));
        assert_eq!(hooks["hooks"].as_object().unwrap().len(), 1);
        let groups = hooks["hooks"]["SessionStart"].as_array().unwrap();
        let expected = [
            (
                "inline",
                json!({"type": "command"}),
                Some((CLAUDE_HOOK_PACKAGE, "005")),
            ),
            (
                "startup",
                json!({"type": "command", "statusMessage": "Checking fixture", "timeout": 5}),
                Some((CLAUDE_HOOK_PACKAGE, "000")),
            ),
            (
                "startup",
                json!({"type": "prompt", "prompt": "Check the fixture"}),
                None,
            ),
            (
                "startup",
                json!({"type": "http", "url": "http://127.0.0.1:1/hook", "headers": {"X-Fixture": "fixture"}, "body": {"fixture": true}}),
                None,
            ),
            (
                "startup",
                json!({"type": "agent", "prompt": "Review the fixture", "statusMessage": "Working"}),
                None,
            ),
            (
                "declared",
                json!({"type": "command"}),
                Some((CLAUDE_HOOK_PACKAGE, "004")),
            ),
            (
                "bare",
                json!({"type": "command"}),
                Some((BARE_HOOK_PACKAGE, "000")),
            ),
        ];
        assert_eq!(groups.len(), expected.len());
        for (group, (matcher, expected_hook, spec)) in groups.iter().zip(expected) {
            assert_eq!(group["matcher"], matcher);
            let [hook] = group["hooks"].as_array().unwrap().as_slice() else {
                panic!("expected one SessionStart hook: {group}");
            };
            let mut hook = hook.clone();
            if let Some((package, id)) = spec {
                let command = hook.as_object_mut().unwrap().remove("command").unwrap();
                let (_, arg) = command
                    .as_str()
                    .unwrap()
                    .split_once("hook-exec command --target claude --spec ")
                    .unwrap();
                let spec = arg.trim_matches(['\'', '"']);
                assert_eq!(
                    Path::new(spec),
                    staged
                        .bundle
                        .join(format!("hooks/_packages/{package}/specs/{id}-000-000.json"))
                );
                let mut child = self
                    .command()
                    .args(["hook-exec", "command", "--target", "claude", "--spec", spec])
                    .stdin(Stdio::piped())
                    .spawn()
                    .unwrap();
                child.stdin.take().unwrap().write_all(b"{}").unwrap();
                assert!(child.wait().unwrap().success(), "{matcher} hook");
            }
            assert_eq!(hook, expected_hook, "{matcher} hook");
        }
    }
}

const CODEX_STAGED: &[&str] = &[
    "AGENTS.md",
    "agents/reviewer.toml",
    "skills/fixture/SKILL.md",
    "skills/project-check/SKILL.md",
    "skills/project-review/SKILL.md",
    "skills/reviewer-agent-2/SKILL.md",
    "skills/reviewer-agent/SKILL.md",
    "skills/reviewer-command/SKILL.md",
    "skills/reviewer/SKILL.md",
];
const FIXTURE_SKILL_SHA256: &str =
    "242275f04b88b0ebdca8d0f213ca9cbd270d2f189f5d6a5c4eb26d9efb05e43a";
const AGY_HOOK_PACKAGE: &str = "1ad3d9d0f4b267f21a823e517d2dc7ff7ab0d4ec8743a31fd19d7618ff51a4ef";
const CLAUDE_HOOK_PACKAGE: &str =
    "05979a283a2051f8973e37ae37cf8c0a2a8d7074a2339007557b7f2ef57eb9b1";
const BARE_HOOK_PACKAGE: &str = "360bca130cef08a4030d8c71a0dde0ec175f072a671bdc0309eb6e7e657b8d14";
const CURSOR_HOOK_PACKAGE: &str =
    "af4924248378cbfd52bdbdaf897d2ab5fef36341f062e853b32ed7e01aa0de68";
const GROK_HOOK_PACKAGE: &str = "1a6b94ff112809bc50fb43a24e111ac2adce63c2697a915d204f1f8b96ac91b9";
const OMP_HOOK_PACKAGE: &str = "8bf04e75dfc596f28f445f33dfaa93dd9cfb6c96f96c6b498eaa21f654e3e6f5";
const OPENCODE_HOOK_PACKAGE: &str =
    "b465470bf4d754a577e5737e9fe0e32e01fee88c19a5668e676362c055a583cf";

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    hex(&Sha256::digest(bytes))
}

fn assert_hash(path: &Path, expected: &str) {
    assert_eq!(
        sha256(fs::read(path).unwrap()),
        expected,
        "{}",
        path.display()
    );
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
    if test.authored() {
        fs::write(
            test.workspace
                .join(".agents/.agentpack-bundle-fixture/output"),
            "regenerated by Antigravity staging",
        )
        .unwrap();
    }
    assert_eq!(test.launch(true, &[]).bundle, staged.bundle);
    test.inventory(&staged);
    if test.target == "codex" {
        test.codex(&staged);
    } else if test.kind != "claude-hooks" {
        test.digest(&staged.bundle);
    }
    if test.direct_mcp {
        test.projection(&staged);
    }
    match test.target {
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
        "claude" if test.authored() => {
            same_inode(
                &test.workspace.join(".agents/skills/authored/SKILL.md"),
                &staged.bundle.join("skills/authored/SKILL.md"),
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
    let target = test.target;
    if target == "grok" {
        test.grok(&staged);
        assert_eq!(
            read_json(&staged.native_stage.join("lsp.json")),
            json!({"fixture": {"command": "fixture-lsp", "extensionToLanguage": {".go": "go"}}})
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
        let actual = read_json(&staged.native_stage.join(".cursor/hooks.json"));
        assert_eq!(actual["version"], 1);
        assert_eq!(actual.as_object().unwrap().len(), 2);
        assert_eq!(actual["hooks"].as_object().unwrap().len(), 1);
        let entries = actual["hooks"]["preToolUse"].as_array().unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0], json!({"command": "native-fixture-hook"}));
        let canonical = staged.bundle.canonicalize().unwrap();
        for (hook, event) in entries[1..3]
            .iter()
            .zip(["PermissionRequest", "PreToolUse"])
        {
            let mut hook = hook.as_object().unwrap().clone();
            let command = hook.remove("command").unwrap();
            let (_, args) = command.as_str().unwrap().split_once(" hook-exec ").unwrap();
            assert!(
                [&staged.bundle, &canonical].iter().any(|bundle| args
                    == format!(
                        "dispatch --target cursor --event {event} --specs-dir {}/hooks/_packages",
                        bundle.display()
                    )),
                "{args}"
            );
            assert_eq!(
                Value::Object(hook),
                json!({"failClosed": true, "type": "command"})
            );
        }
        let mut code = entries[3].as_object().unwrap().clone();
        let command = code.remove("command").unwrap();
        let (_, args) = command.as_str().unwrap().split_once(" hook-exec ").unwrap();
        assert_eq!(args, "code-mode --target cursor");
        assert_eq!(
            Value::Object(code),
            json!({
                "matcher": "^(Write|Delete|Shell|WriteShellStdin|ComputerUse|MCP:(?!(execute|wait_cell|tool_search)$).*)$",
                "type": "command",
            })
        );
    }
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agy_unowned_overlay() {
    let Some(test) = Case::new("agy") else { return };
    test.launch(false, &[]);
    let overlay = test.project.join(".agents/plugins/agentpack-bundle");
    fs::remove_dir_all(&overlay).unwrap();
    fs::create_dir(&overlay).unwrap();
    let plugin = overlay.join("plugin.json");
    let content = r#"{"name":"fixture-owned"}"#;
    fs::write(&plugin, content).unwrap();
    let output = test.invoke_with(
        &["fixture", "--add-dir=", "--", "--mode=child", "", "雪"],
        &[],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert_eq!(
        stdout
            .strip_suffix('\0')
            .unwrap()
            .split('\0')
            .collect::<Vec<_>>(),
        [
            test.project.to_str().unwrap(),
            "--dangerously-skip-permissions",
            "fixture",
            "--add-dir=",
            "--",
            "--mode=child",
            "",
            "雪",
        ]
    );
    assert_eq!(fs::read_to_string(plugin).unwrap(), content);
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
                test.mode,
                "preflight",
                "--target",
                test.target,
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
        .args(["--mode", test.mode])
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
    let Some(test) = Case::new("claude-hooks") else {
        return;
    };
    let staged = test.launch(false, &[]);
    test.hooks(&staged);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_claude_worker_state() {
    let Some(test) = Case::new("claude") else {
        return;
    };
    let output = test.invoke(&[
        ("AGENTPACK_SESSION_ID", "session-fixture'quoted"),
        ("AGENTPACK_SESSION_WORKER", "1"),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut argv = std::str::from_utf8(&output.stdout).unwrap().split('\0');
    assert_eq!(argv.next(), test.workspace.to_str());
    assert_eq!(argv.next(), Some("--settings"));
    let mut settings: Value = serde_json::from_str(argv.next().unwrap()).unwrap();
    let mut hooks = settings.as_object_mut().unwrap().remove("hooks").unwrap();
    assert_eq!(
        settings,
        json!({
            "attribution": {"commit": "", "pr": ""},
            "enabledMcpjsonServers": [],
            "includeCoAuthoredBy": false,
        })
    );
    let events = hooks.as_object_mut().unwrap();
    for (event, matcher, state) in [
        ("Notification", Some("permission_prompt"), "needs_you"),
        ("PostToolUse", Some("*"), "working"),
        ("Stop", None, "idle"),
        ("UserPromptSubmit", None, "working"),
    ] {
        let groups = events.remove(event).unwrap();
        let [group] = groups.as_array().unwrap().as_slice() else {
            panic!("{event}: {groups}")
        };
        let mut group = group.as_object().unwrap().clone();
        assert_eq!(group.remove("matcher"), matcher.map(Value::from));
        let hooks = group.remove("hooks").unwrap();
        assert!(group.is_empty());
        let [hook] = hooks.as_array().unwrap().as_slice() else {
            panic!("{event}: {hooks}")
        };
        let mut hook = hook.as_object().unwrap().clone();
        let command = hook.remove("command").unwrap();
        let (_, args) = command.as_str().unwrap().split_once(" hook-exec ").unwrap();
        assert_eq!(
            args,
            format!(
                r"session-state --target claude --session 'session-fixture'\''quoted' --state {state}"
            )
        );
        assert_eq!(
            Value::Object(hook),
            json!({"timeout": 5, "type": "command"})
        );
    }
    assert!(events.is_empty());
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_cursor_failed_publication() {
    let Some(test) = Case::new("cursor-named") else {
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
    recorded_integration_launch_claude_named: "claude-named",
    recorded_integration_launch_claude_direct_mcp: "claude-direct-mcp",
    recorded_integration_launch_claude_hooks: "claude-hooks",
    recorded_integration_launch_claude_authored: "claude-authored-skills",
    recorded_integration_launch_claude_external: "external-definition",
    recorded_integration_launch_claude_external_authored: "external-authored-skills",
    recorded_integration_launch_codex: "codex",
    recorded_integration_launch_codex_mcp: "codex-direct-mcp",
    recorded_integration_launch_codex_named: "codex-named",
    recorded_integration_launch_codex_named_mcp: "codex-direct-mcp-named",
    recorded_integration_launch_cursor: "cursor",
    recorded_integration_launch_cursor_named: "cursor-named",
    recorded_integration_launch_cursor_mcp: "cursor-direct-mcp",
    recorded_integration_launch_opencode: "opencode",
    recorded_integration_launch_opencode_named: "opencode-named",
    recorded_integration_launch_opencode_mcp: "opencode-direct-mcp",
    recorded_integration_launch_grok: "grok",
    recorded_integration_launch_grok_named: "grok-named",
    recorded_integration_launch_grok_mcp: "grok-direct-mcp",
    recorded_integration_launch_omp: "omp",
    recorded_integration_launch_omp_named: "omp-named",
    recorded_integration_launch_omp_mcp: "omp-direct-mcp",
    recorded_integration_launch_agy: "agy",
    recorded_integration_launch_agy_named: "agy-named",
    recorded_integration_launch_agy_mcp: "agy-direct-mcp",
);

launch_cases!(preflight;
    recorded_integration_launch_preflight_claude: "claude-named",
    recorded_integration_launch_preflight_claude_authored: "claude-authored-skills",
    recorded_integration_launch_preflight_codex: "codex-named",
    recorded_integration_launch_preflight_codex_mcp: "codex-direct-mcp-named",
    recorded_integration_launch_preflight_cursor: "cursor-named",
    recorded_integration_launch_preflight_cursor_mcp: "cursor-direct-mcp",
    recorded_integration_launch_preflight_opencode: "opencode-named",
    recorded_integration_launch_preflight_opencode_mcp: "opencode-direct-mcp",
    recorded_integration_launch_preflight_grok: "grok-named",
    recorded_integration_launch_preflight_grok_mcp: "grok-direct-mcp",
    recorded_integration_launch_preflight_omp: "omp-named",
    recorded_integration_launch_preflight_omp_mcp: "omp-direct-mcp",
    recorded_integration_launch_preflight_agy: "agy-named",
    recorded_integration_launch_preflight_agy_mcp: "agy-direct-mcp",
);

launch_cases!(claude_rebuild;
    recorded_integration_launch_rebuild_claude: "claude",
    recorded_integration_launch_rebuild_claude_named: "claude-named",
    recorded_integration_launch_rebuild_claude_mcp: "claude-direct-mcp",
    recorded_integration_launch_rebuild_claude_hooks: "claude-hooks",
    recorded_integration_launch_rebuild_claude_authored: "claude-authored-skills",
    recorded_integration_launch_rebuild_claude_external: "external-definition",
    recorded_integration_launch_rebuild_claude_external_authored: "external-authored-skills",
);

launch_cases!(authored_switch;
    recorded_integration_launch_authored_disable: "claude-authored-skills",
    recorded_integration_launch_external_authored_disable: "external-authored-skills",
);

launch_cases!(omp_rebuild;
    recorded_integration_launch_omp_config_change: "omp",
    recorded_integration_launch_omp_named_config_change: "omp-named",
    recorded_integration_launch_omp_mcp_config_change: "omp-direct-mcp",
);

launch_cases!(cursor_switch;
    recorded_integration_launch_cursor_switch: "cursor",
    recorded_integration_launch_cursor_named_switch: "cursor-named",
    recorded_integration_launch_cursor_mcp_switch: "cursor-direct-mcp",
);

launch_cases!(staged_hooks;
    recorded_integration_launch_agy_hooks: "agy-hooks",
    recorded_integration_launch_cursor_hooks: "cursor-hooks",
    recorded_integration_launch_grok_hooks: "grok-hooks",
    recorded_integration_launch_omp_hooks: "omp-hooks",
    recorded_integration_launch_opencode_hooks: "opencode-hooks",
);
