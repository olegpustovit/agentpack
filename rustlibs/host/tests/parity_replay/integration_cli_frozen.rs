use super::{
    CLI, Cli, assert_artifact, assert_projection, command, dry_run, fixture_package, input,
    input_text, run, sha256, stderr, stdout, unpack_input, words,
};
use crate::fs;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

const HARNESSES: [&str; 7] = [
    "agy", "claude", "codex", "cursor", "grok", "omp", "opencode",
];
const RULE_RENAME: &str = "warning: local/plugin: codex stages rules as skills and the skill name shared is taken; rule shared is staged as skill shared-rule";
const COMMIT: &str = "590a7e7246b69b6043cdeec81c7fb11279b4691e";
const SKILL_DIGEST: &str = "029ffe5891798ca9fe5baf44dc6eb52f0cea16e04e8cbf1182ab161a5172bd1b";
const CORRUPT_DIGEST: &str = "2d5aa1ffe30f64f831f4f6ff2143314259990b4906f0d9c57b34ff8ba264d02a";
fn sync_message(index_entries: usize) -> String {
    format!(
        "Sync finished — 1 skill(s), 1 plugin(s), {index_entries} cache index entr(ies). One merged bundle: agentpack-bundle.\n"
    )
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
        crate::pin::all_harnesses(&cli.replay.home)?;
        for tree in ["workspace", "source", "plugin-source", "rule-source"] {
            unpack_input(&cli.root, &format!("frozen-cli/{tree}.json"));
        }
        for cache in ["cache-0", "cache-1"] {
            unpack_input(&cli.replay.home, &format!("frozen-cli/{cache}.json"));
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
        for file in ["agentpack.toml", "pack.lock"] {
            let data = input_text(&format!("frozen-cli/{phase}/{file}"));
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

fn assert_inventory(frozen: &Frozen, mode: &str, mcp: bool) {
    let inventory = frozen.inventory(mode);
    assert_eq!(inventory.as_object().unwrap().len(), HARNESSES.len());
    let authored =
        sha256(fs::read(frozen.workspace.join(".agents/skills/authored/SKILL.md")).unwrap());
    let rule = sha256(fs::read(frozen.cli.root.join("plugin-source/rules/shared.mdc")).unwrap());
    let mut checked = std::collections::BTreeMap::new();
    let mut entry = |harness: &str, path: &str, size, digest| {
        let mut expected = json!({"kind": "f", "size": size, "digest": digest});
        if path == "skills/authored/SKILL.md" {
            expected["project"] = true.into();
        }
        assert_eq!(inventory[harness][path], expected, "{harness} {path}");
        *checked.entry(harness.to_owned()).or_insert(0) += 1;
    };
    for harness in HARNESSES {
        entry(
            harness,
            "skills/fixture/SKILL.md",
            64,
            "ebc04bb871468e802bf25b714819583fb10a58e50d10f53abef42264963b77c1",
        );
        entry(
            harness,
            "skills/fixture-plugin/SKILL.md",
            75,
            "402a10e1b07e6767fa65de8a2297cfa9d2b1b402a9db0f1048d14a7ced89b069",
        );
        let shared_agent = match harness {
            "codex" => "skills/shared/SKILL.md",
            "opencode" => "agents/team/shared.md",
            _ => "agents/shared.md",
        };
        entry(
            harness,
            shared_agent,
            83,
            "9bb41b979d1b8182228d618181508c66384963c892bd0ffb74270601b180146b",
        );
    }
    for harness in ["agy", "claude", "cursor", "grok", "omp"] {
        entry(
            harness,
            "agents/team/shared.md",
            69,
            "dc7abac29d137b9fe10db29fac3d6bd8ed262746145fe81ba2c506bb6968ae5b",
        );
    }
    for harness in ["agy", "claude", "grok"] {
        entry(harness, "rules/shared.mdc", 60, rule.as_str());
    }
    for harness in ["claude", "grok", "opencode"] {
        entry(
            harness,
            "skills/shared/SKILL.md",
            74,
            "a01c29db157685eb6e071285e01aae05c2bfb2c62ac87fe117d29c59655bf765",
        );
    }
    for harness in ["cursor", "omp"] {
        entry(
            harness,
            "rules/shared.mdc",
            61,
            "42f64ec978f8cf6370796ca3880675260d9bab7f8c71f5d5e7373de13c0dfa66",
        );
    }
    entry("claude", "skills/authored/SKILL.md", 70, authored.as_str());
    for (harness, path, size, digest) in [
        (
            "agy",
            "agents/agentpack-code-mode.md",
            243,
            "d6fdf9da1bec3441d83d65e5ba485242fea555bbee034af104260e4e4094e2fe",
        ),
        (
            "agy",
            "rules/agentpack-no-attribution.md",
            494,
            "b9feaa65a63710003d28eff01f95a4bc6897b6ab58920b98e263ed4dd5345fbd",
        ),
        (
            "agy",
            "rules/shared.md",
            85,
            "6ba0bacd8c89b6e4623cbd1201396dc601c1cf13ef2aa96f60b4b43a59e5742f",
        ),
        (
            "claude",
            ".claude-plugin/plugin.json",
            139,
            "0818c4642defea346713f56dfea4819acaec428e7a543d1347902a30d84da0c2",
        ),
        (
            "codex",
            "agents/shared.toml",
            109,
            "da261e336e92336f93e789e63a3097495602d4fec986f92176b862f17eb26143",
        ),
        (
            "codex",
            "skills/shared-rule/SKILL.md",
            79,
            "0cb814f05afca5aed714487e81f12e43f5fd0b325d89f652a2e5bb62c62ba873",
        ),
        (
            "omp",
            ".claude-plugin/plugin.json",
            27,
            "d059984d2687b8a0b752be747830709affbb4486aac775dc90315adeec3de10a",
        ),
        (
            "omp",
            ".omp-plugin/plugin.json",
            27,
            "d059984d2687b8a0b752be747830709affbb4486aac775dc90315adeec3de10a",
        ),
        (
            "omp",
            "rules/agentpack-guidance.md",
            515,
            "eb969a17d78cf8b78cb36d419f0cc7418410bc5a5b1a40546f864596aa0bcc78",
        ),
        (
            "opencode",
            "agentpack-no-attribution.md",
            422,
            "96b029dd56fd5032347123ca3aaf5b95905a3ebd1c55b9de3aff658d99cc403a",
        ),
    ] {
        entry(harness, path, size, digest);
    }
    if mcp {
        for (harness, path, size, digest) in [
            (
                "agy",
                "mcp_config.json",
                621,
                "07bcb427eeb9be10c210a0ea7fcd46dad7f0087f0e651af1888089c65bb80ded",
            ),
            (
                "claude",
                ".mcp.json",
                689,
                "fb38c7c8406a5ad2041b96793a03d4b400d92c757fd3c5b0633a21c65f71ecc6",
            ),
            (
                "claude",
                "mcp-code-servers.json",
                2115,
                "7f5a66fcb65db3be2768a3ebe99c7a41601cfcab44289a38ebbbabe4bb6ab5bf",
            ),
            (
                "cursor",
                "mcp.json",
                672,
                "fb45cc332c1ec5ad39d2d810ed008b87bee3fa463ac2609b0f601e3b5d0eb045",
            ),
            (
                "omp",
                ".mcp.json",
                713,
                "d0fc58b9158f10ba56cb82de7a30a95d69b811a1e7c8c498d5e735619f4b3e1c",
            ),
            (
                "opencode",
                "opencode.json",
                863,
                "1075d4fd33b36c5421f0c8af48ef5d797c1134dfba7b79d616d948953fdde64b",
            ),
        ] {
            entry(harness, path, size, digest);
        }
    } else {
        entry(
            "opencode",
            "opencode.json",
            110,
            "3ac5ce5beeecc4d1a0c300be6e0d389ada9ea0877a5b82546d9e537a7c95b158",
        );
    }
    for (harness, size) in checked {
        assert_eq!(
            inventory[&harness].as_object().unwrap().len(),
            size,
            "{harness}"
        );
    }
}

#[test]
fn recorded_cli_frozen_sync_inventory() {
    let Some(frozen) = Frozen::new() else { return };
    let lock = frozen.lock();
    frozen.cli.exact(
        frozen.command("review"),
        &["sync", "--dry-run"],
        0,
        &dry_run(1, 1),
        "",
    );
    assert_eq!(frozen.lock(), lock);
    frozen.cli.exact(
        frozen.command("review"),
        &["sync"],
        0,
        &sync_message(0),
        &format!("{RULE_RENAME}\n"),
    );
    assert_eq!(frozen.lock(), lock);
    let cache = cache_path(&frozen, &lock);
    let original = fs::read(&cache).unwrap();
    fs::remove_dir_all(cache.parent().unwrap()).unwrap();
    frozen.cli.exact(
        frozen.command("review"),
        &["sync", "--verify-only"],
        0,
        "Staging checks passed\n",
        "",
    );
    assert_eq!(fs::read(&cache).unwrap(), original);
    assert_eq!(frozen.lock(), lock);

    let skill = frozen
        .stage("review")
        .join("plugins/agentpack-bundle/skills/fixture/SKILL.md");
    let replacement = skill.with_extension("replacement");
    fs::write(&replacement, b"changed staged skill\n").unwrap();
    fs::rename(replacement, &skill).unwrap();
    let updated = run(frozen.command("review"), &["sync", "--update-lock"], 0);
    assert_eq!(stdout(&updated), sync_message(1));
    let mut warnings: Vec<_> = stderr(&updated).lines().collect();
    warnings.sort_unstable();
    let drift = format!(
        "warning: 1 staged file(s) changed since the last sync and were replaced from the verified cache: modified {}",
        skill.display(),
    );
    assert_eq!(warnings, [drift.as_str(), RULE_RENAME]);
    assert_eq!(frozen.lock(), lock);
    assert_eq!(
        sha256(fs::read(cache).unwrap()),
        sha256(fs::read(frozen.cli.root.join("source/SKILL.md")).unwrap())
    );
    assert_inventory(&frozen, "review", false);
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
    let refused = run(frozen.command("review"), &["sync"], 1);
    assert_eq!(stdout(&refused), "");
    assert_eq!(
        words(stderr(&refused)),
        format!(
            "content hash mismatch: local/fixture expected sha256-tree-v2:{SKILL_DIGEST} actual sha256-tree-v2:{CORRUPT_DIGEST} cache {} commit {COMMIT} repair agentpack sync --repair (re-fetches the commit and verifies it again) ERROR Content hash mismatch for local/fixture: nothing was staged from the cache entry.",
            cache.parent().unwrap().display(),
        )
    );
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
    let index = fs::File::open(input("frozen-cli/cache-index.db.gz")).unwrap();
    std::io::copy(
        &mut flate2::read::GzDecoder::new(index),
        &mut fs::File::create(frozen.cli.replay.home.join("cache/index.db")).unwrap(),
    )
    .unwrap();
    let repaired = run(frozen.command("review"), &["sync", "--repair"], 0);
    assert_eq!(stdout(&repaired), sync_message(1));
    assert_eq!(
        stderr(&repaired).trim_start_matches("warning: "),
        format!(
            "repaired local/fixture: re-fetched commit {COMMIT} into {} and verified sha256-tree-v2:{SKILL_DIGEST} (the entry was sha256-tree-v2:{CORRUPT_DIGEST})\n{RULE_RENAME}\n",
            cache.parent().unwrap().display(),
        )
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
    frozen.cli.exact(
        frozen.command("review"),
        &["env", "restore"],
        0,
        "Restored locked cache + staging for $ROOT/full-staging (pack.lock unchanged)\n",
        &format!("{RULE_RENAME}\n"),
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
    assert_eq!(artifacts.len(), 5);
    let plugin = &artifacts["local/plugin"];
    assert_artifact(
        plugin,
        "local/plugin",
        "plugin",
        "plugin",
        "local/plugin",
        "package",
        "declared",
    );
    assert_eq!(
        plugin["properties"],
        json!({
            "source_digest": "sha256-tree-v2:c695bd2d27c162155d3d07d962309eed3a13b85b221d4dc66c192880b24ce513",
        })
    );
    let authored = &artifacts[".agents:skills/authored/SKILL.md:claude"];
    assert_artifact(
        authored,
        ".agents:skills/authored/SKILL.md:claude",
        "skill",
        "authored",
        ".agents",
        "project",
        "generated",
    );
    assert_projection(
        authored,
        &frozen.workspace.join(".agents/skills/authored/SKILL.md"),
        "skill",
        "skills/authored/SKILL.md",
        None,
        json!({"target": "claude"}),
    );
    for (id, module, name, source, from, digest) in [
        (
            "local/fixture:SKILL.md",
            "local/fixture",
            "fixture",
            "source/SKILL.md",
            "skill",
            "ebc04bb871468e802bf25b714819583fb10a58e50d10f53abef42264963b77c1",
        ),
        (
            "local/plugin:rules/shared.mdc",
            "local/plugin",
            "shared",
            "plugin-source/rules/shared.mdc",
            "rule",
            "a01c29db157685eb6e071285e01aae05c2bfb2c62ac87fe117d29c59655bf765",
        ),
        (
            "local/plugin:skills/fixture-plugin/SKILL.md",
            "local/plugin",
            "fixture-plugin",
            "plugin-source/skills/fixture-plugin/SKILL.md",
            "skill",
            "402a10e1b07e6767fa65de8a2297cfa9d2b1b402a9db0f1048d14a7ced89b069",
        ),
    ] {
        let artifact = &artifacts[id];
        assert_artifact(artifact, id, "skill", name, module, "package", "generated");
        assert_projection(
            artifact,
            &frozen.cli.root.join(source),
            from,
            &format!("skills/{name}/SKILL.md"),
            Some(digest),
            json!({}),
        );
    }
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
    frozen.use_inputs("mcp");
    for args in [
        ["sync"].as_slice(),
        &["sync", "--verify-only"],
        &["env", "restore"],
    ] {
        frozen.success("mcp-review", args);
    }
    assert_inventory(&frozen, "mcp-review", true);
    let file = frozen
        .stage("mcp-review")
        .join("plugins/agentpack-bundle/mcp-code-servers.json");
    let bytes = fs::read(&file).unwrap();
    assert_eq!(
        sha256(&bytes),
        "7f5a66fcb65db3be2768a3ebe99c7a41601cfcab44289a38ebbbabe4bb6ab5bf"
    );
    let servers: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(servers.as_object().unwrap().len(), HARNESSES.len());
    let mut expected = ejected_servers(true);
    expected["remote"] = json!({"url": "http://127.0.0.1:1/sse", "sse": true, "headers": {"X-Fixture": "<fixture>"}});
    for harness in HARNESSES {
        assert_eq!(servers[harness], expected, "{harness}");
    }
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    frozen.check();
}

fn ejected_servers(cwd: bool) -> Value {
    let mut expected = json!({
        "fixture": {"command": "tool", "args": ["<value>"], "env": {"EXAMPLE": "<fixture>"}},
        "pinned": {"command": "npx", "args": ["--yes", "@fixture/server@1.2.3", "--stdio"]},
    });
    if cwd {
        expected["fixture"]["cwd"] = "/fixture".into();
    }
    expected
}

const EJECTED_SKILLS: [&str; 4] = [
    ".agents/plugins/agentpack-bundle/skills/fixture/SKILL.md",
    ".agents/skills/fixture/SKILL.md",
    ".claude/skills/fixture/SKILL.md",
    ".cursor/skills/fixture/SKILL.md",
];
const EJECTED_RULES: [(&str, &str); 6] = [
    (
        ".agents/plugins/agentpack-bundle/rules/scoped.md",
        "---\ndescription: Scope by path\ntrigger: glob\nglobs: \"**/*.go,scripts/*.sh\"\n---\n\nRun the path checks.\n",
    ),
    (
        ".agents/skills/scoped/SKILL.md",
        "---\nname: scoped-code\ndescription: Scope by path\n---\n\n## Original rule scope\n- Original Cursor globs: `**/*.go`, `scripts/*.sh`\n\nRun the path checks.\n",
    ),
    (".claude/rules/always.md", "Always here.\n"),
    (
        ".claude/rules/scoped-code.md",
        "---\npaths:\n  - \"**/*.go\"\n  - \"scripts/*.sh\"\n---\n\nRun the path checks.\n",
    ),
    (
        ".claude/skills/optional/SKILL.md",
        "---\nname: optional\ndescription: Optional guidance\n---\n\nCall when needed.\n",
    ),
    (
        ".cursor/rules/scoped.mdc",
        "---\ndescription: Scope by path\nglobs:\n- \"**/*.go\"\n- scripts/*.sh\n---\n\nRun the path checks.\n",
    ),
];
const EJECTED_CONFIG: [&str; 4] = [
    ".claude/settings.json",
    ".codex/config.toml",
    ".cursor/mcp.json",
    ".mcp.json",
];

fn frozen_eject_projection(already_ejected: bool) {
    let Some(frozen) = Frozen::new() else { return };
    frozen.use_inputs("eject");
    unpack_input(&frozen.cli.replay.home, "frozen-cli/cache-2.json");
    if already_ejected {
        unpack_input(&frozen.cli.root, "frozen-cli/go-eject-tree.json");
    }
    let text = frozen.success("mcp-review", &["eject"]);
    assert!(text.contains("Ejected mode mcp-review for [claude cursor codex agy]"));
    let read = |file: &str| fs::read_to_string(frozen.workspace.join(file)).unwrap();
    for file in EJECTED_SKILLS {
        let source = fs::read_to_string(frozen.cli.root.join("source/SKILL.md")).unwrap();
        assert_eq!(
            read(file),
            source.replace("---\nBody\n", "---\n\nBody\n"),
            "{file}"
        );
    }
    for (file, expected) in EJECTED_RULES {
        assert_eq!(read(file), expected, "{file}");
    }
    for (name, want) in [
        (
            ".claude/settings.json",
            json!({"enabledMcpjsonServers": ["fixture", "pinned"]}),
        ),
        (
            ".cursor/mcp.json",
            json!({"mcpServers": ejected_servers(false)}),
        ),
        (".mcp.json", json!({"mcpServers": ejected_servers(false)})),
    ] {
        assert_eq!(
            serde_json::from_str::<Value>(&read(name)).unwrap(),
            want,
            "{name}"
        );
    }
    let codex: Value = toml_edit::de::from_str(&read(".codex/config.toml")).unwrap();
    assert_eq!(codex, json!({"mcp_servers": ejected_servers(true)}));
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
    unpack_input(&frozen.cli.root, "frozen-cli/go-eject-tree.json");
    let paths = EJECTED_SKILLS
        .into_iter()
        .chain(EJECTED_RULES.map(|(path, _)| path))
        .chain(EJECTED_CONFIG);
    for name in paths.clone() {
        assert!(frozen.workspace.join(name).is_file());
    }
    frozen.success("mcp-review", &["eject", "--remove"]);
    for name in paths {
        assert!(
            !frozen.workspace.join(name).exists(),
            "Go eject removal left {name}"
        );
    }
    frozen.check();
}

const PATH_DEPENDENCY: &str =
    "name = 'repair'\n[dependencies]\nfixture = { path = 'path-skill' }\n";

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
    let Some(frozen) = path_dependency() else {
        return;
    };
    let lock = frozen.lock();
    assert_eq!(
        lock,
        format!(
            "lockfile_version = 3\n\n[meta]\nname = 'repair'\nversion = '0.0.1'\n{}",
            fixture_package(&frozen.workspace.join("path-skill"), COMMIT, SKILL_DIGEST)
        )
    );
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
    let Some(frozen) = path_dependency() else {
        return;
    };
    let lock = frozen.lock();
    let stage = frozen.stage("default");

    fs::remove_file(frozen.workspace.join("pack.lock")).unwrap();
    super::success(
        frozen.command("default"),
        &["sync", "--verify-only"],
        "Staging checks passed\n",
    );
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
    let actual = run(frozen.command("default"), &["sync", "--verify-only"], 1);
    assert_eq!(stdout(&actual), "");
    let diagnostic = "Claude staging missing skill SKILL.md";
    let (prefix, wrapped_path) = stderr(&actual)
        .split_once(diagnostic)
        .expect(stderr(&actual));
    let missing = stage.join("plugins/agentpack-bundle/skills/extra/SKILL.md");
    let compact = |text: &str| text.split_whitespace().collect::<String>();
    assert_eq!(
        compact(wrapped_path),
        compact(&format!("{}.", missing.display()))
    );
    assert_eq!(
        words(prefix),
        "warning: pack.lock: added extra at commit ac4ececb0ad134b5237134294f0363840ed10e58 ERROR"
    );
    assert!(!missing.exists());
    assert_eq!(frozen.stage("default"), stage);
    frozen.check();
}

#[test]
fn recorded_cli_marketplace_add_all() {
    use crate::tls::{header, provider, tunnel};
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
    let good = "a".repeat(40);
    let bad = "b".repeat(40);
    let archives = std::collections::BTreeMap::from([
        (
            format!("/acme/market/tar.gz/{good}"),
            fs::read(input("marketplace-add/a.tar.gz")).unwrap(),
        ),
        (
            format!("/acme/market/tar.gz/{bad}"),
            fs::read(input("marketplace-add/b.tar.gz")).unwrap(),
        ),
    ]);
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
            let data = &archives[path];
            fetched.insert(path.to_owned());
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",data.len()).unwrap();
            stream.write_all(data).unwrap();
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
    let mut expected_manifest = original.to_owned();
    let mut expected_lock =
        "lockfile_version = 3\n\n[meta]\nname = 'fixture'\nversion = '1.0.0'\n".to_owned();
    for (name, key, digest) in [
        (
            "one",
            "7e5be36916a4e29da8e8e293d79d2ff6ac9c53664865b4a8296bcca531043acc",
            "d2d9fcf800885a73010991be41ea9d7af449ea715b8f644338450689de25a9ca",
        ),
        (
            "two",
            "9ae94362ebf1177239117a815be2fff0782cc7fa38751277f72a111fc016231e",
            "a41088ca0ac002d5b60f99982698e7eeda1e11ae33411925b0c37ad1f83e114a",
        ),
    ] {
        expected_manifest.push_str(&format!("\"github.com/acme/market/{name}\" = \"{good}\"\n"));
        expected_lock.push_str(&format!(
            "\n[[packages]]\nmodule = 'github.com/acme/market/{name}'\ndirect = true\nkind = 'plugin'\nurl = 'https://github.com/acme/market/tree/{good}/{name}'\nowner = 'acme'\nrepo = 'market'\npath = '{name}'\ncommit = '{good}'\ncache_key = '{key}'\ncontent_hash = 'sha256-tree-v2:{digest}'\n"
        ));
    }
    assert_eq!(fs::read_to_string(manifest).unwrap(), expected_manifest);
    assert_eq!(fs::read_to_string(lock).unwrap(), expected_lock);
    cli.replay.check_budget(CLI);
}
