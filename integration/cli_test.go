package integration_test

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/harness/codex"
	"github.com/olegpustovit/agentpack/internal/paths"
)

var agentpackBinary string

func TestMain(m *testing.M) {
	paths.ClearGitLocalEnv()
	// Fixture subprocesses rerun this binary for one test and do not use the CLI build.
	if os.Getenv("AGENTPACK_TEST_RUST_LIFECYCLE_GO_HOME") != "" || os.Getenv("AGENTPACK_TEST_MCP_STDIO") != "" {
		os.Exit(paths.RunIsolated(m))
	}
	_, source, _, _ := runtime.Caller(0)
	repositoryRoot := filepath.Dir(filepath.Dir(source))
	buildRoot, err := os.MkdirTemp("", "agentpack-integration-")
	if err != nil {
		panic(err)
	}
	agentpackBinary = filepath.Join(buildRoot, "agentpack")
	if runtime.GOOS == "windows" {
		agentpackBinary += ".exe"
	}
	command := exec.Command("go", "build", "-tags", "agentpack_integration", "-o", agentpackBinary, "./cmd/agentpack")
	command.Dir = repositoryRoot
	if output, err := command.CombinedOutput(); err != nil {
		_ = os.RemoveAll(buildRoot)
		panic(string(output) + err.Error())
	}
	// The internal parity tests use this same binary for the tagged Go entrypoint.
	if err := os.Setenv("AGENTPACK_TEST_GO_ENTRYPOINT", agentpackBinary); err != nil {
		panic(err)
	}
	// os.Exit skips deferred calls, so the build directory is removed first.
	code := paths.RunIsolated(m)
	_ = os.RemoveAll(buildRoot)
	os.Exit(code)
}

func TestCompiledCLIHelpAndVersion(t *testing.T) {
	result := runCLI(t, t.TempDir(), "--version")
	if result.err != nil || strings.TrimSpace(result.stdout) != "agentpack "+cli.Version {
		t.Fatalf("--version: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	result = runCLI(t, t.TempDir(), "mode", "--help")
	if result.err != nil || !strings.Contains(result.stdout, "create") || strings.Contains(result.stdout, "tui") {
		t.Fatalf("mode --help: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	result = runCLI(t, t.TempDir(), "--help")
	if result.err != nil || !strings.Contains(result.stdout, "COMMANDS") || !strings.Contains(result.stdout, "completion") {
		t.Fatalf("rendered help: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
}

func TestCompiledCLIInitAndRefusesOverwrite(t *testing.T) {
	project := t.TempDir()
	result := runCLI(t, project, "--project-root", project, "init", "--name", "demo", "--version", "1.2.3")
	if result.err != nil {
		t.Fatalf("init: stderr=%q err=%v", result.stderr, result.err)
	}
	manifest := readFile(t, filepath.Join(project, "agentpack.toml"))
	if !strings.Contains(manifest, "name = \"demo\"") || !strings.Contains(manifest, "version = \"1.2.3\"") {
		t.Fatalf("manifest=%q", manifest)
	}
	if _, err := os.Stat(filepath.Join(project, "pack.lock")); err != nil {
		t.Fatal(err)
	}
	result = runCLI(t, project, "--project-root", project, "init")
	if result.err == nil || !strings.Contains(result.stderr, "agentpack.toml") {
		t.Fatalf("second init: stderr=%q err=%v", result.stderr, result.err)
	}
}

func TestCompiledCLIAddLocalDependencyFromWorkingDirectory(t *testing.T) {
	project := t.TempDir()
	skill := filepath.Join(project, "local-skill")
	if err := os.Mkdir(skill, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(skill, "SKILL.md"), []byte("# Local skill\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	result := runCLI(t, project, "add", "local-skill")
	if result.err != nil {
		t.Fatalf("add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	manifest := readFile(t, filepath.Join(project, "agentpack.toml"))
	if !strings.Contains(manifest, "local-skill = { path = \"local-skill\" }") {
		t.Fatalf("manifest=%q", manifest)
	}
	lock := readFile(t, filepath.Join(project, "pack.lock"))
	if !strings.Contains(lock, "lockfile_version = 3") || !strings.Contains(lock, "content_hash = 'sha256-tree-v2:") || !(strings.Contains(lock, "module = \"local-skill\"") || strings.Contains(lock, "module = 'local-skill'")) {
		t.Fatalf("lock=%q", lock)
	}
}

func TestCompiledCLISyncRejectsUnknownModeCapability(t *testing.T) {
	project := t.TempDir()
	result := runCLI(t, project, "init")
	if result.err != nil {
		t.Fatalf("init: stderr=%q err=%v", result.stderr, result.err)
	}
	writeFile(t, filepath.Join(project, "agentpack.toml"), "name = \"demo\"\nversion = \"0.0.1\"\n\n[dependencies]\n\n[modes.default]\nbase = \"all\"\ndisable = [\"mcp:missing\"]\n")
	result = runCLI(t, project, "sync", "--dry-run")
	if result.err == nil || !strings.Contains(result.stderr, "unknown MCP selector target") {
		t.Fatalf("sync: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
}

func TestCompiledCLISyncStagesLocalSkillForEveryHarness(t *testing.T) {
	project := t.TempDir()
	skill := filepath.Join(project, "portable-skill")
	if err := os.Mkdir(skill, 0o755); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(skill, "SKILL.md"), "---\nname: portable-skill\ndescription: portable fixture\n---\n\n# Portable\n")
	projectSkill := filepath.Join(project, ".agents", "skills", "project-local", "SKILL.md")
	if err := os.MkdirAll(filepath.Dir(projectSkill), 0o755); err != nil {
		t.Fatal(err)
	}
	writeFile(t, projectSkill, "---\nname: project-local\ndescription: native project fixture\n---\n\n# Project local\n")
	if result := runCLI(t, project, "init"); result.err != nil {
		t.Fatalf("init: stderr=%q err=%v", result.stderr, result.err)
	}
	if result := runCLI(t, project, "add", "portable-skill"); result.err != nil {
		t.Fatalf("add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if result := runCLI(t, project, "sync"); result.err != nil {
		t.Fatalf("sync: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	root := stagedModeRoot(t, project)
	codexHome := stagedCodexHome(t, project, project)
	for _, relative := range []string{
		"plugins/agentpack-bundle/skills/portable-skill/SKILL.md",
		"opencode/skills/portable-skill/SKILL.md",
		"cursor/agentpack-bundle/skills/portable-skill/SKILL.md",
		"grok/agentpack-bundle/skills/portable-skill/SKILL.md",
		"agy/agentpack-bundle/skills/portable-skill/SKILL.md",
	} {
		if _, err := os.Stat(filepath.Join(root, filepath.FromSlash(relative))); err != nil {
			t.Errorf("%s: %v", relative, err)
		}
	}
	if _, err := os.Stat(filepath.Join(codexHome, "skills", "portable-skill", "SKILL.md")); err != nil {
		t.Errorf("Codex portable skill: %v", err)
	}
	if _, err := os.Stat(filepath.Join(project, "_agentpack", "cache", "index.db")); err != nil {
		t.Errorf("documented cache index path: %v", err)
	}
	if _, err := os.Stat(filepath.Join(root, "plugins", "agentpack-bundle", "skills", "project-local", "SKILL.md")); err != nil {
		t.Errorf("Claude project skill: %v", err)
	}
	if _, err := os.Stat(filepath.Join(codexHome, "skills", "project-local", "SKILL.md")); !os.IsNotExist(err) {
		t.Errorf("project skill duplicated into Codex home: %v", err)
	}
}

func TestCompiledCLIGrokInspectRegistersBundleSkill(t *testing.T) {
	if _, err := exec.LookPath("grok"); err != nil {
		t.Skip("grok is not installed")
	}
	project := t.TempDir()
	skill := filepath.Join(project, "portable-skill")
	if err := os.Mkdir(skill, 0o755); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(skill, "SKILL.md"), "---\nname: portable-skill\ndescription: portable fixture\n---\n\n# Portable\n")
	if result := runCLI(t, project, "init"); result.err != nil {
		t.Fatalf("init: stderr=%q err=%v", result.stderr, result.err)
	}
	if result := runCLI(t, project, "add", "portable-skill"); result.err != nil {
		t.Fatalf("add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if result := runCLI(t, project, "sync"); result.err != nil {
		t.Fatalf("sync: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	home, err := filepath.Glob(filepath.Join(project, "_agentpack", "projects", "*", "grok-homes", "default", filepath.Base(stagedModeRoot(t, project))))
	if err != nil || len(home) != 1 {
		t.Fatalf("grok home: %v %v", home, err)
	}
	bundle := filepath.Join(stagedModeRoot(t, project), "grok", "agentpack-bundle")
	target, err := os.Readlink(filepath.Join(home[0], "plugins", "agentpack-bundle"))
	if err != nil || target != bundle {
		t.Fatalf("plugin link target=%q err=%v", target, err)
	}
	command := exec.Command("grok", "inspect", "--json")
	command.Dir = project
	command.Env = append(os.Environ(), "GROK_HOME="+home[0])
	output, err := command.Output()
	if err != nil {
		t.Fatalf("grok inspect: %v", err)
	}
	var discovered struct {
		Skills []struct {
			Name   string `json:"name"`
			Source struct {
				Type string `json:"type"`
			} `json:"source"`
		} `json:"skills"`
		Plugins []struct {
			Name    string `json:"name"`
			Enabled bool   `json:"enabled"`
		} `json:"plugins"`
	}
	if err := json.Unmarshal(output, &discovered); err != nil {
		t.Fatal(err)
	}
	registered := false
	for _, skill := range discovered.Skills {
		if skill.Name == "portable-skill" && skill.Source.Type == "plugin" {
			registered = true
		}
	}
	enabled := false
	for _, plugin := range discovered.Plugins {
		if plugin.Name == "agentpack-bundle" && plugin.Enabled {
			enabled = true
		}
	}
	if !registered || !enabled {
		t.Fatalf("registered=%v enabled=%v", registered, enabled)
	}
}

func TestCompiledCLILaunchesFromNestedRustV2Project(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("fake POSIX harness executable")
	}
	project := t.TempDir()
	writeFile(t, filepath.Join(project, "agentpack.toml"), "name = \"real-project\"\nversion = \"0.0.1\"\n\n[dependencies]\n")
	writeFile(t, filepath.Join(project, "pack.lock"), "lockfile_version = 2\n\n[meta]\nname = \"real-project\"\nversion = \"0.0.1\"\n")
	nested := filepath.Join(project, "apps", "web", "src")
	if err := os.MkdirAll(nested, 0o755); err != nil {
		t.Fatal(err)
	}
	fakeCodex := filepath.Join(project, "fake-codex")
	writeFile(t, fakeCodex, "#!/bin/sh\nexit 0\n")
	if err := os.Chmod(fakeCodex, 0o755); err != nil {
		t.Fatal(err)
	}

	result := runCLIWithEnv(t, nested, []string{"codex", "--mode", "default", "--yolo", "--", "--debug", "passthrough"}, "CODEX_PATH="+fakeCodex)
	if result.err != nil {
		t.Fatalf("nested Rust-v2 launch: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if _, err := os.Stat(filepath.Join(stagedCodexHome(t, project, nested), "config.toml")); err != nil {
		t.Fatalf("staging was not rooted at ancestor project: %v", err)
	}
}

func TestCompiledCLIRefusesTamperedCacheUntilRepaired(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("fake POSIX harness executable")
	}
	project := t.TempDir()
	skill := filepath.Join(project, "local-skill")
	if err := os.Mkdir(skill, 0o755); err != nil {
		t.Fatal(err)
	}
	body := "---\nname: local-skill\ndescription: fixture\n---\n\n# Local\n"
	writeFile(t, filepath.Join(skill, "SKILL.md"), body)
	if result := runCLI(t, project, "add", "local-skill"); result.err != nil {
		t.Fatalf("add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	// With no dependencies in the manifest the lock is authoritative, so sync
	// uses the cache entry instead of copying the path dependency again.
	writeFile(t, filepath.Join(project, "agentpack.toml"), "name = \"demo\"\nversion = \"0.0.1\"\n\n[dependencies]\n")
	launched := filepath.Join(project, "launched")
	fakeCodex := filepath.Join(project, "fake-codex")
	writeFile(t, fakeCodex, "#!/bin/sh\ntouch \""+launched+"\"\n")
	if err := os.Chmod(fakeCodex, 0o755); err != nil {
		t.Fatal(err)
	}
	if result := runCLIWithEnv(t, project, []string{"codex"}, "CODEX_PATH="+fakeCodex); result.err != nil {
		t.Fatalf("launch: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if err := os.Remove(launched); err != nil {
		t.Fatalf("harness did not start before tampering: %v", err)
	}
	staged := filepath.Join(stagedCodexHome(t, project, project), "skills", "local-skill", "SKILL.md")
	entries, err := filepath.Glob(filepath.Join(project, "_agentpack", "cache", "*", "SKILL.md"))
	if err != nil || len(entries) != 1 {
		t.Fatalf("cache entries = %v, %v", entries, err)
	}
	writeFile(t, entries[0], body+"TAMPER\n")

	for _, arguments := range [][]string{{"sync"}, {"sync", "--verify-only"}, {"codex"}} {
		result := runCLIWithEnv(t, project, arguments, "CODEX_PATH="+fakeCodex)
		if result.err == nil || !strings.Contains(result.stderr, "content hash mismatch: local-skill\n  expected  sha256-tree-v2:") || !strings.Contains(result.stderr, "\n  cache     "+filepath.Dir(entries[0])+"\n") || !strings.Contains(result.stderr, "\n  repair    agentpack sync --repair") {
			t.Fatalf("%v: stdout=%q stderr=%q err=%v", arguments, result.stdout, result.stderr, result.err)
		}
		if readFile(t, staged) != body || !strings.Contains(readFile(t, entries[0]), "TAMPER") {
			t.Fatalf("%v changed staging or the cache", arguments)
		}
	}
	if _, err := os.Stat(launched); !os.IsNotExist(err) {
		t.Fatalf("harness was launched with a tampered cache: %v", err)
	}

	result := runCLI(t, project, "sync", "--repair")
	if result.err != nil || !strings.Contains(result.stderr, "warning: repaired local-skill") {
		t.Fatalf("repair: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if readFile(t, entries[0]) != body {
		t.Fatal("repair left the tampered file in the cache")
	}
	if result := runCLI(t, project, "--no-progress", "sync", "--verify-only"); result.err != nil || result.stderr != "" {
		t.Fatalf("verify after repair: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
}

func TestCompiledCLIRefusesInvalidContentHashWithoutRewritingTheLock(t *testing.T) {
	project := t.TempDir()
	skill := filepath.Join(project, "local-skill")
	if err := os.Mkdir(skill, 0o755); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(skill, "SKILL.md"), "---\nname: local-skill\ndescription: fixture\n---\n\n# Local\n")
	if result := runCLI(t, project, "add", "local-skill"); result.err != nil {
		t.Fatalf("add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	lockPath := filepath.Join(project, "pack.lock")
	good := readFile(t, lockPath)
	zeros := strings.Repeat("0", 64)
	for name, value := range map[string]string{"no algorithm prefix": "sha256-" + zeros, "empty": ""} {
		_, rest, found := strings.Cut(good, "content_hash = '")
		if !found {
			t.Fatalf("lock has no content_hash:\n%s", good)
		}
		original, _, _ := strings.Cut(rest, "'")
		tampered := strings.Replace(good, original, value, 1)
		writeFile(t, lockPath, tampered)
		for _, arguments := range [][]string{{"sync"}, {"sync", "--verify-only"}, {"lock"}} {
			result := runCLI(t, project, arguments...)
			if result.err == nil || !strings.Contains(result.stderr, "invalid content_hash in pack.lock: local-skill") || !strings.Contains(result.stderr, "expected  sha256-tree-v2:<64 lowercase hex digits>") {
				t.Fatalf("%s, %v: stdout=%q stderr=%q err=%v", name, arguments, result.stdout, result.stderr, result.err)
			}
			if readFile(t, lockPath) != tampered {
				t.Fatalf("%s, %v rewrote pack.lock:\n%s", name, arguments, readFile(t, lockPath))
			}
		}
	}
	// A hash from before execute bits were kept stages like an absent one.
	// This local package is copied again on every sync, which records v2, as
	// it would for an absent hash; GitHub pins are left alone (internal/sync).
	legacy := strings.Replace(good, "sha256-tree-v2:", "sha256-tree-v1:", 1)
	writeFile(t, lockPath, legacy)
	if result := runCLI(t, project, "sync"); result.err != nil {
		t.Fatalf("sync on a v1 lock: stderr=%q err=%v", result.stderr, result.err)
	}
	writeFile(t, lockPath, legacy)
	if result := runCLI(t, project, "lock"); result.err != nil || readFile(t, lockPath) != good {
		t.Fatalf("lock on a v1 lock: stderr=%q err=%v\n%s", result.stderr, result.err, readFile(t, lockPath))
	}
}

func TestCompiledCLIVerifyOnlyChecksStagedFilesAndSyncReportsReplacingThem(t *testing.T) {
	project := t.TempDir()
	skill := filepath.Join(project, "local-skill")
	if err := os.Mkdir(skill, 0o755); err != nil {
		t.Fatal(err)
	}
	body := "---\nname: local-skill\ndescription: fixture\n---\n\n# Local\n"
	writeFile(t, filepath.Join(skill, "SKILL.md"), body)
	if result := runCLI(t, project, "add", "local-skill"); result.err != nil {
		t.Fatalf("add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	// add stages nothing; a launch or sync does.
	if result := runCLI(t, project, "sync"); result.err != nil {
		t.Fatalf("sync: stderr=%q err=%v", result.stderr, result.err)
	}
	if result := runCLI(t, project, "--no-progress", "sync", "--verify-only"); result.err != nil || result.stderr != "" {
		t.Fatalf("verify of an untouched tree: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	staged := filepath.Join(stagedModeRoot(t, project), "plugins", "agentpack-bundle", "skills", "local-skill", "SKILL.md")
	extra := filepath.Join(filepath.Dir(staged), "extra.sh")
	writeFile(t, staged, body+"TAMPER\n")
	writeFile(t, extra, "TAMPER")
	result := runCLI(t, project, "sync", "--verify-only")
	if result.err == nil || !strings.Contains(result.stderr, "staged tree does not match the last sync\n") || !strings.Contains(result.stderr, "  modified  "+staged+"\n") || !strings.Contains(result.stderr, "  added     "+extra+"\n") {
		t.Fatalf("verify of a tampered tree: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if !strings.Contains(readFile(t, staged), "TAMPER") {
		t.Fatal("verify-only changed staging")
	}
	result = runCLI(t, project, "sync")
	if result.err != nil || !strings.Contains(result.stderr, "warning: 2 staged file(s) changed since the last sync and were replaced from the verified cache:") || !strings.Contains(result.stderr, "modified "+staged) || !strings.Contains(result.stderr, "added "+extra) {
		t.Fatalf("sync over a tampered tree: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	staged = filepath.Join(stagedModeRoot(t, project), "plugins", "agentpack-bundle", "skills", "local-skill", "SKILL.md")
	extra = filepath.Join(filepath.Dir(staged), "extra.sh")
	if _, err := os.Stat(extra); readFile(t, staged) != body || !os.IsNotExist(err) {
		t.Fatalf("staging after sync: %q, extra: %v", readFile(t, staged), err)
	}
	if result := runCLI(t, project, "--no-progress", "sync", "--verify-only"); result.err != nil || result.stderr != "" {
		t.Fatalf("verify after sync: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
}

func TestCompiledCLIPinsNPXServerAndRecordsUnpinnedOnlyWhenAllowed(t *testing.T) {
	registry := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		if request.URL.EscapedPath() != "/@playwright%2Fmcp/latest" {
			response.WriteHeader(http.StatusNotFound)
			return
		}
		_, _ = response.Write([]byte(`{"version":"0.0.41","dist":{"integrity":"sha512-fixture"}}`))
	}))
	defer registry.Close()
	project := t.TempDir()
	if result := runCLI(t, project, "init"); result.err != nil {
		t.Fatalf("init: stderr=%q err=%v", result.stderr, result.err)
	}
	add := []string{"mcp", "add", "playwright", "--command", "npx", "--", "-y", "@playwright/mcp@latest"}
	result := runCLIWithEnv(t, project, add, "NPM_CONFIG_REGISTRY="+registry.URL)
	if result.err != nil {
		t.Fatalf("mcp add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	lock := readFile(t, filepath.Join(project, "pack.lock"))
	for _, part := range []string{"lockfile_version = 3", "[[mcp_servers]]", "status = 'pinned'", "version = '0.0.41'", "integrity = 'sha512-fixture'", "requested = '@playwright/mcp@latest'"} {
		if !strings.Contains(lock, part) {
			t.Fatalf("pack.lock lacks %q:\n%s", part, lock)
		}
	}
	if result := runCLI(t, project, "sync"); result.err != nil {
		t.Fatalf("sync: stderr=%q err=%v", result.stderr, result.err)
	}
	staged := readFile(t, filepath.Join(stagedModeRoot(t, project), "plugins", "agentpack-bundle", ".mcp.json"))
	if !strings.Contains(staged, `"@playwright/mcp@0.0.41"`) || strings.Contains(staged, "@latest") {
		t.Fatalf("staged MCP config = %s", staged)
	}
	if result := runCLI(t, project, "mcp", "list"); result.err != nil || !strings.Contains(result.stdout, "[from manifest] (pinned @playwright/mcp@0.0.41)") {
		t.Fatalf("mcp list: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}

	registry.Close()
	offline := t.TempDir()
	if result := runCLI(t, offline, "init"); result.err != nil {
		t.Fatalf("init: stderr=%q err=%v", result.stderr, result.err)
	}
	before := readFile(t, filepath.Join(offline, "pack.lock"))
	result = runCLIWithEnv(t, offline, add, "NPM_CONFIG_REGISTRY="+registry.URL)
	if result.err == nil || !strings.Contains(result.stderr, `annot pin MCP server "playwright"`) || !strings.Contains(result.stderr, "to record this server as unpinned") {
		t.Fatalf("offline mcp add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if readFile(t, filepath.Join(offline, "pack.lock")) != before {
		t.Fatal("a failed pin rewrote pack.lock")
	}
	result = runCLIWithEnv(t, offline, []string{"lock", "--allow-unpinned-mcp"}, "NPM_CONFIG_REGISTRY="+registry.URL)
	lock = readFile(t, filepath.Join(offline, "pack.lock"))
	if result.err != nil || !strings.Contains(lock, "status = 'unpinned'") || !strings.Contains(lock, "allow_unpinned = true") {
		t.Fatalf("lock --allow-unpinned-mcp: stderr=%q err=%v\n%s", result.stderr, result.err, lock)
	}
	if result := runCLI(t, offline, "mcp", "list"); result.err != nil || !strings.Contains(result.stdout, "(unpinned)") {
		t.Fatalf("mcp list: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
}

func TestCompiledCLIExternalEnvDoesNotWriteCheckout(t *testing.T) {
	// One CLI cwd so AGENTPACK_HOME/_agentpack is shared across env init/bind/preflight.
	cwd := t.TempDir()
	project := filepath.Join(cwd, "project")
	checkout := filepath.Join(cwd, "checkout")
	if err := os.MkdirAll(project, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(checkout, 0o755); err != nil {
		t.Fatal(err)
	}
	if result := runCLI(t, cwd, "--project-root", project, "init", "--name", "team"); result.err != nil {
		t.Fatalf("init: stderr=%q err=%v", result.stderr, result.err)
	}
	if result := runCLI(t, cwd, "env", "init", "team", "--from", project); result.err != nil {
		t.Fatalf("env init: stderr=%q err=%v", result.stderr, result.err)
	}
	if result := runCLI(t, cwd, "env", "bind", "team", "--project", checkout); result.err != nil {
		t.Fatalf("env bind: stderr=%q err=%v", result.stderr, result.err)
	}
	entries, err := os.ReadDir(checkout)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 0 {
		t.Fatalf("checkout should stay empty, got %#v", names(entries))
	}
	result := runCLI(t, cwd, "--env", "team", "--workspace", checkout, "preflight", "--json", "--policy", "local")
	if result.err != nil {
		t.Fatalf("preflight: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if !strings.Contains(result.stdout, `"schema_version":1`) || !strings.Contains(result.stdout, `"phase":"preflight"`) {
		t.Fatalf("preflight json=%q", result.stdout)
	}
	entries, err = os.ReadDir(checkout)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 0 {
		t.Fatalf("preflight wrote checkout: %#v", names(entries))
	}
	bundle := filepath.Join(cwd, "team.bundle")
	if result := runCLI(t, cwd, "env", "export", bundle, "--from", "team"); result.err != nil {
		t.Fatalf("export: stderr=%q err=%v", result.stderr, result.err)
	}
	if result := runCLI(t, cwd, "--env", "no-such-env", "--workspace", checkout, "preflight"); result.err == nil {
		t.Fatal("invalid --env must fail")
	}
}

func names(entries []os.DirEntry) []string {
	out := make([]string, 0, len(entries))
	for _, entry := range entries {
		out = append(out, entry.Name())
	}
	return out
}

func stagedCodexHome(t *testing.T, projectRoot, workingDirectory string) string {
	t.Helper()
	hash, err := paths.ProjectPathHash(projectRoot)
	if err != nil {
		t.Fatal(err)
	}
	pointer := filepath.Join(workingDirectory, "_agentpack", "projects", hash, "codex-generations", "default.current")
	return strings.TrimSpace(readFile(t, pointer))
}

type commandResult struct {
	stdout string
	stderr string
	err    error
}

func runCLI(t *testing.T, workingDirectory string, arguments ...string) commandResult {
	return runCLIWithEnv(t, workingDirectory, arguments)
}

func runCLIWithEnv(t *testing.T, workingDirectory string, arguments []string, extraEnvironment ...string) commandResult {
	t.Helper()
	home := filepath.Join(workingDirectory, "_home")
	agentpackHome := filepath.Join(workingDirectory, "_agentpack")
	stagingRoot := filepath.Join(workingDirectory, "_staging")
	if err := os.MkdirAll(home, 0o755); err != nil {
		t.Fatal(err)
	}
	// Codex homes sit at a short path outside the test's directories.
	t.Cleanup(func() {
		roots := []string{workingDirectory}
		for index, argument := range arguments {
			if argument == "--project-root" && index+1 < len(arguments) {
				roots = append(roots, arguments[index+1])
			}
		}
		for _, root := range roots {
			if hash, err := paths.ProjectPathHash(root); err == nil {
				_ = os.RemoveAll(filepath.Join(codex.HomesBase(), hash))
			}
		}
	})
	command := exec.Command(agentpackBinary, arguments...)
	command.Dir = workingDirectory
	overrides := []string{"HOME=" + home, "USERPROFILE=" + home, "AGENTPACK_HOME=" + agentpackHome, "AGENTPACK_STAGING_ROOT=" + stagingRoot}
	command.Env = installerEnvironment(append(overrides, extraEnvironment...)...)
	for _, value := range command.Env {
		if key, value, ok := strings.Cut(value, "="); ok && strings.EqualFold(key, "AGENTPACK_HOME") {
			t.Cleanup(func() { stopTestGateway(t, value) })
			break
		}
	}
	var stdout, stderr strings.Builder
	command.Stdout, command.Stderr = &stdout, &stderr
	err := command.Run()
	return commandResult{stdout: stdout.String(), stderr: stderr.String(), err: err}
}

func stopTestGateway(t *testing.T, home string) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	_, _ = gateway.NodeRequest(ctx, home, "POST", "/api/node/stop")
	// The RPC acknowledges shutdown; the process lock covers its final disk flush.
	lock := flock.New(filepath.Join(home, "network", "gateway.lock"))
	acquired, err := lock.TryLockContext(ctx, 10*time.Millisecond)
	if err != nil && !os.IsNotExist(err) || err == nil && !acquired {
		t.Errorf("wait for gateway shutdown: %v", err)
	}
	if err := lock.Close(); err != nil {
		t.Error(err)
	}
}

func readFile(t *testing.T, path string) string {
	t.Helper()
	contents, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(contents)
}

func writeFile(t *testing.T, path, contents string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(contents), 0o644); err != nil {
		t.Fatal(err)
	}
}

func stagedModeRoot(t *testing.T, project string) string {
	t.Helper()
	hash, err := paths.ProjectPathHash(project)
	if err != nil {
		t.Fatal(err)
	}
	legacy := filepath.Join(project, "_staging", "projects", hash, "modes", "default")
	data, err := os.ReadFile(legacy + ".current")
	if os.IsNotExist(err) {
		return legacy
	}
	if err != nil {
		t.Fatal(err)
	}
	return filepath.Join(filepath.Dir(legacy), strings.TrimSpace(string(data)))
}

// A staged hook used to run `agentpack hook-exec …` by bare name, so it ran
// whatever `agentpack` the agent's PATH had, or nothing. It now names the
// executable that staged it.
func TestCompiledCLIStagesHooksThatDoNotDependOnPath(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("runs the staged command with sh")
	}
	project := t.TempDir()
	plugin := filepath.Join(project, "plug")
	for relative, body := range map[string]string{
		".claude-plugin/plugin.json": `{"name":"plug","version":"1.0.0"}`,
		"hooks/hooks.json":           `{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"printf ran-from-$(basename \"$CLAUDE_PLUGIN_ROOT\")"}]}]}}`,
	} {
		path := filepath.Join(plugin, filepath.FromSlash(relative))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		writeFile(t, path, body)
	}
	if result := runCLI(t, project, "add", "plug"); result.err != nil {
		t.Fatalf("add: stdout=%q stderr=%q err=%v", result.stdout, result.stderr, result.err)
	}
	if result := runCLI(t, project, "sync"); result.err != nil {
		t.Fatalf("sync: stderr=%q err=%v", result.stderr, result.err)
	}
	executable, err := filepath.EvalSymlinks(agentpackBinary)
	if err != nil {
		t.Fatal(err)
	}
	mode := stagedModeRoot(t, project)
	for _, relative := range []string{"plugins/agentpack-bundle/hooks/hooks.json", "cursor/agentpack-bundle/hooks/hooks.json"} {
		staged := readFile(t, filepath.Join(mode, filepath.FromSlash(relative)))
		if !strings.Contains(staged, executable+" hook-exec ") || strings.Contains(staged, `"agentpack hook-exec`) {
			t.Fatalf("%s does not call %s:\n%s", relative, executable, staged)
		}
	}
	if config := readFile(t, filepath.Join(stagedCodexHome(t, project, project), "hooks.json")); !strings.Contains(config, executable+" hook-exec ") {
		t.Fatalf("codex hooks.json:\n%s", config)
	}
	var claude struct {
		Hooks map[string][]struct {
			Hooks []struct{ Command string }
		}
	}
	if err := json.Unmarshal([]byte(readFile(t, filepath.Join(mode, "plugins", "agentpack-bundle", "hooks", "hooks.json"))), &claude); err != nil {
		t.Fatal(err)
	}
	// With no agentpack on PATH at all, the staged command still runs the hook.
	command := exec.Command("/bin/sh", "-c", claude.Hooks["Stop"][0].Hooks[0].Command)
	command.Env = []string{"PATH=/usr/bin:/bin", "HOME=" + filepath.Join(project, "_home")}
	command.Stdin = strings.NewReader("{}")
	output, err := command.CombinedOutput()
	if err != nil || string(output) != "ran-from-package" {
		t.Fatalf("staged hook: %q, %v", output, err)
	}
}

// How a hook was rendered is information: it is not labelled a warning, and
// --quiet leaves it out. A hook that an agent cannot run is still a warning.
func TestCompiledCLIReportsHookRenderingAsInformationAndQuietOmitsIt(t *testing.T) {
	project := t.TempDir()
	plugin := filepath.Join(project, "plug")
	for relative, body := range map[string]string{
		".claude-plugin/plugin.json": `{"name":"plug","version":"1.0.0"}`,
		"hooks/hooks.json":           `{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"true"}]}],"StopFailure":[{"hooks":[{"type":"command","command":"true"}]}]}}`,
	} {
		path := filepath.Join(plugin, filepath.FromSlash(relative))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		writeFile(t, path, body)
	}
	if added := runCLI(t, project, "add", "plug"); added.err != nil {
		t.Fatalf("add: stderr=%q err=%v", added.stderr, added.err)
	}
	result := runCLI(t, project, "sync")
	if result.err != nil {
		t.Fatalf("sync: stderr=%q err=%v", result.stderr, result.err)
	}
	for _, line := range strings.Split(result.stderr, "\n") {
		if strings.HasPrefix(line, "warning:") && (strings.Contains(line, "rendered") || strings.Contains(line, "wrapped") || strings.Contains(line, "routed")) {
			t.Fatalf("a rendered hook is reported as a warning: %s", line)
		}
	}
	if !strings.Contains(result.stderr, "hook for claude: ") || !strings.Contains(result.stderr, "warning: ") || !strings.Contains(result.stderr, "skipping StopFailure hook") {
		t.Fatalf("stderr=%q", result.stderr)
	}
	// An unchanged sync keeps its staging and renders nothing; change the plugin so this one renders.
	changed := filepath.Join(plugin, "skills", "changed", "SKILL.md")
	if err := os.MkdirAll(filepath.Dir(changed), 0o755); err != nil {
		t.Fatal(err)
	}
	writeFile(t, changed, "---\nname: changed\ndescription: Changed\n---\n")
	quiet := runCLI(t, project, "-q", "sync")
	if quiet.err != nil || strings.Contains(quiet.stderr, "hook for ") || !strings.Contains(quiet.stderr, "skipping StopFailure hook") {
		t.Fatalf("quiet sync: stderr=%q err=%v", quiet.stderr, quiet.err)
	}
}

func TestCompiledCodexLaunchIgnoresDanglingClaudeLinkAndOtherHarnessHooks(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("fake POSIX harness executable")
	}
	project := t.TempDir()
	writeFile(t, filepath.Join(project, "agentpack.toml"), `name = "demo"
version = "0.0.1"
[dependencies]
`)
	writeFile(t, filepath.Join(project, "pack.lock"), `lockfile_version = 2
[meta]
name = "demo"
version = "0.0.1"
`)
	if err := os.Mkdir(filepath.Join(project, ".claude"), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(".agents/skills", filepath.Join(project, ".claude", "skills")); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(project, ".agents", "hooks"), 0755); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(project, ".agents", "hooks", "hooks.json"), `{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"true"}]}]}}`)
	fake := filepath.Join(project, "fake-codex")
	writeFile(t, fake, "#!/bin/sh\nexit 0\n")
	if err := os.Chmod(fake, 0755); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 2; i++ {
		result := runCLIWithEnv(t, project, []string{"codex"}, "CODEX_PATH="+fake)
		if result.err != nil {
			t.Fatalf("launch %d: %s: %v", i, result.stderr, result.err)
		}
		for _, noise := range []string{"hook for ", "OpenCode", "Cursor", "Antigravity"} {
			if strings.Contains(result.stderr, noise) {
				t.Fatalf("launch %d: unrelated noise: %s", i, result.stderr)
			}
		}
	}
}
