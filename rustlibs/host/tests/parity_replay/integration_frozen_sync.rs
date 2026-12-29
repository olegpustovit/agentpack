use super::integration_staging::unpack;
use super::pin::{all_harnesses, pin_home, pin_home_file};
use crate::{fs, Replay};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{DirBuilder, File, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const NAME: &str = "TestRustFrozenSyncGoParity";
const BUNDLE: &str = "plugins/agentpack-bundle";
const MATERIALIZED: &str = "materialized-default-claude.json";
const LAUNCH: &str = "launch-sync-default.claude-c857d09d.state";
const FROZEN_INPUT: &str = "frozen-sync/files.json";
const DISABLED: &str = "8035620521b6f2071353146aaa881c0f81badce52c64d2231556e6b87899b2cf";
const RESTORE: &str = "c70ea2f92331dad98ef701084dbd6ce0320a018f67a67da3209a602ce046c7bd";
const WARM: &str = "387a343611ec861429d4e9bdd3a0ef9b5a11e623595bbde636856bd272c6ff0d";
const DISABLED_HASH: &str =
    "sha256-tree-v2:e9a7f4b1148fd364b31996862f48035324c4f2e3900ec128177ecdb76ce252db";
const RESTORE_HASH: &str =
    "sha256-tree-v2:e58b9ed83c188423c1313b35e330c3f48bfc9f793158b6e56878ec8ae1870b2b";
const SKILLS_DIGEST: &str =
    "sha256-tree-v2:7ea07e987624b85c011ddf29fac80fb4ccda8abf8daf9a097c200cdca0bb27fe";
const STAGE_DIGEST: &str =
    "sha256-tree-v2:124d8aea131b7a07cc6ce068450e06b05d1ad8a130fc3cdf7f6b2c7442c07eeb";
const STRIPPED_BUNDLE_DIGEST: &str =
    "sha256-tree-v2:ea1e778d32467a1627b3d5bdc5179bdbde999c8ae5a9453f8a966b8a0426c58d";

fn input(path: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/inputs")
            .join(path),
    )
    .unwrap()
}

struct Frozen {
    replay: Replay,
    root: PathBuf,
    project: PathBuf,
    publish: PathBuf,
    original: String,
    stages: PathBuf,
    state: PathBuf,
    fake: PathBuf,
}

impl Frozen {
    fn new(inputs: &str, legacy: Option<&Path>) -> Option<Self> {
        let mut replay = Replay::new();
        let root = replay.root().canonicalize().unwrap();
        replay.home = root.join("home");
        if let Some(legacy) = legacy {
            pin_home_file(&replay.home, "pm", legacy);
        } else {
            pin_home(&replay.home, "pm")?;
        }
        let files: Vec<_> = serde_json::from_slice(&input(inputs)).unwrap();
        unpack(&root, &files);
        let project = root.join("project");
        let original = fs::read_to_string(project.join("pack.lock")).unwrap();
        let output = root.join("output");
        fs::create_dir(&output).unwrap();
        let stages = root.join("staging <&>");
        private_dir(&stages);
        let hash: String = Sha256::digest(project.as_os_str().as_encoded_bytes())[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let state = replay.home.join("projects").join(hash);
        let fake = root.join("claude");
        fs::write(&fake, "#!/bin/sh\nprintf '%s\\000' \"$0\" \"$@\"\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        Some(Self {
            replay,
            root,
            project,
            publish: output.join("published"),
            original,
            stages,
            state,
            fake,
        })
    }

    fn command(&self) -> Command {
        let mut command = self.replay.command();
        command
            .env("AGENTPACK_STAGING_ROOT", &self.stages)
            .env("AGENTPACK_KEEP_ATTRIBUTION", "")
            .env("CLAUDE_CODE_PATH", &self.fake);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn frozen(&self) -> Output {
        self.command()
            .args(["pm", "frozen-sync"])
            .arg(&self.project)
            .arg(&self.publish)
            .output()
            .unwrap()
    }

    fn lock(&self) -> PathBuf {
        self.project.join("pack.lock")
    }

    fn unchanged(&self) {
        assert_eq!(fs::read_to_string(self.lock()).unwrap(), self.original);
    }

    fn digest(&self, path: &Path) -> String {
        let output = self
            .command()
            .args(["pm", "digest"])
            .arg(path)
            .output()
            .unwrap();
        check(&output, 0, "");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn no_output(&self) {
        assert!(fs::read_dir(self.publish.parent().unwrap())
            .unwrap()
            .next()
            .is_none());
    }

    fn fresh(&self, keep: &str) -> Option<(PathBuf, Vec<String>)> {
        pin_home(&self.replay.home, "harness_claude")?;
        copy_tree(
            &self.root.join("sources").join(RESTORE),
            &self.replay.home.join("cache").join(RESTORE),
        );
        let output = self
            .command()
            .env("AGENTPACK_KEEP_ATTRIBUTION", keep)
            .args(["--debug", "claude", "--workspace"])
            .arg(&self.project)
            .arg("fixture")
            .output()
            .unwrap();
        check(&output, 0, "fast-sync=false");
        let args = String::from_utf8(output.stdout)
            .unwrap()
            .split_terminator('\0')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let bundle = args.iter().find(|arg| arg.ends_with(BUNDLE)).unwrap();
        Some((
            Path::new(bundle)
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .to_owned(),
            args,
        ))
    }
}

fn private_dir(path: &Path) {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .unwrap();
}

fn copy_tree(from: &Path, to: &Path) {
    private_dir(to);
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_tree(&entry.path(), &dest);
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(entry.path()).unwrap(), dest).unwrap();
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn check(out: &Output, code: i32, diagnostic: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(code), "{stderr}");
    assert!(
        stderr.contains(diagnostic),
        "expected {diagnostic:?}: {stderr}"
    );
}

fn sha(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

#[test]
fn recorded_integration_frozen_sync_projection() {
    let Some(test) = Frozen::new(FROZEN_INPUT, None) else {
        return;
    };
    let output = test.frozen();
    check(&output, 0, "");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["lockDigest"], sha(test.original.as_bytes()));
    assert_eq!(result["stageDigest"], STAGE_DIGEST);
    assert_eq!(result["stagedSkills"], 2);
    assert_eq!(result["localRestores"], 1);
    assert_eq!(test.digest(&test.publish), STAGE_DIGEST);
    let skills = test.publish.join("skills");
    assert_eq!(test.digest(&skills), SKILLS_DIGEST);
    assert_eq!(listing(&skills), ["restore", "warm"]);
    for (name, key, markdown_digest) in [
        (
            "warm",
            WARM,
            "sha256:7d0cec41c85f794066a0379a386028f0fee30e63094d20098f16604c03e9f015",
        ),
        (
            "restore",
            RESTORE,
            "sha256:48919224fce9163ffd78336c657291e63874d0ba30de5f7fd5af0bc87e1c1875",
        ),
    ] {
        let staged = skills.join(name);
        assert_eq!(
            sha(&fs::read(staged.join("SKILL.md")).unwrap()),
            markdown_digest,
            "{name}/SKILL.md"
        );
        let script = staged.join("bin/run");
        assert_eq!(
            fs::read(&script).unwrap(),
            fs::read(test.root.join("sources").join(key).join("bin/run")).unwrap()
        );
        assert_eq!(
            fs::metadata(script).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    assert!(!test.replay.home.join("cache").join(RESTORE).exists());
    test.unchanged();
    check(&test.frozen(), 1, "already exists");
    assert_eq!(test.digest(&test.publish), STAGE_DIGEST);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_refusals() {
    let Some(test) = Frozen::new(FROZEN_INPUT, None) else {
        return;
    };
    let file = test
        .replay
        .home
        .join("cache")
        .join(DISABLED)
        .join("SKILL.md");
    let before = fs::read(&file).unwrap();
    fs::write(&file, "tampered").unwrap();
    let result = test.frozen();
    check(&result, 1, DISABLED_HASH);
    check(&result, 1, "got sha256-tree-v2:");
    test.no_output();
    test.unchanged();
    fs::write(&file, before).unwrap();
    let source = test.root.join("sources").join(RESTORE).join("bin/run");
    let script = fs::read(&source).unwrap();
    fs::write(&source, "#!/bin/sh\nexit 1\n").unwrap();
    let result = test.frozen();
    check(&result, 1, RESTORE_HASH);
    check(&result, 1, "got sha256-tree-v2:");
    test.no_output();
    test.unchanged();
    fs::write(&source, script).unwrap();
    fs::write(test.lock(), test.original.replacen(DISABLED_HASH, "", 1)).unwrap();
    check(&test.frozen(), 1, "invalid content_hash");
    test.no_output();
    let quoted = test
        .original
        .replacen("lockfile_version", "'lockfile_version'", 1);
    fs::write(test.lock(), &quoted).unwrap();
    check(&test.frozen(), 0, "");
    assert_eq!(test.digest(&test.publish), STAGE_DIGEST);
    assert_eq!(fs::read_to_string(test.lock()).unwrap(), quoted);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_pin_before_cache() {
    let Some(test) = Frozen::new("frozen-sync-pin-order/files.json", None) else {
        return;
    };
    let disabled = test
        .replay
        .home
        .join("cache")
        .join(DISABLED)
        .join("SKILL.md");
    fs::write(disabled, "tampered").unwrap();
    check(&test.frozen(), 1, "has cache_key");
    test.no_output();
    test.replay.check_budget(NAME);
}

fn check_old_pm(key: &str, code: i32) {
    let Some(path) = std::env::var_os(key) else {
        eprintln!("set {key} to replay that release PM artifact");
        return;
    };
    let test = Frozen::new(FROZEN_INPUT, Some(Path::new(&path))).unwrap();
    let output = test.frozen();
    if code == 0 {
        check(&output, 0, "");
        // The candidate PM qualifies the old release's projected tree digest.
        pin_home(&test.replay.home, "pm").unwrap();
        assert_eq!(test.digest(&test.publish), STAGE_DIGEST);
        test.unchanged();
    } else {
        check(&output, code, "pinned PM lacks");
        test.no_output();
    }
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_pm_012() {
    check_old_pm("AGENTPACK_RUST_PM_LEGACY", 2);
}

#[test]
fn recorded_integration_frozen_sync_pm_013() {
    check_old_pm("AGENTPACK_RUST_PM_013", 0);
}

fn listing(path: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

fn guard(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .unwrap()
}

#[test]
fn recorded_integration_frozen_sync_generation_checks() {
    let Some(test) = Frozen::new(FROZEN_INPUT, None) else {
        return;
    };
    let Some((active, _)) = test.fresh("") else {
        return;
    };
    let modes = active.parent().unwrap();
    let pointer = modes.join("default.current");
    let record = test.state.join(MATERIALIZED);
    let inventory = active.join(".staged.json");
    let before = [
        fs::read(&pointer).unwrap(),
        fs::read(&record).unwrap(),
        fs::read(&inventory).unwrap(),
    ];
    let (mode_files, state_files) = (listing(modes), listing(&test.state));
    let verify = |code: i32, message: &str| {
        let output = test
            .command()
            .args(["pm", "frozen-sync", "--check-generation"])
            .arg(&test.project)
            .output()
            .unwrap();
        check(&output, code, message);
        assert_eq!(listing(modes), mode_files);
        assert_eq!(listing(&test.state), state_files);
        assert_eq!(
            [
                fs::read(&pointer).unwrap(),
                fs::read(&record).unwrap(),
                fs::read(&inventory).unwrap()
            ],
            before
        );
        test.unchanged();
        output
    };
    for path in [
        test.state.join("mutation.lock"),
        test.state.join("staging-default.lock"),
        modes.join("default.current.lock"),
    ] {
        let lock = guard(&path);
        lock.lock().unwrap();
        verify(1, path.to_str().unwrap());
        lock.unlock().unwrap();
    }
    let journal = test
        .replay
        .home
        .join("registry/transactions")
        .join(test.state.file_name().unwrap())
        .with_extension("json");
    private_dir(journal.parent().unwrap());
    fs::write(&journal, "pending fixture").unwrap();
    verify(2, "pending Go definition journal");
    assert_eq!(fs::read_to_string(&journal).unwrap(), "pending fixture");
    fs::remove_file(journal).unwrap();
    let output = verify(0, "");
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(actual["stageDigest"], STAGE_DIGEST);
    assert_eq!(actual["bundleDigest"], STRIPPED_BUNDLE_DIGEST);
    assert_eq!(actual["lockDigest"], sha(test.original.as_bytes()));
    assert!(actual["checkedGeneration"]
        .as_str()
        .unwrap()
        .starts_with("default-g-"));
    let skill = test.replay.home.join("cache").join(WARM).join("SKILL.md");
    fs::write(&skill, "changed").unwrap();
    verify(1, "expected sha256-tree-v2:");
    assert_eq!(fs::read_to_string(skill).unwrap(), "changed");
    test.replay.check_budget(NAME);
}

struct Records {
    active: PathBuf,
    candidate: PathBuf,
    pointer: PathBuf,
    original_pointer: Vec<u8>,
    live_materialized: PathBuf,
    live_launch: PathBuf,
    original_materialized: Vec<u8>,
}

impl Records {
    fn new(test: &Frozen) -> Option<Self> {
        let (active, _) = test.fresh("")?;
        let modes = active.parent().unwrap();
        let candidate = modes.join("default-g-41");
        copy_tree(&active, &candidate);
        let _ = guard(&candidate.with_extension("lease"));
        let pointer = modes.join("default.current");
        let live_materialized = test.state.join(MATERIALIZED);
        let live_launch = test.state.join(LAUNCH);
        fs::remove_file(&live_launch).unwrap();
        let original_pointer = fs::read(&pointer).unwrap();
        let original_materialized = fs::read(&live_materialized).unwrap();
        Some(Self {
            active,
            candidate,
            pointer,
            original_pointer,
            live_materialized,
            live_launch,
            original_materialized,
        })
    }

    fn unchanged(&self, test: &Frozen) {
        assert_eq!(fs::read(&self.pointer).unwrap(), self.original_pointer);
        assert_eq!(
            fs::read(&self.live_materialized).unwrap(),
            self.original_materialized
        );
        assert!(!self.live_launch.exists());
        test.unchanged();
    }

    fn materialization(&self, test: &Frozen, workspace: &Path, generation: &Path) -> Output {
        test.command()
            .args(["pm", "stage-materialization"])
            .arg(&test.project)
            .arg(workspace)
            .arg(generation.file_name().unwrap())
            .output()
            .unwrap()
    }

    fn launch(&self, test: &Frozen, executable: &Path) -> Output {
        test.command()
            .args(["pm", "stage-launch-state"])
            .arg(&test.project)
            .arg(&test.project)
            .arg(self.candidate.file_name().unwrap())
            .arg(executable)
            .output()
            .unwrap()
    }

    fn refuse_materialization(&self, test: &Frozen, workspace: &Path, candidate: &Path, why: &str) {
        check(&self.materialization(test, workspace, candidate), 1, why);
        assert!(!self.candidate.join(MATERIALIZED).exists());
        self.unchanged(test);
    }

    fn refuse_launch(&self, test: &Frozen, why: &str) {
        check(&self.launch(test, &test.replay.binary), 1, why);
        assert!(!self.candidate.join(LAUNCH).exists());
        self.unchanged(test);
    }
}

#[test]
fn recorded_integration_frozen_sync_materialization_guards() {
    let Some(test) = Frozen::new(FROZEN_INPUT, None) else {
        return;
    };
    let Some(records) = Records::new(&test) else {
        return;
    };
    records.refuse_materialization(&test, &test.project, &records.active, "inactive generation");
    let workspace = test.root.join("external");
    private_dir(&workspace);
    records.refuse_materialization(
        &test,
        &workspace,
        &records.candidate,
        "materialization inputs or generation changed",
    );
    let lease = records.candidate.with_extension("lease");
    let locked = guard(&lease);
    locked.lock_shared().unwrap();
    records.refuse_materialization(
        &test,
        &test.project,
        &records.candidate,
        lease.to_str().unwrap(),
    );
    records.refuse_launch(&test, lease.to_str().unwrap());
    locked.unlock().unwrap();
    let bundle = records.candidate.join(BUNDLE);
    let skill = bundle.join("skills/warm/SKILL.md");
    let cache = test.replay.home.join("cache").join(WARM).join("SKILL.md");
    for (path, why) in [
        (&skill, "staged tree does not match"),
        (
            &bundle.join("agentpack-settings.json"),
            "changed Claude launch companions",
        ),
        (&cache, "expected sha256-tree-v2:"),
    ] {
        let before = fs::read(path).unwrap();
        fs::write(path, "changed").unwrap();
        records.refuse_materialization(&test, &test.project, &records.candidate, why);
        fs::write(path, before).unwrap();
    }
    let inventory = records.candidate.join(".staged.json");
    let old = fs::read(&skill).unwrap();
    fs::write(&skill, "different but inventoried").unwrap();
    fs::remove_file(inventory).unwrap();
    check(
        &test.run(&[
            "pm",
            "stage-inventory",
            "write",
            records.candidate.to_str().unwrap(),
        ]),
        0,
        "",
    );
    records.refuse_materialization(
        &test,
        &test.project,
        &records.candidate,
        "differs from the verified Go generation",
    );
    fs::write(skill, old).unwrap();
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_durable_records() {
    let Some(test) = Frozen::new(FROZEN_INPUT, None) else {
        return;
    };
    let Some(records) = Records::new(&test) else {
        return;
    };
    let mode =
        |value| fs::set_permissions(&records.candidate, fs::Permissions::from_mode(value)).unwrap();
    let check_perm = rustix::process::geteuid().as_raw() != 0;
    if check_perm {
        mode(0o500);
        let out = records.materialization(&test, &test.project, &records.candidate);
        mode(0o700);
        check(&out, 1, "Permission denied");
        assert!(!records.candidate.join(MATERIALIZED).exists());
        records.unchanged(&test);
    }
    check(
        &records.materialization(&test, &test.project, &records.candidate),
        0,
        "",
    );
    records.unchanged(&test);
    let materialized = records.candidate.join(MATERIALIZED);
    let original = fs::read(&materialized).unwrap();
    let value: Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(
        value["digest"].as_str().unwrap().len(),
        "sha256:".len() + 64
    );
    assert_ne!(original, records.original_materialized);
    assert_eq!(serde_json::to_vec(&value).unwrap(), original);
    assert_eq!(value.as_object().unwrap().len(), 1);
    assert_eq!(
        fs::metadata(&materialized).unwrap().permissions().mode() & 0o777,
        0o600
    );
    check(
        &records.materialization(&test, &test.project, &records.candidate),
        1,
        "already exists",
    );
    assert_eq!(fs::read(&materialized).unwrap(), original);
    assert_eq!(listing(&records.candidate).len(), 3);
    fs::write(&materialized, &records.original_materialized).unwrap();
    records.refuse_launch(&test, "current private materialization");
    fs::write(&materialized, &original).unwrap();
    let cached = test.replay.home.join("cache").join(WARM).join("SKILL.md");
    let prior = fs::read(&cached).unwrap();
    fs::write(&cached, "unverified").unwrap();
    records.refuse_launch(&test, "expected sha256-tree-v2:");
    fs::write(&cached, prior).unwrap();
    if check_perm {
        mode(0o500);
        let out = records.launch(&test, &test.replay.binary);
        mode(0o700);
        check(&out, 1, "Permission denied");
        assert!(!records.candidate.join(LAUNCH).exists());
        records.unchanged(&test);
    }
    check(&records.launch(&test, &test.replay.binary), 0, "");
    let file = records.candidate.join(LAUNCH);
    let launch = fs::read(&file).unwrap();
    let value: Value = serde_json::from_slice(&launch).unwrap();
    assert_eq!(value["root"], records.candidate.to_str().unwrap());
    assert_eq!(value["digest"].as_str().unwrap().len(), 64);
    assert_eq!(value.as_object().unwrap().len(), 2);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    check(&records.launch(&test, &test.replay.binary), 0, "");
    check(
        &records.launch(&test, Path::new("/usr/bin/true")),
        1,
        "already exists",
    );
    assert_eq!(fs::read(&file).unwrap(), launch);
    assert_eq!(listing(&records.candidate).len(), 4);
    records.unchanged(&test);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_record_consumers() {
    let Some(test) = Frozen::new(FROZEN_INPUT, None) else {
        return;
    };
    let Some(records) = Records::new(&test) else {
        return;
    };
    check(
        &records.materialization(&test, &test.project, &records.candidate),
        0,
        "",
    );
    check(&records.launch(&test, &test.replay.binary), 0, "");
    let selected = format!(
        "{}\n",
        records.candidate.file_name().unwrap().to_str().unwrap()
    );
    fs::write(&records.pointer, &selected).unwrap();
    let preflight = |stale: bool| {
        let output = test.run(&[
            "--workspace",
            test.project.to_str().unwrap(),
            "preflight",
            "--target",
            "claude",
            "--json",
        ]);
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        let found = data["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["code"].as_str())
            .filter(|code| code.starts_with("STAGING_"))
            .collect::<Vec<_>>();
        let want: &[&str] = if stale {
            &["STAGING_INPUTS_STALE"]
        } else {
            &[]
        };
        assert_eq!(found, want);
        assert_eq!(fs::read_to_string(&records.pointer).unwrap(), selected);
    };
    preflight(true);
    fs::copy(
        records.candidate.join(MATERIALIZED),
        &records.live_materialized,
    )
    .unwrap();
    preflight(false);
    fs::write(&records.pointer, &records.original_pointer).unwrap();
    fs::copy(records.candidate.join(LAUNCH), &records.live_launch).unwrap();
    let output = test
        .command()
        .args(["--debug", "claude", "--workspace"])
        .arg(&test.project)
        .arg("fixture")
        .output()
        .unwrap();
    check(&output, 0, "fast-sync=true");
    let bundle = records.candidate.join(BUNDLE);
    assert!(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .any(|arg| arg == bundle.to_str().unwrap()));
    assert_eq!(
        fs::read(&records.pointer).unwrap(),
        records.original_pointer
    );
    test.unchanged();
    test.replay.check_budget(NAME);
}

fn claude_bundle(keep: &str, digest: &str, settings: Value) {
    let Some(test) = Frozen::new(FROZEN_INPUT, None) else {
        return;
    };
    fs::remove_file(test.project.join("agentpack.toml")).unwrap();
    let Some((active, args)) = test.fresh(keep) else {
        return;
    };
    let pointer = active.parent().unwrap().join("default.current");
    let before = fs::read(&pointer).unwrap();
    let bundle = active.with_file_name("default-g-41").join(BUNDLE);
    private_dir(bundle.parent().unwrap());
    let build = || {
        test.command()
            .env("AGENTPACK_KEEP_ATTRIBUTION", keep)
            .args(["pm", "frozen-sync", "--claude-bundle"])
            .arg(&test.project)
            .arg(&bundle)
            .output()
            .unwrap()
    };
    let output = build();
    check(&output, 0, "");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["bundleDigest"], digest);
    assert_eq!(test.digest(&bundle), digest);
    let settings = serde_json::to_string_pretty(&settings).unwrap();
    assert_eq!(
        fs::read(bundle.join("agentpack-settings.json")).unwrap(),
        settings.as_bytes()
    );
    let plugin = fs::read(bundle.join(".claude-plugin/plugin.json")).unwrap();
    assert_eq!(
        sha(&plugin),
        "sha256:0818c4642defea346713f56dfea4819acaec428e7a543d1347902a30d84da0c2"
    );
    assert_eq!(
        args,
        [
            test.fake.to_str().unwrap(),
            "--settings",
            &settings,
            "--plugin-dir",
            active.join(BUNDLE).to_str().unwrap(),
            "fixture",
        ]
    );
    assert_eq!(fs::read(&pointer).unwrap(), before);
    check(&build(), 1, "output directory already exists");
    assert_eq!(test.digest(&bundle), digest);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_claude_strip() {
    claude_bundle(
        "",
        STRIPPED_BUNDLE_DIGEST,
        json!({
            "attribution": {"commit": "", "pr": ""},
            "enabledMcpjsonServers": [],
            "includeCoAuthoredBy": false,
        }),
    );
}

#[test]
fn recorded_integration_frozen_sync_claude_keep() {
    claude_bundle(
        "YeS",
        "sha256-tree-v2:5d539fcd876e6cb8909f5117d1bad092c5e99f6b69a3e9c9b9a11a56129e0d71",
        json!({"enabledMcpjsonServers": []}),
    );
}

#[test]
fn recorded_integration_staging_orphans() {
    use std::os::unix::fs::symlink;

    const MARKER: &str = ".agentpack-project";
    let replay = Replay::new();
    if pin_home(&replay.home, "pm").is_none() || all_harnesses(&replay.home).is_none() {
        return;
    }
    let short = tempfile::Builder::new()
        .prefix("")
        .rand_bytes(1)
        .tempdir_in("/tmp")
        .unwrap();
    let root = short.path().canonicalize().unwrap();
    let project = root.join("live");
    private_dir(&project);
    let definition: Vec<(String, String)> =
        serde_json::from_slice(&input("staging-orphan-project/definition.json")).unwrap();
    for (name, data) in definition {
        fs::write(project.join(name), data).unwrap();
    }
    let temporary = root.join("tmp");
    let homes = root.join("ap-c");
    let gone = root.join("deleted");
    let create = |parent: &Path, name: &str, marker: Option<&Path>| {
        let path = parent.join(name);
        fs::create_dir_all(path.join("modes")).unwrap();
        if let Some(marker) = marker {
            fs::write(path.join(MARKER), format!("{}\n", marker.display())).unwrap();
        }
        path
    };
    let stale = [
        create(&temporary, "agentpack-0000000000000001", Some(&gone)),
        create(&homes, "0000000000000001", Some(&gone)),
    ];
    let retained = [
        create(&temporary, "agentpack-0000000000000002", Some(&project)),
        create(&temporary, "agentpack-0000000000000003", None),
        create(
            &temporary,
            "agentpack-0000000000000004",
            Some(Path::new("deleted")),
        ),
        create(&temporary, "unrelated", Some(&gone)),
    ];
    let leased = [
        create(&temporary, "agentpack-0000000000000005", Some(&gone)),
        create(&homes, "0000000000000005", Some(&gone)),
    ];
    let leases = leased.each_ref().map(|path| {
        let lock = File::create(path.join("modes/generation.lease")).unwrap();
        lock.lock_shared().unwrap();
        lock
    });
    let hash: String = Sha256::digest(project.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let stage = root.join("projects").join(&hash);
    let codex = homes.join(hash);
    private_dir(&codex);
    let user = root.join("user");
    private_dir(&user);
    let protected = user.join("Documents/deleted");
    let alias = user.join("alias");
    symlink(&protected, &alias).unwrap();
    let private = create(&temporary, "agentpack-0000000000000006", Some(&alias));
    let copied_auth = create(&homes, "0000000000000007", Some(&gone));
    fs::create_dir(copied_auth.join("modes/g-1")).unwrap();
    fs::write(copied_auth.join("modes/g-1/auth.json"), b"fixture only").unwrap();
    let check_sweep = |leases_held| {
        for path in &stale {
            assert!(!path.exists(), "{} survived", path.display());
        }
        for path in &retained {
            assert!(path.is_dir(), "{} was removed", path.display());
        }
        for path in &leased {
            assert_eq!(path.exists(), leases_held, "{}", path.display());
        }
        let marker = format!("{}\n", project.display());
        for path in [&stage, &codex] {
            assert_eq!(fs::read_to_string(path.join(MARKER)).unwrap(), marker);
        }
    };
    let sync = || {
        let output = replay
            .command()
            .env("HOME", &user)
            .env("TMPDIR", &temporary)
            .env("AGENTPACK_TEST_HOME", &root)
            .env("AGENTPACK_STAGING_ROOT", &root)
            .current_dir(&project)
            .arg("sync")
            .output()
            .unwrap();
        check(&output, 0, "");
    };
    sync();
    check_sweep(true);
    drop(leases);
    sync();
    check_sweep(false);
    assert_eq!(private.exists(), cfg!(target_os = "macos"));
    assert!(copied_auth.join("modes/g-1/auth.json").is_file());
    replay.check_budget("TestRustStagingOrphansGoParity");
}
