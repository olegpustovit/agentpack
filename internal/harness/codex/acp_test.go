package codex

import (
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func TestCodeModeCatalogReusesAGenerationsCopy(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("fake codex is a shell script")
	}
	mode := t.TempDir()
	marker := filepath.Join(t.TempDir(), "ran")
	fake := filepath.Join(t.TempDir(), "codex")
	if err := os.WriteFile(fake, []byte("#!/bin/sh\ntouch "+marker+"\necho 'not signed in' >&2\nexit 1\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CODEX_PATH", fake)
	older, home := filepath.Join(mode, "g-1"), filepath.Join(mode, "g-2")
	for _, dir := range []string{older, home} {
		if err := os.MkdirAll(dir, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	source := filepath.Join(older, codeModeCatalogFile)
	if err := os.WriteFile(source, []byte(`{"models":[]}`), 0o600); err != nil {
		t.Fatal(err)
	}
	check := func(wantRun bool) {
		t.Helper()
		path, err := codeModeCatalog(exec.Command("node"), home, nativePlan)
		data, _ := os.ReadFile(path)
		if _, ran := os.Stat(marker); err != nil || path != filepath.Join(home, codeModeCatalogFile) || string(data) != `{"models":[]}` || (ran == nil) != wantRun {
			t.Fatalf("path %s, data %s, ran %v, %v", path, data, ran == nil, err)
		}
		_ = os.Remove(path)
	}
	check(false) // a fresh copy: Codex does not run
	stale := time.Now().Add(-48 * time.Hour)
	if err := os.Chtimes(source, stale, stale); err != nil {
		t.Fatal(err)
	}
	check(true) // Codex fails: the stale copy still starts the chat
	if err := os.Remove(source); err != nil {
		t.Fatal(err)
	}
	if _, err := codeModeCatalog(exec.Command("node"), home, nativePlan); err == nil || !strings.Contains(err.Error(), "not signed in") {
		t.Fatalf("no catalog anywhere: %v", err)
	}
}

func TestSessionConfigKeepsExistingConfig(t *testing.T) {
	got, err := sessionConfig(`{"model":"gpt-5"}`, map[string]any{"agents.enabled": false})
	if err != nil || got != `{"agents.enabled":false,"model":"gpt-5"}` {
		t.Fatalf("got %s, %v", got, err)
	}
	if _, err := sessionConfig("nope", nil); err == nil {
		t.Fatal("invalid CODEX_CONFIG accepted")
	}
	if _, err := sessionConfig("null", map[string]any{"agents.enabled": false}); err == nil {
		t.Fatal("null CODEX_CONFIG accepted")
	}
}

func TestWithoutNativeToolsRemovesShellPatchAndCodeMode(t *testing.T) {
	data, err := withoutNativeTools([]byte(`{"models":[{"slug":"gpt-6","shell_type":"unified_exec","apply_patch_tool_type":"freeform","tool_mode":"code_mode_only","extra":1}],"etag":"x"}`), nativePlan)
	if err != nil {
		t.Fatal(err)
	}
	var got struct {
		Models []map[string]any
		Etag   string
	}
	if err := json.Unmarshal(data, &got); err != nil {
		t.Fatal(err)
	}
	model := got.Models[0]
	if model["shell_type"] != "disabled" || model["apply_patch_tool_type"] != nil || model["tool_mode"] != "direct" || model["use_responses_lite"] != false || model["extra"] != float64(1) || got.Etag != "x" {
		t.Fatalf("catalog = %s", data)
	}
	if _, err := withoutNativeTools([]byte(`{"models":[]}`), nativePlan); err == nil {
		t.Fatal("empty catalog accepted")
	}
}

func TestOversizedHistoryFailure(t *testing.T) {
	for _, message := range []string{
		"Error running remote compact task:\n400 [input[383].arguments] [string_above_max_length] maximum length 1048576",
		"Invalid 'input[1].input': string too long. Expected a string with maximum length 1048576",
	} {
		if !oversizedHistoryFailure(message) {
			t.Errorf("missed replay failure: %s", message)
		}
	}
	for _, message := range []string{
		"string_above_max_length for input[1].content (1048576)",
		"input[1].arguments: string too long (10000)",
	} {
		if oversizedHistoryFailure(message) {
			t.Errorf("unrelated request failure: %s", message)
		}
	}
}
