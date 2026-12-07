package network

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
)

func TestProjectKey(t *testing.T) {
	git, err := exec.LookPath("git")
	if err != nil {
		t.Skip("git is not installed")
	}
	repo := t.TempDir()
	run := func(args ...string) {
		t.Helper()
		if out, err := exec.Command(git, append([]string{"-C", repo}, args...)...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	run("init", "-q")
	run("-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "initial", "--allow-empty")
	linked := filepath.Join(t.TempDir(), "linked")
	run("worktree", "add", "--detach", linked)
	common, err := filepath.EvalSymlinks(filepath.Join(repo, ".git"))
	if err != nil {
		t.Fatal(err)
	}
	for _, dir := range []string{repo, linked} {
		if got := ProjectKey(t.Context(), git, "node", dir); got != "local:node:"+common {
			t.Errorf("local key for %s = %q", dir, got)
		}
	}

	bin := t.TempDir()
	t.Setenv("PATH", bin)
	remotes := []string{
		"https://user:secret@github.com/Org/Repo.git",
		"ssh://git@github.com/Org/Repo.git",
		"git@github.com:Org/Repo.git",
		"ssh://git@ssh.github.com:443/Org/Repo.git",
	}
	if runtime.GOOS != "windows" {
		ssh := `#!/bin/sh
case "$3" in
  gh|my-gh) printf 'hostname github.com\n';;
  *) printf 'hostname %s\n' "$3";;
esac
`
		if err := os.WriteFile(filepath.Join(bin, "ssh"), []byte(ssh), 0700); err != nil {
			t.Fatal(err)
		}
		remotes = append(remotes, "gh:Org/Repo.git", "git@my-gh:Org/Repo.git", "ssh://my-gh/Org/Repo.git")
	}
	for _, remote := range remotes {
		t.Run(remote, func(t *testing.T) {
			run("config", "remote.origin.url", remote)
			if got := ProjectKey(t.Context(), git, "node", linked); got != "github.com/org/repo" {
				t.Errorf("key = %q", got)
			}
		})
	}
	run("config", "remote.origin.url", filepath.ToSlash(repo))
	if got := ProjectKey(t.Context(), git, "node", repo); got != "local:node:"+common {
		t.Errorf("local origin key = %q", got)
	}

	plain, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if got := ProjectKey(t.Context(), git, "node", plain); got != "" {
		t.Errorf("plain folder key = %q", got)
	}
	if err := os.WriteFile(filepath.Join(plain, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	if got := ProjectKey(t.Context(), "", "node", plain); got != "dir:node:"+plain {
		t.Errorf("pack folder key = %q", got)
	}
}
