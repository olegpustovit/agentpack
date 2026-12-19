use super::super::{fs, recording, Deserialize, Replay};
use super::integration_staging::unpack;
use super::pin::{pin_home, pin_home_file};
use serde_json::Value;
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
const CANONICAL: &str = "canonical_unpublished_generation/canonical.json";
const RECORDS: &str = "durable_Claude_materialization_and_launch_records/record-shape.json";

#[derive(Deserialize)]
struct Projection {
    skills_digest: String,
    stage_digest: String,
    staged_skills: usize,
    local_restores: usize,
    disabled: String,
    restore: String,
    warm: String,
    disabled_hash: String,
    restore_hash: String,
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
    want: Projection,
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
        unpack(&root, &recording(NAME, inputs));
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
        let want = recording(NAME, "projection.json").pop().unwrap();
        Some(Self {
            replay,
            root,
            project,
            publish: output.join("published"),
            original,
            stages,
            state,
            fake,
            want,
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
            &self.root.join("sources").join(&self.want.restore),
            &self.replay.home.join("cache").join(&self.want.restore),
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
    let Some(test) = Frozen::new("files.json", None) else {
        return;
    };
    let output = test.frozen();
    check(&output, 0, "");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["lockDigest"], sha(test.original.as_bytes()));
    assert_eq!(result["stageDigest"], test.want.stage_digest);
    assert_eq!(result["stagedSkills"], test.want.staged_skills);
    assert_eq!(result["localRestores"], test.want.local_restores);
    assert_eq!(test.digest(&test.publish), test.want.stage_digest);
    assert_eq!(
        test.digest(&test.publish.join("skills")),
        test.want.skills_digest
    );
    let reference = test.root.join("reference");
    unpack(&reference, &recording(NAME, "skills.json"));
    for name in ["warm", "restore"] {
        for file in ["SKILL.md", "bin/run"] {
            let path = PathBuf::from("skills").join(name).join(file);
            let left = test.publish.join(&path);
            let right = reference.join(&path);
            assert_eq!(fs::read(&left).unwrap(), fs::read(&right).unwrap());
            if file == "bin/run" {
                let a = fs::metadata(left).unwrap().permissions().mode() & 0o777;
                let b = fs::metadata(right).unwrap().permissions().mode() & 0o777;
                assert_eq!(a, b);
                assert_ne!(a & 0o111, 0);
            }
        }
    }
    assert!(!test
        .replay
        .home
        .join("cache")
        .join(&test.want.restore)
        .exists());
    test.unchanged();
    check(&test.frozen(), 1, "already exists");
    assert_eq!(test.digest(&test.publish), test.want.stage_digest);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_refusals() {
    let Some(test) = Frozen::new("files.json", None) else {
        return;
    };
    let file = test
        .replay
        .home
        .join("cache")
        .join(&test.want.disabled)
        .join("SKILL.md");
    let before = fs::read(&file).unwrap();
    fs::write(&file, "tampered").unwrap();
    let result = test.frozen();
    check(&result, 1, &test.want.disabled_hash);
    check(&result, 1, "got sha256-tree-v2:");
    test.no_output();
    test.unchanged();
    fs::write(&file, before).unwrap();
    let source = test
        .root
        .join("sources")
        .join(&test.want.restore)
        .join("bin/run");
    let script = fs::read(&source).unwrap();
    fs::write(&source, "#!/bin/sh\nexit 1\n").unwrap();
    let result = test.frozen();
    check(&result, 1, &test.want.restore_hash);
    check(&result, 1, "got sha256-tree-v2:");
    test.no_output();
    test.unchanged();
    fs::write(&source, script).unwrap();
    fs::write(
        test.lock(),
        test.original.replacen(&test.want.disabled_hash, "", 1),
    )
    .unwrap();
    check(&test.frozen(), 1, "invalid content_hash");
    test.no_output();
    let quoted = test.original.replacen("lockfile_version", "'lockfile_version'", 1);
    fs::write(test.lock(), &quoted).unwrap();
    check(&test.frozen(), 0, "");
    assert_eq!(test.digest(&test.publish), test.want.stage_digest);
    assert_eq!(fs::read_to_string(test.lock()).unwrap(), quoted);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_pin_before_cache() {
    let Some(test) = Frozen::new("pin_check_precedes_cache_access/files.json", None) else {
        return;
    };
    let disabled = test
        .replay
        .home
        .join("cache")
        .join(&test.want.disabled)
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
    let test = Frozen::new("files.json", Some(Path::new(&path))).unwrap();
    let output = test.frozen();
    if code == 0 {
        check(&output, 0, "");
        // The candidate PM qualifies the old release's projected tree digest.
        pin_home(&test.replay.home, "pm").unwrap();
        assert_eq!(test.digest(&test.publish), test.want.stage_digest);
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
    let Some(test) = Frozen::new("files.json", None) else {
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
    let expected = &recording::<Value>(NAME, CANONICAL)[0];
    assert_eq!(actual["stageDigest"], expected["stage_digest"]);
    assert_eq!(actual["bundleDigest"], expected["bundle_digest"]);
    assert_eq!(actual["lockDigest"], sha(test.original.as_bytes()));
    assert!(actual["checkedGeneration"]
        .as_str()
        .unwrap()
        .starts_with("default-g-"));
    let skill = test
        .replay
        .home
        .join("cache")
        .join(&test.want.warm)
        .join("SKILL.md");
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
    let Some(test) = Frozen::new("files.json", None) else {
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
    let cache = test
        .replay
        .home
        .join("cache")
        .join(&test.want.warm)
        .join("SKILL.md");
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
    let Some(test) = Frozen::new("files.json", None) else {
        return;
    };
    let Some(records) = Records::new(&test) else {
        return;
    };
    let expected = &recording::<Value>(NAME, RECORDS)[0];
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
    let keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        serde_json::to_value(keys).unwrap(),
        expected["materialization_keys"]
    );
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
    let cached = test
        .replay
        .home
        .join("cache")
        .join(&test.want.warm)
        .join("SKILL.md");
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
    let mut value: Value = serde_json::from_slice(&launch).unwrap();
    assert_eq!(value["root"], records.candidate.to_str().unwrap());
    assert_eq!(value["digest"].as_str().unwrap().len(), 64);
    value["root"] = "$GENERATION".into();
    value["digest"] = "$DIGEST".into();
    assert_eq!(value, expected["launch"]);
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
    let Some(test) = Frozen::new("files.json", None) else {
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

fn claude_bundle(case: &str) {
    let Some(test) = Frozen::new("files.json", None) else {
        return;
    };
    fs::remove_file(test.project.join("agentpack.toml")).unwrap();
    let fixture = format!("Claude_bundle_producer_and_launch_reader/{case}");
    let want = &recording::<Value>(NAME, &format!("{fixture}/bundle.json"))[0];
    let keep = want["keep"].as_str().unwrap();
    let Some((active, mut args)) = test.fresh(keep) else {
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
    assert_eq!(report["bundleDigest"], want["digest"]);
    assert_eq!(test.digest(&bundle), want["digest"]);
    let reference = test.root.join("reference");
    unpack(
        &reference,
        &recording(NAME, &format!("{fixture}/files.json")),
    );
    for path in ["agentpack-settings.json", ".claude-plugin/plugin.json"] {
        assert_eq!(
            fs::read(bundle.join(path)).unwrap(),
            fs::read(reference.join("bundle").join(path)).unwrap()
        );
    }
    args[0] = "/usr/bin/true".into();
    for arg in &mut args {
        if *arg == active.join(BUNDLE).to_str().unwrap() {
            *arg = "$BUNDLE".into();
        }
    }
    assert_eq!(serde_json::to_value(args).unwrap(), want["argv"]);
    assert_eq!(fs::read(&pointer).unwrap(), before);
    check(&build(), 1, "output directory already exists");
    assert_eq!(test.digest(&bundle), want["digest"]);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_frozen_sync_claude_strip() {
    claude_bundle("strip_attribution");
}

#[test]
fn recorded_integration_frozen_sync_claude_keep() {
    claude_bundle("keep_attribution");
}

#[test]
fn recorded_integration_staging_orphans() {
    use std::{collections::BTreeMap, os::unix::fs::symlink};

    const RECORDING: &str = "TestRustStagingOrphansGoParity";
    const MARKER: &str = ".agentpack-project";
    let replay = Replay::new();
    for library in [
        "pm", "harness_claude", "harness_codex", "harness_cursor", "harness_opencode",
        "harness_agy", "harness_grok", "harness_omp",
    ] {
        if pin_home(&replay.home, library).is_none() {
            return;
        }
    }
    let short = tempfile::Builder::new()
        .prefix("")
        .rand_bytes(1)
        .tempdir_in("/tmp")
        .unwrap();
    let root = short.path().canonicalize().unwrap();
    let project = root.join("live");
    private_dir(&project);
    for (name, data) in recording::<(String, String)>(RECORDING, "definition.json") {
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
    let samples = [
        (
            "missing_stage",
            create(&temporary, "agentpack-0000000000000001", Some(&gone)),
        ),
        (
            "missing_codex",
            create(&homes, "0000000000000001", Some(&gone)),
        ),
        (
            "live",
            create(&temporary, "agentpack-0000000000000002", Some(&project)),
        ),
        (
            "unmarked",
            create(&temporary, "agentpack-0000000000000003", None),
        ),
        (
            "relative",
            create(
                &temporary,
                "agentpack-0000000000000004",
                Some(Path::new("deleted")),
            ),
        ),
        ("unrelated", create(&temporary, "unrelated", Some(&gone))),
        (
            "leased_stage",
            create(&temporary, "agentpack-0000000000000005", Some(&gone)),
        ),
        (
            "leased_codex",
            create(&homes, "0000000000000005", Some(&gone)),
        ),
    ];
    let leases: Vec<_> = samples
        .iter()
        .filter(|(name, _)| name.starts_with("leased_"))
        .map(|(_, path)| {
            let lock = File::create(path.join("modes/generation.lease")).unwrap();
            lock.lock_shared().unwrap();
            lock
        })
        .collect();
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
    let observe = || {
        let mut result: BTreeMap<_, _> = samples
            .iter()
            .map(|(name, path)| (name.to_string(), path.exists()))
            .collect();
        let marker = format!("{}\n", project.display());
        for (name, path) in [("stage_marked", &stage), ("codex_marked", &codex)] {
            result.insert(
                name.to_string(),
                fs::read_to_string(path.join(MARKER)).is_ok_and(|data| data == marker),
            );
        }
        result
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
    let first = observe();
    drop(leases);
    sync();
    assert_eq!(
        vec![first, observe()],
        recording::<BTreeMap<String, bool>>(RECORDING, "sweep.json")
    );
    assert_eq!(private.exists(), cfg!(target_os = "macos"));
    assert!(copied_auth.join("modes/g-1/auth.json").is_file());
    replay.check_budget(RECORDING);
}
