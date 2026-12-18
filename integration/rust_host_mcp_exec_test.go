//go:build linux || darwin

package integration

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/sha512"
	"encoding/base64"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/mcp"
)

func TestRustMCPExecGoParity(t *testing.T) {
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
	write := func() {
		t.Helper()
		data, err := json.Marshal(spec)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	write()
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
	spec.Tree[0].Version = "2.0.0"
	write()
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
}
