use crate::{fs, Replay};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) fn git_env(command: &mut Command, path: &Path) {
    command
        .env("PATH", path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_AUTHOR_DATE", "2025-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2025-01-01T00:00:00Z");
}

pub(super) fn git_bin(replay: &Replay) -> PathBuf {
    let bin = replay.root().join("git-bin");
    fs::create_dir(&bin).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let git = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|path| path.is_absolute() && path.is_file())
        .expect("Git is required for the local checkout fixture");
    std::os::unix::fs::symlink(git, bin.join("git")).unwrap();
    bin
}

pub(super) fn git(replay: &Replay, bin: &Path, dir: &Path, args: &[&str]) -> String {
    let mut isolated = replay.command();
    git_env(&mut isolated, bin);
    let mut git = Command::new(bin.join("git"));
    git.env_clear().envs(
        isolated
            .get_envs()
            .filter_map(|(name, value)| value.map(|v| (name, v))),
    );
    let output = git.current_dir(dir).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
