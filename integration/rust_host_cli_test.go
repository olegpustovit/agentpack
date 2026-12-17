package integration

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
)

func TestRustCLIGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the real PM dylib")
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	rust := filepath.Join(root, "ap"+filepath.Ext(host))
	copyParityFile(t, host, rust, 0700)
	target := filepath.Join(root, "agentpack-libs", "pm", "1.2.3", rustParityLibraryName("pm"))
	if err := os.MkdirAll(filepath.Dir(target), 0700); err != nil {
		t.Fatal(err)
	}
	libraryBytes := copyParityFile(t, library, target, 0700)
	pin := map[string]any{"abi_major": 1, "libraries": []any{map[string]any{
		"name": "pm", "version": "1.2.3", "sha256": map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", sha256.Sum256(libraryBytes))},
	}}}
	pinData, err := json.Marshal(pin)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), pinData, 0600); err != nil {
		t.Fatal(err)
	}
	version, err := exec.CommandContext(t.Context(), rust, "--version").Output()
	if err != nil {
		t.Fatal(err)
	}
	goHost := filepath.Join(root, "agentpack-go"+filepath.Ext(host))
	build := exec.CommandContext(t.Context(), "go", "build", "-ldflags", "-X github.com/olegpustovit/agentpack/internal/cli.Version="+strings.TrimSpace(strings.TrimPrefix(string(version), "agentpack ")), "-o", goHost, "./cmd/agentpack")
	build.Dir = ".."
	if out, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build Go CLI: %v\n%s", err, out)
	}
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("NO_COLOR", "1")
	t.Setenv("__FANG_TEST_WIDTH", "120")
	t.Setenv("AGENTPACK_STAGING_ROOT", filepath.Join(root, "staging"))
	workspace := filepath.Join(root, "project")
	fixture := filepath.Join(workspace, "fixture")
	if err := os.MkdirAll(fixture, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(fixture, "SKILL.md"), []byte("---\nname: fixture\ndescription: Hello\n---\nhi\n"), 0600); err != nil {
		t.Fatal(err)
	}
	type result struct {
		code           int
		stdout, stderr string
	}
	run := func(exe string, args []string) result {
		t.Helper()
		cmd := exec.CommandContext(t.Context(), exe, args...)
		cmd.Dir = workspace
		var stdout, stderr bytes.Buffer
		cmd.Stdout, cmd.Stderr = &stdout, &stderr
		var code int
		if err := cmd.Run(); err != nil {
			var status *exec.ExitError
			if !errors.As(err, &status) {
				t.Fatalf("%s %v: %v", exe, args, err)
			}
			code = status.ExitCode()
		}
		return result{code, stdout.String(), stderr.String()}
	}
	compare := func(args []string, got, want result) {
		t.Helper()
		if got != want {
			t.Errorf("%q\nRust exit %d: stdout %q stderr %q\nGo exit %d: stdout %q stderr %q", args, got.code, got.stdout, got.stderr, want.code, want.stdout, want.stderr)
		}
	}
	t.Run("front_end", func(t *testing.T) {
		t.Setenv("AGENTPACK_HOME", filepath.Join(root, "help-home"))
		data, err := os.ReadFile(filepath.Join("..", "internal", "cli", "testdata", "commands.txt"))
		if err != nil {
			t.Fatal(err)
		}
		matrix := [][]string{nil, {"--version"}, {"-V"}, {"--bogus"}, {"--project-root"}, {"fffffffff"}, {"init", "--version"}, {"--proxy", "init"}, {"--quiet=maybe"}, {"help", "mcp", "add"}, {"__complete", "mo"}, {"__complete", "mcp", "add", "--u"}, {"__completeNoDesc", "co"}}
		for _, line := range strings.Split(strings.TrimSpace(string(data)), "\n") {
			words := strings.Fields(strings.TrimSuffix(strings.TrimSuffix(line, " (hidden)"), " (alias)"))
			if strings.HasPrefix(words[len(words)-1], "--") {
				continue
			}
			matrix = append(matrix, append(slices.Clone(words[1:]), "--help"))
		}
		matrix = append(matrix, []string{"help", "--help"}, []string{"completion", "--help"})
		for _, shell := range []string{"bash", "fish", "powershell", "zsh"} {
			matrix = append(matrix, []string{"completion", shell, "--help"})
		}
		for _, args := range matrix {
			compare(args, run(rust, args), run(goHost, args))
		}
	})
	t.Run("definition_bytes", func(t *testing.T) {
		matrix := [][]string{
			{"init", "--name", "fixture", "--version", "1.2.3"},
			{"init", "--name", "exists"},
			{"add", "./fixture"},
			{"lock", "--update", "--allow-unpinned-mcp"},
			{"list"},
			{"list", "--quiet"},
			{"--project-root", workspace, "list", "--workspace", workspace, "--definition-root", workspace},
			{"update", "fixture"},
			{"update"},
			{"mode", "list"},
			{"mode", "create", "release"},
			{"mode", "disable", "release", "package:fixture"},
			{"mode", "enable", "release", "package-path:fixture:SKILL.md"},
			{"mode", "base", "release", "none"},
			{"mode", "show", "release"},
			{"sync", "--dry-run", "--mode", "release"},
			{"mcp", "add", "local", "--command", "cat", "--env", "A=B", "--", "--help"},
			{"mcp", "add", "remote", "--url", "https://example.test/mcp", "--header", "X-Test=fixture", "--type=http", "--allow-unpinned"},
			{"mcp", "list"},
			{"mcp", "remove", "local"},
			{"remove", "fixture"},
			{"mode", "delete", "release"},
			{"sync", "--dry-run"},
			{"sync", "--verify-only"},
		}
		type snapshot struct {
			result
			manifest, lock string
		}
		snapshotAt := func(actual result) snapshot {
			t.Helper()
			read := func(name string) string {
				data, err := os.ReadFile(filepath.Join(workspace, name))
				if err != nil {
					t.Fatal(err)
				}
				return string(data)
			}
			return snapshot{actual, read("agentpack.toml"), read("pack.lock")}
		}
		t.Setenv("AGENTPACK_HOME", filepath.Join(root, "go-home"))
		want := make([]snapshot, 0, len(matrix))
		for _, args := range matrix {
			want = append(want, snapshotAt(run(goHost, append([]string{"--no-progress"}, args...))))
		}
		for _, file := range []string{"agentpack.toml", "pack.lock"} {
			if err := os.Remove(filepath.Join(workspace, file)); err != nil {
				t.Fatal(err)
			}
		}
		t.Setenv("AGENTPACK_HOME", filepath.Join(root, "rust-home"))
		for i, args := range matrix {
			got := snapshotAt(run(rust, append([]string{"--no-progress"}, args...)))
			compare(args, got.result, want[i].result)
			if got.manifest != want[i].manifest {
				t.Errorf("%q changed manifest bytes\nRust:\n%s\nGo:\n%s", args, got.manifest, want[i].manifest)
			}
			if got.lock != want[i].lock {
				t.Errorf("%q changed lock bytes\nRust:\n%s\nGo:\n%s", args, got.lock, want[i].lock)
			}
		}
	})
	t.Run("external_environments", func(t *testing.T) {
		home := filepath.Join(root, "portable-home")
		t.Setenv("AGENTPACK_HOME", home)
		bundle := filepath.Join(root, "portable.bundle")
		matrix := [][]string{
			{"env", "list"},
			{"env", "status"},
			{"env", "init", "--name", "Portable fixture"},
			{"env", "use", "Portable fixture", "--project", workspace},
			{"env", "status"},
			{"list"},
			{"env", "unuse"},
			{"env", "bind", "portable-fixture", "--project", workspace},
			{"list", "--env", "portable-fixture"},
			{"env", "export", bundle, "--from", "portable-fixture"},
			{"env", "import", bundle, "--name", "imported"},
			{"env", "list"},
			{"env", "unuse"},
		}
		var want []result
		for _, args := range matrix {
			want = append(want, run(goHost, args))
		}
		read := func(name string) []byte {
			data, err := os.ReadFile(filepath.Join(home, "environments", "imported", name))
			if err != nil {
				t.Fatal(err)
			}
			return data
		}
		manifest, lock := read("agentpack.toml"), read("pack.lock")
		if err := os.RemoveAll(home); err != nil {
			t.Fatal(err)
		}
		goBundle := bundle + ".go"
		if err := os.Rename(bundle, goBundle); err != nil {
			t.Fatal(err)
		}
		for i, args := range matrix {
			compare(args, run(rust, args), want[i])
		}
		if !bytes.Equal(manifest, read("agentpack.toml")) || !bytes.Equal(lock, read("pack.lock")) {
			t.Fatal("bundle round trip changed project definition bytes")
		}
		if got := run(rust, []string{"env", "import", goBundle, "--dir", filepath.Join(root, "rust-reads-go")}); got.code != 0 {
			t.Fatalf("Rust reading Go bundle: %+v", got)
		}
		if got := run(goHost, []string{"env", "import", bundle, "--dir", filepath.Join(root, "go-reads-rust")}); got.code != 0 {
			t.Fatalf("Go reading Rust bundle: %+v", got)
		}
	})
	t.Run("reconcile_skills", func(t *testing.T) {
		t.Setenv("AGENTPACK_HOME", filepath.Join(root, "extra-home"))
		path := filepath.Join(workspace, ".agents", "skills", "fixture")
		if err := os.MkdirAll(path, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(path, "SKILL.md"), []byte("---\nname: fixture\n---\n"), 0600); err != nil {
			t.Fatal(err)
		}
		dst := filepath.Join(workspace, ".claude", "skills", "fixture", "SKILL.md")
		dry := []string{"extra", "sync-claude", "--dry-run"}
		compare(dry, run(rust, dry), run(goHost, dry))
		if _, err := os.Lstat(dst); !os.IsNotExist(err) {
			t.Fatalf("dry run wrote %s: %v", dst, err)
		}
		args := []string{"extra", "sync-claude"}
		want := run(goHost, args)
		wantFile, err := os.ReadFile(dst)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.RemoveAll(filepath.Dir(dst)); err != nil {
			t.Fatal(err)
		}
		compare(args, run(rust, args), want)
		gotFile, err := os.ReadFile(dst)
		if err != nil || !bytes.Equal(gotFile, wantFile) {
			t.Fatalf("Rust skill copy differs: %v", err)
		}
		compare(args, run(rust, args), run(goHost, args))
	})
	t.Run("receipts", func(t *testing.T) {
		t.Setenv("AGENTPACK_HOME", filepath.Join(root, "receipt-home"))
		left, right := filepath.Join(root, "left.json"), filepath.Join(root, "right.json")
		for i, path := range []string{left, right} {
			body := fmt.Sprintf("{\"schema_version\":1,\"phase\":\"probe\",\"receipt_id\":\"fixture-%d\",\"source_id\":\"site\",\"lock_digest\":\"lock\",\"workspace_digest\":\"work\",\"generation_id\":\"generation\",\"mode\":\"default\",\"policy_digest\":\"policy\",\"target\":{\"adapter\":\"codex\",\"adapter_revision\":\"1\",\"executable_identity\":\"digest\",\"capability_revision\":\"1\",\"native_version\":\"codex 1.2.3\"},\"created_at\":\"2025-01-02T03:04:05Z\",\"properties\":[{\"property\":\"present\",\"category\":\"skills\",\"scope\":\"native_catalog\",\"artifact_id\":\"/private/fixture\",\"value\":%t,\"evidence\":\"observed\",\"method\":\"fixture\"}],\"termination\":{\"status\":\"completed\",\"native_exit_code\":0},\"overall_status\":\"ready\"}", i, i == 0)
			if err := os.WriteFile(path, []byte(body), 0600); err != nil {
				t.Fatal(err)
			}
		}
		for _, args := range [][]string{{"config", "compare", left, right}, {"config", "compare", "--json", left, right}, {"config", "compare", "latest", right}, {"support", "export", left}} {
			compare(args, run(rust, args), run(goHost, args))
		}
		output := filepath.Join(root, "capsule.json")
		args := []string{"support", "export", left, "--output", output, "--json"}
		capsule := func(got result) string {
			if got.code != 0 {
				t.Fatalf("support export: %+v", got)
			}
			var value map[string]any
			data, err := os.ReadFile(output)
			if err != nil {
				t.Fatalf("capsule bytes: %v", err)
			}
			var compact bytes.Buffer
			if err := json.Compact(&compact, data); err != nil || strings.TrimSpace(got.stdout) != compact.String() {
				t.Fatalf("capsule stdout differs from file: %v", err)
			}
			if err := json.Unmarshal(data, &value); err != nil {
				t.Fatal(err)
			}
			delete(value, "exported_at")
			if bytes.Contains(data, []byte("/private/fixture")) {
				t.Fatal("capsule exposed a private path")
			}
			canonical, err := json.Marshal(value)
			if err != nil {
				t.Fatal(err)
			}
			return string(canonical)
		}
		if want, got := capsule(run(goHost, args)), capsule(run(rust, args)); want != got {
			t.Errorf("support capsule differs\nGo: %s\nRust: %s", want, got)
		}
	})
}
