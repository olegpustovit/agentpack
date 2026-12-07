package gateway

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestProjectPackMoveAndRecover(t *testing.T) {
	checkout := gitRepo(t)
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	library, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	defer library.Close()
	g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: LibraryOptions{Store: library}}}
	write(t, paths.ManifestPath(checkout), "name='example'\n[dependencies]\n")
	write(t, paths.LockPath(checkout), "lockfile_version=2\n")
	git(t, checkout, "add", "agentpack.toml", "pack.lock")
	git(t, checkout, "commit", "-m", "pack")
	other := filepath.Join(t.TempDir(), "other")
	git(t, checkout, "worktree", "add", "-b", "other", other)
	key, _, _, err := packIdentity(t.Context(), g.store, checkout)
	if err != nil || key == "" {
		t.Fatalf("key=%s, %v", key, err)
	}
	row := state.ProjectPack{Key: key, AgentpackID: registry.KeyedProjectID(key), Name: "example"}
	if err := library.BeginPackFold(registry.PackFold{Key: key, Directory: checkout}, registry.Revision{}); err != nil {
		t.Fatal(err)
	}
	revision, err := capturePack(t.Context(), library, row, checkout, checkout, "")
	if err != nil {
		t.Fatal(err)
	}
	g.recoverPackFolds(t.Context())
	pack, err := packState(t.Context(), library, home, key, checkout)
	if err != nil || pack.State != "folded" || pack.Heads[0] != revision.ID {
		t.Fatalf("recovered pack=%+v, %v", pack, err)
	}
	if diff := git(t, checkout, "diff", "--cached", "--name-status"); diff != "D	agentpack.toml\nD	pack.lock" {
		t.Fatalf("staged %s", diff)
	}
	if binding, found, err := environment.LoadBinding(other); err != nil || !found || binding.DefinitionRoot != pack.DefinitionRoot {
		t.Fatalf("binding=%+v, %v", binding, err)
	}
	input := PackAction{Key: key, Directory: checkout, Action: "eject", PreviewDigest: pack.PreviewDigest}
	write(t, paths.ManifestPath(checkout), "name='different'\n")
	if _, err := g.movePack(t.Context(), input); !errors.Is(err, registry.ErrPreviewChanged) {
		t.Fatalf("stale eject preview: %v", err)
	}
	input.PreviewDigest = ""
	if _, err := g.movePack(t.Context(), input); err == nil || !strings.Contains(err.Error(), "different pack files") {
		t.Fatalf("eject overwrite: %v", err)
	}
	if err := os.Remove(paths.ManifestPath(checkout)); err != nil {
		t.Fatal(err)
	}
	ejected, err := g.movePack(t.Context(), input)
	if err != nil || ejected.State != "ejected" {
		t.Fatalf("eject=%+v, %v", ejected, err)
	}
	if diff := git(t, checkout, "diff", "--cached", "--name-only"); diff == "" {
		t.Fatal("eject did not stage both files")
	}
	if diff := git(t, checkout, "diff", "--name-only"); diff != "" {
		t.Fatalf("unstaged files: %s", diff)
	}
	if err := os.Remove(paths.ManifestPath(other)); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(paths.LockPath(other)); err != nil {
		t.Fatal(err)
	}
	if missing, err := packState(t.Context(), library, home, key, other); err != nil || missing.State != "missing_here" || missing.DefinitionRoot != pack.DefinitionRoot {
		t.Fatalf("missing=%+v, %v", missing, err)
	}
	plain := t.TempDir()
	if _, err := g.movePack(t.Context(), PackAction{Directory: plain, Action: "fold"}); err == nil || err.Error() != "Needs a Git repository" {
		t.Fatalf("non-Git fold: %v", err)
	}
}

func TestFoldedProjectPacksMergeAcrossNodes(t *testing.T) {
	a, aServer := registryGateway(t, "a", "b")
	b, bServer := registryGateway(t, "b", "a")
	key := "github.com/acme/demo"
	id := registry.KeyedProjectID(key)
	row := state.ProjectPack{Key: key, AgentpackID: id, Location: "agentpack", Name: "demo"}
	for i, g := range []*Gateway{a, b} {
		// Independent folds change different manifest fields and share the same project ID.
		manifest := []string{"name='demo'\nversion='1.0.0'\n", "name='demo'\n[modes.review]\nbase='none'\n"}[i]
		_, revision, err := g.options.Library.Store.Capture(registry.CaptureInput{ID: id, Name: "demo", Project: key, Manifest: []byte(manifest), Lock: []byte("lockfile_version=2\n")})
		if err != nil {
			t.Fatal(err)
		}
		if err := g.store.PutProjectPack(t.Context(), row); err != nil {
			t.Fatal(err)
		}
		if err := writePackRevision(g.options.Library.Store, paths.FoldedPackRoot(g.options.Home, key), revision); err != nil {
			t.Fatal(err)
		}
	}
	write(t, paths.ManifestPath(paths.FoldedPackRoot(b.options.Home, key)), "name='demo'\n[modes.review]\nbase='all'\n")
	if err := b.options.Library.Store.EnrollPeer("a"); err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, b, aServer); err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, a, bServer); err != nil {
		t.Fatal(err)
	}
	for _, g := range []*Gateway{a, b} {
		pack, head, err := packHead(g.options.Library.Store, id)
		if err != nil || len(pack.Heads) != 1 || len(head.ParentIDs) != 2 {
			t.Fatalf("pack=%+v head=%+v error=%v", pack, head, err)
		}
		data, err := os.ReadFile(paths.ManifestPath(paths.FoldedPackRoot(g.options.Home, key)))
		if err != nil || !strings.Contains(string(data), "1.0.0") || !strings.Contains(string(data), "base = 'all'") {
			t.Fatalf("materialized=%s %v", data, err)
		}
	}
}
