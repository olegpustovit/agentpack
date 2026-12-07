package network

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/environment"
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
	if err := os.Rename(checkout, checkout+"-retired"); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(checkout, 0700); err != nil {
		t.Fatal(err)
	}
	if _, binding, err := ProjectDefinition(home, checkout, true); err != nil || binding != "" {
		t.Fatalf("reused path accepted old binding: %q %v", binding, err)
	}

}

func BenchmarkProjectDefinition(b *testing.B) {
	for _, scenario := range []string{"bound", "absent-pack", "repo-pack"} {
		b.Run(scenario, func(b *testing.B) {
			home, checkout := b.TempDir(), b.TempDir()
			b.Setenv("AGENTPACK_HOME", home)
			dotGit := filepath.Join(checkout, ".git")
			if err := os.Mkdir(dotGit, 0700); err != nil {
				b.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dotGit, "config"), []byte("[remote \"origin\"]\nurl = git@gh-alias:team/repo.git\n"), 0600); err != nil {
				b.Fatal(err)
			}
			switch scenario {
			case "bound":
				id, err := FolderIdentity(checkout)
				if err != nil {
					b.Fatal(err)
				}
				if err := environment.SaveBinding(environment.Binding{DefinitionRoot: home, WorkspaceRoot: checkout, FolderID: id}); err != nil {
					b.Fatal(err)
				}
			case "repo-pack":
				if err := os.WriteFile(paths.ManifestPath(checkout), []byte("name='repo'\n"), 0600); err != nil {
					b.Fatal(err)
				}
			}
			for b.Loop() {
				if _, _, err := ProjectDefinition(home, checkout, true); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}
