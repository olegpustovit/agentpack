package gateway

import (
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestPickCrewHarnessOverrides(t *testing.T) {
	g := &Gateway{}
	agent := state.CrewAgent{Harness: "codex", Model: "gpt-5.4"}
	for _, tt := range []struct {
		thread                 state.CrewThread
		harness, model, reason string
	}{
		{state.CrewThread{}, "codex", "gpt-5.4", "Agent setting"},
		{state.CrewThread{Harness: "claude", Model: "opus"}, "claude", "opus", "Thread override"},
		{state.CrewThread{Harness: "claude"}, "claude", "", "Thread override"},
		{state.CrewThread{Model: "other"}, "codex", "other", "Thread override"},
	} {
		name, model, reason, err := g.PickCrewHarness(t.Context(), agent, tt.thread)
		if err != nil || name != tt.harness || model != tt.model || reason != tt.reason {
			t.Errorf("thread %+v: got %q, %q, %q, %v", tt.thread, name, model, reason, err)
		}
	}
}

func TestPickCrewHarnessUsesLocalCredentialsAndCachedLimits(t *testing.T) {
	store, err := state.Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	g := &Gateway{store: store}
	ctx := t.Context()
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range network.Agents {
		env, _ := entry.Target.Binary()
		t.Setenv(env, filepath.Join(t.TempDir(), "missing"))
	}
	t.Setenv("CLAUDE_CODE_PATH", executable)
	t.Setenv("CODEX_PATH", executable)
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	codexHome := filepath.Join(home, ".codex")
	if err := os.Mkdir(codexHome, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(codexHome, "auth.json"), []byte(`{"OPENAI_API_KEY":"example"}`), 0600); err != nil {
		t.Fatal(err)
	}
	g.agents.at = time.Now()
	g.agents.accounts = []agentAccount{{Harness: "claude", Account: harness.Account{Installed: true, SignedIn: true}}}
	now := time.Now()
	for _, snapshot := range []harness.LimitSnapshot{
		{Harness: "claude", Windows: []harness.LimitWindow{{UsedPercent: new(95.1)}}},
		{Harness: "codex", Windows: []harness.LimitWindow{{UsedPercent: new(10.0)}, {UsedPercent: new(38.0)}, {UsedPercent: new(100.0), ResetAt: new(now.Add(-time.Hour))}}},
	} {
		if err := saveLimitSnapshot(ctx, store.DB, now, snapshot); err != nil {
			t.Fatal(err)
		}
	}
	name, model, reason, err := g.PickCrewHarness(ctx, state.CrewAgent{}, state.CrewThread{})
	if err != nil || name != "codex" || model != "" || reason != "Codex · 62% left" {
		t.Fatalf("got %q, %q, %q, %v", name, model, reason, err)
	}
}
