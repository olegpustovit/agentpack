//go:build linux || darwin

package integration

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/cache"
	githubsource "github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/claude"
	"github.com/olegpustovit/agentpack/internal/harness/codex"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
	packsync "github.com/olegpustovit/agentpack/internal/sync"
)

func TestRustFrozenSyncGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the candidate PM dylib")
	}
	binary := installFrozenHost(t, host, library)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", filepath.Join(t.TempDir(), "stage <&>"))
	t.Setenv("HOME", t.TempDir())
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	t.Setenv("AGENTPACK_KEEP_ATTRIBUTION", "")
	goHome := os.Getenv("AGENTPACK_HOME")
	project, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	rustHome := t.TempDir()
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	write := func(path, contents string, mode os.FileMode) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(contents), mode); err != nil {
			t.Fatal(err)
		}
	}
	lock := lockfile.EmptyForProject(project)
	sources := make(map[string]string)
	for _, name := range []string{"disabled", "restore", "warm"} {
		source := filepath.Join(t.TempDir(), "local source")
		sources[name] = source
		body := "Use the fixture"
		if name == "warm" {
			body = ""
		}
		write(filepath.Join(source, "SKILL.md"), "---\nname: "+name+"\ndescription: Tests the frozen sync path\n---\n"+body, 0600)
		write(filepath.Join(source, "bin", "run"), "#!/bin/sh\nexit 0\n", 0751)
		if name == "disabled" {
			write(filepath.Join(source, "bin.before"), "sibling of bin", 0600)
		}
		if name == "disabled" || name == "restore" {
			if err := os.Symlink("SKILL.md", filepath.Join(source, "linked")); err != nil {
				t.Fatal(err)
			}
		}
		key, commit, _, digest, err := cache.CopyPackageDirToCache(source, "fixture:"+name)
		if err != nil {
			t.Fatal(err)
		}
		entry := lockfile.Package{
			Module: "local/" + name, Kind: lockfile.PackageSkill, Owner: "path", Repo: name,
			URL: cache.FileURL(source), CacheKey: key, Commit: commit, ContentHash: digest,
		}
		lock.Packages = append(lock.Packages, entry)
		if name == "disabled" {
			lock.Config.DisabledPlugins = []string{key[:16]}
		}
		if name == "restore" {
			if err := os.RemoveAll(filepath.Join(goHome, "cache", key)); err != nil {
				t.Fatal(err)
			}
		} else {
			t.Setenv("AGENTPACK_HOME", rustHome)
			if ready, err := cache.EnsureLockCached(entry, nil); !ready || err != nil {
				t.Fatalf("seed native cache: %t %v", ready, err)
			}
			t.Setenv("AGENTPACK_HOME", goHome)
		}
	}
	lockPath := paths.LockPath(project)
	original, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	target := harness.Claude
	goSync := packsync.SyncOptions{Target: &target, StrictExternal: true}
	if err := packsync.NewService().RestoreFrozenOptions(t.Context(), project, goSync); err != nil {
		t.Fatal(err)
	}
	goBundle, err := paths.StagingBundleDir(project, mode.DefaultName, "plugins")
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_HOME", rustHome)
	recording := goParityFixtureDir(t) != ""
	var keySources map[string]string
	if recording {
		keySources = make(map[string]string, len(lock.Packages))
		for _, entry := range lock.Packages {
			keySources[entry.CacheKey] = sources[entry.Repo]
		}
		recordFrozenInputs(t, project, rustHome, keySources, nil)
	}
	run := func(binary, destination string) ([]byte, int) {
		t.Helper()
		output, err := exec.CommandContext(t.Context(), binary, "pm", "frozen-sync", project, destination).CombinedOutput()
		if failure, ok := err.(*exec.ExitError); ok {
			return output, failure.ExitCode()
		}
		if err != nil {
			t.Fatal(err)
		}
		return output, 0
	}
	newOutput := func() string { return filepath.Join(t.TempDir(), "published") }
	assertNoOutput := func(path string) {
		t.Helper()
		entries, err := os.ReadDir(filepath.Dir(path))
		if err != nil || len(entries) != 0 {
			t.Fatalf("failed sync left output or scratch: %v %v", entries, err)
		}
	}
	assertOriginalLock := func() {
		t.Helper()
		got, err := os.ReadFile(lockPath)
		if err != nil || !bytes.Equal(got, original) {
			t.Fatal("sync rewrote the frozen lock", err)
		}
	}

	destination := newOutput()
	out, code := run(binary, destination)
	if code != 0 {
		t.Fatalf("native frozen sync exited %d: %s", code, out)
	}
	var receipt struct {
		LockDigest, StageDigest     string
		StagedSkills, LocalRestores int
	}
	if err := json.Unmarshal(out, &receipt); err != nil {
		t.Fatal(err)
	}
	if receipt.LockDigest != fmt.Sprintf("sha256:%x", sha256.Sum256(original)) || receipt.StagedSkills != 2 || receipt.LocalRestores != 1 {
		t.Fatalf("unexpected frozen sync receipt: %+v", receipt)
	}
	gotDigest, err := cache.TreeDigest(destination)
	if err != nil || gotDigest != receipt.StageDigest {
		t.Fatalf("native stage digest = %s (%v), receipt %+v", gotDigest, err, receipt)
	}
	for _, name := range []string{"warm", "restore"} {
		for _, relative := range []string{"SKILL.md", "bin/run"} {
			got, err := os.ReadFile(filepath.Join(destination, "skills", name, relative))
			if err != nil {
				t.Fatal(err)
			}
			want, err := os.ReadFile(filepath.Join(goBundle, "skills", name, relative))
			if err != nil || !bytes.Equal(got, want) {
				t.Fatalf("%s/%s differs from Go (%v)\nnative %q\nGo %q", name, relative, err, got, want)
			}
		}
		info, err := os.Stat(filepath.Join(destination, "skills", name, "bin/run"))
		goInfo, goErr := os.Stat(filepath.Join(goBundle, "skills", name, "bin/run"))
		if err != nil || goErr != nil || info.Mode().Perm()&0111 == 0 || info.Mode().Perm() != goInfo.Mode().Perm() {
			t.Fatalf("%s executable differs: native %v (%v), Go %v (%v)", name, info, err, goInfo, goErr)
		}
	}
	wantSkills, err := cache.TreeDigest(filepath.Join(goBundle, "skills"))
	actualSkills, actualErr := cache.TreeDigest(filepath.Join(destination, "skills"))
	if err != nil || actualErr != nil || actualSkills != wantSkills {
		t.Fatalf("skills digest differs from Go: got %s (%v), want %s (%v)", actualSkills, actualErr, wantSkills, err)
	}
	if recording {
		details := map[string]any{"skills_digest": wantSkills, "stage_digest": receipt.StageDigest, "staged_skills": receipt.StagedSkills,
			"local_restores": receipt.LocalRestores, "disabled": lock.Packages[0].CacheKey, "restore": lock.Packages[1].CacheKey,
			"warm": lock.Packages[2].CacheKey, "disabled_hash": lock.Packages[0].ContentHash, "restore_hash": lock.Packages[1].ContentHash}
		recordGoParity(t, "projection.json", []any{details})
		recordGoParity(t, "skills.json", captureStagingReplayTree(t, filepath.Join(goBundle, "skills"), "skills", strings.NewReplacer()))
	}
	if _, err := os.Stat(filepath.Join(rustHome, "cache", lock.Packages[1].CacheKey)); !os.IsNotExist(err) {
		t.Fatalf("private restore changed the shared cache: %v", err)
	}
	assertOriginalLock()

	t.Run("canonical unpublished generation", func(t *testing.T) {
		t.Setenv("AGENTPACK_HOME", goHome)
		root, release, err := paths.LeaseStagingRoot(project, mode.DefaultName, "")
		if err != nil || release == nil || filepath.Join(root, "plugins", "agentpack-bundle") != goBundle {
			t.Fatalf("borrow real Go generation: %q, %v", root, err)
		}
		defer release()
		modes := filepath.Dir(root)
		state, err := paths.ProjectStateDir(project)
		if err != nil {
			t.Fatal(err)
		}
		read := func(path string) []byte {
			t.Helper()
			data, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			return data
		}
		files := func(path string) []string {
			t.Helper()
			entries, err := os.ReadDir(path)
			if err != nil {
				t.Fatal(err)
			}
			names := make([]string, 0, len(entries))
			for _, entry := range entries {
				names = append(names, entry.Name())
			}
			return names
		}
		beforeModes, beforeState := files(modes), files(state)
		selected := filepath.Join(modes, "default.current")
		materialized := filepath.Join(state, "materialized-default-claude.json")
		inventory := filepath.Join(root, ".staged.json")
		beforePointer, beforeRecord, beforeInventory := read(selected), read(materialized), read(inventory)
		check := func(want int) []byte {
			t.Helper()
			output, err := exec.CommandContext(t.Context(), binary, "pm", "frozen-sync", "--check-generation", project).CombinedOutput()
			status := 0
			if failure, ok := err.(*exec.ExitError); ok {
				status = failure.ExitCode()
			} else if err != nil {
				t.Fatal(err)
			}
			if status != want {
				t.Fatalf("generation check exited %d, want %d: %s", status, want, output)
			}
			if !slices.Equal(beforeModes, files(modes)) || !slices.Equal(beforeState, files(state)) ||
				!bytes.Equal(beforePointer, read(selected)) || !bytes.Equal(beforeRecord, read(materialized)) || !bytes.Equal(beforeInventory, read(inventory)) {
				t.Fatal("generation check changed the Go publication or leaked scratch")
			}
			assertOriginalLock()
			return output
		}
		for _, path := range []string{filepath.Join(state, "mutation.lock"), filepath.Join(state, "staging-default.lock"), selected + ".lock"} {
			guard := flock.New(path)
			if err := guard.Lock(); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = guard.Close() })
			if output := check(1); !bytes.Contains(output, []byte(path)) {
				t.Fatalf("wrong guard refused the build: %s", output)
			}
			if err := guard.Close(); err != nil {
				t.Fatal(err)
			}
		}
		journal := filepath.Join(goHome, "registry", "transactions", filepath.Base(state)+".json")
		write(journal, "pending fixture", 0600)
		if output := check(2); !bytes.Contains(output, []byte("pending Go definition journal")) || string(read(journal)) != "pending fixture" {
			t.Fatalf("generation check did not leave the Go journal for recovery: %s", output)
		}
		if err := os.Remove(journal); err != nil {
			t.Fatal(err)
		}
		goOverlay := t.TempDir()
		if err := os.CopyFS(filepath.Join(goOverlay, "skills"), os.DirFS(filepath.Join(goBundle, "skills"))); err != nil {
			t.Fatal(err)
		}
		want, err := cache.TreeDigest(goOverlay)
		if err != nil {
			t.Fatal(err)
		}
		for _, name := range []string{".claude-plugin/plugin.json", "agentpack-settings.json"} {
			write(filepath.Join(goOverlay, name), string(read(filepath.Join(goBundle, name))), 0644)
		}
		wantBundle, err := cache.TreeDigest(goOverlay)
		if err != nil {
			t.Fatal(err)
		}
		var candidate struct{ LockDigest, StageDigest, BundleDigest, CheckedGeneration string }
		if output := check(0); json.Unmarshal(output, &candidate) != nil || candidate.StageDigest != want || candidate.BundleDigest != wantBundle || candidate.LockDigest != receipt.LockDigest || !strings.HasPrefix(candidate.CheckedGeneration, "default-g-") {
			t.Fatalf("unpublished Rust overlay differs from Go (%s): %s", want, output)
		}
		recordGoParity(t, "canonical.json", []any{map[string]string{"stage_digest": want, "bundle_digest": wantBundle}})
		// A pin mismatch occurs during projection, after allocating the candidate.
		bad := filepath.Join(goHome, "cache", lock.Packages[2].CacheKey, "SKILL.md")
		original := read(bad)
		t.Cleanup(func() { write(bad, string(original), 0644) })
		write(bad, "changed", 0644)
		if output := check(1); !bytes.Contains(output, []byte("expected sha256-tree-v2:")) || string(read(bad)) != "changed" {
			t.Fatalf("generation check did not refuse drift in place: %s", output)
		}
	})

	t.Run("durable Claude materialization and launch records", func(t *testing.T) {
		t.Setenv("AGENTPACK_HOME", goHome)
		root := filepath.Dir(filepath.Dir(goBundle))
		modes := filepath.Dir(root)
		candidate := filepath.Join(modes, "default-g-41")
		if err := os.CopyFS(candidate, os.DirFS(root)); err != nil {
			t.Fatal(err)
		}
		if err := filepath.WalkDir(candidate, func(path string, entry os.DirEntry, err error) error {
			if err == nil && entry.IsDir() {
				return os.Chmod(path, 0700)
			}
			return err
		}); err != nil {
			t.Fatal(err)
		}
		leasePath := candidate + ".lease"
		write(leasePath, "", 0600)
		recordName := "materialized-default-claude.json"
		prepared := filepath.Join(candidate, recordName)
		live, err := paths.ProjectStateFile(project, recordName)
		if err != nil {
			t.Fatal(err)
		}
		read := func(path string) []byte {
			t.Helper()
			data, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			return data
		}
		liveLaunch, err := paths.LaunchSyncStatePath(project, mode.DefaultName, string(target))
		if err != nil {
			t.Fatal(err)
		}
		if _, err := os.Lstat(liveLaunch); !os.IsNotExist(err) {
			t.Fatalf("expected the frozen Go fixture to start without launch state: %v", err)
		}
		privateLaunch := filepath.Join(candidate, filepath.Base(liveLaunch))
		executable, err := os.Executable()
		if err != nil {
			t.Fatal(err)
		}
		runLaunch := func(consumer string) ([]byte, error) {
			return exec.CommandContext(t.Context(), binary, "pm", "stage-launch-state", project, project, filepath.Base(candidate), consumer).CombinedOutput()
		}
		pointer := filepath.Join(modes, "default.current")
		beforePointer, beforeRecord := read(pointer), read(live)
		run := func(workspace, generation string) ([]byte, error) {
			return exec.CommandContext(t.Context(), binary, "pm", "stage-materialization", project, workspace, generation).CombinedOutput()
		}
		unchanged := func() {
			t.Helper()
			if !bytes.Equal(beforePointer, read(pointer)) || !bytes.Equal(beforeRecord, read(live)) {
				t.Fatal("record preparation changed the published Go state")
			}
			if _, err := os.Lstat(liveLaunch); !os.IsNotExist(err) {
				t.Fatalf("record preparation changed live launch state: %v", err)
			}
			assertOriginalLock()
		}
		refuseLaunch := func(reason string) {
			t.Helper()
			if output, err := runLaunch(executable); err == nil || !bytes.Contains(output, []byte(reason)) {
				t.Fatalf("expected launch refusal %q, got %s (%v)", reason, output, err)
			}
			if _, err := os.Lstat(privateLaunch); !os.IsNotExist(err) {
				t.Fatalf("failed check left a launch record: %v", err)
			}
			unchanged()
		}
		refuse := func(workspace, generation, reason string) {
			t.Helper()
			if output, err := run(workspace, generation); err == nil || !bytes.Contains(output, []byte(reason)) {
				t.Fatalf("expected refusal %q, got %s (%v)", reason, output, err)
			}
			if _, err := os.Stat(prepared); !os.IsNotExist(err) {
				t.Fatalf("failed check left a record: %v", err)
			}
			unchanged()
		}
		generation := filepath.Base(candidate)
		refuse(project, filepath.Base(root), "inactive generation")
		refuse(t.TempDir(), generation, "materialization inputs or generation changed")
		lease := flock.New(leasePath)
		if err := lease.RLock(); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = lease.Close() })
		refuse(project, generation, leasePath)
		refuseLaunch(leasePath)
		if err := lease.Close(); err != nil {
			t.Fatal(err)
		}
		bundle := filepath.Join(candidate, "plugins", paths.StagedAgentpackBundleName)
		for _, fault := range []struct{ file, reason string }{
			{filepath.Join(bundle, "skills", "warm", "SKILL.md"), "staged tree does not match"},
			{filepath.Join(bundle, "agentpack-settings.json"), "changed Claude launch companions"},
			{filepath.Join(goHome, "cache", lock.Packages[2].CacheKey, "SKILL.md"), "expected sha256-tree-v2:"},
		} {
			previous := read(fault.file)
			write(fault.file, "changed", 0644)
			refuse(project, generation, fault.reason)
			write(fault.file, string(previous), 0644)
		}
		skill := filepath.Join(bundle, "skills", "warm", "SKILL.md")
		inventory := filepath.Join(candidate, ".staged.json")
		oldSkill, oldInventory := read(skill), read(inventory)
		write(skill, "different but inventoried", 0644)
		if err := os.Remove(inventory); err != nil {
			t.Fatal(err)
		}
		if output, err := exec.CommandContext(t.Context(), binary, "pm", "stage-inventory", "write", candidate).CombinedOutput(); err != nil {
			t.Fatalf("record candidate drift for the fixture: %s (%v)", output, err)
		}
		refuse(project, generation, "differs from the verified Go generation")
		write(skill, string(oldSkill), 0644)
		write(inventory, string(oldInventory), 0644)
		if os.Geteuid() != 0 {
			if err := os.Chmod(candidate, 0500); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = os.Chmod(candidate, 0700) })
			refuse(project, generation, "Permission denied")
			if err := os.Chmod(candidate, 0700); err != nil {
				t.Fatal(err)
			}
		}
		if output, err := run(project, generation); err != nil {
			t.Fatalf("write verified private materialization: %s (%v)", output, err)
		}
		unchanged()
		data := read(prepared)
		var value struct{ Digest string }
		if err := json.Unmarshal(data, &value); err != nil || len(value.Digest) != len("sha256:")+64 || bytes.Equal(data, beforeRecord) {
			t.Fatalf("invalid or unbound materialization record: %q (%v)", data, err)
		}
		canonical, err := json.Marshal(map[string]string{"digest": value.Digest})
		if err != nil || !bytes.Equal(data, canonical) {
			t.Fatalf("noncanonical Go materialization record: %q (%v)", data, err)
		}
		if stat, err := os.Stat(prepared); err != nil || stat.Mode().Perm() != 0600 {
			t.Fatalf("materialization record mode: %v (%v)", stat, err)
		}
		if output, err := run(project, generation); err == nil || !bytes.Contains(output, []byte("already exists")) || !bytes.Equal(data, read(prepared)) {
			t.Fatalf("rewrote the private record: %s (%v)", output, err)
		}
		entries, err := os.ReadDir(candidate)
		if err != nil || len(entries) != 3 {
			t.Fatalf("record preparation leaked temporary entries: %v (%v)", entries, err)
		}
		// An interrupted preparation may leave only materialization. A stale record
		// must not authorize the launch companion until the current bytes are restored.
		write(prepared, string(beforeRecord), 0600)
		refuseLaunch("current private materialization")
		write(prepared, string(data), 0600)
		cacheSkill := filepath.Join(goHome, "cache", lock.Packages[2].CacheKey, "SKILL.md")
		cached := read(cacheSkill)
		write(cacheSkill, "unverified", 0644)
		refuseLaunch("expected sha256-tree-v2:")
		write(cacheSkill, string(cached), 0644)
		if os.Geteuid() != 0 {
			if err := os.Chmod(candidate, 0500); err != nil {
				t.Fatal(err)
			}
			refuseLaunch("Permission denied")
			if err := os.Chmod(candidate, 0700); err != nil {
				t.Fatal(err)
			}
		}
		if output, err := runLaunch(executable); err != nil {
			t.Fatalf("retry private launch preparation: %s (%v)", output, err)
		}
		launchData := read(privateLaunch)
		if stat, err := os.Stat(privateLaunch); err != nil || stat.Mode().Perm() != 0600 {
			t.Fatalf("launch record mode: %v (%v)", stat, err)
		}
		if output, err := runLaunch(executable); err != nil || !bytes.Equal(read(privateLaunch), launchData) {
			t.Fatalf("retry after the launch record was committed: %s (%v)", output, err)
		}
		if output, err := runLaunch("/usr/bin/true"); err == nil || !bytes.Contains(output, []byte("already exists")) || !bytes.Equal(read(privateLaunch), launchData) {
			t.Fatalf("launch record was replaced for a different executable: %s (%v)", output, err)
		}
		if entries, err := os.ReadDir(candidate); err != nil || len(entries) != 4 {
			t.Fatalf("launch preparation leaked temporary entries: %v (%v)", entries, err)
		}
		unchanged()
		// Go preflight reads the ordinary project-state record for the selected generation.
		if err := paths.SelectStagingGeneration(project, mode.DefaultName, candidate); err != nil {
			t.Fatal(err)
		}
		defer func() {
			if err := paths.SelectStagingGeneration(project, mode.DefaultName, root); err != nil {
				t.Error(err)
			}
			if err := paths.WriteAtomic(live, beforeRecord, 0600); err != nil {
				t.Error(err)
			}
			if err := os.Remove(liveLaunch); err != nil && !os.IsNotExist(err) {
				t.Error(err)
			}
		}()
		preflight := func(wantStale bool) {
			t.Helper()
			report, err := packsync.NewService().Preflight(t.Context(), project, packsync.PreflightOptions{WorkspaceRoot: project, Target: &target})
			if err != nil {
				t.Fatal(err)
			}
			stale := false
			for _, finding := range report.Findings {
				switch finding.Code {
				case "STAGING_INPUTS_STALE":
					stale = true
				case "STAGING_UNREADABLE", "STAGING_INPUTS_UNKNOWN", "STAGING_DRIFT", "STAGING_NOT_RECORDED":
					t.Fatalf("Go rejected prepared files: %+v", finding)
				}
			}
			if stale != wantStale || !bytes.Equal(beforePointer, read(pointer)) {
				t.Fatalf("Go preflight candidate stale = %t, want %t; pointer = %q", stale, wantStale, read(pointer))
			}
		}
		preflight(true)
		if err := paths.WriteAtomic(live, data, 0600); err != nil {
			t.Fatal(err)
		}
		preflight(false)
		digest, err := packsync.LaunchFingerprint(project, project, mode.DefaultName, target)
		if err != nil {
			t.Fatal(err)
		}
		if err := packsync.WriteLaunchDigest(project, mode.DefaultName, target, digest); err != nil {
			t.Fatal(err)
		}
		if want := read(liveLaunch); !bytes.Equal(launchData, want) {
			t.Fatalf("launch record differs from Go\nRust %s\nGo   %s", launchData, want)
		}
		if recording {
			var launch map[string]any
			if err := json.Unmarshal(launchData, &launch); err != nil {
				t.Fatal(err)
			}
			if launch["root"] != candidate || len(fmt.Sprint(launch["digest"])) != 64 {
				t.Fatalf("Go launch record did not bind the candidate: %s", launchData)
			}
			launch["root"], launch["digest"] = "$GENERATION", "$DIGEST"
			recordGoParity(t, "record-shape.json", []any{map[string]any{"launch": launch, "materialization_keys": []string{"digest"}}})
		}
		if err := paths.WriteAtomic(liveLaunch, launchData, 0600); err != nil {
			t.Fatal(err)
		}
		if got, found, err := packsync.ReadLaunchDigest(project, mode.DefaultName, target); err != nil || !found || got != digest {
			t.Fatalf("Go launch reader got %q, found %t (%v)", got, found, err)
		}
		if roots, err := packsync.RecordedStagingRoots(project, mode.DefaultName, target); err != nil || !slices.Contains(roots, candidate) {
			t.Fatalf("Go did not retain the launch generation: %v (%v)", roots, err)
		}
		// Drop the manual selection and let Go select the root from the launch record.
		if err := paths.SelectStagingGeneration(project, mode.DefaultName, root); err != nil {
			t.Fatal(err)
		}
		if _, skipped, err := packsync.NewService().SyncForLaunchOptions(t.Context(), project, goSync); err != nil || !skipped {
			t.Fatalf("Go did not reuse the prepared launch state: skipped %t (%v)", skipped, err)
		}
		if selected, err := paths.StagingRootForMode(project, mode.DefaultName); err != nil || selected != candidate || !bytes.Equal(beforePointer, read(pointer)) {
			t.Fatalf("Go warm launch selected %q (%v), pointer %q", selected, err, read(pointer))
		}
		assertOriginalLock()
	})

	t.Run("Claude bundle producer and launch reader", func(t *testing.T) {
		t.Setenv("AGENTPACK_HOME", goHome)
		t.Setenv("CLAUDE_CODE_PATH", "/usr/bin/true")
		for _, sample := range []struct{ name, keep string }{{"strip attribution", ""}, {"keep attribution", "YeS"}} {
			t.Run(sample.name, func(t *testing.T) {
				t.Setenv("AGENTPACK_KEEP_ATTRIBUTION", sample.keep)
				definition := t.TempDir()
				write(paths.LockPath(definition), string(original), 0644)
				if err := packsync.NewService().RestoreFrozenOptions(t.Context(), definition, goSync); err != nil {
					t.Fatal(err)
				}
				wantBundle, err := paths.StagingBundleDir(definition, mode.DefaultName, "plugins")
				if err != nil {
					t.Fatal(err)
				}
				projectStage, _, err := paths.StagingProjectDir(definition)
				if err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() { _ = paths.ReleaseStagingSelections(projectStage) })
				native := claude.New()
				launch := harness.LaunchContext{ProjectRoot: definition, WorkspaceRoot: definition, Mode: mode.ImplicitEffective(), Arguments: []string{"fixture"}}
				goCommand, release, err := native.Launch(launch)
				if err != nil {
					t.Fatal(err)
				}
				defer release()
				candidate, err := paths.BeginStagingGeneration(definition, mode.DefaultName)
				if err != nil {
					t.Fatal(err)
				}
				defer candidate.Abort()
				bundle := filepath.Join(candidate.Root(), "plugins", paths.StagedAgentpackBundleName)
				if err := os.Mkdir(filepath.Dir(bundle), 0700); err != nil {
					t.Fatal(err)
				}
				command := func() ([]byte, error) {
					return exec.CommandContext(t.Context(), binary, "pm", "frozen-sync", "--claude-bundle", definition, bundle).CombinedOutput()
				}
				output, err := command()
				var report struct{ BundleDigest string }
				if err != nil || json.Unmarshal(output, &report) != nil {
					t.Fatalf("build unpublished Claude bundle: %s (%v)", output, err)
				}
				for _, name := range []string{"agentpack-settings.json", ".claude-plugin/plugin.json"} {
					want, goErr := os.ReadFile(filepath.Join(wantBundle, name))
					got, rustErr := os.ReadFile(filepath.Join(bundle, name))
					if goErr != nil || rustErr != nil || !bytes.Equal(got, want) {
						t.Fatalf("%s differs from Go: got %s (%v), want %s (%v)", name, got, rustErr, want, goErr)
					}
				}
				if digest, err := cache.TreeDigest(bundle); err != nil || digest != report.BundleDigest {
					t.Fatalf("Claude bundle digest = %q (%v), want %q", digest, err, report.BundleDigest)
				}
				if err := native.Check(harness.StageContext{ProjectRoot: definition, WorkspaceRoot: definition, Mode: launch.Mode}); err != nil {
					t.Fatal(err)
				}
				rustCommand, release, err := native.Launch(launch)
				if err != nil {
					t.Fatal(err)
				}
				defer release()
				index := slices.Index(goCommand.Args, wantBundle)
				if index < 0 {
					t.Fatalf("Go launch omitted its bundle: %v", goCommand.Args)
				}
				goCommand.Args[index] = bundle
				if !slices.Equal(rustCommand.Args, goCommand.Args) {
					t.Fatalf("Go reader launch arguments differ: got %v, want %v", rustCommand.Args, goCommand.Args)
				}
				if recording {
					argv := make([]string, len(goCommand.Args))
					normalize := strings.NewReplacer(bundle, "$BUNDLE", definition, "$ROOT/project")
					for i, arg := range goCommand.Args {
						argv[i] = normalize.Replace(arg)
					}
					recordGoParity(t, "bundle.json", []any{map[string]any{"keep": sample.keep, "digest": report.BundleDigest, "argv": argv}})
					recordGoParity(t, "files.json", captureStagingReplayTree(t, wantBundle, "bundle", normalize))
				}
				active, closeLease, err := paths.LeaseStagingRoot(definition, mode.DefaultName, "")
				if err != nil || closeLease == nil || filepath.Join(active, "plugins", paths.StagedAgentpackBundleName) != wantBundle {
					t.Fatalf("Rust bundle changed the active Go generation: %q (%v)", active, err)
				}
				defer closeLease()
				if out, err := command(); err == nil || !bytes.Contains(out, []byte("output directory already exists")) {
					t.Fatalf("bundle replaced an existing destination: %s (%v)", out, err)
				}
			})
		}
	})

	t.Run("tampered disabled entry", func(t *testing.T) {
		file := filepath.Join(rustHome, "cache", lock.Packages[0].CacheKey, "SKILL.md")
		prior, err := os.ReadFile(file)
		if err != nil {
			t.Fatal(err)
		}
		write(file, "tampered", 0644)
		t.Cleanup(func() { write(file, string(prior), 0644) })
		path := newOutput()
		out, code := run(binary, path)
		if code != 1 || !bytes.Contains(out, []byte(lock.Packages[0].ContentHash)) || !bytes.Contains(out, []byte("got sha256-tree-v2:")) {
			t.Fatalf("tampered cache exited %d: %s", code, out)
		}
		assertNoOutput(path)
		assertOriginalLock()
	})

	t.Run("changed local restore", func(t *testing.T) {
		file := filepath.Join(sources["restore"], "bin", "run")
		prior, err := os.ReadFile(file)
		if err != nil {
			t.Fatal(err)
		}
		write(file, "#!/bin/sh\nexit 1\n", 0751)
		t.Cleanup(func() { write(file, string(prior), 0751) })
		path := newOutput()
		out, code := run(binary, path)
		if code != 1 || !bytes.Contains(out, []byte(lock.Packages[1].ContentHash)) || !bytes.Contains(out, []byte("got sha256-tree-v2:")) {
			t.Fatalf("changed local restore exited %d: %s", code, out)
		}
		assertNoOutput(path)
		assertOriginalLock()
	})

	t.Run("pin check precedes cache access", func(t *testing.T) {
		wrong := lock
		wrong.Packages = append([]lockfile.Package(nil), lock.Packages...)
		entry := &wrong.Packages[2]
		entry.Owner, entry.Repo, entry.URL = "acme", "repo", "https://github.com/acme/repo"
		entry.CacheKey = cache.ComputeKey(githubsource.NormalizedIdentity(githubsource.Source{Owner: entry.Owner, Repo: entry.Repo}, entry.Commit))
		entry.Commit = strings.Repeat("a", 40)
		if err := wrong.Save(project); err != nil {
			t.Fatal(err)
		}
		if recording {
			recordFrozenInputs(t, project, rustHome, keySources, nil)
		}
		t.Cleanup(func() { write(lockPath, string(original), 0644) })
		file := filepath.Join(rustHome, "cache", lock.Packages[0].CacheKey, "SKILL.md")
		prior, err := os.ReadFile(file)
		if err != nil {
			t.Fatal(err)
		}
		write(file, "tampered", 0644)
		t.Cleanup(func() { write(file, string(prior), 0644) })
		path := newOutput()
		out, code := run(binary, path)
		if code != 1 || !bytes.Contains(out, []byte("has cache_key")) {
			t.Fatalf("pin mismatch exited %d: %s", code, out)
		}
		assertNoOutput(path)
	})

	t.Run("quoted lock key", func(t *testing.T) {
		quoted := strings.Replace(string(original), "lockfile_version", "'lockfile_version'", 1)
		write(lockPath, quoted, 0644)
		t.Cleanup(func() { write(lockPath, string(original), 0644) })
		if _, err := lockfile.Load(project); err != nil {
			t.Fatalf("Go could not read the quoted lock key: %v", err)
		}
		path := newOutput()
		if out, code := run(binary, path); code != 0 {
			t.Fatalf("quoted lock key exited %d: %s", code, out)
		}
		if digest, err := cache.TreeDigest(path); err != nil || digest != receipt.StageDigest {
			t.Fatalf("quoted lock staged digest %q, want %q (%v)", digest, receipt.StageDigest, err)
		}
		if saved, err := os.ReadFile(lockPath); err != nil || string(saved) != quoted {
			t.Fatalf("quoted lock changed during staging (%v)", err)
		}
	})

	t.Run("malformed content hash", func(t *testing.T) {
		write(lockPath, strings.Replace(string(original), lock.Packages[0].ContentHash, "", 1), 0644)
		t.Cleanup(func() { write(lockPath, string(original), 0644) })
		path := newOutput()
		out, code := run(binary, path)
		if code != 1 || !bytes.Contains(out, []byte("invalid content_hash")) {
			t.Fatalf("malformed hash exited %d: %s", code, out)
		}
		assertNoOutput(path)
	})

	t.Run("destination already exists", func(t *testing.T) {
		if out, code := run(binary, destination); code != 1 || !bytes.Contains(out, []byte("already exists")) {
			t.Fatalf("existing destination exited %d: %s", code, out)
		}
		after, err := cache.TreeDigest(destination)
		if err != nil || after != receipt.StageDigest {
			t.Fatalf("existing stage changed: %s, %v", after, err)
		}
	})

	t.Run("older pinned capability", func(t *testing.T) {
		legacy := os.Getenv("AGENTPACK_RUST_PM_LEGACY")
		if legacy == "" {
			t.Skip("set AGENTPACK_RUST_PM_LEGACY to PM v0.1.2")
		}
		older := installFrozenHost(t, host, legacy)
		path := newOutput()
		out, code := run(older, path)
		if code != 2 || !bytes.Contains(out, []byte("pinned PM lacks")) {
			t.Fatalf("older library exited %d: %s", code, out)
		}
		assertNoOutput(path)
	})
	t.Run("pinned v0.1.3 projection", func(t *testing.T) {
		legacy := os.Getenv("AGENTPACK_RUST_PM_013")
		if legacy == "" {
			t.Skip("set AGENTPACK_RUST_PM_013 to PM v0.1.3")
		}
		older := installFrozenHost(t, host, legacy)
		path := newOutput()
		if out, code := run(older, path); code != 0 {
			t.Fatalf("PM v0.1.3 exited %d: %s", code, out)
		}
		if digest, err := cache.TreeDigest(path); err != nil || digest != receipt.StageDigest {
			t.Fatalf("PM v0.1.3 staged digest %q, want %q (%v)", digest, receipt.StageDigest, err)
		}
		assertOriginalLock()
		write(lockPath, strings.Replace(string(original), "lockfile_version", "'lockfile_version'", 1), 0644)
		t.Cleanup(func() { write(lockPath, string(original), 0644) })
		path = newOutput()
		if out, code := run(older, path); code != 2 || !bytes.Contains(out, []byte("full TOML decoder")) {
			t.Fatalf("PM v0.1.3 quoted lock key exited %d: %s", code, out)
		}
		assertNoOutput(path)
	})
}

func installFrozenHost(t *testing.T, host, library string) string {
	t.Helper()
	root := t.TempDir()
	binary := filepath.Join(root, "ap-host")
	copyParityFile(t, host, binary, 0700)
	libraryDir := filepath.Join(root, "agentpack-libs", "pm", "0.1.0")
	if err := os.MkdirAll(libraryDir, 0700); err != nil {
		t.Fatal(err)
	}
	data := copyParityFile(t, library, filepath.Join(libraryDir, rustParityLibraryName("pm")), 0700)
	pin := fmt.Sprintf("{\"abi_major\":1,\"libraries\":[{\"name\":\"pm\",\"version\":\"0.1.0\",\"sha256\":{\"%s/%s\":\"%x\"}}]}", runtime.GOOS, runtime.GOARCH, sha256.Sum256(data))
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	return binary
}

func TestRustStagingOrphansGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the candidate PM dylib")
	}
	t.Setenv("AGENTPACK_LIB_PM", library)
	t.Setenv("OPENCODE_PATH", filepath.Join(t.TempDir(), "unavailable-opencode"))
	rust := installFrozenHost(t, host, library)
	for _, target := range []string{"claude", "codex", "cursor", "opencode", "agy", "grok", "omp"} {
		variable := "AGENTPACK_RUST_" + strings.ToUpper(target)
		library := os.Getenv(variable)
		if library == "" {
			t.Skipf("set %s to the candidate harness library", variable)
		}
		appendLaunchLibrary(t, rust, "harness_"+target, library)
	}
	goHost := CompiledGoCLI(t)
	run := func(t *testing.T, binary string) []map[string]bool {
		t.Helper()
		// Darwin needs a one-character /tmp leaf for the Codex control socket.
		var root string
		for _, name := range "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ" {
			candidate := filepath.Join("/tmp", string(name))
			if err := os.Mkdir(candidate, 0700); err == nil {
				t.Cleanup(func() { _ = os.RemoveAll(candidate) })
				var err error
				root, err = filepath.EvalSymlinks(candidate)
				if err != nil {
					t.Fatal(err)
				}
				break
			} else if !os.IsExist(err) {
				t.Fatal(err)
			}
		}
		if root == "" {
			t.Fatal("could not reserve a short temporary directory")
		}
		t.Setenv("AGENTPACK_STAGING_ROOT", root)
		t.Setenv("AGENTPACK_TEST_HOME", root)
		t.Setenv("AGENTPACK_HOME", t.TempDir())
		t.Setenv("TMPDIR", filepath.Join(root, "tmp"))
		project := filepath.Join(root, "live")
		if err := os.Mkdir(project, 0700); err != nil {
			t.Fatal(err)
		}
		if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
			t.Fatal(err)
		}
		if _, err := lockfile.EmptyForProject(project).SaveBytes(project); err != nil {
			t.Fatal(err)
		}
		gone := filepath.Join(root, "deleted")
		temporary, homes := os.TempDir(), codex.HomesBase()
		if homes != filepath.Join(root, "ap-c") {
			t.Fatalf("Codex homes must be inside the fixture, got %s", homes)
		}
		makeDirectory := func(parent, name, project string) string {
			t.Helper()
			path := filepath.Join(parent, name)
			if err := os.MkdirAll(filepath.Join(path, "modes"), 0700); err != nil {
				t.Fatal(err)
			}
			if project != "" {
				if err := os.WriteFile(filepath.Join(path, ".agentpack-project"), []byte(project+"\n"), 0600); err != nil {
					t.Fatal(err)
				}
			}
			return path
		}
		samples := map[string]string{
			"missing_stage": makeDirectory(temporary, "agentpack-0000000000000001", gone),
			"missing_codex": makeDirectory(homes, "0000000000000001", gone),
			"live":          makeDirectory(temporary, "agentpack-0000000000000002", project),
			"unmarked":      makeDirectory(temporary, "agentpack-0000000000000003", ""),
			"relative":      makeDirectory(temporary, "agentpack-0000000000000004", "deleted"),
			"unrelated":     makeDirectory(temporary, "unrelated", gone),
			"leased_stage":  makeDirectory(temporary, "agentpack-0000000000000005", gone),
			"leased_codex":  makeDirectory(homes, "0000000000000005", gone),
		}
		var leases []*flock.Flock
		for _, name := range []string{"leased_stage", "leased_codex"} {
			lease := flock.New(filepath.Join(samples[name], "modes", "generation.lease"))
			if err := lease.RLock(); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = lease.Unlock() })
			leases = append(leases, lease)
		}
		stage, _, err := paths.StagingProjectDir(project)
		if err != nil {
			t.Fatal(err)
		}
		codexHome, err := codex.ProjectHomes(project)
		if err != nil {
			t.Fatal(err)
		}
		// Stage and Codex project markers are independent of their mode generations.
		if err := os.Mkdir(codexHome, 0700); err != nil {
			t.Fatal(err)
		}
		observe := func() map[string]bool {
			result := make(map[string]bool)
			for label, path := range samples {
				if _, err := os.Stat(path); err != nil && !os.IsNotExist(err) {
					t.Fatal(err)
				} else {
					result[label] = err == nil
				}
			}
			for label, path := range map[string]string{"stage_marked": stage, "codex_marked": codexHome} {
				data, err := os.ReadFile(filepath.Join(path, ".agentpack-project"))
				result[label] = err == nil && string(data) == project+"\n"
			}
			return result
		}
		sync := func() {
			t.Helper()
			command := exec.CommandContext(t.Context(), binary, "sync")
			command.Dir = project
			if output, err := command.CombinedOutput(); err != nil {
				t.Fatalf("sync: %v\n%s", err, output)
			}
		}
		sync()
		first := observe()
		for _, lease := range leases {
			if err := lease.Unlock(); err != nil {
				t.Fatal(err)
			}
		}
		sync()
		if binary == goHost {
			var inputs [][2]string
			for _, name := range []string{"agentpack.toml", "pack.lock"} {
				data, err := os.ReadFile(filepath.Join(project, name))
				if err != nil {
					t.Fatal(err)
				}
				inputs = append(inputs, [2]string{name, string(data)})
			}
			recordGoParity(t, "definition.json", inputs)
		}
		return []map[string]bool{first, observe()}
	}
	want := run(t, goHost)
	for name, keep := range want[0] {
		if keep == strings.HasPrefix(name, "missing_") {
			t.Fatalf("Go stage %s exists/marked = %v", name, keep)
		}
	}
	if want[1]["leased_stage"] || want[1]["leased_codex"] {
		t.Fatalf("Go kept released leases: %v", want[1])
	}
	recordGoParity(t, "sweep.json", want)
	if got := run(t, rust); !reflect.DeepEqual(got, want) {
		t.Fatalf("Rust sweep = %v, Go = %v", got, want)
	}
}
