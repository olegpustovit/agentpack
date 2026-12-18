//go:build linux || darwin

package integration

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/sha512"
	"crypto/tls"
	"encoding/base64"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestRustMCPExecGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	var archive bytes.Buffer
	compressor := gzip.NewWriter(&archive)
	writer := tar.NewWriter(compressor)
	script := "#!/bin/sh\nprintf '%s\\n' \"$@\"; cat\n"
	if err := writer.WriteHeader(&tar.Header{Name: "package/cli", Mode: 0755, Size: int64(len(script))}); err != nil {
		t.Fatal(err)
	}
	if _, err := io.WriteString(writer, script); err != nil {
		t.Fatal(err)
	}
	if err := writer.Close(); err != nil {
		t.Fatal(err)
	}
	if err := compressor.Close(); err != nil {
		t.Fatal(err)
	}
	sum := sha512.Sum512(archive.Bytes())
	var downloads atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/fixture.tgz" {
			t.Errorf("unexpected tarball request %s", r.URL.Path)
			http.NotFound(w, r)
			return
		}
		downloads.Add(1)
		_, _ = w.Write(archive.Bytes())
	}))
	t.Cleanup(server.Close)
	spec := mcp.TreeSpec{
		Server: "fixture", Package: "@scope/fixture", Version: "1.0.0", Registry: server.URL, Bin: "cli",
		Tree: []mcp.NPMTreeEntry{
			{Path: "node_modules/@scope/fixture", Version: "1.0.0", Integrity: "sha512-" + base64.StdEncoding.EncodeToString(sum[:]), Resolved: server.URL + "/fixture.tgz"},
			{Path: "node_modules/optional", Version: "1.0.0", Integrity: "unused", Optional: true, OS: []string{"an-unknown-os"}},
		},
	}
	spec.TreeDigest = mcp.TreeDigest(spec.Tree)
	path := filepath.Join(t.TempDir(), "spec.json")
	write := func(t *testing.T) {
		t.Helper()
		data, err := json.Marshal(spec)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	write(t)
	args := []string{"mcp-exec", "--spec", path, "--", "--arg", "space value"}
	goHome, rustHome := t.TempDir(), t.TempDir()
	t.Setenv("AGENTPACK_HOME", goHome)
	var stdout, stderr bytes.Buffer
	runner := cli.NewRunner()
	runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader("stdin-fixture\n"), &stdout, &stderr
	if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
		t.Fatalf("Go MCP exec status %d, %v: %s", code, err, stderr.Bytes())
	}
	foundFiles := func(home string) (string, string) {
		root := filepath.Join(home, "cache", "npm-trees", strings.TrimPrefix(spec.TreeDigest, mcp.TreeDigestPrefix))
		return filepath.Join(root, ".agentpack-tree-complete"), filepath.Join(root, "node_modules", "@scope", "fixture", "cli")
	}
	run := func(home string) ([]byte, error) {
		t.Helper()
		command := exec.CommandContext(t.Context(), host, args...)
		command.Env = append(os.Environ(), "AGENTPACK_HOME="+home)
		command.Stdin = strings.NewReader("stdin-fixture\n")
		return command.CombinedOutput()
	}
	compare := func(home string, count int32) {
		t.Helper()
		if output, err := run(home); err != nil || !bytes.Equal(output, stdout.Bytes()) || downloads.Load() != count {
			t.Fatalf("Rust MCP exec output %q, want %q; downloads %d, want %d; %v", output, stdout.Bytes(), downloads.Load(), count, err)
		}
	}
	compare(goHome, 1) // Reuse a Go-authored tree and marker.
	compare(rustHome, 2)
	compare(rustHome, 2)
	goMarker, goBin := foundFiles(goHome)
	rustMarker, rustBin := foundFiles(rustHome)
	want, goErr := os.ReadFile(goMarker)
	got, rustErr := os.ReadFile(rustMarker)
	if goErr != nil || rustErr != nil || !bytes.Equal(got, want) {
		t.Fatalf("tree marker differs: Go %q (%v), Rust %q (%v)", want, goErr, got, rustErr)
	}
	if goParityFixtureDir(t) != "" {
		treeBin, err := os.ReadFile(goBin)
		if err != nil {
			t.Fatal(err)
		}
		specBytes, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		recordGoParity(t, "tree.json", []any{map[string]any{
			"spec":    strings.ReplaceAll(string(specBytes), server.URL, "$REGISTRY"),
			"tarball": archive.Bytes(), "binary": string(treeBin), "marker": string(want),
			"argv": args[3:], "stdin": "stdin-fixture\n", "stdout": stdout.String(),
		}})
	}
	if err := os.WriteFile(rustBin, []byte("changed fixture\n"), 0755); err != nil {
		t.Fatal(err)
	}
	compare(rustHome, 3)
	t.Run("launch_locked_tree", func(t *testing.T) { testStagedMCPTree(t, host, spec, &downloads, "claude") })
	t.Run("sync_locked_tree", func(t *testing.T) { testStagedMCPTree(t, host, spec, &downloads, "sync") })
	spec.Tree[0].Version = "2.0.0"
	write(t)
	if output, err := run(rustHome); err == nil || !bytes.Contains(output, []byte("locked tree has digest")) || downloads.Load() != 3 {
		t.Fatalf("invalid tree was not refused: %q, %v, downloads %d", output, err, downloads.Load())
	}
	if goParityFixtureDir(t) != "" {
		var invalidOut, invalidErr bytes.Buffer
		runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader("stdin-fixture\n"), &invalidOut, &invalidErr
		code, err := runner.Execute(t.Context(), args)
		if err == nil || code == 0 || !strings.Contains(err.Error(), "locked tree has digest") || downloads.Load() != 3 {
			t.Fatalf("Go accepted an invalid tree: %d %v, downloads %d", code, err, downloads.Load())
		}
		recordGoParity(t, "invalid.json", []any{map[string]any{
			"args": args[3:], "exit_code": code, "stdout": invalidOut.String(), "stderr_contains": []string{"locked tree has digest"},
		}})
	}
	t.Run("https_registry_redirect", func(t *testing.T) {
		t.Setenv("NO_PROXY", "127.0.0.1,localhost")
		cert, _, trustedCA := rustProxyCertificate(t)
		tlsServer := httptest.NewUnstartedServer(server.Config.Handler)
		tlsServer.TLS = &tls.Config{Certificates: []tls.Certificate{cert}}
		tlsServer.StartTLS()
		defer tlsServer.Close()
		tlsURL := strings.Replace(tlsServer.URL, "127.0.0.1", "localhost", 1)
		redirect := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			http.Redirect(w, r, tlsURL+r.URL.Path, http.StatusFound)
		}))
		defer redirect.Close()
		spec.Registry = redirect.URL
		spec.Tree[0].Resolved = redirect.URL + "/fixture.tgz"
		spec.Tree[0].Version = spec.Version
		write(t)

		caPath := filepath.Join(t.TempDir(), "ca.pem")
		t.Setenv("SSL_CERT_FILE", caPath)
		t.Setenv("SSL_CERT_DIR", "")
		if err := os.WriteFile(caPath, nil, 0600); err != nil {
			t.Fatal(err)
		}
		if output, err := run(t.TempDir()); err == nil || !bytes.Contains(output, []byte("UnknownIssuer")) || downloads.Load() != 3 {
			t.Fatalf("untrusted HTTPS registry: %s (%v), downloads %d", output, err, downloads.Load())
		}
		t.Setenv("SSL_CERT_FILE", trustedCA)
		if output, err := run(t.TempDir()); err != nil || !bytes.Equal(output, stdout.Bytes()) || downloads.Load() != 4 {
			t.Fatalf("trusted HTTPS registry: %q, want %q (%v), downloads %d", output, stdout.Bytes(), err, downloads.Load())
		}
	})
}

func testStagedMCPTree(t *testing.T, host string, spec mcp.TreeSpec, downloads *atomic.Int32, command string) {
	t.Helper()
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("set candidate PM and Claude libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)
	if command == "sync" {
		for _, name := range []string{"agy", "codex", "cursor", "grok", "omp", "opencode"} {
			library := os.Getenv("AGENTPACK_RUST_" + strings.ToUpper(name))
			if library == "" {
				t.Skip("set candidate libraries for all seven harnesses")
			}
			appendLaunchLibrary(t, binary, "harness_"+name, library)
		}
	}
	project, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(project, "fixture-claude")
	if err := os.WriteFile(fake, []byte("#!/bin/sh\nexit 0\n"), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CLAUDE_CODE_PATH", fake)
	t.Setenv("AGENTPACK_SESSION_WORKER", "1")
	const manifestData = "name = 'locked-tree'\n[mcp.servers.fixture]\ncommand = 'npx'\nargs = ['--yes', '@scope/fixture@latest', '--stdio']\n"
	if err := os.WriteFile(paths.ManifestPath(project), []byte(manifestData), 0600); err != nil {
		t.Fatal(err)
	}
	definition, err := manifest.Load(project)
	if err != nil {
		t.Fatal(err)
	}
	pin := mcp.Describe("fixture", mcp.Entry{Source: mcp.Manifest, Server: definition.MCP.Servers["fixture"]})
	pin.Status, pin.Version = mcp.Pinned, spec.Version
	pin.Registry, pin.Bin, pin.TreeDigest, pin.Tree = spec.Registry, spec.Bin, spec.TreeDigest, spec.Tree
	lock := lockfile.EmptyForProject(project)
	lock.MCPServers = []mcp.LockedServer{pin}
	if err := lock.Save(project); err != nil {
		t.Fatal(err)
	}
	expected, err := json.MarshalIndent(spec, "", " ")
	if err != nil {
		t.Fatal(err)
	}
	mode := []string{"--workspace", project, "--no-progress"}
	fetches := downloads.Load()
	for _, host := range []string{"go", "rust"} {
		t.Run(host, func(t *testing.T) {
			staging, err := filepath.EvalSymlinks(t.TempDir())
			if err != nil {
				t.Fatal(err)
			}
			t.Setenv("AGENTPACK_STAGING_ROOT", staging)
			t.Setenv("AGENTPACK_HOME", t.TempDir())
			args := append(slices.Clone(mode), command)
			if host == "go" {
				var diagnostics bytes.Buffer
				runner := cli.NewRunner()
				runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(""), io.Discard, &diagnostics
				if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
					t.Fatalf("Go %s status %d, %v: %s", command, code, err, diagnostics.Bytes())
				}
			} else if output, err := exec.CommandContext(t.Context(), binary, args...).CombinedOutput(); err != nil {
				t.Fatalf("Rust %s: %v: %s", command, err, output)
			}
			bundle, err := paths.StagingBundleDir(project, "default", "plugins")
			if err != nil {
				t.Fatal(err)
			}
			stage, _, err := paths.StagingProjectDir(project)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = paths.ReleaseStagingSelections(stage) })
			path := filepath.Join(bundle, "mcp-trees", "fixture.json")
			if got, err := os.ReadFile(path); err != nil || !bytes.Equal(got, append(bytes.Clone(expected), '\n')) {
				t.Fatalf("locked tree spec %s: %q, %v", path, got, err)
			}
			data, err := os.ReadFile(filepath.Join(bundle, ".mcp.json"))
			if err != nil {
				t.Fatal(err)
			}
			var config struct{ MCPServers map[string]mcp.CodeServer }
			if err := json.Unmarshal(data, &config); err != nil {
				t.Fatal(err)
			}
			server := config.MCPServers["fixture"]
			want := []string{"mcp-exec", "--spec", path, "--", "--stdio"}
			if server.Command == "" || !slices.Equal(server.Args, want) {
				t.Fatalf("MCP command %q %q, want mcp-exec %q", server.Command, server.Args, want)
			}
		})
	}
	if got := downloads.Load(); got != fetches {
		t.Fatalf("staging fetched a locked tree: %d downloads, want %d", got, fetches)
	}
}
