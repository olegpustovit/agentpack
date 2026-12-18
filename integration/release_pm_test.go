package integration

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	githubsource "github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestInstalledReleasePMParity(t *testing.T) {
	binary := os.Getenv("AGENTPACK_RELEASE_AP")
	if binary == "" {
		t.Skip("set AGENTPACK_RELEASE_AP to an installed or extracted product binary")
	}
	trace := os.Getenv("AGENTPACK_TRACE_PM_LOADER") == "1" // glibc hosts
	t.Setenv("AGENTPACK_IMPL_PM", "go")                    // Reference digests run in this process.
	home, project := t.TempDir(), t.TempDir()
	if installed := os.Getenv("AGENTPACK_TEST_INSTALLED_PM_HOME"); installed != "" {
		if err := os.CopyFS(filepath.Join(home, "agentpack-libs"), os.DirFS(filepath.Join(installed, "agentpack-libs"))); err != nil {
			t.Fatal(err)
		}
		pin, err := os.ReadFile(filepath.Join(installed, "libs.lock"))
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(home, "libs.lock"), pin, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	const commit = "1111111111111111111111111111111111111111"
	source := githubsource.Source{Owner: "acme", Repo: "parity", Path: "demo"}
	key := cache.ComputeKey(githubsource.NormalizedIdentity(source, commit))
	entry := filepath.Join(home, "cache", key)
	if err := os.MkdirAll(entry, 0o755); err != nil {
		t.Fatal(err)
	}
	write := func(path, contents string) {
		t.Helper()
		if err := os.WriteFile(path, []byte(contents), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	skill := filepath.Join(entry, "SKILL.md")
	const good = "---\nname: demo\ndescription: Parity fixture\n---\n"
	write(skill, good)
	script := filepath.Join(entry, "run.sh")
	write(script, "#!/bin/sh\nexit 0\n")
	if err := paths.PackageFileMode(script, 0o755); err != nil {
		t.Fatal(err)
	}
	expected, err := cache.TreeDigest(entry)
	if err != nil {
		t.Fatal(err)
	}
	lock := lockfile.PackLock{Packages: []lockfile.Package{{
		Module: "github.com/acme/parity/demo", Kind: lockfile.PackageSkill,
		URL: "https://github.com/acme/parity", Owner: source.Owner, Repo: source.Repo,
		Path: source.Path, Commit: commit, CacheKey: key, ContentHash: expected,
	}}}
	lockBytes, err := lock.Encode()
	if err != nil {
		t.Fatal(err)
	}
	write(filepath.Join(project, "pack.lock"), string(lockBytes))

	run := func(implementation, flag string, wantFailure bool) string {
		t.Helper()
		cmd := exec.CommandContext(t.Context(), binary, "sync", flag)
		cmd.Dir = project
		cmd.Env = slices.DeleteFunc(os.Environ(), func(variable string) bool {
			variable = strings.ToUpper(variable)
			return strings.HasPrefix(variable, "AGENTPACK_") || strings.HasPrefix(variable, "LD_DEBUG")
		})
		cmd.Env = append(cmd.Env, "AGENTPACK_HOME="+home, "AGENTPACK_STAGING_ROOT="+filepath.Join(home, "stage"), "AGENTPACK_IMPL_PM="+implementation)
		if trace {
			cmd.Env = append(cmd.Env, "LD_DEBUG=files")
		}
		var stderr bytes.Buffer
		cmd.Stderr = &stderr
		stdout, err := cmd.Output()
		if (err != nil) != wantFailure {
			t.Fatalf("sync %s (%q): %v\n%s\n%s", flag, implementation, err, stdout, stderr.String())
		}
		if trace {
			loaded := false
			for _, line := range strings.Split(stderr.String(), "\n") {
				loaded = loaded || strings.Contains(line, "calling init:") && strings.Contains(line, "/libap_pm.so")
			}
			if loaded != (implementation != "go") {
				t.Fatalf("PM loaded=%t in %q mode, want native only", loaded, implementation)
			}
		}
		return stderr.String()
	}

	// Full sync publishes once. The two verify-only runs then read that same tree.
	run("", "--quiet", false)
	run("", "--verify-only", false)
	run("go", "--verify-only", false)
	checkMismatch := func() {
		t.Helper()
		actual, err := cache.TreeDigest(entry)
		if err != nil || actual == expected {
			t.Fatalf("Go digest after change = %q, %v; want mismatch with %q", actual, err, expected)
		}
		for _, implementation := range []string{"", "go"} {
			output := run(implementation, "--verify-only", true)
			for _, part := range []string{lock.Packages[0].Module, expected, actual} {
				if !strings.Contains(output, part) {
					t.Fatalf("cache mismatch is missing %q in %q mode", part, implementation)
				}
			}
		}
		t.Logf("PM and Go agreed on the cache mismatch (expected %s, actual %s)", expected, actual)
	}
	if err := paths.PackageFileMode(script, 0o644); err != nil {
		t.Fatal(err)
	}
	checkMismatch()
	if err := paths.PackageFileMode(script, 0o755); err != nil {
		t.Fatal(err)
	}
	write(skill, good+"edited\n")
	checkMismatch()
}
