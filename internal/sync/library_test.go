package sync

import (
	"errors"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
)

func TestLibraryFollowAndExactRepair(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	setTestStagingRoot(t, t.TempDir())
	library, err := registry.New(home)
	if err != nil {
		t.Fatal(err)
	}
	defer library.Close()
	ctx := cache.WithLibrarySource(t.Context(), library.LookupSavedPackage, library.FillSavedPackage)
	project := t.TempDir()
	file := cache.TreeFile{Path: "skills/follow/SKILL.md", Data: []byte("# one\n")}
	script := cache.TreeFile{Path: "skills/follow/run.sh", Data: []byte("#!/bin/sh\n"), Executable: true}
	item := registry.SavedPackageItem{ID: "skill:follow", Paths: []string{".claude/skills/follow"}, ContentHash: cache.TreeFilesDigest([]cache.TreeFile{file, script})}
	input := registry.SavePackageInput{Name: "follow", Node: "owner", Directory: project, Operation: strings.Repeat("1", 32), RequestDigest: strings.Repeat("a", 64), Source: registry.SavedPackageSource{Checkout: strings.Repeat("b", 64), Items: []registry.SavedPackageItem{item}}, Files: []cache.TreeFile{file, script}}
	first, err := library.SavePackage(ctx, input)
	if err != nil {
		t.Fatal(err)
	}
	svc := Service{WorkspaceRoot: project}
	installed, err := svc.Add(ctx, project, first.Module)
	if err != nil || installed.Commit != first.Commit {
		t.Fatalf("follow install: %s %v", installed.Commit, err)
	}
	input.Operation = strings.Repeat("2", 32)
	input.ID, input.ExpectedRevision, input.Name = first.ID, first.Revision, ""
	input.Files[0].Data = []byte("# two\n")
	input.Source.Items[0].ContentHash = cache.TreeFilesDigest(input.Files)
	next, err := library.SavePackage(ctx, input)
	if err != nil || next.Commit == first.Commit {
		t.Fatalf("next revision: %+v %v", next, err)
	}
	if _, err := svc.Sync(ctx, project, SyncOptions{}); err != nil {
		t.Fatal(err)
	}
	initialLock, err := svc.LoadLock(project)
	if err != nil || len(initialLock.Packages) != 1 || initialLock.Packages[0].Commit != first.Commit {
		t.Fatalf("implicit sync advanced pin: %+v %v", initialLock.Packages, err)
	}
	updated, err := svc.Update(ctx, project, []string{first.Module})
	if err != nil || len(updated.Packages) != 1 || updated.Packages[0].Commit != next.Commit {
		t.Fatalf("explicit update did not advance: %+v %v", updated.Packages, err)
	}
	exact := t.TempDir()
	svc.WorkspaceRoot = exact
	pinned, err := svc.Add(ctx, exact, first.Spec)
	if err != nil || pinned.Commit != first.Commit {
		t.Fatalf("exact install: %s %v", pinned.Commit, err)
	}
	definition, err := manifest.Load(exact)
	if err != nil || definition.Dependencies[first.Module].Table == nil || *definition.Dependencies[first.Module].Table.Commit != first.Commit {
		t.Fatalf("exact manifest: %+v %v", definition, err)
	}
	if err := library.DeleteSavedPackage(first.ID); err != nil {
		t.Fatal(err)
	}
	slot, err := cache.EntryDir(pinned.CacheKey)
	if err != nil {
		t.Fatal(err)
	}
	if err := paths.PackageFileMode(filepath.Join(slot, script.Path), 0o644); err != nil {
		t.Fatal(err)
	}
	var integrity *cache.IntegrityError
	if err := cache.VerifyPackage(pinned); !errors.As(err, &integrity) {
		t.Fatalf("execute-bit tampering was missed: %v", err)
	}

	if _, err := svc.Sync(ctx, exact, SyncOptions{Repair: true}); err != nil {
		t.Fatalf("repair removed package: %v", err)
	}
	if err := cache.VerifyPackage(pinned); err != nil {
		t.Fatal(err)
	}
}
