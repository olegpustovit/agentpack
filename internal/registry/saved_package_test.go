package registry

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestSavedTreeReplicatesWithoutEnteringIndex(t *testing.T) {
	a, b := newStore(t), newStore(t)
	tree, err := normalizedSavedTree("portable", []cache.TreeFile{{Path: "skills/portable/SKILL.md", Data: make([]byte, cache.PortableTreeMaxBytes-512), Executable: true}})
	if err != nil {
		t.Fatal(err)
	}
	id, err := a.writeObject(tree)
	if err != nil {
		t.Fatal(err)
	}
	copyRegistry(t, a, b)
	if packs, err := b.ListAgentpacks(); err != nil || len(packs) != 0 {
		t.Fatalf("index: %v, %v", packs, err)
	}
	var restored savedTree
	if err := b.readObject(id, &restored); err != nil || !validSavedTree(restored) {
		t.Fatalf("read tree: %v", err)
	}
	tree.Files[len(tree.Files)-1].Path = "skills/../outside"
	data, err := json.Marshal(tree)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := decodeImported(data); err == nil {
		t.Fatal("accepted an escaping payload path")
	}
}

func TestSavePackageReplayAndRetainedReplicaPin(t *testing.T) {
	a, b := newStore(t), newStore(t)
	hash := strings.Repeat("a", 64)
	files := []cache.TreeFile{{Path: "skills/portable/SKILL.md", Data: []byte("# portable\n")}, {Path: "skills/portable/run.sh", Data: []byte("#!/bin/sh\n"), Executable: true}}
	source := SavedPackageSource{Checkout: hash, Items: []SavedPackageItem{{ID: "skill:portable", Paths: []string{".claude/skills/portable"}, ContentHash: cache.TreeFilesDigest(files)}}}
	in := SavePackageInput{Name: "portable", Node: "source", Directory: "/project", Operation: strings.Repeat("1", 32), RequestDigest: hash, Source: source, Files: files}
	first, err := a.SavePackage(t.Context(), in)
	if err != nil {
		t.Fatal(err)
	}
	replay, err := a.SavePackage(t.Context(), in)
	if err != nil || replay != first {
		t.Fatalf("replay = %+v, %v", replay, err)
	}
	in.RequestDigest = strings.Repeat("b", 64)
	if _, err := a.SavePackage(t.Context(), in); !errors.Is(err, ErrPreviewChanged) {
		t.Fatalf("changed replay: %v", err)
	}
	in.Operation = strings.Repeat("2", 32)
	if _, err := a.SavePackage(t.Context(), in); !errors.Is(err, ErrSavedNameTaken) {
		t.Fatalf("duplicate name: %v", err)
	}
	in.ID, in.ExpectedRevision, in.Name = first.ID, first.Revision, ""
	refreshed, err := a.SavePackage(t.Context(), in)
	if err != nil || refreshed.Changed || refreshed.Revision != first.Revision {
		t.Fatalf("unchanged save: %+v, %v", refreshed, err)
	}
	copyRegistry(t, a, b)
	if offers, err := b.SavedHeads(); err != nil || len(offers) != 1 || offers[0].Commit != first.Commit {
		t.Fatalf("offers = %+v, %v", offers, err)
	}
	if err := a.DeleteSavedPackage(first.ID); err != nil {
		t.Fatal(err)
	}
	if err := a.DeleteSavedPackage(first.ID); err != nil {
		t.Fatalf("delete replay: %v", err)
	}
	copyRegistry(t, a, b)
	if offers, err := b.SavedHeads(); err != nil || len(offers) != 0 {
		t.Fatalf("tombstoned offers = %+v, %v", offers, err)
	}
	if _, err := b.LookupSavedPackage(first.ID, first.Commit, true); !errors.Is(err, ErrSavedRemoved) {
		t.Fatalf("new install after remove: %v", err)
	}
	pin, err := b.LookupSavedPackage(first.ID, first.Commit, false)
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	if err := b.FillSavedPackage(pin, dir); err != nil {
		t.Fatal(err)
	}
	if digest, err := cache.TreeDigest(dir); err != nil || digest != first.ContentHash {
		t.Fatalf("restored digest = %s, %v", digest, err)
	}
	if err := paths.PackageFileMode(filepath.Join(dir, "skills/portable/run.sh"), 0o644); err != nil {
		t.Fatal(err)
	}
	if digest, err := cache.TreeDigest(dir); err != nil || digest == first.ContentHash {
		t.Fatalf("execute-bit tampering was missed: %s, %v", digest, err)
	}
	if err := os.RemoveAll(dir); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := b.FillSavedPackage(pin, dir); err != nil {
		t.Fatal(err)
	}
	if digest, err := cache.TreeDigest(dir); err != nil || digest != first.ContentHash {
		t.Fatalf("repaired digest = %s, %v", digest, err)
	}
}
