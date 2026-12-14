package claude

import (
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestSessionStateHooksJoinExistingSettingsHooks(t *testing.T) {
	checkSessionStateHooks(t, nativePlan)
}

func checkSessionStateHooks(t *testing.T, plan planCall) {
	t.Helper()
	settings := map[string]any{"hooks": map[string]any{"Stop": []any{map[string]any{"hooks": []any{map[string]any{"type": "command", "command": "user-stop"}}}}}}
	addSessionStateHooks(settings, "/opt/my ap/ap", "session-x", plan)
	body, _ := json.Marshal(settings)
	text := string(body)
	for _, want := range []string{`user-stop`, `'/opt/my ap/ap' hook-exec session-state --target claude --session session-x --state idle`, `"UserPromptSubmit"`, `"matcher":"permission_prompt"`, `--state needs_you`, `"PostToolUse"`} {
		if !strings.Contains(text, want) {
			t.Fatalf("settings lack %s: %s", want, text)
		}
	}
	if stops := settings["hooks"].(map[string]any)["Stop"].([]any); len(stops) != 2 {
		t.Fatalf("Stop hooks %d, want the user's and agentpack's", len(stops))
	}
	if runtime.GOOS == "windows" {
		return
	}
	const id = "session's id 雪"
	reporter := filepath.Join(t.TempDir(), "agentpack reporter's fixture")
	if err := os.WriteFile(reporter, []byte("#!/bin/sh\nprintf '%s\\n' \"$@\"\n"), 0o700); err != nil {
		t.Fatal(err)
	}
	settings = map[string]any{}
	addSessionStateHooks(settings, reporter, id, plan)
	for _, want := range []struct{ event, matcher, state string }{
		{"UserPromptSubmit", "", "working"}, {"PostToolUse", "*", "working"},
		{"Notification", "permission_prompt", "needs_you"}, {"Stop", "", "idle"},
	} {
		event := settings["hooks"].(map[string]any)[want.event].([]any)[0].(map[string]any)
		matcher, _ := event["matcher"].(string)
		hook := event["hooks"].([]any)[0].(map[string]any)
		if matcher != want.matcher || hook["timeout"] != 5 {
			t.Fatalf("%s hook matcher or deadline differs: %v", want.event, event)
		}
		out, err := exec.CommandContext(t.Context(), "sh", "-c", hook["command"].(string)).Output()
		wantArgs := strings.Join([]string{"hook-exec", "session-state", "--target", "claude", "--session", id, "--state", want.state, ""}, "\n")
		if err != nil || string(out) != wantArgs {
			t.Fatalf("%s reporter argv = %q, want %q (%v)", want.event, out, wantArgs, err)
		}
	}
}
