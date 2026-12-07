package network

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"

	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func TestRememberCheckoutClearsExplicitForgetAfterNewLaunch(t *testing.T) {
	git, err := exec.LookPath("git")
	if err != nil {
		t.Skip("git is not installed")
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command(git, "-C", root, "init", "-q").CombinedOutput(); err != nil {
		t.Fatalf("init: %v: %s", err, out)
	}
	directory := filepath.Join(root, "subfolder")
	if err := os.Mkdir(directory, 0700); err != nil {
		t.Fatal(err)
	}
	ctx := t.Context()
	store := statetest.Open(t, t.TempDir())
	launch := session.SessionInfo{ID: "old-launch", Directory: directory}
	if err := session.UpsertSession(ctx, store.DB, launch); err != nil {
		t.Fatal(err)
	}
	if err := ForgetCheckout(ctx, store, root, []string{directory}); err != nil {
		t.Fatal(err)
	}
	if err := rememberCheckout(ctx, store, git, launch); err != nil {
		t.Fatal(err)
	}
	if forgotten, err := ForgottenCheckouts(ctx, store.Reader); err != nil || !forgotten[root] {
		t.Fatalf("a launch hidden by Forget must leave the marker intact: %v, %v", forgotten, err)
	}
	launch.ID = "new-launch"
	if err := session.UpsertSession(ctx, store.DB, launch); err != nil {
		t.Fatal(err)
	}
	if err := rememberCheckout(ctx, store, git, launch); err != nil {
		t.Fatal(err)
	}
	if forgotten, err := ForgottenCheckouts(ctx, store.Reader); err != nil || len(forgotten) != 0 {
		t.Fatalf("a new launch under the checkout must clear the marker: %v, %v", forgotten, err)
	}
}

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
