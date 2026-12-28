use super::*;

const MANIFEST: &[u8] = b"name = 'fixture'\nversion = '0.0.1'\n";
const LOCK: &[u8] = b"lockfile_version = 2\n";

fn git(path: &Path, args: &[&str]) -> String {
    checkout::git(path, args).unwrap_or_else(|| panic!("git {args:?}"))
}

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout::canonical(temp.path()).unwrap();
    let home = root.join("home");
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    (temp, home, repo)
}

#[test]
fn first_install_eject_and_fold_keep_other_index_entries() {
    let (_temp, home, repo) = fixture();
    let install = InitialInstall::begin(&home, &repo).unwrap().unwrap();
    let mirror = install.root().to_owned();
    fs::write(mirror.join(NAMES[0]), MANIFEST).unwrap();
    fs::write(mirror.join(NAMES[1]), LOCK).unwrap();
    install.publish().unwrap();
    assert_eq!(discover_folded(&home, &repo).unwrap(), Some(mirror.clone()));
    assert!(!home.join("state.db").exists());

    print_status(&home, &repo, "eject", true).unwrap();
    assert_eq!(
        git(&repo, &["show", ":agentpack.toml"]).as_bytes(),
        MANIFEST
    );
    assert_eq!(git(&repo, &["show", ":pack.lock"]).as_bytes(), LOCK);
    git(
        &repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "-qm",
            "initial",
        ],
    );
    fs::write(repo.join("other"), "separately staged").unwrap();
    git(&repo, &["add", "--", "other"]);
    print_status(&home, &repo, "fold", true).unwrap();
    assert!(!repo.join(NAMES[0]).exists());
    assert!(!repo.join(NAMES[1]).exists());
    assert_eq!(git(&repo, &["show", ":other"]), "separately staged");
    assert_eq!(
        complete_snapshot(&mirror).unwrap(),
        [MANIFEST.to_vec(), LOCK.to_vec()]
    );
    assert!(!checkout::journal_path(&home, &repo).exists());
    print_status(&home, &repo, "eject", true).unwrap();
    assert_eq!(
        git(&repo, &["show", ":agentpack.toml"]).as_bytes(),
        MANIFEST
    );
    assert_eq!(git(&repo, &["show", ":other"]), "separately staged");
}

#[test]
fn eject_existing_mirror_and_refuse_to_stage_inline_mcp_credentials() {
    let (_temp, home, repo) = fixture();
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/Test/Fixture.git",
        ],
    );
    let mirror = checkout::folded_root(&home, "github.com/test/fixture");
    private_dir(&mirror).unwrap();
    write_mirror(
        &mirror,
        b"[mcp.test.env]\nTOKEN = 'local-value'\n",
        LOCK,
        "old-revision",
    )
    .unwrap();
    assert!(print_status(&home, &repo, "eject", true)
        .unwrap_err()
        .contains("Move local values"));
    assert!(!repo.join(NAMES[0]).exists());
    assert!(git(&repo, &["ls-files"]).is_empty());

    write_mirror(&mirror, MANIFEST, LOCK, "old-revision").unwrap();
    assert_eq!(discover_folded(&home, &repo).unwrap(), Some(mirror));
    print_status(&home, &repo, "eject", true).unwrap();
    assert_eq!(git(&repo, &["show", ":pack.lock"]).as_bytes(), LOCK);
}

#[test]
fn interrupted_eject_resumes_from_partially_written_files() {
    use journal::{Eject, Journal, LocalMove};

    let (_temp, home, repo) = fixture();
    let (_, root) = folded_location(&home, &repo).unwrap();
    private_dir(&root).unwrap();
    write_mirror(&root, MANIFEST, LOCK, LOCAL_STAMP).unwrap();
    let path = checkout::journal_path(&home, &repo);
    let mut pending = Journal::from_snapshot(&repo, Snapshot::read(&repo).unwrap()).unwrap();
    let folder_id = checkout::folder_identity(&repo).unwrap();
    pending.local_move = Some(LocalMove {
        root,
        folder_id: folder_id.clone(),
        previous_mirror: [Some(sha256(MANIFEST)), Some(sha256(LOCK))],
    });
    pending.pack_eject = Some(Eject {
        directory: repo.clone(),
        folder_id,
        token: String::new(),
        index: moves::index_snapshot(&repo).unwrap(),
    });
    pending.eject_manifest = MANIFEST.to_vec();
    pending.eject_lock = LOCK.to_vec();
    private_dir(path.parent().unwrap()).unwrap();
    pending.write(&path).unwrap();
    fs::write(repo.join(NAMES[0]), MANIFEST).unwrap();

    assert!(recover(&home, &repo).unwrap());
    assert_eq!(
        git(&repo, &["show", ":agentpack.toml"]).as_bytes(),
        MANIFEST
    );
    assert_eq!(git(&repo, &["show", ":pack.lock"]).as_bytes(), LOCK);
    assert!(!recover(&home, &repo).unwrap());
}

#[test]
fn reviewed_edit_checks_the_original_checkout_before_first_install() {
    let (_temp, home, repo) = fixture();
    let preview = Snapshot::read(&repo).unwrap().digest(&repo, "install:fixture");
    let review = Some(("fixture", preview.as_str()));
    let install = InitialInstall::begin(&home, &repo).unwrap().unwrap();
    let root = install.root();
    journal::Journal::begin_edit(root, Some(&repo), review).unwrap();
    fs::write(repo.join("agentpack.toml"), MANIFEST).unwrap();
    assert!(matches!(
        journal::Journal::begin_edit(root, Some(&repo), review),
        Err(journal::CHANGED)
    ));
    assert!(!root.join("agentpack.toml").exists());
}
