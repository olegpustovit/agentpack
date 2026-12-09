package codex

import (
	"encoding/json"
	"testing"
)

func TestSessionConfigKeepsExistingConfig(t *testing.T) {
	got, err := sessionConfig(`{"model":"gpt-5"}`, map[string]any{"agents.enabled": false})
	if err != nil || got != `{"agents.enabled":false,"model":"gpt-5"}` {
		t.Fatalf("got %s, %v", got, err)
	}
	if _, err := sessionConfig("nope", nil); err == nil {
		t.Fatal("invalid CODEX_CONFIG accepted")
	}
}

func TestWithoutNativeToolsRemovesShellPatchAndCodeMode(t *testing.T) {
	data, err := withoutNativeTools([]byte(`{"models":[{"slug":"gpt-6","shell_type":"unified_exec","apply_patch_tool_type":"freeform","tool_mode":"code_mode_only","extra":1}],"etag":"x"}`))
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
	if _, err := withoutNativeTools([]byte(`{"models":[]}`)); err == nil {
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
