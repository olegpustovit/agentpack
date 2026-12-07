package network

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestProjectDefinitionAutoBindsWithoutStateDB(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	parent := t.TempDir()
	checkout := filepath.Join(parent, "repo")
	gitDir := filepath.Join(checkout, ".git")
	root := paths.FoldedPackRoot(home, "github.com/team/repo")
	for _, dir := range []string{gitDir, root} {
		if err := os.MkdirAll(dir, 0700); err != nil {
			t.Fatal(err)
		}
	}
	for path, body := range map[string]string{
		paths.ManifestPath(parent):      "name='parent'\n",
		paths.ManifestPath(root):        "name='folded'\n",
		filepath.Join(gitDir, "config"): "[remote \"origin\"]\nurl = https://github.com/team/repo.git\n",
	} {
		if err := os.WriteFile(path, []byte(body), 0600); err != nil {
			t.Fatal(err)
		}
	}
	for range 2 {
		definition, binding, err := ProjectDefinition(home, checkout, true)
		if err != nil || definition != "" || binding != root {
			t.Fatalf("definition=%q binding=%q error=%v", definition, binding, err)
		}
	}
	if _, err := os.Stat(filepath.Join(home, "state.db")); !os.IsNotExist(err) {
		t.Fatalf("launcher created or tried to read state.db: %v", err)
	}
}
