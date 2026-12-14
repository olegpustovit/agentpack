package gateway

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/network"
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
	g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: projectartifacts.LibraryOptions{Store: library}}}
	write(t, paths.ManifestPath(checkout), "name='example'\n[dependencies]\n")
	write(t, paths.LockPath(checkout), "lockfile_version=2\n")
	git(t, checkout, "add", "agentpack.toml", "pack.lock")
	git(t, checkout, "commit", "-m", "pack")
	other := filepath.Join(t.TempDir(), "other")
	git(t, checkout, "worktree", "add", "-b", "other", other)
	key, _, _, err := projectartifacts.PackIdentity(t.Context(), g.store, checkout)
	if err != nil || key == "" {
		t.Fatalf("key=%s, %v", key, err)
	}
	row := state.ProjectPack{Key: key, AgentpackID: registry.KeyedProjectID(key), Name: "example"}
	if err := library.BeginPackFold(registry.PackFold{Key: key, Directory: checkout}, registry.Revision{}); err != nil {
		t.Fatal(err)
	}
	revision, err := projectartifacts.CapturePack(t.Context(), library, row, checkout, checkout, "")
	if err != nil {
		t.Fatal(err)
	}
	g.projectsService().ReconcileProjectPacks(t.Context())
	pack, err := projectartifacts.ReadPackState(t.Context(), library, home, key, checkout)
	if err != nil || pack.State != "folded" || pack.Heads[0] != revision.ID {
		t.Fatalf("recovered pack=%+v, %v", pack, err)
	}
	if diff := git(t, checkout, "diff", "--cached", "--name-status"); diff != "D	agentpack.toml\nD	pack.lock" {
		t.Fatalf("staged %s", diff)
	}
	if binding, found, err := environment.LoadBinding(other); err != nil || !found || binding.DefinitionRoot != pack.DefinitionRoot {
		t.Fatalf("binding=%+v, %v", binding, err)
	}
	input := projectartifacts.PackAction{Key: key, Directory: checkout, Action: "eject", PreviewDigest: pack.PreviewDigest}
	write(t, paths.ManifestPath(checkout), "name='different'\n")
	if _, err := g.projectsService().MovePack(t.Context(), input); !errors.Is(err, registry.ErrPreviewChanged) {
		t.Fatalf("stale eject preview: %v", err)
	}
	input.PreviewDigest = ""
	if _, err := g.projectsService().MovePack(t.Context(), input); err == nil || !strings.Contains(err.Error(), "different pack files") {
		t.Fatalf("eject overwrite: %v", err)
	}
	if err := os.Remove(paths.ManifestPath(checkout)); err != nil {
		t.Fatal(err)
	}
	ejected, err := g.projectsService().MovePack(t.Context(), input)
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
	if missing, err := projectartifacts.ReadPackState(t.Context(), library, home, key, other); err != nil || missing.State != "missing_here" || missing.DefinitionRoot != pack.DefinitionRoot {
		t.Fatalf("missing=%+v, %v", missing, err)
	}
	plain := t.TempDir()
	if _, err := g.projectsService().MovePack(t.Context(), projectartifacts.PackAction{Directory: plain, Action: "fold"}); err == nil || err.Error() != "Needs a Git repository" {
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
		if err := projectartifacts.WritePackRevision(g.options.Library.Store, paths.FoldedPackRoot(g.options.Home, key), revision); err != nil {
			t.Fatal(err)
		}
	}
	row.Location = "repo"
	if err := a.store.PutProjectPack(t.Context(), row); err != nil {
		t.Fatal(err)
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
		pack, head, err := projectartifacts.PackHead(g.options.Library.Store, id)
		if err != nil || len(pack.Heads) != 1 || len(head.ParentIDs) != 2 {
			t.Fatalf("pack=%+v head=%+v error=%v", pack, head, err)
		}
		data, err := os.ReadFile(paths.ManifestPath(paths.FoldedPackRoot(g.options.Home, key)))
		if err != nil || !strings.Contains(string(data), "1.0.0") || !strings.Contains(string(data), "base = 'all'") {
			t.Fatalf("materialized=%s %v", data, err)
		}
	}
}

func TestPackEjectPreservesIndexAndLocalCredentials(t *testing.T) {
	checkout := gitRepo(t)
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	library, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	defer library.Close()
	g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: projectartifacts.LibraryOptions{Store: library}}}
	key, _, _, err := projectartifacts.PackIdentity(t.Context(), g.store, checkout)
	if err != nil {
		t.Fatal(err)
	}
	id := registry.KeyedProjectID(key)
	row := state.ProjectPack{Key: key, Location: "agentpack", AgentpackID: id, Name: "demo"}
	if err := g.store.PutProjectPack(t.Context(), row); err != nil {
		t.Fatal(err)
	}
	const lock = "lockfile_version=2\n"
	capture := func(manifest string) registry.Revision {
		t.Helper()
		_, revision, err := library.Capture(registry.CaptureInput{ID: id, Project: checkout, Manifest: []byte(manifest), Lock: []byte(lock)})
		if err != nil {
			t.Fatal(err)
		}
		return revision
	}
	secret := capture("name='demo'\n[mcp.servers.tool]\ncommand='tool'\n[mcp.servers.tool.env]\nPRIVATE_TOKEN='private-value'\n")
	if !secret.NeedsLocalConfiguration {
		t.Fatal("fixture did not record local configuration")
	}
	input := projectartifacts.PackAction{Directory: checkout, Key: key, Action: "eject"}
	if _, err := g.projectsService().MovePack(t.Context(), input); err == nil || !strings.Contains(err.Error(), "local configuration") {
		t.Fatalf("secret eject: %v", err)
	}
	head := capture("name='demo'\n")
	write(t, paths.ManifestPath(checkout), "name='staged-only'\n")
	git(t, checkout, "add", paths.ManifestName)
	if err := os.Remove(paths.ManifestPath(checkout)); err != nil {
		t.Fatal(err)
	}
	before := git(t, checkout, "ls-files", "--stage")
	if _, err := g.projectsService().MovePack(t.Context(), input); err == nil || !strings.Contains(err.Error(), "staged-only") {
		t.Fatalf("staged-only eject: %v", err)
	}
	if after := git(t, checkout, "ls-files", "--stage"); after != before {
		t.Fatalf("changed index: %s", after)
	}
	git(t, checkout, "rm", "--cached", paths.ManifestName)
	write(t, filepath.Join(checkout, "README.md"), "unrelated staged change\n")
	git(t, checkout, "add", "README.md")
	write(t, filepath.Join(checkout, ".git", "info", "exclude"), "pack.lock\n")
	before = git(t, checkout, "ls-files", "--stage")
	if _, err := g.projectsService().MovePack(t.Context(), input); err == nil {
		t.Fatal("eject unexpectedly added an ignored lock")
	}
	if after := git(t, checkout, "ls-files", "--stage"); after != before {
		t.Fatalf("partial staging changed index: %s", after)
	}
	for _, path := range []string{paths.ManifestPath(checkout), paths.LockPath(checkout)} {
		if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("eject left working files: %v", err)
		}
	}
	if pending, err := library.PendingPackEjects(); err != nil || len(pending) != 0 {
		t.Fatalf("rollback left journal: %v %v", pending, err)
	}
	if current, err := g.store.ProjectPack(t.Context(), key); err != nil || current.Location != "agentpack" {
		t.Fatalf("changed location: %v %v", current, err)
	}

	index, err := projectartifacts.EjectIndexSnapshot(t.Context(), checkout)
	if err != nil {
		t.Fatal(err)
	}
	identity, err := network.FolderIdentity(checkout)
	if err != nil {
		t.Fatal(err)
	}
	eject := registry.PackEject{Directory: checkout, FolderID: identity, Token: "interrupted", Index: index}
	digest, err := library.CheckPackDestination(head, checkout)
	if err != nil {
		t.Fatal(err)
	}
	interrupted := errors.New("interrupted before updating the index")
	err = library.RestorePackEject(id, head.ID, checkout, digest, eject, nil, func() error {
		git(t, checkout, "add", paths.ManifestName)
		return interrupted
	}, func() error { return interrupted })
	if !errors.Is(err, interrupted) {
		t.Fatalf("interrupted eject: %v", err)
	}
	if err := g.projectsService().RecoverPackEject(t.Context(), eject); err != nil {
		t.Fatal(err)
	}
	if after := git(t, checkout, "ls-files", "--stage"); after != before {
		t.Fatalf("recovery changed index: %s", after)
	}

}

func TestPackFoldRecoveryPreservesDirtyEnvironment(t *testing.T) {
	checkout := gitRepo(t)
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	library, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	defer library.Close()
	g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: projectartifacts.LibraryOptions{Store: library}}}
	write(t, paths.ManifestPath(checkout), "name='demo'\n")
	write(t, paths.LockPath(checkout), "lockfile_version=2\n")
	git(t, checkout, "add", paths.ManifestName, paths.LockfileName)
	git(t, checkout, "commit", "-m", "pack")
	key, _, _, err := projectartifacts.PackIdentity(t.Context(), g.store, checkout)
	if err != nil {
		t.Fatal(err)
	}
	row := state.ProjectPack{Key: key, AgentpackID: registry.KeyedProjectID(key), Name: "demo", Location: "agentpack"}
	fold := registry.PackFold{Key: key, Directory: checkout}
	if err := library.BeginPackFold(fold, registry.Revision{}); err != nil {
		t.Fatal(err)
	}
	revision, err := projectartifacts.CapturePack(t.Context(), library, row, checkout, checkout, "")
	if err != nil {
		t.Fatal(err)
	}
	fold.Revision = revision.ID
	if err := library.BeginPackFold(fold, revision); err != nil {
		t.Fatal(err)
	}
	root := paths.FoldedPackRoot(home, key)
	if err := projectartifacts.WritePackRevision(library, root, revision); err != nil {
		t.Fatal(err)
	}
	if err := g.store.PutProjectPack(t.Context(), row); err != nil {
		t.Fatal(err)
	}
	const local = "name='new local edit'\n"
	write(t, paths.ManifestPath(root), local)
	write(t, paths.ManifestPath(checkout), "name='new checkout edit'\n")
	if err := g.projectsService().RecoverPackFold(t.Context(), fold); err == nil {
		t.Fatal("recovery should refuse changed files")
	}
	if got, err := os.ReadFile(paths.ManifestPath(root)); err != nil || string(got) != local {
		t.Fatalf("lost materialized edit: %q, %v", got, err)
	}
}

func TestPackDiscoveryPreservesUserBinding(t *testing.T) {
	home, checkout, userRoot := t.TempDir(), gitRepo(t), t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	const key = "github.com/acme/demo"
	write(t, paths.ManifestPath(paths.FoldedPackRoot(home, key)), "name='folded'\n")
	if err := environment.SaveBinding(environment.Binding{DefinitionRoot: userRoot, WorkspaceRoot: checkout}); err != nil {
		t.Fatal(err)
	}
	if err := network.BindFoldedPackCheckout(home, key, checkout); err != nil {
		t.Fatal(err)
	}
	if bound, found, err := environment.LoadBinding(checkout); err != nil || !found || bound.DefinitionRoot != userRoot {
		t.Fatalf("changed user binding: %+v %v", bound, err)
	}
}

func TestAppsOnlyPackEjectAndFold(t *testing.T) {
	checkout := gitRepo(t)
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	library, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	defer library.Close()
	g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: projectartifacts.LibraryOptions{Store: library}}}
	ctx := t.Context()
	key, _, _, err := projectartifacts.PackIdentity(ctx, g.store, checkout)
	if err != nil {
		t.Fatal(err)
	}
	old := "shared"
	if err := g.store.EditProjectAppConfig(ctx, key, func(c *manifest.AppConfig) error {
		c.Apps["demo"] = manifest.AppSpec{Run: "echo demo", Env: map[string]string{"APP_MODE": "dev"}}
		c.Env["DATABASE"] = manifest.AppEnv{Value: &old}
		c.Env["TOKEN"] = manifest.AppEnv{Secret: true, Optional: true}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	p, err := projectartifacts.ReadPackState(ctx, library, home, key, checkout)
	if err != nil || p.State != "folded" || p.PreviewDigest == "" {
		t.Fatalf("initial apps pack=%+v err=%v", p, err)
	}
	if _, err := g.projectsService().MovePack(ctx, projectartifacts.PackAction{Key: key, Directory: checkout, Action: "eject", PreviewDigest: p.PreviewDigest}); err != nil {
		t.Fatal(err)
	}
	ejected, err := manifest.Load(checkout)
	if err != nil || ejected == nil || ejected.AppConfig.Apps["demo"].Env["APP_MODE"] != "dev" || !ejected.AppConfig.Env["TOKEN"].Secret {
		t.Fatalf("ejected=%+v err=%v", ejected, err)
	}
	config := ejected.AppConfig
	changed := "isolated"
	config.Env["DATABASE"] = manifest.AppEnv{Value: &changed}
	if err := manifest.ReplaceAppConfig(checkout, config); err != nil {
		t.Fatal(err)
	}
	git(t, checkout, "add", "agentpack.toml", "pack.lock")
	git(t, checkout, "commit", "-m", "change app settings")
	if _, err := g.projectsService().MovePack(ctx, projectartifacts.PackAction{Key: key, Directory: checkout, Action: "fold"}); err != nil {
		t.Fatal(err)
	}
	folded, err := g.store.ProjectAppConfig(ctx, key)
	if err != nil || folded.Env["DATABASE"].Value == nil || *folded.Env["DATABASE"].Value != changed || folded.Apps["demo"].Env["APP_MODE"] != "dev" {
		t.Fatalf("folded=%+v err=%v", folded, err)
	}
}
