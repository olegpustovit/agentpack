//go:build linux || darwin

package integration

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/staging"
)

func TestRustStageInventoryGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("HOME", t.TempDir())
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	project, source := t.TempDir(), t.TempDir()
	write := func(path, contents string, permissions os.FileMode) {
		t.Helper()
		if err := os.WriteFile(path, []byte(contents), permissions); err != nil {
			t.Fatal(err)
		}
	}
	read := func(path string) []byte {
		t.Helper()
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	write(filepath.Join(source, "SKILL.md"), "---\nname: Fixture\ndescription: Tests the record\n---\nBody\n", 0644)
	write(filepath.Join(source, "run<&>.sh"), "#!/bin/sh\nexit 0\n", 0755)
	key, commit, _, content, err := cache.CopyPackageDirToCache(source, "stage-inventory")
	if err != nil {
		t.Fatal(err)
	}
	lock := lockfile.EmptyForProject(project)
	lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackageSkill, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
	target := harness.Claude
	pipeline := staging.Pipeline{ProjectRoot: project, Lock: lock, Mode: mode.ImplicitEffective(), Target: &target, StrictExternal: true}
	generation, err := paths.BeginStagingGeneration(project, mode.DefaultName)
	if err != nil {
		t.Fatal(err)
	}
	defer generation.Abort()
	if _, err := pipeline.Rebuild(); err != nil {
		t.Fatal(err)
	}
	root := generation.Root()
	bundle, err := paths.StagingBundleDir(project, mode.DefaultName, "plugins")
	if err != nil {
		t.Fatal(err)
	}
	record := filepath.Join(root, ".staged.json")
	expected := read(record)
	type stageFile struct {
		Text string      `json:"text"`
		Mode os.FileMode `json:"mode"`
	}
	files := make(map[string]stageFile)
	if goParityFixtureDir(t) != "" {
		var entries map[string]map[string]json.RawMessage
		if err := json.Unmarshal(expected, &entries); err != nil {
			t.Fatal(err)
		}
		for name := range entries["claude"] {
			path := filepath.Join(bundle, filepath.FromSlash(name))
			info, err := os.Lstat(path)
			if err != nil || !info.Mode().IsRegular() {
				t.Fatalf("expected a regular synthetic staged file at %s: %v", path, err)
			}
			files[name] = stageFile{string(read(path)), info.Mode().Perm()}
		}
	}
	if !bytes.Contains(expected, []byte("run\\u003c\\u0026\\u003e.sh")) {
		t.Fatalf("Go inventory omitted executable fixture: %s", expected)
	}
	run := func(operation string) (string, int) {
		t.Helper()
		out, err := exec.CommandContext(t.Context(), host, "pm", "stage-inventory", operation, root).CombinedOutput()
		if failure, ok := err.(*exec.ExitError); ok {
			return string(out), failure.ExitCode()
		}
		if err != nil {
			t.Fatal(err)
		}
		return string(out), 0
	}
	check := func(operation string) {
		t.Helper()
		if out, status := run(operation); status != 0 {
			t.Fatalf("%s exited %d: %s", operation, status, out)
		}
	}
	check("verify")
	if out, status := run("write"); status != 1 || !strings.Contains(out, "File exists") {
		t.Fatalf("existing record exited %d: %s", status, out)
	}
	if !bytes.Equal(read(record), expected) {
		t.Fatal("writer replaced existing record")
	}
	if err := os.Remove(record); err != nil {
		t.Fatal(err)
	}
	check("write")
	if got := read(record); !bytes.Equal(got, expected) {
		t.Fatalf("canonical bytes differ:\nGo   %s\nRust %s", expected, got)
	}
	if changes, recorded, err := pipeline.StagedDrift(true); err != nil || !recorded || len(changes) != 0 {
		t.Fatalf("Go verification of Rust record: %v %t %v", changes, recorded, err)
	}

	skill := filepath.Join(bundle, "skills", "fixture", "SKILL.md")
	script := filepath.Join(bundle, "skills", "fixture", "run<&>.sh")
	now := time.Now().Add(time.Hour)
	if err := os.Chtimes(skill, now, now); err != nil {
		t.Fatal(err)
	}
	write(filepath.Join(bundle, "unrecorded-history.json"), "irrelevant", 0600)
	check("verify")
	// A same-size edit with the same mtime must still be noticed by full verification.
	original := read(skill)
	original[len(original)-2] = 'Z'
	write(skill, string(original), 0644)
	if err := os.Chtimes(skill, now, now); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(script); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("outside-the-bundle", filepath.Join(filepath.Dir(skill), "added.link")); err != nil {
		t.Fatal(err)
	}
	changes, recorded, err := pipeline.StagedDrift(true)
	if err != nil || !recorded || len(changes) != 3 {
		t.Fatalf("Go drift: %v %t %v", changes, recorded, err)
	}
	details := (&staging.DriftError{Changes: changes}).Details()
	if out, status := run("verify"); status != 1 || out != details {
		t.Fatalf("drift exited %d:\nRust %q\nGo   %q", status, out, details)
	}
	if !bytes.Equal(read(record), expected) {
		t.Fatal("verify changed the record")
	}
	if err := os.Remove(record); err != nil {
		t.Fatal(err)
	}
	check("write")
	check("verify")
	if changes, recorded, err := pipeline.StagedDrift(true); err != nil || !recorded || len(changes) != 0 {
		t.Fatalf("Go verification of Rust record with a dangling link: %v %t %v", changes, recorded, err)
	}
	if err := os.Chmod(skill, 0755); err != nil {
		t.Fatal(err)
	}
	if out, status := run("verify"); status != 1 || !strings.Contains(out, "modified  "+skill) {
		t.Fatalf("executable bit drift exited %d: %s", status, out)
	}

	write(record, fmt.Sprintf(`{"claude":{"skills/link":{"kind":"f","digest":"%064x","size":0,"mtime":0,"project":true}}}`, 0), 0644)
	if out, status := run("verify"); status != 2 || !strings.Contains(out, "project hard links") {
		t.Fatalf("project provenance exited %d: %s", status, out)
	}
	if err := os.Remove(record); err != nil {
		t.Fatal(err)
	}
	if err := os.Link(skill, filepath.Join(filepath.Dir(skill), "hardlink")); err != nil {
		t.Fatal(err)
	}
	if out, status := run("write"); status != 2 || !strings.Contains(out, "hard link") {
		t.Fatalf("hard-linked generation exited %d: %s", status, out)
	}
	if _, err := os.Lstat(record); !os.IsNotExist(err) {
		t.Fatalf("unsupported write left a record: %v", err)
	}
	relative, err := filepath.Rel(root, bundle)
	if err != nil {
		t.Fatal(err)
	}
	mtime := regexp.MustCompile(`"mtime":-?[0-9]+`)
	recordGoParity(t, "stage.json", struct {
		Bundle    string               `json:"bundle"`
		Inventory string               `json:"inventory"`
		Drift     string               `json:"drift"`
		Files     map[string]stageFile `json:"files"`
	}{filepath.ToSlash(relative), mtime.ReplaceAllString(string(expected), `"mtime":0`), strings.ReplaceAll(details, root, "$GENERATION"), files})
}
