package cli

import (
	"bytes"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
)

func TestFirstGitInstallCreatesFoldedPackAndNewCheckoutBinds(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git unavailable")
	}
	// Paths come back resolved; macOS temp directories sit under the /var symlink.
	tempDir := func() string {
		dir, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		return dir
	}
	home := tempDir()
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
	checkout := tempDir()
	const origin = "https://github.com/acme/demo.git"
	git := func(directory string, args ...string) {
		t.Helper()
		command := exec.Command("git", args...)
		command.Dir = directory
		if data, err := command.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %s: %v", args, data, err)
		}
	}
	for _, directory := range []string{checkout} {
		git(directory, "init", "-q")
	}
	source := filepath.Join(checkout, "tools", "example")
	if err := os.MkdirAll(source, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(source, "SKILL.md"), []byte("---\nname: example\ndescription: Example skill\n---\n"), 0600); err != nil {
		t.Fatal(err)
	}
	var output bytes.Buffer
	runner := NewRunner()
	runner.Stdout, runner.Stderr = &output, &output
	t.Chdir(checkout)
	if code, err := runner.Execute(t.Context(), []string{"add", "./tools/example"}); err != nil || code != 0 {
		t.Fatalf("add code=%d error=%v output=%s", code, err, &output)
	}
	for _, file := range []string{paths.ManifestPath(checkout), paths.LockPath(checkout)} {
		if _, err := os.Stat(file); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("checkout file %s: %v", file, err)
		}
	}
	git(checkout, "remote", "add", "origin", origin)
	if code, err := runner.Execute(t.Context(), []string{"pack"}); err != nil || code != 0 {
		t.Fatalf("pack code=%d error=%v output=%s", code, err, &output)
	}
	key := "github.com/acme/demo"
	root := paths.FoldedPackRoot(home, key)
	store, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	row, err := store.StateStore().ProjectPack(t.Context(), key)
	if err != nil || row.Location != "agentpack" || row.AgentpackID != registry.KeyedProjectID(key) {
		t.Fatalf("row=%+v, %v", row, err)
	}
	if _, revisions, err := store.Get(row.AgentpackID); err != nil || len(revisions) != 1 {
		t.Fatalf("capture=%+v, %v", revisions, err)
	}
	fresh := tempDir()
	git(fresh, "init", "-q")
	git(fresh, "remote", "add", "origin", origin)
	child := filepath.Join(fresh, "child")
	if err := os.MkdirAll(child, 0700); err != nil {
		t.Fatal(err)
	}
	invocation := Invocation{Global: Global{WorkspaceRoot: child}}
	got, err := resolveInvocationContext(invocation, true)
	if err != nil || got.DefinitionRoot != root || got.WorkspaceRoot != child {
		t.Fatalf("context=%+v, %v", got, err)
	}
	if binding, found, err := environment.LoadBinding(fresh); err != nil || !found || binding.DefinitionRoot != root {
		t.Fatalf("binding=%+v, %v", binding, err)
	}
	if err := os.WriteFile(paths.ManifestPath(fresh), []byte("name='repo'\n"), 0600); err != nil {
		t.Fatal(err)
	}
	got, err = resolveInvocationContext(invocation, true)
	if err != nil || got.DefinitionRoot != fresh {
		t.Fatalf("repo precedence=%+v, %v", got, err)
	}
	invocation.Global.DefinitionRoot = root
	got, err = resolveInvocationContext(invocation, true)
	if err != nil || got.DefinitionRoot != root {
		t.Fatalf("explicit precedence=%+v, %v", got, err)
	}
}
