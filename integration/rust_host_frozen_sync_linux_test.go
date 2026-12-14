package integration

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	githubsource "github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
	packsync "github.com/olegpustovit/agentpack/internal/sync"
)

func TestRustFrozenSyncGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the candidate PM dylib")
	}
	binary := installFrozenHost(t, host, library)
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("HOME", t.TempDir())
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	goHome := os.Getenv("AGENTPACK_HOME")
	project, rustHome := t.TempDir(), t.TempDir()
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
	if _, err := os.Stat(filepath.Join(rustHome, "cache", lock.Packages[1].CacheKey)); !os.IsNotExist(err) {
		t.Fatalf("private restore changed the shared cache: %v", err)
	}
	assertOriginalLock()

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

	t.Run("unsupported lock syntax", func(t *testing.T) {
		write(lockPath, strings.Replace(string(original), "lockfile_version", "'lockfile_version'", 1), 0644)
		t.Cleanup(func() { write(lockPath, string(original), 0644) })
		if _, err := lockfile.Load(project); err != nil {
			t.Fatalf("Go rejected fallback fixture: %v", err)
		}
		path := newOutput()
		out, code := run(binary, path)
		if code != 2 || !bytes.Contains(out, []byte("full TOML decoder")) {
			t.Fatalf("deferred TOML exited %d: %s", code, out)
		}
		assertNoOutput(path)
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
			t.Skip("set AGENTPACK_RUST_PM_LEGACY to an official older PM dylib")
		}
		older := installFrozenHost(t, host, legacy)
		path := newOutput()
		out, code := run(older, path)
		if code != 2 || !bytes.Contains(out, []byte("pinned PM lacks")) {
			t.Fatalf("older library exited %d: %s", code, out)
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
	pin := fmt.Sprintf("{\"abi_major\":1,\"libraries\":[{\"name\":\"pm\",\"version\":\"0.1.0\",\"sha256\":{\"linux/%s\":\"%x\"}}]}", runtime.GOARCH, sha256.Sum256(data))
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	return binary
}
