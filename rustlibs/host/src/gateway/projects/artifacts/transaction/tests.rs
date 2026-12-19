use super::*;
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
};

const OPERATION: &str = "00000000000000000000000000000014";
const SKILL: &str = ".agents/skills/build/SKILL.md";
const CHILD: &str = "AGENTPACK_TEST_ARTIFACT_CHILD";

#[test]
fn interrupted_artifact_move_recovers_index_and_publication() {
    let home = crate::libraries::agentpack_home().unwrap();
    let staging = PathBuf::from(std::env::var_os("AGENTPACK_STAGING_ROOT").unwrap());
    assert_eq!(
        std::env::var_os("AGENTPACK_TEST_HOME").unwrap(),
        home.as_os_str()
    );
    if let Some(directory) = std::env::var_os(CHILD) {
        let directory = PathBuf::from(directory);
        let record = read_receipt(&home, &directory, OPERATION).unwrap().unwrap();
        let worktree =
            worktree::Files::for_operation(&directory, OPERATION, &record.worktree, false).unwrap();
        worktree.change(false).unwrap();
        git::change_index(&directory, &record.paths(), &record.index_before, "").unwrap();
        // The intermediate checkpoint also simulates a crash between pointer writes.
        for file in record.publication.iter().take(3) {
            pack::journal::publish(&file.path, &file.after, file.mode).unwrap();
        }
        checkpoint("index");
        for file in record.publication.iter().skip(3) {
            pack::journal::publish(&file.path, &file.after, file.mode).unwrap();
        }
        checkpoint("published");
        panic!("expected a crash checkpoint");
    }
    pack::private_dir(&home).unwrap();
    let test = tempfile::tempdir_in(&home).unwrap();
    for (point, committed) in [("index", false), ("published", true)] {
        let root = test.path().join(point);
        fs::create_dir_all(root.join(SKILL).parent().unwrap()).unwrap();
        let root = root.canonicalize().unwrap();
        let data = b"# Build\n";
        fs::write(root.join(SKILL), data).unwrap();
        fs::write(root.join("unrelated"), "previous").unwrap();
        let git = |args: &[&str]| checkout::git(&root, args).unwrap();
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "Track skill",
        ]);
        fs::write(root.join("unrelated"), "staged").unwrap();
        git(&["add", "unrelated"]);
        let unrelated = git(&["ls-files", "--stage", "--", "unrelated"]);
        assert_eq!(git::head(&root).unwrap(), git(&["rev-parse", "--verify", "HEAD"]));
        assert_eq!(
            git::selected_index(&root, &[SKILL.into()]).unwrap(),
            git(&["ls-files", "--stage", "-z", "--", SKILL]),
        );
        let state = checkout::state_dir(&home, &root);
        let modes = staging
            .join("projects")
            .join(state.file_name().unwrap())
            .join("modes");
        let codex = state.join("codex-generations");
        fs::create_dir_all(&modes).unwrap();
        fs::create_dir_all(&codex).unwrap();
        let mut publication = Vec::new();
        for path in [
            root.join("agentpack.toml"),
            root.join("pack.lock"),
            codex.join("default.stage"),
            codex.join("default.current"),
            modes.join("default.current"),
        ] {
            pack::journal::publish(&path, b"old", 0o600).unwrap();
            publication.push(PublicationFile {
                path,
                before: Some(b"old".to_vec()),
                after: b"next".to_vec(),
                mode: 0o600,
            });
        }
        for path in [
            state.join("staging-default.lock"),
            codex.join("default.current.lock"),
            modes.join("default.current.lock"),
        ] {
            pack::journal::publish(&path, b"", 0o600).unwrap();
        }
        let mut record = Record {
            version: 1,
            directory: Destination {
                checkout: root.clone(),
                root: root.clone(),
                identity: folder_key(&root).unwrap(),
                folded: false,
                parent: String::new(),
                row: Value::Null,
            },
            operation: OPERATION.into(),
            request: "request".into(),
            review: "review".into(),
            head: git(&["rev-parse", "HEAD"]).trim().into(),
            phase: "prepared".into(),
            returning: false,
            receipt: OPERATION.into(),
            package: Value::Null,
            items: Vec::new(),
            files: vec![File {
                path: SKILL.into(),
                source: "skills/build/SKILL.md".into(),
                mode: pack::journal::mode(&root.join(SKILL), true).unwrap(),
            }],
            modes: vec!["default".into()],
            index_before: git::clean_index(&root, &[SKILL.into()]).unwrap(),
            index_after: String::new(),
            before: Default::default(),
            after: Default::default(),
            closing_receipt: String::new(),
            publication,
            worktree: Vec::new(),
        };
        record.worktree.push(worktree::Edit {
            path: SKILL.into(),
            mode: record.files[0].mode,
            bytes: data.to_vec(),
        });
        let files =
            worktree::Files::for_operation(&root, OPERATION, &record.worktree, false).unwrap();
        files.prepare().unwrap();
        files.flush_backup().unwrap();
        record.write(&home).unwrap();
        record.guard(&home, true).unwrap();
        let test_name = "gateway::projects::artifacts::transaction::tests::interrupted_artifact_move_recovers_index_and_publication";
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--nocapture"])
            .env(CHILD, &root)
            .env("AGENTPACK_TEST_ARTIFACT_KILL", point)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        assert!(
            BufReader::new(child.stdout.take().unwrap())
                .lines()
                .any(|line| line.unwrap() == format!("artifact move checkpoint {point}"))
        );
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        let mut read = read_receipt(&home, &root, OPERATION).unwrap().unwrap();
        recover_prepared(&home, &root, &mut read).unwrap();
        assert_eq!(
            read.phase,
            if committed { "publish" } else { "rolled_back" }
        );
        assert_eq!(
            git::selected_index(&root, &read.paths()).unwrap(),
            if committed { "" } else { &read.index_before }
        );
        assert_eq!(git(&["ls-files", "--stage", "--", "unrelated"]), unrelated);
        files.check(!committed).unwrap();
        for file in &read.publication {
            assert_eq!(
                fs::read(&file.path).unwrap(),
                if committed {
                    b"next".as_slice()
                } else {
                    b"old"
                }
            );
        }
        read.guard(&home, false).unwrap();
        files.discard().unwrap();
    }
}
