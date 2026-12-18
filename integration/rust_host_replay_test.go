package integration

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

// Record only explicit observations from synthetic Go scenarios. Never dump a live home or HTTP traffic.
func recordGoParity(t *testing.T, name string, value any) {
	t.Helper()
	if dir := goParityFixtureDir(t); dir != "" {
		data, err := json.MarshalIndent(value, "", "  ")
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, name), append(data, '\n'), 0o600); err != nil {
			t.Fatal(err)
		}
	}
}

func goParityFixtureDir(t *testing.T) string {
	t.Helper()
	root := os.Getenv("AGENTPACK_RECORD_PARITY")
	if root == "" {
		return ""
	}
	if !filepath.IsAbs(root) {
		t.Fatal("AGENTPACK_RECORD_PARITY must be an absolute path")
	}
	dir := filepath.Join(root, filepath.FromSlash(t.Name()))
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	return dir
}

type goParityCommand struct {
	Args           []string `json:"args"`
	ExitCode       int      `json:"exit_code"`
	Stdout         string   `json:"stdout"`
	StderrContains []string `json:"stderr_contains,omitempty"`
	State          string   `json:"state,omitempty"`
	Stdin          string   `json:"stdin,omitempty"`
	FoldWhitespace bool     `json:"fold_whitespace,omitempty"`
}

type goParityHTTP struct {
	Method    string            `json:"method"`
	Path      string            `json:"path"`
	Request   map[string]string `json:"request,omitempty"`
	Input     string            `json:"input,omitempty"`
	InputB64  string            `json:"input_b64,omitempty"`
	Status    int               `json:"status"`
	Headers   []string          `json:"headers"`
	Body      []string          `json:"body"`
	BodyB64   string            `json:"body_b64,omitempty"`
	BeforeSQL string            `json:"before_sql,omitempty"`
	Denied    bool              `json:"denied,omitempty"`
}
