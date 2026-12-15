package codex

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func TestLimitWindowsMapsEveryBucket(t *testing.T) {
	raw := `{
		"rateLimits": null,
		"rateLimitsByLimitId": {
			"codex": {
				"limitId": "codex",
				"limitName": "Codex",
				"planType": "plus",
				"primary": {"usedPercent": 28, "windowDurationMins": 300, "resetsAt": 1793000000},
				"secondary": {"usedPercent": 62, "windowDurationMins": 10080, "resetsAt": 1793500000}
			},
			"codex_other": {
				"limitName": "Other",
				"primary": {"usedPercent": 0, "windowDurationMins": null, "resetsAt": null}
			}
		}
	}`
	var usage rateLimitsResponse
	if err := json.Unmarshal([]byte(raw), &usage); err != nil {
		t.Fatal(err)
	}
	windows, plan := limitWindows(usage)
	if plan != "plus" {
		t.Fatalf("plan = %q", plan)
	}
	if len(windows) != 3 {
		t.Fatalf("windows = %d, want 3", len(windows))
	}
	if windows[0].Label != "Codex 5h" || *windows[0].RemainingPercent != 72 {
		t.Fatalf("first window = %+v", windows[0])
	}
	if *windows[1].DurationSeconds != 604800 || windows[1].Label != "Codex 7d" {
		t.Fatalf("second window = %+v", windows[1])
	}
	if windows[2].UsedPercent == nil || *windows[2].UsedPercent != 0 {
		t.Fatalf("measured zero must survive: %+v", windows[2])
	}
	if windows[2].DurationSeconds != nil || windows[2].ResetAt != nil {
		t.Fatalf("absent values must stay unknown: %+v", windows[2])
	}
}

func TestLimitWindowsFallsBackToSingleBucket(t *testing.T) {
	var usage rateLimitsResponse
	if err := json.Unmarshal([]byte(`{"rateLimits":{"primary":{"usedPercent":150}}}`), &usage); err != nil {
		t.Fatal(err)
	}
	windows, _ := limitWindows(usage)
	if len(windows) != 1 || *windows[0].UsedPercent != 100 || *windows[0].RemainingPercent != 0 {
		t.Fatalf("windows = %+v", windows)
	}
}

func TestReadLimitsUsesSharedAgentpackCredentials(t *testing.T) {
	checkLimitsProbe(t, ReadLimits)
}

func checkLimitsProbe(t *testing.T, read func(context.Context, string) base.LimitSnapshot) {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("shell fixture")
	}
	t.Setenv("HOME", t.TempDir())
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	t.Setenv("CODEX_HOME", "")
	shared := filepath.Join(home, "shared", "codex")
	if err := os.MkdirAll(shared, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(shared, "auth.json"), []byte(`{"access_token":"fixture"}`), 0600); err != nil {
		t.Fatal(err)
	}
	script := filepath.Join(t.TempDir(), "codex")
	if err := os.WriteFile(script, []byte(`#!/bin/sh
[ -f "$CODEX_HOME/auth.json" ] || exit 1
IFS= read -r fixture_initialize || exit 1
IFS= read -r fixture_initialized || exit 1
IFS= read -r fixture_limits || exit 1
[ "$1" = 'app-server' ] || exit 2
[ "$fixture_initialize" = '{"id":1,"method":"initialize","params":{"clientInfo":{"name":"agentpack","version":"agentpack"}}}' ] || exit 2
[ "$fixture_initialized" = '{"method":"initialized"}' ] || exit 2
[ "$fixture_limits" = '{"id":2,"method":"account/rateLimits/read","params":null}' ] || exit 2
printf '%s\n' 'starting app-server' '{"id":1,"result":{}}' '{"method":"account/updated"}' '{"id":"2","result":{"rateLimits":{"primary":{"usedPercent":25}}}}'
`), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CODEX_PATH", script)
	snapshot := read(t.Context(), "")
	if snapshot.State != "available" || len(snapshot.Windows) != 1 || snapshot.Windows[0].UsedPercent == nil || *snapshot.Windows[0].UsedPercent != 25 {
		t.Fatalf("snapshot=%+v", snapshot)
	}
}
